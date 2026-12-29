//! How the objects of a space are sealed in the bucket. See
//! `docs/architecture.md`, "What the bucket shows".
//!
//! Each space has its own key, derived from one of the deployment's keys. A
//! sealed object names the key that sealed it, and it is bound to the
//! deployment, the space, its own name and the format, so it opens only in
//! its place. Where the keys come from: `ether::store_key`.

use std::sync::Arc;

use aws_lc_rs::aead::{AES_256_GCM, Aad, LessSafeKey, NONCE_LEN, Nonce, UnboundKey};
use ether_bucket::Bucket;
use ether_lease::{Cond, ObjectStore, StoreError};
use ether_store::{OpenError, Sealer};
use futures_util::StreamExt;
use serde_json::json;
use sha2::{Digest, Sha256};

use crate::spaces::Spaces;

/// A key as it seals: already derived for this use.
pub type Key = [u8; 32];

/// How the name of a piece ends in the bucket that is sealed with the key of
/// its space (see [`SpaceSealer`]). Its ref stays without it.
pub const SEALED: &str = ether_store::seal::SEALED;
/// A key's ID: it tells keys apart and gives nothing of the key away.
const ID_LABEL: &[u8] = b"ether step files key id v1";
/// How a sealed object starts; the last byte is the format version.
const MAGIC: &[u8; 8] = b"ethseal1";
/// What a space key is for.
const LABEL: &str = "ether space store v1";
const KEY_ID: usize = 16;
const HEAD: usize = MAGIC.len() + KEY_ID + NONCE_LEN;
/// Objects that are replaced at the same time.
const AT_ONCE: usize = 8;

/// HMAC-SHA256 (RFC 2104).
pub fn hmac(key: &[u8], msg: &[u8]) -> [u8; 32] {
    const BLOCK: usize = 64;
    let mut k = [0u8; BLOCK];
    if key.len() > BLOCK {
        k[..32].copy_from_slice(&Sha256::digest(key));
    } else {
        k[..key.len()].copy_from_slice(key);
    }
    let mut inner = Sha256::new();
    inner.update(k.map(|b| b ^ 0x36));
    inner.update(msg);
    let inner = inner.finalize();
    let mut outer = Sha256::new();
    outer.update(k.map(|b| b ^ 0x5c));
    outer.update(inner);
    outer.finalize().into()
}

pub fn id_of(key: &Key) -> String {
    data_encoding::HEXLOWER.encode(&hmac(key, ID_LABEL)[..16])
}

pub fn aead(key: &[u8; 32]) -> LessSafeKey {
    LessSafeKey::new(UnboundKey::new(&AES_256_GCM, key).expect("a key of 32 bytes"))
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

pub fn no_key(id: &str) -> String {
    format!(
        "this node does not have the key {id}. Give it the key that the deployment had (the Key Vault secret or ETHER_CHECKPOINT_KEY, or the file checkpoint.key), or start a node that has it"
    )
}

/// `p` or `s` (sealed) and 32 hex digits.
pub fn is_ref(r: &str) -> bool {
    r.len() == 33
        && matches!(r.as_bytes()[0], b'p' | b's')
        && r.bytes()
            .skip(1)
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Whether `key` is the object of a piece that anyone can read who reads the
/// bucket: not sealed for its owner, and not with the key of its space.
pub fn is_clear(key: &str) -> bool {
    key.rsplit('/')
        .next()
        .is_some_and(|r| is_ref(r) && r.starts_with('p'))
}

/// Removes the clear objects of a space whose store is sealed: deletes its
/// old snapshots and segments, and replaces each clear piece of a step file
/// by a sealed one. Returns how many it found.
pub async fn clean(spaces: &Spaces, space: &str) -> Result<usize, StoreError> {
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
        .filter(|k| is_clear(k))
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

    #[test]
    fn hmac_matches_rfc_4231_case_2() {
        let mac = hmac(b"Jefe", b"what do ya want for nothing?");
        assert_eq!(
            data_encoding::HEXLOWER.encode(&mac),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
    }

    /// Seal and open of a large snapshot. Run by hand:
    /// `cargo test --release -p ether-core --lib seal -- --ignored --nocapture`.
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
