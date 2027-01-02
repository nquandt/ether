//! `POST /typing`: the web app says once that a person begins to write a
//! message. The node then starts the sandbox of a new chat, or wakes the
//! suspended one of the thread, with no rights (see
//! `crate::runner::waiting` and [`ether_run_sandboxes::kept`]). Nothing waits for the
//! answer, and a node that does nothing is as good.

use std::sync::Arc;

use axum::extract::State;
use axum::http::{HeaderMap, Method, StatusCode};
use axum::{Extension, Json};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use crate::Runs;
use ether_api::setup::ApiError;
use ether_core::facts::Core;
use ether_data::types::{Person, Project, Run, Thread, ThreadRepo, ThreadState};
use ether_http::projects::team;
use ether_http::threads::{place_of, readable_thread};
use ether_http::{Fail, ForwardedFor, Me, MeshNodes, NodeRequest, Nodes};
use ether_run_sandboxes::kept;

/// Where the person writes: in a thread, or the first message of a new one.
#[derive(Debug, Default, Serialize, Deserialize, ToSchema)]
pub struct Typing {
    /// The space of `thread`.
    #[serde(default)]
    pub space: Option<String>,
    #[serde(default)]
    pub thread: Option<String>,
    /// For a new thread: as in the request that makes it.
    #[serde(default)]
    pub project: Option<String>,
    #[serde(default)]
    pub agent: Option<String>,
    #[serde(default)]
    pub repos: Vec<ThreadRepo>,
}

/// Says that the person begins to write a message, so that its sandbox can
/// start. A hint: 204 also when nothing starts. The sandbox has no rights
/// before the message, and goes after about two minutes without one.
#[utoipa::path(post, path = "/typing", tag = "threads", request_body = Typing,
    responses((status = 204), (status = 403, body = ApiError), (status = 404, body = ApiError)))]
async fn typing(
    State(app): State<Arc<Runs>>,
    p: Me,
    forwarded: Option<Extension<ForwardedFor>>,
    headers: HeaderMap,
    Json(b): Json<Typing>,
) -> Result<StatusCode, Fail> {
    let done = Ok(StatusCode::NO_CONTENT);
    // The sandbox of the thread, or none for a new thread.
    let (thread, project, sandbox) = match (&b.space, &b.thread) {
        (Some(space), Some(id)) => {
            let t = readable_thread(&app, &p, space, id).await?;
            let team = team(&app).await?;
            let project = match &t.project {
                Some(id) => app.spaces.get::<Project>(&team, id).await?,
                None => None,
            };
            let run = match &t.run {
                Some(r) => app.spaces.get::<Run>(space, r).await?,
                None => None,
            };
            let closed = t.read_only().is_some()
                || t.local.is_some()
                || run.is_some_and(|r| r.state.active());
            let sandbox = ether_runs::idle_of(&app, space, id).await;
            if closed || sandbox.is_none() {
                return done;
            }
            (t, project, sandbox)
        }
        _ => {
            let (space, project, repos) =
                place_of(&app, &p, b.project.as_deref(), b.agent.as_deref(), &b.repos).await?;
            (
                new_thread(&app, &p, space, &project, repos, &b),
                project,
                None,
            )
        }
    };
    if let Some(pr) = &project {
        ether_http::writable(pr)?;
    }
    let node = match &sandbox {
        Some(k) => Some(k.node.clone()),
        None => best_node(&app, project.as_ref()),
    };
    let Some(node) = node else { return done };
    if node != app.node_id {
        // A web node starts no sandbox. Another node does, once.
        if forwarded.is_none() {
            let body = serde_json::to_vec(&b).unwrap_or_default();
            let req = NodeRequest::new(&headers, Method::POST, "/typing", body);
            let nodes = MeshNodes(app.core.clone());
            tokio::spawn(async move { nodes.tell(&node, req).await });
        }
        return done;
    }
    if !app.sandboxes.keeper.may_wait(&app.sandboxes) {
        return done;
    }
    if let Some(rec) = sandbox {
        ether_runs::may_start(&app, &p, &thread).await?;
        let (keeper, app, p) = (app.sandboxes.keeper.clone(), app.clone(), p.clone());
        tokio::spawn(async move {
            keeper.wake(&app.sandboxes, &rec, &p.id).await;
            end_elsewhere(&app, &p).await;
        });
        return done;
    }
    let Some(runner) = app.runner.get().and_then(|r| r.upgrade()) else {
        return done;
    };
    runner
        .wait_for(&p, &thread, project.as_ref())
        .await
        .map_err(ether_http::bad)?;
    tokio::spawn(async move { end_elsewhere(&app, &p).await });
    done
}

/// The thread as the first message would make it, with no ID.
fn new_thread(
    app: &Core,
    p: &Person,
    space: String,
    project: &Option<Project>,
    repos: Vec<ThreadRepo>,
    b: &Typing,
) -> Thread {
    Thread {
        id: String::new(),
        space,
        project: project.as_ref().map(|x| x.id.clone()),
        repos,
        title: String::new(),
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
        created: app.now(),
        updated: app.now(),
        source: None,
        quick: false,
        expires: None,
        context: None,
        agent: b.agent.clone(),
        imported: None,
        local: None,
        from_chat: false,
        helper: None,
    }
}

/// The node where the first run of a new thread would go: the preferred one
/// of the project, else this one, else the one with the most free slots.
fn best_node(app: &Runs, project: Option<&Project>) -> Option<String> {
    let needs = project.map(|p| p.needs.clone()).unwrap_or_default();
    let fits =
        |c: &ether_sandbox::sandbox::Capacity| ether_run_sandboxes::dispatch::qualifies(c, &needs);
    let here = app.sandboxes.gateway && app.sandboxes.slots.board.mine().is_none_or(|c| fits(&c));
    let mut nodes = app.sandboxes.slots.board.live(app.now());
    nodes.retain(|(_, c)| fits(c) && c.free > 0);
    if let Some(want) = project.and_then(|p| p.prefer_node.as_ref())
        && ((here && *want == app.node_id) || nodes.iter().any(|(n, _)| n == want))
    {
        return Some(want.clone());
    }
    if here {
        return Some(app.node_id.clone());
    }
    nodes
        .into_iter()
        .max_by_key(|(_, c)| c.free)
        .map(|(n, _)| n)
}

/// The person writes here now: what waits for them on other nodes ends.
/// Those delete the sandbox once its record is gone.
async fn end_elsewhere(app: &Core, p: &Person) {
    let mut spaces = vec![p.space.clone()];
    if let Ok(Some(d)) = app.deployment().await
        && d.team_space != p.space
    {
        spaces.push(d.team_space);
    }
    for s in spaces {
        for r in ether_runs::waiting_for(app, &s, &p.id).await {
            if r.node != app.node_id {
                let _ = kept::delete(app, &r).await;
            }
        }
    }
}

/// Where the requests run. A node that starts no sandbox passes the hint on.
pub const FORWARD: &[ether_http::Rule] = &[ether_http::Rule {
    paths: &["/typing"],
    runs: ether_http::Runs::Asked,
}];

pub fn routes() -> OpenApiRouter<Arc<Runs>> {
    OpenApiRouter::new().routes(routes!(typing))
}
