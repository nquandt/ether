//! The import of a project from another tool: what the client sends, and how
//! much of it goes in one request.

use ether_data::parts::ToolLine;
use ether_data::types::{AuthorKind, ItemState};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// The largest file: with base64 it must go through `MAX_BODY` of the
/// server.
pub const MAX_FILE: usize = 5 << 20;
/// The most messages of one request.
pub const MAX_MESSAGES: usize = 200;

/// One message of an imported thread: a line of a file in `threads/`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct ImportMessage {
    /// The stable ID in the source.
    pub id: String,
    pub author: AuthorKind,
    /// For an agent: its name.
    #[serde(default)]
    pub name: String,
    pub text: String,
    /// ms since 1970. The messages of a thread have rising times.
    pub at: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<ToolLine>,
}

/// What a request did, or would do.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct Counts {
    pub added: u64,
    pub changed: u64,
    pub same: u64,
}

impl Counts {
    pub fn add(&mut self, o: Counts) {
        self.added += o.added;
        self.changed += o.changed;
        self.same += o.same;
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct ImportDone {
    /// The ID in Ether.
    pub id: String,
    pub counts: Counts,
}

/// A part of a thread. A long thread comes in more than one request, each
/// with the same head.
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct ImportThread {
    /// The kind of the source: "Claude Code".
    pub kind: String,
    /// The stable ID in the source.
    pub id: String,
    pub title: String,
    pub created: u64,
    pub updated: u64,
    /// The source ID of the thread that started this one.
    #[serde(default)]
    pub parent: Option<String>,
    /// At most 200.
    pub messages: Vec<ImportMessage>,
    #[serde(default)]
    pub dry_run: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct ImportFile {
    pub kind: String,
    /// The stable ID in the source.
    pub id: String,
    /// The source ID of the thread.
    pub thread: String,
    pub name: String,
    pub sha256: String,
    pub created: u64,
    /// The bytes as base64, at most 5 MB of them. Not needed in a dry run.
    #[serde(default)]
    pub content: String,
    #[serde(default)]
    pub dry_run: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct ImportItem {
    pub id: String,
    pub title: String,
    pub body: String,
    pub state: ItemState,
    pub created: u64,
    pub updated: u64,
    #[serde(default)]
    pub dry_run: bool,
}
