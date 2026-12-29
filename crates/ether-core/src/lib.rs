//! The access to the stored data of Ether: each space with its lease, its
//! store in the bucket and the way to its leader, how the store is sealed, and
//! the facts of the node that every feature needs.
//!
//! This crate has no HTTP, no Git host and no sandbox. Code that needs one of
//! them belongs to another crate.

pub mod facts;
pub mod people;
pub mod refusals;
pub mod seal;
pub mod spaces;

pub use facts::Core;
