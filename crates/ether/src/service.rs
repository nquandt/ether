//! The node under the Windows service manager (`ether run --service`).
//!
//! `ether install --scope system` creates the service (see
//! [`ether_install::install::windows`]); this module is what the service runs.
//! [`ether_os::service`] talks to the service manager.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use ether_os::service::Service;

use crate::Error;
use ether_install::update::Supervisor;

/// Past the node's own stop bound: if the stop is still not done then,
/// the process reports Stopped and exits.
const HARD_MARGIN: Duration = Duration::from_secs(4);

/// Hands the process to the service manager. It returns when the
/// service stops. `name` is the service's name: `ether`, or an app slot of
/// the supervisor (`ether-app-a`, `ether-app-b`).
pub fn run_as_service(data: PathBuf, name: String, sup: Supervisor) -> Result<(), Error> {
    let log_data = data.clone();
    ether_os::service::run(
        name,
        Arc::new(move |line: &str| log(&log_data, line)),
        move |service| serve(service, &data, sup),
    )
}

/// Writes a line to ether.log in the data folder: a service has no
/// console.
fn log(data: &Path, line: &str) {
    use std::io::Write;
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(data.join("ether.log"))
    {
        let _ = writeln!(f, "ether service: {line}");
    }
}

/// Runs the node until the service stops, and gives the exit code.
fn serve(service: &mut Service, data: &Path, sup: Supervisor) -> Result<u32, Error> {
    ether_install::update::mark_process_start();
    let began = std::time::Instant::now();
    // The timing lines of the start, the stop and an update.
    ether_data::log::log_to_file(data.join("ether.log"));
    let rt = tokio::runtime::Runtime::new()?;
    // After a stop for an update: the config and when the stop began,
    // for the restart note that the new version logs.
    let mut note: Option<(ether_config::config::NodeConfig, u64)> = None;
    let res = rt.block_on(async {
        let mut cfg = ether_config::config::NodeConfig::load(data)?;
        // The earlier version is back in place: stop with an error so
        // that the recovery actions start it.
        if ether_install::update::startup(&cfg, sup) {
            return Ok(true);
        }
        let checked = std::time::Instant::now();
        if let Some(note) = crate::node_group::check_slots(&mut cfg).await {
            log(data, &note);
        }
        ether_data::log::log_line(&format!(
            "start: the sandbox check took {} ms",
            checked.elapsed().as_millis()
        ));
        // Under the Ether supervisor (an app slot): its session first.
        let sup_stop = ether_install::supervised::open_session(sup)?;
        let node = crate::Node::start(data, &cfg, None, ether_trust::SystemWall).await?;
        service.running()?;
        ether_data::log::log_line(&format!(
            "serving {} ms after the process started",
            began.elapsed().as_millis()
        ));
        // A stop from the service manager, or a new version in place
        // (self-update): either way the node stops the same bounded way.
        let restart = tokio::select! {
            _ = service.stop_asked() => false,
            _ = node.restart_requested() => true,
            _ = ether_install::supervised::stopped(sup_stop) => false,
        };

        // The node's stop is bounded; the hard bound past it holds even
        // if the runtime is stuck.
        let stop_began = ether_data::util::now_ms();
        service
            .stop_within(cfg.stop_bound() + HARD_MARGIN, node.stop())
            .await;
        if restart {
            note = Some((cfg, stop_began));
        }
        Ok::<bool, Error>(restart)
    });
    // Tasks that did not end with the node (a blocking call, a
    // connection that the HTTP server let go) must not hold the process.
    let left = std::time::Instant::now();
    rt.shutdown_timeout(Duration::from_secs(1));
    ether_data::log::log_line(&format!(
        "stop: the runtime ended in {} ms",
        left.elapsed().as_millis()
    ));
    if let Some((cfg, stop_began)) = &note
        && sup != Supervisor::Ether
    {
        ether_install::update::write_restart_note(cfg, *stop_began);
    }
    // A non-zero code is a failure to the service manager, and its
    // recovery actions (`sc failure`, `sc failureflag 1`) start the
    // service again: after an update, that starts the new program, at
    // once with the settings of `install::windows::service_commands`. The
    // hard bound's exit (code 1) restarts it the same way; the update
    // marker is written before the stop starts, so it is kept.
    // An app slot of the supervisor stops with 0 for a switch: the
    // supervisor, not the recovery actions, starts the next version.
    Ok(match res? {
        true if sup != Supervisor::Ether => 1,
        _ => 0,
    })
}
