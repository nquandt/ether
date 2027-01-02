//! What people do with the work: the threads with their messages and runs, the
//! quick chats, the work items, the Inbox and the search.
//!
//! `ether` makes one [`Threads`] and gives it to the router of [`routes`].
//! A run that starts here is a queued run in the store (`ether-runs`): a node
//! with a free slot takes it. The node (`ether::ticks`) calls
//! [`quick::sweep`].

mod copy_thread;
mod inbox;
mod items;
mod move_thread;
mod progress;
pub mod quick;
mod runs;
mod search;
#[cfg(feature = "testing")]
pub mod testing;
mod threads;

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use axum::extract::State;
use ether_api::local::Order;
use ether_core::Core;
use ether_data::types::LocalSession;
use ether_http::{Fail, Gate, HasGate};
use tokio::sync::Notify;
use utoipa_axum::router::OpenApiRouter;

/// The terminals of the local sessions: a thread can work on the computer of
/// its person.
///
/// An implementation promises: it gives a terminal only while the session `l`
/// is open, takes orders from the web app, and listens on its newest
/// connection; else the answer is a 409 that says why, and nothing is kept for
/// later.
pub trait Terminals: Send + Sync {
    fn terminal<'a>(
        &'a self,
        thread: &str,
        l: &LocalSession,
    ) -> Result<Box<dyn Terminal + 'a>, Fail>;
}

/// A terminal that listens. It gets the orders in the order of the calls.
pub trait Terminal: Send + Sync {
    fn send(&self, order: Order);
}

/// The information a thread needs to display a refused host safely.
#[derive(Clone, Debug)]
pub struct RefusedHostStatus {
    pub locked: bool,
    pub open: bool,
    /// At least one of the existing settings routes can allow this host.
    pub eligible: bool,
    pub can_allow: bool,
    pub preset: Option<String>,
}

/// Settings lookup kept in the application composition layer, not a feature dependency.
pub trait RefusedHostStatusProvider: Send + Sync {
    fn status<'a>(
        &'a self,
        hosts: &'a [String],
        project: Option<&'a str>,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<RefusedHostStatus>, Fail>> + Send + 'a>>;
}

/// Destroys a kept sandbox after its record is removed by a thread move.
pub trait MovedSandboxDestroyer: Send + Sync {
    fn destroy<'a>(&'a self, id: &'a str) -> Pin<Box<dyn Future<Output = ()> + Send + 'a>>;
}

/// The state of the routes.
pub struct Threads {
    core: Arc<Core>,
    gate: Arc<Gate>,
    terminals: Arc<dyn Terminals>,
    refused_hosts: Arc<dyn RefusedHostStatusProvider>,
    moved_sandboxes: Arc<dyn MovedSandboxDestroyer>,
    wake_runs: Arc<Notify>,
    wake_outbox: Arc<Notify>,
}

type S = State<Arc<Threads>>;

impl Threads {
    /// `wake_runs` is told about a run that must go on or stop at once, and
    /// `wake_outbox` about an effect that is due again.
    pub fn new(
        core: Arc<Core>,
        gate: Arc<Gate>,
        terminals: Arc<dyn Terminals>,
        refused_hosts: Arc<dyn RefusedHostStatusProvider>,
        moved_sandboxes: Arc<dyn MovedSandboxDestroyer>,
        wake_runs: Arc<Notify>,
        wake_outbox: Arc<Notify>,
    ) -> Arc<Threads> {
        Arc::new(Threads {
            core,
            gate,
            terminals,
            refused_hosts,
            moved_sandboxes,
            wake_runs,
            wake_outbox,
        })
    }
}

impl std::ops::Deref for Threads {
    type Target = Core;
    fn deref(&self) -> &Core {
        &self.core
    }
}

impl HasGate for Threads {
    fn gate(&self) -> &Gate {
        &self.gate
    }
}

/// The routes, with their part of the API document.
pub fn routes() -> OpenApiRouter<Arc<Threads>> {
    threads::routes()
        .merge(move_thread::routes())
        .merge(copy_thread::routes())
        .merge(quick::routes())
        .merge(runs::routes())
        .merge(search::routes())
        .merge(items::routes())
        .merge(inbox::routes())
}
