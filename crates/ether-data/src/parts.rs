//! Small types and texts inside the stored objects. Each belongs to one part
//! of Ether, which names it again (`pub use`).

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::sandbox::SandboxKind;

/// The limits of one run on the Git route. A call over a limit fails with
/// the reason (413 or 429), and a stream over its cap is cut.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
pub struct GitLimits {
    /// The largest push request body, in bytes. Default 512 MiB.
    #[serde(default = "default_max_push_bytes")]
    pub max_push_bytes: u64,
    /// The largest answer to one fetch, in bytes. Default 4 GiB.
    #[serde(default = "default_max_fetch_bytes")]
    pub max_fetch_bytes: u64,
    /// The most Git calls of one run open at the same time. Default 4.
    #[serde(default = "default_max_open")]
    pub max_open: u32,
}

impl Default for GitLimits {
    fn default() -> Self {
        GitLimits {
            max_push_bytes: default_max_push_bytes(),
            max_fetch_bytes: default_max_fetch_bytes(),
            max_open: default_max_open(),
        }
    }
}

impl GitLimits {
    /// These limits, narrowed by `other`: the lower value of each. A setting
    /// can only narrow, never widen.
    pub fn narrow(self, other: Option<GitLimits>) -> GitLimits {
        match other {
            None => self,
            Some(o) => GitLimits {
                max_push_bytes: self.max_push_bytes.min(o.max_push_bytes),
                max_fetch_bytes: self.max_fetch_bytes.min(o.max_fetch_bytes),
                max_open: self.max_open.min(o.max_open),
            },
        }
    }
}

fn default_max_push_bytes() -> u64 {
    512 * 1024 * 1024
}

fn default_max_fetch_bytes() -> u64 {
    4 * 1024 * 1024 * 1024
}

fn default_max_open() -> u32 {
    4
}

/// What a run needs of the node that takes it. Empty: any node.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct Needs {
    /// A sandbox kind.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<SandboxKind>,
    /// An image (the node's pinned one when none).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<String>,
    /// Labels that the node must have, every one.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub labels: Vec<String>,
}

impl Needs {
    pub fn is_empty(&self) -> bool {
        self.kind.is_none() && self.image.is_none() && self.labels.is_empty()
    }

    /// The needs in words, for example `kind microsandbox, label gpu`.
    pub fn words(&self) -> String {
        let mut out = Vec::new();
        if let Some(k) = self.kind {
            out.push(format!("kind {}", crate::sandbox::kind_name(k)));
        }
        if let Some(i) = &self.image {
            out.push(format!("image {i}"));
        }
        for l in &self.labels {
            out.push(format!("label {l}"));
        }
        out.join(", ")
    }
}

/// The state of a device sign-in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum SignInState {
    /// Waiting for the person to enter the code on GitHub.
    Pending,
    SignedIn,
    Failed,
    /// The code expired before the person entered it.
    Expired,
    Cancelled,
}

/// How much of the gateway's count is in a run's books.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Counted {
    pub tokens: u64,
    pub micros: u64,
    /// The run's `tokens` after the last booking. Another value then: a node
    /// of a version before this count booked the calls since.
    pub run_tokens: u64,
}

/// Why a personal chat of a team does not start on a shared model.
pub const OWN_MODEL: &str = "a personal chat uses a model of your own, not the shared models of the agents: add one in Settings, My models";

/// Why nothing starts for a person who left the Entra groups, or whom an
/// owner removed.
pub const INACTIVE: &str = "this person has no access to this Ether any more";

/// Why no message or run is written in an imported thread.
pub const READ_ONLY: &str =
    "this thread is history from another tool: start a new thread to go on with it";

/// A tool call of an imported thread, as a line.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ToolLine {
    /// What it did, in one line: "Ran `cargo test`".
    pub title: String,
    /// The whole shell command, when the title has only its start.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(default)]
    pub failed: bool,
    /// The size of the output in bytes.
    #[serde(default)]
    pub size: u64,
    /// The output, only if the person asked the converter for it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
    /// The thread that this call started: its source ID in a bundle, its
    /// thread ID in Ether.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread: Option<String>,
}

/// The most helpers that a setting can allow at the same time.
pub const MOST: u32 = 3;

pub fn most() -> u32 {
    MOST
}

/// Why nobody writes in the thread of a local session from the web app now.
pub const IN_THE_TERMINAL: &str =
    "this session runs in a terminal: write there, or resume it with `ether chat --resume`";

/// The answer to a write in an archived project.
pub const ARCHIVED: &str =
    "this project is archived, so it is read-only: unarchive it to change it";

/// Why a person cannot write to a helper.
pub const FOR_ITS_PARENT: &str =
    "this subagent works for another agent: write in the thread of the agent that started it";

pub const WAIT: &str = "ether_subagent_wait";

pub const LEGACY_WAIT: &str = "ether_helper_wait";

pub fn subagents_on() -> bool {
    true
}

/// The limits of one run on the model gateway. A run over a limit gets an
/// error with the reason, which its run log shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GatewayLimits {
    /// The most calls that one run makes on the gateway, over all its
    /// resumes (429 after it). Default 2,000.
    #[serde(default = "default_max_calls")]
    pub max_calls: u64,
    /// The largest request body, in bytes (413 above it). Default 32 MiB:
    /// Pi sends the whole conversation at each call and keeps each image up
    /// to 4.5 MiB, so a few images in the history pass 8 MiB; 32 MB is also
    /// the most that the Anthropic API takes.
    #[serde(default = "default_max_request_bytes")]
    pub max_request_bytes: u64,
    /// The longest time, in seconds, that one call waits for a model service
    /// that is over its rate limit (see `ether-model-gateway`). Then the run
    /// fails. Default 30 minutes; 0: do not wait.
    #[serde(default = "default_max_wait_secs")]
    pub max_wait_secs: u64,
}

impl Default for GatewayLimits {
    fn default() -> Self {
        GatewayLimits {
            max_calls: default_max_calls(),
            max_request_bytes: default_max_request_bytes(),
            max_wait_secs: default_max_wait_secs(),
        }
    }
}

fn default_max_wait_secs() -> u64 {
    30 * 60
}

fn default_max_calls() -> u64 {
    2_000
}
fn default_max_request_bytes() -> u64 {
    32 * 1024 * 1024
}
