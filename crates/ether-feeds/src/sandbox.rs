//! What the egress gateway asks of the private feeds.

use std::sync::Arc;
use std::time::Duration;

use axum::extract::Request;
use axum::http::{Method, StatusCode};
use axum::response::Response;
use ether_egress::{
    AdoIdentity, Feed, PrivatePackages, PublicHostCheck, PublicHostDecision, Reader,
};
use ether_git::ado_feeds::AdoFeed;
use ether_git::hosts::GitHosts;

use crate::{AdoFeeds, Found, Open, PrivateFeeds};

/// Both kinds of private feeds, for the sandboxes of one node.
pub struct SandboxFeeds {
    connected: Arc<PrivateFeeds>,
    azure: AdoFeeds,
}

impl SandboxFeeds {
    /// `azure` is the setting `egress.ado_feeds`.
    pub fn new(
        connected: Arc<PrivateFeeds>,
        azure: Vec<AdoFeed>,
        hosts: GitHosts,
    ) -> Arc<SandboxFeeds> {
        // A redirect goes back to the sandbox, so a feed cannot send the node to
        // a host that is not allowed.
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .expect("the HTTP client builds");
        Arc::new(SandboxFeeds {
            connected,
            azure: AdoFeeds::new(azure, hosts, http),
        })
    }
}

#[async_trait::async_trait]
impl PrivatePackages for SandboxFeeds {
    async fn find(
        &self,
        reader: Option<&Reader>,
        host: &str,
        path: &str,
    ) -> Result<ether_egress::Found, String> {
        let found = self.connected.find(reader, host, path).await;
        Ok(match found.map_err(|e| e.to_string())? {
            Found::Feed(open) => ether_egress::Found::Feed(Box::new(Connected {
                feeds: self.connected.clone(),
                open: *open,
            })),
            Found::Closed => ether_egress::Found::Closed,
            Found::None => ether_egress::Found::None,
        })
    }

    async fn public_host(
        &self,
        host: &str,
        reader: Option<&Reader>,
    ) -> Result<PublicHostDecision, String> {
        self.connected
            .public_host(host, reader)
            .await
            .map_err(|e| e.to_string())
    }

    fn azure(&self, host: &str, method: &Method, path: &str) -> Result<bool, (StatusCode, String)> {
        self.azure.check(host, method, path)
    }

    async fn read_azure(
        &self,
        ids: &dyn AdoIdentity,
        sandbox: &str,
        host: &str,
        names: bool,
        req: Request,
    ) -> Response {
        self.azure.read(ids, sandbox, host, names, req).await
    }
}

/// A feed that an owner connected, for one call.
struct Connected {
    feeds: Arc<PrivateFeeds>,
    open: Open,
}

#[async_trait::async_trait]
impl Feed for Connected {
    async fn read(
        &self,
        reader: Option<&Reader>,
        public: &PublicHostCheck,
        req: Request,
    ) -> Response {
        self.feeds.read(reader, &self.open, public, req).await
    }
}
