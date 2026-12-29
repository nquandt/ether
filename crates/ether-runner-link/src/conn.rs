//! The node's side of the runner connection: `/runner`, a WebSocket on the
//! sandbox listener (the gateway listener, never the public one), and
//! [`RunnerConn`], the handle that a run holds.
//!
//! - **Expect.** Before a sandbox starts, the node registers what it expects
//!   with [`expect`]: the run, the lease epoch, a runner token made for this
//!   one sandbox, and the run's gateway token. The gateway token is then
//!   bound to the connection: it works only for model calls that arrive on
//!   it ([`ether_run_tokens::bind_conn`]).
//! - **Refusals.** A forged, expired or unknown runner token gets 401 at the
//!   upgrade. A hello with no common protocol version, another run than the
//!   token's, an epoch outside the sandbox's (from its create to the lease's
//!   now), or a slot older than the run's newest epoch gets `refused` and a
//!   close.
//! - **No slot here.** A signed token ([`crate::token`]) whose
//!   sandbox has no slot on this node is looked up in the store: a run that
//!   is not running, or that has another current sandbox, is refused
//!   (`fenced`); a run that another live node holds gets `moved` (dial
//!   again later); a free or expired lease (or this node's own) wakes the
//!   run placement, which adopts the sandbox, and the connection goes on
//!   once its slot is there (design/remote-runner.md, section 14).
//! - **Kept.** A sandbox that stays for its thread's next run
//!   (`kept.rs` of `ether`) keeps its connection. The next run gets a slot of its
//!   own with a new gateway token; the runner token still names the run that
//!   made the sandbox (design/remote-runner.md, section 15).
//! - **Supersede.** A second connection with the same token, run and epoch
//!   replaces the first: the old one gets `superseded` and is closed. So a
//!   runner that reconnects always wins over its own dead socket, and a
//!   sandbox has one connection at a time.
//! - **Acks and replay.** Events, tool calls and checkpoints carry the
//!   runner's sequence. The node hands each one to the run once, in order;
//!   the run acks it after it has handled or committed it ([`RunnerConn::ack`]).
//!   After a reconnect the runner replays what was not acked, and the node
//!   drops what it has already handed on.
//! - **Checkpoints** come in parts; one is handed on only when every part has
//!   arrived and its hashes match. A bad one closes the connection, so the
//!   runner sends it again.
//! - **Model calls** on the connection go through the same gateway code as a
//!   `/gw` call ([`ether_model_gateway::ModelGateway::serve`]): the path allowlist, the limits
//!   and the `gwcall` audit. The answer streams back in parts.
//! - **Git calls** on the connection go through the same Git route code as a
//!   `/git` call (`ether_egress::GitGateway::serve`): only the run's repository,
//!   the push policy, the caps and the `gitcall` audit. The request body
//!   streams up in parts, the answer streams back as a model call's does.
//!
//! The frames are in [`ether_runner_protocol`]. The design is
//! `docs/design/remote-runner.md`.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use axum::body::Body;
use axum::extract::State;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::http::{HeaderMap, Request, StatusCode};
use axum::response::{IntoResponse, Response};
use futures_util::{SinkExt, StreamExt};
use sha2::{Digest, Sha256};
use tokio::sync::{mpsc, watch};

use crate::RunnerLink;
use ether_data::types::{KeptSandbox, Run, RunState};
use ether_run_tokens::{self as run_tokens, Caller};
use ether_runner_protocol::{
    Checkpoint, DOWN_TYPES, Down, Hello, Parsed, RefuseCode, START, TOOL_QUIET, Up, VERSIONS,
    parse_up,
};

/// The largest frame the node takes: a stage with a big session.
pub const MAX_FRAME: usize = 80 << 20;
/// The most bytes that the parts of one checkpoint may hold together.
const MAX_CKPT: usize = 256 << 20;
/// The most bytes of Git bodies that may wait for the host, for one run.
const MAX_GIT_WAITING: usize = 256 << 20;
/// How long the node waits for the hello after the upgrade.
const HELLO_WAIT: Duration = Duration::from_secs(15);
/// The largest part of a model answer in one frame.
const BODY_PART: usize = 256 << 10;
/// The longest wait that `moved` asks of a runner while another node holds
/// the run.
const MOVED_MAX_MS: u64 = 5_000;
/// The wait that `moved` asks when this node could not adopt the sandbox in
/// time.
const MOVED_RETRY_MS: u64 = 1_000;

/// What a run expects of the runner in its sandbox.
#[derive(Clone, Debug, Default)]
pub struct Expect {
    pub run: String,
    pub epoch: u64,
    /// Made for this one sandbox; the runner sends it as a bearer token on
    /// the upgrade.
    pub runner_token: String,
    /// The run's gateway token, bound to this connection.
    pub gateway_token: Option<String>,
    /// The versions the node pins; an older runner is updated at a safe
    /// point ([`RunnerConn::outdated`]).
    pub pins: Pins,
    /// The node that holds the slot; empty for any node in this process.
    pub node: String,
    /// The sandbox, for a signed runner token: the slot is found by it, and
    /// any node can check the token. None for a plain token (found by the
    /// token itself).
    pub sandbox: Option<String>,
    /// The lease epoch that created the sandbox; 0 for `epoch`. A hello may
    /// name any epoch from it to `epoch`: a reattached runner knows the
    /// epoch of its last welcome.
    pub since: u64,
    /// What the run has committed already (the store's `runner_ack`): the
    /// runner replays only what comes after.
    pub acked: u64,
    /// Whose step files the runner may store and read; none: it has none.
    pub files: Option<ether_checkpoints::Scope>,
    /// The run that made the sandbox, if `run` reuses a kept one (see
    /// `kept.rs` of `ether`): the runner's token and hello name it.
    pub origin: Option<String>,
}

impl Expect {
    /// The run that the runner's token and hello name.
    fn origin(&self) -> &str {
        self.origin.as_deref().unwrap_or(&self.run)
    }

    fn key(&self) -> String {
        match &self.sandbox {
            Some(s) => format!("sandbox:{s}"),
            None => format!("token:{}", self.runner_token),
        }
    }

    fn since(&self) -> u64 {
        match self.since {
            0 => self.epoch,
            s => s.min(self.epoch),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Pins {
    pub runner: Option<String>,
    pub harness: Option<String>,
    pub image: Option<String>,
}

/// What the run gets from its runner.
#[derive(Clone, Debug, PartialEq)]
pub enum Incoming {
    /// A connection was accepted (the first one, or one after a break).
    Connected(Box<Hello>),
    /// A durable frame: an event, a tool call, parked, shipped. Ack it.
    Event { seq: u64, up: Box<Up> },
    /// A whole checkpoint, its hashes checked. Commit it, then ack it.
    Checkpoint { seq: u64, ckpt: Box<Checkpoint> },
    /// The connection is gone; the runner reconnects if it can.
    Disconnected { reason: String },
}

enum Out {
    Frame(String),
    /// Send a close frame and end.
    Close,
}

struct Live {
    id: u64,
    tx: mpsc::UnboundedSender<Out>,
    /// Ends the connection at once, with no close frame.
    kill: watch::Sender<bool>,
}

struct Partial {
    seq: u64,
    parts: u64,
    sha256: String,
    got: Vec<Option<Vec<u8>>>,
}

impl Partial {
    /// Keeps one part. `Ok(true)` when all are here; an error when the parts
    /// hold more than `max` bytes.
    fn put(&mut self, part: u64, bytes: Vec<u8>, max: usize) -> Result<bool, String> {
        self.got[part as usize] = Some(bytes);
        let size: usize = self.got.iter().flatten().map(Vec::len).sum();
        if size > max {
            return Err(format!("its parts hold more than {max} bytes"));
        }
        Ok(self.got.iter().all(Option::is_some))
    }
}

/// A part of a Git body that waits for the host. Its bytes count in `waiting`
/// until it is dropped.
struct Piece {
    bytes: Vec<u8>,
    waiting: Arc<AtomicUsize>,
}

impl Piece {
    fn new(bytes: Vec<u8>, waiting: &Arc<AtomicUsize>) -> Self {
        waiting.fetch_add(bytes.len(), Ordering::Relaxed);
        Piece {
            bytes,
            waiting: waiting.clone(),
        }
    }
}

impl Drop for Piece {
    fn drop(&mut self) {
        self.waiting.fetch_sub(self.bytes.len(), Ordering::Relaxed);
    }
}

type GitBody = Result<Piece, std::io::Error>;

#[derive(Default)]
struct Inner {
    conn: Option<Live>,
    /// The highest sequence handed to the run.
    delivered: u64,
    /// The highest sequence the run acked.
    acked: u64,
    partial: Option<Partial>,
    /// Frames for the runner while no connection is up.
    pending: Vec<String>,
    replayed: u64,
    hello: Option<Hello>,
    /// The run is over: the runner stores and reads no step files.
    files_closed: bool,
    /// The protocol version of the current (or last) connection.
    version: u64,
    /// The request bodies of the Git calls in flight on this connection.
    git: HashMap<String, mpsc::UnboundedSender<GitBody>>,
    /// The bytes of Git bodies that the host has not taken yet.
    git_waiting: Arc<AtomicUsize>,
}

struct Slot {
    id: u64,
    expect: Expect,
    to_run: mpsc::UnboundedSender<Incoming>,
    inner: Mutex<Inner>,
}

impl Slot {
    /// Whose step files the runner may store and read now.
    fn files(&self) -> Option<ether_checkpoints::Scope> {
        let open = !self.inner.lock().expect("lock").files_closed;
        self.expect.files.clone().filter(|_| open)
    }
}

/// The slots by sandbox (signed tokens) or by runner token (plain ones).
static SLOTS: LazyLock<Mutex<HashMap<String, Arc<Slot>>>> = LazyLock::new(Default::default);
/// Woken at each new slot.
static REGISTERED: LazyLock<tokio::sync::Notify> = LazyLock::new(Default::default);
/// The newest epoch of each run that has a slot.
static EPOCHS: LazyLock<Mutex<HashMap<String, u64>>> = LazyLock::new(Default::default);
static NEXT: AtomicU64 = AtomicU64::new(1);

/// Registers a sandbox's runner before it starts. A newer epoch of the same
/// run fences the older ones: their connections are refused and closed.
pub fn expect(e: Expect) -> RunnerConn {
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    let (tx, rx) = mpsc::unbounded_channel();
    let slot = Arc::new(Slot {
        id,
        expect: e.clone(),
        to_run: tx,
        inner: Mutex::new(Inner {
            delivered: e.acked,
            acked: e.acked,
            ..Default::default()
        }),
    });
    {
        let mut epochs = EPOCHS.lock().expect("lock");
        let newest = epochs.entry(e.run.clone()).or_insert(e.epoch);
        *newest = (*newest).max(e.epoch);
    }
    let older: Vec<Arc<Slot>> = {
        let mut slots = SLOTS.lock().expect("lock");
        slots.insert(e.key(), slot.clone());
        slots
            .values()
            .filter(|s| s.expect.run == e.run && s.expect.epoch < e.epoch)
            .cloned()
            .collect()
    };
    for s in older {
        let mut inner = s.inner.lock().expect("lock");
        if let Some(live) = inner.conn.take() {
            let _ = live.tx.send(Out::Frame(frame(&Down::Refused {
                code: RefuseCode::Fenced,
                reason: "the run was taken with a newer epoch".into(),
            })));
            let _ = live.tx.send(Out::Close);
        }
    }
    if let Some(t) = &e.gateway_token {
        run_tokens::bind_conn(t, id);
    }
    REGISTERED.notify_waiters();
    RunnerConn { slot, rx }
}

/// The handle of one sandbox's runner, for its run.
pub struct RunnerConn {
    slot: Arc<Slot>,
    rx: mpsc::UnboundedReceiver<Incoming>,
}

impl RunnerConn {
    /// The next thing from the runner; none when the handle is closed.
    pub async fn next(&mut self) -> Option<Incoming> {
        self.rx.recv().await
    }

    /// Sends a frame down. With no connection up, it waits for the next one.
    /// A frame sent on a connection that then breaks may be lost: after a
    /// reconnect the hello's state says what the runner has.
    pub fn send(&self, d: &Down) {
        let text = frame(d);
        let mut inner = self.slot.inner.lock().expect("lock");
        match &inner.conn {
            Some(live) => {
                let _ = live.tx.send(Out::Frame(text));
            }
            None => inner.pending.push(text),
        }
    }

    /// The run has handled or committed everything up to `seq`.
    pub fn ack(&self, seq: u64) {
        let mut inner = self.slot.inner.lock().expect("lock");
        if seq <= inner.acked {
            return;
        }
        inner.acked = seq;
        if let Some(live) = &inner.conn {
            let _ = live.tx.send(Out::Frame(frame(&Down::Ack { seq })));
        }
    }

    /// The run is over and its sandbox goes idle: from now on the runner can
    /// store and read no step files.
    pub fn close_files(&self) {
        self.slot.inner.lock().expect("lock").files_closed = true;
    }

    /// The highest sequence acked so far.
    pub fn acked(&self) -> u64 {
        self.slot.inner.lock().expect("lock").acked
    }

    /// Frames that arrived again after a reconnect and were dropped.
    pub fn replayed(&self) -> u64 {
        self.slot.inner.lock().expect("lock").replayed
    }

    /// The hello of the current (or last) connection.
    pub fn hello(&self) -> Option<Hello> {
        self.slot.inner.lock().expect("lock").hello.clone()
    }

    /// Why the runner should be moved to a new sandbox at the next safe
    /// point (a turn end), if its versions are not the pinned ones.
    pub fn outdated(&self, h: &Hello) -> Option<String> {
        let p = &self.slot.expect.pins;
        let checks = [
            (
                "runner",
                p.runner.as_deref(),
                Some(h.runner.version.as_str()),
            ),
            (
                "harness",
                p.harness.as_deref(),
                Some(h.harness.version.as_str()),
            ),
            ("image", p.image.as_deref(), h.image.as_deref()),
        ];
        checks.iter().find_map(|(what, pin, has)| match pin {
            Some(pin) if Some(*pin) != *has => Some(format!(
                "the {what} is {}, the node pins {pin}",
                has.unwrap_or("unknown")
            )),
            _ => None,
        })
    }

    /// Ends the current connection at once, with no close frame, as a
    /// network break would. For tests and for a connection the node no
    /// longer trusts.
    pub fn drop_connection(&self) {
        let inner = self.slot.inner.lock().expect("lock");
        if let Some(live) = &inner.conn {
            let _ = live.kill.send(true);
        }
    }

    /// Asks the runner to dial the stable name again after `after_ms`: its
    /// run moves to another gateway node. A runner of protocol 1 has no
    /// `moved`; its connection only closes, and it reconnects as after a
    /// break. Then the handle is dropped.
    pub fn moved(self, after_ms: u64) {
        let mut inner = self.slot.inner.lock().expect("lock");
        if let Some(live) = inner.conn.take() {
            if inner.version >= 2 {
                let _ = live.tx.send(Out::Frame(frame(&Down::Moved { after_ms })));
            }
            let _ = live.tx.send(Out::Close);
        }
    }

    /// Unregisters the runner and closes its connection.
    pub fn stop(self) {}
}

impl Drop for RunnerConn {
    fn drop(&mut self) {
        let mut slots = SLOTS.lock().expect("lock");
        let key = self.slot.expect.key();
        if slots.get(&key).is_some_and(|s| s.id == self.slot.id) {
            slots.remove(&key);
        }
        drop(slots);
        let mut inner = self.slot.inner.lock().expect("lock");
        if let Some(live) = inner.conn.take() {
            let _ = live.tx.send(Out::Close);
        }
    }
}

fn frame(d: &Down) -> String {
    serde_json::to_string(d).expect("a frame serializes")
}

fn bearer(h: &HeaderMap) -> Option<&str> {
    h.get("authorization")?
        .to_str()
        .ok()?
        .strip_prefix("Bearer ")
        .map(str::trim)
}

/// The slot under `key` that node `node` may serve.
fn find(key: &str, node: &str) -> Option<Arc<Slot>> {
    SLOTS
        .lock()
        .expect("lock")
        .get(key)
        .filter(|s| s.expect.node.is_empty() || s.expect.node == node)
        .cloned()
}

/// Who a connection is for, from its runner token.
enum For {
    Slot(Arc<Slot>),
    /// A good signed token with no slot on this node (yet).
    Claims(crate::token::Claims),
}

/// `GET /runner` on the sandbox listener: the upgrade, with the runner token.
pub async fn upgrade(
    State(link): State<Arc<RunnerLink>>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    let Some(token) = bearer(&headers).map(String::from) else {
        return (StatusCode::UNAUTHORIZED, "no runner token").into_response();
    };
    let target = if crate::token::looks_signed(&token) {
        match crate::token::check(&link, &link.core.deployment_id, &token).await {
            Ok(c) => match find(&format!("sandbox:{}", c.b), &link.core.node_id) {
                Some(s) if s.expect.origin() == c.r => For::Slot(s),
                Some(_) => {
                    return (StatusCode::UNAUTHORIZED, "unknown runner token").into_response();
                }
                None => For::Claims(c),
            },
            // The key cannot be read now: the runner dials again.
            Err(crate::token::Bad::Unavailable) => {
                return (
                    StatusCode::SERVICE_UNAVAILABLE,
                    "the runner key cannot be read now",
                )
                    .into_response();
            }
            Err(e) => {
                eprintln!("runner: a token refused: {e:?}");
                return (StatusCode::UNAUTHORIZED, "unknown runner token").into_response();
            }
        }
    } else {
        match find(&format!("token:{token}"), &link.core.node_id) {
            Some(s) => For::Slot(s),
            None => return (StatusCode::UNAUTHORIZED, "unknown runner token").into_response(),
        }
    };
    ws.max_message_size(MAX_FRAME)
        .max_frame_size(MAX_FRAME)
        .on_upgrade(move |socket| serve(link, target, socket))
}

/// What to do with a good token that has no slot here.
enum NoSlot {
    Refuse(RefuseCode, String),
    /// Dial again after this many ms.
    Moved(u64),
}

/// The slot for a good token with no slot on this node: look the run up in
/// the store, and wait for the placement to adopt the sandbox if the run is
/// free here.
async fn adopt_slot(link: &RunnerLink, c: &crate::token::Claims) -> Result<Arc<Slot>, NoSlot> {
    let key = format!("sandbox:{}", c.b);
    let made_by = match link.core.spaces.get::<Run>(&c.s, &c.r).await {
        Ok(r) => r,
        Err(_) => return Err(NoSlot::Moved(MOVED_RETRY_MS)),
    };
    let live = |r: &Run| matches!(r.state, RunState::Running | RunState::NeedsInput);
    let mut run = made_by.clone();
    if !made_by.as_ref().is_some_and(live) {
        // Its run ended, or none made it (it waited for a message). A kept sandbox waits for the next run of its
        // thread, or a later run uses it now.
        match link.core.spaces.get::<KeptSandbox>(&c.s, &c.b).await {
            Ok(Some(k)) => match &k.run {
                None => return Err(NoSlot::Moved(MOVED_MAX_MS)),
                Some(r) => match link.core.spaces.get::<Run>(&c.s, r).await {
                    Ok(Some(r)) if live(&r) => run = Some(r),
                    _ => return Err(NoSlot::Moved(MOVED_RETRY_MS)),
                },
            },
            Ok(None) => {}
            Err(_) => return Err(NoSlot::Moved(MOVED_RETRY_MS)),
        }
    }
    let Some(run) = run else {
        return Err(NoSlot::Refuse(RefuseCode::Run, "the run is gone".into()));
    };
    if !live(&run) {
        return Err(NoSlot::Refuse(
            RefuseCode::Fenced,
            "the run is not running".into(),
        ));
    }
    if run.runner_sandbox != c.b {
        return Err(NoSlot::Refuse(
            RefuseCode::Fenced,
            "the run has another sandbox now".into(),
        ));
    }
    let now = link.core.now();
    if run.holder != link.core.node_id && run.lease_until >= now {
        // Another live gateway node holds the run.
        return Err(NoSlot::Moved((run.lease_until - now).min(MOVED_MAX_MS)));
    }
    // Free, expired, or this node's own: the placement adopts the sandbox.
    link.wake_runs.notify_one();
    let deadline = tokio::time::Instant::now() + HELLO_WAIT;
    loop {
        let registered = REGISTERED.notified();
        tokio::pin!(registered);
        registered.as_mut().enable();
        if let Some(s) = find(&key, &link.core.node_id).filter(|s| s.expect.origin() == c.r) {
            return Ok(s);
        }
        tokio::select! {
            _ = registered => {}
            _ = tokio::time::sleep_until(deadline) => return Err(NoSlot::Moved(MOVED_RETRY_MS)),
        }
    }
}

async fn refuse(socket: &mut WebSocket, code: RefuseCode, reason: String) {
    eprintln!("runner: a connection refused ({code:?}): {reason}");
    let _ = socket
        .send(Message::Text(frame(&Down::Refused { code, reason }).into()))
        .await;
    let _ = socket.send(Message::Close(None)).await;
}

/// Checks a hello against the slot: the protocol version to speak, or
/// `Err` with the refusal.
fn admit(slot: &Slot, h: &Hello) -> Result<u64, (RefuseCode, String)> {
    let Some(version) = VERSIONS
        .iter()
        .copied()
        .filter(|v| h.versions.contains(v))
        .max()
    else {
        return Err((
            RefuseCode::Version,
            format!(
                "the node speaks protocol versions {VERSIONS:?}, the runner {:?}",
                h.versions
            ),
        ));
    };
    let newest = EPOCHS
        .lock()
        .expect("lock")
        .get(&slot.expect.run)
        .copied()
        .unwrap_or(0);
    // A reused sandbox counts the epochs of the run that made it, so its
    // hello says nothing of the epoch of the run that uses it now.
    let reused = slot.expect.origin.is_some();
    let origin = slot.expect.origin();
    let since = match reused {
        true => slot.expect.since,
        false => slot.expect.since(),
    };
    if h.run == origin && (h.epoch < since || slot.expect.epoch < newest) {
        return Err((
            RefuseCode::Fenced,
            format!(
                "epoch {} of run {} is fenced: the run is at epoch {newest}",
                h.epoch, h.run
            ),
        ));
    }
    if h.run != origin || (!reused && h.epoch > slot.expect.epoch) {
        return Err((
            RefuseCode::Run,
            "the hello's run or epoch is not the one of the runner token".into(),
        ));
    }
    Ok(version)
}

async fn serve(link: Arc<RunnerLink>, target: For, mut socket: WebSocket) {
    let first = match tokio::time::timeout(HELLO_WAIT, socket.recv()).await {
        Ok(Some(Ok(Message::Text(t)))) => parse_up(t.as_str()),
        _ => return,
    };
    let hello = match first {
        Parsed::Frame(f) => match *f {
            Up::Hello(h) => h,
            _ => {
                return refuse(
                    &mut socket,
                    RefuseCode::Hello,
                    "the first frame must be hello".into(),
                )
                .await;
            }
        },
        _ => {
            return refuse(
                &mut socket,
                RefuseCode::Hello,
                "the first frame must be hello".into(),
            )
            .await;
        }
    };
    let slot = match target {
        For::Slot(s) => s,
        For::Claims(c) => {
            if hello.run != c.r {
                return refuse(
                    &mut socket,
                    RefuseCode::Run,
                    "the hello's run is not the one of the runner token".into(),
                )
                .await;
            }
            match adopt_slot(&link, &c).await {
                Ok(s) => s,
                Err(NoSlot::Refuse(code, reason)) => {
                    return refuse(&mut socket, code, reason).await;
                }
                Err(NoSlot::Moved(after_ms)) => {
                    eprintln!("runner {}: moved, dial again in {after_ms} ms", c.r);
                    if hello.versions.contains(&2) {
                        let _ = socket
                            .send(Message::Text(frame(&Down::Moved { after_ms }).into()))
                            .await;
                    }
                    let _ = socket.send(Message::Close(None)).await;
                    return;
                }
            }
        }
    };
    let version = match admit(&slot, &hello) {
        Ok(v) => v,
        Err((code, reason)) => return refuse(&mut socket, code, reason).await,
    };

    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    let (tx, mut rx) = mpsc::unbounded_channel::<Out>();
    let (kill, mut killed) = watch::channel(false);
    {
        let mut inner = slot.inner.lock().expect("lock");
        if let Some(old) = inner.conn.take() {
            let _ = old.tx.send(Out::Frame(frame(&Down::Superseded)));
            let _ = old.tx.send(Out::Close);
        }
        // Protocol 1 has no `moved`, and no epoch in the welcome.
        let ops = DOWN_TYPES
            .iter()
            .filter(|t| version >= 2 || **t != "moved")
            .copied()
            .chain([START, TOOL_QUIET])
            .map(String::from)
            .collect();
        let _ = tx.send(Out::Frame(frame(&Down::Welcome {
            version,
            ops,
            ack: inner.acked,
            epoch: (version >= 2 && slot.expect.origin.is_none()).then_some(slot.expect.epoch),
        })));
        for f in inner.pending.drain(..) {
            let _ = tx.send(Out::Frame(f));
        }
        inner.partial = None;
        inner.hello = Some(hello.clone());
        inner.version = version;
        inner.conn = Some(Live {
            id,
            tx: tx.clone(),
            kill,
        });
        let _ = slot.to_run.send(Incoming::Connected(Box::new(hello)));
    }

    let (mut sink, mut stream) = socket.split();
    let mut writer_killed = killed.clone();
    let writer = tokio::spawn(async move {
        loop {
            tokio::select! {
                // A dropped sender (the connection was replaced or fenced)
                // is no kill: the writer still sends the last frames.
                Ok(()) = writer_killed.changed() => return,
                out = rx.recv() => match out {
                    Some(Out::Frame(t)) => {
                        if sink.send(Message::Text(t.into())).await.is_err() {
                            return;
                        }
                    }
                    Some(Out::Close) | None => {
                        let _ = sink.send(Message::Close(None)).await;
                        return;
                    }
                },
            }
        }
    });

    let reason = loop {
        tokio::select! {
            Ok(()) = killed.changed() => break "the connection was dropped".to_string(),
            m = stream.next() => match m {
                Some(Ok(Message::Text(t))) => {
                    if let Err(e) = on_text(&link, &slot, id, &tx, t.as_str()) {
                        eprintln!("runner {}: {e}; closing the connection", slot.expect.run);
                        break e;
                    }
                }
                Some(Ok(Message::Close(_))) | None => break "the runner closed the connection".into(),
                Some(Err(e)) => break e.to_string(),
                Some(Ok(_)) => {}
            },
        }
    };
    writer.abort();
    let mut inner = slot.inner.lock().expect("lock");
    if inner.conn.as_ref().is_some_and(|l| l.id == id) {
        inner.conn = None;
        inner.partial = None;
        // A Git call in flight fails: its body ends with an error, so no
        // cut-off pack reaches the host.
        for (_, body) in inner.git.drain() {
            let _ = body.send(Err(std::io::Error::other("the runner connection broke")));
        }
        let _ = slot.to_run.send(Incoming::Disconnected { reason });
    }
}

/// One text frame from the runner. `Err` closes the connection.
fn on_text(
    link: &Arc<RunnerLink>,
    slot: &Arc<Slot>,
    conn: u64,
    tx: &mpsc::UnboundedSender<Out>,
    text: &str,
) -> Result<(), String> {
    let send = |d: &Down| {
        let _ = tx.send(Out::Frame(frame(d)));
    };
    let up = match parse_up(text) {
        Parsed::Frame(f) => *f,
        Parsed::Unknown(op) => {
            send(&Down::Unknown { op });
            return Ok(());
        }
        Parsed::Bad(e) => return Err(format!("a bad frame: {e}")),
    };
    match up {
        Up::Hello(_) | Up::Pong => Ok(()),
        Up::Ping => {
            send(&Down::Pong);
            Ok(())
        }
        Up::Unknown { op } => {
            eprintln!("runner {}: it does not know `{op}`", slot.expect.run);
            Ok(())
        }
        Up::ModelCall {
            call,
            path,
            query,
            headers,
            body,
        } => {
            let (link, slot, tx) = (link.clone(), slot.clone(), tx.clone());
            tokio::spawn(async move {
                model_call(&link, &slot, &tx, call, path, query, headers, body).await;
            });
            Ok(())
        }
        Up::GitCall {
            call,
            method,
            path,
            query,
            headers,
        } => {
            let (body_tx, body_rx) = mpsc::unbounded_channel();
            {
                let mut inner = slot.inner.lock().expect("lock");
                if inner.conn.as_ref().is_none_or(|l| l.id != conn) {
                    return Ok(());
                }
                inner.git.insert(call.clone(), body_tx);
            }
            let (link, slot, tx) = (link.clone(), slot.clone(), tx.clone());
            tokio::spawn(async move {
                git_call(
                    &link, &slot, &tx, call, method, path, query, headers, body_rx,
                )
                .await;
            });
            Ok(())
        }
        Up::GitBody { call, data } => {
            let bytes = data_encoding::BASE64
                .decode(data.as_bytes())
                .map_err(|e| format!("git call {call}: {e}"))?;
            let mut inner = slot.inner.lock().expect("lock");
            let piece = Piece::new(bytes, &inner.git_waiting);
            if inner.git_waiting.load(Ordering::Relaxed) > MAX_GIT_WAITING {
                // The call fails, so no cut-off pack reaches the host.
                if let Some(b) = inner.git.remove(&call) {
                    let _ = b.send(Err(std::io::Error::other(
                        "the Git host takes the data too slowly",
                    )));
                }
            } else if let Some(b) = inner.git.get(&call) {
                let _ = b.send(Ok(piece));
            }
            Ok(())
        }
        Up::GitEnd { call } => {
            slot.inner.lock().expect("lock").git.remove(&call);
            Ok(())
        }
        Up::FilePut { call, sealed, data } => {
            let (link, scope, tx) = (link.clone(), slot.files(), tx.clone());
            tokio::spawn(async move {
                let d = match scope {
                    Some(s) => s.on_put(&link.files, call, sealed, &data).await,
                    None => Down::FileRef {
                        call,
                        r#ref: None,
                        error: Some("store".into()),
                    },
                };
                let _ = tx.send(Out::Frame(frame(&d)));
            });
            Ok(())
        }
        Up::FileGet { call, r#ref } => {
            let (link, scope, tx) = (link.clone(), slot.files(), tx.clone());
            tokio::spawn(async move {
                let d = match scope {
                    Some(s) => s.on_get(&link.files, call, &r#ref).await,
                    None => Down::FileData {
                        call,
                        data: None,
                        error: Some("missing".into()),
                    },
                };
                let _ = tx.send(Out::Frame(frame(&d)));
            });
            Ok(())
        }
        Up::Ckpt {
            seq,
            part,
            parts,
            sha256,
            data,
        } => on_part(slot, conn, seq, part, parts, sha256, &data),
        other => {
            let seq = other.seq().expect("a durable frame");
            deliver(slot, conn, seq, |_| {
                Some(Incoming::Event {
                    seq,
                    up: Box::new(other),
                })
            });
            Ok(())
        }
    }
}

/// Hands a durable frame to the run once. A frame the run already has is
/// dropped (and acked again if the run acked it).
fn deliver(slot: &Slot, conn: u64, seq: u64, make: impl FnOnce(&mut Inner) -> Option<Incoming>) {
    let mut inner = slot.inner.lock().expect("lock");
    let Some(live) = inner.conn.as_ref().filter(|l| l.id == conn) else {
        return;
    };
    if seq <= inner.delivered {
        if seq <= inner.acked {
            let _ = live
                .tx
                .send(Out::Frame(frame(&Down::Ack { seq: inner.acked })));
        }
        inner.replayed += 1;
        return;
    }
    if seq != inner.delivered + 1 {
        eprintln!(
            "runner {}: sequence {seq} after {}: a gap",
            slot.expect.run, inner.delivered
        );
    }
    if let Some(i) = make(&mut inner) {
        inner.delivered = seq;
        let _ = slot.to_run.send(i);
    }
}

#[allow(clippy::too_many_arguments)]
fn on_part(
    slot: &Slot,
    conn: u64,
    seq: u64,
    part: u64,
    parts: u64,
    sha256: String,
    data: &str,
) -> Result<(), String> {
    if parts == 0 || part >= parts || parts > (1 << 20) {
        return Err(format!("checkpoint {seq}: part {part} of {parts}"));
    }
    let bytes = data_encoding::BASE64
        .decode(data.as_bytes())
        .map_err(|e| format!("checkpoint {seq}: {e}"))?;
    let whole = {
        let mut inner = slot.inner.lock().expect("lock");
        if inner.conn.as_ref().is_none_or(|l| l.id != conn) {
            return Ok(());
        }
        let fresh = inner
            .partial
            .as_ref()
            .is_none_or(|p| p.seq != seq || p.parts != parts || p.sha256 != sha256);
        if fresh {
            inner.partial = Some(Partial {
                seq,
                parts,
                sha256: sha256.clone(),
                got: vec![None; parts as usize],
            });
        }
        let p = inner.partial.as_mut().expect("set above");
        match p.put(part, bytes, MAX_CKPT) {
            Ok(true) => {}
            Ok(false) => return Ok(()),
            Err(e) => {
                inner.partial = None;
                return Err(format!("checkpoint {seq}: {e}"));
            }
        }
        let p = inner.partial.take().expect("set above");
        p.got.into_iter().flatten().flatten().collect::<Vec<u8>>()
    };
    let ckpt = assemble(&whole, &sha256).map_err(|e| format!("checkpoint {seq}: {e}"))?;
    deliver(slot, conn, seq, |_| {
        Some(Incoming::Checkpoint {
            seq,
            ckpt: Box::new(ckpt),
        })
    });
    Ok(())
}

fn hex_sha(b: &[u8]) -> String {
    data_encoding::HEXLOWER.encode(&Sha256::digest(b))
}

/// A checkpoint from its whole bytes, with every hash checked.
pub fn assemble(whole: &[u8], sha256: &str) -> Result<Checkpoint, String> {
    if hex_sha(whole) != sha256 {
        return Err("the hash of the parts does not match".into());
    }
    let c: Checkpoint = serde_json::from_slice(whole).map_err(|e| e.to_string())?;
    let session = c.session.as_deref().unwrap_or_default();
    for (what, got, want) in [
        ("session", hex_sha(session.as_bytes()), &c.sha_session),
        (
            "diff against base",
            hex_sha(c.diff_base.as_bytes()),
            &c.sha_diff_base,
        ),
        (
            "diff against start",
            hex_sha(c.diff_start.as_bytes()),
            &c.sha_diff_start,
        ),
    ] {
        if &got != want {
            return Err(format!("the hash of the {what} does not match"));
        }
    }
    Ok(c)
}

#[allow(clippy::too_many_arguments)]
async fn model_call(
    link: &RunnerLink,
    slot: &Slot,
    tx: &mpsc::UnboundedSender<Out>,
    call: String,
    path: String,
    query: Option<String>,
    headers: std::collections::BTreeMap<String, String>,
    body: String,
) {
    let send = |d: Down| {
        let _ = tx.send(Out::Frame(frame(&d)));
    };
    let fail = |status: u16, e: String| {
        send(Down::ModelHead {
            call: call.clone(),
            status,
            content_type: Some("text/plain".into()),
        });
        send(Down::ModelBody {
            call: call.clone(),
            data: data_encoding::BASE64.encode(e.as_bytes()),
        });
        send(Down::ModelEnd {
            call: call.clone(),
            error: None,
        });
    };
    let Some(token) = slot.expect.gateway_token.as_deref() else {
        return fail(403, "this run has no model gateway".into());
    };
    let Ok(body) = data_encoding::BASE64.decode(body.as_bytes()) else {
        return fail(400, "the body is not base64".into());
    };
    let uri = match query.as_deref().filter(|q| !q.is_empty()) {
        Some(q) => format!("/gw/{token}/{path}?{q}"),
        None => format!("/gw/{token}/{path}"),
    };
    let mut req = Request::builder().method("POST").uri(uri.as_str());
    for (k, v) in &headers {
        req = req.header(k.as_str(), v.as_str());
    }
    let req = match req.body(Body::from(body)) {
        Ok(r) => r,
        Err(_) => return fail(403, "the model gateway does not take this path".into()),
    };
    let resp = link
        .models
        .serve(Caller::Conn(slot.id), req, tx.closed())
        .await;
    answer(tx, call, resp).await;
}

/// Streams an answer back to the runner: `model_head`, `model_body` parts
/// and `model_end`.
async fn answer(tx: &mpsc::UnboundedSender<Out>, call: String, resp: Response) {
    let send = |d: Down| {
        let _ = tx.send(Out::Frame(frame(&d)));
    };
    send(Down::ModelHead {
        call: call.clone(),
        status: resp.status().as_u16(),
        content_type: resp
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .map(String::from),
    });
    let mut stream = resp.into_body().into_data_stream();
    while let Some(chunk) = stream.next().await {
        match chunk {
            Ok(b) => {
                for piece in b.chunks(BODY_PART) {
                    send(Down::ModelBody {
                        call: call.clone(),
                        data: data_encoding::BASE64.encode(piece),
                    });
                }
            }
            Err(e) => {
                send(Down::ModelEnd {
                    call: call.clone(),
                    error: Some(e.to_string()),
                });
                return;
            }
        }
    }
    send(Down::ModelEnd { call, error: None });
}

/// One Git call over the connection, through the Git route with the run
/// token bound to it. The request body streams in from `git_body` frames.
#[allow(clippy::too_many_arguments)]
async fn git_call(
    link: &RunnerLink,
    slot: &Slot,
    tx: &mpsc::UnboundedSender<Out>,
    call: String,
    method: String,
    path: String,
    query: Option<String>,
    headers: std::collections::BTreeMap<String, String>,
    body: mpsc::UnboundedReceiver<GitBody>,
) {
    let fail = |status: StatusCode, e: &str| (status, e.to_string()).into_response();
    let resp = match build_git_request(slot, &method, &path, query.as_deref(), &headers, body) {
        Ok(req) => link.git.serve(Caller::Conn(slot.id), req).await,
        Err(e) => fail(StatusCode::FORBIDDEN, &e),
    };
    answer(tx, call, resp).await;
}

fn build_git_request(
    slot: &Slot,
    method: &str,
    path: &str,
    query: Option<&str>,
    headers: &std::collections::BTreeMap<String, String>,
    body: mpsc::UnboundedReceiver<GitBody>,
) -> Result<Request<Body>, String> {
    let token = slot
        .expect
        .gateway_token
        .as_deref()
        .ok_or("this run has no Git route")?;
    if !matches!(method, "GET" | "POST") {
        return Err(format!("the Git route does not take {method}"));
    }
    let uri = match query.filter(|q| !q.is_empty()) {
        Some(q) => format!("/git/{token}/{path}?{q}"),
        None => format!("/git/{token}/{path}"),
    };
    let mut req = Request::builder().method(method).uri(uri.as_str());
    for (k, v) in headers {
        req = req.header(k.as_str(), v.as_str());
    }
    let stream = tokio_stream::wrappers::UnboundedReceiverStream::new(body)
        .map(|p| p.map(|mut p| std::mem::take(&mut p.bytes)));
    req.body(Body::from_stream(stream))
        .map_err(|_| "the Git route does not take this path".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ether_runner_protocol::CkptReason;

    fn ckpt_bytes(session: &str) -> Vec<u8> {
        let c = Checkpoint {
            harness: "pi".into(),
            format: 3,
            reason: CkptReason::Tool,
            session: Some(session.into()),
            base: None,
            start: None,
            diff_base: "d".into(),
            diff_start: String::new(),
            repos: None,
            numstat: String::new(),
            sha_session: hex_sha(session.as_bytes()),
            sha_diff_base: hex_sha(b"d"),
            sha_diff_start: hex_sha(b""),
            files: None,
        };
        serde_json::to_vec(&c).unwrap()
    }

    #[test]
    fn a_checkpoint_in_parts_has_a_limit_of_bytes() {
        let mut p = Partial {
            seq: 1,
            parts: 3,
            sha256: String::new(),
            got: vec![None; 3],
        };
        assert_eq!(p.put(0, vec![0; 4], 10), Ok(false));
        // The same part again counts once.
        assert_eq!(p.put(0, vec![0; 4], 10), Ok(false));
        assert_eq!(p.put(1, vec![0; 4], 10), Ok(false));
        assert!(p.put(2, vec![0; 3], 10).is_err());
        assert_eq!(p.put(2, vec![0; 2], 10), Ok(true));
    }

    #[test]
    fn a_waiting_git_piece_counts_until_it_goes() {
        let waiting = Arc::new(AtomicUsize::new(0));
        let a = Piece::new(vec![0; 5], &waiting);
        let b = Piece::new(vec![0; 7], &waiting);
        assert_eq!(waiting.load(Ordering::Relaxed), 12);
        drop(a);
        assert_eq!(waiting.load(Ordering::Relaxed), 7);
        drop(b);
        assert_eq!(waiting.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn a_checkpoint_is_taken_only_whole_with_its_hashes() {
        let b = ckpt_bytes("{\"type\":\"session\"}\n");
        let sha = hex_sha(&b);
        assert!(assemble(&b, &sha).is_ok());
        // Cut short.
        let short = &b[..b.len() - 3];
        assert!(assemble(short, &sha).is_err());
        assert!(assemble(short, &hex_sha(short)).is_err());
        // A body whose inner hash does not match its session.
        let mut v: serde_json::Value = serde_json::from_slice(&b).unwrap();
        v["session"] = "changed".into();
        let bad = serde_json::to_vec(&v).unwrap();
        let e = assemble(&bad, &hex_sha(&bad)).unwrap_err();
        assert!(e.contains("session"), "{e}");
    }

    fn hello(run: &str, epoch: u64) -> Hello {
        Hello {
            versions: vec![ether_runner_protocol::VERSION],
            run: run.into(),
            epoch,
            runner: ether_runner_protocol::RunnerInfo {
                version: "0.1.0".into(),
            },
            harness: ether_runner_protocol::HarnessInfo {
                name: "pi".into(),
                version: "1.5.2".into(),
                session_formats: vec![3],
            },
            image: None,
            ack: 0,
            ops: vec![],
            state: Default::default(),
            dials: None,
        }
    }

    #[test]
    fn a_hello_is_admitted_only_for_its_token_and_the_newest_epoch() {
        let run = "unit-admit-run";
        let old = expect(Expect {
            run: run.into(),
            epoch: 1,
            runner_token: "unit-admit-old".into(),
            ..Default::default()
        });
        assert!(admit(&old.slot, &hello(run, 1)).is_ok());
        let mut v = hello(run, 1);
        v.versions = vec![99];
        assert_eq!(admit(&old.slot, &v).unwrap_err().0, RefuseCode::Version);
        assert_eq!(
            admit(&old.slot, &hello("another", 1)).unwrap_err().0,
            RefuseCode::Run
        );
        assert_eq!(
            admit(&old.slot, &hello(run, 2)).unwrap_err().0,
            RefuseCode::Run
        );
        let new = expect(Expect {
            run: run.into(),
            epoch: 2,
            runner_token: "unit-admit-new".into(),
            ..Default::default()
        });
        assert_eq!(
            admit(&old.slot, &hello(run, 1)).unwrap_err().0,
            RefuseCode::Fenced
        );
        assert_eq!(
            admit(&new.slot, &hello(run, 1)).unwrap_err().0,
            RefuseCode::Fenced
        );
        assert!(admit(&new.slot, &hello(run, 2)).is_ok());
        drop(old);
        // The old handle's drop leaves the new slot in place.
        assert!(SLOTS.lock().unwrap().contains_key("token:unit-admit-new"));
        drop(new);
        assert!(!SLOTS.lock().unwrap().contains_key("token:unit-admit-new"));
    }

    /// A reattached sandbox: its runner may say hello with any epoch from
    /// its create to the lease's now, and speaks the newest common version.
    #[test]
    fn a_reattached_runner_may_name_an_older_epoch_of_its_sandbox() {
        let run = "unit-adopt-run";
        let c = expect(Expect {
            run: run.into(),
            epoch: 3,
            since: 2,
            runner_token: "unused".into(),
            sandbox: Some("unit-adopt-sandbox".into()),
            ..Default::default()
        });
        assert_eq!(admit(&c.slot, &hello(run, 2)), Ok(2));
        assert_eq!(admit(&c.slot, &hello(run, 3)), Ok(2));
        assert_eq!(
            admit(&c.slot, &hello(run, 1)).unwrap_err().0,
            RefuseCode::Fenced
        );
        assert_eq!(
            admit(&c.slot, &hello(run, 4)).unwrap_err().0,
            RefuseCode::Run
        );
        let mut v1 = hello(run, 2);
        v1.versions = vec![1];
        assert_eq!(admit(&c.slot, &v1), Ok(1));
        assert!(find("sandbox:unit-adopt-sandbox", "any-node").is_some());
        // A plain token never finds a sandbox's slot.
        assert!(find("token:unit-adopt-sandbox", "any-node").is_none());
    }

    #[test]
    fn an_older_runner_is_outdated() {
        let c = expect(Expect {
            run: "unit-pins".into(),
            epoch: 1,
            runner_token: "unit-pins-token".into(),
            pins: Pins {
                runner: Some("0.1.0".into()),
                harness: Some("1.5.2".into()),
                image: Some("sha256:aa".into()),
            },
            ..Default::default()
        });
        let mut h = hello("unit-pins", 1);
        h.image = Some("sha256:aa".into());
        assert_eq!(c.outdated(&h), None);
        h.harness.version = "1.5.1".into();
        assert!(c.outdated(&h).unwrap().contains("harness is 1.5.1"));
        h.harness.version = "1.5.2".into();
        h.image = None;
        assert!(c.outdated(&h).unwrap().contains("image is unknown"));
    }
}
