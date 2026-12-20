//! Node identity, pairing and node-to-node links over iroh.
//!
//! - A node key in the data folder is the node's identity and address.
//! - A member node makes a pairing ticket: its address and a one-time secret.
//!   The ticket expires and works one time only.
//! - A new node joins with the ticket. Both nodes then list each other as peers.
//! - Node-to-node calls ([`NODE_ALPN`]) are accepted only from peers. iroh proves
//!   the key of the remote node in the handshake.

mod mesh;
mod peers;
mod ticket;

pub use mesh::{Mesh, MeshConfig, MeshError, Network};
pub use peers::Peer;
pub use ticket::{BadTicket, Ticket};

/// Pairing with a one-time ticket. Open to any node that has a valid ticket.
pub const PAIR_ALPN: &[u8] = b"ether/pair/1";
/// Calls between paired nodes.
pub const NODE_ALPN: &[u8] = b"ether/node/1";
