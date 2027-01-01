//! The sandbox that starts when a person begins to type (design,
//! docs/design/remote-runner.md, section 15): it has no rights before the
//! message, at most one waits for a person, and a run goes first.

use super::*;

/// Someone who may start runs on the node, in the space of the tests.
struct Writer {
    cookie: String,
    person: Person,
    backend: String,
}

async fn a_writer(node: &Node) -> Writer {
    probed(node).await;
    let (cookie, mut person, be) = an_owner(node).await;
    person.space = SPACE.into();
    let s = &node.app().spaces;
    s.put(DEPLOYMENT, &person).await.unwrap();
    node.sync_people().await.unwrap();
    assert!(s.leads(SPACE));
    Writer {
        cookie,
        person,
        backend: be["id"].as_str().unwrap().into(),
    }
}

async fn api(node: &Node, w: &Writer, path: &str, body: Value) -> (StatusCode, Value) {
    let r = reqwest::Client::new()
        .post(format!("http://{}/api/v1{path}", node.http()))
        .header("cookie", &w.cookie)
        .json(&body)
        .send()
        .await
        .unwrap();
    let status = r.status();
    (status, r.json().await.unwrap_or_default())
}

/// The web app says that `w` writes.
async fn types(node: &Node, w: &Writer, body: Value) {
    let (status, v) = api(node, w, "/typing", body).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{v}");
}

/// The first message of a new chat.
async fn sends(node: &Node, w: &Writer, body: Value) -> Posted {
    let (status, v) = api(node, w, "/threads", body).await;
    assert_eq!(status, StatusCode::OK, "{v}");
    Posted {
        run: v["run"]["id"].as_str().unwrap().into(),
        thread: v["thread"]["id"].as_str().unwrap().into(),
        cookie: w.cookie.clone(),
    }
}

/// The one sandbox that waits, by its record.
async fn waits(node: &Node) -> KeptSandbox {
    let mut v = records(node, "").await;
    assert_eq!(v.len(), 1, "{v:#?}");
    v.remove(0)
}

/// Its runner, connected before a message.
async fn connected(node: &Node, spec: &SandboxSpec, k: &KeptSandbox) -> Ws {
    assert_eq!(k.id, spec.name);
    let mut ws = dial(node.gateway(), &runner_token_of(spec)).await.unwrap();
    hello_ops(&mut ws, &k.origin, 1, &["ready"]).await;
    until_frame(&mut ws, "welcome", &mut Vec::new()).await;
    ws
}

/// The runner of the waiting sandbox gets the first run of `p`.
async fn takes_first(node: &Node, spec: &SandboxSpec, k: &KeptSandbox) -> (Ws, Value) {
    let dials = async {
        loop {
            let mut ws = connected(node, spec, k).await;
            while let Some(f) = recv(&mut ws).await {
                match f["type"].as_str().unwrap() {
                    "stage" => return (ws, f),
                    "moved" => break,
                    "ack" | "ping" => {}
                    _ => panic!("before the stage: {f}"),
                }
            }
        }
    };
    tokio::time::timeout(GUARD, dials).await.expect("a stage")
}

/// The status of a Git call over the runner's connection.
async fn git_call(ws: &mut Ws) -> u64 {
    let calls = [
        json!({"type": "git_call", "call": "g1", "method": "GET",
            "path": "github.com/o/r.git/info/refs", "query": "service=git-upload-pack",
            "headers": {}}),
        json!({"type": "git_end", "call": "g1"}),
    ];
    for c in calls {
        ws.send(Message::Text(c.to_string().into())).await.unwrap();
    }
    let f = until_frame(ws, "model_head", &mut Vec::new()).await;
    f["status"].as_u64().unwrap()
}

fn put_agent_project(w: &Writer, id: &str, members: &[&str]) -> (Project, Agent) {
    let project = serde_json::from_value(json!({
        "id": id, "space": SPACE, "name": "Notes", "key": "NOT", "host": "github",
        "repo": "o/r", "default_branch": "main",
        "acts_as": {"kind": "agent", "agent": "ag-1"},
        "members": members, "next_item": 1, "created": 1
    }));
    let agent = serde_json::from_value(json!({
        "id": "ag-1", "space": SPACE, "name": "Dev", "persona": "", "backend": w.backend,
        "model": "echo", "projects": [id], "budget_cents": 1000, "spent_cents": 0,
        "month": "2026-12", "stopped": false, "created": 1
    }));
    (project.unwrap(), agent.unwrap())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_waiting_sandbox_has_no_rights_until_the_message_is_sent() {
    let (mut w, mut creates) = world(4, true);
    w.key = a_key();
    let a = w.start("node-a", Roles::BOTH).await;
    let ana = a_writer(&a).await;
    types(&a, &ana, json!({})).await;
    let spec = next_create(&mut creates).await;
    let k = waits(&a).await;
    assert_eq!((k.run.as_deref(), &k.person), (None, &ana.person.id));
    assert_eq!(k.until - k.born, 2 * MIN, "the default");

    // Connected, and it opens nothing: no model, no Git, no files. No run is
    // there that could have a token.
    let mut ws = connected(&a, &spec, &k).await;
    assert_eq!(model_call(&mut ws, "m-early").await, 403);
    assert_eq!(git_call(&mut ws).await, 403);
    assert_eq!(put(&mut ws, b"early", false).await, Err("store".into()));
    let all = a.app().spaces.first::<Run>(SPACE, None).await.unwrap();
    assert!(all.is_empty(), "{all:#?}");

    // The message: the same sandbox, with the rights of its run.
    let p = sends(&a, &ana, json!({"text": "Fix the title"})).await;
    let mut log = Vec::new();
    until_frame(&mut ws, "moved", &mut log).await;
    let (mut ws, stage) = takes_first(&a, &spec, &k).await;
    assert_eq!(stage["restore"], Value::Null);
    let turn = until_frame(&mut ws, "turn", &mut log).await;
    assert!(turn["text"].as_str().unwrap().contains("Fix the title"));
    assert_eq!(model_call(&mut ws, "m-run").await, 200);
    put(&mut ws, b"now", false).await.unwrap();
    play(&mut ws, 1, S3).await;

    // From now on it is the kept sandbox of the thread, as any other.
    let kept = idle(&a, &p).await;
    assert_eq!((&kept.id, &kept.origin), (&spec.name, &k.origin));
    assert!(records(&a, "").await.is_empty());
    assert_eq!(steps(&a, &p.run).await[0].3, "Set up on node-a");
    let p2 = follow_up(&a, &p, "Go on").await;
    let (mut ws, _) = takes_next(&a, &spec, &k.origin, &p2.run).await;
    ready(&mut ws, 4, &p2.run, None).await;
    until_frame(&mut ws, "turn", &mut log).await;
    play(&mut ws, 5, S4).await;
    assert_eq!(idle(&a, &p2).await.id, spec.name);
    assert_eq!(w.group.fake.creates(), 1);
    a.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_egress_key_of_a_waiting_sandbox_opens_nothing() {
    const DEAD: &str = "no live run has this sandbox's egress key";
    let (w, mut creates) = World::new(shared_group(SandboxKind::Aca));
    let a = start::aca_node(&w).await;
    let ana = a_writer(&a).await;
    types(&a, &ana, json!({})).await;
    let spec = next_create(&mut creates).await;
    let k = waits(&a).await;
    let key = spec.egress.key.clone().expect("an egress key");
    let t = egress_call(&a, &key).await;
    assert!(t.contains(DEAD), "{t}");

    sends(&a, &ana, json!({"text": "Fix the title"})).await;
    let (mut ws, _) = takes_first(&a, &spec, &k).await;
    until_frame(&mut ws, "turn", &mut Vec::new()).await;
    // The run's rights now: it has no repository.
    let t = egress_call(&a, &key).await;
    assert!(t.contains("no Git route"), "{t}");
    assert_eq!(w.group.fake.creates(), 1);
    a.abort().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_message_that_comes_first_waits_for_the_same_sandbox() {
    let (w, mut creates) = world(4, true);
    let a = w.start("node-a", Roles::BOTH).await;
    let ana = a_writer(&a).await;
    // The group has not made it yet, or just has: the run takes it anyway.
    types(&a, &ana, json!({})).await;
    let p = sends(&a, &ana, json!({"text": "Fix the title"})).await;
    let spec = next_create(&mut creates).await;
    let origin = runner_origin(&spec);
    let k = KeptSandbox {
        id: spec.name.clone(),
        origin,
        ..a_record(&ana)
    };
    let (mut ws, _) = takes_first(&a, &spec, &k).await;
    until_frame(&mut ws, "turn", &mut Vec::new()).await;
    play(&mut ws, 1, S3).await;
    assert_eq!(idle(&a, &p).await.id, spec.name);
    assert_eq!(w.group.fake.creates(), 1);
    a.stop().await;
}

/// The run that the runner of `spec` says.
fn runner_origin(spec: &SandboxSpec) -> String {
    spec.env["ETHER_RUNNER_RUN"].clone()
}

fn a_record(w: &Writer) -> KeptSandbox {
    serde_json::from_value(json!({
        "id": "", "space": SPACE, "thread": "", "person": w.person.id, "origin": "",
        "since": 1, "print": "", "node": "", "acked": 0, "warm_until": 0, "until": 0,
        "idle": 0, "born": 0, "ready": false, "version": 0
    }))
    .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_waiting_sandbox_goes_after_two_minutes() {
    let (w, mut creates) = world(4, true);
    let a = w.start("node-a", Roles::BOTH).await;
    let clock = Clock::on(&a);
    let ana = a_writer(&a).await;
    types(&a, &ana, json!({})).await;
    let spec = next_create(&mut creates).await;
    clock.pass(2 * MIN);
    gone(&w, &a, &spec.name, "").await;
    assert_eq!(a.app().sandboxes.keeper.count(), (0, 0));
    // The next key starts another one.
    types(&a, &ana, json!({})).await;
    assert_ne!(next_create(&mut creates).await.name, spec.name);
    a.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn with_the_wait_off_nothing_starts() {
    let (w, _creates) = world(4, true);
    let a = w
        .start_with("node-a", Roles::BOTH, |c| c.sandbox_typing_ms = 0)
        .await;
    let ana = a_writer(&a).await;
    types(&a, &ana, json!({})).await;
    assert_eq!(a.app().sandboxes.keeper.count(), (0, 0));
    a.stop().await;
}

/// A node that waits to update, or that does no runs, starts nothing new.
#[tokio::test(flavor = "multi_thread")]
async fn no_sandbox_waits_on_a_node_that_updates_or_does_no_runs() {
    let (w, _creates) = World::new(shared_group(SandboxKind::Microsandbox));
    let a = w.start("node-a", Roles::BOTH).await;
    probed(&a).await;
    let app = a.app();
    let keeper = &app.sandboxes.keeper;
    let may = |gateway, draining| {
        let does = ether_run_sandboxes::Does {
            gateway,
            control: true,
        };
        keeper.may_wait(&ether_run_sandboxes::RunSandboxes::new(
            app.core.clone(),
            app.sandboxes.slots.clone(),
            keeper.clone(),
            app.runner_link.clone(),
            app.wake_runs.clone(),
            does,
            move || draining,
        ))
    };
    assert!(may(true, false));
    assert!(!may(true, true));
    assert!(!may(false, false));
    a.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn one_sandbox_waits_for_a_person_and_another_shape_replaces_it() {
    let (w, mut creates) = world(4, true);
    let a = w.start_with("node-a", Roles::BOTH, |c| c.slots = 3).await;
    let ana = a_writer(&a).await;
    let (project, agent) = put_agent_project(&ana, "pr-1", &[&ana.person.id]);
    let app = a.app().clone();
    app.spaces.put(SPACE, &project).await.unwrap();
    app.spaces.put(SPACE, &agent).await.unwrap();
    types(&a, &ana, json!({})).await;
    types(&a, &ana, json!({})).await;
    let one = next_create(&mut creates).await;
    assert_eq!(app.sandboxes.keeper.count(), (1, 0));
    // Now the message goes to a project.
    types(&a, &ana, json!({"project": "pr-1"})).await;
    let two = next_create(&mut creates).await;
    gone(&w, &a, &one.name, "").await;
    let k = waits(&a).await;
    assert_eq!((&k.id, k.project.as_deref()), (&two.name, Some("pr-1")));

    // And then the person sends it somewhere else: a new sandbox, as always.
    let p = sends(&a, &ana, json!({"text": "Fix the title"})).await;
    let three = next_create(&mut creates).await;
    gone(&w, &a, &two.name, "").await;
    let (_ws, _) = whole_turn(&a, &three, &p.run, S3).await;
    assert_eq!(idle(&a, &p).await.id, three.name);
    assert_eq!(w.group.fake.creates(), 3);
    a.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_takes_the_slot_of_a_waiting_sandbox() {
    // One slot, and room for one sandbox in the group.
    let (w, mut creates) = world(1, true);
    let a = w.start("node-a", Roles::BOTH).await;
    let ana = a_writer(&a).await;
    types(&a, &ana, json!({})).await;
    let one = next_create(&mut creates).await;
    let bob: Person = serde_json::from_value(json!({
        "id": "p-bob", "name": "Bob", "email": null, "owner": false,
        "space": SPACE, "created": 1
    }))
    .unwrap();
    let s = &a.app().spaces;
    s.put(DEPLOYMENT, &bob).await.unwrap();
    let t = Thread {
        id: "th-bob".into(),
        created_by: bob.id.clone(),
        ..a_thread()
    };
    s.put(SPACE, &t).await.unwrap();
    let r = ether_runs::start_run(a.app(), &bob, SPACE, &t.id, None, None)
        .await
        .unwrap();
    // It does not wait for the two minutes, and it does not get Ana's.
    let two = next_create(&mut creates).await;
    assert_ne!(two.name, one.name);
    gone(&w, &a, &one.name, "").await;
    let (_ws, _) = whole_turn(&a, &two, &r.id, S3).await;
    let r = done_on(&a, &r.id, &t.id).await;
    assert_eq!((r.state, r.retries), (RunState::Done, 0));

    // Bob's warm sandbox has the slot: Ana does not take it.
    let n = w.group.fake.creates();
    types(&a, &ana, json!({})).await;
    assert_eq!(a.app().sandboxes.keeper.count(), (1, 0));
    assert!(records(&a, "").await.is_empty());
    assert_eq!(w.group.fake.creates(), n);
    a.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn typing_takes_the_slot_of_the_persons_own_idle_sandbox() {
    let (w, mut creates) = world(4, true);
    let a = w.start_with("node-a", Roles::BOTH, |c| c.slots = 2).await;
    let clock = Clock::on(&a);
    let ana = a_writer(&a).await;
    // Two threads of Ana, both warm: no slot is free.
    let p = sends(&a, &ana, json!({"text": "Fix the title"})).await;
    let one = next_create(&mut creates).await;
    let (_ws, _) = whole_turn(&a, &one, &p.run, S3).await;
    idle(&a, &p).await;
    clock.pass(MIN);
    let q = sends(&a, &ana, json!({"text": "Fix the footer"})).await;
    let two = next_create(&mut creates).await;
    let (_ws2, _) = whole_turn(&a, &two, &q.run, S3).await;
    idle(&a, &q).await;
    assert_eq!(a.app().sandboxes.keeper.count(), (2, 0));

    // A new chat: the one that is idle longest is suspended, not deleted.
    types(&a, &ana, json!({})).await;
    let three = next_create(&mut creates).await;
    called(&w, format!("stop {}", one.name)).await;
    assert_eq!(a.app().sandboxes.keeper.count(), (2, 1));
    assert_eq!(waits(&a).await.id, three.name);

    // Back in the first thread: the sandbox of the new chat goes, and the
    // warm one of the second thread stays.
    types(&a, &ana, json!({"space": SPACE, "thread": p.thread})).await;
    called(&w, format!("resume {}", one.name)).await;
    gone(&w, &a, &three.name, "").await;
    assert_eq!(a.app().sandboxes.keeper.count(), (2, 0));
    a.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn typing_takes_no_slot_of_a_run_or_of_what_cannot_be_suspended() {
    let (w, mut creates) = world(4, true);
    let a = w
        .start_with("node-a", Roles::BOTH, |c| {
            c.slots = 1;
            c.sandbox_keep_ms = 0;
        })
        .await;
    let ana = a_writer(&a).await;
    let p = sends(&a, &ana, json!({"text": "Fix the title"})).await;
    let one = next_create(&mut creates).await;
    // Its run works.
    types(&a, &ana, json!({})).await;
    assert!(records(&a, "").await.is_empty());
    let (_ws, _) = whole_turn(&a, &one, &p.run, S3).await;
    idle(&a, &p).await;
    // Idle, but nothing is kept suspended here: it would be deleted.
    types(&a, &ana, json!({})).await;
    assert!(records(&a, "").await.is_empty());
    assert_eq!(a.app().sandboxes.keeper.count(), (1, 0));
    assert_eq!(w.group.fake.creates(), 1);
    a.stop().await;
}

fn a_thread() -> Thread {
    serde_json::from_value(json!({
        "id": "", "space": SPACE, "project": null, "title": TASK, "created_by": "",
        "worker": "", "state": "idle", "run": null, "work_item": null, "prs": [],
        "created": 1, "updated": 1
    }))
    .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn only_a_person_who_may_start_a_run_there_gets_a_sandbox() {
    let (w, mut creates) = world(4, true);
    let a = w.start("node-a", Roles::BOTH).await;
    let mut ana = a_writer(&a).await;
    let app = a.app().clone();
    // No owner here: access to a project is membership.
    ana.person.owner = false;
    app.spaces.put(DEPLOYMENT, &ana.person).await.unwrap();
    let (mut project, agent) = put_agent_project(&ana, "pr-1", &["p-bob"]);
    app.spaces.put(SPACE, &project).await.unwrap();
    app.spaces.put(SPACE, &agent).await.unwrap();
    let there = json!({"project": "pr-1"});
    let refused = async |body: &Value| {
        let (status, _) = api(&a, &ana, "/typing", body.clone()).await;
        assert!(status.is_client_error(), "{status} {body}");
        assert_eq!(a.app().sandboxes.keeper.count(), (0, 0));
    };
    // Not a member; then an archived project, a stopped agent and an agent
    // that is not in the project.
    refused(&there).await;
    project.members = vec![ana.person.id.clone()];
    project.archived = Some(1);
    app.spaces.put(SPACE, &project).await.unwrap();
    refused(&there).await;
    project.archived = None;
    app.spaces.put(SPACE, &project).await.unwrap();
    let mut stopped = agent.clone();
    stopped.stopped = true;
    app.spaces.put(SPACE, &stopped).await.unwrap();
    refused(&there).await;
    app.spaces.put(SPACE, &agent).await.unwrap();
    refused(&json!({"project": "pr-1", "agent": "ag-other"})).await;
    // A thread in the space of someone else.
    refused(&json!({"space": "me-bob", "thread": "th-bob"})).await;

    // With access it starts, and it goes when the access does.
    types(&a, &ana, there.clone()).await;
    let one = next_create(&mut creates).await;
    app.sandboxes.keeper.check(&app.sandboxes).await.unwrap();
    assert_eq!(waits(&a).await.id, one.name);
    project.members.clear();
    app.spaces.put(SPACE, &project).await.unwrap();
    app.sandboxes.keeper.check(&app.sandboxes).await.unwrap();
    gone(&w, &a, &one.name, "").await;

    // So it does with its person, who then can say nothing more.
    types(&a, &ana, json!({})).await;
    let two = next_create(&mut creates).await;
    ana.person.removed = true;
    app.spaces.put(DEPLOYMENT, &ana.person).await.unwrap();
    app.sandboxes.keeper.check(&app.sandboxes).await.unwrap();
    gone(&w, &a, &two.name, "").await;
    let (status, _) = api(&a, &ana, "/typing", json!({})).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    a.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn typing_wakes_the_suspended_sandbox_of_the_thread() {
    let (w, mut creates) = world(4, true);
    let a = w.start("node-a", Roles::BOTH).await;
    let clock = Clock::on(&a);
    let (p, spec, ws, k) = first_turn(&a, &mut creates, "run-typed").await;
    clock.pass(15 * MIN);
    suspended(&a, 1).await;
    let id = thread(&a, &p.thread).await.created_by;
    let s = &a.app().spaces;
    let mut person: Person = s.get(DEPLOYMENT, &id).await.unwrap().unwrap();
    person.space = SPACE.into();
    s.put(DEPLOYMENT, &person).await.unwrap();
    let ana = Writer {
        cookie: p.cookie.clone(),
        person,
        backend: String::new(),
    };
    let here = json!({"space": SPACE, "thread": p.thread});
    let times = |what: &str| {
        let c = format!("{what} {}", spec.name);
        let calls = w.group.calls.lock().unwrap();
        calls.iter().filter(|x| **x == c).count()
    };
    let times = &times;

    types(&a, &ana, here.clone()).await;
    until("the resume", || async { times("resume") == 1 }).await;
    // Awake, and its runner dials again: no run, so no rights.
    drop(ws);
    let mut ws = connected(&a, &spec, &k).await;
    assert_eq!(model_call(&mut ws, "m-typed").await, 403);
    assert_eq!(put(&mut ws, b"typed", false).await, Err("store".into()));
    assert_eq!(a.app().sandboxes.keeper.count(), (1, 0));

    // No message: suspended again, not deleted.
    clock.pass(2 * MIN);
    until("the second stop", || async { times("stop") == 2 }).await;
    suspended(&a, 1).await;
    assert_eq!(records(&a, &p.thread).await[0].id, spec.name);

    // With a message the run goes on in it, and nothing resumes it again.
    types(&a, &ana, here).await;
    until("the second resume", || async { times("resume") == 2 }).await;
    let p2 = follow_up(&a, &p, "Go on").await;
    let (mut ws, _) = takes_next(&a, &spec, &p.run, &p2.run).await;
    ready(&mut ws, 4, &p2.run, None).await;
    until_frame(&mut ws, "turn", &mut Vec::new()).await;
    assert_eq!(model_call(&mut ws, "m-next").await, 200);
    play(&mut ws, 5, S4).await;
    assert_eq!(idle(&a, &p2).await.id, spec.name);
    assert_eq!((times("resume"), w.group.fake.creates()), (2, 1));
    a.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_node_that_stops_or_dies_leaves_no_waiting_sandbox() {
    let (w, mut creates) = world(4, true);
    let a = w.start("node-a", Roles::BOTH).await;
    let ana = a_writer(&a).await;
    types(&a, &ana, json!({})).await;
    next_create(&mut creates).await;
    a.stop().await;
    assert_eq!(w.group.fake.names(), Vec::<String>::new());

    let a = w.start("node-a", Roles::BOTH).await;
    probed(&a).await;
    let b = w.start("node-b", Roles::BOTH).await;
    probed(&b).await;
    types(&a, &ana, json!({})).await;
    let spec = next_create(&mut creates).await;
    shipped(&a, DEPLOYMENT).await;
    shipped(&a, SPACE).await;
    a.abort().await;
    assert!(w.group.fake.names().contains(&spec.name));
    // Longer than a node record is live.
    Clock::on(&b).pass(11 * MIN);
    gone(&w, &b, &spec.name, "").await;
    b.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_web_node_passes_the_hint_to_a_node_with_sandboxes() {
    let (w, mut creates) = world(4, true);
    let a = w.start("node-a", Roles::BOTH).await;
    let ana = a_writer(&a).await;
    let c = w.start("node-c", Roles::CONTROL).await;
    let n = &c;
    until("the board of the web node", move || async move {
        !n.app().sandboxes.slots.board.live(n.app().now()).is_empty()
    })
    .await;
    types(&c, &ana, json!({})).await;
    let spec = next_create(&mut creates).await;
    let k = waits(&a).await;
    assert_eq!((&k.id, &k.node), (&spec.name, &a.app().node_id));
    assert_eq!(c.app().sandboxes.keeper.count(), (0, 0));
    // The message goes there too.
    let p = sends(&c, &ana, json!({"text": "Fix the title"})).await;
    let (mut ws, _) = takes_first(&a, &spec, &k).await;
    until_frame(&mut ws, "turn", &mut Vec::new()).await;
    play(&mut ws, 1, S3).await;
    assert_eq!(idle(&a, &p).await.id, spec.name);
    c.stop().await;
    a.stop().await;
}

/// A Stop that comes while a node takes or parks a run is not lost, and it
/// waits for no free slot. The node here takes no runs, so the test plays the
/// node that has them, one write at a time.
#[tokio::test(flavor = "multi_thread")]
async fn a_stop_while_a_run_starts_or_parks_is_kept() {
    let (w, _creates) = world(1, true);
    let a = w.start("node-a", Roles::CONTROL).await;
    let ana = a_writer(&a).await;
    let app = a.app();
    let s = &app.spaces;
    let put = |id: &str, state: &str, helper: bool| {
        let run: Run = serde_json::from_value(json!({
            "id": format!("run-{id}"), "space": SPACE, "thread": format!("th-{id}"),
            "acts_as": {"kind": "owner", "person": ana.person.id},
            "worker": "Rook", "backend": ana.backend, "model": "echo", "state": state,
            "step": 0, "plan": [], "holder": "node-x", "holder_name": "node-x",
            "lease_epoch": 1, "lease_until": app.now() + 60 * MIN,
            "started": 1, "updated": 1, "tokens": 0, "spent_cents": 0,
            "helper": helper.then_some("th-parent"),
        }))
        .unwrap();
        let of = json!({"parent": "th-parent", "parent_run": "run-parent"});
        let thread: Thread = serde_json::from_value(json!({
            "id": run.thread, "space": SPACE, "title": id, "created_by": ana.person.id, "worker": "Rook",
            "state": "running", "run": run.id, "created": 1, "updated": 1,
            "helper": helper.then_some(of),
        }))
        .unwrap();
        async move {
            s.put(SPACE, &thread).await.unwrap();
            s.put(SPACE, &run).await.unwrap();
        }
    };
    let stop = |id: &'static str| ether_runs::request_stop(app, &app.wake_runs, SPACE, id);
    let state = |id: &'static str| async move {
        let r = s.get::<Run>(SPACE, id).await.unwrap().unwrap();
        (r.state, r.stop_requested)
    };

    // Taken, and before its first commit: its node stops it.
    put("new", "queued", false).await;
    stop("run-new").await.unwrap();
    assert_eq!(state("run-new").await, (RunState::Queued, true));

    // The node parks the parent when the Stop comes.
    put("parent", "needs_input", false).await;
    put("one", "running", true).await;
    stop("run-parent").await.unwrap();
    assert_eq!(state("run-parent").await, (RunState::NeedsInput, true));
    assert_eq!(state("run-one").await, (RunState::Running, false));
    let parked = json!({"parked": true, "lease_until": 0});
    s.patch::<Run>(SPACE, "run-parent", parked).await.unwrap();
    ether_runs::stop_parked(app, &app.wake_runs, SPACE, "run-parent")
        .await
        .unwrap();
    assert_eq!(state("run-parent").await.0, RunState::Stopped);
    assert_eq!(state("run-one").await, (RunState::Running, true));
    a.stop().await;
}
