//! The connection between a node and the runner in a sandbox.
//!
//! - [`token`]: the token of a runner. It says which sandbox calls, and each
//!   gateway node can check it.
//! - [`expect`] and [`upgrade`]: a run registers what it expects before its
//!   sandbox starts, and the runner then dials in. What it may do comes from
//!   the run and never from the runner.
//!
//! A model call, a Git call and a saved file of the runner go to the crates
//! that serve them, always with the run token and the scope that the run gave.
//! This crate does not know what a run does with an event.

mod conn;
pub mod token;

use std::sync::{Arc, OnceLock};

use ether_checkpoints::StepFiles;
use ether_core::facts::Core;
use ether_egress::GitGateway;
use ether_model_gateway::ModelGateway;
use tokio::sync::Notify;

pub use conn::{Expect, Incoming, Pins, RunnerConn, expect, upgrade};

/// What the connections of the runners on a node need.
pub struct RunnerLink {
    core: Arc<Core>,
    models: Arc<ModelGateway>,
    git: Arc<GitGateway>,
    files: Arc<StepFiles>,
    /// Wakes the placement of the runs: it adopts a sandbox whose runner
    /// connects here.
    wake_runs: Arc<Notify>,
    /// The deployment's runner key, once read (see [`token::key`]).
    key: OnceLock<Vec<u8>>,
}

impl RunnerLink {
    pub fn new(
        core: Arc<Core>,
        models: Arc<ModelGateway>,
        git: Arc<GitGateway>,
        files: Arc<StepFiles>,
        wake_runs: Arc<Notify>,
    ) -> Arc<RunnerLink> {
        Arc::new(RunnerLink {
            core,
            models,
            git,
            files,
            wake_runs,
            key: OnceLock::new(),
        })
    }
}
