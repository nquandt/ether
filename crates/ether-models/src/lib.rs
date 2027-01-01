//! The models that runs can use: which ones there are, who may change them,
//! and what Ether needs to call each kind.
//!
//! - A model is a [`Backend`] in the deployment space: a shared one of an
//!   owner, or a personal one with the person's own key or login (`api.rs`).
//! - GitHub Copilot is a personal login: the sign-in is here ([`copilot`]).
//! - The services themselves are in `ether-model-hosts`: GitHub Copilot, Azure
//!   OpenAI, and what Pi must know of each model.
//!
//! This crate makes no model call of a run. `ether-model-gateway` does that.
//!
//! `ether` makes one [`Models`] and gives it to the router of [`routes`].

mod api;
pub mod copilot;
#[cfg(feature = "testing")]
pub mod testing;

pub use api::{BackendPatch, DeviceSignIn, NewBackend, PiLogin, routes};

use std::sync::Arc;

use ether_core::Core;
use ether_core::refusals::is_refused;
use ether_core::spaces::Res;
use ether_data::model::DEPLOYMENT;
use ether_data::types::Backend;
use ether_http::{Gate, HasGate, Rule, Runs};
use ether_model_hosts::ModelHosts;

use copilot::SignIns;

/// The state of the routes.
pub struct Models {
    core: Arc<Core>,
    gate: Arc<Gate>,
    /// The services of the node, the same as those of the gateway.
    hosts: Arc<ModelHosts>,
    /// The sign-ins to GitHub Copilot in progress.
    pub sign_ins: SignIns,
}

impl Models {
    /// `gate` and `hosts` are the ones of the node.
    pub fn new(core: Arc<Core>, gate: Arc<Gate>, hosts: Arc<ModelHosts>) -> Arc<Models> {
        Arc::new(Models {
            core,
            gate,
            sign_ins: SignIns::new(&hosts.copilot),
            hosts,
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
    for b in m.core.spaces.every::<Backend>(DEPLOYMENT, None).await? {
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
