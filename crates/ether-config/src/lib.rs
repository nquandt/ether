//! The settings of a node: `config.json`, the environment of a container, and
//! the values in them.
//!
//! This crate has no node, no store and no HTTP server. A new setting of a
//! feature goes here; what the feature does with it stays with the feature.

pub mod ado_feeds;
pub mod checkpoint;
pub mod config;
pub mod container;
pub mod feeds;
pub mod github_public;
pub mod ruled;
pub mod updates;

pub use config::{NetworkKind, NodeConfig};
