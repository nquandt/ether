//! The folders of the supervisor layout and the files in them.
//!
//! The program folder (written by the supervisor and admins only):
//!
//! ```text
//! <program>/ether-supervisor[.exe]   the supervisor
//! <program>/ether[.exe]              the CLI copy (of the current version)
//! <program>/current.json             {"version": "...", "previous": "..."}
//! <program>/versions/<v>/            ether[.exe], web/dist, the manifest
//! <program>/incoming/                archives on their way in
//! ```
//!
//! The supervisor's state folder (not readable by the app in system scope):
//! `keys` (extra release keys, one per line), `failed.json` (versions that
//! did not start) and `logs/`.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// The program of the app in a version folder.
pub fn app_exe() -> &'static str {
    if cfg!(windows) { "ether.exe" } else { "ether" }
}

/// The supervisor program.
pub fn supervisor_exe() -> &'static str {
    if cfg!(windows) {
        "ether-supervisor.exe"
    } else {
        "ether-supervisor"
    }
}

/// What `current.json` says.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Current {
    pub version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous: Option<String>,
}

/// The folders of one install.
#[derive(Clone, Debug)]
pub struct Layout {
    pub program: PathBuf,
    pub state: PathBuf,
}

impl Layout {
    pub fn new(program: impl Into<PathBuf>, state: impl Into<PathBuf>) -> Layout {
        Layout {
            program: program.into(),
            state: state.into(),
        }
    }

    pub fn versions(&self) -> PathBuf {
        self.program.join("versions")
    }

    pub fn version_dir(&self, v: &str) -> PathBuf {
        self.versions().join(v)
    }

    pub fn incoming(&self) -> PathBuf {
        self.program.join("incoming")
    }

    pub fn current_file(&self) -> PathBuf {
        self.program.join("current.json")
    }

    pub fn logs(&self) -> PathBuf {
        self.state.join("logs")
    }

    pub fn keys_file(&self) -> PathBuf {
        self.state.join("keys")
    }

    pub fn failed_file(&self) -> PathBuf {
        self.state.join("failed.json")
    }

    /// The app program of a version.
    pub fn app(&self, v: &str) -> PathBuf {
        self.version_dir(v).join(app_exe())
    }

    /// `current.json`, if there is one.
    pub fn current(&self) -> std::io::Result<Option<Current>> {
        match std::fs::read(self.current_file()) {
            Ok(b) => serde_json::from_slice(&b)
                .map(Some)
                .map_err(|e| std::io::Error::other(format!("current.json: {e}"))),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Writes `current.json` in one step (a new file, then a rename).
    pub fn set_current(&self, c: &Current) -> std::io::Result<()> {
        let mut b = serde_json::to_vec_pretty(c).expect("current serializes");
        b.push(b'\n');
        write_atomic(&self.current_file(), &b)
    }

    /// The versions in `versions/` that are complete (no `.part`).
    pub fn installed(&self) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(self.versions())
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.path().is_dir())
            .filter_map(|e| e.file_name().into_string().ok())
            .filter(|n| semver::Version::parse(n).is_ok())
            .collect();
        v.sort_by(|a, b| {
            let a = semver::Version::parse(a).expect("filtered");
            let b = semver::Version::parse(b).expect("filtered");
            a.cmp(&b)
        });
        v
    }

    /// The versions that did not start.
    pub fn failed(&self) -> Vec<String> {
        std::fs::read(self.failed_file())
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    /// Marks a version as failed (once).
    pub fn mark_failed(&self, v: &str) -> std::io::Result<()> {
        let mut f = self.failed();
        if !f.iter().any(|x| x == v) {
            f.push(v.to_string());
        }
        std::fs::create_dir_all(&self.state)?;
        write_atomic(
            &self.failed_file(),
            &serde_json::to_vec(&f).expect("a list serializes"),
        )
    }

    /// The extra keys of the state folder (base64, one per line; `#` starts
    /// a comment).
    pub fn extra_keys(&self) -> Vec<String> {
        std::fs::read_to_string(self.keys_file())
            .unwrap_or_default()
            .lines()
            .map(|l| l.split('#').next().unwrap_or("").trim().to_string())
            .filter(|l| !l.is_empty())
            .collect()
    }

    /// Adds an extra key (checked) to the state folder.
    pub fn add_key(&self, key: &str) -> Result<bool, String> {
        let k: ether_release::PublicKey = key.parse().map_err(|e| format!("{e}"))?;
        let text = k.to_string();
        let mut keys = self.extra_keys();
        if keys.contains(&text) {
            return Ok(false);
        }
        keys.push(text);
        std::fs::create_dir_all(&self.state).map_err(|e| e.to_string())?;
        let body: String = keys.iter().map(|k| format!("{k}\n")).collect();
        write_atomic(&self.keys_file(), body.as_bytes()).map_err(|e| e.to_string())?;
        Ok(true)
    }

    /// The keys that a release must be signed with: the pinned ones and the
    /// extra ones (a bad line is skipped).
    pub fn trusted_keys(&self) -> Vec<ether_release::PublicKey> {
        let mut keys = ether_release::upstream_keys();
        for k in self.extra_keys() {
            if let Ok(k) = k.parse()
                && !keys.contains(&k)
            {
                keys.push(k);
            }
        }
        keys
    }
}

/// Writes a file by a new file next to it and a rename.
pub fn write_atomic(path: &Path, data: &[u8]) -> std::io::Result<()> {
    if let Some(p) = path.parent() {
        std::fs::create_dir_all(p)?;
    }
    let tmp = path.with_extension("new");
    std::fs::write(&tmp, data)?;
    std::fs::rename(&tmp, path)
}

/// Copies a folder tree.
pub fn copy_tree(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for e in std::fs::read_dir(from)? {
        let e = e?;
        let dest = to.join(e.file_name());
        if e.file_type()?.is_dir() {
            copy_tree(&e.path(), &dest)?;
        } else {
            std::fs::copy(e.path(), &dest)?;
        }
    }
    Ok(())
}

/// Lets every account read a folder tree and run the programs in it, as
/// the installer does (`u=rwX,go=rX`). The service on Linux has the umask
/// 0077, so without this only root can open what the supervisor unpacked,
/// and the app, which runs as `ether`, does not start. On Windows the access
/// list of the program folder already does this.
#[cfg(unix)]
pub fn let_all_read(path: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let m = std::fs::symlink_metadata(path)?;
    if m.is_symlink() {
        return Ok(());
    }
    let run = m.is_dir() || m.permissions().mode() & 0o100 != 0;
    let mode = if run { 0o755 } else { 0o644 };
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))?;
    if m.is_dir() {
        for e in std::fs::read_dir(path)? {
            let_all_read(&e?.path())?;
        }
    }
    Ok(())
}

#[cfg(not(unix))]
pub fn let_all_read(_path: &Path) -> std::io::Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn current_and_failed_and_keys_round_trip() {
        let t = tempfile::tempdir().unwrap();
        let l = Layout::new(t.path().join("p"), t.path().join("s"));
        assert_eq!(l.current().unwrap(), None);
        let c = Current {
            version: "0.2.0".into(),
            previous: Some("0.1.0".into()),
        };
        l.set_current(&c).unwrap();
        assert_eq!(l.current().unwrap(), Some(c));
        l.mark_failed("0.3.0").unwrap();
        l.mark_failed("0.3.0").unwrap();
        assert_eq!(l.failed(), vec!["0.3.0".to_string()]);
        let key = ether_release::SigningKey::generate().0.public().to_string();
        assert!(l.add_key(&key).unwrap());
        assert!(!l.add_key(&key).unwrap());
        assert!(l.add_key("nope").is_err());
        assert_eq!(l.extra_keys(), vec![key.clone()]);
        assert!(l.trusted_keys().iter().any(|k| k.to_string() == key));
    }

    #[test]
    fn only_complete_versions_are_installed_and_they_sort_by_semver() {
        let t = tempfile::tempdir().unwrap();
        let l = Layout::new(t.path(), t.path().join("s"));
        for v in ["0.10.0", "0.9.0", "0.11.0.part", "junk"] {
            std::fs::create_dir_all(l.version_dir(v)).unwrap();
        }
        assert_eq!(l.installed(), vec!["0.9.0", "0.10.0"]);
    }
}
