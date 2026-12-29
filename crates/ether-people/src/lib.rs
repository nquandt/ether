//! The people of a deployment: who may sign in, with which devices, and what
//! happens when they leave.
//!
//! **In.** The first person claims a deployment with an owner code. Others
//! come with an invite, with an approval on a device that is signed in
//! (`pairing.rs`), or with an account of a provider (`oidc.rs`). In a company
//! there is only Microsoft Entra ID: its groups make an owner or a member
//! (`entra.rs`), and Ether reads them again when a session is renewed
//! ([`EntraGroups`]) and before work starts by itself ([`may_start`]).
//!
//! **Signed in.** A session is one device of a person (`devices.rs`). Who asks
//! is decided by [`Gate`], for all features; this crate makes the sessions and
//! ends them.
//!
//! **Out.** An owner removes a person in one step (`removal.rs`). The work and
//! the requests of the person belong to other features: [`Leaving`] says what
//! those must do.
//!
//! `ether` makes one [`People`], gives it to the router of [`routes`], and
//! starts [`run`]. The Microsoft account of a person is in `ether-identity`:
//! a run acts with it, and here a sign-in stores it and a removal deletes it.

mod devices;
mod entra;
mod me;
mod oidc;
mod pairing;
mod removal;
mod session;
mod setup;
#[cfg(feature = "testing")]
pub mod testing;

pub use entra::{EntraGroups, MayStart, may_start};
pub use removal::{No, remove, resume, run};

use std::sync::Arc;

use axum::extract::State;
use ether_core::Core;
use ether_core::spaces::Res;
use ether_http::{Gate, HasGate, Rule, Runs};
use ether_identity::Credentials;
use futures_util::future::BoxFuture;
use utoipa_axum::router::OpenApiRouter;

type S = State<Arc<People>>;

/// The state of the routes and of the removals.
pub struct People {
    core: Arc<Core>,
    gate: Arc<Gate>,
    credentials: Arc<Credentials>,
    leaving: Arc<dyn Leaving>,
}

impl People {
    /// `gate` and `credentials` are those of the node. With an Entra in them it is
    /// a company: then codes, invites and pairings are off.
    pub fn new(
        core: Arc<Core>,
        gate: Arc<Gate>,
        credentials: Arc<Credentials>,
        leaving: Arc<dyn Leaving>,
    ) -> Arc<People> {
        Arc::new(People {
            core,
            gate,
            credentials,
            leaving,
        })
    }
}

impl std::ops::Deref for People {
    type Target = Core;
    fn deref(&self) -> &Core {
        &self.core
    }
}

impl HasGate for People {
    fn gate(&self) -> &Gate {
        &self.gate
    }
}

/// What other features do when a person is removed. `ether` implements it.
/// `testing::leaving_contract` checks the promises.
///
/// A removal calls each of them again until nothing is left to do, also after
/// a restart: so each one can run twice, and the second time changes nothing.
pub trait Leaving: Send + Sync {
    /// Ends a sign-in of `person` at a model provider that still waits, and
    /// forgets the tokens that this node made from an earlier one. What is
    /// stored of it is not its work: the removal deletes that.
    fn forget_model_sign_in(&self, person: &str);

    /// Asks the run to stop. One that no node works on has stopped after this;
    /// for the others the request is stored, and their node does it. A run that
    /// ended stays as it is. `Refused` if there is no such run.
    fn stop_run<'a>(&'a self, space: &'a str, run: &'a str) -> BoxFuture<'a, Res<()>>;

    /// Closes the open request of `person` to join a project of `space`, with no
    /// answer. Without one it does nothing. Requests of others stay open.
    fn close_join_request<'a>(
        &'a self,
        space: &'a str,
        project: &'a str,
        person: &'a str,
    ) -> BoxFuture<'a, Res<()>>;
}

/// Where the requests run. The leader of the deployment answers for a person,
/// so its answer has the write that was just made. The other routes run on the
/// node that gets them.
pub const FORWARD: &[Rule] = &[Rule {
    paths: &["GET /me", "PATCH /me", "/me/space-nodes/*", "/people/**"],
    runs: Runs::Leader { cap: None },
}];

/// The routes, under `/api/v1` of a node.
pub fn routes() -> OpenApiRouter<Arc<People>> {
    OpenApiRouter::new()
        .merge(setup::routes())
        .merge(session::routes())
        .merge(me::routes())
        .merge(devices::routes())
        .merge(pairing::routes())
        .merge(oidc::routes())
        .merge(removal::routes())
}
