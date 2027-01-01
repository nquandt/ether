//! `ether chat`: an agent in this terminal, on this computer, without a
//! sandbox. The node's side is [`ether_api::local`]. See
//! `docs/design/local-sessions.md`.
//!
//! It prepares the session in the person's terminal and gives it to a
//! background process ([`crate::chat_holder`]), which has the terminal of Pi
//! and this module's [`Chat`]. `ether chat` is then a window onto it
//! ([`crate::chat_window`]). With no terminal, Pi runs in this process.
//!
//! Pi has its own TUI. It talks to the process that started it on loopback,
//! with a token in the path that is new at each start:
//!
//! - `model/...`: a model call, which goes to Ether with the person's
//!   sign-in. No model credential comes to this computer.
//! - `tool/<name>`: an Ether tool.
//! - `orders`: what the person writes, answers or stops in the web app. This
//!   process keeps a request to Ether open for it. The background process
//!   also shows, hides and ends the screen of Pi in this way.
//! - `event`: what is said and done (`runner/local/local-session.ts`). It becomes
//!   the thread in the person's own space, without secrets of known shapes.
//!
//! A tool of [`ether_api::helpers`] is also a request to Ether. The change that a
//! subagent made comes as a patch into the files of this start; the agent
//! applies it with its own tools.
//!
//! A message that Ether does not take now stays here and goes again, so the
//! person can work on while the network is away from Ether for a moment.
//! After each turn Ether gets Pi's session file too, so that the person can
//! go on on another computer (see [`crate::chat_session`]). This computer
//! keeps what it needs to go on by itself after a crash or a restart (see
//! [`crate::chat_kept`]).

use std::ffi::OsString;
use std::io::{self, IsTerminal};
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::body::{Body, Bytes};
use axum::extract::{Path as UrlPath, Request, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::{Json, Router};
use futures_util::{Stream, StreamExt};
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use reqwest::Method;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::process::Command;
use tokio::sync::{Notify, mpsc};

use crate::chat_holder::{self, FromWeb, ToHold};
use crate::chat_kept::{self as kept, Kept, Lock};
use crate::chat_session::{self, Resumed};
use crate::client::{Api, ClientError, ClientFile, Login, access_from_env};
use crate::program::Program;
use crate::{chat_node, chat_starter, chat_window};
use ether_api::helpers;
use ether_api::local::{
    BACKEND, CALL, CallHead, LocalEvents, LocalMessage, LocalModel, LocalRole, LocalSaved,
    LocalSetup, LocalStart, LocalStarted, MODEL, Numbered, Order,
};
use ether_api::secrets as clean;
use ether_data::parts::ToolLine;
use ether_data::types::LocalQuestion;
use ether_data::util::{now_ms, random_hex};

const EXTENSION: &str = include_str!("../../../runner/local/local-session.ts");
const TOOLS_EXTENSION: &str = include_str!("../../../runner/assets/ether-tools.ts");
/// How a file comes into `ether_file_save`: the code of the sandbox runner,
/// with its rules (only from the start folder and the temporary folder, no
/// secrets).
const SAVED: [(&str, &str); 2] = [
    ("saved.ts", include_str!("../../../runner/src/saved.ts")),
    ("secrets.ts", include_str!("../../../runner/src/secrets.ts")),
];
const PACKAGE: &str = "@earendil-works/pi-coding-agent";
/// How often an open session with no news says that it is there.
const ALIVE: Duration = Duration::from_secs(60);
/// How long one request with messages may take.
const SEND: Duration = Duration::from_secs(30);
/// How long the end of a session waits for its last messages.
const LAST: Duration = Duration::from_secs(10);
/// How long a model call waits for the first message, which gives the title.
const TITLE: Duration = Duration::from_secs(2);
/// How long Pi's extension waits for orders in one request.
const POLL: Duration = Duration::from_secs(25);
/// Ether sends at least an empty line in this time, or the request is dead.
const QUIET: Duration = Duration::from_secs(15);
/// The pause before the request for orders goes again.
const AGAIN: Duration = Duration::from_secs(2);
/// How long a call of a subagent tool goes on, with all its tries. Longer than
/// one wait on the node, and shorter than the 5 minutes that Pi's `fetch`
/// waits for an answer.
const HELPER: Duration = Duration::from_secs(240);
/// The longest output of a command in the thread, in characters: its end.
const OUTPUT: usize = 4_000;
/// The longest answer of a subagent tool: a patch in base64.
const ANSWER: usize = 2 * helpers::MAX_PATCH as usize;
/// The most messages of one request.
const BATCH: usize = 20;
/// Why a second Pi may not go on with a session.
const RUNS_HERE: &str = "this session runs on this computer already: see `ether chat list`, \
     then `ether chat attach <id>`";
/// Ether hears no more of the end of a turn that is older than this.
const OLD: Duration = Duration::from_millis(ether_api::local::LATE_MS);

#[derive(Clone, Debug, Default)]
pub struct Options {
    /// Choose an earlier session of this computer, or go on with the session
    /// of this thread.
    pub resume: Option<Option<String>>,
    /// Go on with the newest session of this folder.
    pub go_on: bool,
    /// Do not ask before commands and changes.
    pub auto: bool,
    /// The web app only shows the session.
    pub no_web_control: bool,
    pub backend: Option<String>,
    pub model: Option<String>,
    /// The first message.
    pub message: Option<String>,
}

// ---- The session ----

/// What one session of Pi said, on its way to its thread.
struct Session {
    key: String,
    /// Pi's file of it.
    file: Option<PathBuf>,
    inner: Mutex<Inner>,
    /// There is something to send.
    news: Notify,
    /// One request at a time.
    sending: tokio::sync::Mutex<()>,
    saving: tokio::sync::Mutex<Saved>,
    starting: tokio::sync::Mutex<()>,
    titled: Notify,
    /// No other process runs this session. None: nobody else can have it.
    lock: Mutex<Option<Lock>>,
}

/// How this process leaves a session.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Left {
    /// The person ended it.
    Closed,
    /// It goes on later: this computer keeps its record.
    Asleep,
}

/// What Ether has of the session file.
#[derive(Default)]
struct Saved {
    /// The length of the file at the last save.
    len: u64,
    /// This file has all that Ether had when this start began.
    checked: bool,
    /// Ether keeps what it has: no save in this start.
    never: bool,
}

#[derive(Default)]
struct Inner {
    title: Option<String>,
    started: Option<LocalStarted>,
    /// What Ether does not have yet, with the number of its last change.
    pending: Vec<(u64, LocalMessage)>,
    changes: u64,
    /// The newest message of the agent: its tool calls come after it.
    agent: Option<LocalMessage>,
    working: bool,
    question: Option<LocalQuestion>,
    /// The last turn that ended by itself, and when.
    ended: Option<(String, Instant)>,
    /// What the person has to know about the saved session.
    note: Option<String>,
    /// The end: its last request says so, and nothing comes after.
    left: Option<Left>,
    closed: bool,
    /// Ether hears of it before the first message: it had another
    /// connection, which is over.
    renew: bool,
    /// The session is in auto mode, or was before a restart.
    auto: bool,
    /// The record of this computer: what does not come from the other fields
    /// is up to date in it. None: it is not kept, or does not change any more.
    kept: Option<Kept>,
    written: Option<Kept>,
    /// Why Ether did not take the last request.
    problem: Option<String>,
}

impl Inner {
    /// Puts `m` in the queue, in the place of an earlier state of it.
    fn put(&mut self, m: LocalMessage) {
        self.changes += 1;
        let n = self.changes;
        match self.pending.iter_mut().find(|(_, p)| p.id == m.id) {
            Some(p) => *p = (n, m),
            None => self.pending.push((n, m)),
        }
    }

    fn well(&mut self) {
        if let Some(k) = &mut self.kept {
            k.tries = 0;
            k.problem = None;
        }
    }

    fn status(&self) -> String {
        match (&self.problem, &self.note, &self.started) {
            (Some(p), _, _) => format!("Ether: not saved now ({p})"),
            (None, Some(n), _) => format!("Ether: {n}"),
            (None, None, None) => "Ether: the thread starts with your first message".into(),
            (None, None, Some(_)) => "Ether: saved in your space".into(),
        }
    }
}

/// Where this process is.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Place {
    pub computer: String,
    pub folder: String,
    pub branch: Option<String>,
    pub commit: Option<String>,
    /// The folder for the files of this start, outside the project. None: the
    /// agent gets no subagents.
    pub files: Option<PathBuf>,
}

pub struct Chat {
    api: Api,
    space: String,
    pub setup: LocalSetup,
    place: Place,
    /// The person may use the web app for this session.
    control: bool,
    /// The session that the person chose with `--resume <thread>`: what
    /// Ether has of it is known, and may go.
    chosen: Option<String>,
    now: Mutex<Option<Arc<Session>>>,
    /// Orders for the extension, with their numbers. One of the screen has 0.
    orders: Mutex<Vec<(u64, ForPi)>>,
    ordered: Notify,
    /// The background process, which has the terminal of Pi.
    holder: Mutex<Option<mpsc::UnboundedSender<FromPi>>>,
    /// The folder with the locks and the records. None: a test without them.
    folder: Option<PathBuf>,
    /// What each session of this process has in its record. None: only a
    /// session with a background process has one.
    keeps: Option<Kept>,
    /// The session that Pi opens first, when it is known.
    first: Mutex<Option<First>>,
    /// Why Pi may not go on.
    refused: Mutex<Option<String>>,
}

/// A session that is locked before Pi starts.
pub struct First {
    pub key: String,
    pub lock: Lock,
    /// It goes on after a crash or a restart, with the same connection.
    pub again: Option<Kept>,
}

/// What the background process gives to its session.
pub struct Held {
    /// The ID of the session on this computer.
    pub id: String,
    /// The socket where Pi listens while it lives.
    pub pi: String,
    pub first: Option<First>,
}

/// An order for the extension.
#[derive(Debug, Serialize)]
#[serde(untagged)]
enum ForPi {
    Web(Order),
    Screen(ScreenOrder),
}

/// What this side wants from the extension. The most is for Pi's screen.
#[derive(Debug, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ScreenOrder {
    /// Write `mark`, then all modes and the whole screen.
    Show {
        mark: String,
    },
    Hide,
    /// The first message of a session from the web app. It is no argument of
    /// Pi, which would read files and options in it.
    Begin {
        text: String,
    },
    /// End the session, also in the middle of a turn.
    Quit,
}

/// What the extension tells the background process.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FromPi {
    /// It takes a [`ScreenOrder`]. Again after each change of the session.
    Ready,
    /// The person wants to close the window.
    Detach,
    /// Pi ends, and no signal of the computer did that.
    Quit,
}

/// A session at a glance.
#[derive(Clone, Debug, Default)]
pub struct Glance {
    pub title: Option<String>,
    pub working: bool,
    pub asks: bool,
    pub thread: Option<String>,
}

/// What the extension tells.
#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Event {
    Session {
        id: String,
        #[serde(default)]
        file: Option<PathBuf>,
        /// It is in auto mode, or was before a restart.
        #[serde(default)]
        auto: bool,
    },
    /// Pi's screen can be shown and hidden.
    Screen,
    Detach,
    /// Pi ends because the person wants it.
    Quit,
    /// The person turned the questions off or on.
    Auto {
        on: bool,
    },
    /// None: the question is closed.
    Question {
        question: Option<LocalQuestion>,
    },
    Working {
        on: bool,
        /// The person stopped it.
        #[serde(default)]
        stopped: bool,
    },
    Message {
        role: String,
        text: String,
        error: Option<String>,
    },
    Tool {
        name: String,
        #[serde(default)]
        args: Value,
        failed: bool,
        #[serde(default)]
        output: String,
    },
}

/// `s` without secrets of known shapes.
fn cleaned(s: &str) -> String {
    let mut s = s.to_string();
    clean::text(&mut s, false, &mut |_, _, _| {});
    s
}

/// The end of `s`, at most `max` characters.
fn tail(s: &str, max: usize) -> String {
    let n = s.chars().count();
    match n > max {
        true => format!("…{}", s.chars().skip(n - max).collect::<String>()),
        false => s.into(),
    }
}

/// A tool call as a line of the thread.
fn tool_line(name: &str, args: &Value, failed: bool, output: &str) -> ToolLine {
    let title = cleaned(&ether_api::tools::tool_title(&json!(name), args, true));
    let command = args["command"].as_str().map(cleaned);
    // The text of a file that the agent read is not for the thread.
    let shown = (failed || name == "bash") && !output.trim().is_empty();
    ToolLine {
        command: command.filter(|c| !title.contains(c.as_str())),
        title,
        failed,
        size: output.len() as u64,
        output: shown.then(|| tail(&cleaned(output), OUTPUT)),
        thread: None,
    }
}

fn why(e: &ClientError) -> String {
    match e {
        ClientError::Http(_) => "Ether does not answer".into(),
        e => e.to_string(),
    }
}

impl Chat {
    /// Asks Ether what the agent needs.
    pub async fn open(
        api: Api,
        place: Place,
        o: &Options,
        chosen: Option<String>,
    ) -> Result<Arc<Chat>, ClientError> {
        let (space, setup) = Chat::ask(&api, &place, o).await?;
        Ok(Chat::new(
            api,
            space,
            setup,
            place,
            !o.no_web_control,
            chosen,
            None,
        ))
    }

    /// The person's space, and what the agent needs.
    async fn ask(
        api: &Api,
        place: &Place,
        o: &Options,
    ) -> Result<(String, LocalSetup), ClientError> {
        let me = api.me().await?;
        let space = me.person.space.clone();
        let mut path = format!("/s/{space}/local?");
        for (k, v) in [("backend", &o.backend), ("model", &o.model)] {
            if let Some(v) = v {
                path += &format!("{k}={}&", utf8_percent_encode(v, NON_ALPHANUMERIC));
            }
        }
        if place.files.is_some() {
            path += "helpers=true&subagents=true";
        }
        let req = api.request(Method::GET, &path, None);
        let text = api.checked(req).await?.text().await?;
        // An older version answers with the page of its web app.
        let mut setup: LocalSetup = serde_json::from_str(&text).map_err(|_| {
            ClientError::Other(format!(
                "{} has a version of Ether without local sessions: update it first",
                api.base
            ))
        })?;
        // Version 0.1.26 tells only of the one model.
        if setup.models.is_empty() {
            setup.models.push(LocalModel {
                backend: setup.backend.clone(),
                backend_name: setup.backend_name.clone(),
                model: setup.model.clone(),
                api: setup.api.clone(),
                entry: setup.entry.clone(),
            });
        }
        Ok((space, setup))
    }

    fn new(
        api: Api,
        space: String,
        setup: LocalSetup,
        place: Place,
        control: bool,
        chosen: Option<String>,
        // The folder for the field of this name.
        here: Option<(PathBuf, Option<Held>)>,
    ) -> Arc<Chat> {
        let (folder, held) = here.map_or((None, None), |(f, h)| (Some(f), h));
        let keeps = held.as_ref().map(|h| Kept {
            id: h.id.clone(),
            url: api.base.clone(),
            space: space.clone(),
            place: Place {
                files: None,
                ..place.clone()
            },
            host: crate::chat_kept::here(),
            since: now_ms(),
            control,
            backend: setup.backend.clone(),
            model: setup.model.clone(),
            path: std::env::var("PATH").ok(),
            pi: Some(h.pi.clone()),
            ..Kept::default()
        });
        Arc::new(Chat {
            api,
            space,
            setup,
            place,
            control,
            chosen,
            now: Mutex::new(None),
            orders: Mutex::default(),
            ordered: Notify::new(),
            holder: Mutex::default(),
            folder,
            keeps,
            first: Mutex::new(held.and_then(|h| h.first)),
            refused: Mutex::default(),
        })
    }

    /// Pi's terminal is in the hands of the caller: what the extension tells
    /// about its screen comes here.
    pub fn hold(&self) -> mpsc::UnboundedReceiver<FromPi> {
        let (to, from) = mpsc::unbounded_channel();
        *self.holder.lock().expect("lock") = Some(to);
        from
    }

    pub fn screen(&self, o: ScreenOrder) {
        self.order(0, ForPi::Screen(o));
    }

    fn order(&self, n: u64, o: ForPi) {
        self.orders.lock().expect("lock").push((n, o));
        self.ordered.notify_one();
    }

    pub fn glance(&self) -> Glance {
        let Some(s) = self.session() else {
            return Glance::default();
        };
        let i = s.inner.lock().expect("lock");
        Glance {
            title: i.title.clone(),
            working: i.working,
            asks: i.question.is_some(),
            thread: i.started.as_ref().map(|t| t.thread.clone()),
        }
    }

    fn session(&self) -> Option<Arc<Session>> {
        self.now.lock().expect("lock").clone()
    }

    /// The thread of the session, which starts now if it did not yet.
    async fn started(&self, s: &Session) -> Result<LocalStarted, ClientError> {
        let _one = s.starting.lock().await;
        if let Some(t) = &s.inner.lock().expect("lock").started {
            return Ok(t.clone());
        }
        let titled = s.titled.notified();
        if s.inner.lock().expect("lock").title.is_none() {
            let _ = tokio::time::timeout(TITLE, titled).await;
        }
        let text = s.inner.lock().expect("lock").title.clone();
        let body = LocalStart {
            key: s.key.clone(),
            text: text.unwrap_or_default(),
            computer: self.place.computer.clone(),
            folder: self.place.folder.clone(),
            branch: self.place.branch.clone(),
            commit: self.place.commit.clone(),
            backend: Some(self.setup.backend.clone()),
            model: Some(self.setup.model.clone()),
            control: self.control,
        };
        let path = format!("/s/{}/local", self.space);
        let t: LocalStarted = self.api.json(Method::POST, &path, Some(&body)).await?;
        s.inner.lock().expect("lock").started = Some(t.clone());
        self.keep(s);
        Ok(t)
    }

    /// Writes the record of the session when it changed. A session that said
    /// nothing has none.
    fn keep(&self, s: &Session) {
        let Some(dir) = &self.folder else { return };
        let mut i = s.inner.lock().expect("lock");
        let i = &mut *i;
        let Some(k) = &mut i.kept else { return };
        if i.title.is_none() && i.started.is_none() {
            return;
        }
        k.title.clone_from(&i.title);
        k.started.clone_from(&i.started);
        k.auto = i.auto;
        k.working = i.working;
        k.asks = i.question.is_some();
        // One that fails goes again with the next change.
        if i.written.as_ref() != Some(k) && k.write(dir).is_ok() {
            i.written = Some(k.clone());
        }
    }

    /// The record stays as it is now: the session ends here, but not by the
    /// person. `problem`: why, when that was no good end.
    pub fn freeze(&self, problem: Option<String>) {
        let Some(s) = self.session() else { return };
        let mut i = s.inner.lock().expect("lock");
        let had = i.written.is_some();
        let k = i.kept.take();
        if let (Some(mut k), Some(dir), Some(p), true) = (k, &self.folder, problem, had) {
            k.problem = Some(p);
            k.failed = now_ms();
            let _ = k.write(dir);
        }
    }

    /// The session works: starts that failed before do not count any more.
    pub fn well(&self) {
        let Some(s) = self.session() else { return };
        s.inner.lock().expect("lock").well();
        self.keep(&s);
    }

    /// Why Pi may not go on with its session.
    pub fn refused(&self) -> Option<String> {
        self.refused.lock().expect("lock").clone()
    }

    /// Sends what waits, and the end of a session.
    async fn flush(&self, s: &Session) -> Result<(), ClientError> {
        let _one = s.sending.lock().await;
        loop {
            let (batch, more, working, question, ended, left) = {
                let i = s.inner.lock().expect("lock");
                let new = i.started.is_none() && i.pending.is_empty() && !i.renew;
                if i.closed || new {
                    return Ok(());
                }
                let batch: Vec<_> = i.pending.iter().take(BATCH).cloned().collect();
                let more = i.pending.len() > batch.len();
                let question = i.question.clone();
                // An old end is no news: Ether did not answer for long.
                let ended = i.ended.clone().filter(|_| !more);
                let ended = ended.filter(|(_, at)| at.elapsed() < OLD).map(|(id, _)| id);
                (
                    batch,
                    more,
                    i.working,
                    question,
                    ended,
                    i.left.filter(|_| !more),
                )
            };
            let t = self.started(s).await?;
            let (numbers, messages): (Vec<u64>, Vec<_>) = batch.into_iter().unzip();
            let body = LocalEvents {
                conn: t.conn,
                messages,
                working,
                question,
                ended,
                closed: left == Some(Left::Closed),
                asleep: left == Some(Left::Asleep),
            };
            let path = format!("/s/{}/local/{}/events", self.space, t.thread);
            let send = self.api.json::<Value, _>(Method::POST, &path, Some(&body));
            tokio::time::timeout(SEND, send)
                .await
                .map_err(|_| ClientError::Other("Ether does not answer".into()))??;
            let mut i = s.inner.lock().expect("lock");
            // One that changed meanwhile goes again.
            i.pending.retain(|(n, _)| !numbers.contains(n));
            i.problem = None;
            i.closed = left.is_some();
            if !more {
                return Ok(());
            }
        }
    }

    /// Sends the news of a session until it ends.
    async fn sender(self: Arc<Self>, s: Arc<Session>) {
        let mut pause = Duration::from_secs(1);
        let mut listens = !self.control;
        loop {
            let _ = tokio::time::timeout(ALIVE, s.news.notified()).await;
            while let Err(e) = self.flush(&s).await {
                s.inner.lock().expect("lock").problem = Some(why(&e));
                // The person resumed it in another terminal.
                if matches!(&e, ClientError::Api { code, .. } if code == "taken_over") {
                    return;
                }
                tokio::time::sleep(pause).await;
                pause = (pause * 2).min(Duration::from_secs(30));
            }
            pause = Duration::from_secs(1);
            let started = s.inner.lock().expect("lock").started.clone();
            if let Some(t) = started.filter(|_| !listens) {
                listens = true;
                tokio::spawn(self.clone().orders_of(s.clone(), t));
            }
            // It goes again with the next news if Ether does not take it now.
            let _ = self.save(&s).await;
            if s.inner.lock().expect("lock").left.is_some() {
                return;
            }
        }
    }

    /// Saves Pi's session file in Ether, when a turn is complete and the file
    /// is longer than at the last save.
    async fn save(&self, s: &Session) -> Result<(), ClientError> {
        let mut saved = s.saving.lock().await;
        let started = {
            let i = s.inner.lock().expect("lock");
            i.started.clone().filter(|_| !i.working)
        };
        let (Some(t), Some(file), false) = (started, &s.file, saved.never) else {
            return Ok(());
        };
        let len = std::fs::metadata(file).map_or(0, |m| m.len());
        if len <= saved.len {
            return Ok(());
        }
        let file = file.clone();
        let read = move || {
            let text = std::fs::read_to_string(file).ok()?;
            let text = chat_session::for_ether(&text);
            Some((chat_session::entries(&text), chat_session::packed(&text)))
        };
        let Ok(Some((entries, packed))) = tokio::task::spawn_blocking(read).await else {
            return Ok(());
        };
        let path = format!("/s/{}/local/{}", self.space, t.thread);
        if !saved.checked && self.chosen.as_ref() != Some(&s.key) {
            let old: LocalSaved = self.api.json(Method::GET, &path, None::<&()>).await?;
            let old = old.session.map(|o| chat_session::entries(&o));
            if old.is_some_and(|o| !o.is_subset(&entries)) {
                saved.never = true;
                s.inner.lock().expect("lock").note = Some(format!(
                    "this session went on on another computer. To get that: ether chat --resume {}",
                    t.thread
                ));
                return Ok(());
            }
        }
        saved.checked = true;
        let Some(packed) = packed else {
            saved.never = true;
            s.inner.lock().expect("lock").note = Some(
                "the messages are saved; the session is too large for another computer".into(),
            );
            return Ok(());
        };
        let path = format!("{path}/session/{}", t.conn);
        let req = self.api.request(Method::POST, &path, None).body(packed);
        let req = req.header(header::CONTENT_TYPE, "application/gzip");
        self.api.checked(req.timeout(SEND)).await?;
        saved.len = len;
        Ok(())
    }

    /// Takes what the person does in the web app, until the session ends.
    async fn orders_of(self: Arc<Self>, s: Arc<Session>, t: LocalStarted) {
        let kept = s.inner.lock().expect("lock").kept.clone();
        let mut after = kept.map_or(0, |k| k.after);
        loop {
            let from = after;
            let one = each_order(&self.api, &self.space, &t, from, |o| {
                let now = self.session().is_some_and(|n| Arc::ptr_eq(&n, &s));
                if o.n > after && now {
                    self.order(o.n, ForPi::Web(o.order));
                }
                after = after.max(o.n);
                ControlFlow::Continue(())
            });
            match one.await {
                Ok(()) => {}
                Err(ClientError::Other(_)) => return,
                Err(ClientError::Api { status, .. }) if status < 500 => return,
                Err(_) => {}
            }
            if s.inner.lock().expect("lock").left.is_some() {
                return;
            }
            tokio::time::sleep(AGAIN).await;
        }
    }

    /// The next orders for the extension; none after a time without one.
    async fn next_orders(&self) -> Vec<ForPi> {
        loop {
            let got = std::mem::take(&mut *self.orders.lock().expect("lock"));
            if !got.is_empty() {
                // Pi has them from here on: after a restart they do not come
                // again.
                let last = got.iter().map(|(n, _)| *n).max().unwrap_or(0);
                if let Some(s) = self.session().filter(|_| last > 0) {
                    if let Some(k) = &mut s.inner.lock().expect("lock").kept {
                        k.after = last;
                    }
                    self.keep(&s);
                }
                return got.into_iter().map(|(_, o)| o).collect();
            }
            if tokio::time::timeout(POLL, self.ordered.notified())
                .await
                .is_err()
            {
                return Vec::new();
            }
        }
    }

    /// Takes in what the extension tells. Returns the status for the TUI.
    async fn event(self: &Arc<Self>, e: Event) -> String {
        if let Event::Session { id, file, auto } = e {
            self.opened(id, file, auto).await;
            return self.status();
        }
        let told = match &e {
            Event::Screen => Some(FromPi::Ready),
            Event::Detach => Some(FromPi::Detach),
            Event::Quit => Some(FromPi::Quit),
            _ => None,
        };
        if let Some(told) = told {
            if let Some(to) = &*self.holder.lock().expect("lock") {
                let _ = to.send(told);
            }
            return self.status();
        }
        let Some(s) = self.session() else {
            return String::new();
        };
        {
            let mut i = s.inner.lock().expect("lock");
            match e {
                Event::Session { .. } | Event::Screen | Event::Detach | Event::Quit => {}
                Event::Auto { on } => i.auto = on,
                Event::Working { on, stopped } => {
                    if i.working && !on && !stopped {
                        i.ended = Some((random_hex(12), Instant::now()));
                        i.well();
                    }
                    i.working = on;
                }
                Event::Question { question } => {
                    i.question = question.map(|q| LocalQuestion {
                        text: cleaned(&q.text),
                        ..q
                    });
                }
                Event::Message { role, text, error } => {
                    let person = role == "user";
                    let mut text = cleaned(&text);
                    if let Some(e) = error {
                        let gap = if text.is_empty() { "" } else { "\n\n" };
                        text = format!("{text}{gap}The model call failed: {}", cleaned(&e));
                    }
                    if person && i.title.is_none() {
                        i.title = Some(text.clone());
                        s.titled.notify_one();
                    }
                    let m = LocalMessage {
                        id: random_hex(12),
                        role: if person {
                            LocalRole::Person
                        } else {
                            LocalRole::Agent
                        },
                        text,
                        tools: Vec::new(),
                    };
                    if !person {
                        i.agent = Some(m.clone());
                    }
                    // A message of tool calls only comes with its first one.
                    if !m.text.trim().is_empty() {
                        i.put(m);
                    }
                }
                Event::Tool {
                    name,
                    args,
                    failed,
                    output,
                } => {
                    if let Some(mut m) = i.agent.take() {
                        m.tools.push(tool_line(&name, &args, failed, &output));
                        i.put(m.clone());
                        i.agent = Some(m);
                    }
                }
            }
        }
        self.keep(&s);
        s.news.notify_one();
        self.status()
    }

    /// Pi has the session `key` now.
    async fn opened(self: &Arc<Self>, key: String, file: Option<PathBuf>, auto: bool) {
        if self.session().is_some_and(|s| s.key == key) {
            return;
        }
        // The person left the one before.
        let old = self.now.lock().expect("lock").take();
        if let Some(old) = old {
            let me = self.clone();
            tokio::spawn(async move { me.end(&old, Left::Closed).await });
        }
        let (lock, again, before) = match self.mine(&key).await {
            Ok(mine) => mine,
            Err(why) => {
                *self.refused.lock().expect("lock") = Some(why);
                return;
            }
        };
        let mut inner = Inner {
            auto,
            kept: self.keeps.clone(),
            renew: before.is_some(),
            title: before.and_then(|b| b.title),
            ..Inner::default()
        };
        if let Some(k) = &mut inner.kept {
            k.key.clone_from(&key);
            k.file.clone_from(&file);
        }
        if let (Some(a), Some(k)) = (again, &mut inner.kept) {
            k.after = a.after;
            k.since = a.since;
            k.tries = a.tries;
            k.problem = a.problem;
            k.failed = a.failed;
            inner.started = a.started;
            inner.title = a.title;
            // The agent goes on in a moment. A crash before that changes
            // nothing.
            inner.working = a.working || a.asks;
        }
        let new = Arc::new(Session {
            key,
            file,
            inner: Mutex::new(inner),
            news: Notify::new(),
            sending: Default::default(),
            saving: Default::default(),
            starting: Default::default(),
            titled: Notify::new(),
            lock: Mutex::new(lock),
        });
        self.keep(&new);
        *self.now.lock().expect("lock") = Some(new.clone());
        // Ether hears at once that a session is back.
        new.news.notify_one();
        tokio::spawn(self.clone().sender(new));
    }

    /// Takes the session `key` for this process: its lock, its record when it
    /// goes on after a restart, and the record that is there when Pi opened a
    /// session that sleeps.
    async fn mine(&self, key: &str) -> Result<(Option<Lock>, Option<Kept>, Option<Kept>), String> {
        let first = self.first.lock().expect("lock").take();
        if let Some(f) = first.filter(|f| f.key == key) {
            let old = self.folder.as_ref().and_then(|d| kept::read(d, key));
            let old = old.filter(|_| f.again.is_none());
            return Ok((Some(f.lock), f.again, old));
        }
        let Some(dir) = &self.folder else {
            return Ok((None, None, None));
        };
        let lock = kept::lock(dir, key).await;
        let lock = lock.map_err(|e| format!("this session cannot be locked: {e}"))?;
        let Some(lock) = lock else {
            return Err(RUNS_HERE.into());
        };
        let old = kept::read(dir, key);
        if let Some(old) = &old {
            old.last_pi_gone().await?;
        }
        Ok((Some(lock), None, old))
    }

    fn status(&self) -> String {
        self.session()
            .map(|s| s.inner.lock().expect("lock").status())
            .unwrap_or_default()
    }

    /// Ends a session: its last messages, and that it is closed or sleeps.
    /// Returns how many messages Ether did not take.
    async fn end(&self, s: &Session, how: Left) -> usize {
        {
            let mut i = s.inner.lock().expect("lock");
            i.working = false;
            i.question = None;
            i.left = Some(how);
            i.kept = None;
        }
        let lock = s.lock.lock().expect("lock").take();
        if let (Left::Closed, Some(l)) = (how, &lock) {
            // First of all: it must not come back when this process dies now.
            l.forget(s.file.as_deref());
        }
        s.news.notify_one();
        let done = tokio::time::timeout(LAST, self.flush(s)).await;
        if matches!(done, Ok(Ok(()))) {
            let _ = tokio::time::timeout(LAST, self.save(s)).await;
        }
        match done {
            Ok(Ok(())) => 0,
            _ => s.inner.lock().expect("lock").pending.len().max(1),
        }
    }

    /// Whether the session of now has a record: it can go on later.
    pub fn is_kept(&self) -> bool {
        let s = self.session();
        s.is_some_and(|s| s.inner.lock().expect("lock").written.is_some())
    }

    /// Ends the session of now: the person did that, or it goes on later
    /// (`asleep`). Returns its thread and the address of it, if it has one,
    /// and how many messages Ether did not take.
    pub async fn close(&self, asleep: bool) -> (Option<(String, String)>, usize) {
        let Some(s) = self.session() else {
            return (None, 0);
        };
        let how = if asleep { Left::Asleep } else { Left::Closed };
        let left = self.end(&s, how).await;
        let i = s.inner.lock().expect("lock");
        let link = i.started.as_ref().map(|t| {
            let page = format!("{}/threads/{}/{}", self.api.base, self.space, t.thread);
            (t.thread.clone(), page)
        });
        (link, left)
    }

    /// One call of the gateway or of a subagent tool: its status and headers,
    /// then its body. A call with [`CALL`] can go again, so it also ends when
    /// the connection is silent.
    async fn call(
        &self,
        rest: &str,
        model: Option<&LocalModel>,
        headers: &axum::http::HeaderMap,
        body: Bytes,
    ) -> Result<
        (
            CallHead,
            impl Stream<Item = Result<Bytes, io::Error>> + use<>,
        ),
        ClientError,
    > {
        let s = self
            .session()
            .ok_or_else(|| ClientError::Other("the session did not start yet".into()))?;
        let t = self.started(&s).await?;
        if let (Some(m), Some(k)) = (model, &mut s.inner.lock().expect("lock").kept) {
            k.backend.clone_from(&m.backend);
            k.model.clone_from(&m.model);
        }
        let path = format!(
            "/s/{}/local/{}/call/{}/{rest}",
            self.space, t.thread, t.conn
        );
        let mut req = self.api.request(Method::POST, &path, None).body(body);
        if let Some(m) = model {
            for (k, v) in [(BACKEND, &m.backend), (MODEL, &m.model)] {
                req = req.header(k, utf8_percent_encode(v, NON_ALPHANUMERIC).to_string());
            }
        }
        for (k, v) in headers {
            let n = k.as_str();
            if matches!(n, "content-type" | "accept" | CALL)
                || n.starts_with("anthropic-")
                || n.starts_with("openai-")
            {
                req = req.header(k, v);
            }
        }
        let again = headers.contains_key(CALL);
        let resp = within(again, SEND, self.api.checked(req)).await??;
        let mut stream = resp.bytes_stream();
        let mut start: Vec<u8> = Vec::new();
        loop {
            // Empty lines while the call waits.
            let skip = start.iter().take_while(|b| **b == b'\n').count();
            start.drain(..skip);
            if let Some(end) = start.iter().position(|b| *b == b'\n') {
                let head = serde_json::from_slice(&start[..end])
                    .map_err(|e| ClientError::Other(format!("not an answer of Ether: {e}")))?;
                let rest = Bytes::from(start.split_off(end + 1));
                let first = futures_util::stream::iter((!rest.is_empty()).then_some(Ok(rest)));
                return Ok((
                    head,
                    first.chain(stream.map(|c| c.map_err(io::Error::other))),
                ));
            }
            match within(again, QUIET, stream.next()).await? {
                Some(c) => start.extend_from_slice(&c?),
                None => return Err(ClientError::Other("Ether ended the call".into())),
            }
        }
    }

    /// One call of a subagent tool. While Ether is away it goes again with the
    /// same ID, so it does nothing twice.
    async fn helper(&self, files: &Path, name: &str, args: Bytes) -> Result<String, String> {
        let id = random_hex(12).parse().expect("hex is a header value");
        let headers =
            axum::http::HeaderMap::from_iter([(axum::http::HeaderName::from_static(CALL), id)]);
        let until = tokio::time::Instant::now() + HELPER;
        loop {
            let one = self.helper_once(name, &headers, args.clone());
            let e = match tokio::time::timeout_at(until, one).await {
                Ok(Ok((status, text))) if status < 300 => {
                    return match ether_api::helpers::canonical(name) {
                        Some(helpers::TAKE) => keep_patch(files, &text),
                        _ => Ok(text),
                    };
                }
                Ok(Ok((status, text))) if status < 500 => return Err(text),
                Ok(Err(e @ (ClientError::SignedOut(_) | ClientError::NotSignedIn(_)))) => {
                    return Err(e.to_string());
                }
                Ok(Err(ClientError::Api {
                    status, message, ..
                })) if status < 500 => return Err(message),
                Ok(Ok((_, text))) => text,
                Ok(Err(e)) => why(&e),
                Err(_) => "Ether does not answer".into(),
            };
            let next = tokio::time::Instant::now() + AGAIN;
            if next >= until {
                return Err(format!(
                    "{e}. Subagents that work go on: call the tool again later"
                ));
            }
            tokio::time::sleep_until(next).await;
        }
    }

    async fn helper_once(
        &self,
        name: &str,
        headers: &axum::http::HeaderMap,
        args: Bytes,
    ) -> Result<(u16, String), ClientError> {
        let (head, body) = self
            .call(&format!("ether/{name}"), None, headers, args)
            .await?;
        tokio::pin!(body);
        let mut text = Vec::new();
        while let Some(c) = within(true, QUIET, body.next()).await? {
            let c = c.map_err(|e| ClientError::Other(e.to_string()))?;
            text.extend_from_slice(&c);
            if text.len() > ANSWER {
                return Err(ClientError::Other("the answer is too large".into()));
            }
        }
        Ok((head.status, String::from_utf8_lossy(&text).into_owned()))
    }
}

/// One request for what the person did in the web app after the order `after`,
/// until it ends or `f` breaks it. An older version of Ether has none:
/// [`ClientError::Other`].
pub async fn each_order(
    api: &Api,
    space: &str,
    t: &LocalStarted,
    after: u64,
    f: impl FnMut(Numbered) -> ControlFlow<()>,
) -> Result<(), ClientError> {
    let path = format!(
        "/s/{space}/local/{}/orders/{}?after={after}",
        t.thread, t.conn
    );
    each_line(api, api.request(Method::GET, &path, None), f).await
}

/// Each line of an answer that stays open, until it ends or `f` breaks it. An
/// older version of Ether answers with something else:
/// [`ClientError::Other`].
pub async fn each_line<T: serde::de::DeserializeOwned>(
    api: &Api,
    req: reqwest::RequestBuilder,
    mut f: impl FnMut(T) -> ControlFlow<()>,
) -> Result<(), ClientError> {
    let r = api.checked(req).await?;
    let kind = r.headers().get(header::CONTENT_TYPE);
    if kind.is_none_or(|k| !k.as_bytes().starts_with(b"text/event-stream")) {
        return Err(ClientError::Other("an older version of Ether".into()));
    }
    let mut stream = r.bytes_stream();
    let mut buf: Vec<u8> = Vec::new();
    while let Ok(Some(Ok(c))) = tokio::time::timeout(QUIET, stream.next()).await {
        buf.extend_from_slice(&c);
        while let Some(end) = buf.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = buf.drain(..=end).collect();
            if let Ok(o) = serde_json::from_slice(&line)
                && f(o).is_break()
            {
                return Ok(());
            }
        }
    }
    Ok(())
}

/// `f`, for at most `most` if the call can go again.
async fn within<T>(
    again: bool,
    most: Duration,
    f: impl Future<Output = T>,
) -> Result<T, ClientError> {
    match again {
        true => tokio::time::timeout(most, f)
            .await
            .map_err(|_| ClientError::Other("Ether does not answer".into())),
        false => Ok(f.await),
    }
}

/// Puts the patch of a [`helpers::LocalTake`] into the files of this start.
/// The text for the agent.
fn keep_patch(files: &Path, answer: &str) -> Result<String, String> {
    let cut = |e: String| format!("the change did not come in full, call the tool again: {e}");
    let t: helpers::LocalTake = serde_json::from_str(answer).map_err(|e| cut(e.to_string()))?;
    let Some(patch) = t.patch else {
        return Ok(t.text);
    };
    let patch = data_encoding::BASE64
        .decode(patch.as_bytes())
        .map_err(|e| cut(e.to_string()))?;
    // An ID of Ether is letters, digits and `_`. It is a file name here.
    let name: String = t
        .helper
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || "_-".contains(*c))
        .collect();
    let path = files.join(format!("subagent-{name}.patch"));
    ether_os::files::replace_private(&path, &patch)
        .map_err(|e| format!("the patch could not be written: {e}"))?;
    Ok(t.text + &helpers::patch_text(&path.to_string_lossy()))
}

// ---- The loopback address ----

fn failed(e: &ClientError) -> Response {
    let status = match e {
        ClientError::Api { status, .. } => *status,
        ClientError::SignedOut(_) | ClientError::NotSignedIn(_) => 401,
        _ => 503,
    };
    let status = StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY);
    let body = json!({"error": {"type": "ether", "message": e.to_string()}});
    (status, Json(body)).into_response()
}

async fn on_model(State(chat): State<Arc<Chat>>, req: Request) -> Response {
    let full = req.uri().path_and_query().map_or("", |p| p.as_str());
    let Some((_, rest)) = full.split_once("/model/") else {
        return StatusCode::NOT_FOUND.into_response();
    };
    // `<place in the list of models>/<path of the API>`
    let found = rest.split_once('/').and_then(|(i, rest)| {
        let m = chat.setup.models.get(i.parse::<usize>().ok()?)?;
        Some((m.clone(), rest.to_string()))
    });
    let Some((model, rest)) = found else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let headers = req.headers().clone();
    let Ok(body) = axum::body::to_bytes(req.into_body(), usize::MAX).await else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    match chat.call(&rest, Some(&model), &headers, body).await {
        Ok((head, body)) => {
            let mut r = Response::builder().status(head.status);
            if let Some(t) = head.content_type {
                r = r.header(header::CONTENT_TYPE, t);
            }
            if let Some(t) = head.retry_after {
                r = r.header(header::RETRY_AFTER, t);
            }
            r.body(Body::from_stream(body))
                .unwrap_or_else(|_| StatusCode::BAD_GATEWAY.into_response())
        }
        Err(e) => failed(&e),
    }
}

/// The contract of `ether-tools.ts`: `{id, args}` in, `{text, is_error}` out.
async fn on_tool(
    State(chat): State<Arc<Chat>>,
    UrlPath(name): UrlPath<String>,
    Json(b): Json<Value>,
) -> Json<Value> {
    let headers = axum::http::HeaderMap::new();
    let args = Bytes::from(b["args"].to_string());
    if let Some(files) = &chat.place.files
        && helpers::is_tool(&name)
    {
        let (text, is_error) = match chat.helper(files, &name, args).await {
            Ok(t) => (t, false),
            Err(e) => (e, true),
        };
        return Json(json!({ "text": text, "is_error": is_error }));
    }
    let answer = async {
        let (head, body) = chat
            .call(&format!("ether/{name}"), None, &headers, args)
            .await?;
        let body = axum::body::to_bytes(Body::from_stream(body), 1 << 20)
            .await
            .map_err(|e| ClientError::Other(e.to_string()))?;
        Ok::<_, ClientError>((head.status, String::from_utf8_lossy(&body).into_owned()))
    };
    let (text, is_error) = match answer.await {
        Ok((status, text)) => (text, status >= 300),
        Err(e) => (e.to_string(), true),
    };
    Json(json!({ "text": text, "is_error": is_error }))
}

async fn on_event(State(chat): State<Arc<Chat>>, Json(e): Json<Event>) -> Json<Value> {
    let status = chat.event(e).await;
    Json(json!({ "status": status, "refused": chat.refused() }))
}

async fn on_orders(State(chat): State<Arc<Chat>>) -> Json<Vec<ForPi>> {
    Json(chat.next_orders().await)
}

/// Pi's providers: one for each connection to a model service, so that two of
/// them can have a model of the same name. The first is `ether`.
fn providers(base: &str, models: &[LocalModel]) -> Value {
    let mut names: Vec<(&str, String)> = Vec::new();
    let mut all = serde_json::Map::new();
    for (i, m) in models.iter().enumerate() {
        let url = format!("{base}/model/{i}");
        let mut entry = m.entry.clone();
        entry["api"] = json!(m.api);
        entry["baseUrl"] = json!(url);
        let name = match names.iter().find(|(id, _)| *id == m.backend) {
            Some((_, n)) => n.clone(),
            None => {
                let mut n = match names.is_empty() {
                    true => "ether".to_string(),
                    false => format!("ether: {}", m.backend_name.replace('/', " ")),
                };
                if all.contains_key(&n) {
                    n = format!("{n} ({})", m.backend);
                }
                names.push((&m.backend, n.clone()));
                n
            }
        };
        match all.get_mut(&name) {
            Some(p) => p["models"].as_array_mut().expect("a list").push(entry),
            None => {
                let p = ether_sandbox::harness::provider(&url, "ether", &m.api, &entry);
                all.insert(name, p);
            }
        }
    }
    Value::Object(all)
}

/// Listens on loopback for Pi. Returns the address with its token.
pub async fn listen(chat: Arc<Chat>) -> io::Result<String> {
    let token = random_hex(24);
    let app = Router::new()
        .route(
            &format!("/{token}/model/{{*rest}}"),
            axum::routing::post(on_model),
        )
        .route(
            &format!("/{token}/tool/{{name}}"),
            axum::routing::post(on_tool),
        )
        .route(&format!("/{token}/event"), axum::routing::post(on_event))
        .route(&format!("/{token}/orders"), axum::routing::get(on_orders))
        .layer(axum::extract::DefaultBodyLimit::disable())
        .with_state(chat);
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}/{token}", l.local_addr()?);
    tokio::spawn(async move {
        let _ = axum::serve(l, app).await;
    });
    Ok(base)
}

// ---- Pi ----

/// The version of Pi in the sandbox image: local sessions use the same.
pub fn pi_version() -> &'static str {
    ether_sandbox::harness::DOCKERFILE
        .lines()
        .find_map(|l| l.strip_prefix("ARG PI_VERSION="))
        .expect("the image pins Pi")
        .trim()
}

/// Where local sessions keep Pi, its settings and its session files.
pub fn folder() -> Option<PathBuf> {
    Some(ether_os::folders::data()?.join("ether").join("chat"))
}

/// The program file of the Pi package in `modules`.
fn cli_of(modules: &Path) -> io::Result<PathBuf> {
    let package = modules.join(PACKAGE);
    let raw = std::fs::read(package.join("package.json"))?;
    let v: Value = serde_json::from_slice(&raw)?;
    let bin = v["bin"]["pi"]
        .as_str()
        .ok_or_else(|| io::Error::other("the Pi package has no program"))?;
    Ok(package.join(bin))
}

/// Pi's program file. It gets the pinned version from npm at the first use,
/// without the install scripts of packages. `ETHER_CHAT_MODULES` (tests, a
/// computer with no npm) is a `node_modules` folder with Pi in it.
/// `quiet`: there is no terminal.
async fn pi(dir: &Path, node: &Path, quiet: bool) -> Result<PathBuf, String> {
    if let Some(m) = std::env::var_os("ETHER_CHAT_MODULES") {
        return cli_of(Path::new(&m)).map_err(|e| format!("ETHER_CHAT_MODULES: {e}"));
    }
    let version = pi_version();
    let home = dir.join(format!("pi-{version}"));
    if let Ok(cli) = cli_of(&home.join("node_modules")) {
        return Ok(cli);
    }
    if !quiet {
        println!("Getting Pi {version}, the agent of this terminal (once)...");
    }
    let new = dir.join(format!("pi-{version}.{}", random_hex(4)));
    std::fs::create_dir_all(&new).map_err(|e| e.to_string())?;
    let mut npm = Command::from(ether_os::process::script("npm"));
    npm.args(["install", "--ignore-scripts", "--no-audit", "--no-fund"])
        .args(["--loglevel", "error", "--prefix", "."])
        .arg(format!("{PACKAGE}@{version}"))
        .current_dir(&new)
        .env("PATH", chat_node::path_with(node))
        .stdin(Stdio::null());
    if quiet {
        npm.stdout(Stdio::null()).stderr(Stdio::null());
    }
    let ok = npm.status().await.is_ok_and(|s| s.success());
    // A second `ether chat` can be first: then its copy stays.
    let moved = ok && std::fs::rename(&new, &home).is_ok();
    if !moved {
        let _ = std::fs::remove_dir_all(&new);
    }
    cli_of(&home.join("node_modules")).map_err(|_| match quiet {
        true => "npm could not install Pi".to_string(),
        false => "npm could not install Pi: see the lines above".into(),
    })
}

/// Pi's settings, with what Ether needs: the gateway holds a call for longer
/// than Pi waits by itself. The person's other settings stay.
fn write_settings(agent: &Path) -> io::Result<()> {
    let file = agent.join("settings.json");
    let mut v: Value = std::fs::read(&file)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({}));
    let need = ether_sandbox::harness::settings_json();
    let mut changed = false;
    for (k, x) in need.as_object().expect("an object") {
        changed |= v[k] != *x;
        v[k] = x.clone();
    }
    match changed {
        true => ether_os::files::replace_private(&file, &serde_json::to_vec_pretty(&v)?),
        false => Ok(()),
    }
}

/// The branch and the commit of a folder in a Git repository.
async fn git_of(dir: &Path) -> (Option<String>, Option<String>) {
    let git = |args: &'static [&'static str]| async move {
        let out = Command::new("git")
            .args(args)
            .current_dir(dir)
            .stdin(Stdio::null())
            .output()
            .await
            .ok()?;
        let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
        (out.status.success() && !s.is_empty()).then_some(s)
    };
    tokio::join!(
        git(&["symbolic-ref", "--short", "-q", "HEAD"]),
        git(&["rev-parse", "-q", "--verify", "HEAD"])
    )
}

/// Removes the files of one start when it ends.
struct Gone(PathBuf);

impl Drop for Gone {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A session that is ready to start: all questions to the person are
/// answered. It has the sign-in, so it goes to the background process on
/// standard input, never on a command line or in a file.
#[derive(Serialize, Deserialize)]
pub struct Start {
    login: Login,
    space: String,
    setup: LocalSetup,
    /// `files` is there: the folder of this start.
    pub place: Place,
    control: bool,
    /// Pi's ID of the session, when it is known.
    pub chosen: Option<String>,
    auto: bool,
    /// The program file of Node.js, then the one of Pi.
    node: PathBuf,
    cli: PathBuf,
    /// Pi's arguments that say which session it opens, then the message.
    args: Vec<String>,
    /// The first message.
    pub message: Option<String>,
    /// The same, when it comes from the web app ([`ScreenOrder::Begin`]).
    #[serde(default)]
    begin: Option<String>,
    /// What is different from the session before.
    note: Option<String>,
    /// The columns and rows of the first window.
    pub size: (u16, u16),
}

/// How Pi starts.
#[derive(Default)]
pub struct PiStart {
    pub node: PathBuf,
    pub args: Vec<OsString>,
    pub env: Vec<(&'static str, OsString)>,
    pub folder: PathBuf,
}

/// A session with its loopback address, for [`PiStart`].
pub struct Open {
    pub chat: Arc<Chat>,
    pub pi: PiStart,
    /// Its files go when it ends.
    _files: Gone,
}

/// A folder for the files of a new start.
fn files_of_start() -> Result<PathBuf, String> {
    let dir = folder().ok_or("this user has no data folder")?;
    Ok(dir.join(format!("start-{}", random_hex(6))))
}

fn api_of(login: &Login, computer: &str) -> Result<Api, String> {
    Ok(Api::of(login, computer)
        .map_err(|e| e.to_string())?
        .with_access(access_from_env()))
}

/// Why a session does not go on now.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NoStart {
    /// It runs already, or starts just now.
    Runs,
    /// It is over, or it went on somewhere else.
    Gone,
    /// It can go on later: the person is not signed in, or Ether is away.
    NotNow(String),
    Failed(String),
}

impl From<String> for NoStart {
    fn from(e: String) -> NoStart {
        NoStart::Failed(e)
    }
}

impl From<&str> for NoStart {
    fn from(e: &str) -> NoStart {
        NoStart::Failed(e.into())
    }
}

impl std::fmt::Display for NoStart {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(match self {
            NoStart::Runs => RUNS_HERE,
            NoStart::Gone => "this session is over, or it went on on another computer",
            NoStart::NotNow(e) | NoStart::Failed(e) => e,
        })
    }
}

impl From<ClientError> for NoStart {
    fn from(e: ClientError) -> NoStart {
        match &e {
            ClientError::Api { code, .. } if code == "taken_over" => NoStart::Gone,
            ClientError::Api { code, .. } if code == "not_found" => NoStart::Gone,
            ClientError::Api { status, .. } if *status < 500 && *status != 401 => {
                NoStart::Failed(e.to_string())
            }
            _ => NoStart::NotNow(why(&e)),
        }
    }
}

/// The client of the sign-in for `url` in the file of the CLI.
fn login_of(url: &str) -> Result<Login, NoStart> {
    let file = ClientFile::default_path().and_then(|p| ClientFile::load(&p).ok());
    let login = file.and_then(|f| f.get(Some(url)).cloned());
    login.ok_or_else(|| NoStart::NotNow(format!("you are not signed in to {url}: ether login")))
}

/// The client of the person `person` at `url`: nobody else who signed in
/// there since.
pub fn api_at(url: &str, person: &str, computer: &str) -> Result<Api, NoStart> {
    let login = login_of(url)?;
    if login.person_id != person {
        return Err(NoStart::NotNow(format!(
            "another person is signed in to {url}"
        )));
    }
    api_of(&login, computer).map_err(NoStart::Failed)
}

/// The client for the session `k`.
pub fn api_for(k: &Kept) -> Result<Api, NoStart> {
    api_of(&login_of(&k.url)?, &k.place.computer).map_err(NoStart::Failed)
}

impl Start {
    /// The start of a session that goes on after a crash or a restart. It
    /// asks Ether; [`Start::find_pi`] does the rest.
    pub async fn again(k: &Kept, size: (u16, u16)) -> Result<Start, NoStart> {
        let login = login_of(&k.url)?;
        let api = api_for(k)?;
        if let Some(t) = &k.started {
            let path = format!("/s/{}/local/{}", k.space, t.thread);
            let now: LocalSaved = api.json(Method::GET, &path, None::<&()>).await?;
            if now.local.conn != t.conn || !now.local.open {
                return Err(NoStart::Gone);
            }
        }
        let cwd = PathBuf::from(&k.place.folder);
        let (branch, commit) = git_of(&cwd).await;
        let place = Place {
            branch,
            commit,
            files: Some(files_of_start()?),
            ..k.place.clone()
        };
        let mut o = Options {
            backend: Some(k.backend.clone()),
            model: Some(k.model.clone()),
            ..Options::default()
        };
        let (space, setup) = match Chat::ask(&api, &place, &o).await {
            // That model is gone: the person's first one.
            Err(ClientError::Api { status, .. }) if status < 500 && status != 401 => {
                (o.backend, o.model) = (None, None);
                Chat::ask(&api, &place, &o).await?
            }
            r => r?,
        };
        let file = k.file.as_ref().filter(|f| f.exists());
        let file = file.ok_or_else(|| NoStart::Failed("its session file is gone".into()))?;
        if !cwd.is_dir() {
            let gone = format!("its folder is gone: {}", cwd.display());
            return Err(NoStart::Failed(gone));
        }
        Ok(Start {
            login,
            space,
            setup,
            place,
            control: k.control,
            chosen: Some(k.key.clone()),
            auto: k.auto,
            node: PathBuf::new(),
            cli: PathBuf::new(),
            args: vec!["--session".into(), file.to_string_lossy().into_owned()],
            message: None,
            begin: None,
            note: None,
            size,
        })
    }

    /// The start of a new session that the person asked for in the web app: as
    /// `ether chat` in that folder. [`Start::find_pi`] does the rest.
    pub async fn from_web(w: &FromWeb) -> Result<Start, NoStart> {
        let api = api_at(&w.url, &w.person, &w.computer)?;
        let dir = folder().ok_or("this user has no data folder")?;
        for d in ["agent", "sessions"] {
            ether_os::files::make_private_dir(&dir.join(d)).map_err(|e| e.to_string())?;
        }
        let (branch, commit) = git_of(Path::new(&w.what.folder)).await;
        let place = Place {
            computer: w.computer.clone(),
            folder: w.what.folder.clone(),
            branch,
            commit,
            files: Some(files_of_start()?),
        };
        let o = Options {
            backend: w.what.backend.clone(),
            model: w.what.model.clone(),
            ..Options::default()
        };
        let asked = Chat::ask(&api, &place, &o).await;
        let (space, setup) = asked.map_err(|e| NoStart::Failed(why(&e)))?;
        Ok(Start {
            login: login_of(&w.url)?,
            space,
            setup,
            place,
            control: true,
            chosen: Some(w.id.clone()),
            auto: false,
            node: PathBuf::new(),
            cli: PathBuf::new(),
            args: vec!["--session-id".into(), w.id.clone()],
            message: None,
            begin: Some(w.what.text.clone()),
            note: None,
            size: (80, 24),
        })
    }

    /// Makes Pi ready, with no word to a terminal.
    pub async fn find_pi(&mut self) -> Result<(), String> {
        let dir = folder().ok_or("this user has no data folder")?;
        let at = Path::new(&self.place.folder);
        self.node = chat_node::find(at, &dir, true).await?;
        self.cli = pi(&dir, &self.node, true).await?;
        write_settings(&dir.join("agent")).map_err(|e| e.to_string())
    }

    /// Asks and tells the person what there is to ask and to tell.
    async fn prepare(
        login: Login,
        computer: String,
        o: &Options,
        program: &Program,
    ) -> Result<Start, NoStart> {
        let text = |e: io::Error| e.to_string();
        let api = api_of(&login, &computer)?;
        let dir = folder().ok_or("this user has no data folder")?;
        let (agent, sessions) = (dir.join("agent"), dir.join("sessions"));
        for d in [&dir, &agent, &sessions] {
            ether_os::files::make_private_dir(d).map_err(text)?;
        }
        let mut cwd = std::env::current_dir().map_err(text)?;
        let node = chat_node::find(&cwd, &dir, false).await?;
        let mut resumed: Option<Resumed> = None;
        // One that sleeps on this computer goes on here: nobody else has it
        // while its file can change.
        let kept_dir = kept::folder()?;
        let sleeps = chat_window::sleeping(&kept_dir, o, &cwd);
        let thread = match (&o.resume, &sleeps) {
            (Some(Some(t)), _) => Some(t.clone()),
            (None, Some(k)) => k.started.as_ref().map(|t| t.thread.clone()),
            _ => None,
        };
        let _lock = match &sleeps {
            Some(k) => {
                let lock = kept::lock(&kept_dir, &k.key).await.map_err(text)?;
                Some(lock.ok_or(NoStart::Runs)?)
            }
            None => None,
        };
        if let Some(thread) = &thread {
            let ask = &chat_session::ask;
            let here = sleeps.is_some();
            let r = chat_session::resume(&api, &sessions, &computer, &cwd, thread, here, ask);
            let r = r.await?;
            if r.folder != cwd {
                println!("Folder: {}", r.folder.display());
            }
            cwd = r.folder.clone();
            resumed = Some(r);
        }
        let (branch, commit) = git_of(&cwd).await;
        let place = Place {
            computer,
            folder: cwd.to_string_lossy().into_owned(),
            branch,
            commit,
            files: Some(files_of_start()?),
        };
        let (space, setup) = Chat::ask(&api, &place, o)
            .await
            .map_err(|e| NoStart::Failed(e.to_string()))?;
        let cli = pi(&dir, &node, false).await?;
        write_settings(&agent).map_err(text)?;

        let note = resumed.as_ref().and_then(|r| r.note.clone());
        if let Some(n) = &note {
            println!("Caution: {n}");
        }
        println!(
            "Model: {} ({}). /model shows your others. This session is a thread in your own space.",
            setup.model, setup.backend_name
        );
        if let Some(n) = (program.newer)(&api.base, setup.ether.as_deref()) {
            println!("{n}");
        }
        if setup.company {
            println!("The people who run the servers of this Ether can read it.");
        }
        if o.no_web_control {
            println!("The web app only shows this session (--no-web-control).");
        }
        if o.auto {
            println!("The agent does not ask before commands and changes (--auto).");
        }
        let args = match &resumed {
            Some(r) => vec!["--session".into(), r.file.to_string_lossy().into_owned()],
            None if o.resume.is_some() => vec!["--resume".into()],
            None if o.go_on => vec!["--continue".into()],
            None => Vec::new(),
        };
        Ok(Start {
            login,
            space,
            setup,
            place,
            control: !o.no_web_control,
            chosen: resumed.map(|r| r.key),
            auto: o.auto,
            node,
            cli,
            args,
            message: o.message.clone(),
            begin: None,
            note,
            size: (80, 24),
        })
    }

    /// Makes the files of this start and its loopback address. `held`: the
    /// caller has the terminal of Pi ([`Chat::hold`]).
    pub async fn open(self, held: Option<Held>) -> Result<Open, String> {
        let text = |e: io::Error| e.to_string();
        let api = api_of(&self.login, &self.place.computer)?;
        let dir = folder().ok_or("this user has no data folder")?;
        let files = Gone(self.place.files.clone().ok_or("the start has no folder")?);
        ether_os::files::make_private_dir(&files.0).map_err(text)?;
        let folder = PathBuf::from(&self.place.folder);
        let bit = |on: bool| OsString::from(if on { "1" } else { "0" });
        let mut auto = bit(self.auto);
        let mut more = vec![("ETHER_CHAT_HOLDER", bit(held.is_some()))];
        if let Some(h) = &held {
            more.push(("ETHER_CHAT_PI", (&h.pi).into()));
            if let Some(k) = h.first.as_ref().and_then(|f| f.again.as_ref()) {
                if k.auto {
                    auto = "again".into();
                }
                more.push(("ETHER_CHAT_AGAIN", bit(k.working || k.asks)));
            }
        }
        let chat = Chat::new(
            api,
            self.space,
            self.setup,
            self.place,
            self.control,
            self.chosen,
            Some((kept::folder()?, held)),
        );
        if let Some(text) = self.begin {
            chat.screen(ScreenOrder::Begin { text });
        }
        let base = listen(chat.clone()).await.map_err(text)?;
        let put = |name: &str, s: &str| {
            let p = files.0.join(name);
            ether_os::files::write_private(&p, s.as_bytes()).map(|()| p)
        };
        let extension = put("local-session.ts", EXTENSION).map_err(text)?;
        let tools_extension = put("ether-tools.ts", TOOLS_EXTENSION).map_err(text)?;
        let mut rules = chat.setup.rules.clone();
        if let Some(n) = &self.note {
            rules += &format!("\n\n{n} Look before you rely on what you saw there.\n");
        }
        let rules = put("ETHER.md", &rules).map_err(text)?;
        for (name, text_) in SAVED {
            put(name, text_).map_err(text)?;
        }
        let saved = files.0.join(SAVED[0].0);
        let list = json!({"url": base, "saved": saved, "tools": chat.setup.tools});
        let tools = put("ether-tools.json", &list.to_string()).map_err(text)?;

        let mut args: Vec<OsString> = vec![self.cli.into()];
        args.extend(["--provider", "ether", "--model"].map(OsString::from));
        args.extend([(&chat.setup.model).into(), "-na".into()]);
        args.extend(["-e".into(), extension.into()]);
        args.extend(["-e".into(), tools_extension.into()]);
        args.extend(["--append-system-prompt".into(), rules.into()]);
        args.extend(["--session-dir".into(), dir.join("sessions").into()]);
        args.extend(
            self.args
                .into_iter()
                .chain(self.message)
                .map(OsString::from),
        );
        let models = providers(&base, &chat.setup.models).to_string();
        let mut env = vec![
            ("PI_CODING_AGENT_DIR", dir.join("agent").into()),
            ("PI_SKIP_VERSION_CHECK", bit(true)),
            ("PI_TELEMETRY", bit(false)),
            ("ETHER_CHAT_URL", base.into()),
            ("ETHER_CHAT_AUTO", auto),
            ("ETHER_CHAT_MODELS", models.into()),
            ("ETHER_TOOLS", tools.into()),
        ];
        env.extend(more);
        Ok(Open {
            chat,
            pi: PiStart {
                node: self.node,
                args,
                env,
                folder,
            },
            _files: files,
        })
    }
}

/// What the person reads when a session ended.
pub fn last_words((link, left): (Option<(String, String)>, usize)) -> Vec<String> {
    let mut out = Vec::new();
    if let Some((thread, page)) = link {
        out.push(format!("Thread: {page}"));
        out.push(format!("Go on with it: ether chat --resume {thread}"));
    }
    if left > 0 {
        out.push(
            "Ether did not answer: the last messages of this session are not in the thread.".into(),
        );
    }
    out
}

/// `ether chat`: a window onto a session of its own, or onto one that runs on
/// this computer. It ends when the session ends or goes on without a window.
pub async fn run(
    login: Login,
    computer: String,
    o: Options,
    program: &Program,
) -> Result<(), String> {
    let window = io::stdin().is_terminal() && io::stdout().is_terminal();
    if window {
        chat_starter::at_first_use(program).await;
        if let Some(runs) = chat_window::running(&o).await? {
            return chat_window::attach(&runs).await;
        }
    }
    let mut start = match Start::prepare(login, computer, &o, program).await {
        Ok(s) => s,
        Err(NoStart::Runs) if window => return chat_window::attach_soon(&o).await,
        Err(e) => return Err(e.to_string()),
    };
    if window {
        start.size = ether_os::console::size().unwrap_or(start.size);
        return match chat_holder::spawn(ToHold::Start(Box::new(start))).await {
            Ok(at) => chat_window::attach(&at).await,
            Err(NoStart::Runs) => chat_window::attach_soon(&o).await,
            Err(e) => Err(e.to_string()),
        };
    }
    let open = start.open(None).await?;
    let mut cmd = Command::new(open.pi.node);
    cmd.args(open.pi.args)
        .envs(open.pi.env)
        .current_dir(open.pi.folder);
    let mut child = cmd.spawn().map_err(|e| format!("Pi did not start: {e}"))?;
    // Ctrl+C is for Pi: this process ends when Pi ends.
    let keys = tokio::spawn(async { while tokio::signal::ctrl_c().await.is_ok() {} });
    let end = child.wait().await.map_err(|e| e.to_string())?;
    keys.abort();
    for line in last_words(open.chat.close(false).await) {
        println!("{line}");
    }
    match (open.chat.refused(), end.success()) {
        (Some(why), _) => Err(why),
        (None, true) => Ok(()),
        (None, false) => Err(format!("Pi ended with an error ({end})")),
    }
}
