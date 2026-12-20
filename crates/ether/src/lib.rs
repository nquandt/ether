//! The Ether node as a library: the node config, the running node, and the
//! local socket that the CLI uses to talk to a running node.

pub mod config;
pub mod local;
pub mod node;
pub mod service;

pub use config::{NetworkKind, NodeConfig, default_data_dir, secure_dir};
pub use local::{LeaseStatus, LocalRequest, LocalResponse, PeerStatus, Status};
pub use node::Node;

/// The error type of the node and the CLI.
pub type Error = Box<dyn std::error::Error + Send + Sync>;
