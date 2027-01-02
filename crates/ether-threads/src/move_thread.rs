//! Previewing and moving a root project thread within its team space.

use std::collections::HashSet;

use axum::Json;
use axum::extract::{Path, Query as AxumQuery, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use ether_core::Core;
use ether_data::model::{Cmd, DEPLOYMENT, Query};
use ether_data::types::{Person, Project, Run, Thread, ThreadRepo};
use ether_data::util::{new_id, now_ms};
use ether_http::projects::member_project;
use ether_http::threads::{ThreadView, readable_thread};
use ether_http::{Fail, Me, R, not_found};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::{IntoParams, ToSchema};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use crate::{S, Threads};

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct MoveQuery {
    /// The project to move the thread to.
    pub to: String,
}

#[derive(Deserialize, ToSchema)]
pub struct MoveRequest {
    /// The project to move the thread to.
    pub to: String,
}

/// What a move will change, and whether it can happen now.
#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct MoveDetails {
    pub to: String,
    pub to_name: String,
    /// People who can read the thread in the destination project.
    pub readers: Vec<String>,
    /// Repositories used by the session that are not in the destination.
    pub missing_repositories: Vec<ThreadRepo>,
    /// Number of subagent sessions that move with the thread.
    pub subagents: usize,
    /// Short reasons why the move cannot happen now.
    pub reasons: Vec<String>,
}

pub fn routes() -> OpenApiRouter<std::sync::Arc<Threads>> {
    OpenApiRouter::new()
        .routes(routes!(preview))
        .routes(routes!(move_thread))
}

pub(super) async fn project_access(
    app: &Core,
    person: &Person,
    id: &str,
) -> Result<(String, Project), Fail> {
    let team = app
        .deployment()
        .await?
        .ok_or_else(|| not_found("deployment"))?
        .team_space;
    let project = app
        .spaces
        .get::<Project>(&team, id)
        .await?
        .filter(|project| project.readable_by(person))
        .ok_or_else(|| not_found("project"))?;
    Ok((team, project))
}

async fn details(
    app: &Core,
    person: &Person,
    space: &str,
    id: &str,
    to: &str,
) -> Result<MoveDetails, Fail> {
    let thread = readable_thread(app, person, space, id).await?;
    let (team, target) = project_access(app, person, to).await?;
    if target.archived.is_none() {
        member_project(app, person, to).await?;
    }
    if let Some(from) = thread.project.as_deref()
        && app
            .spaces
            .get::<Project>(&team, from)
            .await?
            .is_some_and(|project| project.archived.is_none())
    {
        member_project(app, person, from).await?;
    }
    let plan = app
        .spaces
        .query(
            space,
            Query::ThreadMove {
                id: id.into(),
                to: to.into(),
            },
        )
        .await?;
    let mut reasons: Vec<String> =
        serde_json::from_value(plan["reasons"].clone()).unwrap_or_default();
    let subagents = plan["subagents"].as_u64().unwrap_or(0) as usize;
    let missing_repositories = if space != team {
        reasons = vec!["A session in a person's own space cannot move to a project.".into()];
        Vec::new()
    } else {
        missing_repositories(app, &team, &thread, &target, &plan).await?
    };
    let (readers, _) = project_readers(app, &target).await?;
    Ok(MoveDetails {
        to: target.id,
        to_name: target.name,
        readers,
        missing_repositories,
        subagents,
        reasons,
    })
}

pub(super) async fn project_readers(
    app: &Core,
    target: &Project,
) -> Result<(Vec<String>, Vec<(String, String)>), Fail> {
    let people = app.spaces.every::<Person>(DEPLOYMENT, None).await?;
    let reader_ids: HashSet<&str> = target.members.iter().map(String::as_str).collect();
    let audience: Vec<(String, String)> = people
        .into_iter()
        .filter(|member| !member.removed && !member.inactive)
        .filter(|member| member.owner || reader_ids.contains(member.id.as_str()))
        .map(|member| (member.id, member.name))
        .collect();
    let mut readers: Vec<String> = audience.iter().map(|(_, name)| name.clone()).collect();
    readers.sort();
    Ok((readers, audience))
}

async fn missing_repositories(
    app: &Core,
    team: &str,
    thread: &Thread,
    target: &Project,
    plan: &Value,
) -> Result<Vec<ThreadRepo>, Fail> {
    let mut repos = Vec::<ThreadRepo>::new();
    if let Some(from) = thread.project.as_deref()
        && let Some(source) = app.spaces.get::<Project>(team, from).await?
    {
        for repo in source.repos {
            push_repo(
                &mut repos,
                ThreadRepo {
                    host: repo.host,
                    name: repo.name,
                },
            );
        }
    }
    for repo in &thread.repos {
        push_repo(&mut repos, repo.clone());
    }
    if let Some(ids) = plan["runs"].as_array() {
        for id in ids.iter().filter_map(Value::as_str) {
            if let Some(run) = app.spaces.get::<Run>(team, id).await? {
                for repo in run.repos {
                    push_repo(
                        &mut repos,
                        ThreadRepo {
                            host: repo.host,
                            name: repo.name,
                        },
                    );
                }
            }
        }
    }
    repos.retain(|repo| {
        !target.repos.iter().any(|candidate| {
            candidate.host == repo.host && candidate.name.eq_ignore_ascii_case(&repo.name)
        })
    });
    Ok(repos)
}

fn push_repo(repos: &mut Vec<ThreadRepo>, repo: ThreadRepo) {
    if !repos.iter().any(|existing| {
        existing.host == repo.host && existing.name.eq_ignore_ascii_case(&repo.name)
    }) {
        repos.push(repo);
    }
}

#[utoipa::path(get, path = "/s/{space}/threads/{id}/move", tag = "threads",
    params(("space" = String, Path), ("id" = String, Path), MoveQuery),
    responses((status = 200, body = MoveDetails), (status = 403, body = ether_api::setup::ApiError),
        (status = 404, body = ether_api::setup::ApiError)))]
async fn preview(
    State(app): S,
    person: Me,
    Path((space, id)): Path<(String, String)>,
    AxumQuery(query): AxumQuery<MoveQuery>,
) -> R<MoveDetails> {
    Ok(Json(details(&app, &person, &space, &id, &query.to).await?))
}

#[utoipa::path(post, path = "/s/{space}/threads/{id}/move", tag = "threads",
    params(("space" = String, Path), ("id" = String, Path)), request_body = MoveRequest,
    responses((status = 200, body = ThreadView), (status = 409, body = MoveDetails),
        (status = 403, body = ether_api::setup::ApiError), (status = 404, body = ether_api::setup::ApiError)))]
async fn move_thread(
    State(app): S,
    person: Me,
    Path((space, id)): Path<(String, String)>,
    Json(request): Json<MoveRequest>,
) -> Result<Response, Fail> {
    let preview = details(&app, &person, &space, &id, &request.to).await?;
    if !preview.reasons.is_empty() {
        return Ok((StatusCode::CONFLICT, Json(preview)).into_response());
    }
    let result = app
        .spaces
        .write(
            &space,
            Cmd::ThreadMove {
                id: id.clone(),
                to: request.to,
                person: person.id.clone(),
                at: now_ms(),
                event_id: new_id("te"),
            },
        )
        .await?;
    if result["moved"].as_bool() != Some(true) {
        let mut current = details(&app, &person, &space, &id, &preview.to).await?;
        current.reasons = serde_json::from_value(result["reasons"].clone())
            .unwrap_or_else(|_| vec!["The thread changed; reload it before moving it.".into()]);
        if current.reasons.is_empty() {
            current
                .reasons
                .push("The thread changed; reload it before moving it.".into());
        }
        return Ok((StatusCode::CONFLICT, Json(current)).into_response());
    }
    if let Some(sandboxes) = result["sandboxes"].as_array() {
        for id in sandboxes.iter().filter_map(Value::as_str) {
            app.moved_sandboxes.destroy(id).await;
        }
    }
    app.wake_runs.notify_one();
    Ok(Json(crate::threads::thread_view(&app, &person, &space, &id).await?).into_response())
}
