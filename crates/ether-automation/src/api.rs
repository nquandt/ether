//! The routes of the schedules, the triggers and the items from outside.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use ether_api::setup::ApiError;
use ether_core::Core;
use ether_data::model::Cmd;
use ether_data::types::*;
use ether_data::util::{new_id, now_ms};
use ether_http::projects::{member_project, readable_project};
use ether_http::{Fail, Me, R, bad, not_found};
use serde::Deserialize;
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use crate::triggers::{MIN_EVERY_MS, assigned};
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
    Ok(Json(app.spaces.list::<Schedule>(&t, Some(&id)).await?))
}

#[derive(Deserialize, ToSchema)]
pub struct NewSchedule {
    pub name: String,
    /// The first message of each run's thread.
    pub task: String,
    /// The time between two runs, in minutes (at least 1).
    pub every_minutes: u64,
    /// The first time, in ms. Default: one interval from now.
    pub first: Option<u64>,
    /// Default: run once.
    pub missed: Option<MissedRun>,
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

/// Makes the schedule with the ID `sid`, once.
pub async fn make_schedule(
    app: &Core,
    p: &Person,
    id: &str,
    b: NewSchedule,
    sid: String,
) -> Result<Schedule, Fail> {
    let (t, pr) = member_project(app, p, id).await?;
    if let Some(made) = app.spaces.get::<Schedule>(&t, &sid).await? {
        return Ok(made);
    }
    let every_ms = b.every_minutes.saturating_mul(60_000);
    if every_ms < MIN_EVERY_MS {
        return Err(bad("a schedule runs at most once a minute"));
    }
    if b.task.trim().is_empty() || b.name.trim().is_empty() {
        return Err(bad("give the schedule a name and a task"));
    }
    let now = now_ms();
    let s = Schedule {
        id: sid,
        space: t.clone(),
        project: pr.id,
        name: b.name.trim().into(),
        task: b.task.trim().into(),
        every_ms,
        next: b.first.unwrap_or(now + every_ms),
        missed: b.missed.unwrap_or_default(),
        created_by: p.id.clone(),
        last_run: None,
        created: now,
    };
    app.spaces.insert(&t, &s).await?;
    Ok(s)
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
    Ok(Json(app.spaces.list::<Trigger>(&t, Some(&id)).await?))
}

#[derive(Deserialize, ToSchema)]
pub struct NewTrigger {
    pub name: String,
    pub on: EventKind,
    /// The first message of each run's thread; the event follows it.
    pub task: String,
    /// Default: deliver late.
    pub late: Option<LateEvent>,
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

/// Makes the trigger with the ID `tid`, once.
pub async fn make_trigger(
    app: &Core,
    p: &Person,
    id: &str,
    b: NewTrigger,
    tid: String,
) -> Result<Trigger, Fail> {
    let (t, pr) = member_project(app, p, id).await?;
    if let Some(made) = app.spaces.get::<Trigger>(&t, &tid).await? {
        return Ok(made);
    }
    if b.task.trim().is_empty() || b.name.trim().is_empty() {
        return Err(bad("give the trigger a name and a task"));
    }
    let agents = app.spaces.list::<Agent>(&t, None).await?;
    if !assigned(&pr, &agents) {
        return Err(bad(format!(
            "the agent is not assigned to project {}: an owner adds the project on the agent's page",
            pr.name
        )));
    }
    let tr = Trigger {
        id: tid,
        space: t.clone(),
        project: pr.id,
        name: b.name.trim().into(),
        on: b.on,
        task: b.task.trim().into(),
        late: b.late.unwrap_or_default(),
        created_by: p.id.clone(),
        created: now_ms(),
    };
    app.spaces.insert(&t, &tr).await?;
    Ok(tr)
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
    let mut list = app.spaces.list::<OutsideItem>(&t, Some(&id)).await?;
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
        let triggers = app.spaces.list::<Trigger>(&t, Some(&pr.id)).await?;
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
    let held = app.spaces.list::<OutsideItem>(&t, Some(&pr.id)).await?;
    outside::sync_line(&app, &pr, &held, now_ms()).await?;
    Ok(Json(item))
}
