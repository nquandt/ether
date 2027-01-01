//! The sandbox of a turn stays for the next message of its thread (design,
//! docs/design/remote-runner.md, section 15). The test plays the runner, as
//! in owner.rs, which this is a part of: a runner that knows `next`.
//!
//! The windows pass by the node's app clock, never by a sleep. A wait is on
//! observable state, and its time limit is only a guard.

use std::sync::atomic::{AtomicU64, Ordering};

use ether::app::App;
use ether_data::types::{ActsAs, Agent, KeptSandbox, Project};

use super::*;

/// How many runs a node does at the same time.
#[path = "slots.rs"]
mod slots;

/// The sandbox that starts when a person begins to type.
#[path = "waiting.rs"]
mod waiting;

const MIN: u64 = 60_000;
const HOUR: u64 = 60 * MIN;
const S4: &str = "{\"turn\":2}\n";
const S5: &str = "{\"turn\":3}\n";

/// The app clock of a node, moved by the test.
#[derive(Clone, Default)]
struct Clock(Arc<AtomicU64>);

impl Clock {
    fn on(node: &Node) -> Clock {
        let c = Clock::default();
        let by = c.0.clone();
        node.app()
            .set_clock(move || ether_data::util::now_ms() + by.load(Ordering::SeqCst));
        c
    }

    fn pass(&self, ms: u64) {
        self.0.fetch_add(ms, Ordering::SeqCst);
    }
}

async fn probed(node: &Node) {
    until("the group probe", move || async move {
        node.app().sandboxes.slots.group_shared()
    })
    .await;
}

/// The rest of a turn, from frame `seq` on: its checkpoint, the last
/// message and the end.
async fn play(ws: &mut Ws, seq: u64, session: &str) {
    send(ws, &ckpt(seq, session, CkptReason::Message)).await;
    send(ws, &message(seq + 1, DONE, "stop")).await;
    let end = Up::Settled {
        seq: seq + 2,
        aborted: false,
        steers: None,
    };
    send(ws, &end).await;
}

/// The runner token of a sandbox: in the egress, or on ACA in the
/// environment.
fn runner_token_of(spec: &SandboxSpec) -> String {
    match spec.env.get("ETHER_RUNNER_TOKEN") {
        Some(t) => t.clone(),
        None => token_of(spec),
    }
}

/// The sandbox of `run` starts, and its runner plays a whole turn. The
/// answer: the connection, still open, and the stage.
async fn whole_turn(node: &Node, spec: &SandboxSpec, run: &str, session: &str) -> (Ws, Value) {
    let mut ws = dial(node.gateway(), &runner_token_of(spec)).await.unwrap();
    hello_ops(&mut ws, run, 1, &["ready"]).await;
    let mut log = Vec::new();
    let stage = until_frame(&mut ws, "stage", &mut log).await;
    until_frame(&mut ws, "turn", &mut log).await;
    play(&mut ws, 1, session).await;
    (ws, stage)
}

async fn records(node: &Node, thread: &str) -> Vec<KeptSandbox> {
    node.app()
        .spaces
        .every::<KeptSandbox>(SPACE, Some(thread))
        .await
        .unwrap()
}

/// The idle record of the thread once the turn is over.
async fn idle(node: &Node, p: &Posted) -> KeptSandbox {
    let r = done_on(node, &p.run, &p.thread).await;
    assert_eq!(r.state, RunState::Done, "{r:#?}");
    let mut v = records(node, &p.thread).await;
    v.retain(|k| k.id == r.runner_sandbox);
    let k = v.pop().expect("a kept record");
    assert_eq!(k.run, None);
    k
}

/// The first turn of a thread on `node`: its sandbox is idle after it.
async fn first_turn(
    node: &Node,
    creates: &mut mpsc::UnboundedReceiver<SandboxSpec>,
    id: &str,
) -> (Posted, SandboxSpec, Ws, KeptSandbox) {
    probed(node).await;
    let p = post_run(node, id).await;
    let spec = next_create(creates).await;
    let (ws, _) = whole_turn(node, &spec, id, S3).await;
    let k = idle(node, &p).await;
    assert_eq!(k.id, spec.name);
    (p, spec, ws, k)
}

async fn thread(node: &Node, id: &str) -> Thread {
    let s = &node.app().spaces;
    s.get::<Thread>(SPACE, id).await.unwrap().unwrap()
}

/// The next message of the thread, over the API: its run.
async fn follow_up(node: &Node, p: &Posted, text: &str) -> Posted {
    own_space(node, p).await;
    let url = format!(
        "http://{}/api/v1/s/{SPACE}/threads/{}/messages",
        node.http(),
        p.thread
    );
    let resp = reqwest::Client::new()
        .post(url)
        .header("cookie", &p.cookie)
        .json(&json!({"text": text}))
        .send()
        .await
        .unwrap();
    let status = resp.status();
    assert_eq!(status, StatusCode::OK, "{}", resp.text().await.unwrap());
    let run = thread(node, &p.thread).await.run.unwrap();
    assert_ne!(run, p.run, "a new run");
    Posted {
        run,
        thread: p.thread.clone(),
        cookie: p.cookie.clone(),
    }
}

/// Another thread of the same person, with a queued run.
async fn other_thread(node: &Node, p: &Posted, id: &str) -> Posted {
    only_here(id);
    let s = &node.app().spaces;
    let mut t = thread(node, &p.thread).await;
    t.id = format!("th-{id}");
    t.state = ThreadState::Running;
    t.run = Some(id.into());
    let mut r = get_run(node, &p.run).await.unwrap();
    r.id = id.into();
    r.thread = t.id.clone();
    r.state = RunState::Queued;
    r.step = 0;
    r.lease_epoch = 0;
    r.lease_until = 0;
    r.holder.clear();
    r.runner_ack = 0;
    r.runner_sandbox.clear();
    r.started = node.app().now();
    s.put(SPACE, &t).await.unwrap();
    s.put(SPACE, &r).await.unwrap();
    Posted {
        run: id.into(),
        thread: t.id,
        cookie: p.cookie.clone(),
    }
}

/// The runner of a kept sandbox dials again and gets the next run: the
/// `next` frame. It still says the run that made its sandbox. As the real
/// runner, it dials again at each `moved` (the next run has not taken the
/// sandbox yet).
async fn takes_next(node: &Node, spec: &SandboxSpec, made_by: &str, run: &str) -> (Ws, Value) {
    let dials = async {
        loop {
            let mut ws = dial(node.gateway(), &runner_token_of(spec)).await.unwrap();
            hello_ops(&mut ws, made_by, 1, &["ready"]).await;
            while let Some(f) = recv(&mut ws).await {
                match f["type"].as_str().unwrap() {
                    "next" => {
                        assert_eq!(f["run"], run);
                        return (ws, f);
                    }
                    "moved" => break,
                    "welcome" | "ack" | "ping" => {}
                    _ => panic!("before the next: {f}, {:#?}", get_run(node, run).await),
                }
            }
        }
    };
    tokio::time::timeout(GUARD, dials).await.expect("a next")
}

async fn ready(ws: &mut Ws, seq: u64, run: &str, error: Option<&str>) {
    let up = Up::Ready {
        seq,
        run: run.into(),
        head: None,
        error: error.map(String::from),
    };
    send(ws, &up).await;
}

/// A model call over the runner's connection: the status of the answer.
async fn model_call(ws: &mut Ws, call: &str) -> u64 {
    let body = json!({"model": "echo", "messages": [{"role": "user", "content": "hi"}]});
    let up = Up::ModelCall {
        call: call.into(),
        path: "chat/completions".into(),
        query: None,
        headers: Default::default(),
        body: data_encoding::BASE64.encode(body.to_string().as_bytes()),
    };
    send(ws, &up).await;
    loop {
        let f = until_frame(ws, "model_head", &mut Vec::new()).await;
        if f["call"] == call {
            return f["status"].as_u64().unwrap();
        }
    }
}

/// Waits until the sandbox and its record are gone.
async fn gone(w: &World, node: &Node, name: &str, thread: &str) {
    until("end of the kept sandbox", move || async move {
        !w.group.fake.names().iter().any(|n| n == name)
            && !records(node, thread).await.iter().any(|k| k.id == name)
    })
    .await;
}

async fn called(w: &World, call: String) {
    let c = &call;
    until(&call, move || async move { w.group.called(c) }).await;
}

/// Waits until `node` has `n` suspended sandboxes and no warm one.
async fn suspended(node: &Node, n: usize) {
    until("suspended sandbox", move || async move {
        node.app().sandboxes.keeper.count() == (0, n)
    })
    .await;
}

fn world(max: u32, shared: bool) -> (World, mpsc::UnboundedReceiver<SandboxSpec>) {
    world_that(max, shared, true)
}

/// As [`world`], with a group that can suspend or not.
fn world_that(
    max: u32,
    shared: bool,
    suspend: bool,
) -> (World, mpsc::UnboundedReceiver<SandboxSpec>) {
    let kind = SandboxKind::Host;
    let caps = Capabilities {
        kinds: vec![kind],
        images: vec!["ether-sandbox:fake".into()],
        max_sandboxes: max,
        shared,
        needs_keepalive: false,
        suspend,
        snapshot: false,
        exec: true,
        set_egress: true,
        stage_file: true,
        transform_on_upgrade: true,
    };
    World::new(FakeGroup::with_caps(kind, caps))
}

#[tokio::test(flavor = "multi_thread")]
async fn a_follow_up_goes_to_the_warm_sandbox_with_its_own_rights() {
    let (w, mut creates) = world(4, true);
    let a = w.start("node-a", Roles::BOTH).await;
    let clock = Clock::on(&a);
    let (p, spec, mut ws, k) = first_turn(&a, &mut creates, "run-warm").await;
    assert_eq!(k.warm_until - k.idle, 15 * MIN, "the default");
    assert_eq!(k.until - k.warm_until, 48 * HOUR, "the default");
    // The checkpoint is saved: it is the state.
    assert_eq!(session(&a, &p.run).await.as_deref(), Some(S3));

    // Idle, and still connected: the run's token is dead, so what the agent
    // left in the sandbox reaches no model.
    assert_eq!(model_call(&mut ws, "m-idle").await, 401);

    // Near the end of the window: the same sandbox, no create, no stage.
    clock.pass(14 * MIN);
    let p2 = follow_up(&a, &p, "And a title").await;
    let mut log = Vec::new();
    until_frame(&mut ws, "moved", &mut log).await;
    let (mut ws2, next) = takes_next(&a, &spec, &p.run, &p2.run).await;
    assert_eq!(next["stage"]["restore"], Value::Null, "nothing is lost");
    ready(&mut ws2, 4, &p2.run, None).await;
    let turn = until_frame(&mut ws2, "turn", &mut log).await;
    assert!(
        turn["text"].as_str().unwrap().contains("And a title"),
        "{turn}"
    );
    // The new run's own token, over the new connection.
    assert_eq!(model_call(&mut ws2, "m-next").await, 200);
    play(&mut ws2, 5, S4).await;

    let k2 = idle(&a, &p2).await;
    let r = get_run(&a, &p2.run).await.unwrap();
    assert_eq!((r.runner_sandbox.as_str(), r.runner_ack), (&*spec.name, 7));
    assert_eq!(
        steps(&a, &p2.run).await[0].3,
        "Continued in the same sandbox on node-a"
    );
    assert_eq!(session(&a, &p2.run).await.as_deref(), Some(S4));
    assert_eq!(agent_messages(&a, &p.thread).await, [DONE, DONE]);
    assert_eq!(w.group.fake.creates(), 1);
    // The window starts again, and the token of the second run is dead too.
    assert_eq!((&k2.id, &k2.origin), (&k.id, &p.run));
    assert_eq!(k2.warm_until - k2.idle, 15 * MIN);
    assert!(k2.idle >= k.idle + 14 * MIN);
    assert_eq!(model_call(&mut ws2, "m-idle").await, 401);
    a.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_suspended_sandbox_is_resumed_and_ends_after_its_window() {
    let (w, mut creates) = world(4, true);
    let a = w.start("node-a", Roles::BOTH).await;
    let clock = Clock::on(&a);
    let (p, spec, ws, _) = first_turn(&a, &mut creates, "run-susp").await;

    clock.pass(15 * MIN);
    called(&w, format!("stop {}", spec.name)).await;
    suspended(&a, 1).await;
    drop(ws);
    clock.pass(47 * HOUR);
    let p2 = follow_up(&a, &p, "Go on").await;
    called(&w, format!("resume {}", spec.name)).await;
    let (mut ws, _) = takes_next(&a, &spec, &p.run, &p2.run).await;
    ready(&mut ws, 4, &p2.run, None).await;
    until_frame(&mut ws, "turn", &mut Vec::new()).await;
    play(&mut ws, 5, S4).await;
    assert_eq!(idle(&a, &p2).await.id, spec.name);
    assert_eq!(w.group.fake.creates(), 1);

    // Nobody comes back: suspended again, then deleted.
    clock.pass(15 * MIN);
    suspended(&a, 1).await;
    clock.pass(48 * HOUR);
    gone(&w, &a, &spec.name, &p.thread).await;
    assert_eq!(a.app().sandboxes.keeper.count(), (0, 0));
    a.stop().await;
}

/// The follow-up `p2` runs in a new sandbox, from the checkpoint: the
/// session is there, and the agent hears what is gone.
async fn starts_anew(
    a: &Node,
    creates: &mut mpsc::UnboundedReceiver<SandboxSpec>,
    old: &SandboxSpec,
    p2: &Posted,
) -> Ws {
    let spec = next_create(creates).await;
    assert_ne!(spec.name, old.name);
    let (ws, stage) = whole_turn(a, &spec, &p2.run, S5).await;
    assert_eq!(stage["session"]["data"], S3);
    let note = stage["restore"].as_str().expect("a restore note");
    assert!(
        note.contains("tools and packages that you installed"),
        "{note}"
    );
    let r = done_on(a, &p2.run, &p2.thread).await;
    assert_eq!(r.state, RunState::Done);
    assert_eq!((r.lease_epoch, r.retries), (1, 0), "no failed try counts");
    assert_eq!(r.runner_sandbox, spec.name);
    ws
}

#[tokio::test(flavor = "multi_thread")]
async fn a_kept_sandbox_that_is_gone_gives_a_new_one_from_the_checkpoint() {
    let (w, mut creates) = world(4, true);
    let a = w.start("node-a", Roles::BOTH).await;
    let (p, spec, _ws, _) = first_turn(&a, &mut creates, "run-kept-gone").await;
    let sb = SandboxRef {
        name: spec.name.clone(),
        kind: SandboxKind::Host,
    };
    w.group.fake.destroy(&sb).await.unwrap();
    let p2 = follow_up(&a, &p, "Go on").await;
    let _ws2 = starts_anew(&a, &mut creates, &spec, &p2).await;
    gone(&w, &a, &spec.name, &p.thread).await;
    a.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_kept_sandbox_that_does_not_resume_gives_a_new_one() {
    let (w, mut creates) = world(4, true);
    let a = w.start("node-a", Roles::BOTH).await;
    let clock = Clock::on(&a);
    let (p, spec, _ws, _) = first_turn(&a, &mut creates, "run-stuck").await;
    clock.pass(15 * MIN);
    called(&w, format!("stop {}", spec.name)).await;
    w.group.no_resume.store(true, Ordering::SeqCst);
    let p2 = follow_up(&a, &p, "Go on").await;
    let _ws2 = starts_anew(&a, &mut creates, &spec, &p2).await;
    gone(&w, &a, &spec.name, &p.thread).await;
    a.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_work_folder_that_cannot_be_brought_up_to_date_gives_a_new_sandbox() {
    let (w, mut creates) = world(4, true);
    let a = w.start("node-a", Roles::BOTH).await;
    let (p, spec, _ws, _) = first_turn(&a, &mut creates, "run-dirty").await;
    let p2 = follow_up(&a, &p, "Go on").await;
    let (mut ws, _) = takes_next(&a, &spec, &p.run, &p2.run).await;
    ready(&mut ws, 4, &p2.run, Some("the branch moved")).await;
    let _ws2 = starts_anew(&a, &mut creates, &spec, &p2).await;
    gone(&w, &a, &spec.name, &p.thread).await;
    a.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_kept_sandbox_never_serves_another_person() {
    let (w, mut creates) = world(4, true);
    let a = w.start("node-a", Roles::BOTH).await;
    let (p, spec, _ws, _) = first_turn(&a, &mut creates, "run-of-ana").await;
    // Another person writes in the same thread: the run acts for them.
    let bob: Person = serde_json::from_value(json!({
        "id": "p-bob", "name": "Bob", "email": null, "owner": false,
        "space": SPACE, "created": 1
    }))
    .unwrap();
    a.app().spaces.put(DEPLOYMENT, &bob).await.unwrap();
    let r = ether_runs::start_run(a.app(), &bob, SPACE, &p.thread, None, None)
        .await
        .unwrap();
    let person = "p-bob".to_string();
    assert_eq!(r.acts_as, ActsAs::Owner { person });
    let s2 = next_create(&mut creates).await;
    assert_ne!(s2.name, spec.name);
    gone(&w, &a, &spec.name, &p.thread).await;
    a.stop().await;
}

/// The end of a turn from frame `seq` on, with the step files of `manifest`.
async fn play_files(ws: &mut Ws, seq: u64, session: &str, manifest: &str) {
    let files = Some(vec![manifest.to_string()]);
    send(ws, &ckpt_with(seq, session, CkptReason::Message, files)).await;
    send(ws, &message(seq + 1, DONE, "stop")).await;
    let end = Up::Settled {
        seq: seq + 2,
        aborted: false,
        steers: None,
    };
    send(ws, &end).await;
}

/// The step files of a thread go on with its kept sandbox: what the newest
/// step names stays in the store across two runs, an idle sandbox reaches
/// none of it, and a sealed piece does not open for another person's run.
#[tokio::test(flavor = "multi_thread")]
async fn step_files_go_on_with_a_kept_sandbox_but_not_to_another_person() {
    let (mut w, mut creates) = world(4, true);
    w.key = a_key();
    let a = w.start("node-a", Roles::BOTH).await;
    probed(&a).await;
    let p = post_run(&a, "run-files-kept").await;
    let spec = next_create(&mut creates).await;
    let mut ws = dial(a.gateway(), &runner_token_of(&spec)).await.unwrap();
    hello_ops(&mut ws, &p.run, 1, &["ready"]).await;
    until_frame(&mut ws, "turn", &mut Vec::new()).await;
    let plain = put(&mut ws, b"ignored", false).await.unwrap();
    let secret = put(&mut ws, b"TOKEN=s3cret", true).await.unwrap();
    let m1 = put(&mut ws, &manifest(&[&plain, &secret]), false)
        .await
        .unwrap();
    play_files(&mut ws, 1, S3, &m1).await;
    idle(&a, &p).await;

    // Idle: what the agent left there stores nothing and reads nothing.
    assert_eq!(put(&mut ws, b"late", false).await, Err("store".into()));
    assert_eq!(get(&mut ws, &m1).await, Err("missing".into()));
    assert_eq!(get(&mut ws, &secret).await, Err("missing".into()));
    has_pieces(&a, &p.thread, &[&plain, &secret, &m1]).await;

    // The next run names the same manifest, and all of it is still there.
    let p2 = follow_up(&a, &p, "Go on").await;
    let (mut ws2, next) = takes_next(&a, &spec, &p.run, &p2.run).await;
    assert_eq!(next["stage"]["files"]["manifest"], json!([m1]));
    ready(&mut ws2, 4, &p2.run, None).await;
    until_frame(&mut ws2, "turn", &mut Vec::new()).await;
    assert_eq!(get(&mut ws2, &secret).await.unwrap(), b"TOKEN=s3cret");
    // It sends one new file, and names the secret as it was. The piece of
    // an upload that failed is named by no step.
    let new = put(&mut ws2, b"new", false).await.unwrap();
    let orphan = put(&mut ws2, b"no step names it", false).await.unwrap();
    let m2 = put(&mut ws2, &manifest(&[&new, &secret]), false)
        .await
        .unwrap();
    play_files(&mut ws2, 5, S4, &m2).await;
    idle(&a, &p2).await;
    has_pieces(&a, &p.thread, &[&secret, &new, &m2, &orphan]).await;

    // Another person writes: a new sandbox, after a sweep that keeps all
    // that the newest step names. The secret does not open for them.
    let bob: Person = serde_json::from_value(json!({
        "id": "p-bob", "name": "Bob", "email": null, "owner": false,
        "space": SPACE, "created": 1
    }))
    .unwrap();
    a.app().spaces.put(DEPLOYMENT, &bob).await.unwrap();
    let r = ether_runs::start_run(a.app(), &bob, SPACE, &p.thread, None, None)
        .await
        .unwrap();
    let s2 = next_create(&mut creates).await;
    assert_ne!(s2.name, spec.name);
    has_pieces(&a, &p.thread, &[&secret, &new, &m2]).await;
    let mut ws3 = dial(a.gateway(), &runner_token_of(&s2)).await.unwrap();
    hello_ops(&mut ws3, &r.id, 1, &["ready"]).await;
    let stage = until_frame(&mut ws3, "stage", &mut Vec::new()).await;
    assert_eq!(stage["files"]["manifest"], json!([m2]));
    assert_eq!(get(&mut ws3, &new).await.unwrap(), b"new");
    assert_eq!(get(&mut ws3, &secret).await, Err("sealed".into()));
    a.abort().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_kept_sandbox_serves_only_its_thread_and_its_fingerprint() {
    let (w, mut creates) = world(4, true);
    let a = w.start("node-a", Roles::BOTH).await;
    let (p, spec, _ws, k) = first_turn(&a, &mut creates, "run-print").await;
    let app = a.app().clone();
    let keeper = app.sandboxes.keeper.clone();
    // Not for another thread, whatever its fingerprint.
    let other = keeper
        .pick(&app.sandboxes, SPACE, "th-other", "run-x", &k.print, None)
        .await;
    assert!(other.is_none());
    assert_eq!(records(&a, &p.thread).await.len(), 1);
    // The same thread, but its run would make another sandbox.
    let changed = keeper
        .pick(&app.sandboxes, SPACE, &p.thread, "run-x", "other", None)
        .await;
    assert!(changed.is_none());
    gone(&w, &a, &spec.name, &p.thread).await;
    a.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_never_waits_for_an_idle_sandbox() {
    // One slot, and the warm sandbox of the first thread has it.
    let (w, mut creates) = world(4, true);
    let a = w
        .start_with("node-a", Roles::BOTH, |c| c.sandbox_kept_max = Some(1))
        .await;
    let (p, one, _ws, _) = first_turn(&a, &mut creates, "run-one").await;
    assert_eq!(a.app().sandboxes.keeper.count(), (1, 0));
    // Another thread's run starts, in its own sandbox; the idle one is
    // suspended early and takes no slot then.
    let q = other_thread(&a, &p, "run-two").await;
    let two = next_create(&mut creates).await;
    assert_ne!(two.name, one.name);
    called(&w, format!("stop {}", one.name)).await;
    let (_ws2, _) = whole_turn(&a, &two, &q.run, S3).await;
    idle(&a, &q).await;

    // The cap of suspended ones is 1: the third run suspends the second
    // thread's, and the first thread's, idle longest, goes.
    let r = other_thread(&a, &p, "run-three").await;
    let three = next_create(&mut creates).await;
    gone(&w, &a, &one.name, &p.thread).await;
    called(&w, format!("stop {}", two.name)).await;
    assert!(w.group.fake.names().contains(&two.name));
    let (_ws3, _) = whole_turn(&a, &three, &r.run, S3).await;
    done_on(&a, &r.run, &r.thread).await;
    a.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_full_group_gives_up_the_sandbox_that_is_idle_longest() {
    let (w, mut creates) = world(2, true);
    let a = w.start("node-a", Roles::BOTH).await;
    let (p, one, _ws, _) = first_turn(&a, &mut creates, "run-full-one").await;
    let q = other_thread(&a, &p, "run-full-two").await;
    let two = next_create(&mut creates).await;
    let (_ws2, _) = whole_turn(&a, &two, &q.run, S3).await;
    idle(&a, &q).await;
    // Two of two: the group answers the third create with its quota.
    let r = other_thread(&a, &p, "run-full-three").await;
    let three = next_create(&mut creates).await;
    gone(&w, &a, &one.name, &p.thread).await;
    let mut names = w.group.fake.names();
    names.sort();
    let mut want = vec![two.name.clone(), three.name.clone()];
    want.sort();
    assert_eq!(names, want);
    let (_ws3, _) = whole_turn(&a, &three, &r.run, S3).await;
    assert_eq!(done_on(&a, &r.run, &r.thread).await.retries, 0);
    a.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn with_both_windows_off_a_sandbox_ends_with_its_run() {
    let (w, mut creates) = world(4, true);
    let a = w
        .start_with("node-a", Roles::BOTH, |c| {
            c.sandbox_warm_ms = 0;
            c.sandbox_keep_ms = 0;
        })
        .await;
    probed(&a).await;
    let p = post_run(&a, "run-off").await;
    let spec = next_create(&mut creates).await;
    let (mut ws, _) = whole_turn(&a, &spec, &p.run, S3).await;
    until_frame(&mut ws, "stop", &mut Vec::new()).await;
    done_on(&a, &p.run, &p.thread).await;
    assert_eq!(w.group.fake.names(), Vec::<String>::new());
    assert_eq!(records(&a, &p.thread).await.len(), 0);
    a.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn with_no_warm_window_a_sandbox_is_suspended_at_once() {
    let (w, mut creates) = world(4, true);
    let a = w
        .start_with("node-a", Roles::BOTH, |c| c.sandbox_warm_ms = 0)
        .await;
    let (_p, spec, _ws, _) = first_turn(&a, &mut creates, "run-cold").await;
    called(&w, format!("stop {}", spec.name)).await;
    a.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn with_no_suspended_window_a_sandbox_ends_with_the_warm_one() {
    let (w, mut creates) = world(4, true);
    let a = w
        .start_with("node-a", Roles::BOTH, |c| c.sandbox_keep_ms = 0)
        .await;
    let clock = Clock::on(&a);
    let (p, spec, _ws, k) = first_turn(&a, &mut creates, "run-short").await;
    assert_eq!(k.until, k.warm_until);
    clock.pass(15 * MIN);
    gone(&w, &a, &spec.name, &p.thread).await;
    assert!(!w.group.called(&format!("stop {}", spec.name)));
    a.stop().await;
}

/// Microsandbox: a paused sandbox keeps its memory, so none is suspended.
#[tokio::test(flavor = "multi_thread")]
async fn a_group_that_cannot_suspend_deletes_an_idle_sandbox() {
    let (w, mut creates) = world_that(4, true, false);
    let a = w.start_with("node-a", Roles::BOTH, |c| c.slots = 1).await;
    let clock = Clock::on(&a);
    let (p, old, _ws, k) = first_turn(&a, &mut creates, "run-full").await;
    assert_eq!(k.until, k.warm_until, "only the warm window");

    // A run needs the slot: the idle one is gone before the new one starts.
    let p2 = other_thread(&a, &p, "run-next").await;
    let spec = next_create(&mut creates).await;
    assert!(!w.group.fake.names().contains(&old.name));
    assert_eq!(records(&a, &p.thread).await.len(), 0);

    // With no run, it goes at the end of the warm window.
    let (_ws2, _) = whole_turn(&a, &spec, &p2.run, S3).await;
    idle(&a, &p2).await;
    clock.pass(15 * MIN);
    gone(&w, &a, &spec.name, &p2.thread).await;
    for s in [&old, &spec] {
        assert!(!w.group.called(&format!("stop {}", s.name)));
    }
    a.stop().await;
}

/// The thread goes on at node B in the sandbox that node A left idle.
async fn goes_on_at(w: &World, b: &Node, p: &Posted, spec: &SandboxSpec) {
    let (id, name) = (b.app().node_id.as_str(), spec.name.as_str());
    until("sandbox kept by node B", move || async move {
        b.app()
            .spaces
            .every::<KeptSandbox>(SPACE, Some(&p.thread))
            .await
            .is_ok_and(|v| {
                v.iter()
                    .any(|k| k.id == name && k.node == id && k.run.is_none())
            })
    })
    .await;
    key_ready(b).await;
    let p2 = follow_up(b, p, "Go on").await;
    let (mut ws, _) = takes_next(b, spec, &p.run, &p2.run).await;
    ready(&mut ws, 4, &p2.run, None).await;
    until_frame(&mut ws, "turn", &mut Vec::new()).await;
    play(&mut ws, 5, S4).await;
    idle(b, &p2).await;
    assert_eq!(w.group.fake.creates(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_dead_nodes_idle_sandbox_goes_on_at_the_next_gateway() {
    let (w, mut creates) = world(4, true);
    let a = w.start("node-a", Roles::BOTH).await;
    let (p, spec, ws, _) = first_turn(&a, &mut creates, "run-crash").await;
    let b = w.start("node-b", Roles::BOTH).await;
    probed(&b).await;
    shipped(&a, DEPLOYMENT).await;
    shipped(&a, SPACE).await;
    a.abort().await;
    drop(ws);
    let clock = Clock::on(&b);
    // Longer than a node record is live, shorter than the warm window.
    clock.pass(11 * MIN);
    goes_on_at(&w, &b, &p, &spec).await;
    // Its end is not forgotten either: nothing stays in the group.
    clock.pass(15 * MIN);
    suspended(&b, 1).await;
    clock.pass(48 * HOUR);
    gone(&w, &b, &spec.name, &p.thread).await;
    b.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_node_that_stops_hands_its_idle_sandbox_over() {
    let (w, mut creates) = world(4, true);
    let a = w.start("node-a", Roles::BOTH).await;
    let (p, spec, mut ws, _) = first_turn(&a, &mut creates, "run-roll").await;
    let b = w.start("node-b", Roles::BOTH).await;
    probed(&b).await;
    a.stop().await;
    until_frame(&mut ws, "moved", &mut Vec::new()).await;
    goes_on_at(&w, &b, &p, &spec).await;
    b.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_machine_that_stops_deletes_its_own_idle_sandbox() {
    let (w, mut creates) = world(4, false);
    let a = w.start("node-a", Roles::BOTH).await;
    let n = &a;
    until("group probe", move || async move {
        n.app()
            .sandboxes
            .slots
            .board
            .mine()
            .is_some_and(|m| m.slots == 4)
    })
    .await;
    let p = post_run(&a, "run-local").await;
    let spec = next_create(&mut creates).await;
    let (_ws, _) = whole_turn(&a, &spec, &p.run, S3).await;
    idle(&a, &p).await;
    a.stop().await;
    assert_eq!(w.group.fake.names(), Vec::<String>::new());
}

async fn delete(app: &App, space: &str, kind: &str, id: &str) {
    let cmd = ether_data::model::Cmd::Delete {
        kind: kind.into(),
        id: id.into(),
    };
    app.spaces.write(space, cmd).await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_sandbox_goes_early_with_its_thread_project_or_access() {
    let (w, mut creates) = world(16, true);
    let a = w.start("node-a", Roles::BOTH).await;
    let (p, _spec, _ws, k) = first_turn(&a, &mut creates, "run-early").await;
    let app = a.app().clone();
    // The person is no owner here: access is membership.
    let mut person: Person = app
        .spaces
        .get(DEPLOYMENT, &k.person)
        .await
        .unwrap()
        .unwrap();
    person.owner = false;
    let project: Project = serde_json::from_value(json!({
        "id": "pr-1", "space": SPACE, "name": "Notes", "key": "NOT", "host": "github",
        "repo": "o/r", "default_branch": "main",
        "acts_as": {"kind": "agent", "agent": "ag-1"},
        "members": [person.id], "next_item": 1, "created": 1
    }))
    .unwrap();
    let agent: Agent = serde_json::from_value(json!({
        "id": "ag-1", "space": SPACE, "name": "Dev", "persona": "", "backend": "be",
        "model": "echo", "projects": ["pr-1"], "budget_cents": 0, "spent_cents": 0,
        "month": "2026-12", "stopped": false, "created": 1
    }))
    .unwrap();
    let mut th = thread(&a, &p.thread).await;
    th.id = "th-pr".into();
    th.project = Some(project.id.clone());
    for case in [
        "thread deleted",
        "project archived",
        "member removed",
        "agent stopped",
        "agent off the project",
        "person removed",
    ] {
        app.spaces.put(DEPLOYMENT, &person).await.unwrap();
        app.spaces.put(SPACE, &project).await.unwrap();
        app.spaces.put(SPACE, &agent).await.unwrap();
        app.spaces.put(SPACE, &th).await.unwrap();
        let mut r = k.clone();
        r.id = format!("ether-{}", case.replace(' ', "-"));
        r.thread = th.id.clone();
        r.project = Some(project.id.clone());
        r.agent = Some(agent.id.clone());
        r.node = String::new();
        let running = ether_sandbox::sandbox::SandboxState::Running;
        w.group.fake.insert(&r.id, BTreeMap::new(), running);
        app.spaces.put(SPACE, &r).await.unwrap();
        // With all in place this node takes it and it stays.
        app.sandboxes.keeper.check(&app.sandboxes).await.unwrap();
        app.sandboxes.keeper.check(&app.sandboxes).await.unwrap();
        let v = records(&a, &th.id).await;
        assert_eq!(v.len(), 1, "{case}");
        assert_eq!(v[0].node, app.node_id, "{case}");
        assert!(w.group.fake.names().contains(&r.id), "{case}");
        match case {
            "thread deleted" => delete(&app, SPACE, "thread", &th.id).await,
            "project archived" => {
                let mut p = project.clone();
                p.archived = Some(1);
                app.spaces.put(SPACE, &p).await.unwrap();
            }
            "member removed" => {
                let mut p = project.clone();
                p.members.clear();
                app.spaces.put(SPACE, &p).await.unwrap();
            }
            "agent stopped" => {
                let mut g = agent.clone();
                g.stopped = true;
                app.spaces.put(SPACE, &g).await.unwrap();
            }
            "agent off the project" => {
                let mut g = agent.clone();
                g.projects.clear();
                app.spaces.put(SPACE, &g).await.unwrap();
            }
            _ => delete(&app, DEPLOYMENT, "person", &person.id).await,
        }
        app.sandboxes.keeper.check(&app.sandboxes).await.unwrap();
        gone(&w, &a, &r.id, &th.id).await;
    }
    a.stop().await;
}

const DEAD: &str = "no live run has this sandbox's egress key";

/// A node whose sandboxes on ACA have an egress key.
fn with_egress_key(c: &mut NodeConfig) {
    let group = "/subscriptions/s/resourceGroups/g/providers/Microsoft.App/sandboxGroups/x";
    c.sandbox = SandboxKind::Aca;
    // Only the run's own rights count here, and no call leaves.
    c.egress.github = ether_egress::settings::github::PublicGithub::Off;
    c.aca = Some(
        serde_json::from_value(json!({
            "group": group, "region": "centralus", "vnet_connection": "v",
            "image": "disk:d1", "node_url": "http://10.0.0.4:8090",
            "egress_gateway": "https://gateway.example",
        }))
        .unwrap(),
    );
}

/// The answer of the node's egress gateway to a Git call with the egress
/// key `key`, as the group's proxy sends it.
async fn egress_call(a: &Node, key: &ether_sandbox::sandbox::Secret) -> String {
    reqwest::Client::new()
        .get(format!(
            "http://{}/o/r.git/info/refs?service=git-upload-pack",
            a.gateway()
        ))
        .header("x-ether-egress", key.expose())
        .header("x-ether-host", "github.com")
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn each_run_has_its_own_egress_key_and_an_idle_sandbox_none_that_works() {
    let (w, mut creates) = World::new(shared_group(SandboxKind::Aca));
    let a = w.start_with("node-a", Roles::BOTH, with_egress_key).await;
    probed(&a).await;
    let p = post_run(&a, "run-key").await;
    let spec = next_create(&mut creates).await;
    let first = spec.egress.key.clone().expect("an egress key");
    let mut ws = dial(a.gateway(), &runner_token_of(&spec)).await.unwrap();
    hello_ops(&mut ws, &p.run, 1, &["ready"]).await;
    let mut log = Vec::new();
    until_frame(&mut ws, "turn", &mut log).await;
    // The run's key is known: the call gets to the run's rights (this run
    // has no repository).
    let t = egress_call(&a, &first).await;
    assert!(t.contains("no Git route"), "{t}");
    play(&mut ws, 1, S3).await;
    idle(&a, &p).await;

    // Idle: the old key is dead, and the one that the sandbox has now is
    // nobody's yet.
    called(&w, format!("set_egress {}", spec.name)).await;
    let policy = w.group.policies.lock().unwrap()[&spec.name].clone();
    let second = policy.key.clone().expect("a new egress key");
    assert_ne!(first.expose(), second.expose());
    for k in [&first, &second] {
        let t = egress_call(&a, k).await;
        assert!(t.contains(DEAD), "{t}");
    }
    // Only the key changed.
    let mut same = policy.clone();
    same.key = spec.egress.key.clone();
    assert_eq!(same, spec.egress);

    // And there is no Docker.
    let docker = || async {
        let mut req = format!("ws://{}/docker", a.gateway())
            .into_client_request()
            .unwrap();
        let bearer = format!("Bearer {}", runner_token_of(&spec));
        req.headers_mut()
            .insert("authorization", bearer.parse().unwrap());
        tokio_tungstenite::connect_async(req).await.map(drop)
    };
    let e = docker().await.expect_err("no run is live").to_string();
    assert!(e.contains("409"), "{e}");

    // The next run gets the second key; the first stays dead.
    let p2 = follow_up(&a, &p, "Go on").await;
    let (mut ws2, _) = takes_next(&a, &spec, &p.run, &p2.run).await;
    ready(&mut ws2, 4, &p2.run, None).await;
    until_frame(&mut ws2, "turn", &mut log).await;
    let t = egress_call(&a, &second).await;
    assert!(t.contains("no Git route"), "{t}");
    let t = egress_call(&a, &first).await;
    assert!(t.contains(DEAD), "{t}");

    // Docker works for the next run too: its first use makes the services
    // VM, next to the kept sandbox.
    tokio::select! {
        r = docker() => panic!("nobody plays the services VM: {r:?}"),
        vm = next_create(&mut creates) => {
            assert_eq!(vm.name, format!("{}-svc", spec.name));
        }
    }
    a.stop().await;
}
