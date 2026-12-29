//! The Azure DevOps identity of a sandbox, for the private feeds.

use crate::egress_gw::GitConnections;

#[async_trait::async_trait]
impl ether_egress::AdoIdentity for GitConnections {
    async fn authorization(&self, sandbox: &str, org: &str) -> Result<String, String> {
        ether_identity::sandbox::ado_authorization(&self.app.credentials, sandbox, org)
            .await
            .map_err(|e| e.to_string())
    }
}
