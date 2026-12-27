//! A local socket between programs of one computer: a Unix socket on Linux
//! and macOS, a named pipe on Windows.

use std::io;
use std::path::Path;

use tokio::io::{AsyncRead, AsyncWrite};

/// The address of a local socket: the file `file` in `dir`, or on Windows
/// the pipe `pipe` (pipes have one namespace for the whole computer).
pub fn address(dir: &Path, file: &str, pipe: &str) -> String {
    if cfg!(windows) {
        format!(r"\\.\pipe\{pipe}")
    } else {
        dir.join(file).to_string_lossy().into_owned()
    }
}

/// The longest path of a Unix socket that each system takes: macOS has the
/// lowest limit.
#[cfg(unix)]
const LONGEST: usize = 103;

/// [`address`] for a socket that is new each time, with a random name `pipe`.
/// If the path in `dir` is too long for a socket, it is in a new private
/// folder in `/tmp`, which [`remove`] deletes too.
pub fn new_address(dir: &Path, file: &str, pipe: &str) -> io::Result<String> {
    let at = address(dir, file, pipe);
    #[cfg(unix)]
    if at.len() > LONGEST {
        use std::os::unix::fs::DirBuilderExt;
        let short = std::path::PathBuf::from(format!("{SHORT}{pipe}"));
        // Refused if it is there: another user could have made it.
        std::fs::DirBuilder::new().mode(0o700).create(&short)?;
        return Ok(address(&short, file, pipe));
    }
    Ok(at)
}

/// How the folder of a socket with a too long path starts. The temporary
/// folder of a person on macOS is itself long.
#[cfg(unix)]
const SHORT: &str = "/tmp/ether-socket-";

/// Connects to the socket at `address`.
pub async fn connect(
    address: &str,
) -> io::Result<impl AsyncRead + AsyncWrite + Send + Unpin + use<>> {
    #[cfg(unix)]
    {
        tokio::net::UnixStream::connect(address).await
    }
    #[cfg(windows)]
    {
        tokio::net::windows::named_pipe::ClientOptions::new().open(address)
    }
}

/// Connects to the socket of a [`Listener::bind_private`]. On Windows it must
/// belong to this user: another user could take the name of a pipe. On Unix
/// the folder of the socket keeps others out.
pub async fn connect_private(
    address: &str,
) -> io::Result<impl AsyncRead + AsyncWrite + Send + Unpin + use<>> {
    #[cfg(unix)]
    {
        connect(address).await
    }
    #[cfg(windows)]
    {
        const ERROR_PIPE_BUSY: i32 = 231;
        let until = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
        let pipe = loop {
            match tokio::net::windows::named_pipe::ClientOptions::new().open(address) {
                // The listener makes the next instance now.
                Err(e)
                    if e.raw_os_error() == Some(ERROR_PIPE_BUSY)
                        && tokio::time::Instant::now() < until =>
                {
                    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                }
                r => break r?,
            }
        };
        match crate::sys::windows::is_of_user(&pipe)? {
            true => Ok(pipe),
            false => Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "the pipe belongs to another user",
            )),
        }
    }
}

/// Deletes the socket file of a listener that ended. A pipe has no file.
pub fn remove(address: &str) {
    if !cfg!(windows) {
        let _ = std::fs::remove_file(address);
    }
    #[cfg(unix)]
    if let Some(dir) = Path::new(address).parent()
        && dir.to_string_lossy().starts_with(SHORT)
        && dir.parent() == Some(Path::new("/tmp"))
    {
        // Only a folder of `new_address`, and only an empty one.
        let _ = std::fs::remove_dir(dir);
    }
}

/// The server's end. Only the current user can connect on Unix (mode 0600).
/// On Windows only programs of this computer can: of each user with
/// [`Listener::bind`], of the current user with [`Listener::bind_private`].
pub struct Listener {
    #[cfg(unix)]
    inner: tokio::net::UnixListener,
    #[cfg(windows)]
    name: String,
    #[cfg(windows)]
    private: bool,
    /// The instance that waits for the next client; `None` when no further
    /// one could be made.
    #[cfg(windows)]
    next: Option<tokio::net::windows::named_pipe::NamedPipeServer>,
}

#[cfg(unix)]
impl Listener {
    pub fn bind(address: &str) -> io::Result<Listener> {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::remove_file(address);
        let inner = tokio::net::UnixListener::bind(address)?;
        std::fs::set_permissions(address, std::fs::Permissions::from_mode(0o600))?;
        Ok(Listener { inner })
    }

    /// Only the current user can connect. The folder of the socket must be
    /// private: the file gets its mode after it is there.
    pub fn bind_private(address: &str) -> io::Result<Listener> {
        Listener::bind(address)
    }

    /// The next client; an error is about that client only. `None`: the
    /// socket takes no more. A call may be dropped before it answers.
    pub async fn accept(
        &mut self,
    ) -> io::Result<Option<impl AsyncRead + AsyncWrite + Send + Unpin + use<>>> {
        self.inner.accept().await.map(|(stream, _)| Some(stream))
    }
}

#[cfg(windows)]
impl Listener {
    pub fn bind(address: &str) -> io::Result<Listener> {
        Listener::new(address, false)
    }

    /// Only the current user can connect, not even an administrator.
    pub fn bind_private(address: &str) -> io::Result<Listener> {
        Listener::new(address, true)
    }

    fn new(address: &str, private: bool) -> io::Result<Listener> {
        Ok(Listener {
            name: address.to_string(),
            private,
            next: Some(Listener::pipe(address, private, true)?),
        })
    }

    fn pipe(
        address: &str,
        private: bool,
        first: bool,
    ) -> io::Result<tokio::net::windows::named_pipe::NamedPipeServer> {
        if private {
            return crate::sys::windows::user_pipe(address, first);
        }
        tokio::net::windows::named_pipe::ServerOptions::new()
            .first_pipe_instance(first)
            .reject_remote_clients(true)
            .create(address)
    }

    /// The next client; an error is about that client only. `None`: the
    /// socket takes no more. A call may be dropped before it answers.
    pub async fn accept(
        &mut self,
    ) -> io::Result<Option<impl AsyncRead + AsyncWrite + Send + Unpin + use<>>> {
        let Some(server) = &self.next else {
            return Ok(None);
        };
        server.connect().await?;
        // Make the next instance before this one is served, so a client
        // that comes after this answer always finds one.
        let next = Listener::pipe(&self.name, self.private, false).ok();
        let stream = std::mem::replace(&mut self.next, next);
        // With no next instance this client is not served either.
        Ok(stream.filter(|_| self.next.is_some()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    fn test_address(dir: &Path, name: &str) -> String {
        let pipe = format!("ether-os-test-{name}-{}", std::process::id());
        address(dir, "t.sock", &pipe)
    }

    #[tokio::test]
    async fn clients_connect_one_after_the_other() {
        let dir = tempfile::tempdir().unwrap();
        let at = test_address(dir.path(), "clients");
        let mut l = Listener::bind(&at).unwrap();
        for word in [b"one", b"two"] {
            let (client, server) = tokio::join!(connect(&at), l.accept());
            let (mut client, mut server) = (client.unwrap(), server.unwrap().unwrap());
            client.write_all(word).await.unwrap();
            let mut got = [0; 3];
            server.read_exact(&mut got).await.unwrap();
            assert_eq!(&got, word);
            server.write_all(b"ok!").await.unwrap();
            client.read_exact(&mut got).await.unwrap();
            assert_eq!(&got, b"ok!");
        }
    }

    #[tokio::test]
    async fn a_private_socket_is_for_its_user() {
        let dir = tempfile::tempdir().unwrap();
        let at = test_address(dir.path(), "private");
        let mut l = Listener::bind_private(&at).unwrap();
        for _ in 0..2 {
            let (client, server) = tokio::join!(connect_private(&at), l.accept());
            let (mut client, mut server) = (client.unwrap(), server.unwrap().unwrap());
            client.write_all(b"hi").await.unwrap();
            let mut got = [0; 2];
            server.read_exact(&mut got).await.unwrap();
            assert_eq!(&got, b"hi");
        }
        // Nobody else can take the name.
        #[cfg(windows)]
        {
            assert!(Listener::bind_private(&at).is_err());
            let pipe = tokio::net::windows::named_pipe::ClientOptions::new()
                .open(&at)
                .unwrap();
            let acl = crate::sys::windows::access_of(&pipe).unwrap();
            let (owner, access) = acl.split_once("D:").unwrap();
            let me = owner.strip_prefix("O:").unwrap();
            // One entry, for this user.
            assert_eq!(access, format!("P(A;;FA;;;{me})"));
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_too_long_path_gets_a_private_folder_of_its_own() {
        let tmp = tempfile::tempdir().unwrap();
        let pipe = format!("ether-test-{}-long", std::process::id());
        let near = new_address(Path::new("/home/me"), "t.sock", &pipe).unwrap();
        assert_eq!(near, "/home/me/t.sock");
        let far = tmp.path().join("long".repeat(30));
        let at = new_address(&far, "t.sock", &pipe).unwrap();
        let dir = Path::new(&at).parent().unwrap();
        assert_eq!(crate::files::mode(dir).unwrap(), Some(0o700));
        // One that is there is not ours.
        assert!(new_address(&far, "t.sock", &pipe).is_err());
        let mut l = Listener::bind_private(&at).unwrap();
        let (client, server) = tokio::join!(connect_private(&at), l.accept());
        assert!(client.is_ok() && server.unwrap().is_some());
        drop(l);
        remove(&at);
        assert!(!dir.exists());
        // Another folder stays, an empty one too.
        let other = tempfile::tempdir_in("/tmp").unwrap();
        remove(other.path().join("t.sock").to_str().unwrap());
        assert!(other.path().exists());
    }

    #[tokio::test]
    async fn no_listener_is_not_found() {
        let dir = tempfile::tempdir().unwrap();
        let at = test_address(dir.path(), "none");
        let e = connect(&at).await.err().expect("nobody listens");
        assert_eq!(e.kind(), io::ErrorKind::NotFound);
    }

    #[tokio::test]
    async fn the_socket_file_is_private_and_goes_away() {
        let dir = tempfile::tempdir().unwrap();
        let at = test_address(dir.path(), "file");
        let l = Listener::bind(&at).unwrap();
        if cfg!(unix) {
            assert_eq!(crate::files::mode(Path::new(&at)).unwrap(), Some(0o600));
        }
        drop(l);
        remove(&at);
        assert!(!dir.path().join("t.sock").exists());
    }
}
