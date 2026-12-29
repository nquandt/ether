//! The encryption of the space stores in the bucket. See
//! `docs/architecture.md`, "What the bucket shows".
//!
//! Each space has its own key, derived from one of the deployment's keys
//! (see [`crate::checkpoint_key`]). A sealed object names the key that sealed
//! it, and it is bound to the deployment, the space, its own name and the
//! format, so it opens only in its place.
//!
//! The record [`PIN`] in the referee says that the deployment seals its
//! stores, and with which key: every node uses that one, also one with other
//! settings. A node that lacks it leads no space ([`Sealing::Locked`]).

use std::sync::Arc;

use ether_core::seal::no_key;
pub use ether_core::seal::{Sealing, SpaceSealer, StoreKeys};
use ether_lease::{Cond, ObjectStore, StoreError};
use serde::{Deserialize, Serialize};

use crate::checkpoint_key::{Keys, id_of};

/// The record in the referee.
pub const PIN: &str = "store-key.json";
/// The capability of a node that reads sealed stores.
pub const CAP_SEAL: &str = "seal/1";
/// The environment variable of the `seal_store` setting.
pub const ENV: &str = "ETHER_SEAL_STORE";
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Pin {
    v: u32,
    /// The ID of the key (see [`id_of`]).
    key: String,
}

/// Reads the record, and makes it if this deployment starts to seal now:
/// when `want` is not off and this node has a key from a durable place, or
/// `want` is on and it has any key. `old_nodes` names the nodes that answer
/// now and cannot read a sealed store: the start waits for their update.
///
/// `sealed`: an open found a sealed store.
pub async fn settle<S: ObjectStore>(
    referee: &S,
    deployment: &str,
    keys: &Keys,
    want: Option<bool>,
    sealed: bool,
    old_nodes: impl Future<Output = Vec<String>>,
) -> Result<Sealing, String> {
    let read = || async {
        let got = referee.get(PIN).await.map_err(|e| format!("{PIN}: {e}"))?;
        got.map(|(d, _)| serde_json::from_slice::<Pin>(&d).map_err(|e| format!("{PIN}: {e}")))
            .transpose()
    };
    let (all, err) = keys.all().await;
    let pin = match read().await? {
        Some(p) => p,
        None => {
            let mine = match want {
                Some(false) => None,
                Some(true) => keys.durable().await?.or(keys.seal_key().await?),
                None => keys.durable().await?,
            };
            let Some(key) = mine else {
                return Ok(match sealed {
                    true => Sealing::Locked(format!(
                        "this node has no key for it, and the record {PIN} is not in the referee"
                    )),
                    false => Sealing::Clear,
                });
            };
            let old = old_nodes.await;
            if !old.is_empty() {
                return Err(format!(
                    "the encryption of the store waits: update the nodes {} first, their version cannot read an encrypted store",
                    old.join(", ")
                ));
            }
            let pin = Pin {
                v: 1,
                key: id_of(&key),
            };
            let data = serde_json::to_vec(&pin).expect("records serialize");
            match referee.put(PIN, &data, Cond::IfAbsent).await {
                Ok(_) => {
                    crate::log_line(&format!(
                        "the store of this deployment is encrypted from now on (key {}). Without this key the data is lost: keep it",
                        pin.key
                    ));
                    pin
                }
                // Another node was first: its key counts.
                Err(StoreError::Conflict) => {
                    read().await?.ok_or_else(|| format!("{PIN}: it is gone"))?
                }
                Err(e) => return Err(format!("{PIN}: {e}")),
            }
        }
    };
    if pin.v != 1 {
        return Ok(Sealing::Locked(
            "a newer version of Ether wrote it: update this node".into(),
        ));
    }
    let Some(at) = all.iter().position(|k| id_of(k) == pin.key) else {
        // The key may be the one that cannot be read now.
        return Ok(Sealing::Locked(err.unwrap_or_else(|| no_key(&pin.key))));
    };
    let mut all = all;
    all.swap(0, at);
    Ok(Sealing::On(Arc::new(StoreKeys::new(deployment, all))))
}

/// The value of [`ENV`].
pub fn parse_switch(v: &str) -> Result<bool, String> {
    match v.to_ascii_lowercase().as_str() {
        "on" | "true" | "1" => Ok(true),
        "off" | "false" | "0" => Ok(false),
        _ => Err(format!("{ENV} is {v}: give on or off")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::checkpoint_key::Sources;
    use crate::step_files::CheckpointKey;
    use data_encoding::BASE64;
    use ether_lease::MemStore;
    use ether_store::Sealer;
    use ether_trust::{CertBody, Spaces as Allowed};
    use tempfile::TempDir;

    fn keys(tmp: &TempDir, name: &str, setting: Option<u8>, vault: Option<u8>, make: bool) -> Keys {
        let k =
            |b: Option<u8>| b.map(|b| CheckpointKey::try_from(BASE64.encode(&[b; 32])).unwrap());
        let d = tmp.path().join(name);
        std::fs::create_dir_all(&d).unwrap();
        let cert = CertBody::new("dep-1", name, name, Allowed::All, 0);
        let from = Sources {
            setting: k(setting),
            entra: None,
            vault: k(vault),
            make,
        };
        Keys::load(&d, &cert, from).unwrap()
    }

    async fn turn(s: &MemStore, k: &Keys, want: Option<bool>, sealed: bool) -> Sealing {
        settle(s, "dep-1", k, want, sealed, async { vec![] })
            .await
            .unwrap()
    }

    async fn pinned(s: &MemStore) -> Option<String> {
        let (d, _) = s.get(PIN).await.unwrap()?;
        Some(serde_json::from_slice::<Pin>(&d).unwrap().key)
    }

    #[tokio::test]
    async fn a_durable_key_turns_it_on_and_a_self_made_one_only_with_the_switch() {
        let tmp = TempDir::new().unwrap();
        let s = MemStore::new();
        let own = keys(&tmp, "own", None, None, true);
        own.settle(&s, |_| false).await.unwrap();
        assert!(matches!(turn(&s, &own, None, false).await, Sealing::Clear));
        let vault = keys(&tmp, "vault", None, Some(1), false);
        assert!(matches!(
            turn(&s, &vault, Some(false), false).await,
            Sealing::Clear
        ));
        assert_eq!(pinned(&s).await, None);
        assert!(matches!(
            turn(&s, &own, Some(true), false).await,
            Sealing::On(_)
        ));
        let id = pinned(&s).await.unwrap();
        // The first key stays: a node with another one does not change it.
        assert!(
            matches!(turn(&s, &vault, None, false).await, Sealing::Locked(w) if w.contains(&id))
        );
        assert_eq!(pinned(&s).await, Some(id));
    }

    #[tokio::test]
    async fn every_node_seals_with_the_key_of_the_record() {
        let tmp = TempDir::new().unwrap();
        let s = MemStore::new();
        let a = keys(&tmp, "a", None, Some(1), false);
        // The setting would come first on this node.
        let b = keys(&tmp, "b", Some(2), Some(1), false);
        let (Sealing::On(a), Sealing::On(b)) = (
            turn(&s, &a, None, false).await,
            turn(&s, &b, Some(false), false).await,
        ) else {
            panic!("both seal");
        };
        let sealed = b.sealer("x").seal("o", b"data").unwrap();
        assert_eq!(a.sealer("x").open("o", sealed).unwrap(), b"data");
        // No key at all, and a store that is sealed with no record.
        let none = keys(&tmp, "none", None, None, false);
        assert!(matches!(
            turn(&s, &none, None, false).await,
            Sealing::Locked(_)
        ));
        let empty = MemStore::new();
        assert!(matches!(
            turn(&empty, &none, None, true).await,
            Sealing::Locked(_)
        ));
    }

    #[tokio::test]
    async fn it_waits_for_nodes_that_cannot_read_it() {
        let tmp = TempDir::new().unwrap();
        let s = MemStore::new();
        let a = keys(&tmp, "a", None, Some(1), false);
        let old = async { vec!["old-1".to_string()] };
        let e = settle(&s, "dep-1", &a, None, false, old).await.err();
        assert!(e.unwrap().contains("old-1"));
        assert_eq!(pinned(&s).await, None);
        // A record of a later version: this node leads nothing.
        s.put(PIN, br#"{"v":2,"key":"x"}"#, Cond::IfAbsent)
            .await
            .unwrap();
        assert!(matches!(
            turn(&s, &a, None, false).await,
            Sealing::Locked(_)
        ));
    }
}
