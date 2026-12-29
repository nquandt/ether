//! How a run works with Ether: one registry of tools in the node.
//!
//! A run calls a tool on its own connection (`ether/<tool name>` with the
//! input as JSON); the gateway gives the call to [`serve`] with the run that
//! the connection belongs to. For each call the node reads again who the run
//! is and what that person or agent may see ([`ether_recall::caller`]), so a person who
//! leaves a project loses it in the middle of a run. Then it finds the row in
//! the registry ([`registry`]), runs it (`read.rs`, `act.rs`) or makes a card
//! that waits for the person (`cards.rs`), and records the call.
//!
//! `ether` makes one [`Tools`], gives it to the router of [`routes`], and
//! connects [`serve`] and [`registry::core`] with the gateway and the runs.

mod act;
mod api;
mod call;
mod cards;
mod read;
pub mod registry;
#[cfg(feature = "testing")]
pub mod testing;

use std::sync::Arc;

use ether_core::Core;
use ether_core::spaces::Res;
use ether_data::tool_types::NodeBrief;
use ether_data::types::Run;
use ether_http::{Gate, HasGate};
use futures_util::future::BoxFuture;
use serde_json::Value;

pub use api::routes;
pub use call::serve;

/// What a run reads about the file that it saved, and where a person sees it.
pub struct Saved {
    pub text: String,
    pub link: String,
}

/// Saves the files that a run shows to people.
///
/// An implementation promises: the file is in the thread of `run` when the
/// answer comes, and the same content under the same name again makes no new
/// version. `input` is the input of the tool with the bytes that the runner
/// adds, not checked yet: `Refused` says what is wrong with it, and nothing
/// is stored; `Unavailable` says that Ether cannot store it now.
pub trait SaveFile: Send + Sync {
    fn save<'a>(&'a self, run: &'a Run, input: &'a Value) -> BoxFuture<'a, Res<Saved>>;
}

/// The computers of this Ether.
///
/// An implementation promises: this computer is in the list and online, and
/// the list is empty where the servers belong to a company, because these are
/// not the computers of a person. A name is all that it says about a place:
/// never an address or a ticket.
pub trait Computers: Send + Sync {
    fn list(&self) -> BoxFuture<'_, Vec<NodeBrief>>;
}

/// The state of the routes and of [`serve`].
pub struct Tools {
    core: Arc<Core>,
    gate: Arc<Gate>,
    files: Arc<dyn SaveFile>,
    computers: Arc<dyn Computers>,
}

impl Tools {
    pub fn new(
        core: Arc<Core>,
        gate: Arc<Gate>,
        files: Arc<dyn SaveFile>,
        computers: Arc<dyn Computers>,
    ) -> Arc<Tools> {
        Arc::new(Tools {
            core,
            gate,
            files,
            computers,
        })
    }
}

impl std::ops::Deref for Tools {
    type Target = Core;
    fn deref(&self) -> &Core {
        &self.core
    }
}

impl HasGate for Tools {
    fn gate(&self) -> &Gate {
        &self.gate
    }
}
