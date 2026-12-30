//! The sandbox group of a node: its probe, and the sweep of what no run has.

use std::sync::Arc;

use ether_data::model::DEPLOYMENT;
use ether_sandbox::harness::SandboxKind;
use ether_sandbox::sandbox::{SandboxGroup, sweep};
use tokio::sync::watch;

use crate::RunSandboxes;

/// The work for the sandbox group of a node: at the start, the sandboxes that
/// an earlier process of it left are deleted, and the probe says what the
/// group has. Then the sweep.
pub async fn run(
    app: Arc<RunSandboxes>,
    group: Arc<dyn SandboxGroup>,
    kind: SandboxKind,
    deployment: String,
    node: String,
    mut stopped: watch::Receiver<bool>,
) {
    let lookup = {
        let app = app.clone();
        move |space: String, run: String, sandbox: String| {
            let app = app.clone();
            async move { crate::kept::view(&app, &space, &run, &sandbox).await }
        }
    };
    match sweep::sweep_own(&*group, &deployment, &node, lookup.clone()).await {
        Ok(gone) if !gone.is_empty() => ether_data::log::log_line(&format!(
            "sandboxes of an earlier start removed: {}",
            gone.len()
        )),
        Ok(_) => {}
        Err(e) => eprintln!("the sandbox group: {e}"),
    }
    let shared = match group.probe().await {
        Ok(c) => {
            app.keeper.probed(group.clone(), kind, &c);
            if let Some(mut mine) = app.slots.board.mine() {
                mine.slots = c.max_sandboxes;
                mine.kinds = c.kinds;
                mine.images = c.images;
                app.slots.board.set_mine(mine);
            }
            c.shared
        }
        Err(e) => {
            eprintln!("the sandbox group: {e}");
            false
        }
    };
    app.slots.set_group_shared(shared);
    let mut timer = tokio::time::interval(sweep::SWEEP_EVERY);
    timer.tick().await;
    loop {
        tokio::select! {
            _ = timer.tick() => {}
            _ = stopped.changed() => return,
        }
        // A local group is each node's to sweep. A shared group is the
        // deployment leader's, or, when the leader may be a control-only
        // node (the web app, which has no group), each gateway-only node's:
        // a destroy is idempotent, and the verdict keeps each run's current
        // sandbox. A control-only node sweeps nothing.
        let holds = || app.gateway && (!shared || !app.control || app.spaces.leads(DEPLOYMENT));
        if !holds() {
            continue;
        }
        if let Err(e) = sweep::sweep(&*group, &deployment, lookup.clone(), holds).await {
            eprintln!("the sandbox sweep: {e}");
        }
    }
}
