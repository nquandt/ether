use serde::{Deserialize, Serialize};

use crate::store::{Cond, ObjectStore, StoreError, Version};

/// The fenced object of a space. In the store this is the manifest that points
/// at the shipped log, so a write here decides what the space contains.
#[derive(Serialize, Deserialize)]
struct Fenced {
    epoch: u64,
    #[serde(with = "bytes_hex")]
    data: Vec<u8>,
}

#[derive(Debug, thiserror::Error)]
pub enum FenceError {
    /// A leader with a higher epoch claimed the object. This node is fenced.
    #[error("fenced: epoch {mine} is older than epoch {current}")]
    Fenced { mine: u64, current: u64 },
    /// The object changed after this node last read it, by a leader of the same
    /// epoch or by a claim. Read it again with [`Fence::claim`].
    #[error("conflict: the object changed")]
    Conflict,
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error("bad object: {0}")]
    Decode(#[from] serde_json::Error),
}

/// Writes to one object that only the current leader can make.
///
/// The new leader calls [`Fence::claim`] with its epoch. The claim writes the
/// epoch into the object, so the version that an older leader holds is gone,
/// and its next [`Fence::write`] is refused.
pub struct Fence<S> {
    store: S,
    key: String,
    epoch: u64,
    version: Option<Version>,
}

impl<S: ObjectStore> Fence<S> {
    /// Claims the object for `epoch` and returns the current data.
    pub async fn claim(store: S, key: &str, epoch: u64) -> Result<(Self, Vec<u8>), FenceError> {
        Self::claim_with(store, key, epoch, |data| Ok(data.to_vec())).await
    }

    /// [`Fence::claim`], but `read` looks at the current data first (empty if
    /// there is no object). An error of `read` ends the claim before it
    /// writes, so a node that cannot use the data does not fence the leader
    /// that can.
    pub async fn claim_with<T, E: From<FenceError>>(
        store: S,
        key: &str,
        epoch: u64,
        read: impl FnOnce(&[u8]) -> Result<T, E>,
    ) -> Result<(Self, T), E> {
        let current = store.get(key).await.map_err(FenceError::from)?;
        let (data, cond) = match current {
            None => (Vec::new(), Cond::IfAbsent),
            Some((raw, v)) => {
                let f: Fenced = serde_json::from_slice(&raw).map_err(FenceError::from)?;
                if f.epoch > epoch {
                    return Err(FenceError::Fenced {
                        mine: epoch,
                        current: f.epoch,
                    }
                    .into());
                }
                (f.data, Cond::IfMatch(v))
            }
        };
        let got = read(&data)?;
        let raw = serde_json::to_vec(&Fenced { epoch, data }).map_err(FenceError::from)?;
        let version = store.put(key, &raw, cond).await.map_err(map_conflict)?;
        let fence = Self {
            store,
            key: key.to_string(),
            epoch,
            version: Some(version),
        };
        Ok((fence, got))
    }

    /// The current data, without a claim; empty if there is no object.
    pub async fn read(store: &S, key: &str) -> Result<Vec<u8>, FenceError> {
        match store.get(key).await? {
            Some((raw, _)) => Ok(serde_json::from_slice::<Fenced>(&raw)?.data),
            None => Ok(Vec::new()),
        }
    }

    pub fn epoch(&self) -> u64 {
        self.epoch
    }

    /// Writes the data if this node still holds the object.
    pub async fn write(&mut self, data: &[u8]) -> Result<(), FenceError> {
        let raw = serde_json::to_vec(&Fenced {
            epoch: self.epoch,
            data: data.to_vec(),
        })?;
        let cond = match &self.version {
            Some(v) => Cond::IfMatch(v.clone()),
            None => Cond::IfAbsent,
        };
        match self.store.put(&self.key, &raw, cond).await {
            Ok(v) => {
                self.version = Some(v);
                Ok(())
            }
            Err(StoreError::Conflict) => match self.why_refused().await {
                // The object has this epoch: only this leader writes with
                // it, so it is an earlier write of this leader that landed
                // although its answer was lost (a timeout, a dropped
                // connection). Write over it once, from its version.
                Refused::Mine(v) => {
                    let v = self
                        .store
                        .put(&self.key, &raw, Cond::IfMatch(v))
                        .await
                        .map_err(map_conflict)?;
                    self.version = Some(v);
                    Ok(())
                }
                Refused::Not(e) => Err(e),
            },
            Err(e) => Err(e.into()),
        }
    }

    async fn why_refused(&self) -> Refused {
        let e = match self.store.get(&self.key).await {
            Ok(Some((raw, v))) => match serde_json::from_slice::<Fenced>(&raw) {
                Ok(f) if f.epoch > self.epoch => FenceError::Fenced {
                    mine: self.epoch,
                    current: f.epoch,
                },
                Ok(f) if f.epoch == self.epoch => return Refused::Mine(v),
                Ok(_) => FenceError::Conflict,
                Err(e) => e.into(),
            },
            Ok(None) => FenceError::Conflict,
            Err(e) => e.into(),
        };
        Refused::Not(e)
    }
}

/// Why a conditional write was refused.
enum Refused {
    /// The object holds a write with this fence's epoch, at this version.
    Mine(Version),
    Not(FenceError),
}

fn map_conflict(e: StoreError) -> FenceError {
    match e {
        StoreError::Conflict => FenceError::Conflict,
        e => FenceError::Store(e),
    }
}

mod bytes_hex {
    //! Bytes as a hex string, so the fenced object stays readable JSON.
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(b: &[u8], s: S) -> Result<S::Ok, S::Error> {
        let hex: String = b.iter().map(|x| format!("{x:02x}")).collect();
        s.serialize_str(&hex)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
        let s = String::deserialize(d)?;
        if s.len() % 2 != 0 {
            return Err(serde::de::Error::custom("odd hex length"));
        }
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).map_err(serde::de::Error::custom))
            .collect()
    }
}
