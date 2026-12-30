//! What the installer and the node both know of a data folder and of this
//! computer: the lock of a node, its local socket, the web app next to the
//! program, the name of the node, and where a new recovery key goes.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use ether_os::files::Locked;
use serde::{Deserialize, Serialize};

/// What to print about a new recovery key `text`: the key itself on a
/// terminal; else the path of the private file in `keep` that now holds it.
pub fn show_recovery(
    text: &str,
    deployment: &str,
    keep: &Path,
    terminal: bool,
) -> io::Result<String> {
    if terminal {
        return Ok(format!(
            "Save this recovery key now. Ether shows it one time only:\n{text}\n"
        ));
    }
    fs::create_dir_all(keep)?;
    let path = keep.join(format!("recovery-key-{deployment}.txt"));
    // A new file only: a saved key is never written over.
    ether_os::files::write_private_new(&path, format!("{text}\n").as_bytes())?;
    Ok(format!(
        "The recovery key is in {} (only this user can read it), not in this output, which a log may keep.\nMove it somewhere safe now (a password manager, or a copy offline), then delete the file.\n",
        path.display()
    ))
}

/// The node name to sign: `--name`, else this computer's name. In a
/// container the host name is the container ID: give `--name` there.
pub fn node_name(flag: Option<String>, env: impl Fn(&str) -> Option<String>) -> String {
    flag.map(|n| n.trim().to_string())
        .filter(|n| !n.is_empty())
        .or_else(|| env("COMPUTERNAME").filter(|n| !n.is_empty()))
        .or_else(|| env("HOSTNAME").filter(|n| !n.is_empty()))
        .unwrap_or_else(|| "this computer".into())
}

/// How long a service manager waits for the node to stop before it kills
/// it (systemd `TimeoutStopSec`, launchd `ExitTimeOut`). Well above the stop
/// bound with the default config, so a stop ends by itself.
pub const SERVICE_STOP_TIMEOUT: Duration = Duration::from_secs(30);

/// The name of the lock file in the data folder.
pub const LOCK_FILE: &str = "node.lock";

/// Whether a node holds the lock of the data folder now. Two that look at the
/// same time do not see each other.
pub fn data_dir_locked(dir: &Path) -> io::Result<bool> {
    let file = match fs::OpenOptions::new().write(true).open(dir.join(LOCK_FILE)) {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e),
    };
    match file.try_lock_shared() {
        Ok(()) => {
            drop(Locked::new(file));
            Ok(false)
        }
        Err(fs::TryLockError::WouldBlock) => Ok(true),
        Err(fs::TryLockError::Error(e)) => Err(e),
    }
}

/// The folder of the web app next to the running executable: `web/dist` in
/// its folder or up to three folders above it.
pub fn find_web() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let mut dir = exe.parent()?.to_path_buf();
    for _ in 0..4 {
        let w = dir.join("web").join("dist");
        if w.join("index.html").exists() {
            return Some(w);
        }
        dir = dir.parent()?.to_path_buf();
    }
    None
}

/// Where the running node listens, kept in `local.json` in the data folder.
#[derive(Serialize, Deserialize)]
pub struct LocalInfo {
    pub socket: String,
}

/// Why a node seems to run on the data folder `dir`, or `None` when none
/// does. It checks the lock of the data folder (`node.lock`), then the local
/// socket that `local.json` names: an older node takes no lock, and a
/// crashed node leaves a `local.json` whose socket is gone.
pub async fn node_running(dir: &Path) -> io::Result<Option<String>> {
    if data_dir_locked(dir)? {
        return Ok(Some(format!(
            "a node holds the lock of {}",
            dir.join(LOCK_FILE).display()
        )));
    }
    let info: LocalInfo = match fs::read(dir.join("local.json")) {
        Ok(raw) => serde_json::from_slice(&raw).map_err(io::Error::other)?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let open = ether_os::socket::connect(&info.socket).await.map(drop);
    match open {
        Ok(()) => Ok(Some(format!("a node answers on {}", info.socket))),
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
            ) =>
        {
            Ok(None)
        }
        // Busy or not allowed: the pipe or socket is there, so a node runs.
        Err(e) => Ok(Some(format!("the socket {} is in use ({e})", info.socket))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// On a terminal the recovery key is printed. Else it goes to a private
    /// file in the data folder, and the output has only its path.
    #[test]
    fn the_recovery_key_stays_out_of_logs() {
        let dir = tempfile::TempDir::new().unwrap();
        let key = "ether-recovery-1-secret";

        let shown = show_recovery(key, "dep1", dir.path(), true).unwrap();
        assert!(shown.contains(key));
        assert!(!dir.path().join("recovery-key-dep1.txt").exists());

        let shown = show_recovery(key, "dep2", dir.path(), false).unwrap();
        let path = dir.path().join("recovery-key-dep2.txt");
        assert!(!shown.contains(key), "{shown}");
        assert!(shown.contains(&path.display().to_string()), "{shown}");
        assert!(shown.contains("Move it somewhere safe"), "{shown}");
        assert_eq!(fs::read_to_string(&path).unwrap(), format!("{key}\n"));
        // Windows has no mode: `None`.
        let mode = ether_os::files::mode(&path).unwrap();
        assert_eq!(mode.unwrap_or(0o600), 0o600);
        // A second key never overwrites a saved one.
        assert!(show_recovery("other", "dep2", dir.path(), false).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), format!("{key}\n"));
    }

    /// `--name` wins; else the computer's name; in a container `HOSTNAME`
    /// is the container ID, which is why `--name` is there.
    #[test]
    fn the_node_name_is_the_flag_else_the_host_name() {
        let env = |vars: &'static [(&'static str, &'static str)]| {
            move |k: &str| {
                vars.iter()
                    .find(|(n, _)| *n == k)
                    .map(|(_, v)| v.to_string())
            }
        };
        let container = env(&[("HOSTNAME", "3f2a9c1d7e44")]);
        assert_eq!(node_name(Some("node-a".into()), container), "node-a");
        assert_eq!(node_name(None, container), "3f2a9c1d7e44");
        assert_eq!(node_name(Some("  ".into()), container), "3f2a9c1d7e44");
        let windows = env(&[("COMPUTERNAME", "DESK"), ("HOSTNAME", "x")]);
        assert_eq!(node_name(None, windows), "DESK");
        assert_eq!(node_name(None, env(&[])), "this computer");
    }
}
