//! Self-update of a node.
//!
//! The deployment store holds the settings ([`UpdateSettings`]: the source,
//! the policy, the channel and extra trusted keys) and the asks of people
//! ([`UpdateAsk`]: "Check now", "Update now"). Each node checks the source
//! every 6 hours and on "Check now", verifies the signed manifest with a
//! trusted key, picks the archive of its target, downloads and checks it,
//! and stages it in `<program>/staged/<version>/`. When the policy says so
//! (and no run is running here, or after a maximum wait), it takes the
//! update lease of the deployment, so nodes update one at a time, swaps the
//! program files ([`swap`]) and asks the process to exit so the service
//! manager starts the new version. Each node reports its state as a
//! [`NodeUpdate`].
//!
//! See docs/updates.md.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::sync::{Mutex, Notify, oneshot, watch};

use ether_core::facts::Core;
use ether_core::spaces::SpaceError;
use ether_data::model::{Cmd, DEPLOYMENT};
use ether_release::{Channel, Manifest};

pub mod mirror;
pub mod source;
pub mod stage;
pub mod swap;

use ether_operations::updates::{
    ApplyAsk, NodeUpdate, SETTINGS_ID, ServiceKind, UpdateAsk, UpdatePolicy, UpdateSeed,
    UpdateSettings, UpdateState,
};
pub use source::{Offer, Upstream};

/// A check of the source runs this often.
pub const CHECK_EVERY_MS: u64 = 6 * 3600 * 1000;
/// The first check after a start waits this long, so a node that starts
/// and stops often does not ask the source each time.
pub const FIRST_CHECK_AFTER_MS: u64 = 10 * 60 * 1000;
/// How long a node waits for its runs to end before it updates anyway
/// (the runs resume from their last step on another node or after the
/// restart).
pub const IDLE_MAX_WAIT_MS: u64 = 60 * 60 * 1000;
/// The update lease of the deployment: one node updates at a time.
pub const LEASE_ID: &str = "update";
pub const LEASE_TTL_MS: u64 = 30 * 60 * 1000;
/// What a node should do with what the source offers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Want {
    Nothing,
    /// Show that this version is available.
    Notify(String),
    /// Download and stage it, apply later (outside the window).
    Stage(String),
    /// Stage it and apply it now.
    Apply(String),
}

/// The facts a decision needs. Pure, so tests give their own clock.
pub struct Facts<'a> {
    pub current: &'a str,
    pub settings: &'a UpdateSettings,
    pub offered: Option<&'a Manifest>,
    /// Versions that did not start on a node of the deployment.
    pub failed: &'a [String],
    pub ask: Option<&'a ApplyAsk>,
    pub now_ms: u64,
}

fn ver(v: &str) -> Option<semver::Version> {
    semver::Version::parse(v).ok()
}

/// The decision of the policy.
pub fn decide(f: &Facts) -> Want {
    let Some(m) = f.offered else {
        return Want::Nothing;
    };
    let asked = f.ask.is_some_and(|a| a.version == m.version);
    let failed = f.failed.contains(&m.version) && !asked;
    if let UpdatePolicy::Pinned { version } = &f.settings.policy {
        if m.version != *version || f.current == version {
            return Want::Nothing;
        }
        return if failed {
            Want::Notify(m.version.clone())
        } else {
            Want::Apply(m.version.clone())
        };
    }
    if f.settings.channel == Channel::Stable && m.channel == Channel::Preview {
        return Want::Nothing;
    }
    match (ver(&m.version), ver(f.current)) {
        (Some(o), Some(c)) if o > c => {}
        _ => return Want::Nothing,
    }
    if failed {
        return Want::Notify(m.version.clone());
    }
    if asked {
        return Want::Apply(m.version.clone());
    }
    match &f.settings.policy {
        UpdatePolicy::Notify => Want::Notify(m.version.clone()),
        UpdatePolicy::Auto { window } => {
            if window.as_ref().is_none_or(|w| w.contains(f.now_ms)) {
                Want::Apply(m.version.clone())
            } else {
                Want::Stage(m.version.clone())
            }
        }
        UpdatePolicy::Pinned { .. } => unreachable!("handled above"),
    }
}

/// What restarts the node after an update.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Supervisor {
    /// Run by hand (`ether run`, `ether up`, tests): no self-update.
    None,
    /// The Windows service manager (`run --service`): exit with an error,
    /// the recovery actions start it again.
    Scm,
    /// systemd: exit with [`RESTART_EXIT_CODE`]; `Restart=` starts it again.
    Systemd,
    /// launchd: exit with [`RESTART_EXIT_CODE`]; `KeepAlive` starts it again.
    Launchd,
    /// The Windows scheduled task of the user scope: start the new program
    /// detached, then exit.
    Task,
    /// A container platform (`ether node run --container`): the image is the
    /// version. The node never downloads or swaps itself; the platform
    /// starts and restarts it, and a redeploy with a newer image tag updates
    /// it.
    Image,
    /// The Ether supervisor (`--supervisor ether`, the layout that `ether
    /// install` sets up): the app downloads and offers a release over the
    /// supervisor's channel; the supervisor checks it, puts it under
    /// `versions/`, and switches when the app asks. The app exits with 0
    /// when the supervisor stops it.
    Ether,
}

/// The exit code that asks systemd or launchd to start the node again.
pub const RESTART_EXIT_CODE: i32 = 75;

impl std::str::FromStr for Supervisor {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, String> {
        Ok(match s {
            "none" => Supervisor::None,
            "scm" => Supervisor::Scm,
            "systemd" => Supervisor::Systemd,
            "launchd" => Supervisor::Launchd,
            "task" => Supervisor::Task,
            "image" => Supervisor::Image,
            "ether" => Supervisor::Ether,
            _ => return Err(format!("unknown supervisor {s}")),
        })
    }
}

static SUPERVISOR: OnceLock<Supervisor> = OnceLock::new();

/// Set once by the CLI, before the node starts.
pub fn set_supervisor(s: Supervisor) {
    let _ = SUPERVISOR.set(s);
}

pub fn supervisor() -> Supervisor {
    SUPERVISOR.get().copied().unwrap_or(Supervisor::None)
}

/// The folder of the running program: where `ether` and `web/dist` are.
pub fn program_dir() -> Option<PathBuf> {
    std::env::current_exe()
        .ok()?
        .parent()
        .map(|p| p.to_path_buf())
}

/// The program file name on this OS.
pub fn exe_name() -> &'static str {
    ether_os::Os::current().exe_name()
}

/// Runs before the node starts, under a service manager: counts an attempt
/// of a new version, or puts the earlier version back after too many.
/// Returns true when it put the earlier version back: the process should
/// then exit for a restart.
pub fn startup(cfg: &ether_config::NodeConfig, sup: Supervisor) -> bool {
    // Under the Ether supervisor the supervisor counts the starts.
    if matches!(
        sup,
        Supervisor::None | Supervisor::Image | Supervisor::Ether
    ) {
        return false;
    }
    let Some(program) = cfg.update_program.clone().or_else(program_dir) else {
        return false;
    };
    match swap::on_start(&program, env!("CARGO_PKG_VERSION"), exe_name()) {
        Ok(swap::Start::Go) => false,
        Ok(swap::Start::RolledBack(f)) => {
            eprintln!(
                "update: {} did not start {} times; {} is back in place",
                f.version,
                swap::MAX_ATTEMPTS + 1,
                f.back_to
            );
            true
        }
        Err(e) => {
            eprintln!("update: the start check failed: {e}");
            false
        }
    }
}

/// The note that the process which exits for an update leaves in the
/// program folder, so the new version logs how long the node was away.
pub const RESTART_NOTE: &str = "restart-timing.json";

/// When the old process began its stop and when it exited (Unix ms).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RestartTiming {
    pub stop_began: u64,
    pub exited: u64,
}

static PROCESS_START: OnceLock<u64> = OnceLock::new();

/// Called first thing in the process that runs a node: the start of the
/// time to "serving" in the log.
pub fn mark_process_start() {
    let _ = PROCESS_START.set(ether_data::util::now_ms());
}

pub fn process_start() -> Option<u64> {
    PROCESS_START.get().copied()
}

/// The log line of a restart into a new version: the whole time away, and
/// where it went (the stop of the old process, the service manager, the
/// start of the new one up to serving).
pub fn away_line(t: &RestartTiming, process_start: Option<u64>, serving: u64) -> String {
    let ms = |a: u64, b: u64| b.saturating_sub(a);
    match process_start {
        Some(p) => format!(
            "update: the node was away {} ms: stop {} ms, service manager {} ms, start to serving {} ms",
            ms(t.stop_began, serving),
            ms(t.stop_began, t.exited),
            ms(t.exited, p),
            ms(p, serving)
        ),
        None => format!(
            "update: the node was away {} ms (stop {} ms)",
            ms(t.stop_began, serving),
            ms(t.stop_began, t.exited)
        ),
    }
}

/// Ends the process so that the new program runs. `stop_began` (Unix ms)
/// is when the node began to stop for the update; it goes into the
/// [`RESTART_NOTE`].
///
/// - systemd and launchd (Unix): the process replaces itself with the new
///   program (`exec`), with the same arguments and the same process ID.
///   The service manager sees no exit, so neither `RestartSec=` (systemd)
///   nor `ThrottleInterval` (launchd) delays a planned update, and both
///   keep their delay for real crash loops. The node has stopped already:
///   the files, the port and the lock of the data folder are closed on
///   `exec` (Rust opens them close-on-exec). If `exec` fails, the process
///   exits with [`RESTART_EXIT_CODE`] and the service manager starts it.
/// - The Windows scheduled task of the user scope: the new program starts
///   detached first.
/// - The Windows service returns an error status instead (see
///   `service.rs`); its first recovery action restarts it at once.
pub fn exit_for_restart(
    cfg: &ether_config::NodeConfig,
    sup: Supervisor,
    stop_began: Option<u64>,
) -> ! {
    if sup == Supervisor::Ether {
        // The supervisor starts the version it switches to once this
        // process has ended; the app cannot write the program folder.
        std::process::exit(0);
    }
    if let Some(stop_began) = stop_began {
        write_restart_note(cfg, stop_began);
    }
    let program = cfg.update_program.clone().or_else(program_dir);
    if matches!(sup, Supervisor::Systemd | Supervisor::Launchd)
        && let Some(program) = &program
        && let Some(err) = ether_os::process::replace(
            std::process::Command::new(program.join(exe_name())).args(std::env::args_os().skip(1)),
        )
    {
        eprintln!(
            "update: could not run the new program in place ({err}); exiting for the service manager"
        );
    }
    if sup == Supervisor::Task
        && let Some(program) = program
    {
        let mut c = std::process::Command::new(program.join(exe_name()));
        c.args(std::env::args_os().skip(1));
        if let Err(e) = ether_os::process::spawn_detached(&mut c) {
            eprintln!("update: could not start the new program: {e}");
            std::process::exit(1);
        }
        std::process::exit(0);
    }
    std::process::exit(RESTART_EXIT_CODE)
}

/// Leaves the [`RESTART_NOTE`] in the program folder, just before the exit.
pub fn write_restart_note(cfg: &ether_config::NodeConfig, stop_began: u64) {
    let Some(program) = cfg.update_program.clone().or_else(program_dir) else {
        return;
    };
    let note = RestartTiming {
        stop_began,
        exited: ether_data::util::now_ms(),
    };
    if let Ok(raw) = serde_json::to_vec(&note) {
        let _ = std::fs::write(program.join(RESTART_NOTE), raw);
    }
}

/// Reads and deletes the [`RESTART_NOTE`] in `program`.
pub fn take_restart_note(program: &std::path::Path) -> Option<RestartTiming> {
    let path = program.join(RESTART_NOTE);
    let raw = std::fs::read(&path).ok()?;
    let _ = std::fs::remove_file(&path);
    serde_json::from_slice(&raw).ok()
}

#[derive(Default)]
struct Local {
    next_check: u64,
    seen_check: Option<u64>,
    offer: Option<Offer>,
    wait_since: Option<u64>,
    last_error: Option<String>,
    reported: Option<NodeUpdate>,
}

/// The note on the Updates page for a node whose service manager waits
/// before it starts the node again: `current` is whether the settings are
/// those of this version (`None`: not known). The node cannot change them
/// itself: that needs an admin.
pub fn restart_settings(supervisor: Supervisor, current: Option<bool>) -> Option<String> {
    (supervisor == Supervisor::Scm && current == Some(false))
        .then(|| crate::install::doctor::OLD_RESTART.to_string())
}

/// The updater of one node.
pub struct Updater {
    /// The program folder that updates replace.
    pub program: Option<PathBuf>,
    pub exe: &'static str,
    pub target: Option<&'static str>,
    pub supervisor: Supervisor,
    pub upstream: Upstream,
    pub seed: Option<UpdateSeed>,
    client: reqwest::Client,
    local: Mutex<Local>,
    draining: AtomicBool,
    /// The version that the node restarts into, once it is in place.
    restart: watch::Sender<Option<String>>,
    /// See [`NodeUpdate::restart_settings`].
    restart_settings: Option<String>,
    /// What this node does, for the list of the services.
    service: ServiceKind,
    /// The runs on this node now: it waits for them before a restart.
    running: Box<dyn Fn() -> usize + Send + Sync>,
    /// Wakes the node's update loop.
    pub wake: Arc<Notify>,
}

impl Updater {
    pub fn new(
        program: Option<PathBuf>,
        supervisor: Supervisor,
        seed: Option<UpdateSeed>,
        started_ms: u64,
        service: ServiceKind,
        running: Box<dyn Fn() -> usize + Send + Sync>,
    ) -> Updater {
        let (restart, _) = watch::channel(None);
        // A container image is never changed in place: no program folder.
        let program = program.filter(|_| supervisor != Supervisor::Image);
        // Only the Windows service has restart settings that an older
        // install left behind (see `install::windows::service_commands`).
        let restart_settings = restart_settings(
            supervisor,
            (supervisor == Supervisor::Scm)
                .then(crate::install::windows::recovery_current)
                .flatten(),
        );
        Updater {
            program,
            exe: exe_name(),
            target: ether_release::own_target(),
            supervisor,
            upstream: Upstream::default(),
            seed,
            client: reqwest::Client::builder()
                .user_agent(concat!("ether/", env!("CARGO_PKG_VERSION")))
                .build()
                .expect("the HTTP client builds"),
            local: Mutex::new(Local {
                next_check: started_ms + FIRST_CHECK_AFTER_MS,
                ..Local::default()
            }),
            draining: AtomicBool::new(false),
            restart,
            restart_settings,
            service,
            running,
            wake: Arc::default(),
        }
    }

    pub fn client(&self) -> &reqwest::Client {
        &self.client
    }

    /// The node takes no new runs while it waits to update.
    pub fn draining(&self) -> bool {
        self.draining.load(Ordering::SeqCst)
    }

    /// Holds the new version once the node should exit for a restart into
    /// it. The event stream tells the browsers (`restart`), so they show an
    /// update, not a failure.
    pub fn restart_requested(&self) -> watch::Receiver<Option<String>> {
        self.restart.subscribe()
    }

    /// The version that the node restarts into, if it is about to.
    pub fn restarting(&self) -> Option<String> {
        self.restart.borrow().clone()
    }

    /// Asks the node to stop and exit so that its service manager starts
    /// `version`, which is in place already.
    pub fn request_restart(&self, version: &str) {
        self.restart.send_replace(Some(version.to_string()));
    }

    pub async fn settings(&self, core: &Core) -> Result<UpdateSettings, SpaceError> {
        ether_operations::updates::settings(core).await
    }

    /// After the node serves: clear a finished update, release the update
    /// lease, and seed the settings from the install if there are none.
    pub async fn healthy(&self, core: &Core) {
        if self.supervisor == Supervisor::Ether {
            // The supervisor waits for this to finish a switch.
            if let Err(e) = crate::supervised::call(|c| c.ready()).await {
                eprintln!("update: could not tell the supervisor that the node serves: {e}");
            }
        }
        if let Some(program) = &self.program
            && self.supervisor != Supervisor::Ether
        {
            match swap::on_healthy(program, core.version, self.exe) {
                Ok(Some(p)) => {
                    ether_data::log::log_line(&format!("updated from {} to {}", p.from, p.to))
                }
                Ok(None) => {}
                Err(e) => eprintln!("update: clean-up after the start: {e}"),
            }
            if let Some(t) = take_restart_note(program) {
                ether_data::log::log_line(&away_line(
                    &t,
                    process_start(),
                    ether_data::util::now_ms(),
                ));
            }
        }
        let _ = core
            .spaces
            .write(
                DEPLOYMENT,
                Cmd::Lease {
                    id: LEASE_ID.into(),
                    node: core.node_id.clone(),
                    now: ether_data::util::now_ms(),
                    ttl: 0,
                },
            )
            .await;
        if let Some(seed) = &self.seed {
            let mut s = seed.settings();
            s.updated = ether_data::util::now_ms();
            if s.check().is_ok() {
                // Refused when the deployment has settings: they win.
                let _ = core.spaces.insert(DEPLOYMENT, &s).await;
            }
        }
    }

    /// The updates of a node, until `stopped`: a turn each minute, at once on
    /// "Check now" or "Update now" on this node. `started`: the whole start
    /// has worked, so the node is healthy.
    pub async fn run(
        self: Arc<Self>,
        core: Arc<Core>,
        started: oneshot::Receiver<()>,
        mut stopped: watch::Receiver<bool>,
    ) {
        if started.await.is_err() {
            return;
        }
        // A turn ends at a stop: its writes would wait for a
        // ship that no longer comes, and hold the stop for its
        // whole bound. The turn that applies an update
        // publishes its state before it asks for the restart.
        let mut ending = stopped.clone();
        tokio::select! {
            _ = self.healthy(&core) => {}
            _ = ending.wait_for(|s| *s) => return,
        }
        let mut timer = tokio::time::interval(Duration::from_secs(60));
        loop {
            tokio::select! {
                _ = timer.tick() => {}
                _ = self.wake.notified() => {}
                _ = stopped.changed() => return,
            }
            tokio::select! {
                _ = self.tick(&core, ether_data::util::now_ms()) => {}
                _ = ending.wait_for(|s| *s) => return,
            }
        }
    }

    /// Asks the source now, on this node, and reports.
    pub async fn check_now(&self, core: &Core, now: u64) -> NodeUpdate {
        self.tick_inner(core, now, true).await
    }

    /// One turn: check if due, decide, stage, apply. Returns the state.
    pub async fn tick(&self, core: &Core, now: u64) -> NodeUpdate {
        self.tick_inner(core, now, false).await
    }

    async fn tick_inner(&self, core: &Core, now: u64, check_now: bool) -> NodeUpdate {
        let mut l = self.local.lock().await;
        let mut report = NodeUpdate {
            id: core.node_id.clone(),
            name: core.node_name.clone(),
            version: core.version.into(),
            target: self.target.map(String::from),
            supervised: !matches!(self.supervisor, Supervisor::None | Supervisor::Image)
                && self.program.is_some(),
            image: self.supervisor == Supervisor::Image,
            restart_settings: self.restart_settings.clone(),
            service: Some(self.service),
            cert_expires: Some(core.spaces.mesh().cert().expires * 1000),
            ..NodeUpdate::default()
        };
        // The update is already in place. Keep its published report and do not
        // start another turn while the process is waiting to exit.
        if let Some(version) = self.restarting() {
            let mut restarting = l.reported.clone().unwrap_or(report);
            restarting.available = Some(version.clone());
            restarting.state = UpdateState::Applying;
            restarting.detail = Some(format!("restarting into {version}"));
            restarting.error = None;
            return restarting;
        }
        if check_now {
            l.next_check = 0;
        }
        // The settings are in the deployment space. Without its leader, as in
        // the first seconds of a start, there is nothing to check yet: this is
        // no failed update, so it is not kept and not shown.
        // It does not wait for the leader either: the next turn comes.
        if core.spaces.leaderless(DEPLOYMENT) {
            return report;
        }
        let (settings, ask) = match self.asked(core).await {
            Ok(v) => v,
            Err(e) => {
                ether_data::log::log_line(&format!("updates: not checked yet: {e}"));
                return report;
            }
        };
        let res = self
            .turn(core, now, &mut l, &mut report, &settings, &ask)
            .await;
        if let Err(e) = res {
            report.state = UpdateState::Failed;
            report.error = Some(e.clone());
            l.last_error = Some(e);
        }
        if l.reported.as_ref() != Some(&report)
            && core.spaces.put(DEPLOYMENT, &report).await.is_ok()
        {
            l.reported = Some(report.clone());
        }
        report
    }

    /// What the deployment asks: the settings and the last request.
    async fn asked(&self, core: &Core) -> Result<(UpdateSettings, UpdateAsk), String> {
        let settings = self.settings(core).await.map_err(|e| e.to_string())?;
        let ask = core
            .spaces
            .get::<UpdateAsk>(DEPLOYMENT, SETTINGS_ID)
            .await
            .map_err(|e| e.to_string())?
            .unwrap_or_default();
        Ok((settings, ask))
    }

    async fn turn(
        &self,
        core: &Core,
        now: u64,
        l: &mut Local,
        report: &mut NodeUpdate,
        settings: &UpdateSettings,
        ask: &UpdateAsk,
    ) -> Result<(), String> {
        let seen = *l.seen_check.get_or_insert(ask.check);
        if now >= l.next_check || ask.check > seen {
            l.seen_check = Some(ask.check);
            l.next_check = now + CHECK_EVERY_MS;
            l.last_error = None;
            match source::check(&self.client, settings, &self.upstream).await {
                Ok(o) => l.offer = Some(o),
                Err(e) => {
                    l.offer = None;
                    l.last_error = Some(e);
                }
            }
            l.reported = None;
            report.checked = now;
        } else if let Some(r) = &l.reported {
            report.checked = r.checked;
        }
        if let Some(e) = &l.last_error {
            return Err(e.clone());
        }
        let mut failed: Vec<String>;
        let sup_status = if self.supervisor == Supervisor::Ether {
            let st = crate::supervised::call(|c| c.status())
                .await
                .map_err(|e| format!("the supervisor: {e}"))?;
            failed = st.failed.clone();
            report.failed_version = st.failed.last().cloned();
            if let Some(note) = missing_keys_note(&settings.keys, &st.keys) {
                report.detail = Some(note);
            }
            Some(st)
        } else {
            let local_failed = self
                .program
                .as_deref()
                .and_then(|p| swap::failed(p).ok().flatten());
            failed = local_failed.iter().map(|f| f.version.clone()).collect();
            report.failed_version = local_failed.as_ref().map(|f| f.version.clone());
            None
        };
        if let Ok(nodes) = core.spaces.every::<NodeUpdate>(DEPLOYMENT, None).await {
            failed.extend(nodes.into_iter().filter_map(|n| n.failed_version));
        }
        let offered = l.offer.as_ref().map(|o| &o.manifest);
        let want = decide(&Facts {
            current: core.version,
            settings,
            offered,
            failed: &failed,
            ask: ask.apply.as_ref(),
            now_ms: now,
        });
        let version = match &want {
            Want::Nothing => {
                self.draining.store(false, Ordering::SeqCst);
                l.wait_since = None;
                return Ok(());
            }
            Want::Notify(v) | Want::Stage(v) | Want::Apply(v) => v.clone(),
        };
        let offer = l.offer.clone().expect("a decision needs an offer");
        report.available = Some(version.clone());
        report.notes_url = Some(offer.manifest.notes_url.clone());
        if failed.contains(&version) && matches!(want, Want::Notify(_)) {
            report.state = UpdateState::Failed;
            report.error = Some(format!(
                "{version} did not start on a node, which put its earlier version back; \"Update now\" tries it again"
            ));
            return Ok(());
        }
        if matches!(want, Want::Notify(_)) {
            return Ok(());
        }
        if report.image {
            report.detail = Some(format!(
                "this node runs from a container image: redeploy with the image tag {version} to update it"
            ));
            return Ok(());
        }
        let (Some(program), Some(target)) = (&self.program, self.target) else {
            return Err(
                "this node cannot update itself: releases are not built for its OS and CPU".into(),
            );
        };
        if !report.supervised {
            // A node that no service manager runs (a development build,
            // `ether run` by hand) only tells.
            report.detail = Some(
                "no service manager runs this node: install it with `ether install` to update it, or replace the program by hand".into(),
            );
            return Ok(());
        }
        report.state = UpdateState::Downloading;
        if let Some(st) = sup_status {
            return self
                .turn_supervised(core, now, l, report, &offer, &version, &want, target, &st)
                .await;
        }
        if !stage::staged_root(program)
            .join(&version)
            .join(stage::READY)
            .exists()
        {
            // Show the download while it runs.
            let _ = core.spaces.put(DEPLOYMENT, &*report).await;
            l.reported = None;
        }
        let staged = stage::stage(&self.client, &offer, target, program, self.exe).await?;
        report.state = UpdateState::Staged;
        if !matches!(want, Want::Apply(_)) {
            return Ok(());
        }
        report.state = UpdateState::Applying;
        let running = (self.running)();
        if running > 0 {
            self.draining.store(true, Ordering::SeqCst);
            let since = *l.wait_since.get_or_insert(now);
            if now.saturating_sub(since) < IDLE_MAX_WAIT_MS {
                report.detail = Some(format!("waiting for {running} run(s) on this node to end"));
                return Ok(());
            }
        }
        let lease = core
            .spaces
            .write(
                DEPLOYMENT,
                Cmd::Lease {
                    id: LEASE_ID.into(),
                    node: core.node_id.clone(),
                    now,
                    ttl: LEASE_TTL_MS,
                },
            )
            .await;
        match lease {
            Ok(_) => {}
            Err(SpaceError::Refused(why)) => {
                report.detail = Some(format!("another node updates first ({why})"));
                return Ok(());
            }
            Err(e) => return Err(e.to_string()),
        }
        self.draining.store(true, Ordering::SeqCst);
        if let Err(e) = swap::apply(program, &staged, self.exe, core.version, &version) {
            self.draining.store(false, Ordering::SeqCst);
            let _ = core
                .spaces
                .write(
                    DEPLOYMENT,
                    Cmd::Lease {
                        id: LEASE_ID.into(),
                        node: core.node_id.clone(),
                        now,
                        ttl: 0,
                    },
                )
                .await;
            return Err(format!("could not put {version} in place: {e}"));
        }
        report.detail = Some(format!("restarting into {version}"));
        // Publish "applying" while the node is whole: once the stop begins,
        // a write would wait for a ship that no longer comes.
        if core.spaces.put(DEPLOYMENT, &*report).await.is_ok() {
            l.reported = Some(report.clone());
        }
        self.request_restart(&version);
        Ok(())
    }

    /// Takes the update lease once no run holds the node (or the wait is
    /// over). False (with the reason in the report) if the node waits.
    async fn lease(
        &self,
        core: &Core,
        now: u64,
        l: &mut Local,
        report: &mut NodeUpdate,
    ) -> Result<bool, String> {
        let running = (self.running)();
        if running > 0 {
            self.draining.store(true, Ordering::SeqCst);
            let since = *l.wait_since.get_or_insert(now);
            if now.saturating_sub(since) < IDLE_MAX_WAIT_MS {
                report.detail = Some(format!("waiting for {running} run(s) on this node to end"));
                return Ok(false);
            }
        }
        let lease = core
            .spaces
            .write(
                DEPLOYMENT,
                Cmd::Lease {
                    id: LEASE_ID.into(),
                    node: core.node_id.clone(),
                    now,
                    ttl: LEASE_TTL_MS,
                },
            )
            .await;
        match lease {
            Ok(_) => Ok(true),
            Err(SpaceError::Refused(why)) => {
                report.detail = Some(format!("another node updates first ({why})"));
                Ok(false)
            }
            Err(e) => Err(e.to_string()),
        }
    }

    async fn release_lease(&self, core: &Core, now: u64) {
        self.draining.store(false, Ordering::SeqCst);
        let _ = core
            .spaces
            .write(
                DEPLOYMENT,
                Cmd::Lease {
                    id: LEASE_ID.into(),
                    node: core.node_id.clone(),
                    now,
                    ttl: 0,
                },
            )
            .await;
    }

    /// The rest of a turn under the Ether supervisor: download the archive
    /// into the data folder, offer it to the supervisor (which checks it
    /// again with its own keys and puts it under `versions/`), then, with
    /// the update lease, ask for the switch. The supervisor stops this app
    /// and starts the new version; if that version does not report ready in
    /// time, it starts this one again and marks the other failed.
    #[allow(clippy::too_many_arguments)]
    async fn turn_supervised(
        &self,
        core: &Core,
        now: u64,
        l: &mut Local,
        report: &mut NodeUpdate,
        offer: &Offer,
        version: &str,
        want: &Want,
        target: &str,
        st: &ether_supervisor::proto::Status,
    ) -> Result<(), String> {
        if !st.versions.iter().any(|v| v == version) {
            // Show the download while it runs.
            let _ = core.spaces.put(DEPLOYMENT, &*report).await;
            l.reported = None;
            let a = stage::select(offer, target)?;
            let dir = core.data_dir.join("update");
            std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
            let archive = dir.join(ether_release::archive_name(version, target));
            stage::download(&self.client, &offer.locate(&a.url), &archive, a).await?;
            let (raw, sig, arc) = (offer.raw.clone(), offer.sig.clone(), archive.clone());
            let r = crate::supervised::call(move |c| c.offer(&raw, &sig, &arc)).await;
            let _ = std::fs::remove_file(&archive);
            r.map_err(|e| format!("the supervisor did not take {version}: {e}"))?;
        }
        report.state = UpdateState::Staged;
        if !matches!(want, Want::Apply(_)) {
            return Ok(());
        }
        report.state = UpdateState::Applying;
        if !self.lease(core, now, l, report).await? {
            return Ok(());
        }
        self.draining.store(true, Ordering::SeqCst);
        report.detail = Some(format!("restarting into {version}"));
        // Publish "applying" while the node is whole (see `turn`).
        if core.spaces.put(DEPLOYMENT, &*report).await.is_ok() {
            l.reported = Some(report.clone());
        }
        let v = version.to_string();
        if let Err(e) = crate::supervised::call(move |c| c.switch(&v)).await {
            self.release_lease(core, now).await;
            return Err(format!("the supervisor did not switch to {version}: {e}"));
        }
        self.request_restart(version);
        Ok(())
    }
}

/// The note for a deployment key that the supervisor does not trust: the
/// app may not add keys to the supervisor (it could write them), an admin
/// does.
pub fn missing_keys_note(deployment: &[String], supervisor: &[String]) -> Option<String> {
    let missing: Vec<&String> = deployment
        .iter()
        .filter(|k| {
            let k = k.trim();
            !k.is_empty() && !supervisor.iter().any(|s| s == k)
        })
        .collect();
    if missing.is_empty() {
        return None;
    }
    let cmds: Vec<String> = missing
        .iter()
        .map(|k| format!("`ether install --update-key {}`", k.trim()))
        .collect();
    Some(format!(
        "the supervisor does not trust the deployment's key{} yet, so it refuses releases signed only with {}: an admin runs {} on this computer",
        if missing.len() == 1 { "" } else { "s" },
        if missing.len() == 1 { "it" } else { "them" },
        cmds.join(" and ")
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ether_operations::updates::{UpdateSource, Window, parse_policy, parse_source};
    use ether_release::{Artifact, TARGETS};
    use ether_testkit::core as test_core;

    #[test]
    fn a_new_ask_has_the_id_that_the_node_reads() {
        assert_eq!(UpdateAsk::default().id, SETTINGS_ID);
    }

    #[test]
    fn a_deployment_key_that_the_supervisor_lacks_names_the_install_command() {
        let k = "rFSZuQ/bzAnesU38ptQaUYMjzBf7yyCBLwhhwufS+u0=".to_string();
        assert_eq!(
            missing_keys_note(std::slice::from_ref(&k), std::slice::from_ref(&k)),
            None
        );
        assert_eq!(missing_keys_note(&[], &[]), None);
        let n = missing_keys_note(&["AAAA".into()], &[k]).unwrap();
        assert!(n.contains("`ether install --update-key AAAA`"), "{n}");
        assert_eq!("ether".parse::<Supervisor>(), Ok(Supervisor::Ether));
    }

    fn manifest(v: &str) -> Manifest {
        Manifest {
            version: v.into(),
            channel: Channel::of(v),
            published: "2026-12-20T00:00:00Z".into(),
            notes_url: "n".into(),
            artifacts: vec![Artifact {
                target: TARGETS[0].into(),
                url: "a".into(),
                sha256: "0".repeat(64),
                size: 1,
            }],
        }
    }

    fn settings(policy: UpdatePolicy, channel: Channel) -> UpdateSettings {
        UpdateSettings {
            policy,
            channel,
            ..UpdateSettings::default()
        }
    }

    /// 2026-12-20 at `h:m` UTC, in ms.
    fn at(h: u64, m: u64) -> u64 {
        (1_797_724_800 + h * 3600 + m * 60) * 1000
    }

    fn want(cur: &str, s: &UpdateSettings, offered: &str, now: u64) -> Want {
        let m = manifest(offered);
        decide(&Facts {
            current: cur,
            settings: s,
            offered: Some(&m),
            failed: &[],
            ask: None,
            now_ms: now,
        })
    }

    #[test]
    fn notify_shows_a_newer_version_and_waits_for_update_now() {
        let s = settings(UpdatePolicy::Notify, Channel::Stable);
        assert_eq!(
            want("0.1.0", &s, "0.2.0", at(12, 0)),
            Want::Notify("0.2.0".into())
        );
        assert_eq!(want("0.2.0", &s, "0.2.0", at(12, 0)), Want::Nothing);
        // Never down without a pin.
        assert_eq!(want("0.3.0", &s, "0.2.0", at(12, 0)), Want::Nothing);
        let m = manifest("0.2.0");
        let ask = ApplyAsk {
            version: "0.2.0".into(),
            at: 1,
        };
        let f = Facts {
            current: "0.1.0",
            settings: &s,
            offered: Some(&m),
            failed: &[],
            ask: Some(&ask),
            now_ms: at(12, 0),
        };
        assert_eq!(decide(&f), Want::Apply("0.2.0".into()));
        // An ask for another version does not apply this one.
        let old = ApplyAsk {
            version: "0.1.5".into(),
            at: 1,
        };
        let f = Facts {
            ask: Some(&old),
            ..f
        };
        assert_eq!(decide(&f), Want::Notify("0.2.0".into()));
        assert_eq!(decide(&Facts { offered: None, ..f }), Want::Nothing);
    }

    #[test]
    fn auto_applies_inside_its_window_and_stages_outside() {
        let s = settings(UpdatePolicy::Auto { window: None }, Channel::Stable);
        assert_eq!(
            want("0.1.0", &s, "0.2.0", at(12, 0)),
            Want::Apply("0.2.0".into())
        );
        let night = settings(
            UpdatePolicy::Auto {
                window: Some(Window {
                    start: "23:00".into(),
                    end: "02:30".into(),
                }),
            },
            Channel::Stable,
        );
        assert_eq!(
            want("0.1.0", &night, "0.2.0", at(12, 0)),
            Want::Stage("0.2.0".into())
        );
        assert_eq!(
            want("0.1.0", &night, "0.2.0", at(23, 0)),
            Want::Apply("0.2.0".into())
        );
        assert_eq!(
            want("0.1.0", &night, "0.2.0", at(2, 29)),
            Want::Apply("0.2.0".into())
        );
        assert_eq!(
            want("0.1.0", &night, "0.2.0", at(2, 30)),
            Want::Stage("0.2.0".into())
        );
        let day = Window {
            start: "09:00".into(),
            end: "17:00".into(),
        };
        assert!(day.contains(at(9, 0)) && day.contains(at(16, 59)));
        assert!(!day.contains(at(17, 0)) && !day.contains(at(8, 59)));
        assert!(
            Window {
                start: "25:00".into(),
                end: "1:00".into()
            }
            .check()
            .is_err()
        );
    }

    #[test]
    fn the_stable_channel_skips_previews() {
        let auto = UpdatePolicy::Auto { window: None };
        let stable = settings(auto.clone(), Channel::Stable);
        assert_eq!(
            want("0.1.0", &stable, "0.2.0-rc.1", at(1, 0)),
            Want::Nothing
        );
        let preview = settings(auto, Channel::Preview);
        assert_eq!(
            want("0.1.0", &preview, "0.2.0-rc.1", at(1, 0)),
            Want::Apply("0.2.0-rc.1".into())
        );
        // The release after a preview is newer than it.
        assert_eq!(
            want("0.2.0-rc.1", &preview, "0.2.0", at(1, 0)),
            Want::Apply("0.2.0".into())
        );
    }

    #[test]
    fn pinned_converges_up_or_down_to_its_version() {
        let s = settings(
            UpdatePolicy::Pinned {
                version: "0.2.0".into(),
            },
            Channel::Stable,
        );
        assert_eq!(
            want("0.1.0", &s, "0.2.0", at(12, 0)),
            Want::Apply("0.2.0".into())
        );
        assert_eq!(
            want("0.3.0", &s, "0.2.0", at(12, 0)),
            Want::Apply("0.2.0".into())
        );
        assert_eq!(want("0.2.0", &s, "0.2.0", at(12, 0)), Want::Nothing);
        // Only the pinned version, and a pin may be a preview.
        assert_eq!(want("0.1.0", &s, "0.4.0", at(12, 0)), Want::Nothing);
        let rc = settings(
            UpdatePolicy::Pinned {
                version: "0.3.0-rc.2".into(),
            },
            Channel::Stable,
        );
        assert_eq!(
            want("0.2.0", &rc, "0.3.0-rc.2", at(12, 0)),
            Want::Apply("0.3.0-rc.2".into())
        );
    }

    #[test]
    fn a_version_that_did_not_start_is_not_applied_again_unless_asked() {
        let s = settings(UpdatePolicy::Auto { window: None }, Channel::Stable);
        let m = manifest("0.2.0");
        let failed = vec!["0.2.0".to_string()];
        let f = Facts {
            current: "0.1.0",
            settings: &s,
            offered: Some(&m),
            failed: &failed,
            ask: None,
            now_ms: 0,
        };
        assert_eq!(decide(&f), Want::Notify("0.2.0".into()));
        let ask = ApplyAsk {
            version: "0.2.0".into(),
            at: 5,
        };
        assert_eq!(
            decide(&Facts {
                ask: Some(&ask),
                ..f
            }),
            Want::Apply("0.2.0".into())
        );
    }

    #[test]
    fn install_flags_parse_into_a_seed() {
        assert_eq!(parse_source("upstream").unwrap(), UpdateSource::Upstream);
        assert_eq!(
            parse_source("https://mirror.example/ether").unwrap(),
            UpdateSource::Mirror {
                url: "https://mirror.example/ether".into()
            }
        );
        assert!(parse_source(" ").is_err());
        assert_eq!(parse_policy("notify").unwrap(), UpdatePolicy::Notify);
        assert_eq!(
            parse_policy("auto:01:00-04:00").unwrap(),
            UpdatePolicy::Auto {
                window: Some(Window {
                    start: "01:00".into(),
                    end: "04:00".into()
                })
            }
        );
        assert_eq!(
            parse_policy("pinned:0.2.0").unwrap(),
            UpdatePolicy::Pinned {
                version: "0.2.0".into()
            }
        );
        assert!(parse_policy("pinned:latest").is_err());
        assert!(parse_policy("sometimes").is_err());
        let seed = UpdateSeed {
            source: None,
            policy: Some(UpdatePolicy::Auto { window: None }),
        };
        let s = seed.settings();
        assert_eq!(s.source, UpdateSource::Upstream);
        assert_eq!(s.policy, UpdatePolicy::Auto { window: None });
        assert_eq!(UpdateSettings::default().policy, UpdatePolicy::Notify);
    }

    #[test]
    fn the_away_line_splits_the_time_of_a_restart() {
        let t = RestartTiming {
            stop_began: 1_000,
            exited: 1_150,
        };
        assert_eq!(
            away_line(&t, Some(1_160), 1_400),
            "update: the node was away 400 ms: stop 150 ms, service manager 10 ms, start to serving 240 ms"
        );
        assert_eq!(
            away_line(&t, None, 1_400),
            "update: the node was away 400 ms (stop 150 ms)"
        );
    }

    #[test]
    fn the_restart_note_is_read_once() {
        let tmp = tempfile::tempdir().unwrap();
        let t = RestartTiming {
            stop_began: 5,
            exited: 7,
        };
        std::fs::write(
            tmp.path().join(RESTART_NOTE),
            serde_json::to_vec(&t).unwrap(),
        )
        .unwrap();
        assert_eq!(take_restart_note(tmp.path()), Some(t));
        assert_eq!(take_restart_note(tmp.path()), None);
    }

    #[test]
    fn only_a_service_with_old_settings_gets_the_note() {
        assert!(
            restart_settings(Supervisor::Scm, Some(false))
                .unwrap()
                .contains("install --scope system")
        );
        assert_eq!(restart_settings(Supervisor::Scm, Some(true)), None);
        assert_eq!(restart_settings(Supervisor::Scm, None), None);
        assert_eq!(restart_settings(Supervisor::Systemd, Some(false)), None);
    }

    fn staged_fixture(program: &std::path::Path, version: &str, exe: &str) -> PathBuf {
        let staged = stage::staged_root(program).join(version);
        std::fs::create_dir_all(staged.join("web/dist")).unwrap();
        std::fs::write(staged.join(exe), format!("program {version}")).unwrap();
        std::fs::write(staged.join("web/dist/index.html"), format!("web {version}")).unwrap();
        std::fs::write(staged.join(stage::READY), version).unwrap();
        staged
    }

    fn offer(version: &str) -> Offer {
        Offer {
            manifest: manifest(version),
            base: String::new(),
            raw: Vec::new(),
            sig: String::new(),
        }
    }

    #[tokio::test]
    async fn two_ticks_after_apply_keep_the_restart_report_drain_and_lease() {
        let core = test_core("update-restart-repeat").await;
        let temp = tempfile::tempdir().unwrap();
        let program = temp.path().join("program");
        std::fs::create_dir_all(program.join("web/dist")).unwrap();
        std::fs::write(program.join(exe_name()), "version before update").unwrap();
        std::fs::write(program.join("web/dist/index.html"), "old web").unwrap();
        let staged = staged_fixture(&program, "999.0.0", exe_name());
        let updater = Updater::new(
            Some(program.clone()),
            Supervisor::Systemd,
            None,
            0,
            ServiceKind::Web,
            Box::new(|| 0),
        );
        core.spaces
            .put(
                DEPLOYMENT,
                &settings(
                    UpdatePolicy::Pinned {
                        version: "999.0.0".into(),
                    },
                    Channel::Stable,
                ),
            )
            .await
            .unwrap();
        updater.local.lock().await.offer = Some(offer("999.0.0"));

        let first = updater.tick(&core, 1).await;
        assert_eq!(first.state, UpdateState::Applying);
        assert_eq!(first.detail.as_deref(), Some("restarting into 999.0.0"));
        assert!(updater.draining());
        assert_eq!(
            std::fs::read(program.join(swap::with_suffix(exe_name(), "old"))).unwrap(),
            b"version before update"
        );

        let second = updater.tick(&core, 2).await;
        assert_eq!(second, first);
        assert!(updater.draining());
        assert_eq!(
            std::fs::read(program.join(swap::with_suffix(exe_name(), "old"))).unwrap(),
            b"version before update"
        );
        assert_eq!(
            std::fs::read(program.join(exe_name())).unwrap(),
            b"program 999.0.0"
        );
        assert!(program.join(swap::MARKER).exists());
        assert!(!staged.join(exe_name()).exists());
        assert_eq!(
            core.spaces
                .get::<NodeUpdate>(DEPLOYMENT, &core.node_id)
                .await
                .unwrap(),
            Some(first)
        );
        assert!(matches!(
            core.spaces
                .write(
                    DEPLOYMENT,
                    Cmd::Lease {
                        id: LEASE_ID.into(),
                        node: "another-node".into(),
                        now: 2,
                        ttl: 1_000,
                    },
                )
                .await,
            Err(SpaceError::Refused(_))
        ));
    }

    #[tokio::test]
    async fn check_now_under_ether_supervisor_does_not_resume_a_restart() {
        let core = test_core("update-restart-check-now").await;
        let temp = tempfile::tempdir().unwrap();
        let mut config = settings(
            UpdatePolicy::Pinned {
                version: "999.0.0".into(),
            },
            Channel::Stable,
        );
        config.source = UpdateSource::Mirror {
            url: temp.path().join("absent-mirror").display().to_string(),
        };
        core.spaces.put(DEPLOYMENT, &config).await.unwrap();
        let updater = Updater::new(
            None,
            Supervisor::Ether,
            None,
            0,
            ServiceKind::Web,
            Box::new(|| 0),
        );
        updater.local.lock().await.offer = Some(offer("999.0.0"));
        updater.draining.store(true, Ordering::SeqCst);
        updater.request_restart("999.0.0");
        let report = NodeUpdate {
            id: core.node_id.clone(),
            name: core.node_name.clone(),
            version: core.version.into(),
            available: Some("999.0.0".into()),
            state: UpdateState::Applying,
            detail: Some("restarting into 999.0.0".into()),
            ..NodeUpdate::default()
        };
        updater.local.lock().await.reported = Some(report.clone());
        core.spaces.put(DEPLOYMENT, &report).await.unwrap();
        let next_check = updater.local.lock().await.next_check;

        assert_eq!(updater.tick(&core, 1).await, report);
        assert_eq!(updater.check_now(&core, 2).await, report);
        let local = updater.local.lock().await;
        assert_eq!(local.next_check, next_check);
        assert_eq!(local.offer.as_ref().unwrap().manifest.version, "999.0.0");
        assert_eq!(local.last_error, None);
        drop(local);
        assert!(updater.draining());
        assert_eq!(
            core.spaces
                .get::<NodeUpdate>(DEPLOYMENT, &core.node_id)
                .await
                .unwrap(),
            Some(report)
        );
    }

    #[test]
    fn a_restart_request_carries_the_version() {
        let u = Updater::new(
            None,
            Supervisor::None,
            None,
            0,
            ServiceKind::Web,
            Box::new(|| 0),
        );
        let mut rx = u.restart_requested();
        assert_eq!(u.restarting(), None);
        u.request_restart("9.9.9");
        assert!(rx.has_changed().unwrap());
        assert_eq!(rx.borrow_and_update().as_deref(), Some("9.9.9"));
        assert_eq!(u.restarting().as_deref(), Some("9.9.9"));
    }

    /// In a container the image is the version: no program folder to swap,
    /// no start check, and the node is not "supervised" for self-update.
    #[test]
    fn a_node_in_a_container_never_updates_itself() {
        assert_eq!("image".parse::<Supervisor>(), Ok(Supervisor::Image));
        let tmp = tempfile::tempdir().unwrap();
        let u = Updater::new(
            Some(tmp.path().to_path_buf()),
            Supervisor::Image,
            None,
            0,
            ServiceKind::Web,
            Box::new(|| 0),
        );
        assert_eq!(u.program, None);
        let mut cfg = ether_config::NodeConfig::new(
            tmp.path().join("referee"),
            vec![],
            ether_config::NetworkKind::Direct,
        );
        cfg.update_program = Some(tmp.path().to_path_buf());
        assert!(!startup(&cfg, Supervisor::Image));
        // The start check wrote nothing into the folder.
        assert_eq!(std::fs::read_dir(tmp.path()).unwrap().count(), 0);
    }
}
