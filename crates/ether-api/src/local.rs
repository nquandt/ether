//! A local session: what the terminal and the node of the person's space say
//! to each other.

use std::time::Duration;

use ether_data::parts::ToolLine;
use ether_data::types::{LocalQuestion, LocalSession};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::ToSchema;

use crate::tools::Tool;

/// The largest session of the agent that is saved, packed and plain.
pub const MAX_SESSION: (usize, usize) = (6 << 20, 32 << 20);

/// The longest name of a computer, a folder or a branch.
pub const MAX_LABEL: usize = 400;

/// An order that the terminal did not take in this time is void.
pub const VOID: Duration = Duration::from_secs(60);

/// What the terminal needs to start the agent.
#[derive(Serialize, Deserialize, ToSchema)]
pub struct LocalSetup {
    pub backend: String,
    /// The name of the backend.
    pub backend_name: String,
    pub model: String,
    /// Pi's name of the API that the model speaks.
    pub api: String,
    /// The model as an entry of Pi's model list.
    #[schema(value_type = Object)]
    pub entry: Value,
    #[schema(value_type = Vec<Object>)]
    pub tools: Vec<Tool>,
    /// What the instructions say about the session and its tools.
    pub rules: String,
    /// Other people run the servers of this Ether.
    pub company: bool,
    /// All models that the person can change to in the session, this one
    /// first.
    #[serde(default)]
    pub models: Vec<LocalModel>,
    /// The version of the node that answered.
    #[serde(default)]
    pub ether: Option<String>,
}

/// A model that the person can use in a local session.
#[derive(Clone, Serialize, Deserialize, ToSchema)]
pub struct LocalModel {
    pub backend: String,
    pub backend_name: String,
    pub model: String,
    pub api: String,
    /// The model as an entry of Pi's model list.
    #[schema(value_type = Object)]
    pub entry: Value,
}

/// The headers of a model call that name its model, percent-encoded: the
/// person can change it in the terminal at any time.
pub const BACKEND: &str = "x-ether-backend";

pub const MODEL: &str = "x-ether-model";

/// The header of a call of a helper tool with the ID of the call, the same one
/// when the call goes again: then it does nothing twice.
pub const CALL: &str = "x-ether-call";

#[derive(Serialize, Deserialize, ToSchema)]
pub struct LocalStart {
    /// The ID of the agent's session. The same key again continues the same
    /// thread.
    pub key: String,
    /// The first message, for the title.
    pub text: String,
    pub computer: String,
    pub folder: String,
    pub branch: Option<String>,
    pub commit: Option<String>,
    pub backend: Option<String>,
    pub model: Option<String>,
    /// The person may write, answer and stop from the web app.
    #[serde(default)]
    pub control: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct LocalStarted {
    pub thread: String,
    /// The number of this connection. A later start of the same session gets
    /// a higher one, and ends this one.
    pub conn: u64,
}

/// What the person does in the web app, for the terminal.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Order {
    Say { text: String },
    Answer { question: String, answer: String },
    Stop,
}

/// One line of the answer to `orders`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Numbered {
    /// It only goes up. The terminal names the last one when it asks again.
    pub n: u64,
    pub order: Order,
}

/// A session as Ether has it, to resume it.
#[derive(Serialize, Deserialize, ToSchema)]
pub struct LocalSaved {
    pub local: LocalSession,
    pub title: String,
    /// The agent's session (JSONL), without secrets of known shapes. None:
    /// it was not saved yet.
    pub session: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum LocalRole {
    Person,
    Agent,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct LocalMessage {
    /// An ID that the terminal makes. The same ID again replaces the
    /// message: its tool calls come one after the other.
    pub id: String,
    pub role: LocalRole,
    pub text: String,
    #[serde(default)]
    pub tools: Vec<ToolLine>,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct LocalEvents {
    pub conn: u64,
    #[serde(default)]
    pub messages: Vec<LocalMessage>,
    /// The agent works now.
    #[serde(default)]
    pub working: bool,
    /// What the agent asks the person now.
    #[serde(default)]
    pub question: Option<LocalQuestion>,
    /// An ID of the last turn that ended, if the person did not stop it.
    /// Requests can say it again.
    #[serde(default)]
    pub ended: Option<String>,
    /// The terminal ends the session.
    #[serde(default)]
    pub closed: bool,
    /// The agent does not run now. The computer starts it when the person
    /// writes.
    #[serde(default)]
    pub asleep: bool,
}

/// The first line of the answer to a model call, after empty lines while the
/// call waits. The body of the model's answer follows as it comes.
#[derive(Serialize, Deserialize)]
pub struct CallHead {
    pub status: u16,
    pub content_type: Option<String>,
    pub retry_after: Option<String>,
}

/// An item that is older than this goes out no more.
pub const LATE_MS: u64 = 60 * 60 * 1000;
