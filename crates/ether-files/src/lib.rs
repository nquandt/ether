//! Files that a run saves for people: a page, a picture, a report. The
//! thread shows them, with their versions.
//!
//! A run gives a path in its sandbox to `ether_file_save`; the runner reads
//! the file and sends its bytes with the call. The record of each version is
//! an object of the thread; the bytes are pieces in the bucket, next to the
//! step files of the thread (see [`ether_core::pieces`]).
//!
//! What a run saves is untrusted. The node looks at the bytes to say what a
//! file is, and `content` serves it so that nothing in it runs as Ether:
//! see `policy`.
//!
//! `ether` makes one [`Files`], gives it to the router of [`routes`], and calls
//! [`save`] for the tool of a run.

mod api;
mod save;

pub use save::{Saved, demo, link, save};

use std::sync::Arc;

use ether_core::Core;
use ether_http::{Gate, HasGate, Rule, Runs};
use utoipa_axum::router::OpenApiRouter;

/// The capability of a node that serves the files of a thread. A leader of
/// an earlier version does not get these requests.
pub const CAP_FILES: &str = "files/1";

/// Where the requests run.
pub const FORWARD: &[Rule] = &[Rule {
    paths: &["/s/*/threads/*/files/**"],
    runs: Runs::Leader {
        cap: Some(CAP_FILES),
    },
}];

/// The state of the routes.
pub struct Files {
    core: Arc<Core>,
    gate: Arc<Gate>,
}

impl Files {
    /// `gate` is the one of the node.
    pub fn new(core: Arc<Core>, gate: Arc<Gate>) -> Arc<Files> {
        Arc::new(Files { core, gate })
    }
}

impl HasGate for Files {
    fn gate(&self) -> &Gate {
        &self.gate
    }
}

/// The routes, with their part of the API document.
pub fn routes() -> OpenApiRouter<Arc<Files>> {
    api::routes()
}
