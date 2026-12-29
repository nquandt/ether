//! The key for the secret files of a checkpoint, as a setting.

use data_encoding::BASE64;

/// The value of `ETHER_CHECKPOINT_KEY`. It never shows in `Debug` output.
#[derive(Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct CheckpointKey([u8; 32]);

impl std::fmt::Debug for CheckpointKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("CheckpointKey(***)")
    }
}

impl TryFrom<String> for CheckpointKey {
    type Error = String;
    fn try_from(s: String) -> Result<Self, String> {
        BASE64
            .decode(s.trim().as_bytes())
            .ok()
            .and_then(|b| b.try_into().ok())
            .map(CheckpointKey)
            .ok_or_else(|| "the checkpoint key must be the base64 of 32 random bytes".to_string())
    }
}

impl CheckpointKey {
    pub fn bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

impl From<CheckpointKey> for String {
    fn from(k: CheckpointKey) -> String {
        BASE64.encode(&k.0)
    }
}
