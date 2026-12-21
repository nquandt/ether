//! Starting and ending the app. The supervisor runs one app at a time
//! through a [`Launcher`]:
//!
//! - [`ChildLauncher`]: a child process; on Linux and macOS in system scope
//!   it runs as the app's account (`ether`, `_ether`), in user scope as the
//!   same user.
//! - `SlotLauncher` (Windows, system scope): the demand-start services
//!   `ether-app-a` and `-b`, which run as their virtual accounts. A start
//!   takes the other slot than the last one; the switch with no downtime
//!   (later) runs both at once.

use std::path::{Path, PathBuf};

/// Called once when the app has ended, with its exit code if it has one.
pub type OnExit = Box<dyn FnOnce(Option<i32>) + Send>;

/// What to start.
#[derive(Clone, Debug)]
pub struct AppSpec {
    pub version: String,
    pub exe: PathBuf,
    /// The arguments every app gets (`run --supervisor ether ...`).
    pub args: Vec<String>,
}

pub trait Launcher: Send {
    /// Starts the app; its process ID. `on_exit` runs when it ends.
    fn start(&mut self, app: &AppSpec, on_exit: OnExit) -> std::io::Result<u32>;
    /// Asks the app to stop, for when it has no session to ask on.
    fn ask_stop(&mut self, pid: u32);
    /// Ends the app now.
    fn kill(&mut self, pid: u32);
    /// Sets the service settings again; what changed.
    fn repair(&mut self) -> Vec<String> {
        vec![]
    }
}

/// The app as a child process.
pub struct ChildLauncher {
    /// Where the app's output goes (rotated before each start).
    pub log: Option<PathBuf>,
    /// The account to run as (Unix, system scope).
    pub user: Option<String>,
    #[cfg(windows)]
    procs: std::collections::HashMap<u32, crate::sys::windows::Process>,
}

impl ChildLauncher {
    pub fn new(log: Option<PathBuf>, user: Option<String>) -> ChildLauncher {
        ChildLauncher {
            log,
            user,
            #[cfg(windows)]
            procs: Default::default(),
        }
    }
}

fn output(log: Option<&Path>) -> (std::process::Stdio, std::process::Stdio) {
    use std::process::Stdio;
    match log.and_then(|l| crate::logs::open(l).ok()) {
        Some(f) => match f.try_clone() {
            Ok(g) => (Stdio::from(f), Stdio::from(g)),
            Err(_) => (Stdio::null(), Stdio::null()),
        },
        None => (Stdio::null(), Stdio::null()),
    }
}

impl Launcher for ChildLauncher {
    fn start(&mut self, app: &AppSpec, on_exit: OnExit) -> std::io::Result<u32> {
        let mut cmd = std::process::Command::new(&app.exe);
        cmd.args(&app.args)
            .stdin(std::process::Stdio::null())
            .current_dir(app.exe.parent().unwrap_or(Path::new(".")));
        let (out, err) = output(self.log.as_deref());
        cmd.stdout(out).stderr(err);
        #[cfg(unix)]
        if let Some(u) = &self.user {
            crate::sys::unix::run_as(&mut cmd, u)?;
        }
        let mut child = cmd.spawn()?;
        let pid = child.id();
        #[cfg(windows)]
        {
            use std::os::windows::io::AsHandle;
            let h = child.as_handle().try_clone_to_owned()?;
            self.procs.retain(|_, p| !p.ended());
            self.procs
                .insert(pid, crate::sys::windows::Process::from_handle(h));
        }
        std::thread::spawn(move || {
            let code = child.wait().ok().and_then(|s| s.code());
            on_exit(code);
        });
        Ok(pid)
    }

    fn ask_stop(&mut self, pid: u32) {
        #[cfg(unix)]
        {
            let _ = nix::sys::signal::kill(
                nix::unistd::Pid::from_raw(pid as i32),
                nix::sys::signal::Signal::SIGTERM,
            );
        }
        #[cfg(windows)]
        {
            // A child with no console has no stop signal: without a
            // session it ends now.
            self.kill(pid);
        }
    }

    fn kill(&mut self, pid: u32) {
        #[cfg(unix)]
        {
            let _ = nix::sys::signal::kill(
                nix::unistd::Pid::from_raw(pid as i32),
                nix::sys::signal::Signal::SIGKILL,
            );
        }
        #[cfg(windows)]
        if let Some(p) = self.procs.get(&pid) {
            let _ = p.terminate();
        }
    }
}

/// The slot services of Windows system scope.
#[cfg(windows)]
pub mod slots {
    use std::ffi::OsString;

    use windows_service::service::{
        ServiceAccess, ServiceErrorControl, ServiceInfo, ServiceStartType, ServiceType,
    };
    use windows_service::service_manager::{ServiceManager, ServiceManagerAccess};

    use super::{AppSpec, Launcher, OnExit};
    use crate::sys::windows::Process;

    /// The two slot services.
    pub const SLOTS: [&str; 2] = ["ether-app-a", "ether-app-b"];

    /// The arguments of a slot's app: the shared ones and the service name.
    pub fn slot_args(app: &AppSpec, slot: &str) -> Vec<String> {
        let mut a = app.args.clone();
        a.extend(["--service".into(), "--service-name".into(), slot.into()]);
        a
    }

    /// The settings of a slot service: demand start, its virtual account.
    pub fn slot_info(app: &AppSpec, slot: &str) -> ServiceInfo {
        ServiceInfo {
            name: OsString::from(slot),
            display_name: OsString::from(format!("Ether app ({slot})")),
            service_type: ServiceType::OWN_PROCESS,
            start_type: ServiceStartType::OnDemand,
            error_control: ServiceErrorControl::Normal,
            executable_path: app.exe.clone(),
            launch_arguments: slot_args(app, slot)
                .into_iter()
                .map(OsString::from)
                .collect(),
            dependencies: vec![],
            account_name: Some(OsString::from(format!(r"NT SERVICE\{slot}"))),
            account_password: None,
        }
    }

    #[derive(Default)]
    pub struct SlotLauncher {
        next: usize,
        procs: std::collections::HashMap<u32, (String, Process)>,
    }

    fn err(e: windows_service::Error) -> std::io::Error {
        std::io::Error::other(e.to_string())
    }

    impl SlotLauncher {
        /// Stops both slots (after a supervisor restart one may still run).
        pub fn stop_all(&mut self) {
            let Ok(m) = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT)
            else {
                return;
            };
            for slot in SLOTS {
                if let Ok(s) =
                    m.open_service(slot, ServiceAccess::STOP | ServiceAccess::QUERY_STATUS)
                    && let Ok(st) = s.query_status()
                    && let Some(pid) = st.process_id
                {
                    let _ = s.stop();
                    if let Ok(p) = Process::open(pid) {
                        let _ = p.wait();
                    }
                }
            }
        }
    }

    impl Launcher for SlotLauncher {
        fn start(&mut self, app: &AppSpec, on_exit: OnExit) -> std::io::Result<u32> {
            let slot = SLOTS[self.next % 2];
            self.next += 1;
            let m = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT)
                .map_err(err)?;
            let s = m
                .open_service(
                    slot,
                    ServiceAccess::CHANGE_CONFIG
                        | ServiceAccess::START
                        | ServiceAccess::QUERY_STATUS,
                )
                .map_err(err)?;
            s.change_config(&slot_info(app, slot)).map_err(err)?;
            s.start::<&str>(&[]).map_err(err)?;
            // StartService returns once the service's process runs its
            // dispatcher, so the status has its process ID.
            let pid =
                s.query_status().map_err(err)?.process_id.ok_or_else(|| {
                    std::io::Error::other(format!("{slot} started with no process"))
                })?;
            let p = Process::open(pid)?;
            let waiter = p.try_clone()?;
            self.procs.insert(pid, (slot.to_string(), p));
            std::thread::spawn(move || {
                let code = waiter.wait().ok().map(|c| c as i32);
                on_exit(code);
            });
            Ok(pid)
        }

        fn ask_stop(&mut self, pid: u32) {
            let Some((slot, _)) = self.procs.get(&pid) else {
                return;
            };
            if let Ok(m) =
                ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT)
                && let Ok(s) = m.open_service(slot, ServiceAccess::STOP)
            {
                let _ = s.stop();
            }
        }

        fn kill(&mut self, pid: u32) {
            if let Some((_, p)) = self.procs.remove(&pid) {
                let _ = p.terminate();
            }
        }

        fn repair(&mut self) -> Vec<String> {
            // The slots' settings are set again at each start. Here: the
            // recovery of the supervisor's own service (LocalSystem may
            // change its own service).
            let mut out = vec![];
            let Ok(m) = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT)
            else {
                return out;
            };
            let Ok(s) = m.open_service(
                crate::SERVICE_NAME,
                ServiceAccess::QUERY_CONFIG | ServiceAccess::CHANGE_CONFIG | ServiceAccess::START,
            ) else {
                return out;
            };
            let want = recovery();
            let have = s.get_failure_actions().ok();
            if have.as_ref().map(|h| (&h.reset_period, &h.actions))
                != Some((&want.reset_period, &want.actions))
                && s.update_failure_actions(want).is_ok()
            {
                out.push(format!("the recovery actions of {}", crate::SERVICE_NAME));
            }
            if s.get_failure_actions_on_non_crash_failures().ok() != Some(true)
                && s.set_failure_actions_on_non_crash_failures(true).is_ok()
            {
                out.push(format!(
                    "the restart on a failed exit of {}",
                    crate::SERVICE_NAME
                ));
            }
            out
        }
    }

    /// The recovery of the supervisor's service: restart at once, then
    /// after 10 s and 60 s; the count goes back to zero after 10 minutes.
    pub fn recovery() -> windows_service::service::ServiceFailureActions {
        use std::time::Duration;
        use windows_service::service::{
            ServiceAction, ServiceActionType, ServiceFailureActions, ServiceFailureResetPeriod,
        };
        let restart = |ms| ServiceAction {
            action_type: ServiceActionType::Restart,
            delay: Duration::from_millis(ms),
        };
        ServiceFailureActions {
            reset_period: ServiceFailureResetPeriod::After(Duration::from_secs(600)),
            reboot_msg: None,
            command: None,
            actions: Some(vec![restart(0), restart(10_000), restart(60_000)]),
        }
    }
}
