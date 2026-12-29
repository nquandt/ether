//! The API routes of the tools: the cards, the comments of a work item and
//! the log of a run's tool calls. All of them need a signed-in person; a run
//! has no session, so it reaches none of them.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, Query, State};
use serde::Deserialize;
use utoipa::{IntoParams, ToSchema};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use super::access::Actor;
use super::{No, act, cards};
use crate::api::*;
use crate::app::App;
use ether_api::setup::ApiError;
use ether_core::facts::Core;
use ether_data::tool_types::*;
use ether_data::types::{Run, Thread, WorkItem};
use ether_data::util::new_id;
use ether_http::{Fail, Me, R, bad, forbidden, not_found, writable};

pub fn routes() -> OpenApiRouter<Arc<App>> {
    OpenApiRouter::new()
        .routes(routes!(list_cards))
        .routes(routes!(answer_card))
        .routes(routes!(hand_over_chat))
        .routes(routes!(comments, add_comment))
        .routes(routes!(tool_calls))
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct CardFilter {
    /// The cards of this thread, whatever their state. Else the cards that
    /// wait for you.
    pub thread: Option<String>,
}

/// The writes of your Assistant that need your approval: each with the exact
/// input in words.
#[utoipa::path(get, path = "/cards", tag = "cards", params(CardFilter),
    responses((status = 200, body = Vec<ToolCard>)))]
async fn list_cards(State(app): S, p: Me, Query(f): Query<CardFilter>) -> R<Vec<ToolCard>> {
    let list = app.spaces.list::<ToolCard>(&p.space, f.thread.as_deref());
    let mut list = match list.await {
        Ok(l) => l,
        // The person's own space can be paused while the team space is on.
        Err(ether_core::spaces::SpaceError::Unavailable(_)) if f.thread.is_none() => Vec::new(),
        Err(e) => return Err(e.into()),
    };
    list.retain(|c| c.person == p.id);
    if f.thread.is_none() {
        list.retain(|c| matches!(c.state, CardState::Waiting | CardState::Failed));
    }
    Ok(Json(list))
}

#[derive(Deserialize, ToSchema)]
pub struct CardAnswer {
    /// true: do it. false: decline it.
    pub approve: bool,
}

/// Approves or declines a card. Only its person can, with their own sign-in.
/// Approve does the write at once, with the rights that you have now. If it
/// does not work, the state of the card is `failed`, and you can approve it
/// again: nothing is made twice.
#[utoipa::path(post, path = "/cards/{id}", tag = "cards", params(("id" = String, Path)),
    request_body = CardAnswer,
    responses((status = 200, body = ToolCard), (status = 400, body = ApiError), (status = 404, body = ApiError)))]
async fn answer_card(
    State(app): S,
    p: Me,
    Path(id): Path<String>,
    Json(b): Json<CardAnswer>,
) -> R<ToolCard> {
    Ok(Json(cards::decide(&app, &p, &id, b.approve).await?))
}

#[derive(Deserialize, ToSchema)]
pub struct ChatHandover {
    /// The ID of the project whose agent takes the work.
    pub project: String,
}

/// Prepares a thread with the agent of a project that starts with the text of
/// this quick chat. The answer is a card with the exact text: nothing starts
/// until you approve it (`POST /cards/{id}`).
#[utoipa::path(post, path = "/quick/{id}/handover", tag = "cards", params(("id" = String, Path)),
    request_body = ChatHandover,
    responses((status = 200, body = ToolCard), (status = 400, body = ApiError), (status = 404, body = ApiError)))]
async fn hand_over_chat(
    State(app): S,
    p: Me,
    Path(id): Path<String>,
    Json(b): Json<ChatHandover>,
) -> R<ToolCard> {
    let chat = app.spaces.get::<Thread>(&p.space, &id).await?;
    let chat = chat
        .filter(|t| t.quick)
        .ok_or_else(|| not_found("quick chat"))?;
    let (_, pr) = readable_project(&app, &p, &b.project).await?;
    writable(&pr)?;
    Ok(Json(cards::from_chat(&app, &p, &chat, &pr).await?))
}

pub(crate) async fn readable_item(
    app: &Core,
    p: &ether_data::types::Person,
    id: &str,
) -> Result<(String, WorkItem), Fail> {
    let t = team(app).await?;
    let item = app.spaces.get::<WorkItem>(&t, id).await?;
    let item = item.ok_or_else(|| not_found("work item"))?;
    may_read(app, p, Some(&item.project)).await?;
    Ok((t, item))
}

/// The comments of a work item, the oldest first.
#[utoipa::path(get, path = "/work/{id}/comments", tag = "work", params(("id" = String, Path)),
    responses((status = 200, body = Vec<WorkComment>), (status = 404, body = ApiError)))]
async fn comments(State(app): S, p: Me, Path(id): Path<String>) -> R<Vec<WorkComment>> {
    let (t, item) = readable_item(&app, &p, &id).await?;
    Ok(Json(
        app.spaces.list::<WorkComment>(&t, Some(&item.id)).await?,
    ))
}

#[derive(Deserialize, ToSchema)]
pub struct NewComment {
    pub body: String,
}

/// Adds a comment to a work item.
#[utoipa::path(post, path = "/work/{id}/comments", tag = "work", params(("id" = String, Path)),
    request_body = NewComment,
    responses((status = 200, body = WorkComment), (status = 400, body = ApiError), (status = 404, body = ApiError)))]
async fn add_comment(
    State(app): S,
    p: Me,
    Path(id): Path<String>,
    Json(b): Json<NewComment>,
) -> R<WorkComment> {
    let (t, item) = readable_item(&app, &p, &id).await?;
    let (_, pr) = readable_project(&app, &p, &item.project).await?;
    writable(&pr)?;
    let made = act::comment(
        &app,
        &t,
        &item,
        &Actor::Person(p.into_person()),
        &b.body,
        new_id("wc"),
    )
    .await;
    match made {
        Ok(c) => Ok(Json(c)),
        Err(No::Error(w)) => Err(ether_core::spaces::SpaceError::Unavailable(w).into()),
        Err(No::Refused(w)) => Err(bad(w)),
        Err(No::Unknown) => Err(not_found("work item")),
    }
}

/// The calls that a run made to the Ether tools: who, which tool and version,
/// a SHA-256 of the input, how it ended and when, the newest first (at most
/// 500). Never the input itself.
#[utoipa::path(get, path = "/s/{space}/runs/{id}/tool-calls", tag = "threads",
    params(("space" = String, Path), ("id" = String, Path)),
    responses((status = 200, body = Vec<ToolCall>), (status = 403, body = ApiError), (status = 404, body = ApiError)))]
async fn tool_calls(
    State(app): S,
    p: Me,
    Path((space, id)): Path<(String, String)>,
) -> R<Vec<ToolCall>> {
    let t = team(&app).await?;
    if !app.can_see(&p, &space, &t) {
        return Err(forbidden("this space is private"));
    }
    let run = app.spaces.get::<Run>(&space, &id).await?;
    let run = run.ok_or_else(|| not_found("run"))?;
    may_read(&app, &p, run.project.as_deref()).await?;
    let q = ether_data::model::Query::List {
        kind: "toolcall".into(),
        parent: Some(id),
        after: None,
        limit: Some(500),
        desc: true,
    };
    let mut calls = app.spaces.list_q::<ToolCall>(&space, q).await?;
    // The answer of a write is for the run.
    calls.iter_mut().for_each(|c| c.answer = None);
    Ok(Json(calls))
}
