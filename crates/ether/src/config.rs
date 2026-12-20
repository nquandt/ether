//! The node config, kept in `config.json` in the data folder.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NetworkKind {
    /// Public iroh relays and address lookup.
    Public,
    /// Direct addresses only (one local network).
    Direct,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeConfig {
    /// The referee folder (a local disk or a NAS share).
    pub referee: PathBuf,
    /// The spaces that this node takes part in the lease of.
    pub spaces: Vec<String>,
    pub network: NetworkKind,
}

impl NodeConfig {
    pub fn load(dir: &Path) -> io::Result<Self> {
        let raw = fs::read(dir.join("config.json")).map_err(|e| {
            if e.kind() == io::ErrorKind::NotFound {
                io::Error::new(e.kind(), "no config.json: run `ether setup` first")
            } else {
                e
            }
        })?;
        serde_json::from_slice(&raw).map_err(io::Error::other)
    }

    pub fn save(&self, dir: &Path) -> io::Result<()> {
        fs::create_dir_all(dir)?;
        let raw = serde_json::to_vec_pretty(self).map_err(io::Error::other)?;
        fs::write(dir.join("config.json"), raw)
    }
}

/// The default data folder of a node, in the user's own profile.
pub fn default_data_dir() -> PathBuf {
    let env = |k: &str| std::env::var_os(k).map(PathBuf::from);
    if cfg!(windows) {
        if let Some(d) = env("LOCALAPPDATA") {
            return d.join("ether");
        }
    } else if cfg!(target_os = "macos") {
        if let Some(h) = env("HOME") {
            return h.join("Library/Application Support/ether");
        }
    } else if let Some(d) = env("XDG_DATA_HOME") {
        return d.join("ether");
    } else if let Some(h) = env("HOME") {
        return h.join(".local/share/ether");
    }
    PathBuf::from("ether-data")
}

/// Makes the data folder private to the node's user. On Unix it sets mode
/// 0700. On Windows a folder takes the access list of its parent, so this
/// returns a warning when the folder is not inside the user's profile.
pub fn secure_dir(dir: &Path) -> io::Result<Option<String>> {
    fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
        Ok(None)
    }
    #[cfg(not(unix))]
    {
        let dir = fs::canonicalize(dir)?;
        let profile = std::env::var_os("USERPROFILE").map(PathBuf::from);
        let inside = profile
            .and_then(|p| fs::canonicalize(p).ok())
            .is_some_and(|p| dir.starts_with(p));
        Ok((!inside).then(|| {
            format!(
                "the data folder {} is not inside the user's profile; make sure only this user can read it",
                dir.display()
            )
        }))
    }
}
