//! What a store with a [`Sealer`] writes to the bucket.
//!
//! - A snapshot or a segment is sealed as a whole, under a name that ends
//!   with [`SEALED`]: so a list of names shows what is still clear.
//! - The manifest is one JSON object with the sealed manifest in it. Its
//!   other field is a text where an earlier version reads a number, so that
//!   version stops with this text before it changes anything.
//!
//! The epoch of the fence and the names of the objects stay readable.

use std::sync::Arc;

use data_encoding::BASE64;
use serde::{Deserialize, Serialize};

use crate::{Error, Manifest};

/// How the name of a sealed object ends.
pub const SEALED: &str = ".sealed";

/// Seals the objects of one space. The store knows nothing of keys: it gives
/// each object's name, and the sealer binds the data to it.
pub trait Sealer: Send + Sync {
    fn seal(&self, object: &str, data: &[u8]) -> Result<Vec<u8>, String>;
    fn open(&self, object: &str, sealed: Vec<u8>) -> Result<Vec<u8>, OpenError>;
}

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum OpenError {
    /// The data may be good, but this node has no key for it.
    #[error("{0}")]
    NoKey(String),
    /// The key is there and the data does not open: it was changed, or it
    /// was sealed for another object.
    #[error("{0}")]
    Bad(String),
}

/// What an earlier version shows when it finds a sealed store.
const TOO_OLD: &str = "the store of this deployment is encrypted, and this version of Ether cannot read it: install the version that the other nodes run";

#[derive(Serialize, Deserialize)]
struct Envelope {
    /// Always [`TOO_OLD`].
    last_seq: String,
    sealed: String,
}

pub(crate) type Seal = Option<Arc<dyn Sealer>>;

pub(crate) fn open(seal: &Seal, object: &str, data: Vec<u8>) -> Result<Vec<u8>, Error> {
    let Some(s) = seal else {
        return Err(Error::Locked("this node has no key for it".into()));
    };
    s.open(object, data).map_err(|e| match e {
        OpenError::NoKey(why) => Error::Locked(why),
        OpenError::Bad(why) => Error::Bucket(format!("{object}: {why}")),
    })
}

/// The text of a manifest in the bucket.
pub(crate) fn write_manifest(seal: &Seal, object: &str, m: &Manifest) -> Result<Vec<u8>, Error> {
    let clear = serde_json::to_vec(m)?;
    let Some(s) = seal else {
        return Ok(clear);
    };
    let sealed = s.seal(object, &clear).map_err(Error::Bucket)?;
    Ok(serde_json::to_vec(&Envelope {
        last_seq: TOO_OLD.into(),
        sealed: BASE64.encode(&sealed),
    })?)
}

/// A manifest from the bucket, and whether it was clear there.
pub(crate) fn read_manifest(
    seal: &Seal,
    object: &str,
    raw: &[u8],
) -> Result<(Manifest, bool), Error> {
    if raw.is_empty() {
        return Ok((Manifest::default(), false));
    }
    let Ok(e) = serde_json::from_slice::<Envelope>(raw) else {
        return Ok((serde_json::from_slice(raw)?, true));
    };
    let sealed = BASE64
        .decode(e.sealed.as_bytes())
        .map_err(|e| Error::Bucket(format!("{object}: {e}")))?;
    let m = serde_json::from_slice(&open(seal, object, sealed)?)?;
    Ok((m, false))
}
