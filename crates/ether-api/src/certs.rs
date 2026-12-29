//! The certificates of the nodes, as an owner sees them.

use ether_mesh::Cert;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// The certificate of one node: the newest that the owner signed.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct NodeCert {
    /// The node ID.
    pub node: String,
    pub name: String,
    /// When it ends (ms).
    pub expires: u64,
    /// The certificate as the owner signed it. It holds no secret.
    #[schema(value_type = Object)]
    pub cert: Cert,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct CertsView {
    pub nodes: Vec<NodeCert>,
}

/// A certificate that the owner signed again.
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct Renewal {
    #[schema(value_type = Object)]
    pub cert: Cert,
}
