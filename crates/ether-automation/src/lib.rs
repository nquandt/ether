//! What starts work by itself in a project: its schedules, its triggers on new
//! issues and PRs, and the work items that it takes from Azure DevOps.
//!
//! `ether` makes one [`Automation`] and gives it to the router of [`routes`].
//! The loop of the runs in `ether` calls [`triggers::tick`] and
//! [`work_source::tick`]; both do nothing on a node that does not lead the
//! team space. A run that they start is a queued run in the store
//! (`ether-runs`).

mod api;
pub mod outside;
#[cfg(feature = "testing")]
pub mod testing;
pub mod triggers;
pub mod work_source;

pub use api::{NewSchedule, NewTrigger, make_schedule, make_trigger};

use std::sync::Arc;

use ether_core::Core;
use ether_http::{Gate, HasGate, Rule, Runs};
use ether_identity::Credentials;
use futures_util::future::BoxFuture;
use tokio::sync::Notify;
use utoipa_axum::router::OpenApiRouter;

/// The capability of a node that knows the routes of the work items of an
/// outside tool. A leader of an earlier version does not get these requests.
pub const CAP_WORK_SOURCE: &str = "work-source/1";

/// Where the requests run. The other paths of a project follow the rule of
/// all projects in `ether`.
pub const FORWARD: &[Rule] = &[Rule {
    paths: &["/projects/*/work-source/**", "/work/*/source-comments"],
    runs: Runs::Leader {
        cap: Some(CAP_WORK_SOURCE),
    },
}];

/// Whether a schedule or a trigger, which starts work with no session, may
/// start work for a person.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MayStart {
    Yes,
    /// The person has no access any more: nothing starts.
    No,
    /// The access could not be checked for too long. The thread says that the
    /// person must sign in again, and no run starts.
    SignIn,
}

/// Who may have work started for them. The people of the deployment answer.
///
/// An implementation promises: an earlier answer never counts, so a person who
/// lost the access gets [`MayStart::No`] at the next question. With that answer
/// the person is `inactive` in the store: the callers read that first, and ask
/// no more. When it cannot find out, it says [`MayStart::Yes`] only as long as
/// the sign-in permits.
pub trait Starters: Send + Sync {
    fn may_start<'a>(&'a self, person: &'a str) -> BoxFuture<'a, MayStart>;
}

/// The state of the routes and of the two loops.
pub struct Automation {
    core: Arc<Core>,
    gate: Arc<Gate>,
    credentials: Arc<Credentials>,
    starters: Arc<dyn Starters>,
    wake_prs: Arc<Notify>,
}

impl Automation {
    /// `gate` and `credentials` are the ones of the node. `wake_prs` is told
    /// about each event of a PR.
    pub fn new(
        core: Arc<Core>,
        gate: Arc<Gate>,
        credentials: Arc<Credentials>,
        starters: Arc<dyn Starters>,
        wake_prs: Arc<Notify>,
    ) -> Arc<Automation> {
        Arc::new(Automation {
            core,
            gate,
            credentials,
            starters,
            wake_prs,
        })
    }
}

impl std::ops::Deref for Automation {
    type Target = Core;
    fn deref(&self) -> &Core {
        &self.core
    }
}

impl HasGate for Automation {
    fn gate(&self) -> &Gate {
        &self.gate
    }
}

/// The routes, with their part of the API document.
pub fn routes() -> OpenApiRouter<Arc<Automation>> {
    work_source::routes().merge(api::routes())
}
