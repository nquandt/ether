//! The access to the stored data of Ether: each space with its lease, its
//! store in the bucket and the way to its leader, and how the store is sealed.
//!
//! This crate has no HTTP, no Git host and no sandbox. Code that needs one of
//! them belongs to another crate.

pub mod seal;
pub mod spaces;
