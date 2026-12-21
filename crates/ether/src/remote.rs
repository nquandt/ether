//! The run path through a sandbox group: `ether-runner` in a sandbox of the
//! node's group, driven over the runner protocol (see
//! `docs/design/remote-runner.md`). The run's lifecycle code in
//! [`crate::runner`] is the same as for Pi over stdio: [`Remote`] takes the
//! same commands and gives the same events, in the shape of Pi's RPC mode,
//! so `drive`, `check` and the step commits do not tell the two apart.
//!
//! - **Start.** The node registers the runner ([`runner_conn::expect`]) with a
//!   runner token made for this one sandbox and the run's gateway token, then
//!   creates the sandbox (or finds it by name: `create` is idempotent per run
//!   and epoch) with the `ether.*` labels and its egress: only the node's
//!   sandbox listener, with the runner token added as a header by the egress
//!   proxy, so no token is in the sandbox. The stage (instructions, model,
//!   the saved session and change, the Git block) waits on the connection.
//! - **Workspace.** The runner clones, fetches and pushes through the node's
//!   Git route over its connection: the node adds the Git credential and the
//!   push policy applies. The node keeps no clone.
//! - **Events.** Each event of the runner is acked once the run asked for the
//!   next one, that is after it committed the event. A checkpoint is held:
//!   its session and change are what the next step commits.
//! - **Ship.** `ship` down, `shipped` up: the runner commits and pushes the
//!   run branch; the node then opens or updates the PR through the outbox.
//! - **Park, stop, cancel.** `park` saves the session in a last checkpoint;
//!   `cancel` aborts the turn; at the end the node sends `stop` and destroys
//!   the sandbox.
//! - **A lost connection.** The runner reconnects by itself and replays what
//!   the node did not ack. If its sandbox stopped, or it does not come back
//!   within [`RECONNECT_GRACE`], the run ends with an error.

use std::collections::{BTreeMap, VecDeque};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};

use crate::harness::SandboxKind;
use crate::runner_conn::{self, Expect, Incoming, Pins, RunnerConn};
use crate::runner_protocol::{Checkpoint, Down, SavedDiff, SavedSession, Stage, Tool, Up};
use crate::sandbox::egress::{EgressPolicy, Route, Secret};
use crate::sandbox::{self, SandboxGroup, SandboxRef, SandboxSpec, SandboxState, Size};

/// How long the node waits for a runner to come back after its connection
/// broke. The runner itself gives up after 60 s.
pub const RECONNECT_GRACE: Duration = Duration::from_secs(90);
/// How often the node looks at the sandbox while the connection is down.
const LOOK_EVERY: Duration = Duration::from_secs(1);

/// The session format of Pi's sessions (the runner's `SESSION_FORMAT`).
const SESSION_FORMAT: u64 = 3;

/// What a run needs to start its runner in a sandbox.
pub struct RemoteSpec {
    pub group: Arc<dyn SandboxGroup>,
    pub kind: SandboxKind,
    pub image: String,
    /// The runner command; empty for the image's own.
    pub command: Vec<String>,
    pub deployment: String,
    pub node: String,
    pub space: String,
    pub run: String,
    pub epoch: u64,
    /// The node's sandbox listener (the gateway listener), as the sandbox's
    /// egress reaches it.
    pub listener: Listener,
    /// The runner token goes in the runner's environment, for a group whose
    /// egress cannot add a header to the WebSocket upgrade
    /// ([`crate::sandbox::Capabilities::transform_on_upgrade`] false). The
    /// runner removes it from its environment before it starts the harness.
    pub token_in_env: bool,
    /// The run's gateway token: model and Git calls on the connection use it.
    pub gateway_token: String,
    pub stage: Stage,
}

/// Where a sandbox reaches the node's sandbox listener.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Listener {
    /// The node's own listener, through the node's egress proxy (which
    /// reaches it on loopback when it listens on all addresses).
    Local(SocketAddr),
    /// An address of the listener as the sandbox sees it: on Azure, the
    /// environment's internal load balancer in the VNet.
    At { host: String, port: u16 },
}

impl Listener {
    fn host_port(&self) -> (String, u16) {
        match self {
            Listener::Local(a) if a.ip().is_unspecified() => ("127.0.0.1".into(), a.port()),
            Listener::Local(a) => (a.ip().to_string(), a.port()),
            Listener::At { host, port } => (host.clone(), *port),
        }
    }
}

/// The `ask_person` tool of a remote run: an Ether tool, answered by the
/// node with the person's answer.
pub fn ask_person_tool() -> Tool {
    Tool {
        name: "ask_person".into(),
        description: "Ask the person who gave you the task a question, and wait for the answer. \
                      Use ask_person only when you cannot decide safely by yourself."
            .into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "question": {"type": "string", "description": "One short question"},
                "options": {"type": "array", "items": {"type": "string"},
                            "description": "Two to four answers to choose from"}
            },
            "required": ["question"]
        }),
    }
}

/// The saved session for a stage.
pub fn saved_session(data: Option<String>) -> Option<SavedSession> {
    data.map(|data| SavedSession {
        harness: "pi".into(),
        format: SESSION_FORMAT,
        data,
    })
}

/// The saved change for a stage: the change against the start, applied by
/// the runner only if the run branch is still at that start.
pub fn saved_diff(restore: Option<&str>, start: Option<&str>) -> Option<SavedDiff> {
    match (restore, start) {
        (Some(patch), Some(start)) if !patch.trim().is_empty() => Some(SavedDiff {
            base: String::new(),
            start: start.to_string(),
            patch: patch.to_string(),
        }),
        _ => None,
    }
}

/// The work folder and the runner's state folder in a sandbox of `kind`.
pub fn folders(kind: SandboxKind) -> (&'static str, &'static str) {
    match kind {
        // A host sandbox's working folder is its own folder on the node.
        SandboxKind::Host => ("work", "state"),
        SandboxKind::Docker | SandboxKind::Microsandbox | SandboxKind::Aca => {
            ("/work", "/tmp/ether-runner")
        }
    }
}

/// The sandbox image of `kind` (the host kind has none; the ACA kind's is
/// the node setting `aca.image`).
pub fn image_of(kind: SandboxKind) -> String {
    match kind {
        SandboxKind::Host | SandboxKind::Aca => String::new(),
        SandboxKind::Docker => crate::harness::IMAGE.to_string(),
        SandboxKind::Microsandbox => crate::harness::IMAGE_REGISTRY.to_string(),
    }
}

/// A run's runner in its sandbox. See the module documentation.
pub struct Remote {
    conn: RunnerConn,
    group: Arc<dyn SandboxGroup>,
    sb: SandboxRef,
    /// The highest sequence handed to the run and not acked yet.
    ack: Option<u64>,
    /// The newest checkpoint.
    ckpt: Option<Checkpoint>,
    /// Events made from one frame, not handed to the run yet.
    queue: VecDeque<Value>,
    /// Since when the connection is down, and when to look at the sandbox
    /// next.
    down_since: Option<tokio::time::Instant>,
    next_look: Option<tokio::time::Instant>,
    error: Option<String>,
}

impl Remote {
    /// Registers the runner, then creates its sandbox (or finds the one of
    /// this run and epoch).
    pub async fn start(spec: RemoteSpec) -> Result<Remote, String> {
        let runner_token = crate::app::random_hex(24);
        let conn = runner_conn::expect(Expect {
            run: spec.run.clone(),
            epoch: spec.epoch,
            runner_token: runner_token.clone(),
            gateway_token: Some(spec.gateway_token.clone()),
            pins: Pins::default(),
        });
        let (_, state) = folders(spec.kind);
        conn.send(&Down::Stage(Box::new(spec.stage)));
        let (host, port) = spec.listener.host_port();
        let route = Route::http(host.clone(), port);
        let egress = if spec.token_in_env {
            EgressPolicy::only(route)
        } else {
            EgressPolicy::only(route.clone()).with_header(
                route,
                "authorization",
                Secret::new(format!("Bearer {runner_token}")),
            )
        };
        let authority = if host.contains(':') {
            format!("[{host}]:{port}")
        } else {
            format!("{host}:{port}")
        };
        let mut env = BTreeMap::from([
            (
                "ETHER_RUNNER_URL".to_string(),
                format!("ws://{authority}/runner"),
            ),
            ("ETHER_RUNNER_RUN".to_string(), spec.run.clone()),
            ("ETHER_RUNNER_EPOCH".to_string(), spec.epoch.to_string()),
            ("ETHER_RUNNER_STATE".to_string(), state.to_string()),
        ]);
        if spec.token_in_env {
            env.insert("ETHER_RUNNER_TOKEN".to_string(), runner_token);
        }
        let sspec = SandboxSpec {
            name: sandbox::sandbox_name(&spec.deployment, &spec.run, spec.epoch),
            image: spec.image,
            labels: sandbox::labels(
                &spec.deployment,
                &spec.space,
                &spec.run,
                spec.epoch,
                &spec.node,
                spec.kind,
            ),
            size: Size::default(),
            egress,
            env,
            command: spec.command,
            reference: None,
        };
        let sb = spec
            .group
            .create(&sspec)
            .await
            .map_err(|e| format!("the sandbox did not start: {e}"))?;
        Ok(Remote {
            conn,
            group: spec.group,
            sb,
            ack: None,
            ckpt: None,
            queue: VecDeque::new(),
            down_since: None,
            next_look: None,
            error: None,
        })
    }

    /// The sandbox's name.
    pub fn sandbox(&self) -> &str {
        &self.sb.name
    }

    /// A command in the shape of Pi's RPC mode.
    pub fn send(&mut self, v: &Value) {
        let text = |k: &str| v[k].as_str().unwrap_or_default().to_string();
        let d = match v["type"].as_str().unwrap_or_default() {
            "prompt" => Down::Turn {
                id: text("id"),
                text: text("message"),
            },
            "steer" => Down::Steer {
                text: text("message"),
            },
            "abort" => Down::Cancel,
            "extension_ui_response" => Down::ToolResult {
                call: text("id"),
                text: text("value"),
                is_error: false,
            },
            _ => return,
        };
        self.conn.send(&d);
    }

    fn ack_now(&mut self) {
        if let Some(seq) = self.ack.take() {
            self.conn.ack(seq);
        }
    }

    fn held(&mut self, seq: u64) {
        self.ack = Some(self.ack.map_or(seq, |a| a.max(seq)));
    }

    /// Whether the sandbox no longer runs.
    async fn sandbox_gone(&self) -> bool {
        match self.group.inspect(&self.sb).await {
            Ok(Some(i)) => i.state == SandboxState::Stopped,
            Ok(None) => true,
            Err(_) => false,
        }
    }

    /// The next thing from the runner. While the connection is down it
    /// looks at the sandbox each second: a stopped sandbox, or no reconnect
    /// within the grace, is an error (none). Cancel safe: `drive` races it
    /// with its timer.
    async fn incoming(&mut self) -> Option<Incoming> {
        loop {
            let Some(since) = self.down_since else {
                return self.conn.next().await;
            };
            // A deadline kept across calls: `drive` drops this future at
            // each of its ticks, and a fresh sleep would never end.
            let look = *self
                .next_look
                .get_or_insert_with(|| tokio::time::Instant::now() + LOOK_EVERY);
            tokio::select! {
                i = self.conn.next() => return i,
                _ = tokio::time::sleep_until(look) => {
                    self.next_look = None;
                    if self.sandbox_gone().await {
                        self.error = Some("the runner's sandbox stopped".into());
                        return None;
                    }
                    if since.elapsed() >= RECONNECT_GRACE {
                        self.error = Some(format!(
                            "the runner did not reconnect within {} s",
                            RECONNECT_GRACE.as_secs()
                        ));
                        return None;
                    }
                }
            }
        }
    }

    /// The next event, in the shape of Pi's RPC mode; none when the runner
    /// is gone (see [`Remote::exit_reason`]). Asking for the next event acks
    /// the ones before it: the run has committed them.
    pub async fn next(&mut self) -> Option<Value> {
        loop {
            if let Some(v) = self.queue.pop_front() {
                return Some(v);
            }
            if self.error.is_some() {
                return None;
            }
            self.ack_now();
            match self.incoming().await? {
                Incoming::Connected(_) => self.down_since = None,
                Incoming::Disconnected { reason } => {
                    eprintln!("[{}] the runner connection broke: {reason}", self.sb.name);
                    self.down_since = Some(tokio::time::Instant::now());
                }
                Incoming::Checkpoint { seq, ckpt } => {
                    self.held(seq);
                    self.ckpt = Some(*ckpt);
                }
                Incoming::Event { seq, up } => {
                    self.held(seq);
                    if let Some(v) = self.event(*up) {
                        return Some(v);
                    }
                }
            }
        }
    }

    /// An event of the runner as Pi's event; none for frames that are not
    /// events of the turn.
    fn event(&mut self, up: Up) -> Option<Value> {
        Some(match up {
            Up::Text { delta, .. } => json!({"type": "message_update",
                "assistantMessageEvent": {"type": "text_delta", "delta": delta}}),
            Up::Message {
                text,
                tokens,
                cost,
                stop_reason,
                error,
                ..
            } => json!({"type": "message_end", "message": {
                "role": "assistant",
                "content": [{"type": "text", "text": text}],
                "usage": {"totalTokens": tokens, "cost": {"total": cost}},
                "stopReason": stop_reason,
                "errorMessage": error,
            }}),
            Up::ToolStart { id, name, args, .. } => json!({"type": "tool_execution_start",
                "toolCallId": id, "toolName": name, "args": args}),
            Up::ToolEnd {
                id,
                name,
                args,
                result,
                is_error,
                ..
            } => json!({"type": "tool_execution_end", "toolCallId": id, "toolName": name,
                "args": if args.is_null() { Value::Null } else { args },
                "result": {"content": [{"type": "text", "text": result}]}, "isError": is_error}),
            Up::Settled { aborted, .. } => json!({"type": "agent_settled", "aborted": aborted}),
            Up::Error { reason, .. } => {
                self.error = Some(reason);
                return None;
            }
            Up::ToolCall {
                call, name, args, ..
            } if name == "ask_person" => {
                let options = args["options"].as_array().cloned().unwrap_or_default();
                json!({"type": "extension_ui_request", "id": call,
                    "method": if options.is_empty() { "input" } else { "select" },
                    "title": args["question"].as_str().unwrap_or("A question"),
                    "options": options})
            }
            Up::ToolCall { call, name, .. } => {
                self.conn.send(&Down::ToolResult {
                    call,
                    text: format!("this node has no tool {name}"),
                    is_error: true,
                });
                return None;
            }
            _ => return None,
        })
    }

    /// Why the runner is gone.
    pub fn exit_reason(&self) -> String {
        match &self.error {
            Some(e) => format!("the runner stopped: {e}"),
            None => "the runner stopped".into(),
        }
    }

    /// The session of the newest checkpoint.
    pub fn session(&self) -> Option<String> {
        self.ckpt.as_ref().and_then(|c| c.session.clone())
    }

    /// The change of the newest checkpoint: the diff object of the run (the
    /// change against the base, and against the start for a restore) and the
    /// numstat against the base. None before the first checkpoint, or with
    /// no repository.
    pub fn change(&self) -> Option<(Value, String)> {
        let c = self.ckpt.as_ref()?;
        c.base.as_ref()?;
        Some((
            json!({"text": c.diff_base, "restore": c.diff_start, "start": c.start}),
            c.numstat.clone(),
        ))
    }

    /// Waits for a durable frame that `pick` takes, acking each one.
    async fn until<T>(&mut self, mut pick: impl FnMut(&Up) -> Option<T>) -> Result<T, String> {
        loop {
            self.ack_now();
            if let Some(e) = &self.error {
                return Err(e.clone());
            }
            let Some(i) = self.incoming().await else {
                return Err(self.exit_reason());
            };
            match i {
                Incoming::Connected(_) => self.down_since = None,
                Incoming::Disconnected { .. } => {
                    self.down_since = Some(tokio::time::Instant::now())
                }
                Incoming::Checkpoint { seq, ckpt } => {
                    self.held(seq);
                    self.ckpt = Some(*ckpt);
                }
                Incoming::Event { seq, up } => {
                    self.held(seq);
                    if let Up::Error { reason, .. } = &*up {
                        return Err(reason.clone());
                    }
                    if let Some(t) = pick(&up) {
                        self.ack_now();
                        return Ok(t);
                    }
                }
            }
        }
    }

    /// Ship: the runner commits and pushes the run branch through the Git
    /// route. The head and whether the push moved the branch.
    pub async fn ship(&mut self, message: &str) -> Result<(String, bool), String> {
        self.conn.send(&Down::Ship {
            message: message.to_string(),
        });
        let (head, pushed, error) = self
            .until(|u| match u {
                Up::Shipped {
                    head,
                    pushed,
                    error,
                    ..
                } => Some((head.clone(), *pushed, error.clone())),
                _ => None,
            })
            .await?;
        if let Some(e) = error {
            return Err(e);
        }
        Ok((head.unwrap_or_default(), pushed))
    }

    /// Park: the runner saves the session in a last checkpoint and stops its
    /// harness.
    pub async fn park(&mut self) -> Result<(), String> {
        self.conn.send(&Down::Park);
        self.until(|u| matches!(u, Up::Parked { .. }).then_some(()))
            .await
    }

    /// Stops the runner and destroys its sandbox.
    pub async fn stop(self) {
        self.conn.send(&Down::Stop);
        if let Err(e) = self.group.destroy(&self.sb).await {
            eprintln!("[{}] the sandbox was not removed: {e}", self.sb.name);
        }
        drop(self.conn);
    }
}
