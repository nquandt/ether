//! V1 durability proof: a run goes on after its node dies mid-turn.
//!
//! Two nodes of one deployment share one referee and bucket folder and one
//! sandbox group (a fake, as nodes share the ACA group). A run starts on
//! node A through the runner path: A creates the run's sandbox and the test
//! plays the runner in it. Halfway through the turn (a model message and a
//! file write, each saved with its checkpoint) node A dies: no handover, no
//! release of its leases, and its sandbox stays in the group. Node B wins
//! the space lease at the next epoch, takes the run at the next run epoch,
//! removes the old sandbox before it creates its own, and the runner there
//! gets the saved session and the turn that says the run moved. The turn
//! ends there and the run is done once.
//!
//! Nothing here needs Pi, Node, Docker or the network. The run leases are
//! on the app clock: node B's clock moves past node A's run lease once A is
//! dead, so B never waits out the lease and never takes the run while A
//! lives. The space lease runs on the real clock and is short (3 s). Each
//! wait is on observable state (a store read, a frame, a create); its time
//! limit is only a guard that turns a hang into a failure.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ether::Node;
use ether_data::model::{DEPLOYMENT, Query};
use ether_data::types::{
    AuthorKind, Message as ThreadMessage, Person, Run, RunState, Step, StepKind, Thread,
    ThreadState,
};
use ether_lease::Role;
use ether_mesh::node_id;
use ether_run::runner::CONTINUE_MOVED;
use ether_runner_protocol::{Checkpoint, CkptReason, Up};
use ether_sandbox::harness::SandboxKind;
use ether_sandbox::sandbox::fake::FakeGroup;
use ether_sandbox::sandbox::{
    Capabilities, GroupError, LABEL_EPOCH, SandboxGroup, SandboxInfo, SandboxRef, SandboxSpec,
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

const T0: u64 = 1_800_000_000;
const DEP: &str = "dep-1";
const SPACE: &str = "default";
/// A guard only: no wait in this test should come near it.
const GUARD: Duration = Duration::from_secs(60);
/// The run lease: far longer than the test, so node A never loses its run
/// while it lives.
const RUN_LEASE_MS: u64 = 600_000;
const TASK: &str = "Write the notes";
const S1: &str = "{\"turn\":1,\"after\":\"message\"}\n";
const S2: &str = "{\"turn\":1,\"after\":\"write\"}\n";
pub(crate) const S3: &str = "{\"turn\":2,\"after\":\"message\"}\n";

// ---- The shared sandbox group ----

/// One sandbox create, as the group got it.
pub(crate) struct Created {
    pub(crate) spec: SandboxSpec,
    /// The sandboxes in the group at the create.
    before: Vec<String>,
}

/// The fake group, shared by both nodes, that tells the test of each create.
pub(crate) struct Spy {
    pub(crate) fake: FakeGroup,
    pub(crate) created: mpsc::UnboundedSender<Created>,
}

#[async_trait::async_trait]
impl SandboxGroup for Spy {
    async fn probe(&self) -> Result<Capabilities, GroupError> {
        self.fake.probe().await
    }
    async fn create(&self, spec: &SandboxSpec) -> Result<SandboxRef, GroupError> {
        let before = self.fake.names();
        let sb = self.fake.create(spec).await?;
        let _ = self.created.send(Created {
            spec: spec.clone(),
            before,
        });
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
        self.fake.inspect(sb).await
    }
}

// ---- The runner in a sandbox, played by the test ----

type Ws =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

/// What one runner got from its node: every frame, in order.
#[derive(Clone, Default)]
pub(crate) struct Log(Arc<Mutex<Vec<Value>>>);

impl Log {
    fn push(&self, v: Value) {
        self.0.lock().unwrap().push(v);
    }
    pub(crate) fn of(&self, kind: &str) -> Vec<Value> {
        self.0
            .lock()
            .unwrap()
            .iter()
            .filter(|f| f["type"] == kind)
            .cloned()
            .collect()
    }
}

fn hex_sha(b: &[u8]) -> String {
    data_encoding::HEXLOWER.encode(&Sha256::digest(b))
}

/// A checkpoint of the session `session` (no repository) as one frame.
fn ckpt(seq: u64, session: &str, reason: CkptReason) -> Up {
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
        files: None,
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

async fn send(ws: &mut Ws, up: &Up) {
    let text = serde_json::to_string(up).unwrap();
    ws.send(Message::Text(text.into())).await.unwrap();
}

/// The runner of one sandbox: it connects to its node as the sandbox's
/// environment and egress say, says hello, and plays its part of the turn
/// when the turn comes. It logs every frame until the connection ends.
pub(crate) async fn runner(spec: SandboxSpec, log: Log, half: Half) {
    let url = &spec.env["ETHER_RUNNER_URL"];
    let token = spec.egress.transform[0].value.expose().to_string();
    let mut req = url.as_str().into_client_request().unwrap();
    req.headers_mut()
        .insert("authorization", token.parse().unwrap());
    let (mut ws, _) = tokio_tungstenite::connect_async(req).await.unwrap();
    let hello = json!({
        "type": "hello", "versions": [1],
        "run": spec.env["ETHER_RUNNER_RUN"],
        "epoch": spec.env["ETHER_RUNNER_EPOCH"].parse::<u64>().unwrap(),
        "runner": {"version": "test"},
        "harness": {"name": "pi", "version": "1.5.2", "session_formats": [3]},
        "image": null, "ack": 0, "ops": [],
        "state": {"staged": false, "turn": null, "pending_tools": [], "parked": false}
    });
    ws.send(Message::Text(hello.to_string().into()))
        .await
        .unwrap();
    let mut turn = Some(half);
    while let Some(Ok(m)) = ws.next().await {
        let Message::Text(t) = m else { continue };
        let v: Value = serde_json::from_str(&t).unwrap();
        let is_turn = v["type"] == "turn";
        log.push(v);
        match turn.take_if(|_| is_turn) {
            Some(Half::First) => first_half(&mut ws).await,
            Some(Half::Second) => second_half(&mut ws).await,
            None => {}
        }
    }
}

/// The runner's part of the turn.
pub(crate) enum Half {
    First,
    Second,
}

/// Epoch 1: a model message, then a file write, each after its checkpoint;
/// then the node dies before the turn ends.
async fn first_half(ws: &mut Ws) {
    send(ws, &ckpt(1, S1, CkptReason::Message)).await;
    send(
        ws,
        &message(2, "- [ ] Write the notes\n- [ ] Say so", "toolUse"),
    )
    .await;
    send(ws, &ckpt(3, S2, CkptReason::Tool)).await;
    let args = json!({"path": "notes.md", "content": "notes"});
    send(
        ws,
        &Up::ToolStart {
            seq: 4,
            id: "call-1".into(),
            name: "write".into(),
            args: args.clone(),
        },
    )
    .await;
    send(
        ws,
        &Up::ToolEnd {
            seq: 5,
            id: "call-1".into(),
            name: "write".into(),
            args,
            result: "Wrote notes.md".into(),
            is_error: false,
        },
    )
    .await;
}

/// Epoch 2: the end of the turn.
async fn second_half(ws: &mut Ws) {
    send(ws, &ckpt(1, S3, CkptReason::Message)).await;
    send(ws, &message(2, "I wrote `notes.md`.", "stop")).await;
    send(
        ws,
        &Up::Settled {
            seq: 3,
            aborted: false,
            steers: None,
        },
    )
    .await;
}

// ---- The nodes ----

struct World {
    tmp: TempDir,
    owner: OwnerKey,
    trust: TrustRoot,
    group: Arc<Spy>,
}

impl World {
    fn dir(&self, name: &str) -> PathBuf {
        self.tmp.path().join(name)
    }

    async fn start(&self, name: &str) -> Node {
        let dir = self.dir(name);
        let id = node_id(&dir).unwrap().to_string();
        let body = CertBody::new(DEP, &id, name, Spaces::All, T0);
        let m = Membership {
            trust: self.trust.clone(),
            cert: self.owner.certify(&body),
        };
        // The host kind runs the runner by this command; the test plays the
        // runner, so the command only turns the runner path on.
        std::fs::write(dir.join("host-runner.json"), r#"["test-runner"]"#).unwrap();
        // One referee folder, which is also the bucket of both nodes.
        let mut cfg = test_node::config(self.tmp.path().join("referee"), vec![SPACE.into()]);
        cfg.slots = 1;
        cfg.sandbox = SandboxKind::Host;
        cfg.space_lease_ms = 3_000;
        cfg.run_lease_ms = RUN_LEASE_MS;
        cfg.pr_poll_ms = 100;
        let group: Arc<dyn SandboxGroup> = self.group.clone();
        Node::start_with_group(&dir, &cfg, Some(m), ManualWall::new(T0), group)
            .await
            .expect("node starts")
    }
}

/// Waits until `ok` holds. The time limit is only a guard.
pub(crate) async fn until<F: Future<Output = bool>>(what: &str, mut ok: impl FnMut() -> F) {
    let end = Instant::now() + GUARD;
    while !ok().await {
        assert!(Instant::now() < end, "no {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

pub(crate) async fn next_create(rx: &mut mpsc::UnboundedReceiver<Created>) -> Created {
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

fn epoch_of(node: &Node, space: &str) -> Option<u64> {
    match node.app().spaces.roles.lock().unwrap().get(space) {
        Some(Role::Leader { epoch }) => Some(*epoch),
        _ => None,
    }
}

/// Waits until the bucket has every write of `space` up to now.
pub(crate) async fn shipped(node: &Node, space: &str) {
    let (now, _) = node.app().spaces.shipped(space).await.expect("led here");
    until(&format!("ship of {space}"), move || async move {
        node.app().spaces.shipped(space).await.expect("led here").1 >= now
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_goes_on_after_its_node_dies_mid_turn() {
    let owner = OwnerKey::generate();
    let trust = TrustRoot {
        deployment: DEP.into(),
        owners: vec![owner.id()],
    };
    let (tx, mut creates) = mpsc::unbounded_channel();
    let w = World {
        tmp: TempDir::new().unwrap(),
        owner,
        trust,
        group: Arc::new(Spy {
            fake: FakeGroup::new(SandboxKind::Host, 4),
            created: tx,
        }),
    };
    for n in ["node-a", "node-b"] {
        std::fs::create_dir_all(w.dir(n)).unwrap();
    }

    // Node A: the owner claims it and adds a model.
    let a = w.start("node-a").await;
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

    // A thread of the team space with no project: the Assistant acts as the
    // person outside the person's own space (no recall tools).
    let team = a.app().deployment().await.unwrap().unwrap().team_space;
    assert_eq!(team, SPACE);
    let now = ether_data::util::now_ms();
    let thread = Thread {
        id: "th-nodeloss".into(),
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
        run: Some("run-nodeloss".into()),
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
    // The queued run, as `start_run` writes it. `start_run` keeps a
    // project-less thread in the person's own space, so the test writes the
    // run to have it in the team space.
    let run: Run = serde_json::from_value(json!({
        "id": "run-nodeloss", "space": SPACE, "thread": thread.id, "project": null,
        "acts_as": {"kind": "owner", "person": me.id},
        "worker": "Assistant", "backend": be["id"], "model": "echo", "state": "queued",
        "step": 0, "plan": [], "holder": "", "holder_name": "", "lease_epoch": 0,
        "lease_until": 0, "repo": null, "base": null, "branch": null, "pr": null,
        "changes": null, "spent_cents": 0, "tokens": 0, "question": null, "error": null,
        "activity": "Waiting for a free node", "started": now, "updated": now
    }))
    .unwrap();
    a.app().spaces.put(SPACE, &run).await.unwrap();
    let run_id = run.id.clone();

    // 1. Node A takes the run (epoch 1) and creates its sandbox; the runner
    // there gets the stage and the turn, and goes halfway.
    let c1 = next_create(&mut creates).await;
    assert_eq!(c1.spec.name, sandbox_name(DEP, &run_id, 1));
    assert!(c1.before.is_empty(), "{:?}", c1.before);
    let log1 = Log::default();
    let r1 = tokio::spawn(runner(c1.spec.clone(), log1.clone(), Half::First));
    let (na, rid) = (&a, run_id.as_str());
    until("the first half saved on node A", move || async move {
        steps(na, rid).await.len() == 3 && session(na, rid).await.as_deref() == Some(S2)
    })
    .await;
    let before = get_run(&a, &run_id).await.unwrap();
    assert_eq!(before.holder, a.app().node_id);
    assert_eq!(before.lease_epoch, 1);
    assert_eq!(before.state, RunState::Running);
    let a_name = a.app().node_name.clone();
    assert_eq!(
        steps(&a, &run_id).await,
        vec![
            (
                1,
                StepKind::Setup,
                a_name.clone(),
                format!("Set up on {a_name}")
            ),
            (
                2,
                StepKind::Model,
                a_name.clone(),
                "- [ ] Write the notes".into()
            ),
            (3, StepKind::Tool, a_name.clone(), "Wrote notes.md".into()),
        ]
    );
    let turns1 = log1.of("turn");
    assert_eq!(turns1.len(), 1);
    assert_eq!(turns1[0]["text"], TASK);
    assert!(log1.of("stage")[0]["session"].is_null());

    // 2. Node B joins while A holds the space and the run. It takes nothing:
    // A's run lease holds on B's clock too.
    let b = w.start("node-b").await;
    let epoch = epoch_of(&a, SPACE).expect("node A leads the team space");
    // A crash loses what was not shipped yet (up to about a second of
    // writes). Wait for the ship, so that the test is exact.
    shipped(&a, DEPLOYMENT).await;
    shipped(&a, SPACE).await;

    // 3. Node A dies mid-turn: no handover, no lease release, no sandbox
    // removal.
    a.abort().await;
    assert_eq!(
        w.group.fake.names(),
        vec![sandbox_name(DEP, &run_id, 1)],
        "node A's sandbox outlives it"
    );
    // B's clock moves past A's run lease (and the claim hold): A is dead,
    // so B may take the run as soon as it leads the space.
    let skew = RUN_LEASE_MS + 60_000;
    b.app().set_clock(move || ether_data::util::now_ms() + skew);

    // 4. Node B wins the space lease at the next epoch and takes the run at
    // the next run epoch. Before it creates its sandbox, the old one goes.
    let c2 = next_create(&mut creates).await;
    assert_eq!(epoch_of(&b, SPACE), Some(epoch + 1));
    assert_eq!(c2.spec.name, sandbox_name(DEP, &run_id, 2));
    assert_eq!(c2.spec.labels[LABEL_EPOCH], "2");
    assert!(
        c2.before.is_empty(),
        "node A's sandbox is still there at B's create: {:?}",
        c2.before
    );
    let log2 = Log::default();
    let r2 = tokio::spawn(runner(c2.spec.clone(), log2.clone(), Half::Second));

    // 5. The run ends once, on B.
    let (nb, rid, tid) = (&b, run_id.as_str(), thread.id.as_str());
    until("the end of the run on node B", move || async move {
        let r = get_run(nb, rid).await;
        let t = nb
            .app()
            .spaces
            .get::<Thread>(SPACE, tid)
            .await
            .ok()
            .flatten();
        r.is_some_and(|r| matches!(r.state, RunState::Done | RunState::Failed))
            && t.is_some_and(|t| t.state != ThreadState::Running)
    })
    .await;
    let done = get_run(&b, &run_id).await.unwrap();
    assert_eq!(done.state, RunState::Done, "{done:#?}");
    assert_eq!(done.holder, b.app().node_id);
    assert_eq!(done.lease_epoch, 2);
    let t = b
        .app()
        .spaces
        .get::<Thread>(SPACE, &thread.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(t.state, ThreadState::Done);
    // The runner on B went on from the session that A saved after the
    // write, with the turn that says the run moved: one turn, not the task
    // again.
    // B's runner has every frame once its connection closes at the end.
    tokio::time::timeout(GUARD, r2)
        .await
        .expect("node B closes its runner's connection")
        .unwrap();
    let stage2 = log2.of("stage");
    assert_eq!(stage2.len(), 1);
    assert_eq!(stage2[0]["session"]["data"], S2);
    let turns2 = log2.of("turn");
    assert_eq!(turns2.len(), 1);
    assert_eq!(turns2[0]["text"], CONTINUE_MOVED);
    assert_eq!(log2.of("stop").len(), 1);
    // No turn ran twice: A's runner got one turn only, the write ran once,
    // and the steps go on from A's, each once, in order.
    assert_eq!(log1.of("turn").len(), 1);
    let b_name = b.app().node_name.clone();
    assert_eq!(
        steps(&b, &run_id).await,
        vec![
            (
                1,
                StepKind::Setup,
                a_name.clone(),
                format!("Set up on {a_name}")
            ),
            (
                2,
                StepKind::Model,
                a_name.clone(),
                "- [ ] Write the notes".into()
            ),
            (3, StepKind::Tool, a_name.clone(), "Wrote notes.md".into()),
            (
                4,
                StepKind::Note,
                b_name.clone(),
                format!("{a_name} went offline. {b_name} continues this run from step 3.")
            ),
            (
                5,
                StepKind::Setup,
                b_name.clone(),
                format!("Set up on {b_name}")
            ),
            (
                6,
                StepKind::Model,
                b_name.clone(),
                "I wrote `notes.md`.".into()
            ),
        ]
    );
    assert_eq!(session(&b, &run_id).await.as_deref(), Some(S3));
    let agent: Vec<String> = b
        .app()
        .spaces
        .first::<ThreadMessage>(SPACE, Some(&thread.id))
        .await
        .unwrap()
        .into_iter()
        .filter(|m| m.author == AuthorKind::Agent)
        .map(|m| m.body)
        .collect();
    assert_eq!(
        agent,
        ["- [ ] Write the notes\n- [ ] Say so", "I wrote `notes.md`."]
    );
    // No sandbox leaked: two creates, two removals (A's by B before its
    // create, B's own at the end), none left.
    let g = &w.group;
    until("node B's sandbox removed", move || async move {
        g.fake.names().is_empty()
    })
    .await;
    assert_eq!(w.group.fake.creates(), 2);
    assert_eq!(w.group.fake.destroys(), 2);
    assert!(creates.try_recv().is_err(), "a third sandbox was created");

    b.stop().await;
    r1.abort();
}
