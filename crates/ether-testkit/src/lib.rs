//! What the tests of a feature need in place of a node: a [`Core`] of their
//! own, people who are signed in, an HTTP client, a fake of the other nodes, a
//! fake Azure, a fake Microsoft Entra ([`fake_entra`]) and fake work items of
//! Azure DevOps ([`fake_work_items`]).
//!
//! Only tests use this crate. It never depends on `ether`: a test that needs a
//! whole node belongs to `ether`.
//!
//! [`Core`]: ether_core::Core

mod core;
pub mod fake_azure;
pub mod fake_entra;
pub mod fake_work_items;
mod http;
mod nodes;

pub use crate::core::{
    Someone, TestCore, core, core_grouped, core_on, core_with, membership, person,
};
pub use crate::http::{Client, forwarded, gate, gate_of, serve, serve_on};
pub use crate::nodes::{FakeNodes, NodesWorld, nodes_contract};

use std::time::Duration;

use tokio::time::Instant;

/// How long [`until`] waits before it says that the state never came. A test
/// that passes ends long before it.
pub const GUARD: Duration = Duration::from_secs(60);

/// Waits until `ok` is true, and fails with `what` if it stays false for
/// [`GUARD`]. `what` names the state: "the message is in the thread".
pub async fn until<F: Future<Output = bool>>(what: &str, mut ok: impl FnMut() -> F) {
    let end = Instant::now() + GUARD;
    while !ok().await {
        assert!(
            Instant::now() < end,
            "after {} s this is still not so: {what}",
            GUARD.as_secs()
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}
