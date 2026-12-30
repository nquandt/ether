//! The projects and the agents of a deployment: their lists and settings, and
//! the directory where a person finds a project and asks to join it.
//!
//! `ether` makes one [`Projects`] and gives it to the router of [`routes`].
//! What a tool can do too, a new project and its archive, and what the Inbox
//! does with a request to join, is in `ether-work`.

mod agents;
mod directory;
mod projects;
mod upgrade;

use std::sync::Arc;

use axum::extract::State;
use ether_core::Core;
use ether_http::{Gate, HasGate, Rule, Runs};
use ether_identity::Credentials;
use utoipa_axum::router::OpenApiRouter;

pub use upgrade::assign_agents;

/// The capability of a node that knows the routes of the directory.
pub const CAP_DIRECTORY: &str = "directory/1";

/// Where the requests run. The other paths of a project and of an agent follow
/// the rule of all paths of a space in `ether`.
pub const FORWARD: &[Rule] = &[Rule {
    paths: &["/projects/*/join"],
    runs: Runs::Leader {
        cap: Some(CAP_DIRECTORY),
    },
}];

/// The state of the routes.
pub struct Projects {
    core: Arc<Core>,
    gate: Arc<Gate>,
    credentials: Arc<Credentials>,
}

type S = State<Arc<Projects>>;

impl Projects {
    /// `credentials` are the ones of the node: the check of an agent asks
    /// Azure DevOps with them.
    pub fn new(core: Arc<Core>, gate: Arc<Gate>, credentials: Arc<Credentials>) -> Arc<Projects> {
        Arc::new(Projects {
            core,
            gate,
            credentials,
        })
    }
}

impl std::ops::Deref for Projects {
    type Target = Core;
    fn deref(&self) -> &Core {
        &self.core
    }
}

impl HasGate for Projects {
    fn gate(&self) -> &Gate {
        &self.gate
    }
}

/// The routes, with their part of the API document.
pub fn routes() -> OpenApiRouter<Arc<Projects>> {
    directory::routes()
        .merge(projects::routes())
        .merge(agents::routes())
}
