//! A program under the Windows service manager. The part that differs is
//! small (where the states go); the order of the states and the bound of a
//! stop are the same code on every OS, so the tests run everywhere.

use std::io;
use std::sync::Arc;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use tokio::sync::oneshot;

pub type Error = Box<dyn std::error::Error + Send + Sync>;

/// A line for the service's log: a service has no console.
pub type Log = Arc<dyn Fn(&str) + Send + Sync>;

type Report = Arc<dyn Fn(State) -> io::Result<()> + Send + Sync>;

/// How often the service reports that it is stopping.
const STATUS_EVERY: Duration = Duration::from_secs(1);

/// What the service manager is told.
#[cfg_attr(not(windows), allow(dead_code))] // only its tests use it there
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Starting,
    Running,
    /// With a checkpoint that goes up each time and a wait hint, so the
    /// service manager keeps waiting while the stop goes on.
    Stopping {
        checkpoint: u32,
        wait_hint: Duration,
    },
    Stopped {
        code: u32,
    },
}

/// The service, for its body (see [`run`]).
pub struct Service {
    report: Report,
    log: Log,
    stop: Option<oneshot::Receiver<()>>,
    done: Option<mpsc::Receiver<()>>,
}

impl Service {
    /// Tells the service manager that the service runs and can be stopped.
    pub fn running(&self) -> io::Result<()> {
        (self.report)(State::Running)
    }

    /// Waits until the service manager asks for a stop.
    pub async fn stop_asked(&mut self) {
        if let Some(rx) = &mut self.stop {
            let _ = rx.await;
            self.stop = None;
        }
    }

    /// Runs `stop` and keeps the service manager waiting meanwhile. If the
    /// service has not ended `hard` from now, also after `stop`, a thread of
    /// its own reports it as stopped and ends the process: that holds even
    /// when the runtime is stuck.
    pub async fn stop_within(&mut self, hard: Duration, stop: impl Future<Output = ()>) {
        let started = Instant::now();
        let mut checkpoint = 1;
        let stopping = |checkpoint, rest: Duration| State::Stopping {
            checkpoint,
            wait_hint: rest + STATUS_EVERY * 2,
        };
        let _ = (self.report)(stopping(checkpoint, hard));
        if let Some(done) = self.done.take() {
            let (report, log) = (self.report.clone(), self.log.clone());
            std::thread::spawn(move || {
                if let Err(mpsc::RecvTimeoutError::Timeout) = done.recv_timeout(hard) {
                    log("the node did not stop in time; the process exits");
                    let _ = report(State::Stopped { code: 1 });
                    std::process::exit(1);
                }
            });
        }
        tokio::pin!(stop);
        let mut tick =
            tokio::time::interval_at(tokio::time::Instant::now() + STATUS_EVERY, STATUS_EVERY);
        loop {
            tokio::select! {
                _ = &mut stop => return,
                _ = tick.tick() => {
                    checkpoint += 1;
                    let rest = hard.saturating_sub(started.elapsed());
                    let _ = (self.report)(stopping(checkpoint, rest));
                }
            }
        }
    }
}

/// Runs `body` between the reports "starting" and "stopped". Its answer is
/// the exit code for the service manager; an error is code 1.
#[cfg_attr(not(windows), allow(dead_code))] // only its tests use it there
fn serve(
    report: Report,
    log: Log,
    stop: oneshot::Receiver<()>,
    body: impl FnOnce(&mut Service) -> Result<u32, Error>,
) -> Result<(), Error> {
    report(State::Starting)?;
    // Dropped when the service has reported that it stopped: the thread of
    // the hard bound then has nothing to do.
    let (done, done_rx) = mpsc::channel::<()>();
    let mut service = Service {
        report: report.clone(),
        log,
        stop: Some(stop),
        done: Some(done_rx),
    };
    let res = body(&mut service);
    let code = *res.as_ref().unwrap_or(&1);
    report(State::Stopped { code })?;
    drop(done);
    res.map(drop)
}

/// The recovery settings of an installed service: what the service manager
/// does when it ends with an error.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Recovery {
    /// After this time with no failure the count starts again (`None`:
    /// never).
    pub reset_secs: Option<u64>,
    /// The delay of the first action.
    pub first_delay_ms: Option<u64>,
}

#[cfg(not(windows))]
mod sys {
    use super::*;

    /// Hands the process to the service manager: `body` runs as the service
    /// `name`. It returns when the service stops.
    pub fn run(
        _name: String,
        _log: Log,
        _body: impl FnOnce(&mut Service) -> Result<u32, Error> + Send + 'static,
    ) -> Result<(), Error> {
        Err("--service is for the Windows service manager only".into())
    }

    /// Reads the recovery settings of a service: `None` if there is no such
    /// service or it cannot be read. Any user may read them, the service
    /// account too.
    pub fn recovery(_name: &str) -> Option<Recovery> {
        None
    }
}

#[cfg(windows)]
mod sys {
    use std::ffi::OsString;
    use std::sync::{Mutex, OnceLock};

    use windows_service::service::{
        ServiceAccess, ServiceControl, ServiceControlAccept, ServiceExitCode,
        ServiceFailureResetPeriod, ServiceState, ServiceStatus, ServiceType,
    };
    use windows_service::service_control_handler::{self, ServiceControlHandlerResult};
    use windows_service::service_manager::{ServiceManager, ServiceManagerAccess};
    use windows_service::{define_windows_service, service_dispatcher};

    use super::*;

    type Body = Box<dyn FnOnce(&mut Service) -> Result<u32, Error> + Send>;

    struct Job {
        name: String,
        log: Log,
        body: Body,
    }

    /// The service manager calls a plain function, so the job waits here.
    static JOB: OnceLock<Mutex<Option<Job>>> = OnceLock::new();

    /// Hands the process to the service manager: `body` runs as the service
    /// `name`. It returns when the service stops.
    pub fn run(
        name: String,
        log: Log,
        body: impl FnOnce(&mut Service) -> Result<u32, Error> + Send + 'static,
    ) -> Result<(), Error> {
        *JOB.get_or_init(Default::default).lock().expect("lock") = Some(Job {
            name: name.clone(),
            log,
            body: Box::new(body),
        });
        service_dispatcher::start(name, ffi_service_main)?;
        Ok(())
    }

    define_windows_service!(ffi_service_main, service_main);

    fn service_main(_args: Vec<OsString>) {
        let job = JOB
            .get()
            .and_then(|j| j.lock().expect("lock").take())
            .expect("`run` sets the job first");
        let log = job.log.clone();
        if let Err(e) = start(job) {
            log(&e.to_string());
        }
    }

    fn start(job: Job) -> Result<(), Error> {
        let (stop_tx, stop_rx) = oneshot::channel::<()>();
        let mut stop_tx = Some(stop_tx);
        let handle = service_control_handler::register(job.name, move |event| match event {
            ServiceControl::Stop | ServiceControl::Shutdown => {
                if let Some(tx) = stop_tx.take() {
                    let _ = tx.send(());
                }
                ServiceControlHandlerResult::NoError
            }
            ServiceControl::Interrogate => ServiceControlHandlerResult::NoError,
            _ => ServiceControlHandlerResult::NotImplemented,
        })?;
        let report: Report = Arc::new(move |s| {
            handle
                .set_service_status(status(s))
                .map_err(io::Error::other)
        });
        serve(report, job.log, stop_rx, job.body)
    }

    fn status(s: State) -> ServiceStatus {
        let (state, code) = match s {
            State::Starting => (ServiceState::StartPending, 0),
            State::Running => (ServiceState::Running, 0),
            State::Stopping { .. } => (ServiceState::StopPending, 0),
            State::Stopped { code } => (ServiceState::Stopped, code),
        };
        let (checkpoint, wait_hint) = match s {
            State::Stopping {
                checkpoint,
                wait_hint,
            } => (checkpoint, wait_hint),
            _ => (0, Duration::from_secs(30)),
        };
        ServiceStatus {
            service_type: ServiceType::OWN_PROCESS,
            current_state: state,
            controls_accepted: if s == State::Running {
                ServiceControlAccept::STOP | ServiceControlAccept::SHUTDOWN
            } else {
                ServiceControlAccept::empty()
            },
            exit_code: ServiceExitCode::Win32(code),
            checkpoint,
            wait_hint,
            process_id: None,
        }
    }

    /// Reads the recovery settings of a service: `None` if there is no such
    /// service or it cannot be read. Any user may read them, the service
    /// account too.
    pub fn recovery(name: &str) -> Option<Recovery> {
        let scm =
            ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT).ok()?;
        let service = scm.open_service(name, ServiceAccess::QUERY_CONFIG).ok()?;
        let actions = service.get_failure_actions().ok()?;
        Some(Recovery {
            reset_secs: match actions.reset_period {
                ServiceFailureResetPeriod::Never => None,
                ServiceFailureResetPeriod::After(d) => Some(d.as_secs()),
            },
            first_delay_ms: actions
                .actions
                .and_then(|a| a.first().map(|a| a.delay.as_millis() as u64)),
        })
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn the_states_are_those_of_the_service_manager() {
            let s = status(State::Running);
            assert_eq!(s.current_state, ServiceState::Running);
            assert!(s.controls_accepted.contains(ServiceControlAccept::STOP));
            let s = status(State::Stopping {
                checkpoint: 3,
                wait_hint: Duration::from_secs(9),
            });
            assert_eq!(s.current_state, ServiceState::StopPending);
            assert_eq!((s.checkpoint, s.wait_hint), (3, Duration::from_secs(9)));
            assert!(s.controls_accepted.is_empty());
            let s = status(State::Stopped { code: 1 });
            assert_eq!(s.current_state, ServiceState::Stopped);
            assert_eq!(s.exit_code, ServiceExitCode::Win32(1));
        }

        #[test]
        fn a_service_that_is_not_there_has_no_recovery() {
            assert_eq!(recovery("ether-no-such-service"), None);
        }
    }
}

pub use sys::{recovery, run};

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// Runs `body` as a service and gives its result and the states that it
    /// reported.
    fn play(
        body: impl FnOnce(&mut Service) -> Result<u32, Error>,
    ) -> (Result<(), Error>, Vec<State>) {
        let states = Arc::new(Mutex::new(vec![]));
        let seen = states.clone();
        let report: Report = Arc::new(move |s| {
            seen.lock().unwrap().push(s);
            Ok(())
        });
        let (stop, stop_rx) = oneshot::channel();
        stop.send(()).unwrap();
        let res = serve(report, Arc::new(|_| {}), stop_rx, body);
        let states = states.lock().unwrap().clone();
        (res, states)
    }

    #[test]
    fn a_stop_keeps_the_service_manager_waiting() {
        let hard = Duration::from_secs(3600);
        let (res, states) = play(|s| {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_time()
                .start_paused(true)
                .build()?;
            rt.block_on(async {
                s.running()?;
                s.stop_asked().await;
                s.stop_within(hard, tokio::time::sleep(Duration::from_millis(2500)))
                    .await;
                Ok(0)
            })
        });
        res.unwrap();
        assert_eq!(states[..2], [State::Starting, State::Running]);
        assert_eq!(states.last(), Some(&State::Stopped { code: 0 }));
        let marks: Vec<u32> = states
            .iter()
            .filter_map(|s| match s {
                State::Stopping {
                    checkpoint,
                    wait_hint,
                } => {
                    assert!(*wait_hint > Duration::ZERO);
                    Some(*checkpoint)
                }
                _ => None,
            })
            .collect();
        assert_eq!(marks, [1, 2, 3]);
    }

    #[test]
    fn the_exit_code_is_the_one_of_the_body_and_1_for_an_error() {
        let (res, states) = play(|_| Ok(7));
        assert!(res.is_ok());
        assert_eq!(states, [State::Starting, State::Stopped { code: 7 }]);
        let (res, states) = play(|_| Err("no config".into()));
        assert_eq!(res.unwrap_err().to_string(), "no config");
        assert_eq!(states, [State::Starting, State::Stopped { code: 1 }]);
    }
}
