//! The fakes keep the promises that `ether` keeps.

use std::sync::atomic::Ordering;

use ether_local_sessions::testing::{gateway_contract, helpers_contract, stored_run};

use crate::World;

#[tokio::test]
async fn the_fake_gateway_keeps_its_promises() {
    let w = World::new("local-fake-gateway").await;
    let run = stored_run(&w.core, &w.ben, "run-fake-gateway").await;
    gateway_contract(&w.core, &*w.gateway, &w.ben, &run).await;
}

#[tokio::test]
async fn the_fake_helpers_keep_their_promises() {
    let w = World::new("local-fake-helpers").await;
    let run = stored_run(&w.core, &w.ben, "run-fake-helpers").await;
    w.helpers.on.store(true, Ordering::Relaxed);
    let set_on = async |on| w.helpers.on.store(on, Ordering::Relaxed);
    helpers_contract(&*w.helpers, &run, set_on, async || w.helpers.working()).await;
}
