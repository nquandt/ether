use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use iroh::{EndpointAddr, EndpointId};
use serde::{Deserialize, Serialize};

/// A paired node.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Peer {
    pub id: EndpointId,
    pub name: String,
    /// The last known address. With public relays, the id alone is enough.
    pub addr: EndpointAddr,
}

/// The paired nodes of this node, kept in `peers.json` in the data folder.
///
/// From build step 2 the deployment store holds the node list; this file is
/// then only the start list.
#[derive(Clone)]
pub(crate) struct Peers {
    path: PathBuf,
    list: Arc<Mutex<Vec<Peer>>>,
}

impl Peers {
    pub fn load(dir: &Path) -> io::Result<Self> {
        let path = dir.join("peers.json");
        let list = match fs::read(&path) {
            Ok(raw) => serde_json::from_slice(&raw).map_err(io::Error::other)?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(e),
        };
        Ok(Self {
            path,
            list: Arc::new(Mutex::new(list)),
        })
    }

    pub fn list(&self) -> Vec<Peer> {
        self.list.lock().expect("lock").clone()
    }

    pub fn get(&self, id: &EndpointId) -> Option<Peer> {
        self.list
            .lock()
            .expect("lock")
            .iter()
            .find(|p| &p.id == id)
            .cloned()
    }

    /// Adds or renames peers, and saves the list if it changed (each call
    /// adds its caller: most calls change nothing).
    pub fn add(&self, peers: impl IntoIterator<Item = Peer>, me: &EndpointId) -> io::Result<()> {
        let mut list = self.list.lock().expect("lock");
        let mut changed = false;
        for p in peers {
            if &p.id == me {
                continue;
            }
            match list.iter_mut().find(|q| q.id == p.id) {
                Some(q) if *q == p => {}
                Some(q) => {
                    *q = p;
                    changed = true;
                }
                None => {
                    list.push(p);
                    changed = true;
                }
            }
        }
        if !changed {
            return Ok(());
        }
        save_json(&self.path, &*list)
    }

    /// Drops the peers that `gone` names, and saves the list.
    pub fn drop_where(&self, gone: impl Fn(&Peer) -> bool) -> io::Result<()> {
        let mut list = self.list.lock().expect("lock");
        list.retain(|p| !gone(p));
        save_json(&self.path, &*list)
    }
}

/// Writes JSON to a temp file, then renames it into place.
pub(crate) fn save_json(path: &Path, value: &impl Serialize) -> io::Result<()> {
    let raw = serde_json::to_vec_pretty(value).map_err(io::Error::other)?;
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, raw)?;
    fs::rename(&tmp, path)
}
