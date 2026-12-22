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

use aws_lc_rs::aead::{Aad, NONCE_LEN, Nonce};
use ether_bucket::Bucket;
use ether_lease::{Cond, ObjectStore, StoreError};
use ether_store::{OpenError, Sealer};
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::checkpoint_key::{Key, Keys, id_of};
use crate::runner_token::hmac;
use crate::spaces::Spaces;
use crate::step_files::{SEALED, aead};

/// The record in the referee.
pub const PIN: &str = "store-key.json";
/// The capability of a node that reads sealed stores.
pub const CAP_SEAL: &str = "seal/1";
/// The environment variable of the `seal_store` setting.
pub const ENV: &str = "ETHER_SEAL_STORE";
/// How a sealed object starts; the last byte is the format version.
const MAGIC: &[u8; 8] = b"ethseal1";
/// What a space key is for.
const LABEL: &str = "ether space store v1";
const KEY_ID: usize = 16;
const HEAD: usize = MAGIC.len() + KEY_ID + NONCE_LEN;
/// Objects that are replaced at the same time.
const AT_ONCE: usize = 8;

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Pin {
    v: u32,
    /// The ID of the key (see [`id_of`]).
    key: String,
}

/// What this node does with the stores in the bucket.
#[derive(Clone, Default)]
pub enum Sealing {
    /// The deployment does not seal its stores.
    #[default]
    Clear,
    On(Arc<StoreKeys>),
    /// The stores are sealed and this node cannot open them: why.
    Locked(String),
}

/// The keys of the stores, the one to seal with first.
#[derive(PartialEq, Eq)]
pub struct StoreKeys {
    deployment: String,
    keys: Vec<Key>,
}

impl StoreKeys {
    pub fn new(deployment: &str, keys: Vec<Key>) -> Self {
        StoreKeys {
            deployment: deployment.to_string(),
            keys,
        }
    }

    pub fn sealer(&self, space: &str) -> SpaceSealer {
        // JSON keeps the parts apart.
        let what = json!([LABEL, self.deployment, space]).to_string();
        SpaceSealer {
            deployment: self.deployment.clone(),
            space: space.to_string(),
            keys: self
                .keys
                .iter()
                .map(|k| (id_of(k), hmac(k, what.as_bytes())))
                .collect(),
        }
    }
}

/// Seals and opens the objects of one space.
pub struct SpaceSealer {
    deployment: String,
    space: String,
    /// The ID of each deployment key, and the space's key from it.
    keys: Vec<(String, Key)>,
}

impl SpaceSealer {
    fn aad(&self, object: &str) -> Vec<u8> {
        json!([LABEL, self.deployment, self.space, object])
            .to_string()
            .into_bytes()
    }
}

impl Sealer for SpaceSealer {
    fn seal(&self, object: &str, data: &[u8]) -> Result<Vec<u8>, String> {
        let (id, key) = self.keys.first().ok_or("no key for the store")?;
        let id = data_encoding::HEXLOWER
            .decode(id.as_bytes())
            .map_err(|e| e.to_string())?;
        let mut nonce = [0u8; NONCE_LEN];
        getrandom::fill(&mut nonce).map_err(|_| "no random source")?;
        let mut out = Vec::with_capacity(HEAD + data.len() + 16);
        out.extend_from_slice(MAGIC);
        out.extend_from_slice(&id);
        out.extend_from_slice(&nonce);
        out.extend_from_slice(data);
        let tag = aead(key)
            .seal_in_place_separate_tag(
                Nonce::assume_unique_for_key(nonce),
                Aad::from(self.aad(object)),
                &mut out[HEAD..],
            )
            .map_err(|_| "the data could not be sealed")?;
        out.extend_from_slice(tag.as_ref());
        Ok(out)
    }

    fn open(&self, object: &str, mut sealed: Vec<u8>) -> Result<Vec<u8>, OpenError> {
        let bad = || {
            OpenError::Bad("it does not open: it was changed, or it was sealed for another place or deployment".into())
        };
        if sealed.len() < HEAD || !sealed.starts_with(&MAGIC[..7]) {
            return Err(bad());
        }
        if sealed[..8] != MAGIC[..] {
            return Err(OpenError::NoKey(
                "a newer version of Ether wrote it: update this node".into(),
            ));
        }
        let id = data_encoding::HEXLOWER.encode(&sealed[MAGIC.len()..][..KEY_ID]);
        let Some((_, key)) = self.keys.iter().find(|(i, _)| *i == id) else {
            return Err(OpenError::NoKey(no_key(&id)));
        };
        let nonce =
            Nonce::try_assume_unique_for_key(&sealed[HEAD - NONCE_LEN..HEAD]).map_err(|_| bad())?;
        let len = aead(key)
            .open_in_place(nonce, Aad::from(self.aad(object)), &mut sealed[HEAD..])
            .map_err(|_| bad())?
            .len();
        sealed.drain(..HEAD);
        sealed.truncate(len);
        Ok(sealed)
    }
}

fn no_key(id: &str) -> String {
    format!(
        "this node does not have the key {id}. Give it the key that the deployment had (the Key Vault secret or ETHER_CHECKPOINT_KEY, or the file checkpoint.key), or start a node that has it"
    )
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

/// Removes the clear objects of a space whose store is sealed: deletes its
/// old snapshots and segments, and replaces each clear piece of a step file
/// by a sealed one. Returns how many it found.
pub(crate) async fn clean(spaces: &Spaces, space: &str) -> Result<usize, StoreError> {
    let Some(sealer) = spaces.sealer(space) else {
        return Ok(0);
    };
    let other = |e: String| StoreError::Io(std::io::Error::other(e));
    let bucket = spaces.bucket();
    let old = crate::spaces::Store::clear_objects(&bucket, space, sealer.clone())
        .await
        .map_err(|e| other(e.to_string()))?;
    let pieces: Vec<String> = bucket
        .list(&format!("files/{space}/"))
        .await?
        .into_iter()
        .filter(|k| crate::step_files::is_clear(k))
        .collect();
    let n = old.len() + pieces.len();
    let mut work = futures_util::stream::iter(old.into_iter().map(|k| (k, false)))
        .chain(futures_util::stream::iter(
            pieces.into_iter().map(|k| (k, true)),
        ))
        .map(|(k, piece)| {
            let sealer = &sealer;
            async move {
                // A move of the store copies its keys: no change meanwhile.
                let _gate = spaces.gate.read().await;
                let bucket = spaces.bucket();
                if piece {
                    seal_piece(&bucket, &**sealer, &k).await
                } else {
                    bucket.delete(&k).await
                }
            }
        })
        .buffer_unordered(AT_ONCE);
    while let Some(r) = work.next().await {
        r?;
    }
    Ok(n)
}

/// Puts a sealed copy next to a clear piece, then deletes the clear one.
async fn seal_piece(bucket: &Bucket, sealer: &dyn Sealer, key: &str) -> Result<(), StoreError> {
    let Some((data, _)) = bucket.get(key).await? else {
        return Ok(());
    };
    let other = |e: String| StoreError::Io(std::io::Error::other(e));
    let to = format!("{key}{SEALED}");
    let sealed = sealer.seal(&to, &data).map_err(other)?;
    match bucket.put(&to, &sealed, Cond::IfAbsent).await {
        Ok(_) => {}
        // From a pass that ended here. Only the same content counts.
        Err(StoreError::Conflict) => {
            let there = bucket.get(&to).await?.map(|(d, _)| sealer.open(&to, d));
            if !matches!(there, Some(Ok(d)) if d == data) {
                return Err(other(format!("{to} has other content than {key}")));
            }
        }
        Err(e) => return Err(e),
    }
    if bucket.get(key).await?.is_none() {
        // Its thread dropped the piece meanwhile.
        return bucket.delete(&to).await;
    }
    bucket.delete(key).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::checkpoint_key::Sources;
    use crate::step_files::CheckpointKey;
    use data_encoding::BASE64;
    use ether_lease::MemStore;
    use ether_trust::{CertBody, Spaces as Allowed};
    use tempfile::TempDir;

    fn sealer(key: u8, deployment: &str, space: &str) -> SpaceSealer {
        StoreKeys::new(deployment, vec![[key; 32]]).sealer(space)
    }

    #[test]
    fn an_object_opens_only_in_its_place_and_with_its_key() {
        let s = sealer(7, "dep-1", "team");
        let sealed = s.seal("spaces/team/x", b"SECRET").unwrap();
        assert!(!sealed.windows(6).any(|w| w == b"SECRET"));
        assert_ne!(sealed, s.seal("spaces/team/x", b"SECRET").unwrap());
        let open = |s: &SpaceSealer, at: &str| s.open(at, sealed.clone());
        assert_eq!(open(&s, "spaces/team/x").unwrap(), b"SECRET");
        // Another object, space or deployment: refused, and not as a
        // missing key.
        let bad = |r| assert!(matches!(r, Err(OpenError::Bad(_))), "{r:?}");
        bad(open(&s, "spaces/team/y"));
        bad(open(&sealer(7, "dep-1", "other"), "spaces/team/x"));
        bad(open(&sealer(7, "dep-2", "team"), "spaces/team/x"));
        for i in [HEAD - 1, HEAD, sealed.len() - 1] {
            let mut d = sealed.clone();
            d[i] ^= 1;
            bad(s.open("spaces/team/x", d));
        }
        bad(s.open("spaces/team/x", sealed[..20].to_vec()));
        bad(s.open("spaces/team/x", b"clear text".to_vec()));
        // Another key, or a later format: the data may be good.
        let no_key = |r| assert!(matches!(r, Err(OpenError::NoKey(_))), "{r:?}");
        no_key(open(&sealer(8, "dep-1", "team"), "spaces/team/x"));
        let mut later = sealed.clone();
        later[7] = b'2';
        no_key(s.open("spaces/team/x", later));
        // An older key still opens after the deployment seals with another.
        let two = StoreKeys::new("dep-1", vec![[8; 32], [7; 32]]).sealer("team");
        assert_eq!(open(&two, "spaces/team/x").unwrap(), b"SECRET");
    }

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

    /// Seal and open of a large snapshot. Run by hand:
    /// `cargo test --release -p ether --lib store_key -- --ignored --nocapture`.
    #[test]
    #[ignore = "a measurement"]
    fn how_long_a_large_snapshot_takes() {
        let s = sealer(7, "dep-1", "team");
        for size in [2 << 10, 100 << 20] {
            let data = vec![0x5a; size];
            let t = std::time::Instant::now();
            let sealed = s.seal("o", &data).unwrap();
            let sealing = t.elapsed();
            let t = std::time::Instant::now();
            assert_eq!(s.open("o", sealed).unwrap().len(), size);
            println!("{size} bytes: seal {sealing:?}, open {:?}", t.elapsed());
        }
    }
}
