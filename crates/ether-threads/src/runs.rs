//! What a run did: its diff and its calls on the gateways; and whether Ether
//! corrects its PRs by itself.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, State};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use crate::{S, Threads};
use ether_data::model::Query;
use ether_data::types::*;
use ether_http::projects::{may_read, team, writable_thread};
use ether_http::{Me, R, bad, forbidden, not_found};

pub fn routes() -> OpenApiRouter<Arc<Threads>> {
    OpenApiRouter::new()
        .routes(routes!(run_diff))
        .routes(routes!(run_gateway))
        .routes(routes!(set_auto_fix))
}

#[derive(Serialize, ToSchema)]
pub struct Diff {
    /// The changes of all repositories as one text.
    pub text: String,
    /// One for each repository with a change.
    pub repos: Vec<RepoDiff>,
}

/// The change of one repository of a run against its base.
#[derive(Serialize, ToSchema)]
pub struct RepoDiff {
    pub host: GitHost,
    pub name: String,
    pub folder: String,
    pub text: String,
}

#[utoipa::path(get, path = "/s/{space}/runs/{id}/diff", tag = "threads",
    params(("space" = String, Path), ("id" = String, Path)), responses((status = 200, body = Diff)))]
async fn run_diff(State(app): S, p: Me, Path((space, id)): Path<(String, String)>) -> R<Diff> {
    let t = team(&app).await?;
    if !app.can_see(&p, &space, &t) {
        return Err(forbidden("this space is private"));
    }
    let run = app
        .spaces
        .get::<Run>(&space, &id)
        .await?
        .ok_or_else(|| not_found("run"))?;
    may_read(&app, &p, run.project.as_deref()).await?;
    let v = app
        .spaces
        .query(
            &space,
            Query::Get {
                kind: "diff".into(),
                id,
            },
        )
        .await?;
    let text = |e: &Value| e["text"].as_str().unwrap_or_default().to_string();
    let mut repos = Vec::new();
    for e in ether_runs::diff_repos(&v, &run) {
        let Some(r) = run.repos.iter().find(|r| e["name"] == r.name.as_str()) else {
            continue;
        };
        if !text(&e).trim().is_empty() {
            repos.push(RepoDiff {
                host: r.host,
                name: r.name.clone(),
                folder: r.folder.clone(),
                text: text(&e),
            });
        }
    }
    Ok(Json(Diff {
        // A run with no repository can have a text only as seed data.
        text: match repos.is_empty() {
            true => text(&v),
            false => repos.iter().map(|r| r.text.as_str()).collect(),
        },
        repos,
    }))
}

#[derive(Deserialize, ToSchema)]
pub struct PrPatch {
    pub auto_fix: bool,
    /// The repository of the PR (its name); none: every PR of the run.
    pub repo: Option<String>,
}

#[derive(Serialize, ToSchema)]
pub struct GatewayCalls {
    /// The calls of the run on the model gateway, over all its resumes.
    pub count: u64,
    /// The last calls (at most 500), newest first.
    pub calls: Vec<ether_data::types::GatewayCall>,
    /// The Git calls of the run on the Git route (`/git`), over all its
    /// resumes.
    pub git_count: u64,
    /// The last Git calls (at most 500), newest first.
    pub git: Vec<ether_data::types::GitCall>,
}

/// The audit records of a run's calls on the model gateway and on the Git
/// route: what was called, sizes, status and time of each, never a header
/// or a body.
#[utoipa::path(get, path = "/s/{space}/runs/{id}/gateway", tag = "threads",
    params(("space" = String, Path), ("id" = String, Path)), responses((status = 200, body = GatewayCalls)))]
async fn run_gateway(
    State(app): S,
    p: Me,
    Path((space, id)): Path<(String, String)>,
) -> R<GatewayCalls> {
    let t = team(&app).await?;
    if !app.can_see(&p, &space, &t) {
        return Err(forbidden("this space is private"));
    }
    let run = app
        .spaces
        .get::<Run>(&space, &id)
        .await?
        .ok_or_else(|| not_found("run"))?;
    may_read(&app, &p, run.project.as_deref()).await?;
    let v = app
        .spaces
        .query(
            &space,
            Query::List {
                kind: "gwcall".into(),
                parent: Some(id.clone()),
                after: None,
                after_id: None,
                limit: Some(500),
                desc: true,
            },
        )
        .await?;
    let calls: Vec<ether_data::types::GatewayCall> = serde_json::from_value(v).unwrap_or_default();
    let v = app
        .spaces
        .query(
            &space,
            Query::List {
                kind: "gitcall".into(),
                parent: Some(id),
                after: None,
                after_id: None,
                limit: Some(500),
                desc: true,
            },
        )
        .await?;
    let git: Vec<ether_data::types::GitCall> = serde_json::from_value(v).unwrap_or_default();
    Ok(Json(GatewayCalls {
        count: calls.first().map(|c| c.seq).unwrap_or(0),
        calls,
        git_count: git.first().map(|c| c.seq).unwrap_or(0),
        git,
    }))
}

#[utoipa::path(post, path = "/s/{space}/runs/{id}/auto-fix", tag = "threads",
    params(("space" = String, Path), ("id" = String, Path)), request_body = PrPatch,
    responses((status = 200, body = Run)))]
async fn set_auto_fix(
    State(app): S,
    p: Me,
    Path((space, id)): Path<(String, String)>,
    Json(b): Json<PrPatch>,
) -> R<Run> {
    let t = team(&app).await?;
    if !app.can_see(&p, &space, &t) {
        return Err(forbidden("this space is private"));
    }
    let mut run = app
        .spaces
        .get::<Run>(&space, &id)
        .await?
        .ok_or_else(|| not_found("run"))?;
    may_read(&app, &p, run.project.as_deref()).await?;
    writable_thread(&app, run.project.as_deref()).await?;
    let mut set = Vec::new();
    for r in &mut run.repos {
        let mine = b.repo.as_ref().is_none_or(|n| *n == r.name);
        if let Some(pr) = r.pr.as_mut().filter(|_| mine) {
            pr.auto_fix = b.auto_fix;
            set.push(json!({"host": r.host, "name": r.name, "pr": pr}));
        }
    }
    if set.is_empty() {
        return Err(bad("the run has no PR yet"));
    }
    app.spaces
        .patch::<Run>(&space, &id, json!({"repos": {"set": set}}))
        .await?;
    Ok(Json(run))
}
