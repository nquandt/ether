//! How the nodes of a deployment work together, through the referee.
//!
//! - [`node_record`]: each node writes its certificate, its address and its
//!   free slots there, and takes in the other nodes.
//! - [`leases`]: one lease per space says which node leads it.
//! - [`handover`]: a new copy of a container asks the copy before it for its
//!   leases.
//!
//! Nodes of different versions work on the same records during an update, so
//! the form of a record only gets new fields that an older node can leave out.

pub mod handover;
pub mod leases;
pub mod node_record;
