//! The end-to-end tests, as one program: each needs a whole node and several
//! features at once. Each file here is a module, so `ether` is linked once and
//! all tests run in parallel. A new test file needs a `mod` line below and a
//! line in groups.txt, which says when it runs on a pull request.
//!
//! A test of one feature belongs to the crate of that feature.
//!
//! A test that sets a value of the whole process would change the other tests
//! here: it is a program of its own, as in `crates/ether/Cargo.toml`.
//!
//! A node of a test takes its settings from `test_node::config`.
//!
//! One file: `cargo test -p ether-e2e --test e2e owner::`.

use ether_nodekit::test_node;
use ether_testkit::{fake_azure, fake_entra};

mod aca_group;
mod ado_enterprise;
mod ado_feeds;
mod automation;
mod certs;
mod checkpoint_key;
mod cluster;
mod dictation;
mod egress;
mod files;
mod gateway;
mod get;
mod git_route;
mod githost;
mod import;
mod local;
mod local_session;
mod models;
mod nodeloss;
mod notifications;
mod owner;
mod people;
mod private_feeds;
mod problems;
mod reach;
mod reconcile;
mod restore;
mod resume;
mod run_tokens;
mod runner;
mod runpath;
mod sandbox_group;
mod sealed_store;
mod services;
mod sessions;
mod slow_open;
mod stop;
mod storage;
mod system;
mod takeover;
mod tools;
mod updates;
mod work;
