//! Local sessions: an agent in a terminal on a person's own computer
//! (`ether chat`), without a sandbox. This is the node's side: the thread in
//! the person's own space, its messages, and the model calls. The terminal's
//! side is [`crate::chat`]. See `docs/design/local-sessions.md`.
//!
//! - Each request is one of the signed-in person, and serves only a session
//!   that this person started in their own space.
//! - A message is a normal [`Message`], saved when it is complete, so recall
//!   finds it from later chats. Its tool calls are lines under it.
//! - The session has one [`Run`], for its model calls, their count and the
//!   Ether tools. The run is never queued or running, so no node takes it,
//!   whatever its version.
//! - What the person writes, answers or stops in the web app goes to the
//!   terminal as an [`Order`], on a request that the terminal keeps open. The
//!   leader of the space keeps the orders in memory only.
//! - The agent's own session is saved in the `runstate` of the run, as for a
//!   run in a sandbox, so a person can resume it on another computer.
//! - A call of a helper tool ([`crate::helpers`]) is answered here. A helper is
//!   its own run in a sandbox, with nothing of the computer. It works until it
//!   is done or the person closes the session.
//! - A model call goes to the gateway code on the leader of the space, with
//!   a token that never leaves this process.

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use axum::Json;
use axum::body::{Body, Bytes};
use axum::extract::{DefaultBodyLimit, Path, Query, Request, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::Response;
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::{Notify, mpsc};
use utoipa::{IntoParams, ToSchema};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use crate::api::{Fail, Me, R, S, bad, forbidden, not_found};
use crate::app::{App, key_id, now_ms, random_hex};
use crate::gateway;
use crate::helpers;
use crate::import::ToolLine;
use crate::model::{Cmd, DEPLOYMENT, Obj};
use crate::notice::Notice;
use crate::runner_protocol::Tool;
use crate::tools::registry::{self, Who};
use crate::types::{
    ActsAs, AuthorKind, Backend, GatewayCall, LocalQuestion, LocalSession, Message, Mode, Person,
    Run, RunState, Thread, ThreadState,
};

/// The capability of a node that serves local sessions. A leader of an
/// earlier version does not get these requests (see [`crate::forward`]).
pub const CAP_LOCAL: &str = "local/1";

/// Why nobody writes in such a thread from the web app now.
pub const IN_THE_TERMINAL: &str =
    "this session runs in a terminal: write there, or resume it with `ether chat --resume`";

/// The longest text of one message. A longer one is cut.
pub const MAX_TEXT: usize = 200_000;
/// The largest session of the agent that is saved, packed and plain.
pub const MAX_SESSION: (usize, usize) = (6 << 20, 32 << 20);
/// The largest request with messages.
const MAX_BODY: usize = 8 << 20;
/// The most messages of one request.
const MAX_MESSAGES: usize = 50;
/// The longest name of a computer, a folder or a branch.
pub(crate) const MAX_LABEL: usize = 400;
/// How often an answer that waits for the model sends something. The
/// request can pass a node that waits [`crate::spaces::FORWARD_LIMIT`] for
/// its start.
pub(crate) const BEAT: Duration = Duration::from_secs(4);
/// How long a wait for helpers stays open, before the agent hears that they
/// still work.
const WAIT: Duration = Duration::from_secs(120);
/// A model token that nobody used for this long goes: its terminal stopped
/// without a word.
const IDLE: Duration = Duration::from_secs(3600);
/// A terminal that took nothing for this long is not connected.
pub(crate) const AWAY: Duration = Duration::from_secs(15);
/// An order that the terminal did not take in this time is void.
pub(crate) const VOID: Duration = Duration::from_secs(60);
/// The same for a session that starts with the order: the start takes time.
const VOID_ASLEEP: Duration = Duration::from_secs(15 * 60);

pub fn routes() -> OpenApiRouter<Arc<App>> {
    OpenApiRouter::new()
        .routes(routes!(set_up, start))
        .routes(routes!(events))
        .routes(routes!(call))
        .routes(routes!(orders))
        .routes(routes!(answer))
        .routes(routes!(saved))
        .routes(routes!(save))
        .layer(DefaultBodyLimit::max(MAX_BODY))
}

// ---- What goes over the wire ----

#[derive(Deserialize, IntoParams)]
pub struct Choice {
    /// A model backend; else the person's first one.
    pub backend: Option<String>,
    /// A model of it; else its default one.
    pub model: Option<String>,
    /// The terminal can serve the helper tools. It gets them if the person has
    /// helpers on.
    #[serde(default)]
    pub helpers: bool,
}

/// What the terminal needs to start the agent.
#[derive(Serialize, Deserialize, ToSchema)]
pub struct LocalSetup {
    pub backend: String,
    /// The name of the backend.
    pub backend_name: String,
    pub model: String,
    /// Pi's name of the API that the model speaks.
    pub api: String,
    /// The model as an entry of Pi's model list.
    #[schema(value_type = Object)]
    pub entry: Value,
    #[schema(value_type = Vec<Object>)]
    pub tools: Vec<Tool>,
    /// What the instructions say about the session and its tools.
    pub rules: String,
    /// Other people run the servers of this Ether.
    pub company: bool,
    /// All models that the person can change to in the session, this one
    /// first.
    #[serde(default)]
    pub models: Vec<LocalModel>,
    /// The version of the node that answered.
    #[serde(default)]
    pub ether: Option<String>,
}

/// A model that the person can use in a local session.
#[derive(Clone, Serialize, Deserialize, ToSchema)]
pub struct LocalModel {
    pub backend: String,
    pub backend_name: String,
    pub model: String,
    pub api: String,
    /// The model as an entry of Pi's model list.
    #[schema(value_type = Object)]
    pub entry: Value,
}

/// The headers of a model call that name its model, percent-encoded: the
/// person can change it in the terminal at any time.
pub const BACKEND: &str = "x-ether-backend";
pub const MODEL: &str = "x-ether-model";
/// The header of a call of a helper tool with the ID of the call, the same one
/// when the call goes again: then it does nothing twice.
pub const CALL: &str = "x-ether-call";

#[derive(Serialize, Deserialize, ToSchema)]
pub struct LocalStart {
    /// The ID of the agent's session. The same key again continues the same
    /// thread.
    pub key: String,
    /// The first message, for the title.
    pub text: String,
    pub computer: String,
    pub folder: String,
    pub branch: Option<String>,
    pub commit: Option<String>,
    pub backend: Option<String>,
    pub model: Option<String>,
    /// The person may write, answer and stop from the web app.
    #[serde(default)]
    pub control: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct LocalStarted {
    pub thread: String,
    /// The number of this connection. A later start of the same session gets
    /// a higher one, and ends this one.
    pub conn: u64,
}

/// What the person does in the web app, for the terminal.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Order {
    Say { text: String },
    Answer { question: String, answer: String },
    Stop,
}

/// One line of the answer to `orders`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Numbered {
    /// It only goes up. The terminal names the last one when it asks again.
    pub n: u64,
    pub order: Order,
}

#[derive(Deserialize, ToSchema)]
pub struct LocalAnswer {
    pub question: String,
    /// One of the options.
    pub answer: String,
}

/// A session as Ether has it, to resume it.
#[derive(Serialize, Deserialize, ToSchema)]
pub struct LocalSaved {
    pub local: LocalSession,
    pub title: String,
    /// The agent's session (JSONL), without secrets of known shapes. None:
    /// it was not saved yet.
    pub session: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum LocalRole {
    Person,
    Agent,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct LocalMessage {
    /// An ID that the terminal makes. The same ID again replaces the
    /// message: its tool calls come one after the other.
    pub id: String,
    pub role: LocalRole,
    pub text: String,
    #[serde(default)]
    pub tools: Vec<ToolLine>,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct LocalEvents {
    pub conn: u64,
    #[serde(default)]
    pub messages: Vec<LocalMessage>,
    /// The agent works now.
    #[serde(default)]
    pub working: bool,
    /// What the agent asks the person now.
    #[serde(default)]
    pub question: Option<LocalQuestion>,
    /// An ID of the last turn that ended, if the person did not stop it.
    /// Requests can say it again.
    #[serde(default)]
    pub ended: Option<String>,
    /// The terminal ends the session.
    #[serde(default)]
    pub closed: bool,
    /// The agent does not run now. The computer starts it when the person
    /// writes.
    #[serde(default)]
    pub asleep: bool,
}

/// The first line of the answer to a model call, after empty lines while the
/// call waits. The body of the model's answer follows as it comes.
#[derive(Serialize, Deserialize)]
pub struct CallHead {
    pub status: u16,
    pub content_type: Option<String>,
    pub retry_after: Option<String>,
}

impl CallHead {
    fn line(&self) -> Bytes {
        let mut line = serde_json::to_vec(self).expect("a head is JSON");
        line.push(b'\n');
        line.into()
    }
}

// ---- Who ----

pub(crate) fn own_space(p: &Person, space: &str) -> Result<(), Fail> {
    match p.space == space {
        true => Ok(()),
        false => Err(forbidden("a local session is in the person's own space")),
    }
}

/// The local session `id` of `p`, if `conn` is its newest connection.
async fn mine(
    app: &App,
    p: &Person,
    space: &str,
    id: &str,
    conn: u64,
) -> Result<(Thread, LocalSession), Fail> {
    let (thread, local) = session(app, p, space, id).await?;
    if local.conn != conn {
        return Err(Fail::new(
            StatusCode::CONFLICT,
            "taken_over",
            "this session was resumed in another terminal",
        ));
    }
    Ok((thread, local))
}

/// The local session `id` of `p`.
async fn session(
    app: &App,
    p: &Person,
    space: &str,
    id: &str,
) -> Result<(Thread, LocalSession), Fail> {
    own_space(p, space)?;
    let thread = app.spaces.get::<Thread>(space, id).await?;
    let thread = thread
        .filter(|t| t.created_by == p.id)
        .ok_or_else(|| not_found("local session"))?;
    let local = thread
        .local
        .clone()
        .ok_or_else(|| not_found("local session"))?;
    Ok((thread, local))
}

/// The ID of the thread of the session `key` of the person `p`.
pub(crate) fn thread_of(p: &str, key: &str) -> String {
    key_id("th", &["local", p, key])
}

/// The thread of a session, before anything is saved.
fn draft(p: &Person, id: String, title: String, local: LocalSession) -> Thread {
    let now = now_ms();
    Thread {
        source: None,
        id,
        space: p.space.clone(),
        project: None,
        repos: Vec::new(),
        title,
        created_by: p.id.clone(),
        worker: "Assistant".into(),
        state: ThreadState::Done,
        run: None,
        work_item: None,
        prs: Vec::new(),
        created: now,
        updated: now,
        quick: false,
        expires: None,
        context: None,
        agent: None,
        imported: None,
        local: Some(local),
        helper: None,
    }
}

pub(crate) fn label(s: &str) -> String {
    s.trim().chars().take(MAX_LABEL).collect()
}

fn cut(s: &str) -> String {
    if s.len() <= MAX_TEXT {
        return s.into();
    }
    let mut i = MAX_TEXT;
    while !s.is_char_boundary(i) {
        i -= 1;
    }
    format!("{}\n… (cut)", &s[..i])
}

// ---- Start ----

const RULES: &str = "You work inside Ether, in a terminal on the person's own computer, in the folder where they started you. There is no sandbox: \
the files, the tools and the sign-ins are the person's own.\n\
- The person watches and answers in the terminal, or in the web app of Ether. Ether asks them before commands, and before changes outside the start folder.\n\
- Ether saves this conversation in the person's own space, and later chats can search it. It saves no files. So say in words what you found, decided and changed.\n\
- Before a large task, or when the person speaks of earlier work, look for it in the history with ether_recall_search.\n\
- Do not put a secret in an answer.\n";

/// What the terminal needs before it starts the agent: the person's model
/// and the Ether tools. Saves nothing.
#[utoipa::path(get, path = "/s/{space}/local", tag = "threads",
    params(("space" = String, Path), Choice), responses((status = 200, body = LocalSetup)))]
async fn set_up(
    State(app): S,
    Me(p): Me,
    Path(space): Path<String>,
    Query(c): Query<Choice>,
) -> R<LocalSetup> {
    own_space(&p, &space)?;
    let t = draft(&p, String::new(), String::new(), LocalSession::default());
    let (acts_as, be, model, _) =
        crate::runner::actor(&app, Some(&p), &space, &t, c.backend, c.model).await?;
    let first = local_model(&be, &acts_as, &model).map_err(bad)?;
    let is_team = app.deployment().await?.and_then(|d| d.mode) == Some(Mode::Team);
    let mut models = vec![first.clone()];
    for b in app.spaces.list::<Backend>(DEPLOYMENT, None).await? {
        if !b.serves_person(&p.id, is_team) {
            continue;
        }
        for m in &b.models {
            if b.id == be.id && *m == model {
                continue;
            }
            // A model that is not set up completely does not stop the others.
            models.extend(local_model(&b, &acts_as, m).ok());
        }
    }
    let mut tools = registry::core(Who::Assistant);
    let mut rules = format!("{RULES}{}", registry::rules(Who::Assistant));
    if c.helpers
        && let Ok(at_once) = helpers::allowed(&app, None, &acts_as).await?
    {
        tools.extend(helpers::local_tools());
        rules += &helpers::local_rules(at_once);
    }
    Ok(Json(LocalSetup {
        entry: first.entry,
        api: first.api,
        models,
        backend: be.id.clone(),
        backend_name: be.name.clone(),
        model,
        tools,
        rules,
        company: app.company(),
        ether: Some(app.version.into()),
    }))
}

fn local_model(be: &Backend, acts_as: &ActsAs, model: &str) -> Result<LocalModel, String> {
    let (api, route) = gateway::route_for(be, acts_as, model, None)?;
    Ok(LocalModel {
        backend: be.id.clone(),
        backend_name: be.name.clone(),
        model: model.into(),
        entry: crate::pi_models::entry(
            route.kind,
            route.provider.as_deref(),
            api,
            model,
            be.catalog_name(model),
        ),
        api: api.into(),
    })
}

/// Starts a local session, or continues the one with the same key: a thread
/// in the person's own space.
#[utoipa::path(post, path = "/s/{space}/local", tag = "threads",
    params(("space" = String, Path)), request_body = LocalStart,
    responses((status = 200, body = LocalStarted)))]
async fn start(
    State(app): S,
    Me(p): Me,
    Path(space): Path<String>,
    Json(b): Json<LocalStart>,
) -> R<LocalStarted> {
    own_space(&p, &space)?;
    if b.key.is_empty() || b.key.len() > 100 {
        return Err(bad("a session needs a key of at most 100 characters"));
    }
    let id = thread_of(&p.id, &b.key);
    let _one = one(&id).lock().await;
    let old = app.spaces.get::<Thread>(&space, &id).await?;
    let computer = label(&b.computer);
    let before = old
        .as_ref()
        .and_then(|t| t.local.clone())
        .unwrap_or_default();
    let local = LocalSession {
        computer,
        folder: label(&b.folder),
        branch: b.branch.as_deref().map(label),
        commit: b.commit.as_deref().map(label),
        conn: 1 + before.conn,
        seen: now_ms(),
        open: true,
        asleep: false,
        working: false,
        control: b.control,
        question: None,
        asked: before.asked,
        ended: before.ended,
    };
    let title = match crate::runner::title_of(&b.text) {
        t if t.trim().is_empty() => "Local session".into(),
        t => t,
    };
    let draft = draft(&p, id.clone(), title, local.clone());
    let (acts_as, be, model, worker) =
        crate::runner::actor(&app, Some(&p), &space, &draft, b.backend, b.model).await?;
    let run = match old.as_ref().and_then(|t| t.run.as_ref()) {
        Some(r) => app.spaces.get::<Run>(&space, r).await?,
        None => None,
    };
    let run_id = match run {
        // The model can be another one than last time.
        Some(r) => {
            let patch = json!({"backend": be.id, "model": model, "updated": now_ms()});
            app.spaces.patch::<Run>(&space, &r.id, patch).await?;
            r.id
        }
        None => {
            let now = now_ms();
            let run = Run {
                state: RunState::Done,
                ..Run::queued(
                    key_id("run", &[&id]),
                    &draft,
                    acts_as,
                    worker,
                    be.id.clone(),
                    model,
                    now,
                )
            };
            app.spaces.put(&space, &run).await?;
            run.id
        }
    };
    close_token(&id).await;
    match old {
        Some(_) => {
            let patch = json!({"local": local, "run": run_id, "updated": now_ms()});
            app.spaces.patch::<Thread>(&space, &id, patch).await?;
        }
        None => {
            let mut t = draft;
            t.run = Some(run_id);
            app.spaces.put(&space, &t).await?;
        }
    }
    Ok(Json(LocalStarted {
        thread: id,
        conn: local.conn,
    }))
}

// ---- Messages ----

/// Saves what was said in the terminal, and that it is still there. The same
/// request again changes nothing.
#[utoipa::path(post, path = "/s/{space}/local/{id}/events", tag = "threads",
    params(("space" = String, Path), ("id" = String, Path)), request_body = LocalEvents,
    responses((status = 200, body = Value)))]
async fn events(
    State(app): S,
    Me(p): Me,
    Path((space, id)): Path<(String, String)>,
    Json(b): Json<LocalEvents>,
) -> R<Value> {
    let (thread, _) = mine(&app, &p, &space, &id, b.conn).await?;
    if b.messages.len() > MAX_MESSAGES {
        return Err(bad(format!("at most {MAX_MESSAGES} messages at a time")));
    }
    let mut updated = thread.updated;
    for m in b.messages {
        let key = key_id("msg", &[&id, &m.id]);
        let old = app.spaces.get::<Message>(&space, &key).await?;
        // The order in the thread is the order of the first times.
        let created = match &old {
            Some(o) => o.created,
            None => now_ms().max(updated + 1),
        };
        updated = updated.max(created);
        let (author, author_id, author_name) = match m.role {
            LocalRole::Person => (AuthorKind::Person, p.id.clone(), p.name.clone()),
            LocalRole::Agent => (AuthorKind::Agent, "assistant".into(), thread.worker.clone()),
        };
        let m = Message {
            id: key,
            thread: id.clone(),
            author,
            author_id,
            author_name,
            body: cut(&m.text),
            from: None,
            client_id: None,
            created,
            tools: m.tools,
        };
        app.spaces.put(&space, &m).await?;
    }
    // A second terminal can have started meanwhile.
    let _one = one(&id).lock().await;
    let (_, mut local) = mine(&app, &p, &space, &id, b.conn).await?;
    local.question = b.question.filter(|_| !b.closed).map(|q| LocalQuestion {
        id: label(&q.id),
        text: cut(&q.text),
        options: q.options.iter().take(10).map(|o| label(o)).collect(),
    });
    local.seen = now_ms();
    local.open = !b.closed;
    local.asleep = b.asleep && !b.closed;
    local.working = b.working && !b.closed && !b.asleep;
    let at = local.seen.max(updated);
    let mut notices = Vec::new();
    if let Some(q) = local.question.as_ref().map(|q| q.id.clone())
        && local.asked.as_ref() != Some(&q)
    {
        notices.push(Notice::of_question(&thread, &q, at));
        local.asked = Some(q);
    }
    if let Some(turn) = b.ended.map(|t| label(&t))
        && local.ended.as_ref() != Some(&turn)
    {
        notices.push(Notice::of_local_turn(&thread, &turn, at));
        local.ended = Some(turn);
    }
    let mut patch = json!({ "local": local });
    // A sign of life is not news: the thread keeps its place in the lists.
    if updated > thread.updated {
        patch["updated"] = json!(updated);
    }
    let mut cmds = vec![Cmd::Patch {
        kind: Thread::KIND.into(),
        id: id.clone(),
        patch,
    }];
    cmds.extend(notices.iter().map(crate::model::put_cmd));
    let effects = Vec::new();
    app.spaces
        .write(&space, Cmd::Batch { cmds, effects })
        .await?;
    if let Some(r) = &thread.run {
        book(&app, &space, &id, r).await?;
    }
    if b.closed {
        BOXES.lock().expect("lock").remove(&id);
        close_token(&id).await;
        // If this node stops now, the tick of the leader does it.
        if let Some(r) = &thread.run
            && let Some(r) = app.spaces.get::<Run>(&space, r).await?
        {
            helpers::parent_ended(&app, &r).await?;
        }
    }
    Ok(Json(json!({})))
}

// ---- From the web app to the terminal ----

/// One change of a `local` record at a time. The sessions share a few locks,
/// so that one with a slow save does not hold up all others.
static ONE: [tokio::sync::Mutex<()>; 64] = [const { tokio::sync::Mutex::const_new(()) }; 64];

/// The lock of the session `thread`.
fn one(thread: &str) -> &'static tokio::sync::Mutex<()> {
    let mut h = DefaultHasher::new();
    thread.hash(&mut h);
    &ONE[(h.finish() % ONE.len() as u64) as usize]
}

/// What a terminal that listens did not take yet.
struct Waiting {
    conn: u64,
    /// Each until the terminal names its number, or until it is void.
    orders: Vec<(Numbered, Instant)>,
    last: u64,
    /// When the terminal last took something, also an empty line.
    seen: Instant,
    news: Arc<Notify>,
}

static BOXES: LazyLock<Mutex<HashMap<String, Waiting>>> = LazyLock::new(Default::default);

/// A terminal that takes orders now.
pub struct Terminal {
    thread: String,
    conn: u64,
    void: Duration,
}

/// The terminal of a thread, or why it takes nothing from the web app.
pub fn terminal(thread: &str, l: &LocalSession) -> Result<Terminal, Fail> {
    let no = |why: &str| Err(Fail::new(StatusCode::CONFLICT, "refused", why));
    if !l.open {
        return no(IN_THE_TERMINAL);
    }
    if !l.control {
        return no("this session takes nothing from the web app: write in the terminal");
    }
    let boxes = BOXES.lock().expect("lock");
    match boxes.get(thread) {
        Some(b) if b.conn == l.conn && b.seen.elapsed() < AWAY => Ok(Terminal {
            thread: thread.into(),
            conn: l.conn,
            void: if l.asleep { VOID_ASLEEP } else { VOID },
        }),
        _ => no("the terminal is not connected now: try again when it is, or write there"),
    }
}

impl Terminal {
    pub fn send(&self, order: Order) {
        let mut boxes = BOXES.lock().expect("lock");
        if let Some(b) = boxes.get_mut(&self.thread).filter(|b| b.conn == self.conn) {
            // The time, so that a new leader goes on above the old numbers.
            b.last = now_ms().max(b.last + 1);
            let n = b.last;
            b.orders
                .push((Numbered { n, order }, Instant::now() + self.void));
            b.news.notify_waiters();
        }
    }
}

#[derive(Deserialize, IntoParams)]
pub struct After {
    /// The number of the last order that the terminal has.
    #[serde(default)]
    pub after: u64,
}

/// What the person does in the web app, for the terminal: a line for each
/// order, and empty lines while there is none. It stays open.
#[utoipa::path(get, path = "/s/{space}/local/{id}/orders/{conn}", tag = "threads",
    params(("space" = String, Path), ("id" = String, Path), ("conn" = u64, Path), After),
    responses((status = 200, description = "One JSON object in a line for each order")))]
async fn orders(
    State(app): S,
    Me(p): Me,
    Path((space, id, conn)): Path<(String, String, u64)>,
    Query(q): Query<After>,
) -> Result<Response, Fail> {
    mine(&app, &p, &space, &id, conn).await?;
    let news = {
        let mut boxes = BOXES.lock().expect("lock");
        boxes.retain(|t, b| *t == id || b.seen.elapsed() < IDLE);
        let b = boxes
            .entry(id.clone())
            .and_modify(|b| {
                if b.conn < conn {
                    b.conn = conn;
                    b.orders.clear();
                    b.news.notify_waiters();
                }
                b.seen = Instant::now();
            })
            .or_insert_with(|| Waiting {
                conn,
                orders: Vec::new(),
                last: 0,
                seen: Instant::now(),
                news: Arc::default(),
            });
        b.news.clone()
    };
    let (tx, rx) = mpsc::channel::<Result<Bytes, std::io::Error>>(1);
    tokio::spawn(async move {
        let mut after = q.after;
        loop {
            let told = news.notified();
            tokio::pin!(told);
            // From here on no order is missed.
            told.as_mut().enable();
            let mut out = Vec::new();
            {
                let mut boxes = BOXES.lock().expect("lock");
                let Some(b) = boxes.get_mut(&id).filter(|b| b.conn == conn) else {
                    return;
                };
                // An order that went out can be lost on its way: it stays
                // until a later request says that the terminal has it.
                b.orders
                    .retain(|(o, until)| o.n > q.after && Instant::now() < *until);
                let had = after;
                for (o, _) in b.orders.iter().filter(|(o, _)| o.n > had) {
                    after = o.n;
                    out.extend(serde_json::to_vec(o).expect("an order is JSON"));
                    out.push(b'\n');
                }
            }
            if out.is_empty() {
                out.push(b'\n');
            }
            if tx.send(Ok(out.into())).await.is_err() {
                return;
            }
            if let Some(b) = BOXES.lock().expect("lock").get_mut(&id) {
                b.seen = Instant::now();
            }
            tokio::select! {
                _ = told => {}
                _ = tokio::time::sleep(BEAT) => {}
                _ = tx.closed() => return,
            }
        }
    });
    stream(rx)
}

/// Answers the question that the agent asks now. The first answer counts,
/// here or in the terminal.
#[utoipa::path(post, path = "/s/{space}/local/{id}/answer", tag = "threads",
    params(("space" = String, Path), ("id" = String, Path)), request_body = LocalAnswer,
    responses((status = 200, body = Value)))]
async fn answer(
    State(app): S,
    Me(p): Me,
    Path((space, id)): Path<(String, String)>,
    Json(b): Json<LocalAnswer>,
) -> R<Value> {
    let (_, local) = session(&app, &p, &space, &id).await?;
    let asked = local.question.as_ref().filter(|q| q.id == b.question);
    let Some(q) = asked else {
        return Err(Fail::new(
            StatusCode::CONFLICT,
            "refused",
            "this question is closed",
        ));
    };
    if !q.options.contains(&b.answer) {
        return Err(bad("choose one of the options"));
    }
    terminal(&id, &local)?.send(Order::Answer {
        question: b.question,
        answer: b.answer,
    });
    Ok(Json(json!({})))
}

// ---- The agent's session ----

/// A session to resume, also on another computer.
#[utoipa::path(get, path = "/s/{space}/local/{id}", tag = "threads",
    params(("space" = String, Path), ("id" = String, Path)),
    responses((status = 200, body = LocalSaved)))]
async fn saved(
    State(app): S,
    Me(p): Me,
    Path((space, id)): Path<(String, String)>,
) -> R<LocalSaved> {
    let (thread, local) = session(&app, &p, &space, &id).await?;
    let state = match &thread.run {
        Some(r) => {
            let q = crate::model::Query::Get {
                kind: "runstate".into(),
                id: r.clone(),
            };
            app.spaces.query(&space, q).await?
        }
        None => Value::Null,
    };
    Ok(Json(LocalSaved {
        local,
        title: thread.title,
        session: state["session"].as_str().map(String::from),
    }))
}

/// Saves the agent's session (JSONL, gzip) after a turn.
#[utoipa::path(post, path = "/s/{space}/local/{id}/session/{conn}", tag = "threads",
    params(("space" = String, Path), ("id" = String, Path), ("conn" = u64, Path)),
    request_body(content = String, content_type = "application/gzip"),
    responses((status = 200, body = Value)))]
async fn save(
    State(app): S,
    Me(p): Me,
    Path((space, id, conn)): Path<(String, String, u64)>,
    body: Bytes,
) -> R<Value> {
    use std::io::Read;
    let (thread, _) = mine(&app, &p, &space, &id, conn).await?;
    let run = thread.run.ok_or_else(|| not_found("run"))?;
    let mut text = String::new();
    let max = MAX_SESSION.1 as u64;
    flate2::read::GzDecoder::new(body.as_ref())
        .take(max + 1)
        .read_to_string(&mut text)
        .map_err(|_| bad("the session is not gzip of text"))?;
    if text.len() as u64 > max {
        return Err(bad("the session is too large to save"));
    }
    let put = Cmd::Put {
        kind: "runstate".into(),
        id: run,
        parent: None,
        sort: 0,
        data: json!({ "session": text }),
    };
    app.spaces.write(&space, put).await?;
    Ok(Json(json!({})))
}

/// An answer that comes in parts. A proxy in front of Ether sends the parts
/// of an event stream at once, and keeps those of another type back.
pub(crate) fn stream(rx: mpsc::Receiver<Result<Bytes, std::io::Error>>) -> Result<Response, Fail> {
    Response::builder()
        .header(header::CONTENT_TYPE, "text/event-stream")
        .header(header::CACHE_CONTROL, "no-store")
        .body(Body::from_stream(
            tokio_stream::wrappers::ReceiverStream::new(rx),
        ))
        .map_err(|e| bad(e.to_string()))
}

/// Puts the model calls since the last time in the books of the run.
async fn book(app: &App, space: &str, thread: &str, run: &str) -> Result<(), Fail> {
    let token = TOKENS
        .lock()
        .expect("lock")
        .get(thread)
        .map(|t| t.token.clone());
    let Some(token) = token else { return Ok(()) };
    let Some(r) = app.spaces.get::<Run>(space, run).await? else {
        return Ok(());
    };
    let b = gateway::meter(&token).book(r.tokens, r.counted, None);
    if b.counted == r.counted {
        return Ok(());
    }
    let patch = json!({
        "tokens": r.tokens.saturating_add(b.tokens),
        "spent_cents": r.spent_cents.saturating_add(b.cents),
        "counted": b.counted,
        "updated": now_ms(),
    });
    app.spaces.patch::<Run>(space, run, patch).await?;
    Ok(())
}

// ---- Model calls ----

struct Token {
    token: String,
    used: Instant,
}

/// The gateway token of each session that calls models on this node.
static TOKENS: LazyLock<Mutex<HashMap<String, Token>>> = LazyLock::new(Default::default);

async fn close_token(thread: &str) {
    let gone = TOKENS.lock().expect("lock").remove(thread);
    if let Some(t) = gone {
        gateway::finish(&t.token).await;
    }
}

/// The backend and the model that a call names.
fn named_model(headers: &HeaderMap) -> Option<(String, String)> {
    let one = |h: &str| {
        let v = headers.get(h)?.to_str().ok()?;
        let v = percent_encoding::percent_decode_str(v).decode_utf8().ok()?;
        Some(v.into_owned())
    };
    one(BACKEND).zip(one(MODEL))
}

/// The run gets the model that the person changed to, and the next token its
/// route.
async fn change_model(
    app: &Arc<App>,
    p: &Person,
    space: &str,
    thread: &Thread,
    backend: String,
    model: String,
) -> Result<(), Fail> {
    let _one = one(&thread.id).lock().await;
    let run = match &thread.run {
        Some(r) => app.spaces.get::<Run>(space, r).await?,
        None => None,
    };
    let run = run.ok_or_else(|| not_found("run"))?;
    if run.backend == backend && run.model == model {
        return Ok(());
    }
    let (_, be, model, _) =
        crate::runner::actor(app, Some(p), space, thread, Some(backend), Some(model)).await?;
    // The calls until now, with the prices of their own model.
    book(app, space, &thread.id, &run.id).await?;
    let patch = json!({"backend": be.id, "model": model, "updated": now_ms()});
    app.spaces.patch::<Run>(space, &run.id, patch).await?;
    close_token(&thread.id).await;
    Ok(())
}

/// The gateway token of the session, a new one at its first call here.
async fn token_of(
    app: &Arc<App>,
    p: &Person,
    space: &str,
    thread: &Thread,
) -> Result<String, Fail> {
    let old: Vec<String> = {
        let t = TOKENS.lock().expect("lock");
        t.iter()
            .filter(|(id, t)| **id != thread.id && t.used.elapsed() > IDLE)
            .map(|(id, _)| id.clone())
            .collect()
    };
    for id in old {
        close_token(&id).await;
    }
    let run = match &thread.run {
        Some(r) => app.spaces.get::<Run>(space, r).await?,
        None => None,
    };
    let run = run.ok_or_else(|| not_found("run"))?;
    // Again at each call: the person can lose the model at any time.
    let be = app.spaces.get::<Backend>(DEPLOYMENT, &run.backend).await?;
    let is_team = app.deployment().await?.and_then(|d| d.mode) == Some(Mode::Team);
    let Some(be) = be.filter(|b| b.serves_person(&p.id, is_team)) else {
        close_token(&thread.id).await;
        return Err(Fail::new(
            StatusCode::CONFLICT,
            "refused",
            "the model of this session is gone: start `ether chat` again",
        ));
    };
    if let Some(t) = TOKENS.lock().expect("lock").get_mut(&thread.id) {
        t.used = Instant::now();
        return Ok(t.token.clone());
    }
    let secret = app.secret(&be.id).await?;
    let (_, mut route) = gateway::route_for(&be, &run.acts_as, &run.model, secret).map_err(bad)?;
    route.recall = Some(p.id.clone());
    let earlier = app
        .spaces
        .every::<GatewayCall>(space, Some(&run.id))
        .await?;
    let calls = earlier.last().map_or(0, |c| c.seq);
    let token = random_hex(24);
    // Two first calls at the same time get one token.
    let mut tokens = TOKENS.lock().expect("lock");
    if let Some(t) = tokens.get(&thread.id) {
        return Ok(t.token.clone());
    }
    // The limit of calls is for one connection: a session can go on for weeks.
    let mut limits = app.gateway_limits;
    limits.max_calls = limits.max_calls.saturating_add(calls);
    gateway::open_run(
        &token,
        route,
        limits,
        gateway::RunAudit {
            app: app.clone(),
            space: space.into(),
            run: run.id.clone(),
            calls,
        },
    );
    gateway::meter(&token).start(crate::usage::Prices::of(&be), run.counted, &earlier);
    let used = Instant::now();
    let kept = Token {
        token: token.clone(),
        used,
    };
    tokens.insert(thread.id.clone(), kept);
    Ok(token)
}

/// One call of the session's model, or of an Ether tool (`ether/<tool>`),
/// with the path that the gateway takes. The answer starts at once: empty
/// lines while the call waits, then a [`CallHead`] as one line, then the
/// body as it comes.
#[utoipa::path(post, path = "/s/{space}/local/{id}/call/{conn}/{*rest}", tag = "threads",
    params(("space" = String, Path), ("id" = String, Path), ("conn" = u64, Path), ("rest" = String, Path)),
    responses((status = 200, description = "The answer, after a line with its status")))]
async fn call(
    State(app): S,
    Me(p): Me,
    Path((space, id, conn, rest)): Path<(String, String, u64, String)>,
    req: Request,
) -> Result<Response, Fail> {
    let (thread, local) = mine(&app, &p, &space, &id, conn).await?;
    if let Some(name) = rest.strip_prefix("ether/")
        && helpers::is_tool(name)
    {
        return helper_call(app, thread, local, name.to_string(), req).await;
    }
    if let Some((backend, model)) = named_model(req.headers()) {
        change_model(&app, &p, &space, &thread, backend, model).await?;
    }
    let token = token_of(&app, &p, &space, &thread).await?;
    // The path as it came: the gateway refuses an encoded one.
    let full = req.uri().path_and_query().map(|p| p.as_str().to_string());
    let rest = full
        .as_deref()
        .and_then(|u| u.split_once(&format!("/local/{id}/call/{conn}/")))
        .map(|(_, r)| r.to_string())
        .ok_or_else(|| not_found("path"))?;
    let (mut parts, body) = req.into_parts();
    let max = app.gateway_limits.max_request_bytes as usize;
    let body = axum::body::to_bytes(body, max)
        .await
        .map_err(|e| Fail::new(StatusCode::PAYLOAD_TOO_LARGE, "too_large", e.to_string()))?;
    parts.uri = format!("/gw/{token}/{rest}")
        .parse()
        .map_err(|_| bad("not a path of the gateway"))?;
    parts.headers.remove(header::COOKIE);
    parts.headers.remove(BACKEND);
    parts.headers.remove(MODEL);
    let inner = Request::from_parts(parts, Body::from(body));
    let (tx, rx) = mpsc::channel::<Result<Bytes, std::io::Error>>(16);
    tokio::spawn(async move {
        let serve = gateway::serve(&app, gateway::Caller::Http, inner, tx.closed());
        let answer = with_beat(serve, &tx).await;
        let (parts, body) = answer.into_parts();
        let h = |k: header::HeaderName| Some(parts.headers.get(k)?.to_str().ok()?.to_string());
        let head = CallHead {
            status: parts.status.as_u16(),
            content_type: h(header::CONTENT_TYPE),
            retry_after: h(header::RETRY_AFTER),
        };
        if tx.send(Ok(head.line())).await.is_err() {
            return;
        }
        let mut body = body.into_data_stream();
        loop {
            let next = tokio::select! {
                n = body.next() => n,
                // The person stopped the agent: the model call ends too.
                _ = tx.closed() => return,
            };
            let Some(chunk) = next else { return };
            if tx.send(chunk.map_err(std::io::Error::other)).await.is_err() {
                return;
            }
        }
    });
    stream(rx)
}

/// One call of a helper tool, answered as each other call. It changes nothing
/// on the computer: a take gives a [`helpers::LocalTake`].
async fn helper_call(
    app: Arc<App>,
    thread: Thread,
    local: LocalSession,
    name: String,
    req: Request,
) -> Result<Response, Fail> {
    let id = req.headers().get(CALL).and_then(|v| v.to_str().ok());
    let call = label(id.ok_or_else(|| bad("a call of a helper tool has an ID"))?);
    let run = match &thread.run {
        Some(r) => app.spaces.get::<Run>(&thread.space, r).await?,
        None => None,
    };
    let run = run.ok_or_else(|| not_found("run"))?;
    // A late call must not start work for a session that ended.
    if !local.open && matches!(name.as_str(), helpers::START | helpers::MESSAGE) {
        return Err(bad("this session is closed"));
    }
    let body = axum::body::to_bytes(req.into_body(), MAX_BODY)
        .await
        .map_err(|e| Fail::new(StatusCode::PAYLOAD_TOO_LARGE, "too_large", e.to_string()))?;
    let args: Value = serde_json::from_slice(&body).map_err(|e| bad(e.to_string()))?;
    let (tx, rx) = mpsc::channel::<Result<Bytes, std::io::Error>>(16);
    tokio::spawn(async move {
        let deployment = app.deployment_id.as_str();
        let work = async {
            match name.as_str() {
                helpers::WAIT => {
                    let mut stopped = app.stopped.clone();
                    tokio::select! {
                        r = helpers::wait_here(&app, &run, &call, &args, WAIT) => Some(r),
                        // The person stopped the agent, or the terminal is away.
                        _ = tx.closed() => None,
                        // The terminal calls again, on the next leader.
                        _ = stopped.wait_for(|s| *s) => None,
                    }
                }
                helpers::TAKE => Some(
                    helpers::take_here(&app, deployment, &run, &call, &args)
                        .await
                        .map(|t| json!(t).to_string()),
                ),
                // The session has no saved files on the node: no state.
                _ => {
                    let none = Some(Value::Null);
                    Some(helpers::answer(&app, deployment, &run, &call, &name, &args, none).await)
                }
            }
        };
        let Some(answer) = with_beat(work, &tx).await else {
            return;
        };
        let (status, text) = match answer {
            Ok(text) => (StatusCode::OK, text),
            Err(e) => {
                let (status, _, text) = e.parts();
                (status, text)
            }
        };
        let head = CallHead {
            status: status.as_u16(),
            content_type: None,
            retry_after: None,
        };
        for part in [head.line(), text.into()] {
            if tx.send(Ok(part)).await.is_err() {
                return;
            }
        }
    });
    stream(rx)
}

/// Waits for `f`, and sends an empty line at once and then every [`BEAT`].
async fn with_beat<T>(
    f: impl Future<Output = T>,
    tx: &mpsc::Sender<Result<Bytes, std::io::Error>>,
) -> T {
    tokio::pin!(f);
    let mut tick = tokio::time::interval(BEAT);
    loop {
        tokio::select! {
            r = &mut f => return r,
            _ = tick.tick() => {
                let _ = tx.try_send(Ok(Bytes::from_static(b"\n")));
            }
        }
    }
}
