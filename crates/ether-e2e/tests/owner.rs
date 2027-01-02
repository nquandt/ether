//! Run owners: the gateway node that holds a run, and how a run moves
//! between gateway nodes (design/remote-runner.md, section 14).
//!
//! Two or three nodes of one deployment run in this process on one shared
//! referee and bucket folder and one shared sandbox group (a fake that says
//! it is shared, as the ACA group is). The test plays the runner in each
//! sandbox over a real WebSocket. The proofs:
//!
//! - a gateway node dies mid-turn while the sandbox lives: the next gateway
//!   adopts the same sandbox at epoch 2, the runner reattaches with its
//!   token, and no frame is handed on twice or lost;
//! - a gateway node drains: the runner gets `moved`, and the next gateway
//!   adopts the sandbox at once, with no wait for the lease to expire;
//! - a control-only node takes no run and has no sandbox routes, and its
//!   steer and Stop reach the run on its owner through the store;
//! - a forged, an expired, another run's and another sandbox's token are
//!   refused;
//! - a gateway node dies with its sandbox: the next one restages the run
//!   in a new sandbox from the checkpoint;
//! - the files of a step (docs/design/step-files.md) are named by the same
//!   commit as its session, secrets are stored sealed or not at all, and
//!   what no commit names is removed.
//!
//! Nothing here sleeps for a fixed time. A node's run lease is far longer
//! than the test; where a node must take a run that a dead node held, the
//! test moves that node's app clock past the lease. Each wait is on
//! observable state (a store read, a frame, a create); its time limit is
//! only a guard that turns a hang into a failure.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use ether::Node;
use ether_config::config::{NodeConfig, Roles};
use ether_core::checkpoint::CheckpointKey;
use ether_data::model::{DEPLOYMENT, Query};
use ether_data::notice::{About, Notice};
use ether_data::types::{
    AuthorKind, Message as ThreadMessage, Person, Run, RunState, Step, StepKind, Thread,
    ThreadState,
};
use ether_lease::ObjectStore;
use ether_mesh::node_id;
use ether_run::runner::CONTINUE_MOVED;
use ether_runner_link::token::{self as runner_token, Claims};
use ether_runner_protocol::{Checkpoint, CheckpointFiles, CkptReason, Up};
use ether_sandbox::harness::SandboxKind;
use ether_sandbox::sandbox::fake::FakeGroup;
use ether_sandbox::sandbox::{
    Capabilities, EgressPolicy, GroupError, SandboxGroup, SandboxInfo, SandboxRef, SandboxSpec,
    sandbox_name,
};
use ether_trust::{CertBody, ManualWall, Membership, OwnerKey, Spaces, TrustRoot};
use futures_util::{SinkExt, StreamExt};
use reqwest::StatusCode;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tempfile::TempDir;
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

use crate::test_node;

/// The sandboxes that stay between turns, with the same nodes and runner.
#[path = "kept.rs"]
mod kept;

/// The start of a sandbox, and a run that failed.
#[path = "start.rs"]
mod start;

const T0: u64 = 1_800_000_000;
const DEP: &str = "dep-1";
const SPACE: &str = "default";
/// A guard only: no wait in this test should come near it.
const GUARD: Duration = Duration::from_secs(60);
/// The run lease: far longer than the test.
const RUN_LEASE_MS: u64 = 600_000;
const TASK: &str = "Write the notes";
const S1: &str = "{\"turn\":1,\"after\":\"message\"}\n";
const S2: &str = "{\"turn\":1,\"after\":\"write\"}\n";
const S3: &str = "{\"turn\":1,\"after\":\"done\"}\n";
const PLAN: &str = "- [ ] Write the notes\n- [ ] Say so";
const DONE: &str = "I wrote `notes.md`.";

// ---- The shared sandbox group ----

/// The fake group, shared by the nodes, that tells the test of each create.
struct Spy {
    fake: FakeGroup,
    created: mpsc::UnboundedSender<SandboxSpec>,
    /// Each stop, resume and egress change, as `stop <name>`.
    calls: std::sync::Mutex<Vec<String>>,
    /// The last policy that `set_egress` gave each sandbox.
    policies: std::sync::Mutex<BTreeMap<String, EgressPolicy>>,
    /// Each resume fails.
    no_resume: std::sync::atomic::AtomicBool,
    /// The next call with this name panics, in the task that makes it.
    panics: std::sync::Mutex<Option<&'static str>>,
    /// A test that has it holds each create back.
    hold: tokio::sync::Mutex<()>,
}

impl Spy {
    fn new(fake: FakeGroup) -> (Arc<Spy>, mpsc::UnboundedReceiver<SandboxSpec>) {
        let (created, rx) = mpsc::unbounded_channel();
        let spy = Spy {
            fake,
            created,
            calls: Default::default(),
            policies: Default::default(),
            no_resume: Default::default(),
            panics: Default::default(),
            hold: Default::default(),
        };
        (Arc::new(spy), rx)
    }

    fn call(&self, what: &str, sb: &SandboxRef) {
        self.calls
            .lock()
            .unwrap()
            .push(format!("{what} {}", sb.name));
    }

    fn may_panic(&self, call: &str) {
        let asked = self.panics.lock().unwrap().take_if(|c| *c == call);
        assert!(asked.is_none(), "a panic that the test asked for");
    }

    fn called(&self, call: &str) -> bool {
        self.calls.lock().unwrap().iter().any(|c| c == call)
    }
}

#[async_trait::async_trait]
impl SandboxGroup for Spy {
    fn has_services(&self, kind: SandboxKind) -> bool {
        self.fake.has_services(kind)
    }
    async fn probe(&self) -> Result<Capabilities, GroupError> {
        self.fake.probe().await
    }
    async fn create(&self, spec: &SandboxSpec) -> Result<SandboxRef, GroupError> {
        self.may_panic("create");
        drop(self.hold.lock().await);
        let sb = self.fake.create(spec).await?;
        let _ = self.created.send(spec.clone());
        Ok(sb)
    }
    async fn destroy(&self, sb: &SandboxRef) -> Result<(), GroupError> {
        self.fake.destroy(sb).await
    }
    async fn list(
        &self,
        labels: &BTreeMap<String, String>,
    ) -> Result<Vec<SandboxInfo>, GroupError> {
        self.fake.list(labels).await
    }
    async fn inspect(&self, sb: &SandboxRef) -> Result<Option<SandboxInfo>, GroupError> {
        self.may_panic("inspect");
        self.fake.inspect(sb).await
    }
    async fn free_memory(&self) -> Option<u64> {
        self.fake.free_memory().await
    }
    async fn out_of_memory(&self, sb: &SandboxRef) -> bool {
        self.fake.out_of_memory(sb).await
    }
    async fn stop(&self, sb: &SandboxRef) -> Result<(), GroupError> {
        self.fake.stop(sb).await?;
        self.call("stop", sb);
        Ok(())
    }
    async fn resume(&self, sb: &SandboxRef) -> Result<(), GroupError> {
        if self.no_resume.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(GroupError::Other("no resume".into()));
        }
        self.fake.resume(sb).await?;
        self.call("resume", sb);
        Ok(())
    }
    async fn set_egress(&self, sb: &SandboxRef, p: &EgressPolicy) -> Result<(), GroupError> {
        self.policies
            .lock()
            .unwrap()
            .insert(sb.name.clone(), p.clone());
        self.call("set_egress", sb);
        Ok(())
    }
}

/// A group that every node reaches, as the ACA group.
fn shared_group(kind: SandboxKind) -> FakeGroup {
    FakeGroup::with_caps(
        kind,
        Capabilities {
            kinds: vec![kind],
            images: vec!["ether-sandbox:fake".into()],
            max_sandboxes: 4,
            shared: true,
            needs_keepalive: false,
            suspend: true,
            snapshot: false,
            exec: true,
            set_egress: true,
            stage_file: true,
            transform_on_upgrade: true,
        },
    )
}

// ---- The runner, played by the test ----

type Ws =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

fn hex_sha(b: &[u8]) -> String {
    data_encoding::HEXLOWER.encode(&Sha256::digest(b))
}

/// A checkpoint of the session `session` (no repository) as one frame.
fn ckpt(seq: u64, session: &str, reason: CkptReason) -> Up {
    ckpt_with(seq, session, reason, None)
}

/// The same with step files: the refs of their manifest.
fn ckpt_with(seq: u64, session: &str, reason: CkptReason, files: Option<Vec<String>>) -> Up {
    let c = Checkpoint {
        harness: "pi".into(),
        format: 3,
        reason,
        session: Some(session.into()),
        base: None,
        start: None,
        diff_base: String::new(),
        diff_start: String::new(),
        repos: None,
        numstat: String::new(),
        sha_session: hex_sha(session.as_bytes()),
        sha_diff_base: hex_sha(b""),
        sha_diff_start: hex_sha(b""),
        files: files.map(|manifest| CheckpointFiles { manifest }),
    };
    let bytes = serde_json::to_vec(&c).unwrap();
    Up::Ckpt {
        seq,
        part: 0,
        parts: 1,
        sha256: hex_sha(&bytes),
        data: data_encoding::BASE64.encode(&bytes),
    }
}

fn message(seq: u64, text: &str, stop_reason: &str) -> Up {
    Up::Message {
        seq,
        text: text.into(),
        tokens: 10,
        cost: 0.0,
        stop_reason: stop_reason.into(),
        error: None,
    }
}

fn tool_start(seq: u64) -> Up {
    Up::ToolStart {
        seq,
        id: "call-1".into(),
        name: "write".into(),
        args: json!({"path": "notes.md", "content": "notes"}),
    }
}

fn tool_end(seq: u64) -> Up {
    Up::ToolEnd {
        seq,
        id: "call-1".into(),
        name: "write".into(),
        args: json!({"path": "notes.md", "content": "notes"}),
        result: "Wrote notes.md".into(),
        is_error: false,
    }
}

async fn send(ws: &mut Ws, up: &Up) {
    let text = serde_json::to_string(up).unwrap();
    ws.send(Message::Text(text.into())).await.unwrap();
}

/// The runner token of a sandbox, as its egress adds it.
fn token_of(spec: &SandboxSpec) -> String {
    let v = spec.egress.transform[0].value.expose().to_string();
    v.strip_prefix("Bearer ").unwrap().to_string()
}

/// A connection to a gateway's `/runner`, or the HTTP status of the refused
/// upgrade.
async fn dial(gateway: std::net::SocketAddr, token: &str) -> Result<Ws, u16> {
    let mut req = format!("ws://{gateway}/runner")
        .into_client_request()
        .unwrap();
    req.headers_mut()
        .insert("authorization", format!("Bearer {token}").parse().unwrap());
    match tokio_tungstenite::connect_async(req).await {
        Ok((ws, _)) => Ok(ws),
        Err(tokio_tungstenite::tungstenite::Error::Http(r)) => Err(r.status().as_u16()),
        Err(e) => panic!("the dial failed: {e}"),
    }
}

async fn hello(ws: &mut Ws, run: &str, epoch: u64) {
    hello_ops(ws, run, epoch, &[]).await;
}

async fn hello_ops(ws: &mut Ws, run: &str, epoch: u64, ops: &[&str]) {
    let hello = json!({
        "type": "hello", "versions": [1, 2], "run": run, "epoch": epoch,
        "runner": {"version": "test"},
        "harness": {"name": "pi", "version": "1.5.2", "session_formats": [3]},
        "image": null, "ack": 0, "ops": ops,
        "state": {"staged": true, "turn": "p1", "pending_tools": [], "parked": false}
    });
    ws.send(Message::Text(hello.to_string().into()))
        .await
        .unwrap();
}

/// The next frame from the node; none when the connection ends.
async fn recv(ws: &mut Ws) -> Option<Value> {
    loop {
        match tokio::time::timeout(GUARD, ws.next())
            .await
            .expect("a frame in time")
        {
            Some(Ok(Message::Text(t))) => return Some(serde_json::from_str(&t).unwrap()),
            Some(Ok(Message::Close(_))) | None | Some(Err(_)) => return None,
            Some(Ok(_)) => {}
        }
    }
}

/// The runner of `run` (its last epoch is `epoch`) connects to the gateway of
/// `node`: the connection and its welcome. As the real runner, it dials again
/// at each `moved`: the node says so when the run has no slot there yet.
async fn welcomed(node: &Node, token: &str, run: &str, epoch: u64) -> (Ws, Value) {
    let dials = async {
        loop {
            let mut ws = dial(node.gateway(), token)
                .await
                .expect("the node takes the token");
            hello(&mut ws, run, epoch).await;
            let f = recv(&mut ws).await.expect("an answer to the hello");
            match f["type"].as_str() {
                Some("welcome") => return (ws, f),
                Some("moved") => {}
                _ => panic!("before the welcome: {f}"),
            }
        }
    };
    tokio::time::timeout(GUARD, dials).await.expect("a welcome")
}

/// Reads frames until one of type `kind`; every frame read is in `log`.
async fn until_frame(ws: &mut Ws, kind: &str, log: &mut Vec<Value>) -> Value {
    loop {
        let f = recv(ws)
            .await
            .unwrap_or_else(|| panic!("the connection ended before a {kind}: {log:?}"));
        log.push(f.clone());
        if f["type"] == kind {
            return f;
        }
    }
}

// ---- The nodes ----

struct World {
    tmp: TempDir,
    owner: OwnerKey,
    trust: TrustRoot,
    group: Arc<Spy>,
    /// The key of the nodes for secret step files.
    key: Option<CheckpointKey>,
}

impl World {
    fn new(fake: FakeGroup) -> (World, mpsc::UnboundedReceiver<SandboxSpec>) {
        let owner = OwnerKey::generate();
        let trust = TrustRoot {
            deployment: DEP.into(),
            owners: vec![owner.id()],
        };
        let (group, rx) = Spy::new(fake);
        let w = World {
            tmp: TempDir::new().unwrap(),
            owner,
            trust,
            group,
            key: None,
        };
        (w, rx)
    }

    fn dir(&self, name: &str) -> PathBuf {
        self.tmp.path().join(name)
    }

    async fn start(&self, name: &str, roles: Roles) -> Node {
        self.start_with(name, roles, |_| {}).await
    }

    async fn start_with(
        &self,
        name: &str,
        roles: Roles,
        set: impl FnOnce(&mut NodeConfig),
    ) -> Node {
        let dir = self.dir(name);
        std::fs::create_dir_all(&dir).unwrap();
        let id = node_id(&dir).unwrap().to_string();
        let body = CertBody::new(DEP, &id, name, Spaces::All, T0);
        let m = Membership {
            trust: self.trust.clone(),
            cert: self.owner.certify(&body),
        };
        // The host kind runs the runner by this command; the test plays the
        // runner, so the command only turns the runner path on.
        std::fs::write(dir.join("host-runner.json"), r#"["test-runner"]"#).unwrap();
        let mut cfg = test_node::config(self.tmp.path().join("referee"), vec![SPACE.into()]);
        cfg.slots = 1;
        cfg.sandbox = SandboxKind::Host;
        cfg.space_lease_ms = 3_000;
        cfg.run_lease_ms = RUN_LEASE_MS;
        cfg.pr_poll_ms = 100;
        // A stop hands the runs over in full however slow the machine is:
        // its bounds are only guards here.
        cfg.stop_runs_ms = GUARD.as_millis() as u64;
        cfg.stop_drain_ms = GUARD.as_millis() as u64;
        cfg.roles = roles;
        cfg.checkpoint_key = self.key.clone();
        set(&mut cfg);
        cfg.make_checkpoint_key = false;
        let group: Arc<dyn SandboxGroup> = self.group.clone();
        Node::start_with_group(&dir, &cfg, Some(m), ManualWall::new(T0), group)
            .await
            .expect("node starts")
    }
}

/// Waits until `ok` holds. The time limit is only a guard.
async fn until<F: Future<Output = bool>>(what: &str, mut ok: impl FnMut() -> F) {
    let end = Instant::now() + GUARD;
    while !ok().await {
        assert!(Instant::now() < end, "no {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

async fn next_create(rx: &mut mpsc::UnboundedReceiver<SandboxSpec>) -> SandboxSpec {
    tokio::time::timeout(GUARD, rx.recv())
        .await
        .expect("a sandbox create in time")
        .expect("the group is open")
}

async fn get_run(node: &Node, id: &str) -> Option<Run> {
    node.app().spaces.get::<Run>(SPACE, id).await.ok().flatten()
}

async fn steps(node: &Node, run: &str) -> Vec<(u64, StepKind, String, String)> {
    let mut v: Vec<_> = node
        .app()
        .spaces
        .first::<Step>(SPACE, Some(run))
        .await
        .unwrap()
        .into_iter()
        .map(|s| (s.seq, s.kind, s.node, s.title))
        .collect();
    v.sort_by_key(|s| s.0);
    v
}

async fn session(node: &Node, run: &str) -> Option<String> {
    let st = node
        .app()
        .spaces
        .query(
            SPACE,
            Query::Get {
                kind: "runstate".into(),
                id: run.into(),
            },
        )
        .await
        .ok()?;
    st["session"].as_str().map(String::from)
}

async fn agent_messages(node: &Node, thread: &str) -> Vec<String> {
    node.app()
        .spaces
        .first::<ThreadMessage>(SPACE, Some(thread))
        .await
        .unwrap()
        .into_iter()
        .filter(|m| m.author == AuthorKind::Agent)
        .map(|m| m.body)
        .collect()
}

/// Waits until the bucket has every write of `space` up to now.
async fn shipped(node: &Node, space: &str) {
    let (now, _) = node.app().spaces.shipped(space).await.expect("led here");
    until(&format!("ship of {space}"), move || async move {
        node.app().spaces.shipped(space).await.expect("led here").1 >= now
    })
    .await;
}

/// Waits until `node` has the deployment's runner key. While the
/// deployment space has no leader (the old gateway is gone, the next one
/// has not taken it yet) the upgrade answers 503 and the runner dials
/// again; the test dials once the key is there instead.
async fn key_ready(node: &Node) {
    until("the runner key on the next gateway", move || async move {
        runner_token::key(&node.app().runner_link).await.is_ok()
    })
    .await;
}

/// The run of the test, as a person posted it.
struct Posted {
    run: String,
    thread: String,
    cookie: String,
}

/// The owner claims node `a` and adds a model: their session, and both.
async fn an_owner(a: &Node) -> (String, Person, Value) {
    let http = reqwest::Client::new();
    let base = format!("http://{}/api/v1", a.http());
    let (code, _) = a.app().new_claim(true).await.unwrap();
    let resp = http
        .post(format!("{base}/claim"))
        .json(&json!({"code": code, "name": "Ana"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let cookie = resp.headers()["set-cookie"]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string();
    let me: Person = resp.json().await.unwrap();
    let resp = http
        .post(format!("{base}/backends"))
        .header("cookie", &cookie)
        .json(&json!({"name": "Echo", "kind": "echo", "models": ["echo"], "default_model": "echo"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let be: Value = resp.json().await.unwrap();
    (cookie, me, be)
}

/// The connections of the runners are in one table for the process, by the
/// name of the sandbox. So two tests must not have a run of the same name.
fn only_here(run: &str) {
    static USED: std::sync::Mutex<BTreeSet<String>> = std::sync::Mutex::new(BTreeSet::new());
    let new = USED.lock().unwrap().insert(run.into());
    assert!(new, "another test has a run with the name {run} too");
}

/// The owner claims node `a` and adds a model; a thread in the team space
/// with one message, and its queued run.
async fn post_run(a: &Node, id: &str) -> Posted {
    only_here(id);
    let (cookie, me, be) = an_owner(a).await;
    let now = ether_data::util::now_ms();
    let thread = Thread {
        id: format!("th-{id}"),
        space: SPACE.into(),
        project: None,
        repos: Vec::new(),
        title: TASK.into(),
        past_titles: Vec::new(),
        note: String::new(),
        tags: Vec::new(),
        agent_tags: Vec::new(),
        rejected_agent_tags: Vec::new(),
        links: Vec::new(),
        created_by: me.id.clone(),
        worker: String::new(),
        state: ThreadState::Running,
        run: Some(id.into()),
        work_item: None,
        prs: Vec::new(),
        created: now,
        updated: now,
        source: None,
        quick: false,
        expires: None,
        context: None,
        agent: None,
        imported: None,
        local: None,
        from_chat: false,
        helper: None,
    };
    a.app().spaces.put(SPACE, &thread).await.unwrap();
    a.app()
        .add_message(
            SPACE,
            &thread.id,
            AuthorKind::Person,
            &me.id,
            &me.name,
            TASK,
            None,
        )
        .await
        .unwrap();
    let run: Run = serde_json::from_value(json!({
        "id": id, "space": SPACE, "thread": thread.id, "project": null,
        "acts_as": {"kind": "owner", "person": me.id},
        "worker": "Assistant", "backend": be["id"], "model": "echo", "state": "queued",
        "step": 0, "plan": [], "holder": "", "holder_name": "", "lease_epoch": 0,
        "lease_until": 0, "repo": null, "base": null, "branch": null, "pr": null,
        "changes": null, "spent_cents": 0, "tokens": 0, "question": null, "error": null,
        "activity": "Waiting for a free node", "started": now, "updated": now
    }))
    .unwrap();
    a.app().spaces.put(SPACE, &run).await.unwrap();
    Posted {
        run: id.into(),
        thread: thread.id,
        cookie,
    }
}

/// Makes the test's space the person's own one: only they start runs there.
async fn own_space(node: &Node, p: &Posted) {
    let s = &node.app().spaces;
    let id = thread_of(node, &p.thread).await.created_by;
    let mut person: Person = s.get(DEPLOYMENT, &id).await.unwrap().unwrap();
    person.space = SPACE.into();
    s.put(DEPLOYMENT, &person).await.unwrap();
    // The space is one of the node's own, so the node keeps it, also when the
    // person opted in only the node before this one.
    node.sync_people().await.unwrap();
    assert!(s.leads(SPACE), "the node left a space of its config");
}

/// Node A has taken the run and created its sandbox; the test, as the
/// runner there, connects and plays the first half of the turn: a model
/// message and a file write, each after its checkpoint (frames 1 to 5). It
/// waits until A has committed all five.
async fn first_half(
    a: &Node,
    creates: &mut mpsc::UnboundedReceiver<SandboxSpec>,
    run: &str,
) -> (SandboxSpec, Ws, Vec<Value>) {
    let spec = next_create(creates).await;
    assert_eq!(spec.name, sandbox_name(DEP, run, 1));
    let mut ws = dial(a.gateway(), &token_of(&spec))
        .await
        .expect("node A takes the runner");
    hello(&mut ws, run, 1).await;
    let mut log = Vec::new();
    let w = until_frame(&mut ws, "welcome", &mut log).await;
    assert_eq!(
        (w["version"].as_u64(), w["epoch"].as_u64()),
        (Some(2), Some(1))
    );
    until_frame(&mut ws, "turn", &mut log).await;
    send(&mut ws, &ckpt(1, S1, CkptReason::Message)).await;
    send(&mut ws, &message(2, PLAN, "toolUse")).await;
    send(&mut ws, &ckpt(3, S2, CkptReason::Tool)).await;
    send(&mut ws, &tool_start(4)).await;
    send(&mut ws, &tool_end(5)).await;
    until("the first half committed on node A", move || async move {
        get_run(a, run).await.is_some_and(|r| r.runner_ack == 5)
            && steps(a, run).await.len() == 3
            && session(a, run).await.as_deref() == Some(S2)
    })
    .await;
    let r = get_run(a, run).await.unwrap();
    assert_eq!(r.runner_sandbox, spec.name);
    assert_eq!(r.lease_epoch, 1);
    assert_eq!(r.holder, a.app().node_id);
    (spec, ws, log)
}

/// On the new owner `b`, as the reattached runner: the welcome at the new
/// epoch with the store's ack, a replay of two frames that the store holds
/// (dropped), then the rest of the turn.
async fn second_half_reattached(b: &Node, token: &str, run: &str) -> (Ws, Vec<Value>) {
    let (mut ws, w) = welcomed(b, token, run, 1).await;
    let mut log = Vec::new();
    assert_eq!(w["version"], 2);
    assert_eq!(w["epoch"], 2, "the welcome names the new epoch");
    assert_eq!(w["ack"], 5, "the new owner starts where the store is");
    // A runner that missed the acks of 4 and 5 sends them again.
    send(&mut ws, &tool_start(4)).await;
    send(&mut ws, &tool_end(5)).await;
    let ack = until_frame(&mut ws, "ack", &mut log).await;
    assert_eq!(ack["seq"], 5);
    send(&mut ws, &ckpt(6, S3, CkptReason::Message)).await;
    send(&mut ws, &message(7, DONE, "stop")).await;
    send(
        &mut ws,
        &Up::Settled {
            seq: 8,
            aborted: false,
            steers: None,
        },
    )
    .await;
    until_frame(&mut ws, "stop", &mut log).await;
    (ws, log)
}

async fn done_on(node: &Node, run: &str, thread: &str) -> Run {
    until("the end of the run", move || async move {
        let r = get_run(node, run).await;
        let t = node
            .app()
            .spaces
            .get::<Thread>(SPACE, thread)
            .await
            .ok()
            .flatten();
        r.is_some_and(|r| matches!(r.state, RunState::Done | RunState::Failed))
            && t.is_some_and(|t| t.state != ThreadState::Running)
    })
    .await;
    get_run(node, run).await.unwrap()
}

/// The steps of a run that moved from `a` to `b` by reattach; `why`: the
/// line that says so.
fn reattached_steps(a: &str, b: &str, why: String) -> Vec<(u64, StepKind, String, String)> {
    vec![
        (1, StepKind::Setup, a.into(), format!("Set up on {a}")),
        (2, StepKind::Model, a.into(), "- [ ] Write the notes".into()),
        (3, StepKind::Tool, a.into(), "Wrote notes.md".into()),
        (4, StepKind::Note, b.into(), why),
        (5, StepKind::Setup, b.into(), format!("Reattached on {b}")),
        (6, StepKind::Model, b.into(), DONE.into()),
    ]
}

fn went_offline(a: &str, b: &str) -> String {
    format!("{a} went offline. {b} continues this run from step 3.")
}

#[tokio::test(flavor = "multi_thread")]
async fn a_gateway_restart_reattaches_the_same_sandbox_at_the_next_epoch() {
    let (w, mut creates) = World::new(shared_group(SandboxKind::Host));
    let a = w.start("node-a", Roles::BOTH).await;
    let p = post_run(&a, "run-restart").await;
    let (spec, ws_a, _) = first_half(&a, &mut creates, &p.run).await;

    // Node B joins while A holds the run; it knows its group is shared.
    let b = w.start("node-b", Roles::BOTH).await;
    let nb = &b;
    until("node B's group probe", move || async move {
        nb.app().sandboxes.slots.group_shared()
    })
    .await;
    shipped(&a, DEPLOYMENT).await;
    shipped(&a, SPACE).await;

    // Node A dies mid-turn: no hand-over, no lease release. The sandbox
    // lives on in the shared group, and its runner loses the connection.
    a.abort().await;
    drop(ws_a);
    assert_eq!(w.group.fake.names(), vec![spec.name.clone()]);
    let skew = RUN_LEASE_MS + 60_000;
    b.app().set_clock(move || ether_data::util::now_ms() + skew);

    // Node B takes the run at epoch 2 and adopts the sandbox: no create.
    let rid = p.run.as_str();
    until("node B holds the run", move || async move {
        get_run(nb, rid)
            .await
            .is_some_and(|r| r.lease_epoch == 2 && r.holder == nb.app().node_id)
    })
    .await;

    // The runner dials the stable name with the same token: node B now.
    key_ready(&b).await;
    let (_ws_b, log) = second_half_reattached(&b, &token_of(&spec), &p.run).await;

    let done = done_on(&b, &p.run, &p.thread).await;
    assert_eq!(done.state, RunState::Done, "{done:#?}");
    assert_eq!(done.lease_epoch, 2);
    assert_eq!(done.runner_sandbox, spec.name, "the same sandbox");
    assert_eq!(done.runner_ack, 8);
    // No frame twice, none lost: each step and message once, in order.
    let bn = b.app().node_name.clone();
    assert_eq!(
        steps(&b, &p.run).await,
        reattached_steps("node-a", &bn, went_offline("node-a", &bn))
    );
    assert_eq!(agent_messages(&b, &p.thread).await, [PLAN, DONE]);
    assert_eq!(session(&b, &p.run).await.as_deref(), Some(S3));
    // B never created a sandbox: one create, and B removed it at the end.
    assert_eq!(w.group.fake.creates(), 1);
    assert!(log.iter().all(|f| f["type"] != "refused"), "{log:?}");
    let g = &w.group;
    until("the sandbox removed", move || async move {
        g.fake.names().is_empty()
    })
    .await;
    assert!(creates.try_recv().is_err(), "a second sandbox was created");
    b.stop().await;
}

/// The harness waits to try a failed model call again when the run moves: the
/// end that the new owner hears is that of a failed run.
#[tokio::test(flavor = "multi_thread")]
async fn a_failed_model_call_stays_failed_on_the_next_gateway() {
    let (w, mut creates) = World::new(shared_group(SandboxKind::Host));
    let a = w.start("node-a", Roles::BOTH).await;
    let p = post_run(&a, "run-failed-call").await;
    let (spec, mut ws_a, _) = first_half(&a, &mut creates, &p.run).await;
    let mut broken = message(6, "", "error");
    if let Up::Message { error, .. } = &mut broken {
        *error = Some("the stream broke".into());
    }
    send(&mut ws_a, &broken).await;
    let (na, rid) = (&a, p.run.as_str());
    until("the failed call committed on node A", move || async move {
        get_run(na, rid).await.is_some_and(|r| r.runner_ack == 6)
    })
    .await;
    let b = w.start("node-b", Roles::BOTH).await;
    let nb = &b;
    until("node B's group probe", move || async move {
        nb.app().sandboxes.slots.group_shared()
    })
    .await;
    shipped(&a, DEPLOYMENT).await;
    shipped(&a, SPACE).await;
    a.abort().await;
    drop(ws_a);
    let skew = RUN_LEASE_MS + 60_000;
    b.app().set_clock(move || ether_data::util::now_ms() + skew);
    until("node B holds the run", move || async move {
        get_run(nb, rid)
            .await
            .is_some_and(|r| r.lease_epoch == 2 && r.holder == nb.app().node_id)
    })
    .await;
    key_ready(&b).await;
    let (mut ws_b, _) = welcomed(&b, &token_of(&spec), rid, 1).await;
    send(
        &mut ws_b,
        &Up::Settled {
            seq: 7,
            aborted: false,
            steers: None,
        },
    )
    .await;
    until("the end of the turn", move || async move {
        get_run(nb, rid)
            .await
            .is_some_and(|r| r.retries == 1 || r.state == RunState::Done)
    })
    .await;
    let all = steps(&b, rid).await;
    assert!(
        all.iter().any(|s| s.3 == "Failed, retrying once"),
        "{all:?}"
    );
    b.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_drain_sends_moved_and_the_next_gateway_adopts_at_once() {
    let (w, mut creates) = World::new(shared_group(SandboxKind::Host));
    let a = w.start("node-a", Roles::BOTH).await;
    let p = post_run(&a, "run-drain").await;
    let (spec, mut ws_a, mut log_a) = first_half(&a, &mut creates, &p.run).await;
    let b = w.start("node-b", Roles::BOTH).await;
    let nb = &b;
    until("node B's group probe", move || async move {
        nb.app().sandboxes.slots.group_shared()
    })
    .await;

    // Node A stops: the run hands over, the sandbox stays, and the runner
    // gets `moved` with no wait, once the lease is free.
    let (stopped_tx, stopped_rx) = tokio::sync::oneshot::channel();
    tokio::spawn(async move {
        a.stop().await;
        let _ = stopped_tx.send(());
    });
    let moved = until_frame(&mut ws_a, "moved", &mut log_a).await;
    assert_eq!(moved["after_ms"], 0);
    assert_eq!(w.group.fake.names(), vec![spec.name.clone()]);
    let rid = p.run.as_str();
    // B's clock is the wall clock: A's lease (10 minutes) never expires in
    // this test. B takes the run because A freed it.
    until("node B holds the run", move || async move {
        get_run(nb, rid)
            .await
            .is_some_and(|r| r.lease_epoch == 2 && r.holder == nb.app().node_id)
    })
    .await;
    key_ready(&b).await;
    let _ws_b = second_half_reattached(&b, &token_of(&spec), &p.run).await;
    let done = done_on(&b, &p.run, &p.thread).await;
    assert_eq!(done.state, RunState::Done, "{done:#?}");
    assert_eq!(done.runner_sandbox, spec.name);
    let bn = b.app().node_name.clone();
    assert_eq!(
        steps(&b, &p.run).await,
        reattached_steps(
            "node-a",
            &bn,
            format!("node-a gave this run to {bn}. It continues from step 3.")
        )
    );
    assert_eq!(agent_messages(&b, &p.thread).await, [PLAN, DONE]);
    assert_eq!(w.group.fake.creates(), 1);
    tokio::time::timeout(GUARD, stopped_rx)
        .await
        .expect("node A stops")
        .unwrap();
    b.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_control_only_node_steers_and_stops_through_the_store_and_tokens_are_checked() {
    let (w, mut creates) = World::new(shared_group(SandboxKind::Host));
    let a = w.start("node-a", Roles::BOTH).await;
    let c = w.start("node-c", Roles::CONTROL).await;
    let p = post_run(&a, "run-control").await;
    let (spec, mut ws, mut log) = first_half(&a, &mut creates, &p.run).await;
    let token = token_of(&spec);

    // The control-only node offers runs nothing and has no sandbox routes.
    assert!(c.app().sandboxes.slots.board.mine().is_none());
    assert_eq!(dial(c.gateway(), &token).await.err(), Some(404));
    let http = reqwest::Client::new();
    let gw = http
        .post(format!("http://{}/gw/x/v1/chat", c.gateway()))
        .send()
        .await
        .unwrap();
    assert_eq!(gw.status(), StatusCode::NOT_FOUND);
    // A gateway-only node: no web app and no API, only the issuer and the
    // version (the health probe).
    let g = w.start("node-g", Roles::GATEWAY).await;
    for (path, code) in [
        ("/api/v1/version", StatusCode::OK),
        ("/api/v1/setup", StatusCode::NOT_FOUND),
        ("/", StatusCode::NOT_FOUND),
        ("/.well-known/openid-configuration", StatusCode::OK),
    ] {
        let r = http
            .get(format!("http://{}{path}", g.http()))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), code, "{path}");
    }
    g.stop().await;

    // Tokens. A forged one (another MAC) is 401 at the upgrade.
    let (signed, _) = token.rsplit_once('.').unwrap();
    let forged = format!("{signed}.{}", "A".repeat(43));
    assert_eq!(dial(a.gateway(), &forged).await.err(), Some(401));
    // An expired one, signed with the deployment's key, is 401 too.
    let key = runner_token::key(&a.app().runner_link).await.unwrap();
    let claims = |r: &str, b: &str, x: u64| Claims {
        d: DEP.into(),
        s: SPACE.into(),
        r: r.into(),
        b: b.into(),
        e: 1,
        x,
    };
    let now = a.app().now();
    let expired = runner_token::sign(&key, &claims(&p.run, &spec.name, now - 1));
    assert_eq!(dial(a.gateway(), &expired).await.err(), Some(401));
    // A plain token that names no slot is 401.
    assert_eq!(dial(a.gateway(), "0123456789abcdef").await.err(), Some(401));
    // A good token of another run: the run is gone, refused after the hello.
    let other_run = runner_token::sign(&key, &claims("run-other", "ether-x", now + 60_000));
    let mut o = dial(a.gateway(), &other_run).await.expect("upgrade");
    hello(&mut o, "run-other", 1).await;
    let f = recv(&mut o).await.expect("refused");
    assert_eq!(
        (f["type"].as_str(), f["code"].as_str()),
        (Some("refused"), Some("run"))
    );
    // A good token of this run for another sandbox: fenced.
    let other_sb = runner_token::sign(&key, &claims(&p.run, "ether-other", now + 60_000));
    let mut o = dial(a.gateway(), &other_sb).await.expect("upgrade");
    hello(&mut o, &p.run, 1).await;
    let f = recv(&mut o).await.expect("refused");
    assert_eq!(
        (f["type"].as_str(), f["code"].as_str()),
        (Some("refused"), Some("fenced"))
    );
    // A good token whose hello names another run.
    let mut o = dial(a.gateway(), &other_run).await.expect("upgrade");
    hello(&mut o, &p.run, 1).await;
    let f = recv(&mut o).await.expect("refused");
    assert_eq!(f["code"], "run");
    // The live connection was not touched.
    assert!(log.iter().all(|f| f["type"] != "superseded"));

    // A message on the control-only node steers the run on its owner.
    let base = format!("http://{}/api/v1/s/{SPACE}/threads/{}", c.http(), p.thread);
    let resp = http
        .post(format!("{base}/messages"))
        .header("cookie", &p.cookie)
        .json(&json!({"text": "Add a title too"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let steer = until_frame(&mut ws, "steer", &mut log).await;
    assert_eq!(steer["text"], "Add a title too");
    // Its Stop ends the run on its owner.
    let resp = http
        .post(format!("{base}/stop"))
        .header("cookie", &p.cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    until_frame(&mut ws, "cancel", &mut log).await;
    let (na, rid) = (&a, p.run.as_str());
    until("the run stopped on node A", move || async move {
        get_run(na, rid)
            .await
            .is_some_and(|r| r.state == RunState::Stopped)
    })
    .await;
    let r = get_run(&a, &p.run).await.unwrap();
    assert_eq!(r.holder, a.app().node_id, "node C never held the run");
    assert_eq!(r.lease_epoch, 1);
    assert_eq!(c.app().sandboxes.slots.running(), 0);
    c.stop().await;
    a.stop().await;
}

async fn thread_of(node: &Node, id: &str) -> Thread {
    let spaces = &node.app().spaces;
    spaces.get::<Thread>(SPACE, id).await.unwrap().unwrap()
}

/// A command that can be one that never ends: the run says so, and one notice
/// goes to its person.
#[tokio::test(flavor = "multi_thread")]
async fn a_command_with_no_output_shows_on_the_run_and_gives_one_notice() {
    let (w, mut creates) = World::new(shared_group(SandboxKind::Host));
    let a = w.start("node-a", Roles::BOTH).await;
    let p = post_run(&a, "run-quiet").await;
    let (_, mut ws, log) = first_half(&a, &mut creates, &p.run).await;
    // The runner says it only to a node that takes it.
    let welcome = log.iter().find(|f| f["type"] == "welcome").unwrap();
    let ops = welcome["ops"].as_array().unwrap();
    assert!(ops.contains(&json!("tool_quiet")), "{ops:?}");
    let quiet = |seq, quiet_ms| Up::ToolQuiet {
        seq,
        id: "c2".into(),
        quiet_ms,
    };
    let (na, rid) = (&a, p.run.as_str());
    let at = async |ack: u64| {
        until("the commit", move || async move {
            get_run(na, rid).await.is_some_and(|r| r.runner_ack == ack)
        })
        .await;
        get_run(na, rid).await.unwrap()
    };
    let start = Up::ToolStart {
        seq: 6,
        id: "c2".into(),
        name: "bash".into(),
        args: json!({"command": "npm run dev\n# more"}),
    };
    send(&mut ws, &start).await;
    send(&mut ws, &quiet(7, Some(600_000))).await;
    let r = at(7).await;
    let q = r.quiet.clone().unwrap();
    assert_eq!((q.call.as_str(), q.command.as_str()), ("c2", "npm run dev"));
    assert!(q.since <= r.updated - 600_000);
    let notices = async || {
        let sp = &na.app().spaces;
        sp.first::<Notice>(SPACE, None).await.unwrap()
    };
    let got = notices().await;
    assert_eq!(got.len(), 1);
    let about = About::Quiet {
        run: p.run.clone(),
        call: "c2".into(),
    };
    assert_eq!(got[0].about, about);
    assert_eq!(got[0].person, thread_of(&a, &p.thread).await.created_by);
    // It went out. The next silence of the same command sends nothing.
    let sp = &a.app().spaces;
    sp.delete::<Notice>(SPACE, &got[0].id).await.unwrap();
    send(&mut ws, &quiet(8, None)).await;
    assert_eq!(at(8).await.quiet, None);
    send(&mut ws, &quiet(9, Some(600_000))).await;
    assert!(at(9).await.quiet.is_some());
    assert_eq!(notices().await, []);
    let end = Up::ToolEnd {
        seq: 10,
        id: "c2".into(),
        name: "bash".into(),
        args: Value::Null,
        result: "ok".into(),
        is_error: false,
    };
    send(&mut ws, &end).await;
    assert_eq!(at(10).await.quiet, None);
    a.stop().await;
}

/// Issue #303: Pi keeps a steer that comes after its last answer.
#[tokio::test(flavor = "multi_thread")]
async fn a_message_that_the_agent_did_not_read_starts_the_next_run() {
    let (w, mut creates) = World::new(shared_group(SandboxKind::Host));
    let a = w.start("node-a", Roles::BOTH).await;
    let mut ended = Vec::new();
    for (run, steers) in [("run-read", 1), ("run-late", 0)] {
        let p = post_run(&a, run).await;
        own_space(&a, &p).await;
        let (_, mut ws, mut log) = first_half(&a, &mut creates, &p.run).await;
        let to = format!("/api/v1/s/{SPACE}/threads/{}/messages", p.thread);
        let resp = reqwest::Client::new()
            .post(format!("http://{}{to}", a.http()))
            .header("cookie", &p.cookie)
            .json(&json!({"text": "Add a title too"}))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        until_frame(&mut ws, "steer", &mut log).await;
        send(&mut ws, &ckpt(6, S3, CkptReason::Message)).await;
        send(&mut ws, &message(7, DONE, "stop")).await;
        let end = Up::Settled {
            seq: 8,
            aborted: false,
            steers: Some(steers),
        };
        send(&mut ws, &end).await;
        let (na, rid) = (&a, p.run.as_str());
        until("the end of the run", move || async move {
            get_run(na, rid)
                .await
                .is_some_and(|r| r.state == RunState::Done)
        })
        .await;
        ended.push(p);
    }
    let (read, late) = (&ended[0], &ended[1]);
    let na = &a;
    until("the next run", move || async move {
        thread_of(na, &late.thread).await.run.as_deref() != Some(late.run.as_str())
    })
    .await;
    let t = thread_of(&a, &late.thread).await;
    let next = get_run(&a, t.run.as_ref().unwrap()).await.unwrap();
    assert_eq!(next.starter.as_ref(), Some(&t.created_by));
    assert_eq!(t.state, ThreadState::Running);
    // The agent read the message of the other thread: nothing follows.
    let again = ether_runs::read_late(a.app(), SPACE, &read.run).await;
    assert!(again.unwrap().is_none());
    let t = thread_of(&a, &read.thread).await;
    assert_eq!(t.run.as_ref(), Some(&read.run));
    a.stop().await;
}

/// The node of the run stopped after the end of the run and before it looked
/// for a late message.
#[tokio::test(flavor = "multi_thread")]
async fn the_tick_finds_a_late_message_and_starts_one_run() {
    let _grouped = test_node::grouped();
    let (w, _creates) = World::new(shared_group(SandboxKind::Host));
    // It takes no runs, so nothing else moves.
    let c = w.start("node-c", Roles::CONTROL).await;
    let p = post_run(&c, "run-tick").await;
    own_space(&c, &p).await;
    let spaces = &c.app().spaces;
    let t = thread_of(&c, &p.thread).await;
    let seen = ether_data::util::now_ms();
    let end = json!({"state": RunState::Done, "seen_message": seen, "updated": seen});
    spaces.patch::<Run>(SPACE, &p.run, end).await.unwrap();
    let all = [SPACE.to_string()];
    ether_runs::late_tick(c.app(), &all).await.unwrap();
    assert_eq!(thread_of(&c, &p.thread).await.run, t.run);

    let mut m = ether_data::types::Message {
        id: "msg-late".into(),
        thread: t.id.clone(),
        author: AuthorKind::Person,
        author_id: t.created_by.clone(),
        author_name: "Sam".into(),
        body: "Add a title too".into(),
        from: None,
        client_id: None,
        created: seen + 1,
        tools: Vec::new(),
    };
    c.app().put_message(SPACE, &m).await.unwrap();
    ether_runs::late_tick(c.app(), &all).await.unwrap();
    let next = thread_of(&c, &p.thread).await.run.unwrap();
    assert_ne!(next, p.run);
    // The post of a message and the tick can find it at the same moment.
    let run = spaces.get::<Run>(SPACE, &next).await.unwrap().unwrap();
    let end = json!({"state": RunState::Done, "seen_message": seen + 1});
    spaces.patch::<Run>(SPACE, &next, end).await.unwrap();
    let who = spaces.get::<Person>(DEPLOYMENT, &t.created_by).await;
    let who = who.unwrap().unwrap();
    // Each finds the new run in the thread at once, also one that is second.
    let start = || async {
        let got = ether_runs::start_next(c.app(), &who, &run).await;
        let shown = thread_of(&c, &p.thread).await.run;
        assert_ne!(shown.as_ref(), Some(&run.id));
        got
    };
    let (a, b, d) = tokio::join!(start(), start(), start());
    let next = a.unwrap().unwrap().id;
    // One that comes after the start finds that the thread went on.
    for r in [b, d] {
        assert!(r.unwrap().is_none_or(|r| r.id == next));
    }
    // The next run reads the thread when it starts.
    (m.id, m.created) = ("msg-late-2".into(), seen + 2);
    c.app().put_message(SPACE, &m).await.unwrap();
    ether_runs::late_tick(c.app(), &all).await.unwrap();
    assert_eq!(thread_of(&c, &p.thread).await.run, Some(next));
    let runs = spaces.first::<Run>(SPACE, None).await.unwrap();
    assert_eq!(runs.iter().filter(|r| r.thread == p.thread).count(), 3);
    c.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_gateway_that_dies_with_its_sandbox_restages_from_the_checkpoint() {
    let (w, mut creates) = World::new(shared_group(SandboxKind::Host));
    let a = w.start("node-a", Roles::BOTH).await;
    let p = post_run(&a, "run-machine").await;
    let (spec, ws_a, _) = first_half(&a, &mut creates, &p.run).await;
    let b = w.start("node-b", Roles::BOTH).await;
    let nb = &b;
    until("node B's group probe", move || async move {
        nb.app().sandboxes.slots.group_shared()
    })
    .await;
    shipped(&a, DEPLOYMENT).await;
    shipped(&a, SPACE).await;

    // The machine dies: node A and its sandbox are gone.
    a.abort().await;
    drop(ws_a);
    w.group
        .fake
        .destroy(&SandboxRef {
            name: spec.name.clone(),
            kind: SandboxKind::Host,
        })
        .await
        .unwrap();
    let skew = RUN_LEASE_MS + 60_000;
    b.app().set_clock(move || ether_data::util::now_ms() + skew);

    // Node B restages the run in a new sandbox, from the checkpoint.
    let spec2 = next_create(&mut creates).await;
    assert_eq!(spec2.name, sandbox_name(DEP, &p.run, 2));
    let mut ws = dial(b.gateway(), &token_of(&spec2))
        .await
        .expect("node B takes the new sandbox's token");
    hello(&mut ws, &p.run, 2).await;
    let mut log = Vec::new();
    let w2 = until_frame(&mut ws, "welcome", &mut log).await;
    assert_eq!(
        (w2["epoch"].as_u64(), w2["ack"].as_u64()),
        (Some(2), Some(0))
    );
    let stage = until_frame(&mut ws, "stage", &mut log).await;
    assert_eq!(stage["session"]["data"], S2);
    let turn = until_frame(&mut ws, "turn", &mut log).await;
    assert_eq!(turn["text"], CONTINUE_MOVED);
    send(&mut ws, &ckpt(1, S3, CkptReason::Message)).await;
    send(&mut ws, &message(2, DONE, "stop")).await;
    send(
        &mut ws,
        &Up::Settled {
            seq: 3,
            aborted: false,
            steers: None,
        },
    )
    .await;
    let done = done_on(&b, &p.run, &p.thread).await;
    assert_eq!(done.state, RunState::Done, "{done:#?}");
    assert_eq!(done.runner_sandbox, spec2.name);
    let bn = b.app().node_name.clone();
    let mut want = reattached_steps("node-a", &bn, went_offline("node-a", &bn));
    want[4].3 = format!("Set up on {bn}");
    assert_eq!(steps(&b, &p.run).await, want);
    assert_eq!(w.group.fake.creates(), 2);
    b.stop().await;
}

// ---- Step files ----

/// Stores a piece, as the runner does; its ref, or the error.
async fn put(ws: &mut Ws, data: &[u8], sealed: bool) -> Result<String, String> {
    let up = json!({
        "type": "file_put", "call": "c1", "sealed": sealed,
        "data": data_encoding::BASE64.encode(data),
    });
    ws.send(Message::Text(up.to_string().into())).await.unwrap();
    let f = until_frame(ws, "file_ref", &mut Vec::new()).await;
    assert_eq!(f["call"], "c1");
    match f["ref"].as_str() {
        Some(r) => Ok(r.to_string()),
        None => Err(f["error"].as_str().unwrap().to_string()),
    }
}

async fn get(ws: &mut Ws, r: &str) -> Result<Vec<u8>, String> {
    let up = json!({"type": "file_get", "call": "c2", "ref": r});
    ws.send(Message::Text(up.to_string().into())).await.unwrap();
    let f = until_frame(ws, "file_data", &mut Vec::new()).await;
    match f["data"].as_str() {
        Some(d) => Ok(data_encoding::BASE64.decode(d.as_bytes()).unwrap()),
        None => Err(f["error"].as_str().unwrap().to_string()),
    }
}

/// A manifest that names these refs.
fn manifest(refs: &[&String]) -> Vec<u8> {
    let files: Vec<Value> = refs
        .iter()
        .map(|r| json!({"path": r, "mode": 420, "size": 1, "pieces": [{"ref": r}]}))
        .collect();
    json!({
        "v": 1, "files": [], "clones": [], "skipped": [], "more": 0, "caches": [],
        "repos": [{
            "host": "git.example", "name": "team/app", "folder": "", "start": null, "base": null,
            "files": files, "patch": null, "git": null, "git_lost": null,
        }],
    })
    .to_string()
    .into_bytes()
}

/// The objects of the pieces that the bucket has for the thread.
async fn objects(node: &Node, thread: &str) -> Vec<String> {
    let prefix = format!("files/{SPACE}/{thread}/");
    node.app().spaces.bucket().list(&prefix).await.unwrap()
}

/// Their refs. The object of a piece that is sealed with the key of its
/// space has `.sealed` after the ref.
async fn pieces(node: &Node, thread: &str) -> BTreeSet<String> {
    objects(node, thread)
        .await
        .iter()
        .map(|k| k.rsplit('/').next().unwrap())
        .map(|r| r.strip_suffix(".sealed").unwrap_or(r).to_string())
        .collect()
}

async fn has_pieces(node: &Node, thread: &str, want: &[&String]) {
    let want: BTreeSet<String> = want.iter().map(|r| r.to_string()).collect();
    let want = &want;
    until("the pieces that are named, and no others", || async move {
        pieces(node, thread).await == *want
    })
    .await;
}

fn a_key() -> Option<CheckpointKey> {
    let text = data_encoding::BASE64.encode(&[7u8; 32]);
    Some(CheckpointKey::try_from(text).unwrap())
}

#[tokio::test(flavor = "multi_thread")]
async fn the_files_of_a_step_come_to_the_next_node_with_its_session() {
    let (mut w, mut creates) = World::new(shared_group(SandboxKind::Host));
    w.key = a_key();
    let a = w.start("node-a", Roles::BOTH).await;
    let p = post_run(&a, "run-files").await;
    let spec = next_create(&mut creates).await;
    let mut ws = dial(a.gateway(), &token_of(&spec)).await.unwrap();
    hello(&mut ws, &p.run, 1).await;
    let mut log = Vec::new();
    let welcome = until_frame(&mut ws, "welcome", &mut log).await;
    let ops = welcome["ops"].to_string();
    assert!(
        ops.contains("file_ref") && ops.contains("file_data"),
        "{ops}"
    );
    let stage = until_frame(&mut ws, "stage", &mut log).await;
    assert_eq!(stage["files"]["secrets"], true);
    assert_eq!(stage["files"]["manifest"], Value::Null);
    until_frame(&mut ws, "turn", &mut log).await;

    // The first step: an ignored file and a secret.
    let ignored = put(&mut ws, b"ignored", false).await.unwrap();
    let secret = put(&mut ws, b"TOKEN=s3cret", true).await.unwrap();
    let m1 = put(&mut ws, &manifest(&[&ignored, &secret]), false)
        .await
        .unwrap();
    send(
        &mut ws,
        &ckpt_with(1, S1, CkptReason::Message, Some(vec![m1.clone()])),
    )
    .await;
    send(&mut ws, &message(2, PLAN, "toolUse")).await;
    until("the first step committed", || async {
        session(&a, &p.run).await.as_deref() == Some(S1)
    })
    .await;
    // In the bucket every piece is sealed.
    let bucket = a.app().spaces.bucket();
    for at in objects(&a, &p.thread).await {
        let b = bucket.get(&at).await.unwrap().expect("listed").0;
        for clear in [&b"s3cret"[..], b"ignored"] {
            assert!(!b.windows(clear.len()).any(|w| w == clear), "{at}");
        }
    }

    // The second step drops the ignored file: its piece and the old
    // manifest go.
    let m2 = put(&mut ws, &manifest(&[&secret]), false).await.unwrap();
    send(
        &mut ws,
        &ckpt_with(3, S2, CkptReason::Tool, Some(vec![m2.clone()])),
    )
    .await;
    send(&mut ws, &tool_start(4)).await;
    send(&mut ws, &tool_end(5)).await;
    until("the second step committed", || async {
        session(&a, &p.run).await.as_deref() == Some(S2)
    })
    .await;
    has_pieces(&a, &p.thread, &[&secret, &m2]).await;

    // The third step's files are stored, and the machine dies before its
    // checkpoint: they do not count.
    let orphan = put(&mut ws, b"no commit names it", false).await.unwrap();
    has_pieces(&a, &p.thread, &[&secret, &m2, &orphan]).await;
    let b = w.start("node-b", Roles::BOTH).await;
    shipped(&a, DEPLOYMENT).await;
    shipped(&a, SPACE).await;
    a.abort().await;
    drop(ws);
    w.group
        .fake
        .destroy(&SandboxRef {
            name: spec.name.clone(),
            kind: SandboxKind::Host,
        })
        .await
        .unwrap();
    let skew = RUN_LEASE_MS + 60_000;
    b.app().set_clock(move || ether_data::util::now_ms() + skew);

    let spec2 = next_create(&mut creates).await;
    // Before the new sandbox: what no commit names is gone.
    assert_eq!(
        pieces(&b, &p.thread).await,
        BTreeSet::from([secret.clone(), m2.clone()])
    );
    let mut ws = dial(b.gateway(), &token_of(&spec2)).await.unwrap();
    hello(&mut ws, &p.run, 2).await;
    let mut log = Vec::new();
    let stage = until_frame(&mut ws, "stage", &mut log).await;
    assert_eq!(stage["session"]["data"], S2);
    assert_eq!(stage["files"]["manifest"], json!([m2]));
    assert_eq!(stage["files"]["change"], true);
    // Before the files: a wait for a file drops the other frames.
    until_frame(&mut ws, "turn", &mut log).await;
    assert_eq!(get(&mut ws, &m2).await.unwrap(), manifest(&[&secret]));
    assert_eq!(get(&mut ws, &secret).await.unwrap(), b"TOKEN=s3cret");
    assert_eq!(get(&mut ws, &orphan).await, Err("missing".into()));
    assert_eq!(
        get(&mut ws, "../../spaces/default").await,
        Err("missing".into())
    );

    // An answer with no files (an older runner in the image): the run ends
    // well, and its session counts without them.
    send(&mut ws, &ckpt(1, S3, CkptReason::Message)).await;
    send(&mut ws, &message(2, DONE, "stop")).await;
    send(
        &mut ws,
        &Up::Settled {
            seq: 3,
            aborted: false,
            steers: None,
        },
    )
    .await;
    let done = done_on(&b, &p.run, &p.thread).await;
    assert_eq!(done.state, RunState::Done, "{done:#?}");

    // The thread is deleted: so are its files.
    ether_core::pieces::forget(b.app(), SPACE, &p.thread)
        .await
        .unwrap();
    has_pieces(&b, &p.thread, &[]).await;
    b.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn with_no_key_a_node_takes_no_secret_file() {
    let (w, mut creates) = World::new(shared_group(SandboxKind::Host));
    let a = w.start("node-a", Roles::BOTH).await;
    let p = post_run(&a, "run-no-key").await;
    let spec = next_create(&mut creates).await;
    let mut ws = dial(a.gateway(), &token_of(&spec)).await.unwrap();
    hello(&mut ws, &p.run, 1).await;
    let stage = until_frame(&mut ws, "stage", &mut Vec::new()).await;
    assert_eq!(stage["files"]["secrets"], false);
    // Also not from a runner that sends one.
    assert_eq!(
        put(&mut ws, b"TOKEN=s3cret", true).await,
        Err("no_key".into())
    );
    assert_eq!(pieces(&a, &p.thread).await, BTreeSet::new());
    put(&mut ws, b"ignored", false).await.unwrap();
    a.abort().await;
}
