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
//! One file: `cargo test -p ether --test it runpath::`.

#[path = "support/fake_azure.rs"]
mod fake_azure;
#[path = "support/fake_entra.rs"]
mod fake_entra;
#[path = "support/test_node.rs"]
mod test_node;

mod aca_group;
mod access;
mod ado_enterprise;
mod ado_feeds;
mod api;
mod audit;
mod azure_models;
mod certs;
mod checkpoint_key;
mod cli;
mod cluster;
mod connections;
mod copilot;
mod egress;
mod entra;
mod entra_access;
mod files;
mod gate;
mod gateway;
mod get;
mod git_route;
mod githost;
mod github_manifest;
mod import;
mod local;
mod local_session;
mod nodeloss;
mod offboard;
mod oidc;
mod outbox;
mod owner;
mod pairing;
mod private_feeds;
mod problems;
mod push;
mod quick;
mod reach;
mod recall;
mod reconcile;
mod restore;
mod resume;
mod runner;
mod runpath;
mod sandbox_group;
mod sealed_store;
mod services;
mod settings;
mod slow_open;
mod speech;
mod stop;
mod storage;
mod system;
mod takeover;
mod tools;
mod triggers;
mod updates;
mod work_source;
