//! What `ether-threads` needs from the local sessions.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use ether_api::local::Order;
use ether_data::types::LocalSession;
use ether_http::Fail;
use ether_local_sessions::LocalSessions;
use ether_threads::{
    MovedSandboxDestroyer, RefusedHostStatus, RefusedHostStatusProvider, Terminal,
};

/// The [`ether_threads::Terminals`] of a node.
pub struct Terminals(pub Arc<LocalSessions>);

/// The refused-host settings lookup for a thread, composed with the feed feature.
pub struct RefusedHosts(pub Arc<ether_feeds::PrivateFeeds>);

/// Destroy a kept sandbox after its move command committed.
pub struct MovedSandboxes(pub Arc<ether_run_sandboxes::RunSandboxes>);

impl MovedSandboxDestroyer for MovedSandboxes {
    fn destroy<'a>(&'a self, id: &'a str) -> Pin<Box<dyn Future<Output = ()> + Send + 'a>> {
        Box::pin(async move { self.0.keeper.destroy_moved(id).await })
    }
}

impl RefusedHostStatusProvider for RefusedHosts {
    fn status<'a>(
        &'a self,
        hosts: &'a [String],
        project: Option<&'a str>,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<RefusedHostStatus>, Fail>> + Send + 'a>> {
        Box::pin(async move {
            ether_feeds::refused_public_host_statuses(&self.0, hosts, project)
                .await
                .map(|statuses| {
                    statuses
                        .into_iter()
                        .map(|status| RefusedHostStatus {
                            locked: status.locked,
                            open: status.open,
                            eligible: status.eligible,
                            can_allow: status.eligible && !status.open && !status.locked,
                            preset: status.preset,
                        })
                        .collect()
                })
        })
    }
}

struct One<'a>(ether_local_sessions::Terminal<'a>);

impl Terminal for One<'_> {
    fn send(&self, order: Order) {
        self.0.send(order);
    }
}

impl ether_threads::Terminals for Terminals {
    fn terminal<'a>(
        &'a self,
        thread: &str,
        l: &LocalSession,
    ) -> Result<Box<dyn Terminal + 'a>, Fail> {
        Ok(Box::new(One(self.0.terminal(thread, l)?)))
    }
}
