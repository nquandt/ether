//! The integration tests of the node, as one program. Each file here is a
//! module of it, so the `ether` crate is linked once and not once per file,
//! and all tests run in parallel. A new test file needs a `mod` line below.
//!
//! A test that sets a value of the whole process (`seed::allow`,
//! `update::set_supervisor`) would change the other tests here: it is a
//! program of its own (seed.rs, container_copy.rs, supervised_update.rs; see
//! Cargo.toml).
//!
//! A node of a test takes its settings from `test_node::config`.
//!
//! wiring.txt has the modules that prove how `ether` connects the feature
//! crates. A pull request that changes only such crates runs no other one.
//!
//! What needs a whole node and several features at once is in
//! `crates/ether-e2e`.
//!
//! One file: `cargo test -p ether --test it gate::`.

use ether_nodekit::{fake_azure, fake_entra, test_node};

mod access;
mod ado_enterprise;
mod ado_feeds;
mod api;
mod audit;
mod azure_models;
mod certs;
mod cli;
mod connections;
mod copilot;
mod entra;
mod entra_access;
mod files;
mod gate;
mod gateway;
mod git_route;
mod github_manifest;
mod import;
mod offboard;
mod oidc;
mod outbox;
mod pairing;
mod private_feeds;
mod problems;
mod push;
mod quick;
mod reach;
mod recall;
mod settings;
mod system;
mod tools;
mod triggers;
mod work_source;
