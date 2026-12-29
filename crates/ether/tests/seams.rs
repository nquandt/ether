//! What the feature crates ask of the rest of the node. No test here starts a
//! node.

use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::Ordering::SeqCst;
use std::time::Duration;

use ether::operations::Sandboxes;
use ether::tools::Files;
use ether_api::tools::{CALL, SEARCH};
use ether_core::Core;
use ether_core::refusals::{is_refused, keep};
use ether_data::model::DEFAULT_SPACE as TEAM;
use ether_data::saved_files::SavedFile;
use ether_data::types::{Run, Thread};
use ether_data::util::now_ms;
use ether_operations::testing::{SandboxesWorld, sandboxes_contract};
use ether_sandbox::sandbox::Capacity;
use ether_testkit::core;
use ether_tools::SaveFile;
use ether_tools::registry::ROWS;
use ether_tools::testing::{FilesWorld, save_file_contract};
use futures_util::future::BoxFuture;
use serde_json::{Value, json};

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
struct Board(Sandboxes);

impl SandboxesWorld for Board {
    fn sandboxes(&self) -> &dyn ether_operations::Sandboxes {
        &self.0
    }

    fn offer(&self, slots: u32, image_missing: bool) {
        self.0.image_missing.store(image_missing, SeqCst);
        self.0.board.set_mine(Capacity {
            slots,
            ..Default::default()
        });
    }

    fn run(&self, running: usize) {
        self.0.running.store(running, SeqCst);
    }

    fn hear(&self, node: &str, slots: u32, ago: u64) {
        let c = Capacity {
            slots,
            at: now_ms() - ago,
            ..Default::default()
        };
        self.0.board.seen(node, Some(c));
    }
}

#[test]
fn the_sandboxes_of_the_node_keep_their_promises() {
    sandboxes_contract(&Board(Sandboxes {
        board: Arc::default(),
        keeper: Arc::default(),
        image_missing: Arc::default(),
        running: Arc::default(),
    }));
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
            let all = sp.list::<SavedFile>(TEAM, Some(&self.2.thread)).await;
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
            assert!(matches!(r.name, SEARCH | CALL), "{} has no route", r.name);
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
