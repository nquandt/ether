//! The import of a project from another tool (see `docs/import.md`): the routes
//! that `ether import apply` writes through (`ether_client::import`). The person
//! must be able to write in the project; everything is written as that person.
//!
//! The ID of each object comes from the project and the ID in the source, so
//! a request that comes again changes nothing. `dry_run` only counts.
//!
//! `ether` makes one [`Import`] and gives it to the router of [`routes`].

mod api;

use std::sync::Arc;

use ether_core::Core;
use ether_http::{Gate, HasGate, Rule, Runs};
use utoipa_axum::router::OpenApiRouter;

/// The capability of a node that knows these paths.
pub const CAP_IMPORT: &str = "import/1";

/// Where the requests run.
pub const FORWARD: &[Rule] = &[Rule {
    paths: &["/projects/*/import/**"],
    runs: Runs::Leader {
        cap: Some(CAP_IMPORT),
    },
}];

/// The state of the routes.
pub struct Import {
    core: Arc<Core>,
    gate: Arc<Gate>,
}

impl Import {
    /// `gate` is the one of the node.
    pub fn new(core: Arc<Core>, gate: Arc<Gate>) -> Arc<Import> {
        Arc::new(Import { core, gate })
    }
}

impl HasGate for Import {
    fn gate(&self) -> &Gate {
        &self.gate
    }
}

/// The routes, with their part of the API document and their limit of a body.
pub fn routes() -> OpenApiRouter<Arc<Import>> {
    api::routes()
}
