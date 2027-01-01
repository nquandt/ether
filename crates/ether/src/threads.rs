//! What `ether-threads` needs from the local sessions.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use ether_api::local::Order;
use ether_data::types::LocalSession;
use ether_http::Fail;
use ether_local_sessions::LocalSessions;
use ether_threads::{RefusedHostStatus, RefusedHostStatusProvider, Terminal};

/// The [`ether_threads::Terminals`] of a node.
pub struct Terminals(pub Arc<LocalSessions>);

/// The refused-host settings lookup for a thread, composed with the feed feature.
pub struct RefusedHosts(pub Arc<ether_feeds::PrivateFeeds>);

impl RefusedHostStatusProvider for RefusedHosts {
    fn status<'a>(
        &'a self,
        host: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<RefusedHostStatus, Fail>> + Send + 'a>> {
        Box::pin(async move {
            let feeds = &self.0;
            let locked = feeds.public_hosts_locked();
            let decision = feeds.public_host(host).await?;
            let open = feeds
                .public_host_names()
                .await?
                .iter()
                .any(|pattern| ether_egress::settings::ruled::host_matches(pattern, host));
            let preset = ether_egress::settings::feeds::PRESETS
                .iter()
                .find(|preset| {
                    preset.hosts.iter().any(|(pattern, _)| {
                        ether_egress::settings::ruled::host_matches(pattern, host)
                    })
                })
                .map(|preset| preset.name.to_string());
            let can_allow = if preset.is_some() {
                !locked && matches!(decision, ether_egress::PublicHostDecision::Closed)
            } else {
                !locked
                    && ether_feeds::public_host_add_check(feeds, host)
                        .await
                        .is_ok()
            };
            Ok(RefusedHostStatus {
                locked,
                open,
                can_allow,
                preset,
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
