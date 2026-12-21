//! The Ether node as a library: the node config, the running node, and the
//! local socket that the CLI uses to talk to a running node.

pub mod ado;
pub mod api;
pub mod app;
pub mod client;
pub mod config;
pub mod copilot;
pub mod forward;
pub mod gateway;
pub mod github;
pub mod github_app;
pub mod harness;
pub mod install;
pub mod issuer;
pub mod local;
pub mod model;
pub mod node;
pub mod oidc;
pub mod quick;
pub mod recall;
pub mod release;
pub mod runner;
pub mod seed;
pub mod service;
pub mod spaces;
pub mod storage;
pub mod triggers;
pub mod types;
pub mod update;
pub mod web;

pub use config::{CopilotHosts, GitHosts, NetworkKind, NodeConfig, default_data_dir, secure_dir};
pub use local::{LeaseStatus, LocalRequest, LocalResponse, PeerStatus, Status};
pub use node::Node;

/// The error type of the node and the CLI.
pub type Error = Box<dyn std::error::Error + Send + Sync>;
