//! The computers where a person starts a local session from the web app.

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// The most folders that a person permits on a computer.
pub const MAX_FOLDERS: usize = 50;

/// The most folders that a computer shows below the permitted ones.
pub const MAX_FOUND: usize = 300;

/// A computer where the person can start a local session.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct Computer {
    pub id: String,
    pub name: String,
    pub folders: Vec<String>,
    /// A start is permitted in each folder below these.
    #[serde(default)]
    pub below: Vec<Below>,
    /// It takes a start now.
    pub connected: bool,
}

/// A folder of a computer with many projects in it. The person can start in
/// each folder below it, but not in itself.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct Below {
    pub folder: String,
    /// The first folders that the computer found there, with their full
    /// paths. There can be more.
    pub found: Vec<String>,
}

/// What the computer says about itself.
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct ComputerHere {
    pub name: String,
    pub folders: Vec<String>,
    /// An older `ether` does not have it.
    #[serde(default)]
    pub below: Vec<Below>,
}

/// One line for the computer: a start waits.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Waits {
    pub start: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct NewWebStart {
    /// A new ID that the web app makes: small letters, digits and `-`. The
    /// same ID again is the same start.
    pub id: String,
    #[serde(flatten)]
    pub what: WebStartWhat,
}

/// The session that the person wants.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct WebStartWhat {
    /// One of the folders of the computer, or a path below one of `below`.
    /// It can start with `~/`.
    pub folder: String,
    /// A model backend; else the person's first one.
    #[serde(default)]
    pub backend: Option<String>,
    /// A model of it; else its default one.
    #[serde(default)]
    pub model: Option<String>,
    /// The first message.
    pub text: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum WebStartStage {
    /// The computer did not take it yet.
    Waiting,
    /// The computer starts the agent.
    Starting,
    /// The thread is there.
    Started,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct WebStartNow {
    pub stage: WebStartStage,
    /// The thread of a session that started.
    pub thread: Option<String>,
    /// Why it did not start.
    pub problem: Option<String>,
}

impl WebStartNow {
    pub fn at(stage: WebStartStage) -> WebStartNow {
        WebStartNow {
            stage,
            thread: None,
            problem: None,
        }
    }

    pub fn failed(why: impl Into<String>) -> WebStartNow {
        WebStartNow {
            problem: Some(why.into()),
            ..WebStartNow::at(WebStartStage::Failed)
        }
    }
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct WebStartFailed {
    pub problem: String,
}

/// Whether `id` can be an ID here. It is a file name on the computer, and an
/// argument of the agent.
pub fn is_id(id: &str) -> bool {
    let good = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit();
    let ends = id.starts_with(good) && id.ends_with(good);
    ends && (8..=64).contains(&id.len()) && id.chars().all(|c| good(c) || c == '-')
}
