//! A run on its node: the placement takes it, starts or adopts its sandbox,
//! drives the harness, saves each step, and ships what it made.
//!
//! - [`runner`]: the placement and the run itself, with a file for each part of
//!   a run: its start, a turn, what it ships, its end, and the texts.
//! - [`typing`]: the sandbox that starts when a person begins to write.
//!
//! What a node does for all its sandboxes is in [`ether_run_sandboxes`]. The
//! tools of the other features and the hosts of the private feeds come in with
//! [`Runs`].

use std::sync::{Arc, OnceLock, Weak};

use ether_api::tools::Tool;
use ether_core::Core;
use ether_core::spaces::Res;
use ether_data::tool_types::Who;
use ether_http::{Gate, HasGate};
use ether_run_sandboxes::RunSandboxes;
use tokio::sync::Notify;

pub mod runner;
pub mod typing;

/// The tools of a run, as the node tells the runner of them.
#[derive(Clone, Copy)]
pub struct Tools {
    /// All tools of a run, with a repository or not.
    pub list: fn(who: Who, repos: bool) -> Vec<Tool>,
    /// How the agent works with them.
    pub rules: fn(who: Who) -> &'static str,
}

/// The private package feeds, as a sandbox needs to know them.
#[async_trait::async_trait]
pub trait FeedHosts: Send + Sync {
    /// The hosts of the feeds that a run of `project` may read.
    async fn hosts(&self, project: Option<&str>) -> Res<Vec<String>>;
}

/// What the runs of a node use of it; its route has it too.
pub struct Runs {
    pub core: Arc<Core>,
    pub gate: Arc<Gate>,
    pub credentials: Arc<ether_identity::Credentials>,
    pub sandboxes: Arc<RunSandboxes>,
    pub helpers: Arc<ether_helpers::Helpers>,
    pub step_files: Arc<ether_checkpoints::StepFiles>,
    pub runner_link: Arc<ether_runner_link::RunnerLink>,
    pub private_feeds: Arc<dyn FeedHosts>,
    pub tools: Tools,
    /// Wakes the placement.
    pub wake_runs: Arc<Notify>,
    /// Told by the placement at each wake of the runs: a run that changed can
    /// have news for a person. A signal wakes one waiter, so it is its own.
    pub wake_notifications: Arc<Notify>,
    /// Wakes the outbox: a run left something for a Git host.
    pub wake_outbox: Arc<Notify>,
    /// Who starts the sandbox of a person who types. None on a node that does
    /// no runs, and while the node starts.
    pub runner: OnceLock<Weak<runner::Runner>>,
}

impl std::ops::Deref for Runs {
    type Target = Core;
    fn deref(&self) -> &Core {
        &self.core
    }
}

impl HasGate for Runs {
    fn gate(&self) -> &Gate {
        &self.gate
    }
}
