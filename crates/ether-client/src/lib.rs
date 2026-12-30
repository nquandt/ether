//! Ether on a person's own computer: the client of the HTTP API, with its
//! sign-in, the sessions of `ether chat`, and the import from another tool.
//!
//! Nothing here is a part of the node. What the node and the client say to each
//! other is in the crate `ether-api`.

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
pub mod client;
pub mod import;
pub mod program;
pub mod sign_in;
