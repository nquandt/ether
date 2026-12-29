//! The keys of a deployment, and how each of its nodes gets them.
//!
//! - [`checkpoint_key`]: the keys that seal saved secret files. A node reads
//!   them from its settings, makes one, or asks another node for them.
//! - [`store_key`]: which of these keys encrypts the stores of the spaces.
//!
//! A key is never in a log, in the referee or in the bucket. This crate has no
//! HTTP route: a key goes only over the mesh, to a node of every space.

pub mod checkpoint_key;
pub mod store_key;
