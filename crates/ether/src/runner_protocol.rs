//! The frames of the runner protocol: the node and `ether-runner` (in the
//! sandbox) on one WebSocket. The JSON Schema
//! [`runner/protocol/v1.schema.json`](../../../runner/protocol/v1.schema.json)
//! is the source; these types are checked against it in the tests below, and
//! the runner's TypeScript types are checked against it in its own tests.
//!
//! Changes are additive only: a new frame type or a new optional field. A
//! frame of a type that a side does not know gets `unknown`.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The newest protocol version of this node.
pub const VERSION: u64 = 2;
/// The versions this node speaks; a connection uses the highest it shares
/// with the runner. Version 2 adds `moved` and the epoch in `welcome`.
pub const VERSIONS: &[u64] = &[1, 2];
/// The schema, as the runner has it.
pub const SCHEMA: &str = include_str!("../../../runner/protocol/v1.schema.json");

/// Runner to node.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Up {
    Hello(Hello),
    Text {
        seq: u64,
        delta: String,
    },
    Message {
        seq: u64,
        text: String,
        tokens: u64,
        cost: f64,
        stop_reason: String,
        error: Option<String>,
    },
    ToolStart {
        seq: u64,
        id: String,
        name: String,
        #[serde(default)]
        args: Value,
    },
    ToolEnd {
        seq: u64,
        id: String,
        name: String,
        #[serde(default)]
        args: Value,
        result: String,
        is_error: bool,
    },
    /// A command of the agent gives no output for `quiet_ms`. None: it gives
    /// output again. A runner before 0.1.35 does not say it.
    ToolQuiet {
        seq: u64,
        id: String,
        quiet_ms: Option<u64>,
    },
    /// A step of the runner's own setup (the project's tools).
    Setup {
        seq: u64,
        state: SetupState,
        title: String,
        detail: Option<String>,
        /// Which part of the start it is (see [`crate::start_steps`]). None
        /// from a runner before 0.1.21: the tools.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        what: Option<String>,
    },
    Settled {
        seq: u64,
        aborted: bool,
        /// How many messages the agent read after the prompt of the turn.
        /// None from a runner before 0.1.35.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        steers: Option<u64>,
    },
    Error {
        seq: u64,
        reason: String,
    },
    Parked {
        seq: u64,
        ckpt: Option<u64>,
    },
    Shipped {
        seq: u64,
        head: Option<String>,
        pushed: bool,
        error: Option<String>,
        /// New secret files that the commit leaves out.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        kept_out: Vec<String>,
        /// One for each repository of a stage with a list; the fields above
        /// are then empty.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        repos: Option<Vec<ShippedRepo>>,
    },
    /// The answer to `next`: ready for the turn of `run` at `head`, or why
    /// not (the node then uses a new sandbox).
    Ready {
        seq: u64,
        run: String,
        head: Option<String>,
        error: Option<String>,
    },
    ToolCall {
        seq: u64,
        call: String,
        name: String,
        #[serde(default)]
        args: Value,
    },
    Ckpt {
        seq: u64,
        part: u64,
        parts: u64,
        sha256: String,
        data: String,
    },
    ModelCall {
        call: String,
        path: String,
        query: Option<String>,
        #[serde(default)]
        headers: std::collections::BTreeMap<String, String>,
        body: String,
    },
    /// A Git smart HTTP call from the runner's loopback forward, sent to the
    /// node's Git route. The body follows in `git_body` frames, then
    /// `git_end`; the answer comes back as `model_head`, `model_body` and
    /// `model_end` with the same `call`.
    GitCall {
        call: String,
        method: String,
        /// The path after `/git/<run token>/`, as sent.
        path: String,
        query: Option<String>,
        #[serde(default)]
        headers: std::collections::BTreeMap<String, String>,
    },
    GitBody {
        call: String,
        data: String,
    },
    GitEnd {
        call: String,
    },
    /// A piece of the step files for the store (see [`crate::step_files`]);
    /// answered with `file_ref`.
    FilePut {
        call: String,
        sealed: bool,
        data: String,
    },
    /// Asks for a piece of the run's thread; answered with `file_data`.
    FileGet {
        call: String,
        r#ref: String,
    },
    Ping,
    Pong,
    Unknown {
        op: String,
    },
}

impl Up {
    /// The sequence of a durable frame (events, tool calls, checkpoints).
    pub fn seq(&self) -> Option<u64> {
        match self {
            Up::Text { seq, .. }
            | Up::Message { seq, .. }
            | Up::ToolStart { seq, .. }
            | Up::ToolEnd { seq, .. }
            | Up::ToolQuiet { seq, .. }
            | Up::Setup { seq, .. }
            | Up::Settled { seq, .. }
            | Up::Error { seq, .. }
            | Up::Parked { seq, .. }
            | Up::Shipped { seq, .. }
            | Up::Ready { seq, .. }
            | Up::ToolCall { seq, .. }
            | Up::Ckpt { seq, .. } => Some(*seq),
            Up::Hello(_)
            | Up::ModelCall { .. }
            | Up::GitCall { .. }
            | Up::GitBody { .. }
            | Up::GitEnd { .. }
            | Up::FilePut { .. }
            | Up::FileGet { .. }
            | Up::Ping
            | Up::Pong
            | Up::Unknown { .. } => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SetupState {
    Running,
    Done,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Hello {
    pub versions: Vec<u64>,
    pub run: String,
    pub epoch: u64,
    pub runner: RunnerInfo,
    pub harness: HarnessInfo,
    pub image: Option<String>,
    pub ack: u64,
    pub ops: Vec<String>,
    pub state: RunnerState,
    /// The dials since the start, or since the connection broke. None from a
    /// runner before 0.1.10.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dials: Option<Dials>,
}

/// How the runner's dials went until the one of this hello opened. Numbers
/// only: the node logs them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Dials {
    pub count: u64,
    /// No answer, or no `welcome`, until now.
    pub unanswered: u64,
    /// Failed or closed.
    pub failed: u64,
    /// From the first dial to the hello.
    pub ms: u64,
}

impl std::fmt::Display for Dials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} dials in {} ms: {} with no answer, {} failed",
            self.count, self.ms, self.unanswered, self.failed
        )
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RunnerInfo {
    pub version: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HarnessInfo {
    pub name: String,
    pub version: String,
    pub session_formats: Vec<u64>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct RunnerState {
    pub staged: bool,
    pub turn: Option<String>,
    #[serde(default)]
    pub pending_tools: Vec<String>,
    #[serde(default)]
    pub parked: bool,
}

/// The body of a checkpoint, inside its `ckpt` parts.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Checkpoint {
    pub harness: String,
    pub format: u64,
    pub reason: CkptReason,
    /// The harness's session, opaque to the node.
    pub session: Option<String>,
    pub base: Option<String>,
    pub start: Option<String>,
    pub diff_base: String,
    pub diff_start: String,
    pub numstat: String,
    pub sha_session: String,
    pub sha_diff_base: String,
    pub sha_diff_start: String,
    /// The step's files; none from a runner without them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub files: Option<CheckpointFiles>,
    /// One for each repository of a stage with a list; the points and diffs
    /// above are then empty. One that is not here keeps what an earlier
    /// checkpoint saved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repos: Option<Vec<CheckpointRepo>>,
}

/// What was shipped of one repository: one that fails does not stop the
/// others.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ShippedRepo {
    pub folder: String,
    pub head: Option<String>,
    pub pushed: bool,
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub kept_out: Vec<String>,
    /// The commits of the run branch. None from a runner before 0.1.21.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commits: Option<u32>,
}

/// The change of one repository, in a checkpoint.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CheckpointRepo {
    pub folder: String,
    pub base: Option<String>,
    pub start: Option<String>,
    pub diff_base: String,
    pub diff_start: String,
    pub numstat: String,
    /// Of a helper: the numstat of what it changed itself, without the change
    /// that it started with. None when the runner cannot tell.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub own: Option<String>,
}

/// The refs of the pieces of a step's manifest.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CheckpointFiles {
    pub manifest: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CkptReason {
    Message,
    Tool,
    Park,
}

/// Node to runner.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Down {
    Welcome {
        version: u64,
        ops: Vec<String>,
        ack: u64,
        /// Version 2: the run's lease epoch now.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        epoch: Option<u64>,
    },
    Refused {
        code: RefuseCode,
        reason: String,
    },
    Stage(Box<Stage>),
    /// The next run of the thread uses this kept sandbox. `stage` is a
    /// [`Down::Stage`].
    Next {
        run: String,
        stage: Box<Down>,
    },
    Turn {
        id: String,
        text: String,
    },
    Steer {
        text: String,
    },
    Park,
    Ship {
        message: String,
    },
    Cancel,
    Stop,
    Superseded,
    /// Version 2: dial the stable name again after `after_ms`.
    Moved {
        after_ms: u64,
    },
    Ack {
        seq: u64,
    },
    ToolResult {
        call: String,
        text: String,
        is_error: bool,
        /// The change of a helper: the runner merges it into the work folder
        /// and answers with how that ended, in place of `text`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        take: Option<Vec<TakeRepo>>,
    },
    ModelHead {
        call: String,
        status: u16,
        content_type: Option<String>,
    },
    ModelBody {
        call: String,
        data: String,
    },
    ModelEnd {
        call: String,
        error: Option<String>,
    },
    /// The new ref of a stored piece, or `no_key`, `size` or `store`.
    FileRef {
        call: String,
        r#ref: Option<String>,
        error: Option<String>,
    },
    /// A piece, or `missing`, `sealed` or `store`.
    FileData {
        call: String,
        data: Option<String>,
        error: Option<String>,
    },
    Ping,
    Pong,
    Unknown {
        op: String,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RefuseCode {
    /// No protocol version in common.
    Version,
    /// The epoch is older than the run's current one.
    Fenced,
    /// The hello's run or epoch is not the one of the runner token.
    Run,
    /// The first frame was not a hello.
    Hello,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Stage {
    pub work: String,
    pub instructions: String,
    pub model: String,
    /// The model in Pi's `models.json` (see [`crate::pi_models::entry`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_entry: Option<Value>,
    pub api: String,
    pub tools: Vec<Tool>,
    pub session: Option<SavedSession>,
    pub answer: Option<String>,
    pub restore: Option<String>,
    /// Filled by the Git route; free-form until then.
    pub git: Option<Value>,
    pub diff: Option<SavedDiff>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub files: Option<StageFiles>,
    /// The run's repositories, each in its own folder; `git` and `diff` are
    /// then none. Only to a runner that says [`REPOS`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repos: Option<Vec<StageRepo>>,
    /// Only a `ship` follows, and no turn: no project setup, no harness.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ship_only: bool,
    /// The project's setup command, after the install of the tools.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub setup: Option<StageSetup>,
}

/// The setup command of a stage.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StageSetup {
    pub command: String,
    pub limit_ms: u64,
}

/// The ability of a runner to run [`Stage::setup`].
pub const SETUP_COMMAND: &str = "setup_command";
/// The ability of a node, in the `ops` of its `welcome`, to take `setup`
/// frames for the clone and for the end of the start.
pub const START: &str = "start";
/// The same: it takes `tool_quiet` frames.
pub const TOOL_QUIET: &str = "tool_quiet";

/// The ability of a runner, in the `ops` of its `hello`, to take
/// [`Stage::repos`].
pub const REPOS: &str = "repos";

/// The ability of a runner, in the `ops` of its `hello`, to merge the change
/// of a helper ([`Down::ToolResult`]).
pub const TAKE: &str = "take";

/// The change of a helper in one repository: the refs of two patches against
/// the commit `start`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TakeRepo {
    pub folder: String,
    pub start: String,
    /// What the helper started with; empty: no change.
    pub before: Vec<String>,
    /// What it has now.
    pub after: Vec<String>,
    /// The local branch that gets the work of the helper. An older runner
    /// makes none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
}

/// A repository of a stage.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StageRepo {
    pub folder: String,
    pub remote: String,
    pub base: String,
    pub branch: String,
    pub author: GitAuthor,
    pub diff: Option<SavedDiff>,
    /// The saved change and commits belong to this run's branch.
    pub change: bool,
    /// The last message kept its changes here: no branch on the remote has
    /// them.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub kept: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GitAuthor {
    pub name: String,
    pub email: String,
}

/// The step files of a stage: the newest manifest, and what the node takes
/// (see [`crate::step_files`]).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StageFiles {
    pub manifest: Option<Vec<String>>,
    /// The saved change and commits belong to this run's branch.
    pub change: bool,
    /// Secret files can be sealed.
    pub secrets: bool,
    pub max_file: u64,
    pub max_total: u64,
    pub max_secret: u64,
    pub max_count: u64,
    pub max_pack: u64,
    /// The run is a helper: the runner keeps the change that it started with.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub helper: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Tool {
    pub name: String,
    pub description: String,
    pub parameters: Value,
    /// The node's gateway tool that answers this tool (`ether/<route>` on
    /// the gateway, such as `recall`): the runner sends each call as a
    /// `model_call` on that path, which the node answers with the run token
    /// bound to the connection. None: a durable `tool_call` that the run
    /// answers (such as `ask_person`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SavedSession {
    pub harness: String,
    pub format: u64,
    pub data: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SavedDiff {
    pub base: String,
    pub start: String,
    pub patch: String,
}

/// The frame types this node knows, sent in `welcome`.
pub const UP_TYPES: &[&str] = &[
    "hello",
    "text",
    "message",
    "tool_start",
    "tool_end",
    "tool_quiet",
    "setup",
    "settled",
    "error",
    "parked",
    "shipped",
    "ready",
    "tool_call",
    "ckpt",
    "model_call",
    "git_call",
    "git_body",
    "git_end",
    "file_put",
    "file_get",
    "ping",
    "pong",
    "unknown",
];
pub const DOWN_TYPES: &[&str] = &[
    "welcome",
    "refused",
    "stage",
    "next",
    "turn",
    "steer",
    "park",
    "ship",
    "cancel",
    "stop",
    "superseded",
    "moved",
    "ack",
    "tool_result",
    "model_head",
    "model_body",
    "model_end",
    "file_ref",
    "file_data",
    "ping",
    "pong",
    "unknown",
];

/// What a text frame from the runner is.
#[derive(Debug, PartialEq)]
pub enum Parsed {
    Frame(Box<Up>),
    /// A type this node does not know: answer `unknown`.
    Unknown(String),
    /// Not a frame at all.
    Bad(String),
}

pub fn parse_up(text: &str) -> Parsed {
    let v: Value = match serde_json::from_str(text) {
        Ok(v) => v,
        Err(e) => return Parsed::Bad(e.to_string()),
    };
    let Some(t) = v["type"].as_str() else {
        return Parsed::Bad("a frame without a type".into());
    };
    if !UP_TYPES.contains(&t) {
        return Parsed::Unknown(t.to_string());
    }
    match serde_json::from_value::<Up>(v) {
        Ok(u) => Parsed::Frame(Box::new(u)),
        Err(e) => Parsed::Bad(e.to_string()),
    }
}

/// A small JSON Schema check, enough for the protocol schema: `type`,
/// `const`, `enum`, `required`, `properties`, `additionalProperties`,
/// `items`, `minimum`, `oneOf` and local `$ref`. Used by the tests on this
/// side; the runner has the same check in TypeScript.
pub fn check(schema: &Value, root: &Value, v: &Value) -> Result<(), String> {
    if let Some(r) = schema["$ref"].as_str() {
        let name = r
            .strip_prefix("#/$defs/")
            .ok_or_else(|| format!("ref {r}"))?;
        return check(&root["$defs"][name], root, v);
    }
    if let Some(alts) = schema["oneOf"].as_array() {
        let ok = alts.iter().filter(|s| check(s, root, v).is_ok()).count();
        if ok != 1 {
            return Err(format!("{ok} of oneOf match {v}"));
        }
    }
    if let Some(c) = schema.get("const")
        && c != v
    {
        return Err(format!("{v} is not {c}"));
    }
    if let Some(e) = schema["enum"].as_array()
        && !e.contains(v)
    {
        return Err(format!("{v} is not one of {schema}"));
    }
    if let Some(t) = schema.get("type") {
        let types: Vec<&str> = match t {
            Value::String(s) => vec![s.as_str()],
            Value::Array(a) => a.iter().filter_map(|x| x.as_str()).collect(),
            _ => vec![],
        };
        let is = |t: &str| match t {
            "string" => v.is_string(),
            "integer" => v.is_i64() || v.is_u64(),
            "number" => v.is_number(),
            "boolean" => v.is_boolean(),
            "object" => v.is_object(),
            "array" => v.is_array(),
            "null" => v.is_null(),
            _ => false,
        };
        if !types.iter().any(|t| is(t)) {
            return Err(format!("{v} is not {t}"));
        }
    }
    if let (Some(min), Some(n)) = (schema["minimum"].as_f64(), v.as_f64())
        && n < min
    {
        return Err(format!("{n} < {min}"));
    }
    if let Some(o) = v.as_object() {
        for r in schema["required"].as_array().into_iter().flatten() {
            let k = r.as_str().unwrap_or_default();
            if !o.contains_key(k) {
                return Err(format!("{k} missing in {v}"));
            }
        }
        let props = schema["properties"].as_object();
        for (k, x) in o {
            match props.and_then(|p| p.get(k)) {
                Some(s) => check(s, root, x).map_err(|e| format!("{k}: {e}"))?,
                None => match schema.get("additionalProperties") {
                    Some(Value::Bool(false)) => return Err(format!("{k} is not allowed")),
                    Some(s @ Value::Object(_)) => check(s, root, x)?,
                    _ => {}
                },
            }
        }
    }
    if let (Some(items), Some(a)) = (schema.get("items"), v.as_array()) {
        for x in a {
            check(items, root, x)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn schema() -> Value {
        serde_json::from_str(SCHEMA).expect("the schema is JSON")
    }

    fn types_of(root: &Value, side: &str) -> Vec<String> {
        root["$defs"][side]["oneOf"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| {
                let name = r["$ref"].as_str().unwrap().trim_start_matches("#/$defs/");
                root["$defs"][name]["properties"]["type"]["const"]
                    .as_str()
                    .unwrap()
                    .to_string()
            })
            .collect()
    }

    pub fn ups() -> Vec<Up> {
        vec![
            Up::Hello(Hello {
                versions: vec![1],
                run: "r1".into(),
                epoch: 2,
                runner: RunnerInfo {
                    version: "0.1.0".into(),
                },
                harness: HarnessInfo {
                    name: "pi".into(),
                    version: "1.5.2".into(),
                    session_formats: vec![3],
                },
                image: None,
                ack: 0,
                ops: UP_TYPES.iter().map(|s| s.to_string()).collect(),
                state: RunnerState::default(),
                dials: Some(Dials {
                    count: 3,
                    unanswered: 1,
                    failed: 1,
                    ms: 6000,
                }),
            }),
            Up::Text {
                seq: 1,
                delta: "a\r\n\u{1F600}".into(),
            },
            Up::Message {
                seq: 2,
                text: String::new(),
                tokens: 10,
                cost: 0.5,
                stop_reason: "stop".into(),
                error: None,
            },
            Up::ToolStart {
                seq: 3,
                id: "c1".into(),
                name: "write".into(),
                args: json!({"path": "a"}),
            },
            Up::ToolEnd {
                seq: 4,
                id: "c1".into(),
                name: "write".into(),
                args: Value::Null,
                result: "ok".into(),
                is_error: false,
            },
            Up::ToolQuiet {
                seq: 13,
                id: "t".into(),
                quiet_ms: Some(600_000),
            },
            Up::Setup {
                seq: 11,
                state: SetupState::Failed,
                title: "Could not install go 1.24.5 (3 s)".into(),
                detail: None,
                what: Some("tools".into()),
            },
            Up::Settled {
                seq: 5,
                aborted: false,
                steers: None,
            },
            Up::Error {
                seq: 6,
                reason: "x".into(),
            },
            Up::Parked {
                seq: 7,
                ckpt: Some(6),
            },
            Up::Shipped {
                seq: 8,
                head: Some("abc".into()),
                pushed: false,
                error: None,
                kept_out: vec![".env".into()],
                repos: None,
            },
            Up::Shipped {
                seq: 12,
                head: None,
                pushed: false,
                error: None,
                kept_out: Vec::new(),
                repos: Some(vec![
                    ShippedRepo {
                        folder: "app".into(),
                        head: Some("abc".into()),
                        pushed: true,
                        error: None,
                        kept_out: vec![".env".into()],
                        commits: Some(2),
                    },
                    ShippedRepo {
                        folder: "web".into(),
                        head: None,
                        pushed: false,
                        error: Some("rejected".into()),
                        kept_out: Vec::new(),
                        commits: None,
                    },
                ]),
            },
            Up::Ready {
                seq: 9,
                run: "r2".into(),
                head: None,
                error: Some("dirty".into()),
            },
            Up::ToolCall {
                seq: 9,
                call: "k1".into(),
                name: "ask_person".into(),
                args: json!({}),
            },
            Up::Ckpt {
                seq: 10,
                part: 0,
                parts: 1,
                sha256: "00".into(),
                data: "e30=".into(),
            },
            Up::ModelCall {
                call: "m1".into(),
                path: "chat/completions".into(),
                query: None,
                headers: [("content-type".to_string(), "application/json".to_string())].into(),
                body: "e30=".into(),
            },
            Up::GitCall {
                call: "g1".into(),
                method: "POST".into(),
                path: "github.com/o/r.git/git-upload-pack".into(),
                query: None,
                headers: [(
                    "content-type".to_string(),
                    "application/x-git-upload-pack-request".to_string(),
                )]
                .into(),
            },
            Up::GitBody {
                call: "g1".into(),
                data: "e30=".into(),
            },
            Up::GitEnd { call: "g1".into() },
            Up::FilePut {
                call: "f1".into(),
                sealed: true,
                data: "e30=".into(),
            },
            Up::FileGet {
                call: "f2".into(),
                r#ref: "p0".into(),
            },
            Up::Ping,
            Up::Pong,
            Up::Unknown { op: "later".into() },
        ]
    }

    fn downs() -> Vec<Down> {
        vec![
            Down::Welcome {
                version: 1,
                ops: DOWN_TYPES.iter().map(|s| s.to_string()).collect(),
                ack: 0,
                epoch: None,
            },
            Down::Welcome {
                version: 2,
                ops: vec![],
                ack: 4,
                epoch: Some(3),
            },
            Down::Refused {
                code: RefuseCode::Fenced,
                reason: "x".into(),
            },
            Down::Stage(Box::new(Stage {
                work: "/work".into(),
                instructions: "Be brief".into(),
                model: "echo".into(),
                model_entry: Some(json!({"id": "echo"})),
                api: "openai-completions".into(),
                tools: vec![
                    Tool {
                        name: "ask_person".into(),
                        description: "Ask".into(),
                        parameters: json!({"type": "object"}),
                        route: None,
                    },
                    Tool {
                        name: "recall_search".into(),
                        description: "Search".into(),
                        parameters: json!({"type": "object"}),
                        route: Some("recall".into()),
                    },
                ],
                session: Some(SavedSession {
                    harness: "pi".into(),
                    format: 3,
                    data: "{}\n".into(),
                }),
                answer: Some("Keep".into()),
                restore: None,
                git: Some(json!({"remote": "r", "base": "main", "branch": "ether/r1",
                    "author": {"name": "A", "email": "a@x"}})),
                diff: Some(SavedDiff {
                    base: "a".into(),
                    start: "b".into(),
                    patch: String::new(),
                }),
                files: Some(StageFiles {
                    manifest: Some(vec!["p0".into()]),
                    change: true,
                    secrets: false,
                    max_file: 1,
                    max_total: 2,
                    max_secret: 3,
                    max_count: 4,
                    max_pack: 5,
                    helper: true,
                }),
                repos: None,
                ship_only: true,
                setup: Some(StageSetup {
                    command: "dotnet restore".into(),
                    limit_ms: 600_000,
                }),
            })),
            Down::Stage(Box::new(Stage {
                repos: Some(vec![StageRepo {
                    folder: "app".into(),
                    remote: "github.com/o/app".into(),
                    base: "main".into(),
                    branch: "ether/r1".into(),
                    author: GitAuthor {
                        name: "A".into(),
                        email: "a@x".into(),
                    },
                    diff: Some(SavedDiff {
                        base: String::new(),
                        start: "b".into(),
                        patch: "p".into(),
                    }),
                    change: true,
                    kept: true,
                }]),
                ..Stage::default()
            })),
            Down::Stage(Box::default()),
            Down::Next {
                run: "r2".into(),
                stage: Box::new(Down::Stage(Box::default())),
            },
            Down::Turn {
                id: "t1".into(),
                text: "go".into(),
            },
            Down::Steer { text: "s".into() },
            Down::Park,
            Down::Ship {
                message: "m".into(),
            },
            Down::Cancel,
            Down::Stop,
            Down::Superseded,
            Down::Moved { after_ms: 0 },
            Down::Ack { seq: 3 },
            Down::ToolResult {
                call: "k1".into(),
                text: "t".into(),
                is_error: false,
                take: None,
            },
            Down::ToolResult {
                call: "k2".into(),
                text: String::new(),
                is_error: false,
                take: Some(vec![TakeRepo {
                    folder: "app".into(),
                    start: "b".into(),
                    before: Vec::new(),
                    after: vec!["p0".into()],
                    branch: Some("ether/helper-a".into()),
                }]),
            },
            Down::ModelHead {
                call: "m1".into(),
                status: 200,
                content_type: Some("text/event-stream".into()),
            },
            Down::ModelBody {
                call: "m1".into(),
                data: "e30=".into(),
            },
            Down::ModelEnd {
                call: "m1".into(),
                error: None,
            },
            Down::FileRef {
                call: "f1".into(),
                r#ref: None,
                error: Some("no_key".into()),
            },
            Down::FileData {
                call: "f2".into(),
                data: Some("e30=".into()),
                error: None,
            },
            Down::Ping,
            Down::Pong,
            Down::Unknown { op: "x".into() },
        ]
    }

    #[test]
    fn the_schema_version_is_the_node_version() {
        assert_eq!(schema()["x-ether-protocol"], json!(VERSION));
    }

    #[test]
    fn the_frame_types_are_the_schema_types() {
        let root = schema();
        assert_eq!(types_of(&root, "up"), UP_TYPES);
        assert_eq!(types_of(&root, "down"), DOWN_TYPES);
        // Every type has a sample below.
        let mut up: Vec<String> = ups()
            .iter()
            .map(|u| {
                serde_json::to_value(u).unwrap()["type"]
                    .as_str()
                    .unwrap()
                    .to_string()
            })
            .collect();
        up.dedup();
        assert_eq!(up, UP_TYPES);
        let mut down: Vec<String> = downs()
            .iter()
            .map(|u| {
                serde_json::to_value(u).unwrap()["type"]
                    .as_str()
                    .unwrap()
                    .to_string()
            })
            .collect();
        down.dedup();
        assert_eq!(down, DOWN_TYPES);
    }

    #[test]
    fn every_frame_of_the_node_matches_the_schema_and_reads_back() {
        let root = schema();
        for u in ups() {
            let v = serde_json::to_value(&u).unwrap();
            check(&root["$defs"]["up"], &root, &v).unwrap_or_else(|e| panic!("{v}: {e}"));
            assert_eq!(serde_json::from_value::<Up>(v).unwrap(), u);
        }
        for d in downs() {
            let v = serde_json::to_value(&d).unwrap();
            check(&root["$defs"]["down"], &root, &v).unwrap_or_else(|e| panic!("{v}: {e}"));
            assert_eq!(serde_json::from_value::<Down>(v).unwrap(), d);
        }
        let mut ck = Checkpoint {
            harness: "pi".into(),
            format: 3,
            reason: CkptReason::Tool,
            session: Some("{}\n".into()),
            base: None,
            start: Some("abc".into()),
            diff_base: String::new(),
            diff_start: String::new(),
            numstat: String::new(),
            sha_session: "x".into(),
            sha_diff_base: "x".into(),
            sha_diff_start: "x".into(),
            files: Some(CheckpointFiles {
                manifest: vec!["p0".into()],
            }),
            repos: None,
        };
        let v = serde_json::to_value(&ck).unwrap();
        check(&root["$defs"]["checkpoint"], &root, &v).unwrap();
        ck.repos = Some(vec![CheckpointRepo {
            folder: "app".into(),
            base: Some("a".into()),
            start: None,
            diff_base: String::new(),
            diff_start: String::new(),
            numstat: String::new(),
            own: Some("1\t0\tx\n".into()),
        }]);
        let v = serde_json::to_value(&ck).unwrap();
        check(&root["$defs"]["checkpoint"], &root, &v).unwrap();
        assert_eq!(serde_json::from_value::<Checkpoint>(v).unwrap(), ck);
    }

    #[test]
    fn the_check_refuses_what_the_schema_does_not_allow() {
        let root = schema();
        let up = &root["$defs"]["up"];
        for bad in [
            json!({"type": "text", "seq": 0, "delta": "x"}),
            json!({"type": "text", "seq": 1}),
            json!({"type": "text", "seq": 1, "delta": "x", "more": 1}),
            json!({"type": "settled", "seq": 1, "aborted": "no"}),
            json!({"type": "nope"}),
        ] {
            assert!(check(up, &root, &bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn an_unknown_type_is_told_apart_from_a_bad_frame() {
        assert_eq!(
            parse_up(r#"{"type":"later_op","x":1}"#),
            Parsed::Unknown("later_op".into())
        );
        assert!(matches!(parse_up("not json"), Parsed::Bad(_)));
        assert!(matches!(parse_up(r#"{"type":"text"}"#), Parsed::Bad(_)));
        assert_eq!(
            parse_up(r#"{"type":"ping"}"#),
            Parsed::Frame(Box::new(Up::Ping))
        );
    }
}
