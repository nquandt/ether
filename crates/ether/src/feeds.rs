//! What `ether-feeds` needs from the other features.

use std::sync::Arc;

use crate::egress_gw::GitConnections;
use ether_identity::refusals::Refusals;

/// The credentials of the feeds that a server refused.
pub struct Refused(pub Arc<Refusals>);

impl ether_feeds::Problems for Refused {
    fn answered(&self, feed: &str, status: u16) {
        self.0.status(feed, status);
    }

    fn changed(&self) {
        self.0.wake();
    }
}

#[async_trait::async_trait]
impl ether_feeds::AdoIdentity for GitConnections {
    async fn authorization(&self, sandbox: &str, org: &str) -> Result<String, String> {
        ether_identity::sandbox::ado_authorization(&self.app.credentials, sandbox, org)
            .await
            .map_err(|e| e.to_string())
    }
}
