//! What the egress gateway (`ether-egress`) gets of the node.

use std::sync::Arc;

use ether_core::spaces::Res;
use ether_egress::settings::EgressConfig;
use ether_egress::{Filters, NodeEgress, Parts};
use ether_feeds::SandboxFeeds;
use ether_sign_in::key_vault::{KeyVault, SecretStore};

use crate::app::App;

/// The egress gateway of a node, with the Git connections of the deployment.
pub fn gateway(app: &App, deployment: &str, cfg: EgressConfig) -> Arc<NodeEgress> {
    NodeEgress::new(parts(app, &cfg), deployment, cfg)
}

/// The parts of a gateway with the settings `cfg`.
pub fn parts(app: &App, cfg: &EgressConfig) -> Parts {
    Parts {
        git: app.git_gateway.clone(),
        packages: SandboxFeeds::new(
            app.private_feeds.clone(),
            cfg.ado_feeds.clone(),
            app.credentials.git_hosts.clone(),
        ),
        filters: Filters::default(),
        vault: Arc::new(|| {
            let env = |k: &str| std::env::var(k).ok();
            let vault = ether_config::container::KeyVaultSettings::from_env(&env)?;
            Ok(vault.map(|s| Box::new(KeyVault::managed(&s.url, &env)) as Box<dyn SecretStore>))
        }),
    }
}

/// The [`ether_run::FeedHosts`] of a node.
pub struct Feeds(pub Arc<ether_feeds::PrivateFeeds>);

#[async_trait::async_trait]
impl ether_run::FeedHosts for Feeds {
    async fn hosts(&self, project: Option<&str>) -> Res<Vec<String>> {
        self.0.hosts(project).await
    }
}
