//! The computers where a person can start a local session from the web app.
//! This is the node's side; the computer's side is [`crate::chat_web`]. See
//! `docs/design/local-sessions.md`.
//!
//! - A person turns it on at the computer (`ether chat web on`). Nothing here
//!   can: the starter of that person ([`crate::chat_starter`]) says which
//!   folders there are, and looks at its own list again before each start.
//! - Each request is one of the signed-in person, for their own space.
//! - The starter keeps a request open. While it does, the computer is
//!   connected. A start goes out on that request as its ID only.
//! - The starter then takes the start. After [`VOID`] nobody can, so a line
//!   that comes late starts nothing.
//! - The ID of a start is the ID of the agent's session. So a start that comes
//!   twice is one session, and its thread is known before it exists.
//! - The leader of the space keeps all this in memory only. A new leader knows
//!   no start: then nobody can take it. It hears of the computer in seconds.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::Response;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::{Notify, mpsc};
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use crate::api::{Fail, Me, R, S, bad, not_found};
use crate::app::App;
use crate::local_session::{
    AWAY, BEAT, MAX_LABEL, MAX_TEXT, VOID, label, own_space, stream, thread_of,
};
use crate::types::Thread;

/// The capability of a node with these routes (see [`crate::forward`]).
pub const CAP_COMPUTERS: &str = "computers/1";

/// The most folders that a person permits on a computer.
pub const MAX_FOLDERS: usize = 50;
/// The most folders that a computer shows below the permitted ones.
pub const MAX_FOUND: usize = 300;
/// The most computers of a person, and the most starts of a computer that are
/// remembered.
const MAX: usize = 20;
/// A computer that is silent for this long goes from the list.
const FORGET: Duration = Duration::from_secs(24 * 3600);
/// How long a start may take on the computer. The first one there gets the
/// agent program from npm.
const SLOW: Duration = Duration::from_secs(5 * 60);

pub fn routes() -> OpenApiRouter<Arc<App>> {
    OpenApiRouter::new()
        .routes(routes!(list_computers))
        .routes(routes!(remove_computer))
        .routes(routes!(computer_orders))
        .routes(routes!(start_on_computer))
        .routes(routes!(look_at_start))
        .routes(routes!(take_start))
        .routes(routes!(start_failed))
}

// ---- What goes over the wire ----

/// A computer where the person can start a local session.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct Computer {
    pub id: String,
    pub name: String,
    pub folders: Vec<String>,
    /// A start is permitted in each folder below these.
    #[serde(default)]
    pub below: Vec<Below>,
    /// It takes a start now.
    pub connected: bool,
}

/// A folder of a computer with many projects in it. The person can start in
/// each folder below it, but not in itself.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct Below {
    pub folder: String,
    /// The first folders that the computer found there, with their full
    /// paths. There can be more.
    pub found: Vec<String>,
}

/// What the computer says about itself.
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct ComputerHere {
    pub name: String,
    pub folders: Vec<String>,
    /// An older `ether` does not have it.
    #[serde(default)]
    pub below: Vec<Below>,
}

/// One line for the computer: a start waits.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Waits {
    pub start: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct NewWebStart {
    /// A new ID that the web app makes: small letters, digits and `-`. The
    /// same ID again is the same start.
    pub id: String,
    #[serde(flatten)]
    pub what: WebStartWhat,
}

/// The session that the person wants.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct WebStartWhat {
    /// One of the folders of the computer, or a path below one of `below`.
    /// It can start with `~/`.
    pub folder: String,
    /// A model backend; else the person's first one.
    #[serde(default)]
    pub backend: Option<String>,
    /// A model of it; else its default one.
    #[serde(default)]
    pub model: Option<String>,
    /// The first message.
    pub text: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum WebStartStage {
    /// The computer did not take it yet.
    Waiting,
    /// The computer starts the agent.
    Starting,
    /// The thread is there.
    Started,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct WebStartNow {
    pub stage: WebStartStage,
    /// The thread of a session that started.
    pub thread: Option<String>,
    /// Why it did not start.
    pub problem: Option<String>,
}

impl WebStartNow {
    fn at(stage: WebStartStage) -> WebStartNow {
        WebStartNow {
            stage,
            thread: None,
            problem: None,
        }
    }

    fn failed(why: impl Into<String>) -> WebStartNow {
        WebStartNow {
            problem: Some(why.into()),
            ..WebStartNow::at(WebStartStage::Failed)
        }
    }
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct WebStartFailed {
    pub problem: String,
}

// ---- The memory of the leader ----

struct Start {
    id: String,
    what: WebStartWhat,
    asked: Instant,
    taken: bool,
    problem: Option<String>,
}

impl Start {
    fn is_void(&self, now: Instant) -> bool {
        now.duration_since(self.asked) >= VOID
    }

    fn waits(&self, now: Instant) -> bool {
        !self.taken && !self.is_void(now)
    }
}

struct Known {
    name: String,
    folders: Vec<String>,
    below: Vec<Below>,
    /// When the computer last took something, also an empty line.
    seen: Instant,
    starts: Vec<Start>,
    news: Arc<Notify>,
}

impl Known {
    fn new(now: Instant) -> Known {
        Known {
            name: String::new(),
            folders: Vec::new(),
            below: Vec::new(),
            seen: now,
            starts: Vec::new(),
            news: Arc::default(),
        }
    }

    fn connected(&self, now: Instant) -> bool {
        now.duration_since(self.seen) < AWAY
    }

    /// Takes in a start of the person. The same one again changes nothing.
    fn ask(&mut self, id: &str, what: WebStartWhat, now: Instant) -> Result<(), Fail> {
        if self.starts.iter().any(|s| s.id == id) {
            return Ok(());
        }
        if !self.connected(now) {
            return Err(refused(format!("{} is not connected now", self.name)));
        }
        // Only the computer knows where a path below a folder goes. It looks
        // before it starts, and says when it does not permit it.
        if !self.folders.contains(&what.folder) && self.below.is_empty() {
            return Err(refused(format!(
                "{} does not permit a start in that folder",
                self.name
            )));
        }
        if self.starts.len() >= MAX {
            self.starts.remove(0);
        }
        self.starts.push(Start {
            id: id.into(),
            what,
            asked: now,
            taken: false,
            problem: None,
        });
        self.news.notify_waiters();
        Ok(())
    }

    /// Gives a start to the computer. A lost answer: it asks again. That
    /// starts nothing twice, because the session has the ID of the start.
    fn take(&mut self, id: &str, now: Instant) -> Result<WebStartWhat, Fail> {
        let s = self.starts.iter_mut().find(|s| s.id == id);
        let s = s.ok_or_else(|| not_found("start"))?;
        if s.is_void(now) || s.problem.is_some() {
            return Err(refused("this start is void".into()));
        }
        s.taken = true;
        Ok(s.what.clone())
    }

    /// How far the start `id` is, before it has a thread.
    fn stage(&self, id: &str, now: Instant) -> Option<WebStartNow> {
        let s = self.starts.iter().find(|s| s.id == id)?;
        let name = &self.name;
        Some(match (&s.problem, s.taken) {
            (Some(p), _) => WebStartNow::failed(p),
            (None, false) if s.is_void(now) => WebStartNow::failed(format!(
                "{name} did not take the start in time. Nothing was started."
            )),
            (None, false) => WebStartNow::at(WebStartStage::Waiting),
            (None, true)
                if now.duration_since(self.seen) >= VOID || now.duration_since(s.asked) >= SLOW =>
            {
                WebStartNow::failed(format!(
                    "{name} did not say that the agent started. If it starts later, you find it in your threads."
                ))
            }
            (None, true) => WebStartNow::at(WebStartStage::Starting),
        })
    }
}

fn refused(why: String) -> Fail {
    Fail::new(StatusCode::CONFLICT, "refused", why)
}

/// By the space and the ID of the computer.
static KNOWN: LazyLock<Mutex<HashMap<(String, String), Known>>> = LazyLock::new(Default::default);

fn known<T>(space: &str, id: &str, f: impl FnOnce(&mut Known, Instant) -> T) -> Option<T> {
    let mut all = KNOWN.lock().expect("lock");
    let k = all.get_mut(&(space.to_string(), id.to_string()))?;
    Some(f(k, Instant::now()))
}

/// Whether `id` can be an ID here. It is a file name on the computer, and an
/// argument of the agent.
pub fn is_id(id: &str) -> bool {
    let good = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit();
    let ends = id.starts_with(good) && id.ends_with(good);
    ends && (8..=64).contains(&id.len()) && id.chars().all(|c| good(c) || c == '-')
}

fn check_id(id: &str) -> Result<(), Fail> {
    match is_id(id) {
        true => Ok(()),
        false => Err(bad("an ID is 8 to 64 small letters, digits and `-`")),
    }
}

// ---- For the web app ----

/// The person's computers where a local session can start from the web app.
#[utoipa::path(get, path = "/s/{space}/computers", tag = "threads",
    params(("space" = String, Path)), responses((status = 200, body = Vec<Computer>)))]
async fn list_computers(Me(p): Me, Path(space): Path<String>) -> R<Vec<Computer>> {
    own_space(&p, &space)?;
    let now = Instant::now();
    let mut all = KNOWN.lock().expect("lock");
    all.retain(|_, k| now.duration_since(k.seen) < FORGET);
    let mine = all.iter().filter(|((s, _), _)| *s == space);
    let mut out: Vec<_> = mine
        .map(|((_, id), k)| Computer {
            id: id.clone(),
            name: k.name.clone(),
            folders: k.folders.clone(),
            below: k.below.clone(),
            connected: k.connected(now),
        })
        .collect();
    out.sort_by(|a, b| (&a.name, &a.id).cmp(&(&b.name, &b.id)));
    Ok(Json(out))
}

/// Asks a computer to start a local session. It asks before commands, as each
/// session with no `--auto`. Look at the start until it is started or failed.
#[utoipa::path(post, path = "/s/{space}/computers/{id}/starts", tag = "threads",
    params(("space" = String, Path), ("id" = String, Path)), request_body = NewWebStart,
    responses((status = 200, body = WebStartNow)))]
async fn start_on_computer(
    State(app): S,
    Me(p): Me,
    Path((space, id)): Path<(String, String)>,
    Json(b): Json<NewWebStart>,
) -> R<WebStartNow> {
    own_space(&p, &space)?;
    check_id(&b.id)?;
    if b.what.text.trim().is_empty() || b.what.text.len() > MAX_TEXT {
        return Err(bad(format!("a message has 1 to {MAX_TEXT} characters")));
    }
    if b.what.folder.is_empty() || b.what.folder.chars().count() > MAX_LABEL {
        return Err(bad(format!("a folder has 1 to {MAX_LABEL} characters")));
    }
    // The same start again, on a new leader.
    if let Some(now) = started(&app, &p.id, &space, &b.id).await? {
        return Ok(Json(now));
    }
    let now = known(&space, &id, |k, now| {
        k.ask(&b.id, b.what, now)?;
        k.stage(&b.id, now).ok_or_else(|| not_found("start"))
    });
    Ok(Json(now.ok_or_else(|| not_found("computer"))??))
}

/// How far a start is.
#[utoipa::path(get, path = "/s/{space}/computers/{id}/starts/{start}", tag = "threads",
    params(("space" = String, Path), ("id" = String, Path), ("start" = String, Path)),
    responses((status = 200, body = WebStartNow)))]
async fn look_at_start(
    State(app): S,
    Me(p): Me,
    Path((space, id, start)): Path<(String, String, String)>,
) -> R<WebStartNow> {
    own_space(&p, &space)?;
    if let Some(now) = started(&app, &p.id, &space, &start).await? {
        return Ok(Json(now));
    }
    let now = known(&space, &id, |k, now| k.stage(&start, now)).flatten();
    Ok(Json(now.unwrap_or_else(|| {
        WebStartNow::failed(
            "Ether does not know this start any more. If it started, you find it in your threads.",
        )
    })))
}

/// The start as its thread shows it.
async fn started(
    app: &App,
    person: &str,
    space: &str,
    start: &str,
) -> Result<Option<WebStartNow>, Fail> {
    let thread = thread_of(person, start);
    let there = app.spaces.get::<Thread>(space, &thread).await?;
    Ok(there.map(|_| WebStartNow {
        thread: Some(thread),
        ..WebStartNow::at(WebStartStage::Started)
    }))
}

// ---- For the computer ----

/// Keeps this computer in the list, and says which starts wait for it: a line
/// for each, and empty lines while there is none. It stays open.
#[utoipa::path(post, path = "/s/{space}/computers/{id}/orders", tag = "threads",
    params(("space" = String, Path), ("id" = String, Path)), request_body = ComputerHere,
    responses((status = 200, description = "One JSON object in a line for each start")))]
async fn computer_orders(
    State(app): S,
    Me(p): Me,
    Path((space, id)): Path<(String, String)>,
    Json(b): Json<ComputerHere>,
) -> Result<Response, Fail> {
    own_space(&p, &space)?;
    check_id(&id)?;
    let found = || b.below.iter().flat_map(|r| &r.found);
    let mut all = b.folders.iter().chain(b.below.iter().map(|r| &r.folder));
    if b.folders.len() + b.below.len() > MAX_FOLDERS
        || found().count() > MAX_FOUND
        || all.any(|f| f.chars().count() > MAX_LABEL)
        || found().any(|f| f.chars().count() > MAX_LABEL)
    {
        return Err(bad(format!(
            "at most {MAX_FOLDERS} folders, and {MAX_FOUND} below them, with {MAX_LABEL} characters each"
        )));
    }
    let key = (space.clone(), id.clone());
    let news = {
        let mut all = KNOWN.lock().expect("lock");
        let others = all.keys().filter(|k| k.0 == space && **k != key).count();
        if others >= MAX {
            return Err(refused(format!("at most {MAX} computers")));
        }
        let now = Instant::now();
        let k = all.entry(key).or_insert_with(|| Known::new(now));
        k.name = label(&b.name);
        k.folders = b.folders;
        k.below = b.below;
        k.seen = now;
        k.news.clone()
    };
    let led = app.spaces.leads(&space);
    let (tx, rx) = mpsc::channel::<Result<Bytes, std::io::Error>>(1);
    tokio::spawn(async move {
        let mut told: Vec<String> = Vec::new();
        // A new leader gets its own request.
        while app.spaces.leads(&space) == led {
            let more = news.notified();
            tokio::pin!(more);
            // From here on no start is missed.
            more.as_mut().enable();
            let waits = known(&space, &id, |k, now| {
                let waits = k.starts.iter().filter(|s| s.waits(now));
                waits.map(|s| s.id.clone()).collect::<Vec<_>>()
            });
            // The person turned it off.
            let Some(waits) = waits else { return };
            let mut out = Vec::new();
            for start in waits.iter().filter(|s| !told.contains(s)) {
                let line = Waits {
                    start: start.clone(),
                };
                out.extend(serde_json::to_vec(&line).expect("a start is JSON"));
                out.push(b'\n');
            }
            told = waits;
            if out.is_empty() {
                out.push(b'\n');
            }
            if tx.send(Ok(out.into())).await.is_err() {
                return;
            }
            known(&space, &id, |k, now| k.seen = now);
            tokio::select! {
                _ = more => {}
                _ = tokio::time::sleep(BEAT) => {}
                _ = tx.closed() => return,
            }
        }
    });
    stream(rx)
}

/// The person turned it off at the computer: it goes from the list.
#[utoipa::path(delete, path = "/s/{space}/computers/{id}", tag = "threads",
    params(("space" = String, Path), ("id" = String, Path)),
    responses((status = 200, body = Value)))]
async fn remove_computer(Me(p): Me, Path((space, id)): Path<(String, String)>) -> R<Value> {
    own_space(&p, &space)?;
    if let Some(k) = KNOWN.lock().expect("lock").remove(&(space, id)) {
        k.news.notify_waiters();
    }
    Ok(Json(json!({})))
}

/// The computer takes a start: what it has to start. Too late, it gets a
/// refusal and starts nothing.
#[utoipa::path(post, path = "/s/{space}/computers/{id}/starts/{start}/take", tag = "threads",
    params(("space" = String, Path), ("id" = String, Path), ("start" = String, Path)),
    responses((status = 200, body = WebStartWhat)))]
async fn take_start(
    Me(p): Me,
    Path((space, id, start)): Path<(String, String, String)>,
) -> R<WebStartWhat> {
    own_space(&p, &space)?;
    let what = known(&space, &id, |k, now| k.take(&start, now));
    Ok(Json(what.ok_or_else(|| not_found("computer"))??))
}

/// The computer says why a start did not work.
#[utoipa::path(post, path = "/s/{space}/computers/{id}/starts/{start}/failed", tag = "threads",
    params(("space" = String, Path), ("id" = String, Path), ("start" = String, Path)),
    request_body = WebStartFailed, responses((status = 200, body = Value)))]
async fn start_failed(
    Me(p): Me,
    Path((space, id, start)): Path<(String, String, String)>,
    Json(b): Json<WebStartFailed>,
) -> R<Value> {
    own_space(&p, &space)?;
    known(&space, &id, |k, _| {
        if let Some(s) = k.starts.iter_mut().find(|s| s.id == start) {
            s.problem = Some(label(&b.problem));
        }
    });
    Ok(Json(json!({})))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn what(folder: &str) -> WebStartWhat {
        WebStartWhat {
            folder: folder.into(),
            backend: None,
            model: None,
            text: "Hello".into(),
        }
    }

    fn studio(now: Instant) -> Known {
        Known {
            name: "STUDIO".into(),
            folders: vec!["/work/shop".into()],
            ..Known::new(now)
        }
    }

    fn stage(k: &Known, id: &str, now: Instant) -> WebStartStage {
        k.stage(id, now).unwrap().stage
    }

    #[test]
    fn a_start_that_nobody_takes_is_void() {
        let t0 = Instant::now();
        let late = t0 + VOID;
        let mut k = studio(t0);
        k.ask("start-01", what("/work/shop"), t0).unwrap();
        assert!(k.starts[0].waits(t0));
        assert_eq!(stage(&k, "start-01", t0), WebStartStage::Waiting);
        k.seen = late;
        assert!(!k.starts[0].waits(late));
        assert_eq!(stage(&k, "start-01", late), WebStartStage::Failed);
        assert!(k.take("start-01", late).is_err());
        // Also not one second before, when the answer was lost.
        k.take("start-01", late - Duration::from_secs(1)).unwrap();
        assert!(k.take("start-01", late).is_err());
    }

    #[test]
    fn a_start_goes_out_once() {
        let now = Instant::now();
        let mut k = studio(now);
        // Two requests of the web app.
        k.ask("start-01", what("/work/shop"), now).unwrap();
        k.ask("start-01", what("/work/shop"), now).unwrap();
        assert_eq!(k.starts.len(), 1);
        assert_eq!(k.take("start-01", now).unwrap(), what("/work/shop"));
        assert!(!k.starts[0].waits(now));
        assert_eq!(stage(&k, "start-01", now), WebStartStage::Starting);
        // The computer said why it did not work: it cannot take it again.
        k.starts[0].problem = Some("no Node".into());
        assert!(k.take("start-01", now).is_err());
        assert_eq!(
            k.stage("start-01", now),
            Some(WebStartNow::failed("no Node"))
        );
        // Another leader knows nothing of it.
        assert!(studio(now).take("start-01", now).is_err());
    }

    #[test]
    fn a_start_needs_a_connected_computer_and_one_of_its_folders() {
        let now = Instant::now();
        let mut k = studio(now);
        for folder in ["/work", "/work/shop/src", "/work/shop/", ""] {
            assert!(k.ask("start-01", what(folder), now).is_err(), "{folder}");
        }
        // Below a folder, the computer says no itself.
        k.below = vec![Below {
            folder: "/repos".into(),
            found: Vec::new(),
        }];
        k.ask("start-00", what("/repos/new"), now).unwrap();
        k.starts.clear();
        k.below.clear();
        let later = now + AWAY;
        assert!(!k.connected(later));
        assert!(k.ask("start-01", what("/work/shop"), later).is_err());
        assert!(k.starts.is_empty());

        // The computer went away in the middle.
        k.ask("start-01", what("/work/shop"), now).unwrap();
        k.take("start-01", now).unwrap();
        assert_eq!(stage(&k, "start-01", now + VOID), WebStartStage::Failed);
        k.seen = now + SLOW;
        assert_eq!(stage(&k, "start-01", now + VOID), WebStartStage::Starting);
        assert_eq!(stage(&k, "start-01", now + SLOW), WebStartStage::Failed);
    }

    #[test]
    fn an_id_is_a_file_name_and_no_option() {
        assert!(is_id("0b9f3c1e-6a55-4a0e-9a0e-0d7a51f3c001"));
        for id in [
            "",
            "short",
            "-auto-auto",
            "../../etc/x",
            "ABCDEFGH",
            "a b c d e f",
        ] {
            assert!(!is_id(id), "{id}");
        }
    }
}
