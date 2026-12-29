//! The Ether node as a library: the node config, the running node, and the
//! local socket that the CLI uses to talk to a running node.

// The data has its own crate; its modules keep their names here.
pub use ether_data::{failure, model, sandbox_settings, start_steps, types};

pub mod ado;
pub mod ado_feeds;
pub mod agent_id;
pub mod api;
pub mod app;
pub mod audit;
pub mod authors;
pub mod azure_models;
pub mod certs;
pub mod chat;
pub mod chat_holder;
pub mod chat_kept;
pub mod chat_node;
pub mod chat_session;
pub mod chat_starter;
pub mod chat_startup;
pub mod chat_web;
pub mod chat_window;
pub mod chat_wire;
pub mod checkpoint_key;
pub mod client;
pub mod client_update;
pub mod computers;
pub mod config;
pub mod connections;
pub mod container;
pub mod copilot;
pub mod device_flow;
pub mod directory;
pub mod dispatch;
pub mod egress_ca;
pub mod egress_gw;
pub mod entra_sign_in;
pub mod feeds;
pub mod files;
pub mod first_start;
pub mod forward;
pub mod gateway;
pub mod get;
pub mod git_route;
pub mod github;
pub mod github_app;
pub mod github_manifest;
pub mod github_public;
pub mod github_user;
pub mod handover;
pub mod harness;
pub mod helpers;
pub mod html_text;
pub mod identity;
pub mod import;
pub mod install;
pub mod issuer;
pub mod kept;
pub mod local;
pub mod local_session;
pub mod logo;
pub mod node;
pub mod notice;
pub mod offboard;
pub mod oidc;
pub mod outbox;
pub mod outside;
pub mod pi_models;
pub mod private_feeds;
pub mod problems;
pub mod progress;
pub mod push;
pub mod quick;
pub mod reach;
pub mod recall;
pub mod release;
pub mod remote;
pub mod runner;
pub mod runner_conn;
pub mod runner_protocol;
pub mod runner_token;
pub mod sandbox;
pub mod sandbox_image;
pub mod seed;
pub mod service;
pub mod services;
pub mod spaces;
pub mod speech;
pub mod step_files;
pub mod storage;
pub mod store_key;
pub mod supervised;
pub mod system;
pub mod throttle;
pub mod tools;
pub mod triggers;
pub mod typing;
pub mod update;
pub mod usage;
pub mod web;
pub mod work_source;

pub use config::{CopilotHosts, GitHosts, NetworkKind, NodeConfig, default_data_dir, secure_dir};
pub use local::{LeaseStatus, LocalRequest, LocalResponse, PeerStatus, Status};
pub use node::Node;

/// The error type of the node and the CLI.
pub type Error = Box<dyn std::error::Error + Send + Sync>;

static LOG_FILE: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();

/// Sends the timing lines of a start, a stop and an update also to `path`:
/// the Windows service has no console, so its lines go to `ether.log`.
pub fn log_to_file(path: std::path::PathBuf) {
    let _ = LOG_FILE.set(path);
}

/// A line for the log: to stderr, and to the log file if one is set.
pub fn log_line(line: &str) {
    eprintln!("{line}");
    if let Some(path) = LOG_FILE.get() {
        use std::io::Write;
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
        {
            let _ = writeln!(f, "ether service: {line}");
        }
    }
}
