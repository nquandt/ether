//! The Ether node as a library: the node config, the running node, and the
//! local socket that the CLI uses to talk to a running node.

pub mod ado_feeds;
pub mod api;
pub mod app;
pub mod audit;
pub mod certs;
pub mod checkpoint_key;
pub mod cli;
pub mod computers;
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
pub mod github_public;
pub mod handover;
pub mod helpers;
pub mod import;
pub mod issuer;
pub mod kept;
pub mod local;
pub mod local_session;
pub mod logo;
pub mod node;
pub mod node_group;
pub mod notifications;
pub mod offboard;
pub mod outbox;
pub mod outside;
pub mod private_feeds;
pub mod problems;
pub mod progress;
pub mod quick;
pub mod reach;
pub mod recall;
pub mod remote;
pub mod runner;
pub mod runner_conn;
pub mod runner_protocol;
pub mod runner_token;
pub mod sandbox_image;
pub mod seed;
pub mod service;
pub mod services;
pub mod step_files;
pub mod storage;
pub mod store_key;
pub mod system;
pub mod throttle;
pub mod tools;
pub mod triggers;
pub mod typing;
pub mod usage;
pub mod web;
pub mod work_source;

pub use local::{LeaseStatus, LocalRequest, LocalResponse, PeerStatus, Status};
pub use node::Node;

/// The error type of the node and the CLI.
pub type Error = Box<dyn std::error::Error + Send + Sync>;
