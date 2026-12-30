//! The sandboxes of the runs of a node.
//!
//! - [`slots`] and [`dispatch`]: how many runs the node does at the same time,
//!   and which node takes a run.
//! - [`remote`]: a run through `ether-runner` in a sandbox of the node's group.
//! - [`kept`]: the sandboxes that stay between the turns of their threads.
//! - [`services`]: the services VM of a sandbox, for Docker.
//! - [`group`] and [`sandbox_image`]: the probe and the sweep of the group, and
//!   the image that this computer lacks.
//!
//! What a run does in its sandbox is not here: this crate knows no job.

use std::sync::Arc;

use ether_core::Core;
use ether_runner_link::RunnerLink;
use tokio::sync::Notify;

pub mod dispatch;
pub mod group;
pub mod kept;
pub mod remote;
pub mod sandbox_image;
pub mod services;
pub mod slots;

/// The state that the sandboxes of a node share.
pub struct RunSandboxes {
    pub core: Arc<Core>,
    /// The runs that this node does at the same time, and what it and the
    /// others offer runs.
    pub slots: Arc<slots::Slots>,
    /// The sandboxes that stay between the turns of their threads.
    pub keeper: Arc<kept::Keeper>,
    runner_link: Arc<RunnerLink>,
    wake_runs: Arc<Notify>,
    /// It runs the runs.
    pub gateway: bool,
    control: bool,
    draining: Box<dyn Fn() -> bool + Send + Sync>,
}

/// What a node does, as its sandboxes need to know it.
#[derive(Clone, Copy)]
pub struct Does {
    /// It runs the runs, and serves the sandboxes.
    pub gateway: bool,
    /// It serves the web app and the API.
    pub control: bool,
}

impl RunSandboxes {
    /// `wake_runs` is told when this node can take runs, and `draining` says
    /// that the node waits to update: then it starts nothing new.
    pub fn new(
        core: Arc<Core>,
        slots: Arc<slots::Slots>,
        keeper: Arc<kept::Keeper>,
        runner_link: Arc<RunnerLink>,
        wake_runs: Arc<Notify>,
        does: Does,
        draining: impl Fn() -> bool + Send + Sync + 'static,
    ) -> Arc<RunSandboxes> {
        Arc::new(RunSandboxes {
            core,
            slots,
            keeper,
            runner_link,
            wake_runs,
            gateway: does.gateway,
            control: does.control,
            draining: Box::new(draining),
        })
    }

    /// The node waits to update: it starts nothing new.
    pub fn draining(&self) -> bool {
        (self.draining)()
    }
}

impl std::ops::Deref for RunSandboxes {
    type Target = Core;
    fn deref(&self) -> &Core {
        &self.core
    }
}
