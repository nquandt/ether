//! The Inbox: what waits for a person, and what an answer does.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, State};
use serde::Deserialize;
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use crate::{S, Threads};
use ether_core::spaces::SpaceError;
use ether_data::model::{Cmd, Obj, Query};
use ether_data::types::*;
use ether_data::util::now_ms;
use ether_http::projects::{in_inbox, may_read, team, writable_thread};
use ether_http::{Me, R, forbidden, not_found};

pub fn routes() -> OpenApiRouter<Arc<Threads>> {
    OpenApiRouter::new()
        .routes(routes!(inbox))
        .routes(routes!(answer_inbox))
}

#[utoipa::path(get, path = "/inbox", tag = "inbox", responses((status = 200, body = Vec<InboxItem>)))]
async fn inbox(State(app): S, p: Me) -> R<Vec<InboxItem>> {
    let t = team(&app).await?;
    let projects = app.spaces.every::<Project>(&t, None).await?;
    let mut out = Vec::new();
    for space in app.spaces_of(&p).await? {
        let q = Query::List {
            kind: InboxItem::KIND.into(),
            parent: None,
            after: None,
            after_id: None,
            limit: Some(200),
            desc: true,
        };
        match app.spaces.first_q::<InboxItem>(&space, q).await {
            Ok(list) => out.extend(list),
            Err(SpaceError::Unavailable(_)) if space == p.space => {}
            Err(e) => return Err(e.into()),
        }
    }
    out.retain(|i| in_inbox(i, &p, &projects));
    out.sort_by_key(|t| std::cmp::Reverse(t.created));
    Ok(Json(out))
}

#[derive(Deserialize, ToSchema)]
pub struct InboxAnswer {
    /// An answer to a question, or an option of the item. None dismisses it.
    pub answer: Option<String>,
    /// Snooze until this time (ms) instead.
    pub snooze_until: Option<u64>,
}

#[utoipa::path(post, path = "/s/{space}/inbox/{id}", tag = "inbox",
    params(("space" = String, Path), ("id" = String, Path)), request_body = InboxAnswer,
    responses((status = 200, body = InboxItem)))]
async fn answer_inbox(
    State(app): S,
    p: Me,
    Path((space, id)): Path<(String, String)>,
    Json(b): Json<InboxAnswer>,
) -> R<InboxItem> {
    let t = team(&app).await?;
    if !app.can_see(&p, &space, &t) {
        return Err(forbidden("this space is private"));
    }
    let mut item = app
        .spaces
        .get::<InboxItem>(&space, &id)
        .await?
        .filter(|i| i.person.as_ref().is_none_or(|x| *x == p.id))
        .ok_or_else(|| not_found("inbox item"))?;
    may_read(&app, &p, item.project.as_deref()).await?;
    if item.resolved.is_some() {
        // Answered before (another device, a second click): once is enough.
        return Ok(Json(item));
    }
    if b.answer.is_some() {
        writable_thread(&app, item.project.as_deref()).await?;
    }
    if let Some(until) = b.snooze_until {
        item.snoozed_until = Some(until);
    } else {
        if item.kind == InboxKind::Join {
            ether_work::join::answered(&app, &item, b.answer.as_deref()).await?;
        }
        item.answer = b.answer.clone();
        item.resolved = Some(now_ms());
        if let (Some(run), Some(a)) = (&item.run, &b.answer) {
            match item.kind {
                InboxKind::Question => {
                    if let Some(th) = &item.thread {
                        app.add_message(&space, th, AuthorKind::Person, &p.id, &p.name, a, None)
                            .await?;
                    }
                    ether_runs::answer(&app, &space, run, a).await?;
                }
                InboxKind::Failed
                    if a == ether_data::failure::RETRY
                        || a.starts_with(ether_data::failure::RETRY_WITH) =>
                {
                    let more = a != ether_data::failure::RETRY;
                    ether_runs::retry(&app, &p, &space, run, more).await?;
                }
                _ => {}
            }
        }
        if let (InboxKind::Problem, Some(key), Some("Retry")) =
            (item.kind, &item.effect, b.answer.as_deref())
        {
            retry(&app, &space, key).await?;
        }
    }
    app.spaces.put(&space, &item).await?;
    Ok(Json(item))
}

/// Retry from the Inbox: the effect is due again at once.
async fn retry(app: &Threads, space: &str, key: &str) -> Result<(), SpaceError> {
    app.spaces
        .write(
            space,
            Cmd::OutboxRetry {
                key: key.into(),
                now: app.now(),
            },
        )
        .await?;
    app.wake_outbox.notify_one();
    Ok(())
}
