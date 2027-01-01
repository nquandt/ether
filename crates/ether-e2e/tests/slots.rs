//! The slots of a node: how many runs it does at the same time. A slot is free
//! again however its run ends, and no two placements take the same one.

use super::*;

/// A node with one slot that keeps no sandbox after a run: what is taken is
/// taken by a run.
async fn one_slot(w: &World, name: &str) -> Node {
    let a = w
        .start_with(name, Roles::BOTH, |c| {
            c.slots = 1;
            c.sandbox_warm_ms = 0;
            c.sandbox_keep_ms = 0;
        })
        .await;
    probed(&a).await;
    a
}

fn taken(node: &Node) -> usize {
    node.app().sandboxes.slots.running()
}

async fn no_slot_taken(node: &Node) {
    until("free slot", move || async move { taken(node) == 0 }).await;
}

/// `next` gets the only slot and does its turn. A run that waits for the slot
/// takes it at once when this one ends, so nobody may see it free: the start
/// of that run shows that it was.
async fn does_its_turn(
    node: &Node,
    creates: &mut mpsc::UnboundedReceiver<SandboxSpec>,
    next: &Posted,
) {
    let spec = next_create(creates).await;
    assert_eq!(spec.name, sandbox_name(DEP, &next.run, 1));
    assert_eq!(taken(node), 1);
    let (_ws, _) = whole_turn(node, &spec, &next.run, S3).await;
    let r = done_on(node, &next.run, &next.thread).await;
    assert_eq!(r.state, RunState::Done, "{r:#?}");
}

/// `next` gets the only slot, does its turn, and gives it back. No other run
/// waits for the slot.
async fn has_the_slot(
    node: &Node,
    creates: &mut mpsc::UnboundedReceiver<SandboxSpec>,
    next: &Posted,
) {
    does_its_turn(node, creates, next).await;
    no_slot_taken(node).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_slot_is_free_again_after_a_run_that_worked_failed_or_was_stopped() {
    let (w, mut creates) = world(4, true);
    let a = one_slot(&w, "node-a").await;
    let p = post_run(&a, "run-slot-done").await;
    has_the_slot(&a, &mut creates, &p).await;

    // It fails, is tried once more, and fails again: one slot all the time.
    let failed = other_thread(&a, &p, "run-slot-failed").await;
    for epoch in 1..=2 {
        let spec = next_create(&mut creates).await;
        assert_eq!(spec.name, sandbox_name(DEP, &failed.run, epoch));
        assert_eq!(taken(&a), 1);
        let mut ws = dial(a.gateway(), &runner_token_of(&spec)).await.unwrap();
        hello_ops(&mut ws, &failed.run, epoch, &["ready"]).await;
        until_frame(&mut ws, "turn", &mut Vec::new()).await;
        let mut broken = message(1, "", "error");
        if let Up::Message { error, .. } = &mut broken {
            *error = Some("the stream broke".into());
        }
        send(&mut ws, &broken).await;
        let end = Up::Settled {
            seq: 2,
            aborted: false,
            steers: None,
        };
        send(&mut ws, &end).await;
    }
    let r = done_on(&a, &failed.run, &failed.thread).await;
    assert_eq!(r.state, RunState::Failed, "{r:#?}");
    no_slot_taken(&a).await;
    let next = other_thread(&a, &p, "run-slot-after-failed").await;
    has_the_slot(&a, &mut creates, &next).await;

    let stopped = other_thread(&a, &p, "run-slot-stopped").await;
    let spec = next_create(&mut creates).await;
    let mut ws = dial(a.gateway(), &runner_token_of(&spec)).await.unwrap();
    hello_ops(&mut ws, &stopped.run, 1, &["ready"]).await;
    until_frame(&mut ws, "turn", &mut Vec::new()).await;
    assert_eq!(taken(&a), 1);
    let url = format!(
        "http://{}/api/v1/s/{SPACE}/threads/{}/stop",
        a.http(),
        stopped.thread
    );
    let resp = reqwest::Client::new()
        .post(url)
        .header("cookie", &p.cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let (na, rid) = (&a, stopped.run.as_str());
    until("stopped run", move || async move {
        get_run(na, rid)
            .await
            .is_some_and(|r| r.state == RunState::Stopped)
    })
    .await;
    no_slot_taken(&a).await;
    let next = other_thread(&a, &p, "run-slot-after-stopped").await;
    has_the_slot(&a, &mut creates, &next).await;
    a.stop().await;
}

/// A lease that runs out in the test, after which the run of a task that
/// failed goes on. Its renewal comes three times as often.
const SHORT_LEASE_MS: u64 = 9_000;

async fn panicked(w: &World) {
    let g = &w.group;
    until("panic in the task of the run", move || async move {
        g.panics.lock().unwrap().is_none()
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_whose_task_panics_gives_its_slot_back_and_runs_again() {
    let (w, mut creates) = world(1, true);
    let a = w
        .start_with("node-a", Roles::BOTH, |c| {
            c.sandbox_warm_ms = 0;
            c.sandbox_keep_ms = 0;
            c.run_lease_ms = SHORT_LEASE_MS;
        })
        .await;
    probed(&a).await;
    *w.group.panics.lock().unwrap() = Some("create");
    let p = post_run(&a, "run-slot-panic").await;
    panicked(&w).await;
    no_slot_taken(&a).await;
    // The slot is free for another run at once.
    let next = other_thread(&a, &p, "run-slot-after-panic").await;
    does_its_turn(&a, &mut creates, &next).await;

    // Nobody renews the lease any more, so it runs out, and a node takes the
    // run again.
    let spec = next_create(&mut creates).await;
    assert_eq!(spec.name, sandbox_name(DEP, &p.run, 2));
    assert_eq!(taken(&a), 1);
    let mut ws = dial(a.gateway(), &runner_token_of(&spec)).await.unwrap();
    hello_ops(&mut ws, &p.run, 2, &["ready"]).await;
    until_frame(&mut ws, "turn", &mut Vec::new()).await;
    play(&mut ws, 1, S3).await;
    let r = done_on(&a, &p.run, &p.thread).await;
    assert_eq!((r.state, r.retries), (RunState::Done, 0), "{r:#?}");
    no_slot_taken(&a).await;
    a.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_whose_task_panics_in_a_turn_goes_on_in_its_sandbox() {
    let (w, mut creates) = world(1, true);
    let a = w
        .start_with("node-a", Roles::BOTH, |c| {
            c.sandbox_warm_ms = 0;
            c.sandbox_keep_ms = 0;
            c.run_lease_ms = SHORT_LEASE_MS;
        })
        .await;
    probed(&a).await;
    let p = post_run(&a, "run-slot-panic-turn").await;
    let (spec, ws, _) = first_half(&a, &mut creates, &p.run).await;
    // The run looks at its sandbox when the connection is gone.
    *w.group.panics.lock().unwrap() = Some("inspect");
    drop(ws);
    panicked(&w).await;
    no_slot_taken(&a).await;

    // The same node takes it again: the same sandbox, at a new epoch.
    second_half_reattached(&a, &token_of(&spec), &p.run).await;
    let r = done_on(&a, &p.run, &p.thread).await;
    assert_eq!((r.state, r.lease_epoch), (RunState::Done, 2), "{r:#?}");
    assert_eq!(w.group.fake.creates(), 1);
    assert_eq!(agent_messages(&a, &p.thread).await, [PLAN, DONE]);
    no_slot_taken(&a).await;
    a.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn after_the_task_of_a_run_panics_its_token_and_its_key_stop_working() {
    let (w, mut creates) = World::new(shared_group(SandboxKind::Aca));
    let a = w
        .start_with("node-a", Roles::BOTH, |c| {
            with_egress_key(c);
            c.run_lease_ms = SHORT_LEASE_MS;
        })
        .await;
    probed(&a).await;
    post_run(&a, "run-slot-panic-key").await;
    let spec = next_create(&mut creates).await;
    let key = spec.egress.key.clone().expect("an egress key");
    let token = || ether_run_tokens::token_of_egress(key.expose()).map(|c| c.token);
    let old = token().expect("the token of the run");
    let t = egress_call(&a, &key).await;
    assert!(t.contains("no Git route"), "{t}");

    // No runner is here yet, so the run looks at its sandbox.
    *w.group.panics.lock().unwrap() = Some("inspect");
    panicked(&w).await;
    no_slot_taken(&a).await;
    assert!(token().is_none());
    assert!(ether_run_tokens::run_of(&old).is_none());
    let t = egress_call(&a, &key).await;
    assert!(t.contains(DEAD), "{t}");
    let r = reqwest::Client::new()
        .post(format!("http://{}/gw/{old}/chat/completions", a.gateway()))
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 401);

    // The next task of the run has a token and a key of its own.
    called(&w, format!("set_egress {}", spec.name)).await;
    let policy = w.group.policies.lock().unwrap()[&spec.name].clone();
    let new = policy.key.expect("a new egress key");
    let t = egress_call(&a, &new).await;
    assert!(t.contains("no Git route"), "{t}");
    let t = egress_call(&a, &key).await;
    assert!(t.contains(DEAD), "{t}");
    a.stop().await;
}

/// Why the run waits, as the leader of its space wrote it.
async fn waits_for_a_slot(node: &Node, run: &str) {
    until("reason to wait", move || async move {
        get_run(node, run)
            .await
            .is_some_and(|r| r.waiting.is_some_and(|w| w.contains("free slot")))
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn two_queued_runs_never_take_the_same_slot() {
    let (w, mut creates) = world(1, true);
    let a = one_slot(&w, "node-a").await;
    let p = post_run(&a, "run-slot-first").await;
    has_the_slot(&a, &mut creates, &p).await;

    // Both are there before a placement can have one, as it reads them at once.
    let hold = w.group.hold.lock().await;
    let one = other_thread(&a, &p, "run-slot-one").await;
    let two = other_thread(&a, &p, "run-slot-two").await;
    let (na, r1) = (&a, one.run.as_str());
    until("run with the slot", move || async move { taken(na) == 1 }).await;
    let held = async |id: &str| get_run(na, id).await.unwrap().lease_epoch;
    let first = held(r1).await == 1;
    let (has, waits) = if first { (&one, &two) } else { (&two, &one) };
    // The reason comes from the pass that then looks at the slots. A second
    // one proves that the first pass is over. The sandbox of the other run is
    // still in the making, so the slot is taken all the time.
    for _ in 0..2 {
        waits_for_a_slot(&a, &waits.run).await;
        assert_eq!((held(&has.run).await, held(&waits.run).await), (1, 0));
        assert_eq!(taken(&a), 1);
        let clear = json!({"waiting": null});
        a.app()
            .spaces
            .patch::<Run>(SPACE, &waits.run, clear)
            .await
            .unwrap();
        a.app().wake_runs.notify_one();
    }
    drop(hold);
    does_its_turn(&a, &mut creates, has).await;
    has_the_slot(&a, &mut creates, waits).await;
    assert_eq!(w.group.fake.creates(), 3);
    a.stop().await;
}

/// Four free slots, and memory for one sandbox (4 GB and the reserve).
async fn room_for_one(w: &World, warm_ms: u64) -> Node {
    w.group.fake.set_memory(6000);
    let a = w
        .start_with("node-a", Roles::BOTH, |c| {
            c.slots = 4;
            c.sandbox_warm_ms = warm_ms;
            c.sandbox_keep_ms = 0;
        })
        .await;
    probed(&a).await;
    a
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_waits_for_memory_while_another_one_uses_it() {
    let (w, mut creates) = world(4, true);
    let a = room_for_one(&w, 0).await;
    let p = post_run(&a, "run-mem-one").await;
    let one = next_create(&mut creates).await;
    let two = other_thread(&a, &p, "run-mem-two").await;
    let (na, id) = (&a, two.run.as_str());
    until("reason to wait", move || async move {
        get_run(na, id)
            .await
            .is_some_and(|r| r.waiting.is_some_and(|w| w.contains("free memory")))
    })
    .await;
    assert_eq!((taken(&a), w.group.fake.creates()), (1, 1));
    let run = get_run(&a, &two.run).await.unwrap();
    assert_eq!((run.state, run.lease_epoch), (RunState::Queued, 0));

    let (_ws, _) = whole_turn(&a, &one, &p.run, S3).await;
    has_the_slot(&a, &mut creates, &two).await;
    a.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_idle_sandbox_goes_for_the_memory_of_a_run_but_not_of_its_own_thread() {
    let (w, mut creates) = world(4, true);
    let a = room_for_one(&w, 15 * MIN).await;
    let (p, one, _ws, _) = first_turn(&a, &mut creates, "run-mem-idle").await;
    // The next message of the thread goes on in the sandbox that is there.
    let p2 = follow_up(&a, &p, "Go on").await;
    let (mut ws, _) = takes_next(&a, &one, &p.run, &p2.run).await;
    ready(&mut ws, 4, &p2.run, None).await;
    until_frame(&mut ws, "turn", &mut Vec::new()).await;
    play(&mut ws, 5, S4).await;
    idle(&a, &p2).await;
    assert_eq!(w.group.fake.creates(), 1);

    let other = other_thread(&a, &p, "run-mem-other").await;
    let two = next_create(&mut creates).await;
    assert_eq!(two.name, sandbox_name(DEP, &other.run, 1));
    assert_eq!(w.group.fake.names(), std::slice::from_ref(&two.name));
    a.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_only_run_starts_whatever_the_memory_says() {
    let (w, mut creates) = world(4, true);
    let a = room_for_one(&w, 0).await;
    w.group.fake.set_memory(10);
    let p = post_run(&a, "run-mem-only").await;
    has_the_slot(&a, &mut creates, &p).await;
    a.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn two_people_who_type_at_the_same_moment_never_take_the_same_slot() {
    let (w, _creates) = world(4, true);
    let a = one_slot(&w, "node-a").await;
    let app = a.app().clone();
    for round in 0..50 {
        let start = Arc::new(std::sync::Barrier::new(4));
        let typists: Vec<_> = (0..4)
            .map(|n| {
                let (app, start) = (app.clone(), start.clone());
                let rec: KeptSandbox = serde_json::from_value(json!({
                    "id": format!("sb-type-{round}-{n}"), "space": SPACE, "thread": "",
                    "person": format!("p-type-{n}"), "origin": "", "since": 1, "print": "x",
                    "node": app.node_id, "acked": 0, "warm_until": u64::MAX,
                    "until": u64::MAX, "idle": 0, "born": 0, "ready": false, "version": 0
                }))
                .unwrap();
                std::thread::spawn(move || {
                    start.wait();
                    app.sandboxes
                        .keeper
                        .wait_for(&app.sandboxes, &rec)
                        .map(|place| (rec, place))
                })
            })
            .collect();
        let got: Vec<_> = typists
            .into_iter()
            .filter_map(|t| t.join().unwrap())
            .collect();
        assert_eq!(got.len(), 1, "round {round}");
        assert_eq!(app.sandboxes.keeper.count(), (1, 0));
        for (rec, place) in got {
            app.sandboxes.keeper.cancel(&rec);
            drop(place);
        }
    }
    a.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn of_two_nodes_that_take_a_run_at_the_same_moment_one_gets_it() {
    let (w, _creates) = world(4, true);
    // Neither takes a run by itself, so the test does.
    let a = w.start("node-a", Roles::CONTROL).await;
    let b = w.start("node-b", Roles::CONTROL).await;
    let p = post_run(&a, "run-slot-race").await;
    let (na, nb) = (&a, &b);
    for round in 1..=20 {
        let take = |n: &Node| ether_data::model::Cmd::RunTake {
            id: p.run.clone(),
            node: n.app().node_id.clone(),
            now: n.app().now(),
            ttl: RUN_LEASE_MS,
        };
        let (x, y) = tokio::join!(
            na.app().spaces.write(SPACE, take(na)),
            nb.app().spaces.write(SPACE, take(nb)),
        );
        let got: Vec<_> = [x, y].into_iter().filter_map(Result::ok).collect();
        assert_eq!(got, [json!(round)]);
        let free = json!({"holder": "", "lease_until": 0});
        na.app()
            .spaces
            .patch::<Run>(SPACE, &p.run, free)
            .await
            .unwrap();
    }
    b.stop().await;
    a.stop().await;
}

/// A GitHub that knows its user, and answers for no PR: what it was asked.
async fn silent_github() -> (String, mpsc::UnboundedReceiver<()>) {
    use axum::routing::get;
    let (tx, rx) = mpsc::unbounded_channel();
    let user = || async { axum::Json(json!({"login": "ether-bot", "id": 7, "name": "Ether"})) };
    let pull = move || {
        let _ = tx.send(());
        std::future::pending::<()>()
    };
    let app = axum::Router::new()
        .route("/user", get(user))
        .route("/repos/{o}/{r}", get(|| async { axum::Json(json!({})) }))
        .route("/repos/{o}/{r}/pulls/{n}", get(pull));
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    (url, rx)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_git_host_that_does_not_answer_keeps_no_run_from_its_start() {
    let (w, mut creates) = world(4, true);
    let (github, mut asked) = silent_github().await;
    let a = w
        .start_with("node-a", Roles::BOTH, |c| {
            c.git_hosts.github_api = Some(github);
        })
        .await;
    let (p, _, _ws, _) = first_turn(&a, &mut creates, "run-slot-pr").await;
    let resp = reqwest::Client::new()
        .post(format!("http://{}/api/v1/git", a.http()))
        .header("cookie", &p.cookie)
        .json(&json!({"host": "github", "token": "gh-test-token"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let pr = json!({"number": 1, "url": "https://github.example/ether-bot/r/pull/1", "host": "github",
        "repo": "ether-bot/r", "title": "Notes", "branch": "ether/notes", "state": "open",
        "checks": "none", "failed_checks": [], "review_comments": 0, "auto_fix": true});
    let repo = json!({"host": "github", "name": "ether-bot/r", "folder": "r", "branch": "ether/notes", "pr": pr});
    let repos = json!({"repos": [repo]});
    a.app()
        .spaces
        .patch::<Run>(SPACE, &p.run, repos)
        .await
        .unwrap();
    tokio::time::timeout(GUARD, asked.recv())
        .await
        .expect("the PR loop asks")
        .unwrap();
    let next = other_thread(&a, &p, "run-slot-next-to-pr").await;
    let spec = next_create(&mut creates).await;
    assert_eq!(spec.name, sandbox_name(DEP, &next.run, 1));
    a.abort().await;
}
