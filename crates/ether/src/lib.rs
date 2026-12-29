//! The Ether node as a library: the node config, the running node, and the
//! local socket that the CLI uses to talk to a running node.

// The data has its own crate; its modules keep their names here.
pub use ether_data::log::{log_line, log_to_file};
pub use ether_data::{failure, model, sandbox_settings, start_steps, types};

// The spaces, the clients of the Git hosts and the sandbox drivers too.
pub use ether_client::{
    chat, chat_holder, chat_kept, chat_node, chat_session, chat_starter, chat_startup, chat_web,
    chat_window, chat_wire, client,
};
pub use ether_config::{config, container, feeds};
pub use ether_core::spaces;
pub use ether_git::{ado, device_flow, github, github_app, html_text};
pub use ether_sandbox::{harness, sandbox};
pub use ether_sign_in::{agent_id, entra_sign_in, oidc};

pub mod ado_feeds;
pub mod api;
pub mod app;
pub mod audit;
pub mod authors;
pub mod azure_models;
pub mod certs;
pub mod checkpoint_key;
pub mod client_program;
pub mod client_update;
pub mod computers;
pub mod connections;
pub mod copilot;
pub mod directory;
pub mod dispatch;
pub mod egress_ca;
pub mod egress_gw;
pub mod files;
pub mod first_start;
pub mod forward;
pub mod gateway;
pub mod get;
pub mod git_route;
pub mod github_manifest;
pub mod github_public;
pub mod github_user;
pub mod handover;
pub mod helpers;
pub mod identity;
pub mod import;
pub mod install;
pub mod issuer;
pub mod kept;
pub mod local;
pub mod local_session;
pub mod logo;
pub mod node;
pub mod node_group;
pub mod notice;
pub mod offboard;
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
pub mod sandbox_image;
pub mod seed;
pub mod service;
pub mod services;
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
