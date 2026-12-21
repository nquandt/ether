//! `ether-supervisor`: the program of the `ether` service in the
//! supervisor layout. `ether install` sets it up; people do not run it by
//! hand. See the library for what it does.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use clap::Parser;
use ether_supervisor::channel::{self, Access, Server};
use ether_supervisor::launch::{ChildLauncher, Launcher};
use ether_supervisor::layout::Layout;
use ether_supervisor::logs::Log;
use ether_supervisor::supervise::{Settings, Supervisor};
use ether_supervisor::{Scope, default_state};

#[derive(Parser, Clone, Debug)]
#[command(name = "ether-supervisor", version)]
struct Args {
    /// The app's data folder.
    #[arg(long)]
    data: PathBuf,
    /// user or system.
    #[arg(long, default_value = "user")]
    scope: Scope,
    /// The program folder (default: this program's folder).
    #[arg(long)]
    program: Option<PathBuf>,
    /// The supervisor's state folder (default: by scope).
    #[arg(long)]
    state: Option<PathBuf>,
    /// The channel (default: by scope).
    #[arg(long)]
    channel: Option<String>,
    /// Run as the Windows service `ether`.
    #[arg(long)]
    service: bool,
    /// The app's account (Unix, system scope; default `ether` or `_ether`).
    #[arg(long)]
    app_user: Option<String>,
    /// Time limits, in milliseconds (for tests).
    #[arg(long, hide = true)]
    ready_timeout_ms: Option<u64>,
    #[arg(long, hide = true)]
    stop_timeout_ms: Option<u64>,
    /// The restart back-off, in milliseconds, comma separated.
    #[arg(long, hide = true, value_delimiter = ',')]
    backoff_ms: Option<Vec<u64>>,
}

fn settings(a: &Args) -> Result<Settings, String> {
    let program = match &a.program {
        Some(p) => p.clone(),
        None => std::env::current_exe()
            .map_err(|e| e.to_string())?
            .parent()
            .ok_or("this program has no folder")?
            .to_path_buf(),
    };
    let state = a
        .state
        .clone()
        .unwrap_or_else(|| default_state(a.scope, &a.data));
    let ch = a
        .channel
        .clone()
        .unwrap_or_else(|| channel::default_name(a.scope == Scope::System, &a.data));
    let mut s = Settings::new(Layout::new(program, state), a.data.clone(), ch);
    if let Some(ms) = a.ready_timeout_ms {
        s.ready_timeout = Duration::from_millis(ms);
    }
    if let Some(ms) = a.stop_timeout_ms {
        s.stop_timeout = Duration::from_millis(ms);
    }
    if let Some(b) = &a.backoff_ms {
        s.backoff = b.iter().map(|ms| Duration::from_millis(*ms)).collect();
    }
    Ok(s)
}

fn access(a: &Args) -> Access {
    match a.scope {
        Scope::User => Access::Owner,
        #[cfg(windows)]
        Scope::System => Access::App {
            services: ether_supervisor::launch::slots::SLOTS
                .iter()
                .map(|s| s.to_string())
                .collect(),
        },
        #[cfg(unix)]
        Scope::System => Access::App {
            group: Some(
                a.app_user
                    .clone()
                    .unwrap_or_else(|| ether_supervisor::app_user().into()),
            ),
        },
    }
}

/// Builds the supervisor with its launcher and runs it. `on_start` gets
/// the event sender (for the service's stop).
fn run(
    a: &Args,
    on_start: impl FnOnce(std::sync::mpsc::Sender<ether_supervisor::supervise::Event>),
) -> Result<(), String> {
    let s = settings(a)?;
    std::fs::create_dir_all(s.layout.logs()).map_err(|e| e.to_string())?;
    let log = Arc::new(Log::new(Some(s.layout.logs().join("supervisor.log"))));
    let server = Server::bind(&s.channel, &access(a)).map_err(|e| format!("{}: {e}", s.channel))?;
    let app_log = Some(s.layout.logs().join("app.log"));
    #[cfg(windows)]
    if a.scope == Scope::System {
        let mut l = ether_supervisor::launch::slots::SlotLauncher::default();
        l.stop_all();
        for c in l.repair() {
            log.line(format!("repaired: {c}"));
        }
        return go(Supervisor::new(s, l, log), server, on_start);
    }
    let user = match a.scope {
        Scope::System if cfg!(unix) => Some(
            a.app_user
                .clone()
                .unwrap_or_else(|| ether_supervisor::app_user().into()),
        ),
        _ => None,
    };
    go(
        Supervisor::new(s, ChildLauncher::new(app_log, user), log),
        server,
        on_start,
    )
}

fn go<L: Launcher>(
    sup: Supervisor<L>,
    server: Server,
    on_start: impl FnOnce(std::sync::mpsc::Sender<ether_supervisor::supervise::Event>),
) -> Result<(), String> {
    sup.serve(server);
    on_start(sup.sender());
    sup.run().map_err(|e| e.to_string())
}

#[cfg(unix)]
fn on_signals(tx: std::sync::mpsc::Sender<ether_supervisor::supervise::Event>) {
    use signal_hook::consts::{SIGINT, SIGTERM};
    match signal_hook::iterator::Signals::new([SIGTERM, SIGINT]) {
        Ok(mut sigs) => {
            std::thread::spawn(move || {
                if sigs.forever().next().is_some() {
                    let _ = tx.send(ether_supervisor::supervise::Event::Shutdown);
                }
            });
        }
        Err(e) => eprintln!("could not watch for signals: {e}"),
    }
}

#[cfg(windows)]
fn on_signals(_tx: std::sync::mpsc::Sender<ether_supervisor::supervise::Event>) {}

fn main() {
    let a = Args::parse();
    #[cfg(windows)]
    if a.service {
        if let Err(e) = service::run(a) {
            eprintln!("ether-supervisor: {e}");
            std::process::exit(1);
        }
        return;
    }
    if a.service && !cfg!(windows) {
        eprintln!("ether-supervisor: --service is for Windows");
        std::process::exit(2);
    }
    if let Err(e) = run(&a, on_signals) {
        eprintln!("ether-supervisor: {e}");
        std::process::exit(1);
    }
}

#[cfg(windows)]
mod service {
    use std::ffi::OsString;
    use std::sync::OnceLock;
    use std::time::Duration;

    use windows_service::service::{
        ServiceControl, ServiceControlAccept, ServiceExitCode, ServiceState, ServiceStatus,
        ServiceType,
    };
    use windows_service::service_control_handler::{self, ServiceControlHandlerResult};
    use windows_service::{define_windows_service, service_dispatcher};

    use super::Args;
    use ether_supervisor::supervise::Event;

    static ARGS: OnceLock<Args> = OnceLock::new();

    define_windows_service!(ffi_service_main, service_main);

    pub fn run(a: Args) -> Result<(), String> {
        let _ = ARGS.set(a);
        service_dispatcher::start(ether_supervisor::SERVICE_NAME, ffi_service_main)
            .map_err(|e| e.to_string())
    }

    fn status(state: ServiceState, code: u32) -> ServiceStatus {
        ServiceStatus {
            service_type: ServiceType::OWN_PROCESS,
            current_state: state,
            controls_accepted: if state == ServiceState::Running {
                ServiceControlAccept::STOP | ServiceControlAccept::SHUTDOWN
            } else {
                ServiceControlAccept::empty()
            },
            exit_code: ServiceExitCode::Win32(code),
            checkpoint: 0,
            wait_hint: Duration::from_secs(60),
            process_id: None,
        }
    }

    fn service_main(_args: Vec<OsString>) {
        let Some(a) = ARGS.get().cloned() else { return };
        let tx_cell: std::sync::Arc<std::sync::Mutex<Option<std::sync::mpsc::Sender<Event>>>> =
            Default::default();
        let cell = tx_cell.clone();
        let handler = move |c| match c {
            ServiceControl::Stop | ServiceControl::Shutdown => {
                if let Some(tx) = cell.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
                    let _ = tx.send(Event::Shutdown);
                }
                ServiceControlHandlerResult::NoError
            }
            ServiceControl::Interrogate => ServiceControlHandlerResult::NoError,
            _ => ServiceControlHandlerResult::NotImplemented,
        };
        let Ok(h) = service_control_handler::register(ether_supervisor::SERVICE_NAME, handler)
        else {
            return;
        };
        let r = super::run(&a, |tx| {
            *tx_cell.lock().unwrap_or_else(|e| e.into_inner()) = Some(tx);
            let _ = h.set_service_status(status(ServiceState::Running, 0));
        });
        let code = match r {
            Ok(()) => 0,
            Err(e) => {
                eprintln!("ether-supervisor: {e}");
                1
            }
        };
        let _ = h.set_service_status(status(ServiceState::Stopped, code));
    }
}
