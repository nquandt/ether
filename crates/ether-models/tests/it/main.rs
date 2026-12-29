//! The tests of the models, as one program. They start no node: the router has
//! a `Core` of `ether-testkit`. The model calls of a run go through the gateway
//! of a node, so their tests are in `crates/ether-e2e/tests/models.rs`.

mod azure;
mod backends;
mod copilot;

use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use ether_core::refusals::keep;
use ether_data::util::now_ms;
use ether_model_hosts::ModelHosts;
use ether_model_hosts::copilot::CopilotHosts;
use ether_models::{Models, routes};
use ether_testkit::{Client, Someone, TestCore, core, gate, person};

/// What a node makes for the routes, an owner and a member.
struct World {
    core: TestCore,
    models: Arc<Models>,
    hosts: Arc<ModelHosts>,
    router: Router,
    ana: Someone,
    ben: Someone,
}

impl World {
    async fn new(name: &str) -> World {
        World::with(name, CopilotHosts::default()).await
    }

    async fn with(name: &str, copilot: CopilotHosts) -> World {
        let core = core(name).await;
        let hosts = ModelHosts::new(copilot, Duration::from_secs(60));
        let models = Models::new(core.clone(), gate(&core), hosts.clone());
        World {
            router: routes().with_state(models.clone()).split_for_parts().0,
            ana: person(&core, "Ana", true).await,
            ben: person(&core, "Ben", false).await,
            core,
            models,
            hosts,
        }
    }

    /// The service refuses the key of the model `id`, and the node stores it.
    async fn refuse(&self, id: &str) {
        self.core.refusals.hear(id, false, now_ms());
        keep(&self.core).await.unwrap();
    }

    fn client(&self, who: &Someone) -> Client {
        Client::direct(self.router.clone()).signed_in(who)
    }
}
