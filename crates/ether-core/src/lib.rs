//! The access to the stored data of Ether: each space with its lease, its
//! store in the bucket and the way to its leader, how the store is sealed, the
//! bytes of the files of a thread, the facts of the node that every feature
//! needs, and the rules of the work that the run shares with the features.
//!
//! This crate has no HTTP, no Git host and no sandbox. Code that needs one of
//! them belongs to another crate.

pub mod checkpoint;
pub mod facts;
pub mod people;
pub mod pieces;
pub mod refusals;
pub mod seal;
pub mod spaces;
pub mod work;

pub use facts::Core;
