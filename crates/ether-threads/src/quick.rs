//! Quick chats: a short chat with the Assistant from any page of the web
//! client.
//!
//! A quick chat is a thread in the person's own space with `quick` set, so
//! its messages, runs and steps are those of any thread. It knows the page
//! that the person asked from (`context`). It is not in the thread lists,
//! and it closes 24 h after its last message: the leader of the space
//! deletes it, with its messages and runs, in its periodic work
//! ([`sweep`]). "Keep as thread" clears the flag and the expiry, and the
//! chat becomes a thread of the person's space.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, State};
use serde::Deserialize;
use serde_json::json;
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use crate::{S, Threads};
use ether_api::setup::ApiError;
use ether_core::Core;
use ether_core::spaces::{Res, SpaceError};
use ether_data::model::{Cmd, DEPLOYMENT, Obj};
use ether_data::tool_types::{ToolCall, ToolCard};
use ether_data::types::*;
use ether_data::util::new_id;
use ether_http::threads::{ThreadView, thread_view};
use ether_http::{Me, R, bad, not_found};

/// The page context is cut to this many characters.
pub const CONTEXT_MAX: usize = 200;

/// The quick chat is open at `now`.
pub fn is_open(t: &Thread, now: u64) -> bool {
    t.quick && t.expires.is_some_and(|e| e > now)
}

/// The quick chat closed at `now`: its time is up.
pub fn is_expired(t: &Thread, now: u64) -> bool {
    t.quick && t.expires.is_some_and(|e| e <= now)
}

/// The page context as the client sent it, on one line and cut to
/// [`CONTEXT_MAX`] characters; none when it is empty.
pub fn clean_context(s: Option<&str>) -> Option<String> {
    let line = s?.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.is_empty() {
        return None;
    }
    Some(line.chars().take(CONTEXT_MAX).collect())
}

/// The open quick chats in `space` at `now`, newest first.
pub async fn open_in(app: &Core, space: &str, now: u64) -> Res<Vec<Thread>> {
    let mut out: Vec<Thread> = app
        .spaces
        .every::<Thread>(space, Some(QUICK_PARENT))
        .await?
        .into_iter()
        .filter(|t| is_open(t, now))
        .collect();
    out.sort_by_key(|t| std::cmp::Reverse((t.updated, t.created)));
    Ok(out)
}

/// A run that still works or waits: its chat stays until it ends.
fn busy(r: &Run) -> bool {
    matches!(
        r.state,
        RunState::Queued | RunState::Running | RunState::NeedsInput | RunState::Paused
    )
}

/// Closes the quick chats whose time is up at `now`, in the personal spaces
/// that this node leads: deletes each with its messages, runs, steps and
/// Inbox items. A chat whose run still works stays until the run ends.
/// Returns the IDs of the closed chats.
pub async fn sweep(app: &Core, now: u64) -> Res<Vec<String>> {
    let mut closed = Vec::new();
    let people = match app.spaces.every::<Person>(DEPLOYMENT, None).await {
        Ok(p) => p,
        Err(SpaceError::Unavailable(_)) => return Ok(closed),
        Err(e) => return Err(e),
    };
    for p in people {
        let space = p.space;
        if !app.spaces.leads(&space) {
            continue;
        }
        let chats = app
            .spaces
            .every::<Thread>(&space, Some(QUICK_PARENT))
            .await?;
        let mut runs: Option<Vec<Run>> = None;
        for t in chats.into_iter().filter(|t| is_expired(t, now)) {
            // The runs of a quick chat are recent: the newest runs of the
            // space hold them.
            let all = match &runs {
                Some(r) => r,
                None => runs.insert(app.spaces.every::<Run>(&space, None).await?),
            };
            let mine: Vec<&Run> = all.iter().filter(|r| r.thread == t.id).collect();
            if mine.iter().any(|r| busy(r)) {
                continue;
            }
            close(app, &space, &t, &mine).await?;
            closed.push(t.id);
        }
    }
    Ok(closed)
}

async fn delete(app: &Core, space: &str, kind: &str, id: &str) -> Res<()> {
    app.spaces
        .write(
            space,
            Cmd::Delete {
                kind: kind.into(),
                id: id.into(),
            },
        )
        .await
        .map(|_| ())
}

async fn close(app: &Core, space: &str, t: &Thread, runs: &[&Run]) -> Res<()> {
    for event in app.spaces.every::<ThreadEvent>(space, Some(&t.id)).await? {
        delete(app, space, ThreadEvent::KIND, &event.id).await?;
    }
    for m in app.spaces.every::<Message>(space, Some(&t.id)).await? {
        delete(app, space, "message", &m.id).await?;
    }
    for c in app.spaces.every::<ToolCard>(space, Some(&t.id)).await? {
        delete(app, space, "toolcard", &c.id).await?;
    }
    for r in runs {
        for c in app.spaces.every::<ToolCall>(space, Some(&r.id)).await? {
            delete(app, space, "toolcall", &c.id).await?;
        }
        for s in app.spaces.every::<Step>(space, Some(&r.id)).await? {
            delete(app, space, "step", &s.id).await?;
        }
        delete(app, space, "runstate", &r.id).await?;
        delete(app, space, "diff", &r.id).await?;
        delete(app, space, "run", &r.id).await?;
    }
    for i in app.spaces.every::<InboxItem>(space, None).await? {
        if i.thread.as_deref() == Some(t.id.as_str()) {
            delete(app, space, "inbox", &i.id).await?;
        }
    }
    // Before the thread: if it fails, the next sweep tries again.
    ether_core::pieces::forget_saved(app, space, &t.id).await?;
    ether_core::pieces::forget(app, space, &t.id).await?;
    delete(app, space, "thread", &t.id).await
}

/// Keeps a quick chat as a thread: clears the flag and the expiry, so it is
/// in the thread lists and never closes by itself.
pub async fn keep(app: &Core, space: &str, id: &str) -> Res<()> {
    app.spaces
        .write(
            space,
            Cmd::Touch {
                kind: "thread".into(),
                id: id.into(),
                parent: None,
                patch: json!({"quick": false, "expires": null}),
            },
        )
        .await
        .map(|_| ())
}

// ---- The routes ----

pub fn routes() -> OpenApiRouter<Arc<Threads>> {
    OpenApiRouter::new()
        .routes(routes!(quick_chats, new_quick_chat))
        .routes(routes!(keep_quick_chat))
}

#[derive(Deserialize, ToSchema)]
pub struct NewQuickChat {
    pub text: String,
    /// The page that the person asks from, in words ("Billing · Work board
    /// · 29 items"). At most 200 characters are kept.
    pub context: Option<String>,
    /// A model backend; else the person's first one.
    pub backend: Option<String>,
    pub model: Option<String>,
    pub from: Option<String>,
}

/// The person's open quick chats, newest first. A quick chat is a thread of
/// the person's own space that closes 24 h after its last message.
#[utoipa::path(get, path = "/quick", tag = "threads",
    responses((status = 200, body = Vec<Thread>)))]
async fn quick_chats(State(app): S, p: Me) -> R<Vec<Thread>> {
    match open_in(&app, &p.space, app.now()).await {
        Ok(list) => Ok(Json(list)),
        // The personal space can be paused while the team space is on.
        Err(SpaceError::Unavailable(_)) => Ok(Json(Vec::new())),
        Err(e) => Err(e.into()),
    }
}

/// Starts a quick chat with the Assistant in the person's own space: a
/// thread with `quick` set and the page context, and a run.
#[utoipa::path(post, path = "/quick", tag = "threads", request_body = NewQuickChat,
    responses((status = 200, body = ThreadView)))]
async fn new_quick_chat(State(app): S, p: Me, Json(b): Json<NewQuickChat>) -> R<ThreadView> {
    let text = b.text.trim();
    if text.is_empty() {
        return Err(bad("write a question"));
    }
    let now = app.now();
    let space = p.space.clone();
    let thread = Thread {
        id: new_id("th"),
        space: space.clone(),
        project: None,
        repos: Vec::new(),
        title: ether_data::util::title_of(text),
        past_titles: Vec::new(),
        note: String::new(),
        tags: Vec::new(),
        agent_tags: Vec::new(),
        rejected_agent_tags: Vec::new(),
        links: Vec::new(),
        created_by: p.id.clone(),
        worker: String::new(),
        state: ThreadState::Idle,
        run: None,
        work_item: None,
        prs: Vec::new(),
        created: now,
        updated: now,
        source: None,
        quick: true,
        expires: Some(ether_core::facts::expires_after(now)),
        context: clean_context(b.context.as_deref()),
        agent: None,
        imported: None,
        local: None,
        from_chat: false,
        helper: None,
    };
    app.spaces.put(&space, &thread).await?;
    app.add_message(
        &space,
        &thread.id,
        AuthorKind::Person,
        &p.id,
        &p.name,
        text,
        b.from.clone(),
    )
    .await?;
    ether_runs::start_run(&app, &p, &space, &thread.id, b.backend, b.model).await?;
    Ok(Json(thread_view(&app, &p, &space, &thread.id).await?))
}

/// Keeps a quick chat as a thread of the person's space: it no longer
/// closes by itself, and it is in the thread lists. A thread that is not a
/// quick chat (any more) stays as it is.
#[utoipa::path(post, path = "/quick/{id}/keep", tag = "threads", params(("id" = String, Path)),
    responses((status = 200, body = ThreadView), (status = 404, body = ApiError)))]
async fn keep_quick_chat(State(app): S, p: Me, Path(id): Path<String>) -> R<ThreadView> {
    let space = p.space.clone();
    let t = app
        .spaces
        .get::<Thread>(&space, &id)
        .await?
        .ok_or_else(|| not_found("quick chat"))?;
    if t.quick {
        keep(&app, &space, &id).await?;
    }
    Ok(Json(thread_view(&app, &p, &space, &id).await?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ether_core::facts::{QUICK_LIFE_MS, expires_after};

    fn chat(quick: bool, expires: Option<u64>) -> Thread {
        Thread {
            id: "th-1".into(),
            space: "me-ana".into(),
            project: None,
            repos: Vec::new(),
            title: "What is stuck?".into(),
            past_titles: Vec::new(),
            note: String::new(),
            tags: Vec::new(),
            agent_tags: Vec::new(),
            rejected_agent_tags: Vec::new(),
            links: Vec::new(),
            created_by: "p-ana".into(),
            worker: "Assistant".into(),
            state: ThreadState::Idle,
            run: None,
            work_item: None,
            prs: Vec::new(),
            created: 1000,
            updated: 1000,
            source: None,
            quick,
            expires,
            context: Some("Billing · Work board · 29 items".into()),
            agent: None,
            imported: None,
            local: None,
            from_chat: false,
            helper: None,
        }
    }

    #[test]
    fn a_quick_chat_is_open_until_its_expiry() {
        let t = chat(true, Some(expires_after(1000)));
        assert_eq!(t.expires, Some(1000 + 24 * 3600 * 1000));
        assert!(is_open(&t, 1000));
        assert!(is_open(&t, 1000 + QUICK_LIFE_MS - 1));
        assert!(!is_open(&t, 1000 + QUICK_LIFE_MS));
        assert!(is_expired(&t, 1000 + QUICK_LIFE_MS));
        assert!(!is_expired(&t, 1000 + QUICK_LIFE_MS - 1));
    }

    #[test]
    fn a_kept_thread_never_expires() {
        // After "Keep as thread" the flag is off; a stale expiry does nothing.
        let t = chat(false, Some(5));
        assert!(!is_open(&t, 0));
        assert!(!is_expired(&t, u64::MAX));
        assert_eq!(ether_data::model::Obj::parent(&t), None);
        assert_eq!(
            ether_data::model::Obj::parent(&chat(true, None)),
            Some(QUICK_PARENT)
        );
    }

    #[test]
    fn the_context_is_one_short_line() {
        assert_eq!(clean_context(None), None);
        assert_eq!(clean_context(Some("  \n ")), None);
        assert_eq!(
            clean_context(Some(" Billing ·\n Work  board ")).as_deref(),
            Some("Billing · Work board")
        );
        let long = "x".repeat(500);
        assert_eq!(clean_context(Some(&long)).unwrap().len(), CONTEXT_MAX);
    }
}
