//! The local channel between the supervisor and the app: a named pipe on
//! Windows, a Unix socket elsewhere. Only the supervisor creates it; it
//! checks each client's process ID against the app it started (see
//! `supervise`), and the OS access list keeps other accounts out first.

use std::io::{self, Read, Write};
#[cfg(unix)]
use std::path::Path;

#[cfg(windows)]
use std::os::windows::io::OwnedHandle;

/// Who may open the channel, before the process check.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Access {
    /// The account that runs the supervisor (user scope).
    Owner,
    /// System scope: the service accounts of the app. On Windows these are
    /// the slot services' virtual accounts; on Unix the group of the app's
    /// account (the socket is 0660 `root:<group>`).
    App {
        #[cfg(windows)]
        services: Vec<String>,
        #[cfg(unix)]
        group: Option<String>,
    },
}

/// The default channel of a scope. In system scope there is one per
/// machine; in user scope one per data folder.
pub fn default_name(system: bool, data: &std::path::Path) -> String {
    if cfg!(windows) {
        if system {
            r"\\.\pipe\ether-supervisor".into()
        } else {
            format!(
                r"\\.\pipe\ether-supervisor-{:016x}",
                fnv(data.to_string_lossy().as_bytes())
            )
        }
    } else if system {
        if cfg!(target_os = "macos") {
            "/var/run/ether/supervisor.sock".into()
        } else {
            "/run/ether/supervisor.sock".into()
        }
    } else {
        data.join("supervisor.sock").to_string_lossy().into_owned()
    }
}

fn fnv(b: &[u8]) -> u64 {
    b.iter().fold(0xcbf29ce484222325u64, |h, x| {
        (h ^ u64::from(*x)).wrapping_mul(0x100000001b3)
    })
}

/// One connection.
#[derive(Debug)]
pub struct Conn {
    #[cfg(unix)]
    pub(crate) s: std::os::unix::net::UnixStream,
    #[cfg(windows)]
    pub(crate) s: std::fs::File,
}

impl Conn {
    pub fn try_clone(&self) -> io::Result<Conn> {
        Ok(Conn {
            s: self.s.try_clone()?,
        })
    }
}

impl Read for Conn {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.s.read(buf)
    }
}

impl Write for Conn {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.s.write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.s.flush()
    }
}

/// The supervisor's end.
pub struct Server {
    #[cfg(unix)]
    l: std::os::unix::net::UnixListener,
    #[cfg(windows)]
    name: String,
    #[cfg(windows)]
    sddl: String,
    #[cfg(windows)]
    next: OwnedHandle,
}

/// The SID of a service's virtual account (`NT SERVICE\<name>`):
/// S-1-5-80- and the SHA-1 of the upper-case name in UTF-16LE as five
/// little-endian numbers.
#[cfg(windows)]
pub fn service_sid(name: &str) -> String {
    use sha1::{Digest, Sha1};
    let utf16: Vec<u8> = name
        .to_uppercase()
        .encode_utf16()
        .flat_map(|c| c.to_le_bytes())
        .collect();
    let h = Sha1::digest(&utf16);
    let parts: Vec<String> = h
        .chunks(4)
        .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]).to_string())
        .collect();
    format!("S-1-5-80-{}", parts.join("-"))
}

/// The access list of the pipe: SYSTEM and Administrators, then the owner
/// (user scope) or the app's service accounts (read and write only).
#[cfg(windows)]
pub fn sddl(access: &Access) -> String {
    let mut s = String::from("D:P(A;;GA;;;SY)(A;;GA;;;BA)");
    match access {
        Access::Owner => s.push_str("(A;;GA;;;OW)"),
        Access::App { services } => {
            for n in services {
                s.push_str(&format!("(A;;GRGW;;;{})", service_sid(n)));
            }
        }
    }
    s
}

impl Server {
    /// Creates the channel. Fails if another process holds the name.
    pub fn bind(name: &str, access: &Access) -> io::Result<Server> {
        #[cfg(windows)]
        {
            let sddl = sddl(access);
            let next = crate::sys::windows::pipe_create(name, true, &sddl)?;
            Ok(Server {
                name: name.into(),
                sddl,
                next,
            })
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let path = Path::new(name);
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir)?;
            }
            if std::os::unix::net::UnixStream::connect(path).is_ok() {
                return Err(io::Error::new(
                    io::ErrorKind::AddrInUse,
                    format!("a supervisor already serves {name}"),
                ));
            }
            let _ = std::fs::remove_file(path);
            let l = std::os::unix::net::UnixListener::bind(path)?;
            match access {
                Access::Owner => {
                    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?
                }
                Access::App { group } => {
                    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o660))?;
                    if let Some(g) = group {
                        let g = nix::unistd::Group::from_name(g)
                            .map_err(io::Error::from)?
                            .ok_or_else(|| io::Error::other(format!("there is no group {g}")))?;
                        nix::unistd::chown(path, None, Some(g.gid)).map_err(io::Error::from)?;
                        // The folder too (root, group of the app, 0750):
                        // only the app's group reaches the socket.
                        if let Some(dir) = path.parent() {
                            nix::unistd::chown(dir, None, Some(g.gid)).map_err(io::Error::from)?;
                            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o750))?;
                        }
                    }
                }
            }
            Ok(Server { l })
        }
    }

    /// Waits for the next client: its connection and process ID.
    pub fn accept(&mut self) -> io::Result<(Conn, u32)> {
        #[cfg(windows)]
        {
            use crate::sys::windows as w;
            w::pipe_connect(&self.next)?;
            let fresh = w::pipe_create(&self.name, false, &self.sddl)?;
            let h = std::mem::replace(&mut self.next, fresh);
            let pid = w::pipe_client_pid(&h)?;
            Ok((
                Conn {
                    s: std::fs::File::from(h),
                },
                pid,
            ))
        }
        #[cfg(unix)]
        {
            let (s, _) = self.l.accept()?;
            let pid = crate::sys::unix::peer_pid(&s)?;
            Ok((Conn { s }, pid))
        }
    }
}

/// Opens a connection to the channel.
pub fn connect(name: &str) -> io::Result<Conn> {
    #[cfg(windows)]
    {
        // All instances may be busy for a moment (the server makes the next
        // one after each connect): wait for one, as the pipe API asks.
        const ERROR_PIPE_BUSY: i32 = 231;
        let mut tries = 0;
        loop {
            match std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(name)
            {
                Ok(s) => return Ok(Conn { s }),
                Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY) && tries < 16 => {
                    tries += 1;
                    if !crate::sys::windows::pipe_wait(name, 10_000) {
                        return Err(e);
                    }
                }
                Err(e) => return Err(e),
            }
        }
    }
    #[cfg(unix)]
    {
        Ok(Conn {
            s: std::os::unix::net::UnixStream::connect(name)?,
        })
    }
}

/// Reads one line (without the newline), at most `max` bytes, byte by byte
/// so nothing after the line is consumed. `None` at the end.
pub fn read_line(r: &mut impl Read, max: usize) -> io::Result<Option<String>> {
    let mut out = Vec::new();
    let mut b = [0u8; 1];
    loop {
        match r.read(&mut b)? {
            0 if out.is_empty() => return Ok(None),
            0 => break,
            _ if b[0] == b'\n' => break,
            _ => {
                out.push(b[0]);
                if out.len() > max {
                    return Err(io::Error::other("the line is too long"));
                }
            }
        }
    }
    String::from_utf8(out)
        .map(Some)
        .map_err(|_| io::Error::other("the line is not UTF-8"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn a_service_sid_is_the_hash_of_its_name() {
        // The well-known SID of the TrustedInstaller service.
        assert_eq!(
            service_sid("TrustedInstaller"),
            "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464"
        );
        assert_eq!(
            service_sid("trustedinstaller"),
            service_sid("TrustedInstaller")
        );
        let s = sddl(&Access::App {
            services: vec!["ether-app-a".into()],
        });
        assert!(s.starts_with("D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;GRGW;;;S-1-5-80-"));
    }

    #[test]
    fn a_line_is_read_without_what_follows() {
        let mut r: &[u8] = b"{\"op\":\"x\"}\nrest";
        assert_eq!(read_line(&mut r, 100).unwrap().unwrap(), "{\"op\":\"x\"}");
        assert_eq!(r, b"rest");
        let mut r: &[u8] = b"";
        assert_eq!(read_line(&mut r, 100).unwrap(), None);
        let mut r: &[u8] = b"too long\n";
        assert!(read_line(&mut r, 3).is_err());
    }

    #[test]
    fn the_default_channel_follows_the_scope() {
        let d = std::path::Path::new("data");
        let user = default_name(false, d);
        assert_ne!(user, default_name(true, d));
        assert_eq!(user, default_name(false, d));
    }
}
