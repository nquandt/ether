//! What the feature crates ask of `ether`: each real implementation keeps the
//! promises of its trait. The check of a trait is in the crate that has it,
//! which runs it for its fake. No test here starts a node.

use std::sync::Arc;

use ether::problems::ModelKeys;
use ether_core::Core;
use ether_data::util::now_ms;
use ether_identity::refusals::{self, Refusals};
use ether_models::testing::{Around, refusals_contract};
use ether_testkit::core;
use futures_util::future::BoxFuture;

/// The calls of the runs, which hear the refusals, and the Inbox.
struct Keys {
    core: Arc<Core>,
    refusals: Arc<Refusals>,
}

impl Around for Keys {
    fn refuse(&self, id: &str) {
        self.refusals.hear(id, false, now_ms());
    }

    fn keep(&self) -> BoxFuture<'_, ()> {
        Box::pin(async { refusals::keep(&self.core, &self.refusals).await.unwrap() })
    }

    fn woken(&self) -> BoxFuture<'_, ()> {
        Box::pin(self.refusals.woken())
    }
}

#[tokio::test]
async fn the_refused_keys_of_the_node_keep_their_promises() {
    let core = core("seams-model-keys").await;
    let refusals = Arc::new(Refusals::default());
    let real = ModelKeys {
        core: core.clone(),
        refusals: refusals.clone(),
    };
    let around = Keys {
        core: core.clone(),
        refusals,
    };
    refusals_contract(&core, &real, &around).await;
}
