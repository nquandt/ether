//! What the tests that start a node share: the settings of a test node, and a
//! fake Azure and a fake Microsoft Entra.
//!
//! Only tests use this crate. It does not know `ether`, so the tests of `ether`
//! and of `ether-e2e` can both use it. A test that needs no node takes
//! `ether-testkit`.

pub mod fake_azure;
pub mod fake_entra;
pub mod test_node;
