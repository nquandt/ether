//! What the server and its clients say to each other over the HTTP API, and the
//! small rules that both of them keep.
//!
//! Only what more than one crate uses is here: a type of the web app alone
//! stays with its route in the crate `ether`.

pub mod certs;
pub mod computers;
pub mod file_names;
pub mod helpers;
pub mod import;
pub mod local;
pub mod secrets;
pub mod setup;
pub mod storage;
pub mod tools;
