//! For tests only (the feature `testing`): a fake GitHub Copilot, and what
//! each [`Refusals`] promises, with its fake. The tests of `ether` and
//! `ether-e2e` use them too, so they are here and not in `tests/`.

mod github;

pub use github::{GitHub, TOKEN, TOKEN_LIFE_MS, has_copilot_headers};

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ether_core::Core;
use ether_core::spaces::Res;
use ether_data::model::DEPLOYMENT;
use ether_data::types::Secret;
use ether_data::util::now_ms;
use futures_util::future::BoxFuture;
use tokio::sync::Notify;

use crate::Refusals;

/// What happens around a [`Refusals`], for [`refusals_contract`].
pub trait Around: Send + Sync {
    /// The service refuses the key of the model `id`, and the node hears it.
    fn refuse(&self, id: &str);
    /// The node stores what it heard.
    fn keep(&self) -> BoxFuture<'_, ()>;
    /// Waits until something told the Inbox to look, since the last time.
    fn woken(&self) -> BoxFuture<'_, ()>;
}

/// A [`Refusals`] with no Inbox. The test says what the services refuse.
pub struct FakeRefusals {
    core: Arc<Core>,
    /// The ID of the model, and when the service refused it.
    heard: Mutex<HashMap<String, u64>>,
    kept: Mutex<HashMap<String, u64>>,
    wake: Notify,
}

impl FakeRefusals {
    pub fn new(core: Arc<Core>) -> Arc<FakeRefusals> {
        Arc::new(FakeRefusals {
            core,
            heard: Mutex::default(),
            kept: Mutex::default(),
            wake: Notify::new(),
        })
    }
}

impl Refusals for FakeRefusals {
    fn refused<'a>(&'a self, id: &'a str) -> BoxFuture<'a, Res<bool>> {
        Box::pin(async move {
            let Some(at) = self.kept.lock().unwrap().get(id).copied() else {
                return Ok(false);
            };
            let key = self.core.spaces.get::<Secret>(DEPLOYMENT, id).await?;
            Ok(key.is_none_or(|k| k.created <= at))
        })
    }

    fn renewed(&self, id: &str) {
        self.heard.lock().unwrap().remove(id);
        self.wake.notify_one();
    }

    fn removed(&self) {
        self.wake.notify_one();
    }
}

impl Around for FakeRefusals {
    fn refuse(&self, id: &str) {
        self.heard.lock().unwrap().insert(id.into(), now_ms());
        self.wake.notify_one();
    }

    fn keep(&self) -> BoxFuture<'_, ()> {
        let heard = std::mem::take(&mut *self.heard.lock().unwrap());
        self.kept.lock().unwrap().extend(heard);
        Box::pin(async {})
    }

    fn woken(&self) -> BoxFuture<'_, ()> {
        Box::pin(self.wake.notified())
    }
}

/// Checks each promise of `refusals`. `core` is the one that it reads, and
/// `around` is what happens beside it.
pub async fn refusals_contract(core: &Core, refusals: &dyn Refusals, around: &dyn Around) {
    let (one, two) = ("contract-one", "contract-two");
    let refused = async |id: &str| refusals.refused(id).await.unwrap();
    let woken = async |what: &str| {
        tokio::time::timeout(Duration::from_secs(60), around.woken())
            .await
            .unwrap_or_else(|_| panic!("{what}: the Inbox does not look"))
    };
    for id in [one, two] {
        core.set_secret(id, "k-1").await.unwrap();
        assert!(!refused(id).await, "{id}: nobody refused it");
    }

    around.refuse(one);
    around.keep().await;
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
    refusals.renewed(one);
    woken("a new key").await;

    // Heard, not stored yet, and then a new key came.
    around.refuse(one);
    woken("a second refusal").await;
    refusals.renewed(one);
    around.keep().await;
    assert!(!refused(one).await, "that was the key before");
    woken("a new key again").await;

    around.refuse(one);
    around.keep().await;
    woken("a third refusal").await;
    assert!(refused(one).await, "the new key can be refused too");

    refusals.removed();
    woken("a model that is gone").await;
}
