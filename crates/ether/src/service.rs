//! The node under the Windows service manager (`ether run --service`).
//!
//! `ether install --scope system` creates the service (see
//! [`crate::install::windows`]); this module is what the service runs.

#[cfg(windows)]
pub mod windows {
    //! The entry point of the Windows service.

    use std::ffi::OsString;
    use std::path::PathBuf;
    use std::sync::OnceLock;
    use std::time::Duration;

    use windows_service::service::{
        ServiceControl, ServiceControlAccept, ServiceExitCode, ServiceState, ServiceStatus,
        ServiceType,
    };
    use windows_service::service_control_handler::{self, ServiceControlHandlerResult};
    use windows_service::{define_windows_service, service_dispatcher};

    use crate::Error;
    use crate::install::SERVICE_NAME;

    static DATA: OnceLock<PathBuf> = OnceLock::new();

    /// Hands the process to the service manager. It returns when the
    /// service stops.
    pub fn run_as_service(data: PathBuf) -> Result<(), Error> {
        let _ = DATA.set(data);
        service_dispatcher::start(SERVICE_NAME, ffi_service_main)?;
        Ok(())
    }

    define_windows_service!(ffi_service_main, service_main);

    fn service_main(_args: Vec<OsString>) {
        if let Err(e) = serve() {
            log(&e.to_string());
        }
    }

    fn status(state: ServiceState, accept: ServiceControlAccept, code: u32) -> ServiceStatus {
        ServiceStatus {
            service_type: ServiceType::OWN_PROCESS,
            current_state: state,
            controls_accepted: accept,
            exit_code: ServiceExitCode::Win32(code),
            checkpoint: 0,
            wait_hint: Duration::from_secs(30),
            process_id: None,
        }
    }

    /// StopPending, with a checkpoint that goes up each time and a wait hint
    /// that covers the rest of the hard bound, so the service manager keeps
    /// waiting while the stop goes on.
    fn stopping(checkpoint: u32, rest: Duration) -> ServiceStatus {
        ServiceStatus {
            checkpoint,
            wait_hint: rest + STATUS_EVERY * 2,
            ..status(ServiceState::StopPending, ServiceControlAccept::empty(), 0)
        }
    }

    /// How often the service reports StopPending while the node stops.
    const STATUS_EVERY: Duration = Duration::from_secs(1);

    /// Past the node's own stop bound: if the stop is still not done then,
    /// the process reports Stopped and exits.
    const HARD_MARGIN: Duration = Duration::from_secs(4);

    /// Writes a line to ether.log in the data folder: a service has no
    /// console.
    fn log(line: &str) {
        if let Some(data) = DATA.get() {
            use std::io::Write;
            if let Ok(mut f) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(data.join("ether.log"))
            {
                let _ = writeln!(f, "ether service: {line}");
            }
        }
    }

    fn serve() -> Result<(), Error> {
        crate::update::mark_process_start();
        let began = std::time::Instant::now();
        let data = DATA.get().cloned().ok_or("no data folder")?;
        // The timing lines of the start, the stop and an update.
        crate::log_to_file(data.join("ether.log"));
        let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
        let mut stop_tx = Some(stop_tx);
        let handle = service_control_handler::register(SERVICE_NAME, move |event| match event {
            ServiceControl::Stop | ServiceControl::Shutdown => {
                if let Some(tx) = stop_tx.take() {
                    let _ = tx.send(());
                }
                ServiceControlHandlerResult::NoError
            }
            ServiceControl::Interrogate => ServiceControlHandlerResult::NoError,
            _ => ServiceControlHandlerResult::NotImplemented,
        })?;
        handle.set_service_status(status(
            ServiceState::StartPending,
            ServiceControlAccept::empty(),
            0,
        ))?;
        // Dropped when the service has reported Stopped: the watchdog then
        // has nothing to do.
        let (done, watch) = std::sync::mpsc::channel::<()>();
        let mut watch = Some(watch);
        let rt = tokio::runtime::Runtime::new()?;
        // After a stop for an update: the config and when the stop began,
        // for the restart note that the new version logs.
        let mut note: Option<(crate::NodeConfig, u64)> = None;
        let res = rt.block_on(async {
            let mut cfg = crate::NodeConfig::load(&data)?;
            // The earlier version is back in place: stop with an error so
            // that the recovery actions start it.
            if crate::update::startup(&cfg, crate::update::Supervisor::Scm) {
                return Ok(true);
            }
            let checked = std::time::Instant::now();
            if let Some(note) = crate::harness::check_slots(&mut cfg).await {
                log(&note);
            }
            crate::log_line(&format!(
                "start: the sandbox check took {} ms",
                checked.elapsed().as_millis()
            ));
            let node = crate::Node::start(&data, &cfg, None, ether_trust::SystemWall).await?;
            handle.set_service_status(status(
                ServiceState::Running,
                ServiceControlAccept::STOP | ServiceControlAccept::SHUTDOWN,
                0,
            ))?;
            crate::log_line(&format!(
                "serving {} ms after the process started",
                began.elapsed().as_millis()
            ));
            // A stop from the service manager, or a new version in place
            // (self-update): either way the node stops the same bounded way.
            let restart = tokio::select! {
                _ = stop_rx => false,
                _ = node.restart_requested() => true,
            };

            // The node's stop is bounded; the hard bound past it holds even
            // if the runtime is stuck: a thread of its own reports Stopped
            // and ends the process.
            let hard = cfg.stop_bound() + HARD_MARGIN;
            let started = std::time::Instant::now();
            let stop_began = crate::app::now_ms();
            let mut checkpoint = 1;
            let _ = handle.set_service_status(stopping(checkpoint, hard));
            if let Some(watch) = watch.take() {
                std::thread::spawn(move || {
                    if let Err(std::sync::mpsc::RecvTimeoutError::Timeout) =
                        watch.recv_timeout(hard)
                    {
                        log("the node did not stop in time; the process exits");
                        let _ = handle.set_service_status(status(
                            ServiceState::Stopped,
                            ServiceControlAccept::empty(),
                            1,
                        ));
                        std::process::exit(1);
                    }
                });
            }
            let stop = node.stop();
            tokio::pin!(stop);
            let mut tick =
                tokio::time::interval_at(tokio::time::Instant::now() + STATUS_EVERY, STATUS_EVERY);
            loop {
                tokio::select! {
                    _ = &mut stop => break,
                    _ = tick.tick() => {
                        checkpoint += 1;
                        let rest = hard.saturating_sub(started.elapsed());
                        let _ = handle.set_service_status(stopping(checkpoint, rest));
                    }
                }
            }
            if restart {
                note = Some((cfg, stop_began));
            }
            Ok::<bool, Error>(restart)
        });
        // Tasks that did not end with the node (a blocking call, a
        // connection that the HTTP server let go) must not hold the process.
        let left = std::time::Instant::now();
        rt.shutdown_timeout(Duration::from_secs(1));
        crate::log_line(&format!(
            "stop: the runtime ended in {} ms",
            left.elapsed().as_millis()
        ));
        if let Some((cfg, stop_began)) = &note {
            crate::update::write_restart_note(cfg, *stop_began);
        }
        // A non-zero code is a failure to the service manager, and its
        // recovery actions (`sc failure`, `sc failureflag 1`) start the
        // service again: after an update, that starts the new program, at
        // once with the settings of `install::windows::service_commands`. The
        // watchdog's exit (code 1) restarts it the same way; the update
        // marker is written before the stop starts, so it is kept.
        let code = match &res {
            Ok(false) => 0,
            Ok(true) | Err(_) => 1,
        };
        let res = res.map(|_| ());
        handle.set_service_status(status(
            ServiceState::Stopped,
            ServiceControlAccept::empty(),
            code,
        ))?;
        drop(done);
        res
    }
}
