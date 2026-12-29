//! What `ether-feeds` needs from the other features.

use crate::egress_gw::GitConnections;
use crate::problems::Ctl;

impl ether_feeds::Problems for Ctl {
    fn answered(&self, feed: &str, status: u16) {
        self.status(feed, status);
    }

    fn changed(&self) {
        self.wake();
    }
}

#[async_trait::async_trait]
impl ether_feeds::AdoIdentity for GitConnections {
    async fn authorization(&self, sandbox: &str, org: &str) -> Result<String, String> {
        crate::identity::ado_authorization(&self.app, sandbox, org)
            .await
            .map_err(|e| e.to_string())
    }
}
