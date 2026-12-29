//! What `ether-feeds` needs from the run.

use crate::egress_gw::GitConnections;

#[async_trait::async_trait]
impl ether_feeds::AdoIdentity for GitConnections {
    async fn authorization(&self, sandbox: &str, org: &str) -> Result<String, String> {
        ether_identity::sandbox::ado_authorization(&self.app.credentials, sandbox, org)
            .await
            .map_err(|e| e.to_string())
    }
}
