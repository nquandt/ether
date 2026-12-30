//! The files that a run saves for people: one record for each version, and how
//! much of them a thread may have.

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::file_kind::FileKind;
use crate::model::Obj;

/// The largest file (`MAX_SAVED` in the runner).
pub const MAX_FILE: usize = 10 << 20;
/// All files of a thread together, with their versions.
pub const MAX_THREAD: u64 = 100 << 20;
/// The most files of a thread. Versions do not count.
pub const MAX_NAMES: usize = 100;
/// The versions that stay of a file: the oldest go.
pub const MAX_VERSIONS: usize = 20;

/// One version of a file that a run saved for people.
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct ThreadFile {
    pub id: String,
    pub thread: String,
    /// The run that saved it.
    pub run: String,
    /// The name of who saved it: the agent, or the Assistant.
    pub worker: String,
    /// The same name in the same thread is the same file.
    pub name: String,
    /// 1 for the first version of this name.
    pub version: u32,
    pub kind: FileKind,
    /// The media type that the node found in the bytes.
    pub content_type: String,
    pub size: u64,
    /// SHA-256 of the bytes, in hex.
    pub sha256: String,
    pub created: u64,
}

/// A version as the node keeps it.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SavedFile {
    #[serde(flatten)]
    pub file: ThreadFile,
    /// Where the bytes are (see `pieces::read_out` of `ether-core`).
    #[serde(default)]
    pub pieces: Vec<String>,
    /// The tool call that saved it.
    #[serde(default)]
    pub call: Option<String>,
}

impl Obj for SavedFile {
    const KIND: &'static str = "savedfile";
    fn id(&self) -> &str {
        &self.file.id
    }
    fn parent(&self) -> Option<&str> {
        Some(&self.file.thread)
    }
    fn sort(&self) -> i64 {
        self.file.created as i64
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The runner refuses a file that is too large before it reads it: both
    /// say the same limit.
    #[test]
    fn the_runner_has_the_same_limit() {
        let src = include_str!("../../../runner/src/saved.ts");
        assert!(src.contains("export const MAX_SAVED = 10 * 1024 * 1024;"));
        assert_eq!(MAX_FILE, 10 * 1024 * 1024);
    }
}
