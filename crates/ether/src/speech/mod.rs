//! Voice to text: a person speaks into the message box, and the text comes
//! from a model that runs on a node of the deployment.
//!
//! - It is off until an owner turns it on for one node
//!   ([`Deployment::speech_node`]). That node then downloads the engine and
//!   the model ([`files`]).
//! - The engine is a process of its own ([`engine`], and the crate
//!   `ether-speech`). It starts with the first dictation, which loads the
//!   model, and stops after [`IDLE_MS`] with no dictation.
//! - The browser sends the audio in small numbered parts. Each answer has the
//!   text that came since the last one. There is no limit on the length of a
//!   dictation: only on the audio that is not text yet ([`AHEAD`]), on the
//!   size of a part, and on the dictations at once.
//! - The audio and the text are in memory only. They are in no log, no audit
//!   record and no store. The text becomes a message only when the person
//!   sends it.
//! - Another node passes these requests to the node with the engine
//!   ([`elsewhere`], [`crate::forward`]).
//!
//! A pass that corrects the text (with a model, before the message goes)
//! would belong in the web app, on the text of a whole dictation: here the
//! text is raw. There is none.

pub mod engine;
pub mod files;

use std::collections::{BTreeMap, VecDeque};
use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path, Query, State};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::{Extension, Json};
use axum_extra::extract::CookieJar;
use ether_core::facts::Core;
use ether_os::Os;
use ether_speech::wire::{Event, Kind, MAX_FRAME};
use ether_speech::{RATE, sherpa};
use serde::{Deserialize, Serialize};
use tokio::sync::Notify;
use utoipa::{IntoParams, ToSchema};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use crate::app::App;
use ether_api::setup::ApiError;
use ether_data::model::DEPLOYMENT;
use ether_data::types::{Deployment, Person};
use ether_data::util::new_id;
use ether_http::{Fail, ForwardedFor, Me, R};

/// A node that can run the speech engine, and takes these requests.
pub const CAP_SPEECH: &str = "speech/1";

/// The largest part of audio in one request: 2 seconds.
pub const MAX_PART: usize = 2 * 2 * RATE;
/// The most audio, in samples, that a dictation may be ahead of its text.
/// The node takes no more until the engine has caught up.
pub const AHEAD: u64 = 120 * RATE as u64;
/// The dictations of one person at once, and of all people.
const PER_PERSON: usize = 2;
const AT_ONCE: usize = 8;
/// A dictation with no request for this long goes.
pub const SILENT_MS: u64 = 2 * 60 * 1000;
/// A new dictation may take the place of one that is quiet for this long,
/// for example of a page that the person closed.
const QUIET_MS: u64 = 10 * 1000;
/// The engine stops this long after the last dictation.
pub const IDLE_MS: u64 = 5 * 60 * 1000;
/// How often the node looks for dictations and an engine to end.
const SWEEP: Duration = Duration::from_secs(10);
/// How long the end of a dictation waits for its last text, in one request.
const END_WAIT: Duration = Duration::from_secs(5);
/// An engine that ended this often before it was ready does not start again
/// by itself.
const MAX_FAILS: u32 = 3;

const _: () = assert!(MAX_PART <= MAX_FRAME);

/// The speech engine of this node, and its dictations.
pub struct Speech {
    data: PathBuf,
    /// The files for this computer; `None` if it cannot run the engine.
    files: Option<[files::Download; 3]>,
    /// The bytes of the download that came.
    done: AtomicU64,
    inner: Mutex<Inner>,
}

#[derive(Default)]
struct Inner {
    /// What runs in place of the real engine, for tests.
    command: Option<Vec<OsString>>,
    installing: bool,
    problem: Option<String>,
    /// It was turned off while a process still used the files: they go when
    /// it ends.
    delete: bool,
    engine: Option<Running>,
    fails: u32,
    dictations: BTreeMap<String, Arc<Dictation>>,
    /// The last number that a dictation or an engine got.
    number: u32,
    /// When a dictation last used the engine.
    used: u64,
}

struct Running {
    number: u32,
    ready: bool,
    engine: engine::Engine,
}

struct Dictation {
    person: String,
    number: u32,
    text: Mutex<Text>,
    changed: Notify,
}

#[derive(Default)]
struct Text {
    /// The number of the next part.
    next: u32,
    /// The samples that came, and those that are text.
    got: u64,
    settled: u64,
    /// The pieces that the browser does not have yet; the first one is
    /// number `first`.
    first: u32,
    pieces: VecDeque<String>,
    partial: String,
    ending: bool,
    ended: bool,
    used: u64,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().expect("lock")
}

impl Speech {
    /// `container`: the node runs in a container, where its disk and its
    /// memory are small and do not stay. It offers no engine there.
    pub fn new(data: PathBuf, container: bool) -> Speech {
        let files = files::downloads(Os::current(), std::env::consts::ARCH);
        Speech {
            data,
            files: files.filter(|_| !container),
            done: AtomicU64::new(0),
            inner: Mutex::new(Inner::default()),
        }
    }

    /// Whether this computer can run the engine.
    pub fn supported(&self) -> bool {
        self.files.is_some()
    }

    /// Runs `command` in place of the engine, and downloads nothing. For
    /// tests.
    pub fn set_command(&self, command: Vec<OsString>) {
        lock(&self.inner).command = Some(command);
    }

    fn installed(&self) -> bool {
        lock(&self.inner).command.is_some() || files::installed(&self.data)
    }

    /// Whether an engine process runs now, and has its model.
    pub fn loaded(&self) -> bool {
        lock(&self.inner).engine.as_ref().is_some_and(|e| e.ready)
    }

    /// Starts the download if the files are not here. `again`: also after a
    /// failure.
    fn prepare(self: &Arc<Self>, again: bool) {
        let installed = self.installed();
        let mut i = lock(&self.inner);
        if again {
            i.problem = None;
            i.fails = 0;
            i.delete = false;
        }
        let (Some(files), false) = (self.files, installed || i.installing) else {
            return;
        };
        if i.problem.is_some() {
            return;
        }
        i.installing = true;
        self.done.store(0, Ordering::Relaxed);
        let me = self.clone();
        tokio::spawn(async move {
            let res = files::install(&me.data, &files, &me.done).await;
            if let Err(e) = &res {
                eprintln!("the speech engine did not install: {e}");
            }
            let mut i = lock(&me.inner);
            i.installing = false;
            i.problem = res.err();
            me.clean(&mut i);
        });
    }

    /// Stops the engine and deletes its files.
    fn turn_off(&self) {
        let mut i = lock(&self.inner);
        let stops = i.engine.take().map(|e| e.engine.stop()).is_some();
        for (_, d) in std::mem::take(&mut i.dictations) {
            d.changed.notify_waiters();
        }
        i.problem = None;
        i.delete = true;
        if !stops {
            self.clean(&mut i);
        }
    }

    /// Deletes the files if nothing uses them any more.
    fn clean(&self, i: &mut Inner) {
        if i.delete && !i.installing {
            i.delete = false;
            if let Err(e) = files::remove(&self.data) {
                eprintln!("the files of the speech engine did not go: {e}");
            }
        }
    }

    /// The command of the engine, with half of the cores and at most four:
    /// the runs need the others, and more do not make it faster.
    fn command(&self, i: &Inner) -> std::io::Result<Vec<OsString>> {
        if let Some(c) = &i.command {
            return Ok(c.clone());
        }
        let cores = std::thread::available_parallelism().map_or(2, |n| n.get());
        Ok(vec![
            std::env::current_exe()?.into(),
            "speech-engine".into(),
            "--dir".into(),
            files::folder(&self.data).into(),
            "--threads".into(),
            (cores / 2).clamp(1, 4).to_string().into(),
        ])
    }

    /// Starts the engine if it does not run.
    fn start(self: &Arc<Self>, app: &Arc<Core>, i: &mut Inner) -> Result<(), Fail> {
        if i.engine.is_some() {
            return Ok(());
        }
        i.number += 1;
        let number = i.number;
        let me = self.clone();
        let command = self.command(i).map_err(|e| failed(&e.to_string()))?;
        let engine = engine::Engine::start(&command, move |e| me.heard(number, e))
            .map_err(|e| failed(&e.to_string()))?;
        i.engine = Some(Running {
            number,
            ready: false,
            engine,
        });
        let (me, app) = (Arc::downgrade(self), app.clone());
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(SWEEP).await;
                let Some(me) = me.upgrade() else { return };
                me.sweep(app.now());
                let i = lock(&me.inner);
                if i.engine.as_ref().is_none_or(|e| e.number != number) {
                    return;
                }
            }
        });
        Ok(())
    }

    /// An event of the engine `number`; `None`: it ended.
    fn heard(&self, number: u32, event: Option<Event>) {
        let mut i = lock(&self.inner);
        // One that was stopped, and its last words.
        if i.engine.as_ref().is_none_or(|e| e.number != number) {
            if event.is_none() {
                self.clean(&mut i);
            }
            return;
        }
        let of = |i: &Inner, n: u32| i.dictations.values().find(|d| d.number == n).cloned();
        match event {
            Some(Event::Ready) => {
                i.fails = 0;
                if let Some(e) = &mut i.engine {
                    e.ready = true;
                }
            }
            Some(Event::Failed { why }) => {
                eprintln!("the speech engine does not start: {why}");
                i.problem = Some(why);
            }
            Some(Event::Final {
                dictation,
                settled,
                text,
            }) => {
                if let Some(d) = of(&i, dictation) {
                    let mut t = lock(&d.text);
                    t.settled = settled;
                    if !text.is_empty() {
                        t.pieces.push_back(text);
                        t.partial.clear();
                    }
                }
            }
            Some(Event::Partial { dictation, text }) => {
                if let Some(d) = of(&i, dictation) {
                    lock(&d.text).partial = text;
                }
            }
            Some(Event::Ended { dictation }) => {
                if let Some(d) = of(&i, dictation) {
                    lock(&d.text).ended = true;
                    d.changed.notify_waiters();
                }
            }
            None => {
                let ready = i.engine.take().is_some_and(|e| e.ready);
                if !ready {
                    i.fails += 1;
                    if i.fails >= MAX_FAILS && i.problem.is_none() {
                        i.problem = Some("The speech engine stops before it is ready.".into());
                    }
                }
                eprintln!("the speech engine ended by itself");
                // Their audio is gone with it. The browser still has what is
                // not text yet, and starts a new dictation with it.
                i.dictations.retain(|_, d| {
                    let done = lock(&d.text).ended;
                    if !done {
                        d.changed.notify_waiters();
                    }
                    done
                });
            }
        }
    }

    /// Ends the dictations that nobody uses, and the engine after the last.
    pub fn sweep(&self, now: u64) {
        let mut i = lock(&self.inner);
        let old: Vec<String> = i
            .dictations
            .iter()
            .filter(|(_, d)| now.saturating_sub(lock(&d.text).used) >= SILENT_MS)
            .map(|(id, _)| id.clone())
            .collect();
        for id in old {
            i.drop_one(&id);
        }
        if i.dictations.is_empty()
            && now.saturating_sub(i.used) >= IDLE_MS
            && let Some(e) = i.engine.take()
        {
            e.engine.stop();
        }
    }

    fn open(self: &Arc<Self>, app: &Arc<Core>, p: &Person) -> Result<String, Fail> {
        if !self.installed() {
            return Err(failed("The speech engine is not ready yet."));
        }
        let now = app.now();
        self.sweep(now);
        let mut i = lock(&self.inner);
        if let Some(why) = &i.problem {
            return Err(failed(why));
        }
        // One that ended keeps its last text for a moment; it does not count.
        let mut busy: Vec<(u64, String, bool)> = i
            .dictations
            .iter()
            .filter_map(|(id, d)| {
                let t = lock(&d.text);
                (!t.ended).then(|| (t.used, id.clone(), d.person == p.id))
            })
            .collect();
        busy.sort();
        let mine = busy.iter().filter(|b| b.2).count();
        if mine >= PER_PERSON {
            match busy.iter().find(|b| b.2) {
                Some((used, id, _)) if now.saturating_sub(*used) >= QUIET_MS => i.drop_one(id),
                _ => return Err(too_many("You already dictate in two other places.")),
            }
        } else if busy.len() >= AT_ONCE {
            return Err(too_many("Too many people dictate now. Try again soon."));
        }
        self.start(app, &mut i)?;
        i.number += 1;
        i.used = now;
        let number = i.number;
        let id = new_id("dc");
        i.dictations.insert(
            id.clone(),
            Arc::new(Dictation {
                person: p.id.clone(),
                number,
                text: Mutex::new(Text {
                    first: 1,
                    used: now,
                    ..Text::default()
                }),
                changed: Notify::new(),
            }),
        );
        i.tell(Kind::Open, number, &[]);
        Ok(id)
    }

    /// The dictation `id` of `p`, which is in use now.
    fn of(&self, app: &Core, p: &Person, id: &str) -> Result<Arc<Dictation>, Fail> {
        let mut i = lock(&self.inner);
        let d = i
            .dictations
            .get(id)
            .filter(|d| d.person == p.id)
            .cloned()
            .ok_or_else(|| ether_http::not_found("dictation"))?;
        i.used = app.now();
        lock(&d.text).used = i.used;
        Ok(d)
    }

    /// Takes part `seq` once. A part that came already changes nothing, and
    /// one that is too far ahead of the text waits in the browser.
    fn take(&self, d: &Dictation, seq: u32, audio: &[u8]) -> Result<(), Fail> {
        let i = lock(&self.inner);
        let mut t = lock(&d.text);
        if seq > t.next {
            return Err(Fail::new(
                StatusCode::CONFLICT,
                "gap",
                format!("part {} comes first", t.next),
            ));
        }
        if seq < t.next || t.ending || t.got - t.settled > AHEAD {
            return Ok(());
        }
        t.next += 1;
        t.got += (audio.len() / 2) as u64;
        i.tell(Kind::Audio, d.number, audio);
        Ok(())
    }

    /// No more audio comes.
    fn end(&self, d: &Dictation) {
        let i = lock(&self.inner);
        let mut t = lock(&d.text);
        if !t.ending {
            t.ending = true;
            i.tell(Kind::End, d.number, &[]);
        }
    }

    /// The text for a browser that has the pieces up to `have`.
    fn text(&self, d: &Dictation, have: u32) -> Dictated {
        let ready = self.loaded();
        let mut t = lock(&d.text);
        while t.first <= have && t.pieces.pop_front().is_some() {
            t.first += 1;
        }
        Dictated {
            next: t.next,
            settled: t.settled,
            pieces: t
                .pieces
                .iter()
                .zip(t.first..)
                .map(|(text, n)| Piece {
                    n,
                    text: text.clone(),
                })
                .collect(),
            partial: t.partial.clone(),
            loading: !ready,
            ended: t.ended,
        }
    }

    fn state(self: &Arc<Self>) -> SpeechState {
        if !self.supported() && lock(&self.inner).command.is_none() {
            return SpeechState::Unsupported;
        }
        self.prepare(false);
        let ready = self.installed();
        let i = lock(&self.inner);
        if i.problem.is_some() {
            SpeechState::Failed
        } else if ready {
            SpeechState::Ready
        } else {
            SpeechState::Downloading
        }
    }
}

impl Inner {
    fn tell(&self, kind: Kind, dictation: u32, audio: &[u8]) {
        if let Some(e) = &self.engine {
            e.engine.send(kind, dictation, audio);
        }
    }

    fn drop_one(&mut self, id: &str) {
        if let Some(d) = self.dictations.remove(id) {
            self.tell(Kind::Drop, d.number, &[]);
            d.changed.notify_waiters();
        }
    }
}

fn failed(why: &str) -> Fail {
    Fail::new(StatusCode::SERVICE_UNAVAILABLE, "speech", why)
}

fn too_many(why: &str) -> Fail {
    Fail::new(StatusCode::TOO_MANY_REQUESTS, "too_many", why)
}

// ---- Where the engine is ----

/// The node of the engine, from the settings.
async fn chosen(app: &Core) -> Result<Option<String>, Fail> {
    Ok(app.deployment().await?.and_then(|d| d.speech_node))
}

/// The other node that serves the request at `path` (under `/api/v1`): the
/// one with the engine takes every dictation.
pub async fn elsewhere(app: &Core, path: &str) -> Option<String> {
    if !path.starts_with(DICTATIONS) {
        return None;
    }
    let node = chosen(app).await.ok().flatten()?;
    (node != app.node_id).then_some(node)
}

/// The paths of the dictations.
const DICTATIONS: &str = "/speech/dictations";

/// Whether a request for this node may come from another one, whoever leads
/// the deployment space.
pub fn forwards(uri: &str) -> bool {
    uri == "/speech" || uri.starts_with(DICTATIONS)
}

// ---- The API ----

type S = State<Arc<App>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum SpeechState {
    /// No node runs the engine.
    Off,
    /// The node downloads the engine and the model.
    Downloading,
    Ready,
    /// It did not download or start; `problem` says why.
    Failed,
    /// The node with the engine does not answer.
    Away,
    /// The node cannot run the engine.
    Unsupported,
}

/// Voice to text in this deployment.
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct SpeechInfo {
    pub state: SpeechState,
    /// The node of the engine.
    pub node: Option<String>,
    pub node_name: Option<String>,
    /// The bytes of the download, and those that came.
    pub size: u64,
    pub done: u64,
    pub problem: Option<String>,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct SpeechPlace {
    /// The node that runs the engine; null turns voice to text off and
    /// deletes the engine.
    pub node: Option<String>,
}

/// A node that could run the engine.
#[derive(Serialize, ToSchema)]
pub struct SpeechNode {
    pub id: String,
    pub name: String,
    pub this_node: bool,
    pub can: bool,
}

#[derive(Serialize, ToSchema)]
pub struct NewDictation {
    pub id: String,
}

#[derive(Deserialize, IntoParams)]
pub struct Part {
    /// The number of this part, from 0. A part that comes twice counts once.
    pub seq: u32,
    /// The last piece of text that the browser has, 0 for none.
    #[serde(default)]
    pub have: u32,
}

#[derive(Deserialize, IntoParams)]
pub struct Have {
    /// The last piece of text that the browser has, 0 for none.
    #[serde(default)]
    pub have: u32,
}

/// Text that does not change any more, between two pauses.
#[derive(Serialize, ToSchema)]
pub struct Piece {
    /// From 1.
    pub n: u32,
    pub text: String,
}

/// The text of a dictation so far.
#[derive(Serialize, ToSchema)]
pub struct Dictated {
    /// The number of the part that comes next. If it is the number of the
    /// part that this request had, the node did not take it: the text is too
    /// far behind. Send it again a little later.
    pub next: u32,
    /// The samples from the start of the dictation that are text now. The
    /// browser keeps the audio after them, for the case that the engine
    /// stops.
    pub settled: u64,
    /// The pieces after `have`.
    pub pieces: Vec<Piece>,
    /// The text after the last piece. It still changes.
    pub partial: String,
    /// The engine loads the model.
    pub loading: bool,
    /// The dictation ended and all its audio is text.
    pub ended: bool,
}

fn info(app: &Core, state: SpeechState, node: Option<String>) -> SpeechInfo {
    let node_name = node.as_ref().and_then(|n| name_of(app, n));
    SpeechInfo {
        state,
        node,
        node_name,
        size: 0,
        done: 0,
        problem: None,
    }
}

fn name_of(app: &Core, node: &str) -> Option<String> {
    if node == app.node_id {
        return Some(app.node_name.clone());
    }
    let peers = app.spaces.mesh().peers();
    peers
        .into_iter()
        .find(|p| p.id.to_string() == node)
        .map(|p| p.name)
}

fn here(app: &App) -> SpeechInfo {
    let s = &app.speech;
    let state = s.state();
    SpeechInfo {
        size: s.files.iter().flatten().map(|f| f.size).sum(),
        done: s.done.load(Ordering::Relaxed),
        problem: lock(&s.inner).problem.clone(),
        ..info(app, state, Some(app.node_id.clone()))
    }
}

/// Asks the node of the engine for its state.
async fn ask(app: &Core, node: &str, how: Method, body: Vec<u8>, h: &HeaderMap) -> SpeechInfo {
    let proof = ether_http::session_token(&CookieJar::from_headers(h)).unwrap_or_default();
    match crate::forward::ask::<SpeechInfo>(app, node, how, "/speech", body, proof).await {
        Some(i) => SpeechInfo {
            node_name: i.node_name.or_else(|| name_of(app, node)),
            ..i
        },
        None => info(app, SpeechState::Away, Some(node.to_string())),
    }
}

/// Voice to text: whether it works, and where the engine is.
#[utoipa::path(get, path = "/speech", tag = "speech", responses((status = 200, body = SpeechInfo)))]
async fn speech(
    State(app): S,
    _me: Me,
    forwarded: Option<Extension<ForwardedFor>>,
    headers: HeaderMap,
) -> R<SpeechInfo> {
    Ok(Json(match chosen(&app).await? {
        None => info(&app, SpeechState::Off, None),
        Some(n) if n == app.node_id => here(&app),
        // This node read the setting before it changed.
        Some(n) if forwarded.is_some() => info(&app, SpeechState::Away, Some(n)),
        Some(n) => ask(&app, &n, Method::GET, vec![], &headers).await,
    }))
}

/// Turns voice to text on for one node, or off. That node downloads the
/// engine and the model, about 500 MB. The same node again: it tries again
/// after a failure.
#[utoipa::path(put, path = "/speech", tag = "speech", request_body = SpeechPlace,
    responses((status = 200, body = SpeechInfo), (status = 400, body = ApiError), (status = 403, body = ApiError)))]
async fn put_speech(
    State(app): S,
    Me(p): Me,
    forwarded: Option<Extension<ForwardedFor>>,
    headers: HeaderMap,
    Json(b): Json<SpeechPlace>,
) -> R<SpeechInfo> {
    if !p.owner {
        return Err(ether_http::forbidden(
            "only an owner can change the deployment",
        ));
    }
    if app.company() {
        return Err(ether_http::forbidden(NOT_HERE));
    }
    let mine = b.node.as_ref() == Some(&app.node_id);
    // Another node saved the setting, and tells this one.
    if forwarded.is_some() {
        if mine {
            app.speech.prepare(true);
            return Ok(Json(here(&app)));
        }
        app.speech.turn_off();
        return Ok(Json(info(&app, SpeechState::Off, None)));
    }
    if mine && !app.speech.supported() {
        return Err(ether_http::bad(CANNOT));
    }
    if let Some(n) = b.node.as_ref().filter(|_| !mine)
        && !crate::forward::can(&app, n, CAP_SPEECH).await
    {
        return Err(ether_http::bad(CANNOT));
    }
    let before = app
        .deployment()
        .await?
        .ok_or_else(|| ether_http::not_found("deployment"))?;
    let after = Deployment {
        speech_node: b.node.clone(),
        ..before.clone()
    };
    ether_http::save_edit(&app, DEPLOYMENT, &before, &after, None).await?;
    let body = serde_json::to_vec(&b).expect("settings serialize");
    if before.speech_node != b.node
        && let Some(old) = &before.speech_node
    {
        if *old == app.node_id {
            app.speech.turn_off();
        } else {
            ask(&app, old, Method::PUT, body.clone(), &headers).await;
        }
    }
    Ok(Json(match &b.node {
        None => info(&app, SpeechState::Off, None),
        Some(_) if mine => {
            app.speech.prepare(true);
            here(&app)
        }
        Some(n) => ask(&app, n, Method::PUT, body, &headers).await,
    }))
}

/// Its services are containers, and its people see no nodes.
const NOT_HERE: &str = "a company's Ether has no voice to text yet";
const CANNOT: &str = "This node cannot run the speech engine. It needs Windows, macOS or Linux on x64 or arm64, not a container, and a current version of Ether.";

/// The nodes that could run the engine, for the settings page.
#[utoipa::path(get, path = "/speech/nodes", tag = "speech",
    responses((status = 200, body = Vec<SpeechNode>), (status = 403, body = ApiError)))]
async fn speech_nodes(State(app): S, Me(p): Me) -> R<Vec<SpeechNode>> {
    if !p.owner {
        return Err(ether_http::forbidden(
            "only an owner can change the deployment",
        ));
    }
    if app.company() {
        return Err(ether_http::forbidden(NOT_HERE));
    }
    let mesh = app.spaces.mesh();
    let mut nodes = vec![SpeechNode {
        id: app.node_id.clone(),
        name: app.node_name.clone(),
        this_node: true,
        can: app.speech.supported(),
    }];
    for (peer, answer) in mesh.ping_peers(crate::node::PEER_PING_LIMIT).await {
        if answer.is_ok() {
            nodes.push(SpeechNode {
                can: mesh
                    .caps(&peer.id)
                    .is_some_and(|c| c.iter().any(|c| c == CAP_SPEECH)),
                id: peer.id.to_string(),
                name: peer.name,
                this_node: false,
            });
        }
    }
    Ok(Json(nodes))
}

/// The engine of this node, if the deployment uses it.
async fn mine(app: &App) -> Result<&Arc<Speech>, Fail> {
    if chosen(app).await?.as_ref() == Some(&app.node_id) {
        Ok(&app.speech)
    } else {
        Err(failed("Voice to text is off."))
    }
}

/// Starts a dictation. It ends by itself two minutes after its last request.
#[utoipa::path(post, path = "/speech/dictations", tag = "speech",
    responses((status = 200, body = NewDictation), (status = 429, body = ApiError), (status = 503, body = ApiError)))]
async fn open(State(app): S, Me(p): Me) -> R<NewDictation> {
    let id = mine(&app).await?.open(&app.core, &p)?;
    Ok(Json(NewDictation { id }))
}

/// One part of the audio: 16-bit little-endian samples, mono, 16000 per
/// second, at most 64000 bytes. The answer has the text that came.
#[utoipa::path(post, path = "/speech/dictations/{id}/audio", tag = "speech",
    params(("id" = String, Path), Part),
    request_body(content = String, content_type = "application/octet-stream"),
    responses((status = 200, body = Dictated), (status = 404, body = ApiError), (status = 409, body = ApiError)))]
async fn audio(
    State(app): S,
    Me(p): Me,
    Path(id): Path<String>,
    Query(q): Query<Part>,
    body: Bytes,
) -> R<Dictated> {
    if body.is_empty() || !body.len().is_multiple_of(2) {
        return Err(ether_http::bad("a part has whole samples of 16 bits"));
    }
    let s = mine(&app).await?;
    let d = s.of(&app, &p, &id)?;
    s.take(&d, q.seq, &body)?;
    Ok(Json(s.text(&d, q.have)))
}

/// Says that no more audio comes, and gives the last text. Ask again until
/// `ended` is true.
#[utoipa::path(post, path = "/speech/dictations/{id}/end", tag = "speech",
    params(("id" = String, Path), Have),
    responses((status = 200, body = Dictated), (status = 404, body = ApiError)))]
async fn end(
    State(app): S,
    Me(p): Me,
    Path(id): Path<String>,
    Query(q): Query<Have>,
) -> R<Dictated> {
    let s = mine(&app).await?;
    let d = s.of(&app, &p, &id)?;
    let changed = d.changed.notified();
    tokio::pin!(changed);
    changed.as_mut().enable();
    s.end(&d);
    if !lock(&d.text).ended {
        let _ = tokio::time::timeout(END_WAIT, changed).await;
    }
    // It may have gone with the engine.
    s.of(&app, &p, &id)?;
    Ok(Json(s.text(&d, q.have)))
}

/// Ends a dictation at once. The text that did not come yet is lost.
#[utoipa::path(delete, path = "/speech/dictations/{id}", tag = "speech",
    params(("id" = String, Path)), responses((status = 204)))]
async fn cancel(State(app): S, Me(p): Me, Path(id): Path<String>) -> Result<StatusCode, Fail> {
    let s = mine(&app).await?;
    if s.of(&app, &p, &id).is_ok() {
        lock(&s.inner).drop_one(&id);
    }
    Ok(StatusCode::NO_CONTENT)
}

pub fn routes() -> OpenApiRouter<Arc<App>> {
    OpenApiRouter::new()
        .routes(routes!(speech, put_speech))
        .routes(routes!(speech_nodes))
        .routes(routes!(open))
        .routes(routes!(audio))
        .routes(routes!(end))
        .routes(routes!(cancel))
        .layer(DefaultBodyLimit::max(MAX_PART))
}

/// `ether speech-engine`: the engine process. It ends when the node closes
/// its input.
pub fn run_engine(dir: &std::path::Path, threads: usize) -> Result<(), String> {
    let mut out = std::io::stdout();
    match sherpa::Sherpa::load(dir, threads) {
        Ok(e) => ether_speech::serve::serve(&e, std::io::stdin(), out),
        Err(why) => {
            let failed = Event::Failed { why: why.clone() };
            let _ = ether_speech::wire::write(&mut out, &failed);
            Err(why)
        }
    }
}
