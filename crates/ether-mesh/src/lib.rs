//! Node identity and node-to-node links over iroh.
//!
//! - A node key in the data folder is the node's identity and address. iroh
//!   proves the key of the remote node in the TLS handshake.
//! - Membership comes from the owner: a trust root and a node certificate
//!   (see `ether-trust`). Each call carries the caller's certificate, and each
//!   answer carries the callee's. Both sides check them, so a node talks only
//!   to members of its own deployment, in both directions.
//! - Each call also carries the removal entries that the node knows, so a
//!   removal spreads to every node that is called.
//! - A join ticket is only the address of a member node.

mod mesh;
mod peers;
mod ticket;

pub use ether_trust::CertBody;
pub use iroh::EndpointId;
pub use mesh::{AppHandler, Mesh, MeshConfig, MeshError, Network, adopt_membership, node_id};
pub use peers::Peer;
pub use ticket::{BadTicket, Ticket};

/// Calls between member nodes.
pub const NODE_ALPN: &[u8] = b"ether/node/1";
