//! The work items: the list, a new one, its start and its changes.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, Query as Q, State};
use serde::Deserialize;
use utoipa::{IntoParams, ToSchema};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use crate::progress::{self, ListedItem};
use crate::{S, Threads};
use ether_api::setup::ApiError;
use ether_core::Core;
use ether_core::work;
use ether_data::types::*;
use ether_data::util::{new_id, now_ms};
use ether_http::projects::{may_read, readable_ids, readable_project, team, writable_thread};
use ether_http::threads::{ThreadView, thread_view};
use ether_http::{ChangedError, Fail, Me, R, bad, not_found, save_edit};
use ether_work::{ItemText, make_item};

pub fn routes() -> OpenApiRouter<Arc<Threads>> {
    OpenApiRouter::new()
        .routes(routes!(work, add_work))
        .routes(routes!(start_work))
        .routes(routes!(patch_work))
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct WorkFilter {
    pub project: Option<String>,
}

/// The work items of the projects that the signed-in person may read.
#[utoipa::path(get, path = "/work", tag = "work", params(WorkFilter),
    responses((status = 200, body = Vec<ListedItem>)))]
async fn work(State(app): S, p: Me, Q(f): Q<WorkFilter>) -> R<Vec<ListedItem>> {
    let t = team(&app).await?;
    let ids = readable_ids(&app, &p).await?;
    let mut items = app
        .spaces
        .every::<WorkItem>(&t, f.project.as_deref())
        .await?;
    items.retain(|i| ids.contains(&i.project));
    items.reverse();
    Ok(Json(progress::of_items(&app, &t, items).await?))
}

#[derive(Deserialize, ToSchema)]
pub struct NewWorkItem {
    pub project: String,
    pub title: String,
    pub body: Option<String>,
    /// Start a run for it at once.
    #[serde(default)]
    pub start: bool,
    /// An agent that may work in the project, or a person who may read it.
    pub assignee: Option<Assignee>,
}

#[utoipa::path(post, path = "/work", tag = "work", request_body = NewWorkItem,
    responses((status = 200, body = WorkItem)))]
async fn add_work(State(app): S, p: Me, Json(b): Json<NewWorkItem>) -> R<WorkItem> {
    let (t, pr) = readable_project(&app, &p, &b.project).await?;
    if let Some(a) = &b.assignee {
        work::check_assignee(&app, &t, &pr, a).await?;
    }
    let new = ItemText {
        title: b.title,
        body: b.body.unwrap_or_default(),
        assignee: b.assignee,
        by: Some(p.id.clone()),
    };
    let item = make_item(&app, &t, pr, new, new_id("wi")).await?;
    if b.start {
        let (item, _) = start_item(&app, &p, &t, item).await?;
        return Ok(Json(item));
    }
    Ok(Json(item))
}

/// Starts a thread and a run for a work item. Returns the item and the ID of
/// the new thread (in the team space).
async fn start_item(
    app: &Core,
    p: &Person,
    t: &str,
    mut item: WorkItem,
) -> Result<(WorkItem, String), Fail> {
    if item.thread.is_some() {
        return Err(bad("the work item has a thread"));
    }
    let project = app
        .spaces
        .get::<Project>(t, &item.project)
        .await?
        .ok_or_else(|| not_found("project"))?;
    // The agent that has the item works on it. With no assignee, the item
    // goes to the agent of the project.
    let chosen = match &item.assignee {
        Some(Assignee::Agent { agent }) => Some(agent.clone()),
        _ => None,
    };
    if let Some(a) = &chosen {
        work::agent_of(app, t, a, &project).await?;
    }
    if let (None, ActsAs::Agent { agent }) = (&item.assignee, &project.acts_as) {
        item.assignee = Some(Assignee::Agent {
            agent: agent.clone(),
        });
    }
    let now = now_ms();
    let text = if item.body.is_empty() {
        format!("{}\n\nWork item {}.", item.title, item.key)
    } else {
        format!("{}\n\n{}\n\nWork item {}.", item.title, item.body, item.key)
    };
    let source = item.source.as_ref().filter(|s| s.live);
    let thread = Thread {
        source: source.map(ether_data::work_source::source_ref),
        id: new_id("th"),
        space: t.into(),
        project: Some(item.project.clone()),
        repos: Vec::new(),
        title: item.title.clone(),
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
        work_item: Some(item.id.clone()),
        prs: Vec::new(),
        created: now,
        updated: now,
        quick: false,
        expires: None,
        context: None,
        agent: chosen,
        imported: None,
        local: None,
        from_chat: false,
        helper: None,
    };
    app.spaces.put(t, &thread).await?;
    app.add_message(
        t,
        &thread.id,
        AuthorKind::Person,
        &p.id,
        &p.name,
        &text,
        None,
    )
    .await?;
    item.thread = Some(thread.id.clone());
    item.state = match source {
        Some(s) => ether_data::work_source::shown(s.column, true, &item.prs),
        None => ItemState::Doing,
    };
    item.updated = now;
    app.spaces.put(t, &item).await?;
    ether_runs::start_run(app, p, t, &thread.id, None, None).await?;
    Ok((item, thread.id))
}

/// Starts a thread for the work item, and returns it like `POST /threads`.
#[utoipa::path(post, path = "/work/{id}/start", tag = "work", params(("id" = String, Path)),
    responses((status = 200, body = ThreadView), (status = 400, body = ApiError)))]
async fn start_work(State(app): S, p: Me, Path(id): Path<String>) -> R<ThreadView> {
    let t = team(&app).await?;
    let item = app
        .spaces
        .get::<WorkItem>(&t, &id)
        .await?
        .ok_or_else(|| not_found("work item"))?;
    may_read(&app, &p, Some(&item.project)).await?;
    writable_thread(&app, Some(&item.project)).await?;
    let (_, thread) = start_item(&app, &p, &t, item).await?;
    Ok(Json(thread_view(&app, &p, &t, &thread).await?))
}

#[derive(Deserialize, ToSchema)]
pub struct WorkPatch {
    pub title: Option<String>,
    pub body: Option<String>,
    pub state: Option<ItemState>,
    /// An agent that may work in the project, or a person who may read it.
    pub assignee: Option<Assignee>,
    /// `true`: the item goes to nobody.
    pub unassign: Option<bool>,
    /// The `version` of the object when the form opened. If it changed
    /// since, nothing is saved: 409 `changed` with the current object. Leave
    /// it out to save anyway (the last write wins).
    pub version: Option<u64>,
}

#[utoipa::path(patch, path = "/work/{id}", tag = "work", params(("id" = String, Path)),
    request_body = WorkPatch, responses((status = 200, body = WorkItem), (status = 409, body = ChangedError)))]
async fn patch_work(
    State(app): S,
    p: Me,
    Path(id): Path<String>,
    Json(b): Json<WorkPatch>,
) -> R<WorkItem> {
    let t = team(&app).await?;
    let mut item = app
        .spaces
        .get::<WorkItem>(&t, &id)
        .await?
        .ok_or_else(|| not_found("work item"))?;
    may_read(&app, &p, Some(&item.project)).await?;
    writable_thread(&app, Some(&item.project)).await?;
    let before = item.clone();
    if item.is_copy() && (b.title.is_some() || b.body.is_some() || b.state.is_some()) {
        return Err(bad(ether_data::work_source::CHANGE_THERE));
    }
    if let Some(x) = b.title {
        item.title = x;
    }
    if let Some(x) = b.body {
        item.body = x;
    }
    if let Some(x) = b.state {
        item.state = x;
    }
    if let Some(a) = b.assignee {
        let (_, project) = readable_project(&app, &p, &item.project).await?;
        work::check_assignee(&app, &t, &project, &a).await?;
        item.assignee = Some(a);
    }
    if b.unassign == Some(true) {
        item.assignee = None;
    }
    item.updated = now_ms();
    Ok(Json(save_edit(&app, &t, &before, &item, b.version).await?))
}
