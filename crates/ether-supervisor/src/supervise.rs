//! The supervisor's loop: it runs the app, serves the channel, puts offered
//! versions in place, and switches versions cold (stop the app, start the
//! new version, and go back if the new one is not ready in time).
//!
//! One thread owns all state and takes [`Event`]s; the channel's
//! connections and the app's exit watchers only send events. Timers (the
//! stop and ready deadlines, the restart back-off) are deadlines of that
//! loop.
//!
//! Seams for later steps: the switch with no downtime (step 3) starts the
//! new version while the old one serves and waits for `ready {"state":
//! "warm"}`; the slots and the listeners held here are built for it. The
//! supervisor's own update (step 4) is a later `offer` of a release with a
//! new `ether-supervisor`.

use std::io::{self, Write};
use std::net::{SocketAddr, TcpListener};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant};

use data_encoding::BASE64;
use serde_json::{Value, json};

use crate::channel::{Conn, Server, read_line};
use crate::launch::{AppSpec, Launcher};
use crate::layout::{Current, Layout, app_exe};
use crate::logs::Log;
use crate::proto::{self, Bad, Request, Status};

/// The supervisor's settings.
#[derive(Clone, Debug)]
pub struct Settings {
    pub layout: Layout,
    /// The app's data folder (passed to it).
    pub data: PathBuf,
    pub channel: String,
    /// How long a new version has to report ready after it starts.
    pub ready_timeout: Duration,
    /// How long the app has to stop before it is ended.
    pub stop_timeout: Duration,
    /// The waits before a restart after a crash: the first, the second,
    /// then the last one for every further crash in the window.
    pub backoff: Vec<Duration>,
    /// Crashes count within this time.
    pub crash_window: Duration,
    /// This many crashes of a new version within the window after a switch
    /// bring back the previous version.
    pub crash_limit: usize,
}

impl Settings {
    pub fn new(layout: Layout, data: PathBuf, channel: String) -> Settings {
        Settings {
            layout,
            data,
            channel,
            ready_timeout: Duration::from_secs(120),
            stop_timeout: Duration::from_secs(30),
            backoff: vec![
                Duration::from_secs(1),
                Duration::from_secs(5),
                Duration::from_secs(30),
            ],
            crash_window: Duration::from_secs(600),
            crash_limit: 3,
        }
    }
}

/// The wait before restarting after the `n`th crash (from 1) in the window.
pub fn backoff(schedule: &[Duration], n: usize) -> Duration {
    if schedule.is_empty() {
        return Duration::ZERO;
    }
    schedule[n.saturating_sub(1).min(schedule.len() - 1)]
}

/// What happens in the loop.
pub enum Event {
    /// The app of start number `start_no` ended.
    Exited { start_no: u64, code: Option<i32> },
    /// May this process use the channel?
    Who { pid: u32, reply: Sender<bool> },
    /// The app opened its session.
    Session { pid: u32, conn: Conn },
    Request {
        pid: u32,
        req: Request,
        reply: Sender<Value>,
    },
    Offer {
        manifest: Vec<u8>,
        sig: String,
        archive: PathBuf,
        reply: Sender<Value>,
    },
    Listen {
        addresses: Vec<String>,
        reply: Sender<Result<Vec<TcpListener>, String>>,
    },
    /// The service manager stops the supervisor.
    Shutdown,
}

struct App {
    start_no: u64,
    pid: u32,
    version: String,
    ready: bool,
    session: Option<Conn>,
}

struct Pending {
    to: String,
    from: String,
    /// Set when `to` starts.
    deadline: Option<Instant>,
    /// A rollback asked for: the version left is not marked failed.
    rollback: bool,
}

enum After {
    Start(String),
    Exit,
}

pub struct Supervisor<L: Launcher> {
    s: Settings,
    launcher: L,
    log: Arc<Log>,
    tx: Sender<Event>,
    rx: Receiver<Event>,
    start_no: u64,
    app: Option<App>,
    pending: Option<Pending>,
    after_stop: Option<After>,
    stop_deadline: Option<Instant>,
    next_start: Option<(Instant, String)>,
    crashes: Vec<Instant>,
    switched_at: Option<Instant>,
    /// The listeners held here, by the address asked for, in the order
    /// they were first asked for.
    listeners: Vec<(String, TcpListener)>,
    /// How many listeners the running app has asked for, by address: its
    /// n-th ask for an address gets the n-th listener for it. So two asks
    /// for `127.0.0.1:0` (the web app and the gateway) get two sockets,
    /// and the next app gets the same two in the same order.
    asked: Vec<(String, usize)>,
    error: Option<String>,
}

impl<L: Launcher> Supervisor<L> {
    pub fn new(s: Settings, launcher: L, log: Arc<Log>) -> Supervisor<L> {
        let (tx, rx) = channel();
        Supervisor {
            s,
            launcher,
            log,
            tx,
            rx,
            start_no: 0,
            app: None,
            pending: None,
            after_stop: None,
            stop_deadline: None,
            next_start: None,
            crashes: vec![],
            switched_at: None,
            listeners: vec![],
            asked: vec![],
            error: None,
        }
    }

    /// Where to send events (the service's stop, a signal).
    pub fn sender(&self) -> Sender<Event> {
        self.tx.clone()
    }

    /// Serves the channel on its own thread.
    pub fn serve(&self, server: Server) {
        let tx = self.tx.clone();
        let incoming = self.s.layout.incoming();
        let log = self.log.clone();
        std::thread::spawn(move || accept_loop(server, tx, incoming, log));
    }

    /// The version to run at start: `current.json`, else the newest version
    /// in place that has not failed.
    fn boot_version(&self) -> io::Result<String> {
        let l = &self.s.layout;
        let installed = l.installed();
        if let Some(c) = l.current()?
            && installed.contains(&c.version)
        {
            return Ok(c.version);
        }
        let failed = l.failed();
        let v = installed
            .iter()
            .rev()
            .find(|v| !failed.contains(v))
            .ok_or_else(|| {
                io::Error::other(format!(
                    "no version is in place under {}",
                    l.versions().display()
                ))
            })?
            .clone();
        l.set_current(&Current {
            version: v.clone(),
            previous: None,
        })?;
        Ok(v)
    }

    /// Runs until the supervisor is stopped.
    pub fn run(mut self) -> io::Result<()> {
        let v = self.boot_version()?;
        self.log
            .line(format!("supervisor {} starts version {v}", proto_version()));
        self.start(&v);
        loop {
            let ev = match self.next_deadline() {
                Some(d) => match self
                    .rx
                    .recv_timeout(d.saturating_duration_since(Instant::now()))
                {
                    Ok(e) => Some(e),
                    Err(RecvTimeoutError::Timeout) => None,
                    Err(RecvTimeoutError::Disconnected) => return Ok(()),
                },
                None => match self.rx.recv() {
                    Ok(e) => Some(e),
                    Err(_) => return Ok(()),
                },
            };
            if let Some(e) = ev
                && self.event(e)
            {
                self.log.line("supervisor stopped");
                return Ok(());
            }
            if self.timers() {
                self.log.line("supervisor stopped");
                return Ok(());
            }
        }
    }

    fn next_deadline(&self) -> Option<Instant> {
        [
            self.stop_deadline,
            self.pending.as_ref().and_then(|p| p.deadline),
            self.next_start.as_ref().map(|n| n.0),
        ]
        .into_iter()
        .flatten()
        .min()
    }

    /// Handles due deadlines; true to exit.
    fn timers(&mut self) -> bool {
        let now = Instant::now();
        if self.stop_deadline.is_some_and(|d| d <= now) {
            self.stop_deadline = None;
            if let Some(a) = &self.app {
                self.log.line(format!(
                    "the app {} did not stop in time; ending it",
                    a.version
                ));
                let pid = a.pid;
                self.launcher.kill(pid);
            }
        }
        if let Some(p) = &mut self.pending
            && p.deadline.is_some_and(|d| d <= now)
        {
            p.deadline = None;
            let to = p.to.clone();
            if let Some(a) = &self.app
                && a.version == to
                && !a.ready
            {
                let why = format!(
                    "version {to} did not report ready within {}s",
                    self.s.ready_timeout.as_secs_f32()
                );
                self.log.line(&why);
                self.error = Some(why);
                let pid = a.pid;
                self.launcher.kill(pid);
            }
        }
        if let Some((at, v)) = &self.next_start
            && *at <= now
        {
            let v = v.clone();
            self.next_start = None;
            self.start(&v);
        }
        false
    }

    fn app_spec(&self, version: &str) -> AppSpec {
        AppSpec {
            version: version.into(),
            exe: self.s.layout.app(version),
            args: vec![
                "run".into(),
                "--supervisor".into(),
                "ether".into(),
                "--channel".into(),
                self.s.channel.clone(),
                "--data".into(),
                self.s.data.to_string_lossy().into_owned(),
            ],
        }
    }

    fn start(&mut self, version: &str) {
        self.asked.clear();
        let spec = self.app_spec(version);
        self.start_no += 1;
        let start_no = self.start_no;
        let tx = self.tx.clone();
        let on_exit = Box::new(move |code| {
            let _ = tx.send(Event::Exited { start_no, code });
        });
        match self.launcher.start(&spec, on_exit) {
            Ok(pid) => {
                self.log
                    .line(format!("started the app {version} (pid {pid})"));
                self.app = Some(App {
                    start_no,
                    pid,
                    version: version.into(),
                    ready: false,
                    session: None,
                });
                if let Some(p) = &mut self.pending
                    && p.to == version
                {
                    p.deadline = Some(Instant::now() + self.s.ready_timeout);
                }
            }
            Err(e) => {
                let why = format!("could not start the app {version}: {e}");
                self.log.line(&why);
                if self.pending.as_ref().is_some_and(|p| p.to == version) {
                    self.fail_switch(why);
                } else {
                    self.error = Some(why);
                    self.crash(version.to_string());
                }
            }
        }
    }

    /// The new version of a switch did not come up: mark it failed and
    /// start the version it came from.
    fn fail_switch(&mut self, why: String) {
        let Some(p) = self.pending.take() else { return };
        self.error = Some(why);
        if !p.rollback {
            let _ = self.s.layout.mark_failed(&p.to);
        }
        self.log
            .line(format!("rolled back to {} ({} failed)", p.from, p.to));
        self.start(&p.from);
    }

    /// The running version ended on its own.
    fn crash(&mut self, version: String) {
        let now = Instant::now();
        self.crashes.push(now);
        let window = self.s.crash_window;
        self.crashes.retain(|t| now.duration_since(*t) <= window);
        if let Some(at) = self.switched_at
            && now.duration_since(at) <= window
            && self.crashes.iter().filter(|t| **t >= at).count() >= self.s.crash_limit
            && let Ok(Some(c)) = self.s.layout.current()
            && c.version == version
            && let Some(prev) = c.previous
            && self.s.layout.installed().contains(&prev)
        {
            let why = format!(
                "version {version} ended {} times after the switch",
                self.s.crash_limit
            );
            let _ = self.s.layout.mark_failed(&version);
            let _ = self.s.layout.set_current(&Current {
                version: prev.clone(),
                previous: None,
            });
            self.refresh_cli(&prev);
            self.log.line(format!("rolled back to {prev} ({why})"));
            self.error = Some(why);
            self.switched_at = None;
            self.crashes.clear();
            self.start(&prev);
            return;
        }
        let wait = backoff(&self.s.backoff, self.crashes.len());
        self.log.line(format!(
            "restarting the app {version} in {}s",
            wait.as_secs_f32()
        ));
        self.next_start = Some((now + wait, version));
    }

    /// Asks the app to stop; `after` runs when it has ended. True to exit
    /// now (no app runs).
    fn stop_app(&mut self, after: After) -> bool {
        let Some(app) = &mut self.app else {
            return match after {
                After::Exit => true,
                After::Start(v) => {
                    self.next_start = None;
                    self.start(&v);
                    false
                }
            };
        };
        self.after_stop = Some(after);
        let pid = app.pid;
        let asked = app
            .session
            .as_mut()
            .is_some_and(|s| send_line(s, &json!({"v": proto::PROTOCOL, "op": "stop"})).is_ok());
        if !asked {
            self.launcher.ask_stop(pid);
        }
        self.stop_deadline = Some(Instant::now() + self.s.stop_timeout);
        false
    }

    /// Handles an event; true to exit.
    fn event(&mut self, e: Event) -> bool {
        match e {
            Event::Exited { start_no, code } => {
                if self.app.as_ref().is_none_or(|a| a.start_no != start_no) {
                    return false;
                }
                let app = self.app.take().expect("checked");
                self.stop_deadline = None;
                match self.after_stop.take() {
                    Some(After::Exit) => {
                        self.log.line(format!("the app {} stopped", app.version));
                        return true;
                    }
                    Some(After::Start(v)) => {
                        self.log.line(format!("the app {} stopped", app.version));
                        self.start(&v);
                        return false;
                    }
                    None => {}
                }
                let code = code.map_or("none".to_string(), |c| c.to_string());
                if self.pending.as_ref().is_some_and(|p| p.to == app.version) {
                    let why = self.error.take().unwrap_or_else(|| {
                        format!(
                            "version {} ended before it was ready (exit code {code})",
                            app.version
                        )
                    });
                    self.log.line(&why);
                    self.fail_switch(why);
                    return false;
                }
                self.log
                    .line(format!("the app {} ended (exit code {code})", app.version));
                self.crash(app.version);
                false
            }
            Event::Who { pid, reply } => {
                let ok = self.app.as_ref().is_some_and(|a| a.pid == pid);
                if !ok {
                    self.log
                        .line(format!("refused process {pid}: it is not the app"));
                }
                let _ = reply.send(ok);
                false
            }
            Event::Session { pid, mut conn } => {
                let stopping = self.after_stop.is_some();
                let Some(app) = self.app.as_mut().filter(|a| a.pid == pid) else {
                    let _ = send_line(&mut conn, &proto::err("refused"));
                    return false;
                };
                let hello = proto::ok(json!({
                    "ops": proto::OPS,
                    "supervisor": proto_version(),
                    "version": app.version,
                }));
                if send_line(&mut conn, &hello).is_ok() {
                    if stopping {
                        let _ = send_line(&mut conn, &json!({"v": proto::PROTOCOL, "op": "stop"}));
                    }
                    app.session = Some(conn);
                }
                false
            }
            Event::Request { pid, req, reply } => {
                let a = self.request(pid, req);
                let _ = reply.send(a);
                false
            }
            Event::Offer {
                manifest,
                sig,
                archive,
                reply,
            } => {
                let a = match crate::offer::install(&self.s.layout, &manifest, &sig, &archive) {
                    Ok(m) => {
                        self.log.line(format!("version {} is in place", m.version));
                        proto::ok(json!({"version": m.version}))
                    }
                    Err(e) => {
                        self.log.line(format!("refused an offered release: {e}"));
                        proto::err(e)
                    }
                };
                let _ = reply.send(a);
                false
            }
            Event::Listen { addresses, reply } => {
                let _ = reply.send(self.listen(&addresses));
                false
            }
            Event::Shutdown => {
                self.log.line("stopping");
                self.next_start = None;
                self.pending = None;
                self.stop_app(After::Exit)
            }
        }
    }

    fn listen(&mut self, addresses: &[String]) -> Result<Vec<TcpListener>, String> {
        let mut out = vec![];
        for a in addresses {
            let n = match self.asked.iter_mut().find(|(k, _)| k == a) {
                Some((_, n)) => {
                    *n += 1;
                    *n - 1
                }
                None => {
                    self.asked.push((a.clone(), 1));
                    0
                }
            };
            let l = match self.listeners.iter().filter(|(k, _)| k == a).nth(n) {
                Some((_, l)) => l,
                None => {
                    let addr: SocketAddr = a.parse().map_err(|e| format!("{a}: {e}"))?;
                    let l = TcpListener::bind(addr).map_err(|e| format!("{a}: {e}"))?;
                    let local = l.local_addr().map_err(|e| e.to_string())?;
                    self.log.line(format!("listening on {local} (for {a})"));
                    self.listeners.push((a.clone(), l));
                    &self.listeners.last().expect("pushed").1
                }
            };
            out.push(l.try_clone().map_err(|e| e.to_string())?);
        }
        Ok(out)
    }

    fn request(&mut self, pid: u32, req: Request) -> Value {
        let is_app = self.app.as_ref().is_some_and(|a| a.pid == pid);
        if !is_app {
            return proto::err("refused");
        }
        match req {
            Request::Status => proto::ok(json!({"status": self.status()})),
            Request::Ready { state } => {
                if state != "serving" {
                    // `warm` is for the switch with no downtime (later).
                    return proto::ok(json!({}));
                }
                self.ready();
                proto::ok(json!({}))
            }
            Request::Switch { version } => match self.switch(version, false) {
                Ok(()) => proto::ok(json!({"stopping": true})),
                Err(e) => proto::err(e),
            },
            Request::Rollback => {
                let prev = self
                    .s
                    .layout
                    .current()
                    .ok()
                    .flatten()
                    .and_then(|c| c.previous);
                match prev {
                    Some(p) => match self.switch(p, true) {
                        Ok(()) => proto::ok(json!({"stopping": true})),
                        Err(e) => proto::err(e),
                    },
                    None => proto::err("there is no previous version"),
                }
            }
            Request::Repair => proto::ok(json!({"repaired": self.launcher.repair()})),
            Request::Hello { .. } | Request::Offer { .. } | Request::Listen { .. } => {
                proto::err("not on this connection")
            }
        }
    }

    fn switch(&mut self, to: String, rollback: bool) -> Result<(), String> {
        if self.pending.is_some() || self.after_stop.is_some() {
            return Err("a switch is under way".into());
        }
        let Some(from) = self.app.as_ref().map(|a| a.version.clone()) else {
            return Err("no app runs".into());
        };
        if from == to {
            return Err(format!("version {to} runs already"));
        }
        if !self.s.layout.installed().contains(&to) {
            return Err(format!("version {to} is not in place"));
        }
        if !rollback && self.s.layout.failed().contains(&to) {
            return Err(format!("version {to} did not start before"));
        }
        self.log.line(format!("switching from {from} to {to}"));
        self.pending = Some(Pending {
            to: to.clone(),
            from,
            deadline: None,
            rollback,
        });
        self.error = None;
        self.stop_app(After::Start(to));
        Ok(())
    }

    fn ready(&mut self) {
        let Some(app) = self.app.as_mut() else { return };
        if app.ready {
            return;
        }
        app.ready = true;
        let v = app.version.clone();
        match self.pending.take() {
            Some(p) if p.to == v => {
                let _ = self.s.layout.set_current(&Current {
                    version: v.clone(),
                    previous: Some(p.from.clone()),
                });
                self.refresh_cli(&v);
                crate::offer::prune(&self.s.layout, &[&v, &p.from]);
                self.switched_at = Some(Instant::now());
                self.crashes.clear();
                self.error = None;
                self.log.line(format!("switched to {v}"));
            }
            other => {
                self.pending = other;
                self.log.line(format!("the app {v} is ready"));
            }
        }
    }

    /// Copies the current version's program to the program folder, for
    /// the CLI.
    fn refresh_cli(&self, v: &str) {
        let program = &self.s.layout.program;
        let dest = program.join(app_exe());
        let tmp = program.join(format!("{}.new", app_exe()));
        let r = (|| -> io::Result<()> {
            std::fs::copy(self.s.layout.app(v), &tmp)?;
            if cfg!(windows) && dest.exists() {
                // A running CLI keeps the file open: move it aside.
                let old = program.join(format!("{}.old", app_exe()));
                let _ = std::fs::remove_file(&old);
                std::fs::rename(&dest, &old)?;
            }
            std::fs::rename(&tmp, &dest)
        })();
        if let Err(e) = r {
            self.log
                .line(format!("could not refresh {}: {e}", dest.display()));
        }
    }

    fn status(&self) -> Status {
        let l = &self.s.layout;
        let c = l.current().ok().flatten();
        Status {
            current: c.as_ref().map(|c| c.version.clone()),
            previous: c.and_then(|c| c.previous),
            running: self.app.as_ref().map(|a| a.version.clone()),
            versions: l.installed(),
            failed: l.failed(),
            keys: l.trusted_keys().iter().map(|k| k.to_string()).collect(),
            supervisor: proto_version().into(),
            repaired: vec![],
            error: self.error.clone(),
        }
    }
}

/// This supervisor's version.
pub fn proto_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

fn send_line(w: &mut impl Write, v: &Value) -> io::Result<()> {
    w.write_all(format!("{v}\n").as_bytes())?;
    w.flush()
}

fn accept_loop(mut server: Server, tx: Sender<Event>, incoming: PathBuf, log: Arc<Log>) {
    let mut n = 0u64;
    loop {
        match server.accept() {
            Ok((conn, pid)) => {
                n += 1;
                let (tx, incoming) = (tx.clone(), incoming.clone());
                std::thread::spawn(move || handle(conn, pid, n, tx, incoming));
            }
            Err(e) => log.line(format!("the channel: {e}")),
        }
    }
}

/// Serves one connection.
fn handle(mut conn: Conn, pid: u32, n: u64, tx: Sender<Event>, incoming: PathBuf) {
    let (rtx, rrx) = channel();
    if tx.send(Event::Who { pid, reply: rtx }).is_err() || !rrx.recv().unwrap_or(false) {
        let _ = send_line(
            &mut conn,
            &proto::err(format!(
                "refused: process {pid} is not the app this supervisor runs"
            )),
        );
        return;
    }
    let line = match read_line(&mut conn, 1024 * 1024) {
        Ok(Some(l)) => l,
        _ => return,
    };
    let req = match proto::parse(&line) {
        Ok(r) => r,
        Err(Bad::Unknown(op)) => {
            let _ = send_line(&mut conn, &proto::unknown(&op));
            return;
        }
        Err(Bad::Malformed(e)) => {
            let _ = send_line(&mut conn, &proto::err(e));
            return;
        }
    };
    let ask = |ev: Event, rrx: Receiver<Value>| -> Value {
        if tx.send(ev).is_err() {
            return proto::err("the supervisor is stopping");
        }
        rrx.recv()
            .unwrap_or_else(|_| proto::err("the supervisor is stopping"))
    };
    match req {
        Request::Hello { .. } => {
            // The loop answers and keeps the connection, to send `stop` on
            // it. Nothing reads it: a blocking read would hold the writes
            // on a Windows pipe. The app's exit is seen by its process.
            let _ = tx.send(Event::Session { pid, conn });
        }
        Request::Offer {
            manifest,
            sig,
            size,
        } => {
            let a = (|| -> Result<Value, String> {
                if size > proto::MAX_ARCHIVE {
                    return Err(format!(
                        "the archive is larger than {} bytes",
                        proto::MAX_ARCHIVE
                    ));
                }
                let manifest = BASE64
                    .decode(manifest.as_bytes())
                    .map_err(|e| format!("the manifest is not base64: {e}"))?;
                std::fs::create_dir_all(&incoming).map_err(|e| e.to_string())?;
                let archive = incoming.join(format!("offer-{}-{n}.part", std::process::id()));
                let mut f = std::fs::File::create(&archive).map_err(|e| e.to_string())?;
                let got = std::io::copy(&mut std::io::Read::take(&mut conn, size), &mut f)
                    .map_err(|e| e.to_string())?;
                drop(f);
                if got != size {
                    let _ = std::fs::remove_file(&archive);
                    return Err(format!("the archive ended after {got} of {size} bytes"));
                }
                let (rtx, rrx) = channel();
                Ok(ask(
                    Event::Offer {
                        manifest,
                        sig,
                        archive,
                        reply: rtx,
                    },
                    rrx,
                ))
            })();
            let _ = send_line(&mut conn, &a.unwrap_or_else(proto::err));
        }
        Request::Listen { addresses } => {
            let (rtx, rrx) = channel();
            if tx
                .send(Event::Listen {
                    addresses,
                    reply: rtx,
                })
                .is_err()
            {
                return;
            }
            match rrx.recv() {
                Ok(Ok(ls)) => pass_listeners(&mut conn, pid, &ls),
                Ok(Err(e)) => {
                    let _ = send_line(&mut conn, &proto::err(e));
                }
                Err(_) => {}
            }
        }
        req => {
            let (rtx, rrx) = channel();
            let a = ask(
                Event::Request {
                    pid,
                    req,
                    reply: rtx,
                },
                rrx,
            );
            let _ = send_line(&mut conn, &a);
        }
    }
}

#[cfg(unix)]
fn pass_listeners(conn: &mut Conn, _pid: u32, ls: &[TcpListener]) {
    use std::os::fd::AsRawFd;
    let fds: Vec<_> = ls.iter().map(|l| l.as_raw_fd()).collect();
    let line = format!("{}\n", proto::ok(json!({"count": ls.len()})));
    let _ = crate::sys::unix::send_fds(&conn.s, line.as_bytes(), &fds);
}

#[cfg(windows)]
fn pass_listeners(conn: &mut Conn, pid: u32, ls: &[TcpListener]) {
    let shared: Result<Vec<String>, _> = ls
        .iter()
        .map(|l| crate::sys::windows::socket_share(l, pid).map(|b| BASE64.encode(&b)))
        .collect();
    let a = match shared {
        Ok(s) => proto::ok(json!({"count": s.len(), "sockets": s})),
        Err(e) => proto::err(format!("could not pass the sockets: {e}")),
    };
    let _ = send_line(conn, &a);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_back_off_grows_then_stays() {
        let s = Settings::new(Layout::new("p", "s"), "d".into(), "c".into()).backoff;
        let secs: Vec<u64> = (1..=5).map(|n| backoff(&s, n).as_secs()).collect();
        assert_eq!(secs, vec![1, 5, 30, 30, 30]);
        assert_eq!(backoff(&[], 3), Duration::ZERO);
    }
}
