//! The sandboxes of Ether: the groups that make them (microsandbox, Azure
//! Container Apps, host processes for tests), the egress proxy of this
//! machine, and the images with Pi and the runner.
//!
//! A driver knows no node, no space and no HTTP API of Ether. The node decides
//! which run gets a sandbox (`ether_run::runner`, `ether::node_group`).

pub mod harness;
pub mod names;
pub mod sandbox;
pub mod sandbox_image;
pub mod services_image;
