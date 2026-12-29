//! The background process of a local session: one for each session. It has
//! the terminal of Pi and the connection to Ether, so the session goes on
//! when the person's window is gone. A window ([`crate::chat_window`]) comes
//! on a local socket ([`crate::chat_wire`]).
//!
//! `ether chat` starts it as `ether chat-holder`, detached from the terminal,
//! and gives it a [`ToHold`] on standard input. It answers with one line on
//! standard output: its record or an error. [`crate::chat_starter`] does the
//! same for a session that goes on after a crash or a restart.
//!
//! It has the lock of the session ([`crate::chat_kept`]) while Pi can write
//! the session file. Only the end by the person ends the session itself:
//! then its record goes. After each other end this computer starts it again.
//!
//! A new terminal knows nothing of the modes and the screen of Pi. So Pi's
//! screen stops when the window goes, and starts again for the next one. The
//! extension does it (`show` and `hide` in `runner/local/local-session.ts`).
//! It first writes a mark; what came before it is not for the new window.
//! Before the extension is ready, Pi has other screens (its list of sessions),
//! which it cannot stop. A window gets those from the first byte on.

use std::io::{self, BufRead, Read, Write};
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use portable_pty::{CommandBuilder, MasterPty, PtySize, native_pty_system};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::mpsc;
use tokio::time::Instant;

use crate::chat::{self, Chat, First, FromPi, Held, NoStart, PiStart, ScreenOrder, Start};
use crate::chat_kept::{self as kept, Kept};
use crate::chat_starter;
use crate::chat_wire::{self as wire, Ask, End, Frame, Record, Status, VERSION, What, Why};
use ether_api::computers::WebStartWhat;
use ether_data::util::{now_ms, random_hex};

/// A session with no window that does nothing and asks nothing ends after
/// this time.
const IDLE: Duration = Duration::from_secs(24 * 60 * 60);
/// How often it looks whether the session is idle.
const LOOK: Duration = Duration::from_secs(60);
/// How long Pi has to end by itself, then once more after each harder way.
const SOFT: Duration = Duration::from_secs(10);
/// How long the last output of Pi may take. A program that the agent left
/// behind can keep its terminal open.
const REST: Duration = Duration::from_secs(2);
/// How long a new connection has to say what it wants, and an old one to go.
const GREET: Duration = Duration::from_secs(5);
/// A window that takes no output for so long that this much waits is closed.
const BEHIND: usize = 8 << 20;
/// The most that is kept from the screens before the extension is ready.
const EARLY: usize = 1 << 20;
/// The question where the cursor is. The pseudo-terminal of Windows asks it
/// at its start, and waits for the answer.
const CURSOR: &[u8] = b"\x1b[6n";
/// The pseudo-terminal of Windows asks for all key presses in full. It does
/// so once, so each later window hears it from here.
const FULL_KEYS: &[u8] = b"\x1b[?9001h";

/// What this process gets to do.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToHold {
    Start(Box<Start>),
    Wake(Wake),
    Web(FromWeb),
}

/// Start a session that the person asked for in the web app.
#[derive(Serialize, Deserialize)]
pub struct FromWeb {
    /// The ID of the start. It becomes Pi's ID of the session.
    pub id: String,
    /// The sign-in.
    pub url: String,
    pub person: String,
    /// The name of this computer.
    pub computer: String,
    pub what: WebStartWhat,
}

/// Go on with a session that this computer keeps.
#[derive(Serialize, Deserialize)]
pub struct Wake {
    /// Pi's ID of it.
    pub key: String,
    pub size: (u16, u16),
    /// A person asks for it: then the starts that failed before do not
    /// count.
    pub person: bool,
}

/// The answer to the process that started this one.
type Started = Result<Record, NoStart>;

/// Starts the background process of a session. It listens when this returns.
pub async fn spawn(what: ToHold) -> Started {
    spawn_with(what, None).await
}

/// The same, with the person's list of folders with programs.
pub async fn spawn_with(what: ToHold, path: Option<&str>) -> Started {
    let text = |e: io::Error| format!("the background process did not start: {e}");
    let mut cmd = std::process::Command::new(std::env::current_exe().map_err(text)?);
    cmd.arg("chat-holder")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    if let Some(p) = path {
        cmd.env("PATH", p);
    }
    let start = serde_json::to_vec(&what).map_err(|e| e.to_string())?;
    let answer = tokio::task::spawn_blocking(move || {
        let mut child = ether_os::process::spawn_detached(&mut cmd)?;
        let (stdin, stdout) = (child.stdin.take(), child.stdout.take());
        stdin.expect("it is a pipe").write_all(&start)?;
        let mut answer = String::new();
        io::BufReader::new(stdout.expect("it is a pipe")).read_line(&mut answer)?;
        // The starter lives longer than its sessions: on Unix it has to take
        // note of their end.
        std::thread::spawn(move || child.wait());
        io::Result::Ok(answer)
    });
    let answer = answer.await.map_err(|e| e.to_string())?.map_err(text)?;
    serde_json::from_str(&answer)
        .unwrap_or_else(|_| Err("the background process ended at once".into()))
}

/// `ether chat-holder`: runs until its session ends.
pub async fn run() -> Result<(), String> {
    ether_os::process::leave_terminal().map_err(|e| e.to_string())?;
    let mut start = Vec::new();
    io::stdin()
        .read_to_end(&mut start)
        .map_err(|e| e.to_string())?;
    let begun = match serde_json::from_slice(&start) {
        Ok(what) => Holder::begin(what).await,
        Err(e) => Err(format!("`ether chat` starts this process itself ({e})").into()),
    };
    let (answer, holder): (Started, _) = match begun {
        Ok(h) => (Ok(h.record.clone()), Some(h)),
        Err(e) => (Err(e), None),
    };
    // Nobody reads after this line, so this process writes nothing more.
    let mut answer = serde_json::to_vec(&answer).map_err(|e| e.to_string())?;
    answer.push(b'\n');
    // Without the terminal the session goes on: it has a record.
    let _ = io::stdout()
        .write_all(&answer)
        .and_then(|()| io::stdout().flush());
    if let Some(h) = holder {
        h.run().await;
    }
    Ok(())
}

/// The other end of a connection.
struct Peer {
    n: u64,
    to: mpsc::UnboundedSender<Frame>,
    /// The bytes of output that did not go yet.
    waits: Arc<AtomicUsize>,
}

impl Peer {
    fn send(&self, f: Frame) {
        if let Frame::Output(b) = &f {
            self.waits.fetch_add(b.len(), Ordering::Relaxed);
        }
        let _ = self.to.send(f);
    }

    fn end(self, why: Why, text: Vec<String>, error: Option<String>) {
        self.send(Frame::End(End { why, text, error }));
    }
}

/// What a connection says.
enum Said {
    Ask(Ask, Peer),
    Frame(u64, Frame),
    /// It is gone.
    Gone(u64),
}

/// One connection, until its other end is gone.
async fn serve(
    n: u64,
    c: impl AsyncRead + AsyncWrite + Send + Unpin + 'static,
    say: mpsc::UnboundedSender<Said>,
) {
    let (mut from, mut into) = tokio::io::split(c);
    let first = tokio::time::timeout(GREET, wire::read(&mut from)).await;
    let Ok(Ok(Some(Frame::Ask(ask)))) = first else {
        return;
    };
    let (to, mut out) = mpsc::unbounded_channel();
    let waits = Arc::new(AtomicUsize::new(0));
    let peer = Peer {
        n,
        to,
        waits: waits.clone(),
    };
    let _ = say.send(Said::Ask(ask, peer));
    let writes = async {
        while let Some(f) = out.recv().await {
            let len = match &f {
                Frame::Output(b) => b.len(),
                _ => 0,
            };
            if wire::write(&mut into, f).await.is_err() {
                return;
            }
            waits.fetch_sub(len, Ordering::Relaxed);
        }
        // That was the last word: the other end closes when it has it.
        tokio::time::sleep(GREET).await;
    };
    let reads = async {
        while let Ok(Some(f)) = wire::read(&mut from).await {
            let _ = say.send(Said::Frame(n, f));
        }
    };
    tokio::select! {
        () = writes => {}
        () = reads => {}
    }
    let _ = say.send(Said::Gone(n));
}

/// Pi in its terminal.
struct Pi {
    master: Box<dyn MasterPty + Send>,
    keys: std::sync::mpsc::Sender<Vec<u8>>,
    /// Its output, until its terminal is closed.
    out: mpsc::Receiver<Vec<u8>>,
    /// The end: None is a good one.
    end: tokio::sync::oneshot::Receiver<Option<String>>,
    pid: Option<u32>,
    killer: Box<dyn portable_pty::ChildKiller + Send + Sync>,
}

fn size_of((cols, rows): (u16, u16)) -> PtySize {
    PtySize {
        cols: cols.max(2),
        rows: rows.max(2),
        ..PtySize::default()
    }
}

impl Pi {
    fn start(p: PiStart, size: (u16, u16)) -> Result<Pi, String> {
        let text = |e: &dyn std::fmt::Display| format!("Pi did not start: {e}");
        let pty = native_pty_system()
            .openpty(size_of(size))
            .map_err(|e| text(&e))?;
        let mut cmd = CommandBuilder::new(p.node);
        cmd.args(p.args);
        cmd.cwd(p.folder);
        // Its own idea of the environment on Windows has the PATH of the
        // registry, not the one of the person's terminal.
        cmd.env_clear();
        for (k, v) in std::env::vars_os() {
            cmd.env(k, v);
        }
        for (k, v) in p.env {
            cmd.env(k, v);
        }
        let mut child = pty.slave.spawn_command(cmd).map_err(|e| text(&e))?;
        drop(pty.slave);
        let mut reader = pty.master.try_clone_reader().map_err(|e| text(&e))?;
        let mut writer = pty.master.take_writer().map_err(|e| text(&e))?;
        let (pid, killer) = (child.process_id(), child.clone_killer());

        // A pseudo-terminal has no asynchronous ends. These threads end with
        // it.
        let (put, out) = mpsc::channel(64);
        std::thread::spawn(move || {
            let mut b = [0; 16 << 10];
            while let Ok(n @ 1..) = reader.read(&mut b) {
                if put.blocking_send(b[..n].to_vec()).is_err() {
                    return;
                }
            }
        });
        let (keys, typed) = std::sync::mpsc::channel::<Vec<u8>>();
        std::thread::spawn(move || {
            while let Ok(b) = typed.recv() {
                if writer.write_all(&b).and_then(|()| writer.flush()).is_err() {
                    return;
                }
            }
        });
        let (ended, end) = tokio::sync::oneshot::channel();
        std::thread::spawn(move || {
            let error = match child.wait() {
                Ok(s) if s.success() => None,
                Ok(s) => Some(format!("Pi ended with an error ({s})")),
                Err(e) => Some(e.to_string()),
            };
            let _ = ended.send(error);
        });
        Ok(Pi {
            master: pty.master,
            keys,
            out,
            end,
            pid,
            killer,
        })
    }
}

struct Window {
    peer: Peer,
    /// The mark that it waits for, and what the person typed until then.
    waits: Option<(Mark, Vec<u8>)>,
}

/// Finds the mark in the output, also when that comes in pieces.
struct Mark {
    text: String,
    seen: Vec<u8>,
}

impl Mark {
    fn new(n: u64) -> Mark {
        Mark {
            text: format!("\x1b]7777;ether-show;{n}\x07"),
            seen: Vec::new(),
        }
    }

    /// What comes after the mark, when it is there.
    fn find(&mut self, b: &[u8]) -> Option<Vec<u8>> {
        self.seen.extend_from_slice(b);
        let mark = self.text.as_bytes();
        match find(&self.seen, mark) {
            Some(at) => Some(self.seen.split_off(at + mark.len())),
            None => {
                let old = self.seen.len().saturating_sub(mark.len() - 1);
                self.seen.drain(..old);
                None
            }
        }
    }
}

fn find(b: &[u8], what: &[u8]) -> Option<usize> {
    b.windows(what.len()).position(|w| w == what)
}

/// Since when nobody needs the session.
#[derive(Default)]
struct Idle(Option<Instant>);

impl Idle {
    /// Whether it is time to end it.
    fn over(&mut self, busy: bool, now: Instant) -> bool {
        if busy {
            self.0 = None;
            return false;
        }
        now.duration_since(*self.0.get_or_insert(now)) >= IDLE
    }
}

struct Holder {
    record: Record,
    dir: std::path::PathBuf,
    listener: ether_os::socket::Listener,
    open: chat::Open,
    folder: String,
    since: u64,
    pi: Pi,
    /// The socket where Pi listens while it lives.
    pi_address: String,
    from_pi: mpsc::UnboundedReceiver<FromPi>,
    window: Option<Window>,
    /// Who asked for the end, and wants to know when it is done.
    enders: Vec<Peer>,
    /// The extension can show and hide Pi's screen.
    ready: bool,
    /// All output before that.
    early: Vec<u8>,
    asked_cursor: bool,
    full_keys: bool,
    marks: u64,
    /// The end was asked: how hard, and when the next way comes.
    ending: Option<(u8, Instant)>,
    /// The person ends the session, not only this process.
    over: bool,
}

impl Holder {
    async fn begin(what: ToHold) -> Result<Holder, NoStart> {
        let locks = kept::folder()?;
        match what {
            ToHold::Start(start) => {
                let mut id = None;
                let mut first = None;
                if let Some(key) = &start.chosen {
                    let (lock, k) = own(&locks, key).await?;
                    if let Some(k) = k {
                        k.last_pi_gone().await?;
                        id = Some(k.id);
                    }
                    first = Some(First {
                        key: key.clone(),
                        lock,
                        again: None,
                    });
                }
                let id = id.unwrap_or_else(|| random_hex(4));
                Holder::start(*start, id, first)
                    .await
                    .map_err(NoStart::Failed)
            }
            ToHold::Wake(w) => Holder::wake(&locks, w).await,
            ToHold::Web(w) => Holder::web(&locks, w).await,
        }
    }

    /// Starts a session from the web app, once: the lock file of its ID
    /// stays.
    async fn web(locks: &std::path::Path, w: FromWeb) -> Result<Holder, NoStart> {
        if kept::had(locks, &w.id) {
            return Err(NoStart::Runs);
        }
        let (lock, _) = own(locks, &w.id).await?;
        let mut start = Start::from_web(&w).await?;
        start.find_pi().await?;
        let first = First {
            key: w.id,
            lock,
            again: None,
        };
        Ok(Holder::start(start, random_hex(4), Some(first)).await?)
    }

    /// Goes on with a session that this computer keeps.
    async fn wake(locks: &std::path::Path, w: Wake) -> Result<Holder, NoStart> {
        let (lock, k) = own(locks, &w.key).await?;
        let mut k = k.ok_or(NoStart::Gone)?;
        // Until here a start that does not work is no failed one.
        k.last_pi_gone().await.map_err(NoStart::NotNow)?;
        let asked = Start::again(&k, w.size).await;
        if asked.as_ref().err() == Some(&NoStart::Gone) {
            lock.forget(k.file.as_deref());
        }
        if let Err(e @ (NoStart::Gone | NoStart::NotNow(_) | NoStart::Runs)) = asked {
            return Err(e);
        }
        k.tries = if w.person { 1 } else { k.tries + 1 };
        // Also when this process dies in the middle of the start.
        k.problem = Some("it ended without a word".into());
        k.failed = now_ms();
        let write = |k: &Kept| k.write(locks).map_err(|e| e.to_string());
        write(&k)?;
        let started = async {
            let mut start = asked.map_err(|e| e.to_string())?;
            start.find_pi().await?;
            let first = First {
                key: w.key,
                lock,
                again: Some(k.clone()),
            };
            Holder::start(start, k.id.clone(), Some(first)).await
        };
        let e = match started.await {
            Ok(h) => return Ok(h),
            Err(e) => e,
        };
        // The lock went with the start. Another one can have the record now,
        // or the person ended the session.
        if let Ok((_lock, Some(mut now))) = own(locks, &k.key).await
            && now == k
        {
            now.problem = Some(e.clone());
            write(&now)?;
        }
        Err(NoStart::Failed(e))
    }

    /// Starts Pi.
    async fn start(start: Start, id: String, first: Option<First>) -> Result<Holder, String> {
        let dir = wire::folder()?;
        let size = start.size;
        let folder = start.place.folder.clone();
        let again = first.as_ref().and_then(|f| f.again.as_ref());
        let since = again.map_or_else(now_ms, |k| k.since);
        let held = Held {
            id: id.clone(),
            pi: wire::new_address(&dir).map_err(|e| format!("no local socket: {e}"))?,
            first,
        };
        let pi_address = held.pi.clone();
        let mut open = start.open(Some(held)).await?;
        let from_pi = open.chat.hold();
        let record = Record::new(&dir, id).map_err(|e| format!("no local socket: {e}"))?;
        let listener = ether_os::socket::Listener::bind_private(&record.address)
            .map_err(|e| format!("no local socket at {}: {e}", record.address))?;
        let pi = Pi::start(std::mem::take(&mut open.pi), size);
        // The record comes last: who sees it finds the session.
        let pi = pi.and_then(|pi| record.write(&dir).map(|()| pi).map_err(|e| e.to_string()));
        let pi = match pi {
            Ok(pi) => pi,
            Err(e) => {
                record.remove(&dir);
                return Err(e);
            }
        };
        Ok(Holder {
            record,
            dir,
            listener,
            open,
            folder,
            since,
            pi,
            pi_address,
            from_pi,
            window: None,
            enders: Vec::new(),
            ready: false,
            early: Vec::new(),
            asked_cursor: false,
            full_keys: false,
            marks: 0,
            ending: None,
            over: false,
        })
    }

    fn chat(&self) -> &Chat {
        &self.open.chat
    }

    fn status(&self) -> Status {
        let g = self.chat().glance();
        Status {
            id: self.record.id.clone(),
            title: g.title,
            folder: self.folder.clone(),
            working: g.working,
            asks: g.asks,
            window: self.window.is_some(),
            since: self.since,
            thread: g.thread,
            ether: env!("CARGO_PKG_VERSION").into(),
        }
    }

    async fn run(mut self) {
        let (say, mut said) = mpsc::unbounded_channel();
        let mut connections = tokio::task::JoinSet::new();
        let mut last = 0;
        let mut idle = Idle::default();
        let mut look = tokio::time::interval(LOOK);
        let stop = async {
            if ether_os::process::stop_signal().await.is_err() {
                std::future::pending::<()>().await;
            }
        };
        tokio::pin!(stop);
        let mut stopped = false;
        let mut looked = false;
        let mut listens = true;
        let error = loop {
            let next = self.ending.map(|(_, at)| at);
            tokio::select! {
                end = &mut self.pi.end => {
                    // One that was ended hard leaves it.
                    ether_os::socket::remove(&self.pi_address);
                    break end.ok().flatten();
                }
                Some(b) = self.pi.out.recv() => self.output(b),
                c = self.listener.accept(), if listens => match c {
                    Ok(Some(c)) => {
                        last += 1;
                        connections.spawn(serve(last, c, say.clone()));
                    }
                    Ok(None) => listens = false,
                    // An error is about one client. When it is not, this
                    // keeps the loop from running hot.
                    Err(_) => tokio::time::sleep(Duration::from_millis(50)).await,
                },
                Some(s) = said.recv() => self.said(s),
                Some(p) = self.from_pi.recv() => self.pi_said(p),
                Some(_) = connections.join_next() => {}
                _ = look.tick() => {
                    let g = self.chat().glance();
                    let busy = self.window.is_some() || g.working || g.asks;
                    if idle.over(busy, Instant::now()) {
                        self.leave();
                    }
                    // It is there for a full round. The agent at work proves
                    // nothing: only the end of its turn does. Else work that
                    // ends Pi each time starts again for ever.
                    let rests = self.ready && (!g.working || g.asks);
                    if rests && looked {
                        self.chat().well();
                    }
                    looked = rests;
                }
                // The computer goes down, or the person ends this process.
                () = &mut stop, if !stopped => {
                    stopped = true;
                    self.leave();
                }
                () = tokio::time::sleep_until(next.unwrap_or_else(Instant::now)), if next.is_some() => {
                    if !self.harder() {
                        break Some("Pi did not end".into());
                    }
                }
            }
        };
        // No new window: from here on this is no session.
        self.record.remove(&self.dir);
        drop(self.listener);
        // Pi's last lines. Windows gives the end of them only when the
        // terminal closes, and that waits until they are read.
        let master = self.pi.master;
        let closes = tokio::task::spawn_blocking(move || drop(master));
        let window = self.window.take();
        let shown = window.as_ref().filter(|w| w.waits.is_none());
        let rest = async {
            while let Some(b) = self.pi.out.recv().await {
                if let Some(w) = shown {
                    w.peer.send(Frame::Output(b));
                }
            }
        };
        let _ = tokio::time::timeout(REST, rest).await;
        drop(self.pi.out);
        // What Pi said last can wait behind its end.
        while let Ok(p) = self.from_pi.try_recv() {
            self.over |= p == FromPi::Quit && self.ending.is_none();
        }
        let chat = &self.open.chat;
        let goes_on = !self.over && chat.is_kept();
        if !self.over && self.ending.is_none() {
            let why = error.clone();
            chat.freeze(Some(why.unwrap_or_else(|| "Pi ended by itself".into())));
        }
        let mut text = chat::last_words(chat.close(goes_on).await);
        if goes_on {
            text = vec![format!(
                "This session is not over. Go on with it: ether chat attach {}",
                self.record.id
            )];
        }
        let error = chat.refused().or(error);
        // Who hears of the end finds none of the files of this session.
        drop(self.open);
        for p in window.map(|w| w.peer).into_iter().chain(self.enders) {
            p.end(Why::Ended, text.clone(), error.clone());
        }
        // One that asked just now hears no more, and finds no session.
        drop(said);
        let gone = async { while connections.join_next().await.is_some() {} };
        let _ = tokio::time::timeout(GREET, gone).await;
        if goes_on && !stopped {
            chat_starter::ensure().await;
        }
        let _ = tokio::time::timeout(REST, closes).await;
    }

    /// Pi's output, for the window.
    fn output(&mut self, mut b: Vec<u8>) {
        if !self.ready {
            if !self.asked_cursor
                && let Some(at) = find(&b, CURSOR)
            {
                self.asked_cursor = true;
                b.drain(at..at + CURSOR.len());
                let _ = self.pi.keys.send(b"\x1b[1;1R".to_vec());
            }
            if self.early.len() + b.len() <= EARLY {
                self.early.extend_from_slice(&b);
            }
        }
        let Some(w) = &mut self.window else { return };
        if let Some((mark, typed)) = &mut w.waits {
            let Some(rest) = mark.find(&b) else { return };
            let typed = std::mem::take(typed);
            w.waits = None;
            b = rest;
            if self.full_keys {
                b.splice(..0, FULL_KEYS.iter().copied());
            }
            let _ = self.pi.keys.send(typed);
        }
        w.peer.send(Frame::Output(b));
        if w.peer.waits.load(Ordering::Relaxed) > BEHIND {
            let text = "This window did not take the output any more.".to_string();
            self.close(Why::Detached, vec![text]);
        }
    }

    fn pi_said(&mut self, p: FromPi) {
        match p {
            FromPi::Ready => {
                if !self.ready {
                    self.ready = true;
                    self.full_keys = find(&self.early, FULL_KEYS).is_some();
                    self.early = Vec::new();
                }
                match &self.window {
                    None => self.chat().screen(ScreenOrder::Hide),
                    // A change of the session can lose the order.
                    Some(w) if w.waits.is_some() => self.show(),
                    Some(_) => {}
                }
            }
            FromPi::Detach => self.close(Why::Detached, Vec::new()),
            // The same event comes when this process ends Pi.
            FromPi::Quit => self.over |= self.ending.is_none(),
        }
    }

    /// Asks for the whole screen for the window.
    fn show(&mut self) {
        let Some(w) = &mut self.window else { return };
        self.marks += 1;
        let mark = Mark::new(self.marks);
        let text = mark.text.clone();
        let typed = w.waits.take().map(|(_, t)| t).unwrap_or_default();
        w.waits = Some((mark, typed));
        self.chat().screen(ScreenOrder::Show { mark: text });
    }

    /// The window ends, and the session goes on.
    fn close(&mut self, why: Why, text: Vec<String>) {
        if let Some(w) = self.window.take() {
            w.peer.end(why, text, None);
            self.hide();
        }
    }

    fn hide(&self) {
        // Before that, nothing can hide it. It comes with `Ready`.
        if self.ready {
            self.chat().screen(ScreenOrder::Hide);
        }
    }

    fn size(&self, cols: u16, rows: u16) {
        let _ = self.pi.master.resize(size_of((cols, rows)));
    }

    fn said(&mut self, s: Said) {
        match s {
            Said::Ask(ask, peer) => match ask.what {
                What::Status => peer.send(Frame::Status(self.status())),
                What::Kill => {
                    self.enders.push(peer);
                    self.over = true;
                    self.quit();
                }
                What::Attach if ask.version == VERSION => self.attach(peer, ask.cols, ask.rows),
                What::Attach | What::Unknown => {
                    let id = &self.record.id;
                    let mut text = vec![
                        format!(
                            "This session runs with Ether {}. This window has another version and does not fit.",
                            env!("CARGO_PKG_VERSION")
                        ),
                        format!("End it with this version: ether chat kill {id}"),
                    ];
                    if let Some(t) = self.chat().glance().thread {
                        text.push(format!("Then go on with it: ether chat --resume {t}"));
                    }
                    peer.end(Why::Refused, text, None);
                }
            },
            Said::Frame(n, f) => {
                let Some(w) = self.window.as_mut().filter(|w| w.peer.n == n) else {
                    return;
                };
                match f {
                    Frame::Input(b) => match &mut w.waits {
                        // Pi does not read now.
                        Some((_, typed)) => typed.extend(b),
                        None => {
                            let _ = self.pi.keys.send(b);
                        }
                    },
                    Frame::Size { cols, rows } => self.size(cols, rows),
                    Frame::Detach => self.close(Why::Detached, Vec::new()),
                    _ => {}
                }
            }
            Said::Gone(n) => {
                self.enders.retain(|p| p.n != n);
                if self.window.as_ref().is_some_and(|w| w.peer.n == n) {
                    self.window = None;
                    self.hide();
                }
            }
        }
    }

    fn attach(&mut self, peer: Peer, cols: u16, rows: u16) {
        if let Some(old) = self.window.take() {
            old.peer.end(Why::Taken, Vec::new(), None);
        }
        self.size(cols, rows);
        peer.send(Frame::Status(self.status()));
        if !self.ready {
            peer.send(Frame::Output(self.early.clone()));
        }
        self.window = Some(Window { peer, waits: None });
        if self.ready {
            self.show();
        }
    }

    /// Ends this process. The session goes on later as it is now.
    fn leave(&mut self) {
        if !self.over {
            self.chat().freeze(None);
        }
        self.quit();
    }

    /// Ends Pi: it first gets the chance to do it.
    fn quit(&mut self) {
        if self.ending.is_some() {
            return;
        }
        self.ending = Some((0, Instant::now() + SOFT));
        match self.ready {
            true => self.chat().screen(ScreenOrder::Quit),
            false => {
                self.harder();
            }
        }
    }

    /// The next way to end Pi. False: there is none.
    fn harder(&mut self) -> bool {
        let how = self.ending.map_or(0, |(how, _)| how);
        self.ending = Some((how + 1, Instant::now() + SOFT));
        match how {
            0 => {
                let _ = self.pi.killer.kill();
            }
            1 => {
                if let Some(pid) = self.pi.pid {
                    ether_os::process::kill_child(pid);
                }
            }
            _ => return false,
        }
        true
    }
}

/// Takes the session `key` for this process, with its record.
async fn own(locks: &std::path::Path, key: &str) -> Result<(kept::Lock, Option<Kept>), NoStart> {
    let lock = kept::lock(locks, key).await.map_err(|e| e.to_string())?;
    Ok((lock.ok_or(NoStart::Runs)?, kept::read(locks, key)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_mark_is_found_in_pieces() {
        let mut m = Mark::new(12);
        let all = b"old screen\x1b]7777;ether-show;12\x07new screen".to_vec();
        for cut in 0..all.len() {
            let mut m = Mark::new(12);
            let mut got = m.find(&all[..cut]);
            if got.is_none() {
                got = m.find(&all[cut..]);
                assert_eq!(got.as_deref(), Some(&b"new screen"[..]), "{cut}");
            }
        }
        // The one of an earlier window is not it.
        assert_eq!(m.find(b"\x1b]7777;ether-show;1\x07new"), None);
        assert!(m.find(&[b'x'; 10_000]).is_none());
        assert!(m.seen.len() < 64);
    }

    #[test]
    fn a_session_is_idle_for_a_day_first() {
        let mut i = Idle::default();
        let t = Instant::now();
        let hour = Duration::from_secs(3600);
        assert!(!i.over(false, t));
        assert!(!i.over(false, t + 23 * hour));
        assert!(!i.over(true, t + 24 * hour));
        assert!(!i.over(false, t + 25 * hour));
        assert!(!i.over(false, t + 48 * hour));
        assert!(i.over(false, t + 49 * hour));
    }
}
