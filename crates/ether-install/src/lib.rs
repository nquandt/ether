//! How Ether gets onto a computer and stays current: the installer, the
//! doctor, the update of a node and of a computer that only runs `ether chat`.
//!
//! The rules for one OS are data here (paths and commands); the calls to the
//! OS are in `ether-os`. No HTTP server and no run is here: a node gives the
//! updater its facts ([`ether_core::facts::Core`]) and the count of its runs.

pub mod client_program;
pub mod client_update;
pub mod folder;
pub mod install;
pub mod reach;
pub mod release;
pub mod supervised;
pub mod update;

pub type Error = Box<dyn std::error::Error + Send + Sync>;
