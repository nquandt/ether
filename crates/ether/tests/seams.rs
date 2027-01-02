//! What the feature crates ask of the rest of the node. No test here starts a
//! node.

use std::collections::HashSet;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, header};
use ether::operations::Sandboxes;
use ether::threads::Terminals;
use ether::tools::{Calls, Files};
use ether_api::local::{Numbered, Order};
use ether_api::tools::{CALL, SEARCH};
use ether_core::Core;
use ether_core::refusals::{is_refused, keep};
use ether_data::model::DEFAULT_SPACE as TEAM;
use ether_data::saved_files::SavedFile;
use ether_data::tool_types::{ToolCall, ToolResult};
use ether_data::types::{Agent, Project, Run, Thread};
use ether_data::util::now_ms;
use ether_model_gateway::testing::run_tools_contract;
use ether_operations::testing::{SandboxesWorld, sandboxes_contract};
use ether_run_sandboxes::slots::Slot;
use ether_sandbox::sandbox::Capacity;
use ether_testkit::{Someone, TestCore, core, gate, person, until};
use ether_threads::testing::{TerminalsWorld, session, terminals_contract};
use ether_tools::SaveFile;
use ether_tools::registry::ROWS;
use ether_tools::testing::{FakeComputers, FilesWorld, save_file_contract};
use futures_util::StreamExt;
use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use tower::ServiceExt;

#[tokio::test]
async fn the_refused_keys_of_the_node_keep_their_promises() {
    let core = core("seams-model-keys").await;
    let (one, two) = ("contract-one", "contract-two");
    let refuse = |id: &str| core.refusals.hear(id, false, now_ms());
    let refused = async |id: &str| is_refused(&core, id).await.unwrap();
    let woken = async |what: &str| {
        tokio::time::timeout(Duration::from_secs(60), core.refusals.woken())
            .await
            .unwrap_or_else(|_| panic!("{what}: the Inbox does not look"))
    };
    for id in [one, two] {
        core.set_secret(id, "k-1").await.unwrap();
        assert!(!refused(id).await, "{id}: nobody refused it");
    }

    refuse(one);
    keep(&core).await.unwrap();
    woken("a refusal").await;
    assert!(refused(one).await);
    assert!(!refused(two).await, "it is about one model");

    // A key that is stored later is another key. The times are in ms.
    let then = now_ms();
    while now_ms() <= then {
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    core.set_secret(one, "k-2").await.unwrap();
    assert!(!refused(one).await, "the new key is not refused");
    core.refusals.renewed(one);
    woken("a new key").await;

    // Heard, not stored yet, and then a new key came.
    refuse(one);
    woken("a second refusal").await;
    core.refusals.renewed(one);
    keep(&core).await.unwrap();
    assert!(!refused(one).await, "that was the key before");
    woken("a new key again").await;

    refuse(one);
    keep(&core).await.unwrap();
    woken("a third refusal").await;
    assert!(refused(one).await, "the new key can be refused too");

    core.refusals.wake();
    woken("a model that is gone").await;
}

/// The board of the dispatch, and the count of the runs.
struct Board(Sandboxes, Mutex<Vec<Slot>>);

impl SandboxesWorld for Board {
    fn sandboxes(&self) -> &dyn ether_operations::Sandboxes {
        &self.0
    }

    fn offer(&self, slots: u32, image_missing: bool) {
        self.0.slots.set_image_missing(image_missing);
        self.0.slots.board.set_mine(Capacity {
            slots,
            ..Default::default()
        });
    }

    fn run(&self, running: usize) {
        let mut runs = self.1.lock().unwrap();
        runs.clear();
        runs.extend((0..running).map(|_| self.0.slots.take("run-seams")));
    }

    fn hear(&self, node: &str, slots: u32, ago: u64) {
        let c = Capacity {
            slots,
            at: now_ms() - ago,
            ..Default::default()
        };
        self.0.slots.board.seen(node, Some(c));
    }
}

#[test]
fn the_sandboxes_of_the_node_keep_their_promises() {
    let real = Sandboxes {
        slots: Arc::default(),
        keeper: Arc::default(),
    };
    sandboxes_contract(&Board(real, Mutex::default()));
}

/// The files of a thread of the team, as a run saves them.
struct Saves(Arc<Core>, Files, Run);

impl FilesWorld for Saves {
    fn files(&self) -> &dyn SaveFile {
        &self.1
    }

    fn run(&self) -> &Run {
        &self.2
    }

    fn stored(&self) -> BoxFuture<'_, usize> {
        Box::pin(async {
            let sp = &self.0.spaces;
            let all = sp.first::<SavedFile>(TEAM, Some(&self.2.thread)).await;
            all.unwrap().len()
        })
    }
}

#[tokio::test]
async fn the_saved_files_of_the_node_keep_their_promises() {
    let core = core("seams-files").await;
    let thread: Thread = serde_json::from_value(json!({
        "id": "th-seams-files", "space": TEAM, "project": null, "repos": [],
        "title": "A thread", "created_by": "", "worker": "Rook", "state": "running",
        "run": "run-seams-files", "work_item": null, "prs": [], "created": 1, "updated": 1,
    }))
    .unwrap();
    core.spaces.put(TEAM, &thread).await.unwrap();
    let run: Run = serde_json::from_value(json!({
        "id": "run-seams-files", "space": TEAM, "thread": thread.id, "project": null,
        "acts_as": {"kind": "agent", "agent": "ag-seams"}, "worker": "Rook", "backend": "be",
        "model": "m", "state": "running", "step": 0, "plan": [], "holder": "",
        "holder_name": "", "lease_epoch": 0, "lease_until": 0, "repos": [],
        "spent_cents": 0, "tokens": 0, "question": null, "error": null, "activity": null,
        "started": 1, "updated": 1,
    }))
    .unwrap();
    core.spaces.put(TEAM, &run).await.unwrap();
    save_file_contract(&Saves(core.clone(), Files(core.clone()), run)).await;
}

/// The run of an agent in a project, and the run of a person's own chat.
#[tokio::test]
async fn the_tools_of_the_node_keep_their_promises() {
    let core = core("seams-tools").await;
    let ana = person(&core, "Ana", true).await;
    let agent: Agent = serde_json::from_value(json!({
        "id": "ag-tools", "space": TEAM, "name": "Rook", "persona": "", "backend": "be",
        "model": "m", "projects": ["prj-tools"], "budget_cents": 500, "spent_cents": 0,
        "month": "", "stopped": false, "created": 1,
    }))
    .unwrap();
    core.spaces.put(TEAM, &agent).await.unwrap();
    let project: Project = serde_json::from_value(json!({
        "id": "prj-tools", "space": TEAM, "name": "House", "key": "HOU", "repos": [],
        "acts_as": {"kind": "agent", "agent": agent.id}, "members": [ana.id], "next_item": 1,
        "created": 1,
    }))
    .unwrap();
    core.spaces.put(TEAM, &project).await.unwrap();
    let mut runs = Vec::new();
    for (space, project, acts_as) in [
        (
            TEAM,
            Some("prj-tools"),
            json!({"kind": "agent", "agent": agent.id}),
        ),
        (&ana.space, None, json!({"kind": "owner", "person": ana.id})),
    ] {
        let id = format!("run-seams-tools-{}", runs.len());
        let run: Run = serde_json::from_value(json!({
            "id": id, "space": space, "thread": format!("th-{id}"), "project": project,
            "acts_as": acts_as, "worker": "Rook", "backend": "be", "model": "m",
            "state": "running", "step": 0, "plan": [], "holder": "", "holder_name": "",
            "lease_epoch": 0, "lease_until": 0, "repos": [], "spent_cents": 0, "tokens": 0,
            "question": null, "error": null, "activity": null, "started": 1, "updated": 1,
        }))
        .unwrap();
        core.spaces.put(space, &run).await.unwrap();
        runs.push((space.to_string(), id));
    }
    let done = async |(space, run): &(String, String)| {
        let calls = core.spaces.first::<ToolCall>(space, Some(run)).await;
        let calls = calls.unwrap();
        calls.iter().filter(|c| c.result == ToolResult::Ok).count()
    };
    let files = Arc::new(Files(core.clone()));
    let tools = ether_tools::Tools::new(core.clone(), gate(&core), files, FakeComputers::new(&[]));
    // The list of the projects is for a person's own chats, not for an agent.
    let runs = runs.try_into().unwrap();
    let (open, closed) = ("ether_work_list", "ether_project_list");
    run_tools_contract(&Calls(tools), &runs, open, closed, done).await;
}

/// A local session of Ben, whose terminals keep the real request open.
struct Listens {
    core: TestCore,
    ben: Someone,
    router: Router,
    terminals: Arc<Terminals>,
    /// What the newest terminal got.
    got: Mutex<Arc<Mutex<Vec<Order>>>>,
}

const LOCAL: &str = "th-seams-local";

impl TerminalsWorld for Listens {
    fn terminals(&self) -> Arc<dyn ether_threads::Terminals> {
        self.terminals.clone()
    }

    fn thread(&self) -> &str {
        LOCAL
    }

    fn listens(&self, conn: u64) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            let local = json!({ "local": session(conn) });
            let (sp, space) = (&self.core.spaces, &self.ben.space);
            sp.patch::<Thread>(space, LOCAL, local).await.unwrap();
            let orders = format!("/s/{space}/local/{LOCAL}/orders/{conn}");
            let req = Request::get(orders)
                .header(header::COOKIE, &self.ben.cookie)
                .body(Body::empty())
                .unwrap();
            let r = self.router.clone().oneshot(req).await.unwrap();
            assert!(r.status().is_success(), "{}", r.status());
            let got = Arc::<Mutex<Vec<Order>>>::default();
            *self.got.lock().unwrap() = got.clone();
            // A terminal reads all the time: an empty line says that it is there.
            tokio::spawn(async move {
                let mut parts = r.into_body().into_data_stream();
                while let Some(Ok(part)) = parts.next().await {
                    let lines = part.split(|b| *b == b'\n').filter(|l| !l.is_empty());
                    let order = |l| serde_json::from_slice::<Numbered>(l).unwrap().order;
                    got.lock().unwrap().extend(lines.map(order));
                }
            });
        })
    }

    fn got(&self, n: usize) -> BoxFuture<'_, Vec<Order>> {
        Box::pin(async move {
            let got = self.got.lock().unwrap().clone();
            until("the terminal has the orders", async || {
                got.lock().unwrap().len() >= n
            })
            .await;
            got.lock().unwrap().clone()
        })
    }
}

/// The real sessions, with no node behind them: an order needs no model and no
/// helper.
#[tokio::test]
async fn the_terminals_of_the_node_keep_their_promises() {
    let core = core("seams-terminals").await;
    let ben = person(&core, "Ben", true).await;
    let thread: Thread = serde_json::from_value(json!({
        "id": LOCAL, "space": ben.space, "project": null, "repos": [],
        "title": "Look at my disk", "created_by": ben.id, "worker": "Assistant",
        "state": "running", "run": null, "work_item": null, "prs": [], "created": 1,
        "updated": 1,
    }))
    .unwrap();
    core.spaces.put(&ben.space, &thread).await.unwrap();
    let gate = gate(&core);
    let sessions = ether::local_sessions::new(&Weak::new(), &core, &gate, Default::default());
    let router = ether_local_sessions::routes().with_state(sessions.clone());
    let world = Listens {
        core,
        ben,
        router: router.split_for_parts().0,
        terminals: Arc::new(Terminals(sessions)),
        got: Mutex::default(),
    };
    terminals_contract(&world).await;
}

/// The registry of the tools names a route for each tool, and the document of
/// the whole API has it.
#[test]
fn each_row_wraps_a_route_of_the_api() {
    let doc: Value = serde_json::from_str(&ether::api::openapi_json()).unwrap();
    let mut names = HashSet::new();
    for r in ROWS {
        assert!(names.insert(r.name), "{} is there two times", r.name);
        assert!(r.name.starts_with("ether_"), "{}", r.name);
        if r.route.is_empty() {
            // These tools run through the tool engine rather than wrapping
            // an HTTP route; PR descriptions are persisted by the run action.
            assert!(
                matches!(
                    r.name,
                    SEARCH | CALL | "ether_pr_describe" | "ether_thread_tag"
                ),
                "{} has no route",
                r.name
            );
            continue;
        }
        let (method, path) = r.route.split_once(' ').unwrap();
        let found = doc["paths"]
            .as_object()
            .unwrap()
            .iter()
            .find(|(p, _)| p.trim_start_matches("/api/v1") == path)
            .map(|(_, v)| &v[method.to_lowercase()]);
        assert!(
            found.is_some_and(|v| v.is_object()),
            "{}: {}",
            r.name,
            r.route
        );
    }
}
