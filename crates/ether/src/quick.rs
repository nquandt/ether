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

use serde_json::json;

use crate::app::App;
use crate::model::{Cmd, DEPLOYMENT, Query};
use crate::spaces::{Res, SpaceError};
use crate::tools::types::{ToolCall, ToolCard};
use crate::types::*;

/// A quick chat closes this long after its last message.
pub const QUICK_LIFE_MS: u64 = 24 * 3600 * 1000;

/// The page context is cut to this many characters.
pub const CONTEXT_MAX: usize = 200;

/// When a quick chat whose last message is at `now` closes.
pub fn expires_after(now: u64) -> u64 {
    now + QUICK_LIFE_MS
}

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

/// The rules for the Assistant in a quick chat, for the system prompt.
pub fn rules(t: &Thread) -> Option<String> {
    if !t.quick {
        return None;
    }
    let mut s = String::from(
        "\nThis is a quick chat: the person asked from a page of Ether and wants a short answer.\n\
         - Answer in a few sentences. Name work items by their key (`BIL-212`), so Ether can show them as cards.\n\
         - Read only: change no files. When the answer needs a change in code, say so: the person can keep the chat as a thread or start one.\n",
    );
    if let Some(c) = &t.context {
        s.push_str(&format!("- The page: {c}\n"));
    }
    Some(s)
}

/// The open quick chats in `space` at `now`, newest first.
pub async fn open_in(app: &App, space: &str, now: u64) -> Res<Vec<Thread>> {
    let mut out: Vec<Thread> = app
        .spaces
        .list::<Thread>(space, Some(QUICK_PARENT))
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
pub async fn sweep(app: &App, now: u64) -> Res<Vec<String>> {
    let mut closed = Vec::new();
    let people = match app.spaces.list::<Person>(DEPLOYMENT, None).await {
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
            .list::<Thread>(&space, Some(QUICK_PARENT))
            .await?;
        let mut runs: Option<Vec<Run>> = None;
        for t in chats.into_iter().filter(|t| is_expired(t, now)) {
            // The runs of a quick chat are recent: the newest runs of the
            // space hold them.
            let all = match &runs {
                Some(r) => r,
                None => runs.insert(app.spaces.list_q::<Run>(&space, newest_runs()).await?),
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

fn newest_runs() -> Query {
    Query::List {
        kind: "run".into(),
        parent: None,
        after: None,
        limit: Some(1000),
        desc: true,
    }
}

async fn delete(app: &App, space: &str, kind: &str, id: &str) -> Res<()> {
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

async fn close(app: &App, space: &str, t: &Thread, runs: &[&Run]) -> Res<()> {
    for m in app.spaces.list::<Message>(space, Some(&t.id)).await? {
        delete(app, space, "message", &m.id).await?;
    }
    for c in app.spaces.list::<ToolCard>(space, Some(&t.id)).await? {
        delete(app, space, "toolcard", &c.id).await?;
    }
    for r in runs {
        for c in app.spaces.list::<ToolCall>(space, Some(&r.id)).await? {
            delete(app, space, "toolcall", &c.id).await?;
        }
        for s in app.spaces.list::<Step>(space, Some(&r.id)).await? {
            delete(app, space, "step", &s.id).await?;
        }
        delete(app, space, "runstate", &r.id).await?;
        delete(app, space, "diff", &r.id).await?;
        delete(app, space, "run", &r.id).await?;
    }
    for i in app.spaces.list::<InboxItem>(space, None).await? {
        if i.thread.as_deref() == Some(t.id.as_str()) {
            delete(app, space, "inbox", &i.id).await?;
        }
    }
    // Before the thread: if it fails, the next sweep tries again.
    crate::files::forget(app, space, &t.id).await?;
    crate::step_files::forget(app, space, &t.id).await?;
    delete(app, space, "thread", &t.id).await
}

/// Keeps a quick chat as a thread: clears the flag and the expiry, so it is
/// in the thread lists and never closes by itself.
pub async fn keep(app: &App, space: &str, id: &str) -> Res<()> {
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

#[cfg(test)]
mod tests {
    use super::*;

    fn chat(quick: bool, expires: Option<u64>) -> Thread {
        Thread {
            id: "th-1".into(),
            space: "me-ana".into(),
            project: None,
            repos: Vec::new(),
            title: "What is stuck?".into(),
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
        assert_eq!(crate::model::Obj::parent(&t), None);
        assert_eq!(
            crate::model::Obj::parent(&chat(true, None)),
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

    #[test]
    fn the_rules_name_the_page_and_read_only() {
        let r = rules(&chat(true, Some(1))).unwrap();
        assert!(r.contains("Read only"), "{r}");
        assert!(
            r.contains("The page: Billing · Work board · 29 items"),
            "{r}"
        );
        assert_eq!(rules(&chat(false, None)), None);
    }
}
