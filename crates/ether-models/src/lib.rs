//! The models that runs can use: which ones there are, who may change them,
//! and what Ether needs to call each kind.
//!
//! - A model is a [`Backend`] in the deployment space: a shared one of an
//!   owner, or a personal one with the person's own key or login (`api.rs`).
//! - GitHub Copilot is a personal login ([`copilot`]).
//! - Azure OpenAI takes the managed identity of the node, and no key
//!   ([`azure`]).
//! - What Pi must know of a model, with its prices, is a table
//!   ([`pi_models`]).
//!
//! This crate makes no model call of a run. The gateway in `ether` does that,
//! with what is here. It also waits for a service that limits its calls.
//!
//! `ether` makes one [`Models`] and gives it to the router of [`routes`].

mod api;
pub mod azure;
pub mod copilot;
pub mod pi_models;
#[cfg(feature = "testing")]
pub mod testing;

pub use api::{BackendPatch, DeviceSignIn, NewBackend, PiLogin, routes};

use std::sync::Arc;
use std::time::Duration;

use ether_core::Core;
use ether_core::refusals::is_refused;
use ether_core::spaces::Res;
use ether_data::model::DEPLOYMENT;
use ether_data::types::Backend;
use ether_http::{Gate, HasGate, Rule, Runs};

use azure::AzureModels;
use copilot::{Copilot, CopilotHosts};

/// The state of the routes, and what the gateway needs for a model call.
pub struct Models {
    core: Arc<Core>,
    gate: Arc<Gate>,
    /// The logins to GitHub Copilot: sign-ins in progress and Copilot tokens.
    pub copilot: Copilot,
    /// Azure OpenAI with the managed identity of the node.
    pub azure: AzureModels,
}

impl Models {
    /// `gate` is the one of the node. A model service on Azure that sends
    /// nothing for `silence` is gone.
    pub fn new(
        core: Arc<Core>,
        gate: Arc<Gate>,
        copilot: CopilotHosts,
        silence: Duration,
    ) -> Arc<Models> {
        Arc::new(Models {
            core,
            gate,
            copilot: Copilot::new(copilot),
            azure: AzureModels::new(silence),
        })
    }
}

impl HasGate for Models {
    fn gate(&self) -> &Gate {
        &self.gate
    }
}

/// Where the requests run.
pub const FORWARD: &[Rule] = &[
    // It also forgets this node's Copilot tokens.
    Rule {
        paths: &["DELETE /backends/*"],
        runs: Runs::Here,
    },
    Rule {
        paths: &["/backends/**"],
        runs: Runs::Leader { cap: None },
    },
];

/// The stored model whose refused key `new` replaces: the same service and
/// person, and the same name if several were refused. It keeps its ID, so the
/// agents and threads that use it go on.
async fn replaced(m: &Models, new: &Backend) -> Res<Option<Backend>> {
    let mut refused = Vec::new();
    for b in m.core.spaces.list::<Backend>(DEPLOYMENT, None).await? {
        let same = (b.kind, &b.person, &b.base_url, &b.provider)
            == (new.kind, &new.person, &new.base_url, &new.provider);
        if same && b.has_secret && is_refused(&m.core, &b.id).await? {
            refused.push(b);
        }
    }
    let named = refused.iter().position(|b| b.name == new.name);
    Ok(match (named, refused.len()) {
        (Some(i), _) => Some(refused.swap_remove(i)),
        (None, 1) => refused.pop(),
        _ => None,
    })
}
