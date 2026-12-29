//! What a sandbox does before the agent works, the sandbox settings of a
//! project, and what a failed run says. The test plays the runner, as in
//! owner.rs, which this is a part of. A wait is on observable state, and its
//! time limit is only a guard.

use ether_data::failure::{FailureKind, empty_repo};
use ether_data::start_steps::{StartState, StartWhat};
use ether_data::types::{InboxItem, InboxKind, Project};
use ether_runner_protocol::SetupState;

use super::*;

/// A node whose sandboxes have a memory limit, as in Azure; no call leaves.
pub(super) async fn aca_node(w: &World) -> Node {
    let node = w
        .start_with("node-a", Roles::BOTH, |c| {
            let group = "/subscriptions/s/resourceGroups/g/providers/Microsoft.App/sandboxGroups/x";
            c.sandbox = SandboxKind::Aca;
            c.egress.github = ether_egress::settings::github::PublicGithub::Off;
            c.aca = Some(
                serde_json::from_value(json!({
                    "group": group, "region": "centralus", "vnet_connection": "v",
                    "image": "disk:d1", "node_url": "http://10.0.0.4:8090",
                    "egress_gateway": "https://gateway.example",
                }))
                .unwrap(),
            );
        })
        .await;
    until("the group probe", || async {
        node.app()
            .group_shared
            .load(std::sync::atomic::Ordering::SeqCst)
    })
    .await;
    node
}

/// The runner token, which an Azure sandbox has in its environment.
fn token(spec: &SandboxSpec) -> String {
    match spec.env.get("ETHER_RUNNER_TOKEN") {
        Some(t) => t.clone(),
        None => token_of(spec),
    }
}

async fn put_project(node: &Node, sandbox: Value) {
    let p: Project = serde_json::from_value(json!({
        "id": "pr-1", "space": SPACE, "name": "Notes", "key": "NOT", "host": "github",
        "repo": "o/r", "default_branch": "main",
        "acts_as": {"kind": "agent", "agent": "ag-1"},
        "members": [], "next_item": 1, "created": 1, "sandbox": sandbox
    }))
    .unwrap();
    node.app().spaces.put(SPACE, &p).await.unwrap();
}

/// The next run of the thread, in the project.
async fn next_run(node: &Node, p: &Posted, id: &str) -> Posted {
    only_here(id);
    let s = &node.app().spaces;
    let mut t: Thread = s.get(SPACE, &p.thread).await.unwrap().unwrap();
    t.state = ThreadState::Running;
    t.run = Some(id.into());
    let mut r = get_run(node, &p.run).await.unwrap();
    r.id = id.into();
    r.project = Some("pr-1".into());
    r.state = RunState::Queued;
    r.step = 0;
    r.lease_epoch = 0;
    r.lease_until = 0;
    r.holder.clear();
    r.holder_name.clear();
    r.runner_ack = 0;
    r.runner_sandbox.clear();
    r.start = None;
    s.put(SPACE, &t).await.unwrap();
    s.put(SPACE, &r).await.unwrap();
    Posted {
        run: id.into(),
        thread: p.thread.clone(),
        cookie: p.cookie.clone(),
    }
}

/// A runner in the sandbox `spec` up to its stage; the answer has the
/// welcome too.
async fn staged(node: &Node, spec: &SandboxSpec, run: &str, epoch: u64, ops: &[&str]) -> Staged {
    let mut ws = dial(node.gateway(), &token(spec)).await.unwrap();
    hello_ops(&mut ws, run, epoch, ops).await;
    let mut log = Vec::new();
    let welcome = until_frame(&mut ws, "welcome", &mut log).await;
    let stage = until_frame(&mut ws, "stage", &mut log).await;
    until_frame(&mut ws, "turn", &mut log).await;
    Staged { ws, welcome, stage }
}

struct Staged {
    ws: Ws,
    welcome: Value,
    stage: Value,
}

/// The first turn of a thread, with no project, played to its end.
async fn first(
    node: &Node,
    creates: &mut mpsc::UnboundedReceiver<SandboxSpec>,
    id: &str,
) -> Posted {
    let p = post_run(node, id).await;
    let spec = next_create(creates).await;
    let mut s = staged(node, &spec, &p.run, 1, &["ready"]).await;
    turn(&mut s.ws, 1).await;
    let r = done_on(node, &p.run, &p.thread).await;
    assert_eq!(r.state, RunState::Done, "{r:#?}");
    p
}

/// The whole of a turn, from frame `seq` on.
async fn turn(ws: &mut Ws, seq: u64) {
    send(ws, &ckpt(seq, S3, CkptReason::Message)).await;
    send(ws, &message(seq + 1, DONE, "stop")).await;
    let end = Up::Settled {
        seq: seq + 2,
        aborted: false,
        steers: None,
    };
    send(ws, &end).await;
}

fn setup(seq: u64, what: &str, state: SetupState, title: &str, detail: Option<&str>) -> Up {
    Up::Setup {
        seq,
        state,
        title: title.into(),
        detail: detail.map(String::from),
        what: Some(what.into()),
    }
}

type Row = (StartWhat, StartState, String);

fn rows(r: &Run) -> Vec<Row> {
    let start = r.start.as_ref().expect("a start");
    let of = |s: &ether_data::start_steps::StartStep| (s.what, s.state, s.title.clone());
    start.steps.iter().map(of).collect()
}

fn row(what: StartWhat, state: StartState, title: &str) -> Row {
    (what, state, title.into())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_start_is_told_step_by_step_and_a_failed_setup_command_does_not_end_the_run() {
    let (w, mut creates) = World::new(shared_group(SandboxKind::Aca));
    let a = aca_node(&w).await;
    let p = first(&a, &mut creates, "run-first-told").await;
    put_project(
        &a,
        json!({"setup": "dotnet restore", "setup_minutes": 5, "cpus": 3, "memory_gb": 6,
               "disk_gb": 40}),
    )
    .await;
    let p = next_run(&a, &p, "run-start").await;
    // The kept sandbox has another size and no setup command: a new one.
    let spec = next_create(&mut creates).await;
    assert_eq!(
        (
            spec.size.cpu_milli,
            spec.size.memory_mib,
            spec.size.disk_mib
        ),
        (3000, 6144, Some(40960))
    );
    let ops = ["ready", "setup_command"];
    let mut s = staged(&a, &spec, &p.run, 1, &ops).await;
    let said: Vec<&str> = s.welcome["ops"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(said.contains(&"start"), "{said:?}");
    assert_eq!(
        s.stage["setup"],
        json!({"command": "dotnet restore", "limit_ms": 300_000})
    );

    use {SetupState::*, StartState as St, StartWhat::*};
    let ws = &mut s.ws;
    send(ws, &setup(1, "clone", Running, "Cloning o/r", None)).await;
    let (n, rid) = (&a, p.run.as_str());
    until("the clone in the start", move || async move {
        get_run(n, rid)
            .await
            .is_some_and(|r| r.activity.as_deref() == Some("Cloning o/r") && rows(&r).len() == 3)
    })
    .await;
    let live = get_run(&a, rid).await.unwrap();
    assert_eq!(
        rows(&live),
        [
            row(Create, St::Done, "Created the sandbox"),
            row(Connect, St::Done, "Connected"),
            row(Clone, St::Running, "Cloning o/r"),
        ]
    );
    assert_eq!(live.start.unwrap().ready, None);

    send(ws, &setup(2, "clone", Done, "Cloned o/r", None)).await;
    send(ws, &setup(3, "tools", Done, "Installed go 1 (2 s)", None)).await;
    let out = Some("error NU1101");
    let failed = "The setup command failed";
    send(ws, &setup(4, "command", Failed, failed, out)).await;
    send(ws, &setup(5, "ready", Done, "Ready", None)).await;
    turn(ws, 6).await;
    let done = done_on(&a, rid, &p.thread).await;
    assert_eq!(done.state, RunState::Done, "{done:#?}");
    assert_eq!(
        rows(&done)[2..],
        [
            row(Clone, St::Done, "Cloned o/r"),
            row(Tools, St::Done, "Installed go 1"),
            row(Command, St::Failed, failed),
        ]
    );
    let start = done.start.unwrap();
    assert!(start.ready.is_some());
    assert_eq!(start.steps[4].detail.as_deref(), out);
    let an = a.app().node_name.clone();
    assert_eq!(start.at, 1, "the start is where the run was set up");
    assert_eq!(
        steps(&a, rid).await,
        [
            (
                1,
                StepKind::Setup,
                an.clone(),
                format!("Set up on {}", a.app().node_name)
            ),
            (
                2,
                StepKind::Setup,
                an.clone(),
                "Installed go 1 (2 s)".into()
            ),
            (3, StepKind::Error, an.clone(), failed.into()),
            (4, StepKind::Model, an, DONE.into()),
        ]
    );
    a.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_runner_too_old_for_the_setup_command_says_so_and_works() {
    let (w, mut creates) = World::new(shared_group(SandboxKind::Aca));
    let a = aca_node(&w).await;
    let p = first(&a, &mut creates, "run-first-same").await;
    put_project(&a, json!({"setup": "make"})).await;
    let p = next_run(&a, &p, "run-old").await;
    let spec = next_create(&mut creates).await;
    let mut s = staged(&a, &spec, &p.run, 1, &["ready"]).await;
    turn(&mut s.ws, 1).await;
    let done = done_on(&a, &p.run, &p.thread).await;
    assert_eq!(done.state, RunState::Done, "{done:#?}");
    let last = rows(&done).pop().unwrap();
    assert_eq!(
        last,
        row(
            StartWhat::Command,
            StartState::Failed,
            "The setup command did not run"
        )
    );
    // It does not say `ready`: its first event of the turn is that.
    assert!(done.start.unwrap().ready.is_some());
    a.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn only_the_same_settings_take_the_kept_sandbox() {
    let (w, mut creates) = World::new(shared_group(SandboxKind::Aca));
    let a = aca_node(&w).await;
    let p = first(&a, &mut creates, "run-first-other").await;
    let names = |w: &World| w.group.fake.names();
    let mut before = names(&w);
    for (id, sandbox) in [
        ("run-memory", json!({"memory_gb": 5})),
        ("run-disk", json!({"memory_gb": 5, "disk_gb": 30})),
        (
            "run-setup",
            json!({"memory_gb": 5, "disk_gb": 30, "setup": "make"}),
        ),
    ] {
        put_project(&a, sandbox).await;
        let p = next_run(&a, &p, id).await;
        let spec = next_create(&mut creates).await;
        assert!(!before.contains(&spec.name), "{id}");
        let ops = ["ready", "setup_command"];
        let mut s = staged(&a, &spec, id, 1, &ops).await;
        turn(&mut s.ws, 1).await;
        let r = done_on(&a, id, &p.thread).await;
        assert_eq!(r.state, RunState::Done, "{r:#?}");
        before = names(&w);
    }
    assert_eq!(w.group.fake.creates(), 4);
    a.stop().await;
}

/// The runner works on `npm test` when its sandbox runs out of memory.
async fn dies(w: &World, node: &Node, spec: &SandboxSpec, run: &str, epoch: u64) {
    let mut s = staged(node, spec, run, epoch, &["ready"]).await;
    let test = Up::ToolStart {
        seq: 1,
        id: "call-1".into(),
        name: "bash".into(),
        args: json!({"command": "npm test\necho ok"}),
    };
    send(&mut s.ws, &test).await;
    until("the command that runs", || async {
        get_run(node, run)
            .await
            .and_then(|r| r.activity)
            .is_some_and(|a| a.contains("npm test"))
    })
    .await;
    let stopped = ether_sandbox::sandbox::SandboxState::Stopped;
    w.group.fake.insert(&spec.name, BTreeMap::new(), stopped);
}

async fn failed_item(node: &Node, thread: &str) -> Option<InboxItem> {
    let all = node.app().spaces.list::<InboxItem>(SPACE, None).await;
    all.unwrap()
        .into_iter()
        .find(|i| i.kind == InboxKind::Failed && i.thread.as_deref() == Some(thread))
}

/// The item of the failed run; it comes a moment after the end of the run.
async fn inbox_of(node: &Node, thread: &str) -> InboxItem {
    until("an item in the Inbox", move || async move {
        failed_item(node, thread).await.is_some()
    })
    .await;
    failed_item(node, thread).await.unwrap()
}

async fn answer(node: &Node, p: &Posted, item: &str, text: &str) -> (StatusCode, String) {
    let resp = reqwest::Client::new()
        .post(format!(
            "http://{}/api/v1/s/{SPACE}/inbox/{item}",
            node.http()
        ))
        .header("cookie", &p.cookie)
        .json(&json!({"answer": text}))
        .send()
        .await
        .unwrap();
    (resp.status(), resp.text().await.unwrap())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_out_of_memory_gets_more_of_it_only_when_a_person_asks() {
    let (w, mut creates) = World::new(shared_group(SandboxKind::Aca));
    w.group.fake.run_out_of_memory();
    let a = aca_node(&w).await;
    let p = post_run(&a, "run-oom").await;
    let one = next_create(&mut creates).await;
    assert_eq!(one.size.memory_mib, 4096);
    dies(&w, &a, &one, &p.run, 1).await;
    // Ether tries once more by itself, in the same size.
    let two = next_create(&mut creates).await;
    assert_eq!(two.size, one.size);
    dies(&w, &a, &two, &p.run, 2).await;
    let r = done_on(&a, &p.run, &p.thread).await;
    assert_eq!(r.state, RunState::Failed);
    let f = r.failure.unwrap();
    assert_eq!(
        (f.kind, f.during.as_deref(), f.had_gb, f.more_gb),
        (FailureKind::Memory, Some("npm test"), Some(4), Some(8))
    );
    let tries: Vec<_> = r.tries.iter().map(|t| (t.node.as_str(), t.step)).collect();
    assert_eq!(tries, [("node-a", 1), ("node-a", 3)]);
    assert_eq!(Some(&r.tries[1].error), r.error.as_ref());
    assert!(r.start.unwrap().ready.is_some());

    let item = inbox_of(&a, &p.thread).await;
    assert_eq!(item.options, ["Retry with 8 GB", "Retry"]);
    // The person who may start runs here.
    let s = &a.app().spaces;
    let t: Thread = s.get(SPACE, &p.thread).await.unwrap().unwrap();
    let mut me: Person = s.get(DEPLOYMENT, &t.created_by).await.unwrap().unwrap();
    me.space = SPACE.into();
    s.put(DEPLOYMENT, &me).await.unwrap();

    // The limit went down since: no larger sandbox, and the item stays.
    let mut d = a.app().deployment().await.unwrap().unwrap();
    d.sandbox_limits.memory_gb = 4;
    s.put(DEPLOYMENT, &d).await.unwrap();
    let (code, text) = answer(&a, &p, &item.id, "Retry with 8 GB").await;
    assert!(code.is_client_error(), "{code} {text}");
    assert!(text.contains("no larger sandbox"), "{text}");
    assert!(inbox_of(&a, &p.thread).await.resolved.is_none());
    d = a.app().deployment().await.unwrap().unwrap();
    d.sandbox_limits.memory_gb = 8;
    s.put(DEPLOYMENT, &d).await.unwrap();

    let (code, text) = answer(&a, &p, &item.id, "Retry with 8 GB").await;
    assert_eq!(code, StatusCode::OK, "{text}");
    let three = next_create(&mut creates).await;
    assert_eq!(three.size.memory_mib, 8192);
    let mut s = staged(&a, &three, &p.run, 3, &["ready"]).await;
    turn(&mut s.ws, 1).await;
    let r = done_on(&a, &p.run, &p.thread).await;
    assert_eq!(r.state, RunState::Done, "{r:#?}");
    assert_eq!((r.failure, r.tries.len()), (None, 0));
    assert_eq!(r.more_room.unwrap().memory_gb, Some(8));
    a.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_empty_repository_ends_the_run_with_no_retry() {
    let (w, mut creates) = World::new(shared_group(SandboxKind::Aca));
    let a = aca_node(&w).await;
    let p = post_run(&a, "run-empty").await;
    let spec = next_create(&mut creates).await;
    let mut s = staged(&a, &spec, &p.run, 1, &["ready"]).await;
    let e = Up::Error {
        seq: 1,
        reason: empty_repo("o/r"),
    };
    send(&mut s.ws, &e).await;
    let r = done_on(&a, &p.run, &p.thread).await;
    assert_eq!((r.state, r.retries), (RunState::Failed, 0));
    assert_eq!(r.failure.unwrap().kind, FailureKind::EmptyRepo);
    assert_eq!(r.tries.len(), 1);
    assert_eq!(w.group.fake.creates(), 1);
    a.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn only_an_admin_sets_a_sandbox_and_only_the_owner_its_limits() {
    let (w, _creates) = World::new(shared_group(SandboxKind::Host));
    let a = w.start("node-a", Roles::BOTH).await;
    let http = reqwest::Client::new();
    let base = format!("http://{}/api/v1", a.http());
    let call = async |method: &str, path: &str, cookie: &str, body: Value| {
        let r = http
            .request(method.parse().unwrap(), format!("{base}{path}"))
            .header("cookie", cookie)
            .json(&body)
            .send()
            .await
            .unwrap();
        let cookie = r
            .headers()
            .get("set-cookie")
            .map(|c| c.to_str().unwrap().split(';').next().unwrap().to_string());
        let code = r.status();
        let text = r.text().await.unwrap();
        let v: Value = serde_json::from_str(&text).unwrap_or(json!(text));
        (code, v, cookie.unwrap_or_default())
    };
    let (code, _) = a.app().new_claim(true).await.unwrap();
    let ana = json!({"code": code, "name": "Ana"});
    let (_, ana_is, ana) = call("POST", "/claim", "", ana).await;
    let (_, inv, _) = call("POST", "/invites", &ana, Value::Null).await;
    let ben = json!({"code": inv["code"], "name": "Ben"});
    let (_, ben_is, ben) = call("POST", "/claim", "", ben).await;
    put_project(&a, json!({})).await;
    let s = &a.app().spaces;
    let mut p: Project = s.get(SPACE, "pr-1").await.unwrap().unwrap();
    // The first member is the one who made the project.
    let id = |p: &Value| p["id"].as_str().unwrap().to_string();
    p.members = vec![id(&ana_is), id(&ben_is)];
    s.put(SPACE, &p).await.unwrap();

    let path = "/projects/pr-1";
    let more = json!({"sandbox": {"setup": "make", "memory_gb": 8}});
    let (code, v, _) = call("PATCH", path, &ben, more.clone()).await;
    assert_eq!(code, StatusCode::FORBIDDEN, "{v}");
    let (code, v, _) = call("PATCH", path, &ana, more).await;
    assert_eq!(code, StatusCode::OK, "{v}");
    assert_eq!(v["sandbox"]["memory_gb"], 8);

    // Above the limits of the deployment, which only the owner sets.
    let nine = json!({"sandbox": {"memory_gb": 9}});
    let (code, v, _) = call("PATCH", path, &ana, nine.clone()).await;
    assert_eq!(code, StatusCode::BAD_REQUEST, "{v}");
    assert!(v.to_string().contains("from 1 to 8 GB of memory"), "{v}");
    let limits = |gb: u32| {
        json!({"sandbox_limits": {"cpus": 4, "memory_gb": gb, "disk_gb": 50,
            "setup_minutes": 30}})
    };
    let (code, v, _) = call("PATCH", "/deployment", &ben, limits(16)).await;
    assert_eq!(code, StatusCode::FORBIDDEN, "{v}");
    let (code, v, _) = call("PATCH", "/deployment", &ana, limits(0)).await;
    assert_eq!(code, StatusCode::BAD_REQUEST, "{v}");
    let (code, v, _) = call("PATCH", "/deployment", &ana, limits(16)).await;
    assert_eq!(code, StatusCode::OK, "{v}");
    let (code, v, _) = call("PATCH", path, &ana, nine).await;
    assert_eq!(code, StatusCode::OK, "{v}");
    assert_eq!(v["sandbox"]["setup"], Value::Null, "all of it is replaced");
    a.stop().await;
}
