//! The thread of a local session.
//!
//! - A message is a normal [`Message`], saved when it is complete, so recall
//!   finds it from later chats. Its tool calls are lines under it.
//! - The session has one [`Run`], for its model calls, their count and the
//!   Ether tools. The run is never queued or running, so no node takes it,
//!   whatever its version.
//! - The agent's own session is saved in the `runstate` of the run, as for a
//!   run in a sandbox, so a person can resume it on another computer.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::Arc;

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use serde::Deserialize;
use serde_json::{Value, json};
use utoipa::IntoParams;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use ether_api::local::*;
use ether_core::Core;
use ether_data::model::{Cmd, DEPLOYMENT, Obj};
use ether_data::notice::Notice;
use ether_data::parts::INACTIVE;
use ether_data::types::{
    ActsAs, AuthorKind, Backend, LocalQuestion, LocalSession, Message, Mode, Person, Run, RunState,
    Thread, ThreadState,
};
use ether_data::util::{key_id, now_ms};
use ether_http::{Fail, Me, R, bad, not_found};

use crate::{LocalSessions, MAX_TEXT, S, label, own_space, thread_of};

/// The most messages of one request.
const MAX_MESSAGES: usize = 50;

pub fn routes() -> OpenApiRouter<Arc<LocalSessions>> {
    OpenApiRouter::new()
        .routes(routes!(set_up, start))
        .routes(routes!(events))
        .routes(routes!(saved))
        .routes(routes!(save))
}

#[derive(Deserialize, IntoParams)]
pub struct Choice {
    /// A model backend; else the person's first one.
    pub backend: Option<String>,
    /// A model of it; else its default one.
    pub model: Option<String>,
    /// The terminal can serve the subagent tools. It gets them if the person has
    /// subagents on.
    #[serde(default)]
    pub helpers: bool,
    /// The terminal knows these tools by their names of today. Without it they
    /// come with their older names, `ether_helper_*`.
    #[serde(default)]
    pub subagents: bool,
}

// ---- Who ----

/// The local session `id` of `p`, if `conn` is its newest connection.
pub async fn mine(
    app: &Core,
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
pub async fn session(
    app: &Core,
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
        past_titles: Vec::new(),
        note: String::new(),
        tags: Vec::new(),
        agent_tags: Vec::new(),
        rejected_agent_tags: Vec::new(),
        links: Vec::new(),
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
        from_chat: false,
        helper: None,
    }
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

/// Who the session acts as, with its model: the one that the person named, else
/// the first one that they can use.
pub async fn actor(
    app: &Core,
    p: &Person,
    backend: Option<String>,
    model: Option<String>,
) -> Result<(ActsAs, Backend, String), Fail> {
    if p.inactive || p.removed {
        return Err(bad(INACTIVE));
    }
    let team = is_team(app).await?;
    let all = app.spaces.every::<Backend>(DEPLOYMENT, None).await?;
    let be = Backend::of_person(&all, &p.id, team, backend.as_deref()).map_err(bad)?;
    let model = model.unwrap_or_else(|| be.default_model.clone());
    let acts_as = ActsAs::Owner {
        person: p.id.clone(),
    };
    Ok((acts_as, be, model))
}

pub async fn is_team(app: &Core) -> Result<bool, Fail> {
    Ok(app.deployment().await?.and_then(|d| d.mode) == Some(Mode::Team))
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
    p: Me,
    Path(space): Path<String>,
    Query(c): Query<Choice>,
) -> R<LocalSetup> {
    own_space(&p, &space)?;
    let (acts_as, be, model) = actor(&app.core, &p, c.backend, c.model).await?;
    let first = app.gateway.model(&be, &acts_as, &model).map_err(bad)?;
    let is_team = is_team(&app.core).await?;
    let mut models = vec![first.clone()];
    for b in app.core.spaces.every::<Backend>(DEPLOYMENT, None).await? {
        if !b.serves_person(&p.id, is_team) {
            continue;
        }
        for m in &b.models {
            if b.id == be.id && *m == model {
                continue;
            }
            // A model that is not set up completely does not stop the others.
            models.extend(app.gateway.model(&b, &acts_as, m).ok());
        }
    }
    let mut tools = app.tools.list.clone();
    let mut rules = format!("{RULES}{}", app.tools.rules);
    if c.helpers
        && let Some(mut more) = app.helpers.offer(&acts_as).await?
    {
        if !c.subagents {
            more = more.with_old_names();
        }
        tools.extend(more.list);
        rules += &more.rules;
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
        company: app.core.company(),
        ether: Some(app.core.version.into()),
    }))
}

/// Starts a local session, or continues the one with the same key: a thread
/// in the person's own space.
#[utoipa::path(post, path = "/s/{space}/local", tag = "threads",
    params(("space" = String, Path)), request_body = LocalStart,
    responses((status = 200, body = LocalStarted)))]
async fn start(
    State(app): S,
    p: Me,
    Path(space): Path<String>,
    Json(b): Json<LocalStart>,
) -> R<LocalStarted> {
    own_space(&p, &space)?;
    if b.key.is_empty() || b.key.len() > 100 {
        return Err(bad("a session needs a key of at most 100 characters"));
    }
    let id = thread_of(&p.id, &b.key);
    let _one = app.one.of(&id).lock().await;
    let old = app.core.spaces.get::<Thread>(&space, &id).await?;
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
    let title = match ether_data::util::title_of(&b.text) {
        t if t.trim().is_empty() => "Local session".into(),
        t => t,
    };
    let draft = draft(&p, id.clone(), title, local.clone());
    let (acts_as, be, model) = actor(&app.core, &p, b.backend, b.model).await?;
    let run = match old.as_ref().and_then(|t| t.run.as_ref()) {
        Some(r) => app.core.spaces.get::<Run>(&space, r).await?,
        None => None,
    };
    let run_id = match run {
        // The model can be another one than last time.
        Some(r) => {
            let patch = json!({"backend": be.id, "model": model, "updated": now_ms()});
            app.core.spaces.patch::<Run>(&space, &r.id, patch).await?;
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
                    draft.worker.clone(),
                    be.id.clone(),
                    model,
                    now,
                )
            };
            app.core.spaces.put(&space, &run).await?;
            run.id
        }
    };
    app.close_token(&id).await;
    match old {
        Some(_) => {
            let patch = json!({"local": local, "run": run_id, "updated": now_ms()});
            app.core.spaces.patch::<Thread>(&space, &id, patch).await?;
        }
        None => {
            let mut t = draft;
            t.run = Some(run_id);
            app.core.spaces.put(&space, &t).await?;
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
    p: Me,
    Path((space, id)): Path<(String, String)>,
    Json(b): Json<LocalEvents>,
) -> R<Value> {
    let (thread, _) = mine(&app.core, &p, &space, &id, b.conn).await?;
    if b.messages.len() > MAX_MESSAGES {
        return Err(bad(format!("at most {MAX_MESSAGES} messages at a time")));
    }
    let mut updated = thread.updated;
    for m in b.messages {
        let key = key_id("msg", &[&id, &m.id]);
        let old = app.core.spaces.get::<Message>(&space, &key).await?;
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
        app.core.spaces.put(&space, &m).await?;
    }
    // A second terminal can have started meanwhile.
    let _one = app.one.of(&id).lock().await;
    let (_, mut local) = mine(&app.core, &p, &space, &id, b.conn).await?;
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
    cmds.extend(notices.iter().map(ether_data::model::put_cmd));
    let effects = Vec::new();
    app.core
        .spaces
        .write(&space, Cmd::Batch { cmds, effects })
        .await?;
    if let Some(r) = &thread.run {
        app.book(&space, &id, r).await?;
    }
    if b.closed {
        app.boxes.lock().expect("lock").remove(&id);
        app.close_token(&id).await;
        // If this node stops now, the tick of the leader does it.
        if let Some(r) = &thread.run
            && let Some(r) = app.core.spaces.get::<Run>(&space, r).await?
        {
            app.helpers.ended(&r).await?;
        }
    }
    Ok(Json(json!({})))
}

/// One change of a `local` record at a time. The sessions share a few locks,
/// so that one with a slow save does not hold up all others.
pub struct OneAtATime([tokio::sync::Mutex<()>; 64]);

impl Default for OneAtATime {
    fn default() -> Self {
        OneAtATime([const { tokio::sync::Mutex::const_new(()) }; 64])
    }
}

impl OneAtATime {
    /// The lock of the session `thread`.
    pub fn of(&self, thread: &str) -> &tokio::sync::Mutex<()> {
        let mut h = DefaultHasher::new();
        thread.hash(&mut h);
        &self.0[(h.finish() % self.0.len() as u64) as usize]
    }
}

// ---- The agent's session ----

/// A session to resume, also on another computer.
#[utoipa::path(get, path = "/s/{space}/local/{id}", tag = "threads",
    params(("space" = String, Path), ("id" = String, Path)),
    responses((status = 200, body = LocalSaved)))]
async fn saved(State(app): S, p: Me, Path((space, id)): Path<(String, String)>) -> R<LocalSaved> {
    let (thread, local) = session(&app.core, &p, &space, &id).await?;
    let state = match &thread.run {
        Some(r) => {
            let q = ether_data::model::Query::Get {
                kind: "runstate".into(),
                id: r.clone(),
            };
            app.core.spaces.query(&space, q).await?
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
    p: Me,
    Path((space, id, conn)): Path<(String, String, u64)>,
    body: Bytes,
) -> R<Value> {
    use std::io::Read;
    let (thread, _) = mine(&app.core, &p, &space, &id, conn).await?;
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
    app.core.spaces.write(&space, put).await?;
    Ok(Json(json!({})))
}
