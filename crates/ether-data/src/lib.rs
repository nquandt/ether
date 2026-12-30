//! The data of Ether: the objects of a space, the commands that write them, the
//! queries that read them, and the small helpers that every part uses.
//!
//! This crate has no network, no node and no HTTP. Code that needs one of them
//! belongs to another crate.

pub mod audit;
pub mod effects;
pub mod failure;
pub mod file_kind;
pub mod log;
pub mod model;
pub mod notice;
pub mod parts;
pub mod quick;
pub mod recall;
pub mod sandbox;
pub mod sandbox_settings;
pub mod saved_files;
pub mod start_steps;
pub mod tool_types;
pub mod types;
pub mod util;
pub mod work_source;
