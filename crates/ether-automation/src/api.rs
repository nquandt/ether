//! The routes of the schedules, the triggers and the items from outside.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use ether_api::setup::ApiError;
use ether_data::model::Cmd;
use ether_data::types::*;
use ether_data::util::{new_id, now_ms};
use ether_http::projects::{member_project, readable_project};
use ether_http::{Fail, Me, R, bad, not_found};
use ether_work::{NewSchedule, NewTrigger, make_schedule, make_trigger};
use serde::Deserialize;
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use crate::{Automation, outside};

type S = State<Arc<Automation>>;

pub(crate) fn routes() -> OpenApiRouter<Arc<Automation>> {
    OpenApiRouter::new()
        .routes(routes!(schedules, add_schedule))
        .routes(routes!(delete_schedule))
        .routes(routes!(triggers, add_trigger))
        .routes(routes!(outside_items))
        .routes(routes!(answer_outside))
        .routes(routes!(delete_trigger))
}

#[utoipa::path(get, path = "/projects/{id}/schedules", tag = "projects", params(("id" = String, Path)),
    responses((status = 200, body = Vec<Schedule>), (status = 403, body = ApiError)))]
async fn schedules(State(app): S, p: Me, Path(id): Path<String>) -> R<Vec<Schedule>> {
    let (t, _) = readable_project(&app, &p, &id).await?;
    Ok(Json(app.spaces.every::<Schedule>(&t, Some(&id)).await?))
}

/// Adds a schedule. Its runs start as the person who adds it, so only a
/// member of the project can.
#[utoipa::path(post, path = "/projects/{id}/schedules", tag = "projects", params(("id" = String, Path)),
    request_body = NewSchedule, responses((status = 200, body = Schedule), (status = 400, body = ApiError)))]
async fn add_schedule(
    State(app): S,
    p: Me,
    Path(id): Path<String>,
    Json(b): Json<NewSchedule>,
) -> R<Schedule> {
    Ok(Json(make_schedule(&app, &p, &id, b, new_id("sch")).await?))
}

#[utoipa::path(delete, path = "/projects/{id}/schedules/{sid}", tag = "projects",
    params(("id" = String, Path), ("sid" = String, Path)), responses((status = 204)))]
async fn delete_schedule(
    State(app): S,
    p: Me,
    Path((id, sid)): Path<(String, String)>,
) -> Result<StatusCode, Fail> {
    let (t, _) = member_project(&app, &p, &id).await?;
    app.spaces
        .get::<Schedule>(&t, &sid)
        .await?
        .filter(|s| s.project == id)
        .ok_or_else(|| not_found("schedule"))?;
    app.spaces
        .write(
            &t,
            Cmd::Delete {
                kind: "schedule".into(),
                id: sid,
            },
        )
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(get, path = "/projects/{id}/triggers", tag = "projects", params(("id" = String, Path)),
    responses((status = 200, body = Vec<Trigger>), (status = 403, body = ApiError)))]
async fn triggers(State(app): S, p: Me, Path(id): Path<String>) -> R<Vec<Trigger>> {
    let (t, _) = readable_project(&app, &p, &id).await?;
    Ok(Json(app.spaces.every::<Trigger>(&t, Some(&id)).await?))
}

/// Adds an event trigger. Events from before it are not delivered.
#[utoipa::path(post, path = "/projects/{id}/triggers", tag = "projects", params(("id" = String, Path)),
    request_body = NewTrigger, responses((status = 200, body = Trigger), (status = 400, body = ApiError)))]
async fn add_trigger(
    State(app): S,
    p: Me,
    Path(id): Path<String>,
    Json(b): Json<NewTrigger>,
) -> R<Trigger> {
    Ok(Json(make_trigger(&app, &p, &id, b, new_id("trg")).await?))
}

#[utoipa::path(delete, path = "/projects/{id}/triggers/{tid}", tag = "projects",
    params(("id" = String, Path), ("tid" = String, Path)), responses((status = 204)))]
async fn delete_trigger(
    State(app): S,
    p: Me,
    Path((id, tid)): Path<(String, String)>,
) -> Result<StatusCode, Fail> {
    let (t, _) = member_project(&app, &p, &id).await?;
    app.spaces
        .get::<Trigger>(&t, &tid)
        .await?
        .filter(|x| x.project == id)
        .ok_or_else(|| not_found("trigger"))?;
    app.spaces
        .write(
            &t,
            Cmd::Delete {
                kind: "trigger".into(),
                id: tid,
            },
        )
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// The new issues, work items and PRs from authors who are not trusted:
/// those that wait, newest first.
#[utoipa::path(get, path = "/projects/{id}/outside", tag = "projects", params(("id" = String, Path)),
    responses((status = 200, body = Vec<OutsideItem>), (status = 403, body = ApiError)))]
async fn outside_items(State(app): S, p: Me, Path(id): Path<String>) -> R<Vec<OutsideItem>> {
    let (t, _) = readable_project(&app, &p, &id).await?;
    let mut list = app.spaces.every::<OutsideItem>(&t, Some(&id)).await?;
    list.retain(|i| i.resolved.is_none());
    list.sort_by_key(|i| std::cmp::Reverse(i.at));
    Ok(Json(list))
}

#[derive(Deserialize, ToSchema)]
pub struct OutsideAnswer {
    /// Start a run for each trigger of its kind, as the signed-in person;
    /// false dismisses the item.
    pub start: bool,
}

/// Starts a run for an item from outside by hand, or dismisses it. The agent
/// gets its text marked as data from outside.
#[utoipa::path(post, path = "/projects/{id}/outside/{oid}", tag = "projects",
    params(("id" = String, Path), ("oid" = String, Path)), request_body = OutsideAnswer,
    responses((status = 200, body = OutsideItem), (status = 400, body = ApiError), (status = 403, body = ApiError)))]
async fn answer_outside(
    State(app): S,
    p: Me,
    Path((id, oid)): Path<(String, String)>,
    Json(b): Json<OutsideAnswer>,
) -> R<OutsideItem> {
    let (t, pr) = member_project(&app, &p, &id).await?;
    let mut item = app
        .spaces
        .get::<OutsideItem>(&t, &oid)
        .await?
        .filter(|i| i.project == pr.id)
        .ok_or_else(|| not_found("item"))?;
    if item.resolved.is_some() {
        return Ok(Json(item));
    }
    if b.start {
        let triggers = app.spaces.every::<Trigger>(&t, Some(&pr.id)).await?;
        if !triggers.iter().any(|x| x.on == item.on) {
            return Err(bad(
                "the project has no trigger for this kind of event: add one first",
            ));
        }
        item.threads = outside::start(&app, &pr, &item, &triggers, &p).await?;
    }
    item.resolved = Some(now_ms());
    // Its text is not needed any more; the row stays, so it does not come
    // back.
    item.body = String::new();
    app.spaces.put(&t, &item).await?;
    let held = app.spaces.every::<OutsideItem>(&t, Some(&pr.id)).await?;
    outside::sync_line(&app, &pr, &held, now_ms()).await?;
    Ok(Json(item))
}
