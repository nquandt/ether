//! The run path through a sandbox group: `ether-runner` in a sandbox of the
//! node's group, driven over the runner protocol (see
//! `docs/design/remote-runner.md`). The run's lifecycle code in
//! `ether_run::runner` is the same as for Pi over stdio: [`Remote`] takes the
//! same commands and gives the same events, in the shape of Pi's RPC mode,
//! so `drive`, `check` and the step commits do not tell the two apart.
//!
//! - **Start.** The node registers the runner ([`ether_runner_link::expect`]) with a
//!   runner token made for this one sandbox and the run's gateway token,
//!   removes the run's sandboxes of an older epoch (a node that lost the run,
//!   for example one that died mid-turn, left them), then creates the
//!   sandbox (or finds it by name: `create` is idempotent per run and
//!   epoch) with the `ether.*` labels and its egress: only the node's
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
//! - **Keepalive.** On a group that suspends an idle sandbox (ACA: only an
//!   exec resets its idle timer; the runner's outbound traffic does not),
//!   the node calls `keepalive` every [`SandboxGroup::keepalive_every`] from
//!   the create until `park` or `stop` ([`Keepalive`]), so a turn longer
//!   than the idle window keeps its sandbox.
//! - **A lost connection.** The runner reconnects by itself and replays what
//!   the node did not ack. If its sandbox stopped, or it does not come back
//!   within [`RECONNECT_GRACE`], the run ends with an error.
//! - **Acks from the store.** With [`Acks::stored`], the node acks only what
//!   a run commit holds (`runner_ack` in the run), so a new owner that
//!   adopts the sandbox starts from the store and no frame is handed on
//!   twice or lost.
//! - **Adopt.** A run that moves to another gateway node while its sandbox
//!   lives ([`RemoteSpec::adopt`]) registers the same sandbox at the new
//!   epoch, with no create: the runner reconnects and replays. At a drain
//!   the node releases the sandbox ([`Remote::release`]) in place of a
//!   destroy.
//! - **Keep and reuse.** After a turn the sandbox may stay for the next run
//!   of its thread ([`Remote::keep`], [`Remote::reuse`]; see
//!   [`crate::kept`]).

use std::collections::{BTreeMap, VecDeque};
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use serde_json::{Value, json};

use ether_api::tools::Tool;
use ether_runner_link::{self as runner_conn, Expect, Incoming, Pins, RunnerConn};
use ether_runner_protocol::{
    Checkpoint, CheckpointRepo, Down, Hello, REPOS, SETUP_COMMAND, SavedDiff, SavedSession,
    SetupState, ShippedRepo, Stage, Up,
};
use ether_sandbox::harness::SandboxKind;
use ether_sandbox::sandbox::egress::{EgressPolicy, Route, Secret};
use ether_sandbox::sandbox::{
    self, GroupError, SandboxGroup, SandboxRef, SandboxSpec, SandboxState, Size,
};

/// How long the node waits for a runner to come back after its connection
/// broke.
pub const RECONNECT_GRACE: Duration = Duration::from_secs(90);
/// How often the node looks at the sandbox while the connection is down.
const LOOK_EVERY: Duration = Duration::from_secs(1);
/// How long a kept sandbox's runner gets to connect. A resume on ACA takes
/// 2 to 3 s and its way to the node 11 to 14 s more (measured 2026-12-21).
pub const REUSE_CONNECT: Duration = Duration::from_secs(45);
/// How long it gets then to bring its work folder to the next run.
pub const REUSE_READY: Duration = Duration::from_secs(120);

/// The session format of Pi's sessions (the runner's `SESSION_FORMAT`).
const SESSION_FORMAT: u64 = 3;

/// What a run needs to start its runner in a sandbox.
pub struct RemoteSpec {
    /// The node, whose kept sandboxes make room in a full group; none in
    /// tests with no node.
    pub app: Option<Arc<crate::RunSandboxes>>,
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
    /// Who the sandbox acts as (`ether_identity::sandbox::label`): a label, never
    /// a credential.
    pub identity: String,
    /// The node's sandbox listener (the gateway listener), as the sandbox's
    /// egress reaches it.
    pub listener: Listener,
    /// The runner token goes in the runner's environment, for a group whose
    /// egress cannot add a header to the WebSocket upgrade
    /// ([`ether_sandbox::sandbox::Capabilities::transform_on_upgrade`] false). The
    /// runner removes it from its environment before it starts the harness.
    pub token_in_env: bool,
    /// The run's gateway token: model and Git calls on the connection use it.
    pub gateway_token: String,
    /// The runner token of the sandbox: signed ([`ether_runner_link::token`]) so
    /// that any gateway node can check it, or a plain random one.
    pub runner_token: String,
    /// The run's sandbox is there already: register it at this epoch with
    /// no create (a reattach).
    pub adopt: Option<Adopt>,
    /// What is acked, shared with the run's commits.
    pub acks: Arc<Acks>,
    /// Whose step files the runner may store and read.
    pub files: Option<ether_checkpoints::Scope>,
    pub stage: Stage,
    pub size: Size,
    /// The size of the VM of the agent's Docker engine; none: no Docker.
    pub docker: Option<Size>,
    /// The repositories whose saved change is finished work: key and folder.
    pub finished: Vec<(String, String)>,
    /// The egress layer of the sandbox, if its calls to ruled hosts go
    /// through it.
    pub egress: Option<SandboxEgress>,
}

/// The egress layer of one sandbox (see [`ether_egress`]).
#[derive(Clone, Debug)]
pub struct SandboxEgress {
    /// The ruled hosts and the ones that pass through all the same.
    pub ruled: Vec<String>,
    pub bypass: Vec<String>,
    /// The public GitHub repositories that the sandbox may read
    /// ([`ether_egress::settings::github::PublicGithub`]), for what the runner tells
    /// the agent.
    pub github: String,
    /// The sandbox's egress key (never in the sandbox).
    pub key: Secret,
    /// What the sandbox trusts for the ruled hosts: the deployment CA's
    /// certificate (the node's proxy) or the platform proxy's CA file.
    pub trust: Trust,
    /// The platform proxy rewrites the ruled calls to the egress gateway's
    /// host name (ACA); none: the node's own proxy terminates them.
    pub rewrite_to: Option<Route>,
}

/// The certificate that a sandbox adds to its trust for the ruled hosts.
#[derive(Clone, Debug)]
pub enum Trust {
    /// The deployment CA's certificate (PEM): public.
    Pem(String),
    /// A CA file that the platform puts in the sandbox.
    File(String),
}

/// The ACA egress proxy's CA in a sandbox with traffic inspection.
pub const ACA_EGRESS_CA_FILE: &str = "/etc/ssl/certs/adc-egress-proxy-ca.crt";

/// A sandbox that a new owner takes over.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Adopt {
    pub sandbox: String,
    /// The lease epoch that created it.
    pub since: u64,
    /// The run that made it, if a later run uses it (see [`crate::kept`]).
    pub origin: Option<String>,
}

/// What the egress policy of a sandbox is made of, but the key.
#[derive(Clone, Debug)]
pub struct Layer {
    listener: Listener,
    token_in_env: bool,
    runner_token: String,
    egress: Option<SandboxEgress>,
}

impl Layer {
    pub fn of(spec: &RemoteSpec) -> Layer {
        Layer {
            listener: spec.listener.clone(),
            token_in_env: spec.token_in_env,
            runner_token: spec.runner_token.clone(),
            egress: spec.egress.clone(),
        }
    }

    /// Whether the sandbox has an egress key.
    pub fn ruled(&self) -> bool {
        self.egress.is_some()
    }

    /// The policy with the egress key `key`: only the node's listener (with
    /// the runner token as a header), and the ruled hosts.
    pub fn policy(&self, key: Option<&Secret>) -> EgressPolicy {
        let (host, port) = self.listener.host_port();
        let route = match self.listener.tls() {
            true => Route::https(host, port),
            false => Route::http(host, port),
        };
        let mut p = EgressPolicy::only(route.clone());
        if !self.token_in_env {
            let bearer = Secret::new(format!("Bearer {}", self.runner_token));
            p = p.with_header(route, "authorization", bearer);
        }
        if let (Some(e), Some(key)) = (&self.egress, key) {
            p = p.with_ruled(e.ruled.clone(), e.bypass.clone(), key.clone());
            p.ruled_to = e.rewrite_to.clone();
        }
        p
    }
}

impl Layer {
    /// The policy of the sandbox's services VM: the same hosts, with its own
    /// token and its own key, which opens only the package hosts.
    pub fn for_services(&self, token: String, key: &Secret) -> EgressPolicy {
        Layer {
            runner_token: token,
            token_in_env: false,
            ..self.clone()
        }
        .policy(Some(key))
    }
}

/// A sandbox that stays after its run (see [`Remote::keep`]).
pub struct Idle {
    pub conn: RunnerConn,
    pub keepalive: Keepalive,
    pub group: Arc<dyn SandboxGroup>,
    pub sb: SandboxRef,
    pub layer: Layer,
}

/// The acks of a remote run. With `stored`, the node acks the runner only
/// up to `committed`: what a run commit holds as `runner_ack`. Without it
/// (no store), it acks what the run took.
#[derive(Debug, Default)]
pub struct Acks {
    /// The highest sequence handed to the run.
    pub held: AtomicU64,
    /// The highest sequence that a run commit holds.
    pub committed: AtomicU64,
    pub stored: AtomicBool,
}

impl Acks {
    /// Acks that the store holds, from `acked` on.
    pub fn stored(acked: u64) -> Arc<Acks> {
        Arc::new(Acks {
            held: AtomicU64::new(acked),
            committed: AtomicU64::new(acked),
            stored: AtomicBool::new(true),
        })
    }

    pub fn held(&self) -> u64 {
        self.held.load(Ordering::SeqCst)
    }

    /// A commit that holds `seq` is durable.
    pub fn committed(&self, seq: u64) {
        self.committed.fetch_max(seq, Ordering::SeqCst);
    }
}

/// Where a sandbox reaches the node's sandbox listener.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Listener {
    /// The node's own listener, through the node's egress proxy (which
    /// reaches it on loopback when it listens on all addresses).
    Local(SocketAddr),
    /// An address of the listener as the sandbox sees it: on Azure, the
    /// gateway app's FQDN in the VNet, with TLS on 443.
    At { host: String, port: u16, tls: bool },
}

impl Listener {
    fn host_port(&self) -> (String, u16) {
        match self {
            Listener::Local(a) if a.ip().is_unspecified() => ("127.0.0.1".into(), a.port()),
            Listener::Local(a) => (a.ip().to_string(), a.port()),
            Listener::At { host, port, .. } => (host.clone(), *port),
        }
    }

    fn tls(&self) -> bool {
        matches!(self, Listener::At { tls: true, .. })
    }

    /// Its address for a WebSocket, with no path.
    pub fn url(&self) -> String {
        let (host, port) = self.host_port();
        let authority = match (host.contains(':'), self.tls() && port == 443) {
            (_, true) => host,
            (true, false) => format!("[{host}]:{port}"),
            (false, false) => format!("{host}:{port}"),
        };
        format!("{}://{authority}", if self.tls() { "wss" } else { "ws" })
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
        route: None,
    }
}

/// The answers of the tools that say what happens at the end of a message.
pub const KEEP_ANSWER: &str = "Noted. When this message ends, Ether pushes nothing and opens no PR. The changes stay in this thread.";
pub const OPEN_PR_ANSWER: &str = "Noted. When this message ends, Ether commits and pushes the changes, and opens the PR (or updates the open one).";

/// The tools with which the agent says what happens with the changes at the
/// end of its message (the same two on the stdio path, `sandbox/end.ts`).
/// Always both, whatever the project's default is: the last call counts, and
/// the tool list is the same for each message of a thread. The run acts on
/// the end event of the call (`Job::on_tool`).
pub fn end_tools() -> Vec<Tool> {
    vec![
        Tool {
            name: "keep_changes".into(),
            description: "Keep the changes of this message in the thread: Ether pushes nothing and opens no PR when the message ends. \
                          Use it when the person does not want a push or a PR now."
                .into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "reason": {"type": "string", "description": "Why the changes stay, in one short sentence for the person"}
                },
                "required": ["reason"]
            }),
            route: None,
        },
        Tool {
            name: "open_pr".into(),
            description: "Ship the changes of this thread: Ether pushes the branch and opens the PR (or updates the open one) when the message ends. \
                          Use it only when the person asks for a push or a PR."
                .into(),
            parameters: json!({"type": "object", "properties": {}}),
            route: None,
        },
    ]
}

/// The answer of an [`end_tools`] tool.
fn end_answer(name: &str) -> Option<&'static str> {
    match name {
        "keep_changes" => Some(KEEP_ANSWER),
        "open_pr" => Some(OPEN_PR_ANSWER),
        _ => None,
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
        SandboxKind::Microsandbox | SandboxKind::Aca => ("/work", "/tmp/ether-runner"),
    }
}

/// The sandbox image of `kind` (the host kind has none; the ACA kind's is
/// the node setting `aca.image`).
pub fn image_of(kind: SandboxKind) -> String {
    match kind {
        SandboxKind::Host | SandboxKind::Aca => String::new(),
        SandboxKind::Microsandbox => ether_sandbox::sandbox_image::reference().to_string(),
    }
}

/// How often a create that the group refuses as too many calls is tried.
const CREATE_TRIES: u32 = 4;
/// The longest wait between two of them, also when the group asks for more.
const CREATE_MAX_WAIT: Duration = Duration::from_secs(30);

/// How long the node looks into a sandbox whose runner never connected.
const LOOK_INSIDE: Duration = Duration::from_secs(10);

/// Logs what is in a sandbox whose runner never connected, before the run
/// deletes it: its state and the last lines of the runner, without `secret`.
async fn look_inside(group: Arc<dyn SandboxGroup>, sb: SandboxRef, secret: String) {
    let seen = tokio::time::timeout(LOOK_INSIDE, inside(&*group, &sb, &secret));
    let seen = seen
        .await
        .unwrap_or_else(|_| format!("no answer within {} s", LOOK_INSIDE.as_secs()));
    ether_data::log::log_line(&format!("[{}] its runner never connected: {seen}", sb.name));
}

async fn inside(group: &dyn SandboxGroup, sb: &SandboxRef, secret: &str) -> String {
    let state = match group.inspect(sb).await {
        Ok(Some(i)) => i.state,
        Ok(None) => return "the sandbox is gone".into(),
        Err(e) => return format!("the group does not tell its state: {e}"),
    };
    // An exec would wake a sandbox that does not run.
    if state != SandboxState::Running {
        return format!("the sandbox is {state:?}");
    }
    let log = format!("{}/runner.log", folders(sb.kind).1);
    let out = match group.exec(sb, &["tail", "-n", "20", &log]).await {
        Ok(o) if o.code == 0 => o.stdout,
        Ok(o) => {
            let why = String::from_utf8_lossy(&o.stderr).trim().to_string();
            return format!("the sandbox is Running, and its runner wrote no log ({why})");
        }
        Err(e) => return format!("the sandbox is Running, and a command in it failed: {e}"),
    };
    let mut lines = String::from_utf8_lossy(&out).trim().to_string();
    if !secret.is_empty() {
        lines = lines.replace(secret, "***");
    }
    format!("the sandbox is Running. The last lines of its runner:\n{lines}")
}

/// The group is full: gives up the kept sandbox that is idle longest.
async fn made_room(app: Option<&Arc<crate::RunSandboxes>>) -> bool {
    match app {
        Some(a) => a.keeper.give_oldest(a, "the sandbox group is full").await,
        None => false,
    }
}

/// Creates the sandbox. A group that is busy (429) made nothing, so the same
/// create goes again after the wait that the group asks for. A full group
/// gets it again as long as a kept sandbox can make room.
async fn create_patiently(
    app: Option<&Arc<crate::RunSandboxes>>,
    group: &dyn SandboxGroup,
    spec: &SandboxSpec,
) -> Result<SandboxRef, GroupError> {
    let mut tries = 1;
    loop {
        match group.create(spec).await {
            Err(GroupError::RateLimited { retry_after }) if tries < CREATE_TRIES => {
                let wait = retry_after.min(CREATE_MAX_WAIT);
                ether_data::log::log_line(&format!(
                    "[{}] the sandbox group is busy; the create goes again in {} s",
                    spec.name,
                    wait.as_secs()
                ));
                tokio::time::sleep(wait).await;
                tries += 1;
            }
            Err(GroupError::Quota(_)) if made_room(app).await => {}
            r => return r,
        }
    }
}

/// The keepalive of a run's sandbox: `keepalive` on a period, from the
/// create until [`Keepalive::stop`] or the drop of the run. A failed call is
/// logged; the next one is on time (a call that resumes a suspended sandbox
/// is the group's own).
pub struct Keepalive(Option<tokio::task::JoinHandle<()>>);

impl Keepalive {
    /// Starts the keepalive of `sb`, or none if the group does not suspend
    /// an idle sandbox.
    pub fn start(group: Arc<dyn SandboxGroup>, sb: SandboxRef) -> Keepalive {
        let Some(every) = group.keepalive_every(sb.kind) else {
            return Keepalive(None);
        };
        Keepalive(Some(tokio::spawn(async move {
            let mut tick = tokio::time::interval_at(tokio::time::Instant::now() + every, every);
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                tick.tick().await;
                if let Err(e) = group.keepalive(&sb).await {
                    eprintln!("[{}] keepalive: {e}", sb.name);
                }
            }
        })))
    }

    /// Whether it calls `keepalive`.
    pub fn running(&self) -> bool {
        self.0.as_ref().is_some_and(|h| !h.is_finished())
    }

    pub fn stop(&mut self) {
        if let Some(h) = self.0.take() {
            h.abort();
        }
    }
}

impl Drop for Keepalive {
    fn drop(&mut self) {
        self.stop();
    }
}

/// The sandbox that `spec` asks the group for.
fn sandbox_spec(spec: &RemoteSpec, layer: &Layer, name: String) -> SandboxSpec {
    let (_, state) = folders(spec.kind);
    let mut env = BTreeMap::from([
        (
            "ETHER_RUNNER_URL".to_string(),
            format!("{}/runner", spec.listener.url()),
        ),
        ("ETHER_RUNNER_RUN".to_string(), spec.run.clone()),
        ("ETHER_RUNNER_EPOCH".to_string(), spec.epoch.to_string()),
        ("ETHER_RUNNER_STATE".to_string(), state.to_string()),
    ]);
    if spec.token_in_env {
        env.insert("ETHER_RUNNER_TOKEN".to_string(), spec.runner_token.clone());
    }
    if let Some(e) = &spec.egress {
        env.insert("ETHER_EGRESS_GITHUB".to_string(), e.github.clone());
        match &e.trust {
            Trust::Pem(pem) => {
                env.insert("ETHER_EGRESS_CA".to_string(), ether_egress::ca_env(pem));
            }
            Trust::File(f) => {
                env.insert("ETHER_EGRESS_CA_FILE".to_string(), f.clone());
            }
        }
    }
    if crate::services::has(spec) {
        env.insert("ETHER_DOCKER".to_string(), "/var/run/docker.sock".into());
    }
    let mut labels = sandbox::labels(
        &spec.deployment,
        &spec.space,
        &spec.run,
        spec.epoch,
        &spec.node,
        spec.kind,
    );
    labels.insert(sandbox::LABEL_IDENTITY.into(), spec.identity.clone());
    SandboxSpec {
        name,
        image: spec.image.clone(),
        labels,
        size: spec.size,
        egress: layer.policy(spec.egress.as_ref().map(|e| &e.key)),
        env,
        command: spec.command.clone(),
        reference: None,
        data_disk: None,
    }
}

/// A run's runner in its sandbox. See the module documentation.
pub struct Remote {
    conn: RunnerConn,
    group: Arc<dyn SandboxGroup>,
    sb: SandboxRef,
    layer: Layer,
    keepalive: Keepalive,
    acks: Arc<Acks>,
    /// The newest checkpoint.
    ckpt: Option<Checkpoint>,
    /// Events made from one frame, not handed to the run yet.
    queue: VecDeque<Value>,
    /// Since when the connection is down, and when to look at the sandbox
    /// next.
    down_since: Option<tokio::time::Instant>,
    next_look: Option<tokio::time::Instant>,
    error: Option<String>,
    /// The runner did not come back within the grace, and its sandbox
    /// still runs.
    gave_up: bool,
    /// The look into a sandbox whose runner never came (see [`look_inside`]).
    looking: Option<tokio::task::JoinHandle<()>>,
    /// Whether the runner of this sandbox has connected once.
    seen: bool,
    /// The stage has a list of repositories: the runner must take one.
    list: bool,
    /// The stage has a setup command, which a runner before 0.1.21 ignores.
    setup: bool,
    /// The repositories whose saved change is finished work, by key and
    /// folder (see [`ether_runs::carried`]).
    finished: Vec<(String, String)>,
    /// The sandbox may use Docker while this run is live.
    docker: Option<crate::services::Open>,
}

impl Remote {
    /// Registers the runner, then creates its sandbox (or finds the one of
    /// this run and epoch). With [`RemoteSpec::adopt`], registers the
    /// sandbox that is there at this epoch, with no create.
    pub async fn start(mut spec: RemoteSpec) -> Result<Remote, String> {
        let runner_token = spec.runner_token.clone();
        // A reattached runner took its stage from an earlier owner.
        let list = spec.adopt.is_none() && spec.stage.repos.is_some();
        let setup = spec.adopt.is_none() && spec.stage.setup.is_some() && !spec.stage.ship_only;
        let name = match &spec.adopt {
            Some(a) => a.sandbox.clone(),
            None => sandbox::sandbox_name(&spec.deployment, &spec.run, spec.epoch),
        };
        let signed = ether_runner_link::token::looks_signed(&runner_token);
        let conn = runner_conn::expect(Expect {
            run: spec.run.clone(),
            epoch: spec.epoch,
            runner_token: runner_token.clone(),
            gateway_token: Some(spec.gateway_token.clone()),
            pins: Pins::default(),
            node: spec.node.clone(),
            sandbox: signed.then(|| name.clone()),
            since: spec.adopt.as_ref().map_or(spec.epoch, |a| a.since),
            acked: spec.acks.committed.load(Ordering::SeqCst),
            files: spec.files.clone(),
            origin: spec.adopt.as_ref().and_then(|a| a.origin.clone()),
        });
        let layer = Layer::of(&spec);
        // A reattached runner has its stage already and ignores this one.
        conn.send(&Down::Stage(Box::new(std::mem::take(&mut spec.stage))));
        if spec.adopt.is_some() {
            let sb = SandboxRef {
                name,
                kind: spec.kind,
            };
            let keepalive = Keepalive::start(spec.group.clone(), sb.clone());
            // The egress key of the run's last owner is dead: a new one. A
            // failure costs the ruled hosts, not the run.
            if let Some(e) = &spec.egress {
                ether_run_tokens::bind_egress(&spec.gateway_token, e.key.expose(), &sb.name);
                if let Err(e) = spec
                    .group
                    .set_egress(&sb, &layer.policy(Some(&e.key)))
                    .await
                {
                    eprintln!("[{}] the new egress key was not set: {e}", sb.name);
                }
            }
            let docker = crate::services::open(&spec, &layer, &sb);
            return Ok(Remote {
                conn,
                group: spec.group,
                sb,
                layer,
                keepalive,
                acks: spec.acks,
                ckpt: None,
                queue: VecDeque::new(),
                // The runner has no connection to this node yet: the grace
                // starts now.
                down_since: Some(tokio::time::Instant::now()),
                next_look: None,
                error: None,
                gave_up: false,
                looking: None,
                seen: true,
                list,
                setup,
                finished: spec.finished,
                docker,
            });
        }
        if let Some(e) = &spec.egress
            && !ether_run_tokens::bind_egress(&spec.gateway_token, e.key.expose(), &name)
        {
            return Err("the run token is not live".into());
        }
        let sspec = sandbox_spec(&spec, &layer, name);
        // The run's sandboxes of an older epoch serve no one: their node
        // lost the run (it stopped, or died with the sandbox still up in a
        // group that every node reaches). Remove them now, not at the next
        // sweep. A failure here leaves them to the sweep.
        match sandbox::sweep::clear_older(&*spec.group, &spec.deployment, &spec.run, spec.epoch)
            .await
        {
            Ok(gone) => {
                for name in gone {
                    ether_data::log::log_line(&format!(
                        "[{}] removed the sandbox {name} of an older epoch",
                        sspec.name
                    ));
                }
            }
            Err(e) => eprintln!(
                "[{}] the sandboxes of older epochs were not removed: {e}",
                sspec.name
            ),
        }
        let start = tokio::time::Instant::now();
        let sb = create_patiently(spec.app.as_ref(), spec.group.as_ref(), &sspec)
            .await
            .map_err(|e| format!("the sandbox did not start: {e}"))?;
        ether_data::log::log_line(&format!(
            "[{}] the create took {} ms",
            sspec.name,
            start.elapsed().as_millis()
        ));
        let keepalive = Keepalive::start(spec.group.clone(), sb.clone());
        let docker = crate::services::open(&spec, &layer, &sb);
        Ok(Remote {
            conn,
            group: spec.group,
            sb,
            layer,
            keepalive,
            acks: spec.acks,
            ckpt: None,
            queue: VecDeque::new(),
            // Down until the runner's first connection, so a runner that
            // never comes ends the run after the grace.
            down_since: Some(tokio::time::Instant::now()),
            next_look: None,
            error: None,
            gave_up: false,
            looking: None,
            seen: false,
            list,
            setup,
            finished: spec.finished,
            docker,
        })
    }

    /// Creates the sandbox of `spec` before the message that it waits for.
    /// It has no rights: its runner gets no stage and no run token, and its
    /// egress key is bound to no run. One try, which takes no other
    /// sandbox's room.
    pub async fn prepare(spec: &RemoteSpec) -> Result<Keepalive, String> {
        let layer = Layer::of(spec);
        let name = sandbox::sandbox_name(&spec.deployment, &spec.run, spec.epoch);
        let sb = spec
            .group
            .create(&sandbox_spec(spec, &layer, name))
            .await
            .map_err(|e| e.to_string())?;
        Ok(Keepalive::start(spec.group.clone(), sb))
    }

    /// Takes a kept sandbox (`spec.adopt`, with what the node has of it) for
    /// the next run of its thread. Once this returns, the runner's work
    /// folder is right for the run and its harness starts. An error: the
    /// sandbox is of no use, and the caller deletes it.
    pub async fn reuse(spec: RemoteSpec, held: crate::kept::Held) -> Result<Remote, String> {
        let a = spec.adopt.clone().ok_or("no sandbox to use again")?;
        let crate::kept::Held {
            conn: old,
            keepalive,
            key: known,
            fresh,
            ..
        } = held;
        let conn = runner_conn::expect(Expect {
            run: spec.run.clone(),
            epoch: spec.epoch,
            runner_token: spec.runner_token.clone(),
            gateway_token: Some(spec.gateway_token.clone()),
            pins: Pins::default(),
            node: spec.node.clone(),
            sandbox: Some(a.sandbox.clone()),
            since: a.since,
            acked: spec.acks.committed.load(Ordering::SeqCst),
            files: spec.files.clone(),
            origin: a.origin.clone(),
        });
        let layer = Layer::of(&spec);
        let sb = SandboxRef {
            name: a.sandbox,
            kind: spec.kind,
        };
        // The runner dials again, and gets the new slot with the new token.
        if let Some(old) = old {
            old.moved(0);
        }
        let start = tokio::time::Instant::now();
        let info = spec
            .group
            .inspect(&sb)
            .await
            .map_err(|e| format!("the group: {e}"))?
            .ok_or("it is gone")?;
        let was = info.state;
        match was {
            SandboxState::Running | SandboxState::Starting => {}
            SandboxState::Unknown => return Err("its state is unknown".into()),
            SandboxState::Suspended | SandboxState::Stopped => loop {
                match spec.group.resume(&sb).await {
                    Ok(()) => break,
                    Err(GroupError::Quota(_)) if made_room(spec.app.as_ref()).await => {}
                    Err(e) => return Err(format!("it was not resumed: {e}")),
                }
            },
        }
        let awake = start.elapsed().as_millis();
        let keepalive = match keepalive {
            Some(k) if k.running() => k,
            _ => Keepalive::start(spec.group.clone(), sb.clone()),
        };
        let mut r = Remote {
            conn,
            group: spec.group.clone(),
            sb,
            layer,
            keepalive,
            acks: spec.acks.clone(),
            ckpt: None,
            queue: VecDeque::new(),
            down_since: fresh.then_some(start),
            next_look: None,
            error: None,
            gave_up: false,
            looking: None,
            seen: !fresh,
            list: spec.stage.repos.is_some(),
            setup: fresh && spec.stage.setup.is_some() && !spec.stage.ship_only,
            finished: spec.finished.clone(),
            docker: None,
        };
        tokio::time::timeout_at(start + REUSE_CONNECT, async {
            while !matches!(r.conn.next().await, Some(Incoming::Connected(_)) | None) {}
        })
        .await
        .map_err(|_| {
            format!(
                "its runner did not connect within {} s",
                REUSE_CONNECT.as_secs()
            )
        })?;
        r.fits()?;
        ether_data::log::log_line(&format!(
            "[{}] the kept sandbox's runner connected in {} ms ({}; {})",
            r.sb.name,
            start.elapsed().as_millis(),
            match was {
                SandboxState::Running => "it was awake".to_string(),
                _ => format!("the resume took {awake} ms of it"),
            },
            match r.conn.hello().and_then(|h| h.dials) {
                Some(d) => d.to_string(),
                None => "its runner is too old to count its dials".into(),
            }
        ));
        if let Some(e) = &spec.egress {
            // The key that was set when it went idle is this run's now. With
            // none known, a new one; either way wait until it applies.
            let (key, set) = match known {
                Some(k) => k,
                None => {
                    r.group
                        .set_egress(&r.sb, &r.layer.policy(Some(&e.key)))
                        .await
                        .map_err(|e| format!("its egress key was not set: {e}"))?;
                    (e.key.clone(), tokio::time::Instant::now())
                }
            };
            if !ether_run_tokens::bind_egress(&spec.gateway_token, key.expose(), &r.sb.name) {
                return Err("the run token is not live".into());
            }
            // After the bind: its key hangs on the one of the sandbox.
            r.docker = crate::services::open(&spec, &r.layer, &r.sb);
            // A new sandbox had this key from its create on.
            if !fresh {
                tokio::time::sleep_until(set + r.group.egress_settle(r.sb.kind)).await;
            }
        }
        // It waited with no stage: from here on it is a sandbox that just
        // started.
        if fresh {
            r.connected();
            r.conn.send(&Down::Stage(Box::new(spec.stage)));
            return Ok(r);
        }
        let next = Down::Next {
            run: spec.run.clone(),
            stage: Box::new(Down::Stage(Box::new(spec.stage))),
        };
        r.conn.send(&next);
        tokio::time::timeout(REUSE_READY, r.ready(&spec.run, &next))
            .await
            .map_err(|_| {
                format!(
                    "its work folder was not ready within {} s",
                    REUSE_READY.as_secs()
                )
            })??;
        Ok(r)
    }

    /// Waits for the runner's `ready` for `run`. What the last run left is
    /// dropped. After a break the runner gets `next` again (it takes it
    /// once).
    async fn ready(&mut self, run: &str, next: &Down) -> Result<(), String> {
        loop {
            match self.conn.next().await.ok_or("its connection ended")? {
                Incoming::Connected(_) => self.conn.send(next),
                Incoming::Disconnected { .. } => {}
                Incoming::Checkpoint { seq, .. } => self.held(seq),
                Incoming::Event { seq, up } => {
                    self.held(seq);
                    if let Up::Ready { run: r, error, .. } = *up
                        && r == run
                    {
                        return match error {
                            None => Ok(()),
                            Some(e) => Err(format!("its work folder: {e}")),
                        };
                    }
                }
            }
        }
    }

    /// Whether the sandbox can serve another run after this one: its runner
    /// is connected, knows `next`, and any node can check its token.
    pub fn reusable(&self) -> bool {
        self.error.is_none()
            && self.down_since.is_none()
            && ether_runner_link::token::looks_signed(&self.layer.runner_token)
            && self
                .conn
                .hello()
                .is_some_and(|h| h.ops.iter().any(|o| o == "ready"))
    }

    /// Whether the sandbox has an egress key.
    pub fn ruled(&self) -> bool {
        self.layer.ruled()
    }

    /// Lets the sandbox stay after its run: connected and awake.
    pub fn keep(self) -> Idle {
        self.conn.close_files();
        Idle {
            conn: self.conn,
            keepalive: self.keepalive,
            group: self.group,
            sb: self.sb,
            layer: self.layer,
        }
    }

    /// The sandbox's name.
    pub fn sandbox(&self) -> &str {
        &self.sb.name
    }

    /// Whether the runner can do `what` (see `Hello::ops`).
    pub fn can(&self, what: &str) -> bool {
        self.conn
            .hello()
            .is_some_and(|h| h.ops.iter().any(|o| o == what))
    }

    /// Whether the node keeps the sandbox awake now.
    pub fn keeps_alive(&self) -> bool {
        self.keepalive.running()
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
                is_error: v["is_error"] == json!(true),
                take: serde_json::from_value(v["take"].clone()).ok(),
            },
            _ => return,
        };
        self.conn.send(&d);
    }

    /// Acks what the run has: with acks from the store, what a commit
    /// holds; else what the run took.
    fn ack_now(&mut self) {
        let seq = match self.acks.stored.load(Ordering::SeqCst) {
            true => self.acks.committed.load(Ordering::SeqCst),
            false => self.acks.held(),
        };
        if seq > self.conn.acked() {
            self.conn.ack(seq);
        }
    }

    fn held(&mut self, seq: u64) {
        self.acks.held.fetch_max(seq, Ordering::SeqCst);
    }

    /// Whether the sandbox no longer runs.
    async fn sandbox_gone(&self) -> bool {
        match self.group.inspect(&self.sb).await {
            Ok(Some(i)) => i.state == SandboxState::Stopped,
            Ok(None) => true,
            Err(_) => false,
        }
    }

    /// Whether the runner takes the stage of this run.
    fn fits(&self) -> Result<(), String> {
        let ok = |h: &Hello| h.ops.iter().any(|o| o == REPOS);
        match self.conn.hello() {
            Some(h) if self.list && !ok(&h) => Err(format!(
                "the runner of this sandbox (ether-runner {}) is too old for this version of \
                 Ether: it does not know a list of repositories. Update the sandbox image",
                h.runner.version
            )),
            _ => Ok(()),
        }
    }

    /// The runner is there: the grace ends.
    fn connected(&mut self) {
        if let Err(e) = self.fits() {
            self.error = Some(e);
        }
        let down = self.down_since.take();
        if !std::mem::replace(&mut self.seen, true)
            && let Some(since) = down
        {
            self.queue.push_back(json!({"type": "runner_connected"}));
            let hello = self.conn.hello();
            let runs = |h: &Hello| h.ops.iter().any(|o| o == SETUP_COMMAND);
            if let Some(h) = hello.filter(|h| self.setup && !runs(h)) {
                self.queue.push_back(json!({
                    "type": "runner_setup", "state": SetupState::Failed, "what": "command",
                    "title": "The setup command did not run",
                    "detail": format!(
                        "The runner of this sandbox (ether-runner {}) is too old for a setup \
                         command. Update the sandbox image.",
                        h.runner.version
                    ),
                }));
            }
            let dials = self.conn.hello().and_then(|h| h.dials);
            ether_data::log::log_line(&format!(
                "[{}] the runner connected {} ms after the create{}",
                self.sb.name,
                since.elapsed().as_millis(),
                dials.map(|d| format!(" ({d})")).unwrap_or_default()
            ));
        }
    }

    /// The next thing from the runner. While the connection is down it
    /// looks at the sandbox each second: a stopped sandbox, or no reconnect
    /// within the grace, is an error (none). Cancel safe: `drive` races it
    /// with its timer.
    async fn incoming(&mut self) -> Option<Incoming> {
        loop {
            // Kept across calls like the deadline below: `drive` drops this
            // future at each of its ticks.
            if let Some(looking) = &mut self.looking {
                let _ = looking.await;
                self.looking = None;
                self.error = Some(format!(
                    "the runner did not connect within {} s",
                    RECONNECT_GRACE.as_secs()
                ));
                return None;
            }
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
                        self.error = Some(match self.group.out_of_memory(&self.sb).await {
                            true => "the sandbox ran out of memory and stopped".into(),
                            false => "the runner's sandbox stopped".into(),
                        });
                        return None;
                    }
                    if since.elapsed() >= RECONNECT_GRACE {
                        if !self.seen {
                            // A runner that never came is a failed start: no
                            // other gateway can do more with its sandbox.
                            // The run deletes it next, so look inside first.
                            let (group, sb) = (self.group.clone(), self.sb.clone());
                            let secret = self.layer.runner_token.clone();
                            self.looking = Some(tokio::spawn(look_inside(group, sb, secret)));
                            continue;
                        }
                        self.gave_up = true;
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
                Incoming::Connected(_) => self.connected(),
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
            Up::ToolQuiet { id, quiet_ms, .. } => json!({"type": "tool_quiet", "toolCallId": id,
                "quiet_ms": quiet_ms}),
            Up::Setup {
                state,
                title,
                detail,
                what,
                ..
            } => json!({"type": "runner_setup", "state": state, "title": title, "detail": detail,
                "what": what}),
            Up::Settled {
                aborted, steers, ..
            } => json!({"type": "agent_settled", "aborted": aborted, "steers": steers}),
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
            Up::ToolCall {
                call, name, args, ..
            } if ether_api::helpers::is_tool(&name) => {
                json!({"type": "ether_tool_call", "id": call, "name": name, "args": args})
            }
            Up::ToolCall { call, name, .. } => {
                let answer = end_answer(&name);
                self.conn.send(&Down::ToolResult {
                    call,
                    is_error: answer.is_none(),
                    text: answer
                        .map_or_else(|| format!("this node has no tool {name}"), String::from),
                    take: None,
                });
                return None;
            }
            _ => return None,
        })
    }

    /// Whether the runner did not reconnect within the grace while its
    /// sandbox still ran: the run hands over in place of a failure.
    pub fn gave_up_alive(&self) -> bool {
        self.gave_up
    }

    /// Why the runner is gone.
    pub fn exit_reason(&self) -> String {
        match &self.error {
            Some(e) => format!("the runner stopped: {e}"),
            None => "the runner stopped".into(),
        }
    }

    /// The `runstate` of the newest checkpoint: its session and its files,
    /// which count only together.
    pub fn state(&self) -> Option<Value> {
        let c = self.ckpt.as_ref()?;
        let mut s = json!({"session": c.session.as_ref()?});
        if let Some(f) = &c.files {
            s["files"] = json!({"manifest": f.manifest, "change": true});
            // One that was not there: its finished work is still in the files.
            let there = |folder: &str| c.repos.iter().flatten().any(|r| r.folder == folder);
            let finished: Vec<&String> = self
                .finished
                .iter()
                .filter(|(_, folder)| !there(folder))
                .map(|(key, _)| key)
                .collect();
            if !finished.is_empty() {
                s["files"]["finished"] = json!(finished);
            }
        }
        Some(s)
    }

    /// The change of each repository in the newest checkpoint. Nothing
    /// before the first checkpoint, and nothing of a repository that is not
    /// there. A runner with an older stage has one, with no folder name.
    pub fn changes(&self) -> Vec<CheckpointRepo> {
        let Some(c) = &self.ckpt else {
            return Vec::new();
        };
        match &c.repos {
            Some(r) => r.clone(),
            None if c.base.is_some() => vec![CheckpointRepo {
                folder: String::new(),
                base: c.base.clone(),
                start: c.start.clone(),
                diff_base: c.diff_base.clone(),
                diff_start: c.diff_start.clone(),
                numstat: c.numstat.clone(),
                own: None,
            }],
            None => Vec::new(),
        }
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
                Incoming::Connected(_) => self.connected(),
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

    /// Ship: the runner commits and pushes the run branch of each repository
    /// through the Git route. A push that fails is in its entry. A runner
    /// with an older stage answers with one, with no folder name.
    pub async fn ship(
        &mut self,
        message: &str,
        messages: &std::collections::BTreeMap<String, String>,
    ) -> Result<Vec<ShippedRepo>, String> {
        self.conn.send(&Down::Ship {
            message: message.to_string(),
            messages: Some(messages.clone()),
        });
        self.until(|u| match u {
            Up::Shipped {
                head,
                pushed,
                error,
                kept_out,
                repos,
                ..
            } => Some(match (repos, error) {
                // The ship as a whole failed.
                (Some(r), Some(e)) if r.is_empty() => Err(e.clone()),
                (Some(r), _) => Ok(r.clone()),
                (None, _) => Ok(vec![ShippedRepo {
                    folder: String::new(),
                    head: head.clone(),
                    pushed: *pushed,
                    error: error.clone(),
                    kept_out: kept_out.clone(),
                    commits: None,
                }]),
            }),
            _ => None,
        })
        .await?
    }

    /// Park: the runner saves the session in a last checkpoint and stops its
    /// harness.
    pub async fn park(&mut self) -> Result<(), String> {
        self.conn.send(&Down::Park);
        let r = self
            .until(|u| matches!(u, Up::Parked { .. }).then_some(()))
            .await;
        // A parked sandbox gets no keepalive: it suspends or is destroyed.
        self.keepalive.stop();
        r
    }

    /// Lets the sandbox go with no stop and no destroy: another gateway
    /// node adopts it. The handle comes back, for the `moved` that the run
    /// sends once its lease is free ([`RunnerConn::moved`]).
    pub fn release(mut self) -> RunnerConn {
        self.ack_now();
        self.keepalive.stop();
        self.conn
    }

    /// Stops the runner and destroys its sandbox.
    pub async fn stop(mut self) {
        self.keepalive.stop();
        // Before the destroy: no services VM starts after it.
        self.docker = None;
        self.conn.send(&Down::Stop);
        if let Err(e) = self.group.destroy(&self.sb).await {
            eprintln!("[{}] the sandbox was not removed: {e}", self.sb.name);
        }
        drop(self.conn);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ether_sandbox::sandbox::fake::FakeGroup;

    const IDLE: Duration = Duration::from_secs(60);

    fn spec(group: Arc<dyn SandboxGroup>, run: &str) -> RemoteSpec {
        RemoteSpec {
            app: None,
            group,
            kind: SandboxKind::Microsandbox,
            image: "ether-sandbox:fake".into(),
            command: Vec::new(),
            deployment: "dep1".into(),
            node: "node_a".into(),
            space: "s1".into(),
            run: run.into(),
            epoch: 1,
            identity: "person:p-test".into(),
            listener: Listener::At {
                host: "10.0.0.4".into(),
                port: 8090,
                tls: false,
            },
            token_in_env: false,
            gateway_token: "gw".into(),
            runner_token: ether_data::util::random_hex(24),
            adopt: None,
            acks: Arc::new(Acks::default()),
            files: None,
            stage: Stage::default(),
            size: Size::default(),
            docker: Some(Size::default()),
            egress: None,
            finished: Vec::new(),
        }
    }

    /// Moves the paused clock on by `d` in one-second steps, letting the
    /// keepalive task run at each step.
    async fn pass(d: Duration) {
        let mut left = d;
        while !left.is_zero() {
            let step = left.min(Duration::from_secs(1));
            tokio::time::advance(step).await;
            tokio::task::yield_now().await;
            left -= step;
        }
    }

    async fn state(g: &FakeGroup, name: &str) -> Option<SandboxState> {
        let sb = SandboxRef {
            name: name.into(),
            kind: SandboxKind::Microsandbox,
        };
        g.inspect(&sb).await.unwrap().map(|i| i.state)
    }

    #[tokio::test(start_paused = true)]
    async fn a_turn_longer_than_the_idle_window_keeps_its_sandbox() {
        let g = Arc::new(FakeGroup::new(SandboxKind::Microsandbox, 4).with_idle_suspend(IDLE));
        // The fake suspends a sandbox that nobody keeps alive.
        let mut idle = Remote::start(spec(g.clone(), "run_idle")).await.unwrap();
        idle.keepalive.stop();
        let idle_name = idle.sandbox().to_string();

        let r = Remote::start(spec(g.clone(), "run_long")).await.unwrap();
        let name = r.sandbox().to_string();
        assert!(r.keeps_alive());
        // A turn of five idle windows and 10 s (off the 20 s beat).
        pass(IDLE * 5 + Duration::from_secs(10)).await;
        assert_eq!(state(&g, &idle_name).await, Some(SandboxState::Stopped));
        assert_eq!(state(&g, &name).await, Some(SandboxState::Running));
        // Every 20 s: 15 calls in 310 s.
        assert_eq!(g.keepalives(), 15);

        // The end of the run: no more keepalive, and the sandbox is gone.
        r.stop().await;
        pass(IDLE * 2).await;
        assert_eq!(g.keepalives(), 15);
        assert_eq!(state(&g, &name).await, None);
        idle.stop().await;
    }

    #[tokio::test(start_paused = true)]
    async fn a_busy_group_gets_the_create_again_after_its_wait() {
        use ether_sandbox::sandbox::conformance::Faults;
        let busy = || GroupError::RateLimited {
            retry_after: Duration::from_secs(7),
        };
        let g = Arc::new(FakeGroup::new(SandboxKind::Microsandbox, 4));
        g.fail_next_create(busy());
        g.fail_next_create(busy());
        let t = tokio::time::Instant::now();
        let r = Remote::start(spec(g.clone(), "run_busy")).await.unwrap();
        assert_eq!(t.elapsed().as_secs(), 14);
        r.stop().await;

        // A group that stays busy: the run hears it after four tries.
        for _ in 0..CREATE_TRIES {
            g.fail_next_create(busy());
        }
        assert!(Remote::start(spec(g.clone(), "run_full")).await.is_err());
    }

    #[tokio::test(start_paused = true)]
    async fn the_keepalive_stops_when_it_is_stopped() {
        let g = Arc::new(FakeGroup::new(SandboxKind::Microsandbox, 4).with_idle_suspend(IDLE));
        let mut r = Remote::start(spec(g.clone(), "run_park")).await.unwrap();
        let name = r.sandbox().to_string();
        pass(IDLE * 2).await;
        assert_eq!(state(&g, &name).await, Some(SandboxState::Running));
        // What `park` does once the runner parked.
        r.keepalive.stop();
        assert!(!r.keeps_alive());
        let calls = g.keepalives();
        pass(IDLE).await;
        assert_eq!(g.keepalives(), calls);
        assert_eq!(state(&g, &name).await, Some(SandboxState::Stopped));
        r.stop().await;
    }

    #[tokio::test(start_paused = true)]
    async fn the_keepalive_covers_the_whole_warm_window_and_ends_with_it() {
        // The window, and 10 s (off the 100 s beat).
        let warm = Duration::from_secs(15 * 60 + 10);
        // As on ACA: the group suspends after 300 s.
        let g = Arc::new(
            FakeGroup::new(SandboxKind::Microsandbox, 4)
                .with_idle_suspend(Duration::from_secs(300)),
        );
        let r = Remote::start(spec(g.clone(), "run_warm")).await.unwrap();
        let name = r.sandbox().to_string();
        let idle = r.keep();
        pass(warm).await;
        assert_eq!(state(&g, &name).await, Some(SandboxState::Running));
        assert_eq!(g.keepalives(), 9, "every 100 s");
        // The end of the window drops it (`Keeper::suspend`).
        drop(idle.keepalive);
        pass(Duration::from_secs(300)).await;
        assert_eq!(g.keepalives(), 9);
        assert_eq!(state(&g, &name).await, Some(SandboxState::Stopped));
    }

    #[tokio::test(start_paused = true)]
    async fn an_adopted_runner_that_does_not_come_back_ends_the_wait() {
        let g = Arc::new(FakeGroup::new(SandboxKind::Microsandbox, 4));
        let first = Remote::start(spec(g.clone(), "run_back")).await.unwrap();
        let mut again = spec(g.clone(), "run_back");
        again.adopt = Some(Adopt {
            sandbox: first.sandbox().to_string(),
            since: again.epoch,
            origin: None,
        });
        let mut r = Remote::start(again).await.unwrap();
        let t = tokio::time::Instant::now();
        assert!(r.next().await.is_none());
        assert_eq!(
            r.exit_reason(),
            "the runner stopped: the runner did not reconnect within 90 s"
        );
        assert!(t.elapsed() < RECONNECT_GRACE + LOOK_EVERY * 2);
        r.stop().await;
    }

    #[tokio::test(start_paused = true)]
    async fn a_runner_that_never_connects_is_looked_at_before_the_run_fails() {
        let g = Arc::new(FakeGroup::new(SandboxKind::Microsandbox, 4));
        let mut r = Remote::start(spec(g.clone(), "run_never")).await.unwrap();
        let t = tokio::time::Instant::now();
        // As `drive` does it: the wait is dropped at each tick.
        let end = loop {
            tokio::select! {
                v = r.next() => break v,
                _ = tokio::time::sleep(Duration::from_millis(300)) => {}
            }
        };
        assert!(end.is_none());
        assert_eq!(
            r.exit_reason(),
            "the runner stopped: the runner did not connect within 90 s"
        );
        assert!(!r.gave_up_alive());
        assert!(t.elapsed() < RECONNECT_GRACE + LOOK_INSIDE);
        // The sandbox is still there, so the look came before the delete.
        let sb = r.sb.clone();
        assert!(g.inspect(&sb).await.unwrap().is_some());

        let none = inside(&*g, &sb, "key").await;
        assert!(none.contains("wrote no log"), "{none}");
        let line = b"ether-runner: 10 dials, key=key-1\n";
        g.put_file(&sb.name, "/tmp/ether-runner/runner.log", line);
        let some = inside(&*g, &sb, "key-1").await;
        assert!(some.ends_with("10 dials, key=***"), "{some}");
        r.stop().await;
        assert_eq!(inside(&*g, &sb, "key").await, "the sandbox is gone");
    }

    #[tokio::test(start_paused = true)]
    async fn a_kept_sandbox_whose_runner_does_not_connect_is_of_no_use() {
        let g = Arc::new(FakeGroup::new(SandboxKind::Microsandbox, 4));
        let r = Remote::start(spec(g.clone(), "run_quiet")).await.unwrap();
        let idle = r.keep();
        let mut next = spec(g.clone(), "run_next");
        next.adopt = Some(Adopt {
            sandbox: idle.sb.name.clone(),
            since: 1,
            origin: Some("run_quiet".into()),
        });
        let rec = serde_json::from_value(json!({
            "id": idle.sb.name, "space": "s1", "thread": "t1", "project": null,
            "agent": null, "person": "p-test", "origin": "run_quiet", "since": 1,
            "born": 1, "print": "", "node": "node_a", "run": "run_next",
            "ready": false, "acked": 0, "warm_until": 2, "until": 3, "idle": 1
        }))
        .unwrap();
        let held = crate::kept::Held {
            rec,
            conn: Some(idle.conn),
            keepalive: Some(idle.keepalive),
            key: None,
            fresh: false,
        };
        let t = tokio::time::Instant::now();
        let e = Remote::reuse(next, held).await.err().expect("no runner");
        assert!(e.contains("did not connect"), "{e}");
        assert_eq!(t.elapsed(), REUSE_CONNECT);
    }

    #[tokio::test]
    async fn a_group_that_does_not_suspend_gets_no_keepalive() {
        let g = Arc::new(FakeGroup::new(SandboxKind::Microsandbox, 4));
        let r = Remote::start(spec(g.clone(), "run_local")).await.unwrap();
        assert!(!r.keeps_alive());
        r.stop().await;
        assert_eq!(g.keepalives(), 0);
    }
}
