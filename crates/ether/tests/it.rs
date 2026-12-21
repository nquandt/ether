//! The integration tests of the node, as one program. Each file here is a
//! module of it, so the `ether` crate is linked once and not once per file,
//! and all tests run in parallel. A new test file needs a `mod` line below.
//!
//! One file: `cargo test -p ether --test it runpath::`.

#[path = "support/fake_entra.rs"]
mod fake_entra;

mod aca_group;
mod access;
mod ado_enterprise;
mod api;
mod cli;
mod cluster;
mod copilot;
mod egress;
mod entra;
mod gateway;
mod git_route;
mod githost;
mod local;
mod nodeloss;
mod oidc;
mod outbox;
mod owner;
mod pairing;
mod quick;
mod recall;
mod reconcile;
mod resume;
mod runner;
mod runpath;
mod sandbox_group;
mod seed;
mod settings;
mod slow_open;
mod stop;
mod storage;
mod supervised_update;
mod triggers;
mod updates;
