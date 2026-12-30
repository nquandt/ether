//! The model services that Ether calls with a credential of its own, and what
//! Pi must know of each model.
//!
//! - GitHub Copilot, with the login of a person ([`copilot`]).
//! - Azure OpenAI, with the managed identity of the node and no key
//!   ([`azure`]).
//! - The table of the models, with their prices ([`pi_models`]).
//!
//! It knows no route, no stored model and no run. `ether` makes one
//! [`ModelHosts`]: the gateway calls the services with it, and `ether-models`
//! signs people in and checks a new model with it.

pub mod azure;
pub mod copilot;
pub mod pi_models;

use std::sync::Arc;
use std::time::Duration;

use azure::AzureModels;
use copilot::{Copilot, CopilotHosts};

/// The model services of a node, with the tokens for them.
pub struct ModelHosts {
    pub copilot: Copilot,
    pub azure: AzureModels,
}

impl ModelHosts {
    /// A model service on Azure that sends nothing for `silence` is gone.
    pub fn new(copilot: CopilotHosts, silence: Duration) -> Arc<ModelHosts> {
        Arc::new(ModelHosts {
            copilot: Copilot::new(copilot),
            azure: AzureModels::new(silence),
        })
    }
}
