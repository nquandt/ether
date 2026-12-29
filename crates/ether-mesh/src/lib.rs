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
//! - A node keeps one connection per peer and opens a new stream for each
//!   call, so a call costs one round trip, not a new handshake. A connection
//!   that fails is dropped, and the next call connects again.

mod mesh;
mod peers;
mod ticket;

pub use ether_trust::Cert;
pub use ether_trust::CertBody;
pub use iroh::EndpointAddr;
pub use iroh::EndpointId;
pub use mesh::{
    AppHandler, BodyStream, CAP_HTTP, HttpAnswer, HttpHandler, MEMBER_FILE, Mesh, MeshConfig,
    MeshError, Network, adopt_membership, node_id,
};
pub use peers::Peer;
pub use ticket::{BadTicket, Ticket};

/// How long a page or `ether status` waits for the peers, with
/// [`Mesh::ping_peers`]. The calls go at the same time, so a peer that is off
/// costs this once. A move of the store waits longer: it must not miss a slow
/// peer.
pub const PEER_PING_LIMIT: std::time::Duration = std::time::Duration::from_secs(3);

/// Calls between member nodes, one call per connection (the first form).
/// A node still answers it, for nodes of earlier versions.
pub const NODE_ALPN: &[u8] = b"ether/node/1";

/// Calls between member nodes, many per connection: one stream per call on
/// a connection that the caller keeps per peer.
pub const NODE_ALPN_2: &[u8] = b"ether/node/2";
