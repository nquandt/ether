//! What the feature crates ask of the rest of the node. No test here starts a
//! node.

use std::sync::Arc;
use std::sync::atomic::Ordering::SeqCst;
use std::time::Duration;

use ether::operations::Sandboxes;
use ether_core::refusals::{is_refused, keep};
use ether_data::util::now_ms;
use ether_operations::testing::{SandboxesWorld, sandboxes_contract};
use ether_sandbox::sandbox::Capacity;
use ether_testkit::core;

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
