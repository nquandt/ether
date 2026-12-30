//! What the tests that start a node share: the settings of a test node.
//!
//! Only tests use this crate. It does not know `ether`, so the tests of `ether`
//! and of `ether-e2e` can both use it. A test that needs no node takes
//! `ether-testkit`.

pub mod test_node;
