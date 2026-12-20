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
            // A service has no console: the error goes to ether.log in the
            // data folder.
            if let Some(data) = DATA.get() {
                use std::io::Write;
                if let Ok(mut f) = std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(data.join("ether.log"))
                {
                    let _ = writeln!(f, "ether service: {e}");
                }
            }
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

    fn serve() -> Result<(), Error> {
        let data = DATA.get().cloned().ok_or("no data folder")?;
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
        let rt = tokio::runtime::Runtime::new()?;
        let res = rt.block_on(async {
            let cfg = crate::NodeConfig::load(&data)?;
            let node = crate::Node::start(&data, &cfg, None, ether_trust::SystemWall).await?;
            handle.set_service_status(status(
                ServiceState::Running,
                ServiceControlAccept::STOP | ServiceControlAccept::SHUTDOWN,
                0,
            ))?;
            let _ = stop_rx.await;
            handle.set_service_status(status(
                ServiceState::StopPending,
                ServiceControlAccept::empty(),
                0,
            ))?;
            node.stop().await;
            Ok::<(), Error>(())
        });
        let code = if res.is_ok() { 0 } else { 1 };
        handle.set_service_status(status(
            ServiceState::Stopped,
            ServiceControlAccept::empty(),
            code,
        ))?;
        res
    }
}
