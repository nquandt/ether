//! The agents: their settings, what they work on now, and their runs.

use std::collections::{BTreeSet, HashSet};
use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, State};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use crate::{Projects, S};
use ether_api::setup::ApiError;
use ether_core::Core;
use ether_core::spaces::Res;
use ether_data::model::{DEPLOYMENT, Obj, Query};
use ether_data::types::*;
use ether_data::util::{month_of, new_id, now_ms};
use ether_http::projects::{readable_ids, team};
use ether_http::{ChangedError, Fail, Me, R, bad, forbidden, not_found, save_edit};

pub fn routes() -> OpenApiRouter<Arc<Projects>> {
    OpenApiRouter::new()
        .routes(routes!(agents, add_agent))
        .routes(routes!(patch_agent))
        .routes(routes!(check_agent))
        .routes(routes!(agent_runs))
}

#[utoipa::path(get, path = "/agents", tag = "agents", responses((status = 200, body = Vec<ListedAgent>)))]
async fn agents(State(app): S, p: Me) -> R<Vec<ListedAgent>> {
    let t = team(&app).await?;
    let ids = readable_ids(&app, &p).await?;
    let all = app.spaces.every::<Agent>(&t, None).await?;
    Ok(Json(of_agents(&app, &t, all, &ids).await?))
}

#[derive(Deserialize, ToSchema)]
pub struct NewAgent {
    pub name: String,
    pub persona: Option<String>,
    pub backend: String,
    pub model: Option<String>,
    pub projects: Vec<String>,
    pub budget_cents: Option<i64>,
}

#[utoipa::path(post, path = "/agents", tag = "agents", request_body = NewAgent,
    responses((status = 200, body = Agent)))]
async fn add_agent(State(app): S, p: Me, Json(b): Json<NewAgent>) -> R<Agent> {
    if !p.owner {
        return Err(forbidden("only an owner can add an agent"));
    }
    let t = team(&app).await?;
    let be = app
        .spaces
        .get::<Backend>(DEPLOYMENT, &b.backend)
        .await?
        .ok_or_else(|| not_found("model"))?;
    if be.is_personal() {
        return Err(bad(
            "a personal model is for its person only: give the agent an API key or an endpoint",
        ));
    }
    let a = Agent {
        version: 0,
        id: new_id("ag"),
        space: t.clone(),
        name: b.name.trim().into(),
        persona: b.persona.unwrap_or_default(),
        model: b.model.unwrap_or(be.default_model),
        backend: be.id,
        projects: b.projects,
        budget_cents: b.budget_cents.unwrap_or(5000),
        spent_cents: 0,
        month: month_of(now_ms()),
        stopped: false,
        created: now_ms(),
        warned: None,
        agent_id: None,
    };
    app.spaces.put(&t, &a).await?;
    Ok(Json(a))
}

#[derive(Deserialize, ToSchema)]
pub struct AgentPatch {
    pub persona: Option<String>,
    pub model: Option<String>,
    pub backend: Option<String>,
    pub projects: Option<Vec<String>>,
    pub budget_cents: Option<i64>,
    /// The kill switch: true stops every run of the agent.
    pub stopped: Option<bool>,
    /// The agent's Microsoft Entra Agent ID: its agent identity and agent
    /// user (from deploy/azure/agent-id-setup.sh). Both empty clears it.
    pub agent_id: Option<AgentIdSetup>,
    /// The `version` of the object when the form opened. If it changed
    /// since, nothing is saved: 409 `changed` with the current object. Leave
    /// it out to save anyway (the last write wins).
    pub version: Option<u64>,
}

#[utoipa::path(patch, path = "/agents/{id}", tag = "agents", params(("id" = String, Path)),
    request_body = AgentPatch, responses((status = 200, body = Agent), (status = 409, body = ChangedError)))]
async fn patch_agent(
    State(app): S,
    p: Me,
    Path(id): Path<String>,
    Json(b): Json<AgentPatch>,
) -> R<Agent> {
    if !p.owner {
        return Err(forbidden("only an owner can change an agent"));
    }
    let t = team(&app).await?;
    let mut a = app
        .spaces
        .get::<Agent>(&t, &id)
        .await?
        .ok_or_else(|| not_found("agent"))?;
    let before = a.clone();
    if let Some(x) = b.persona {
        a.persona = x;
    }
    if let Some(x) = b.model {
        a.model = x;
    }
    if let Some(x) = b.backend {
        let be = app
            .spaces
            .get::<Backend>(DEPLOYMENT, &x)
            .await?
            .ok_or_else(|| not_found("model"))?;
        if be.is_personal() {
            return Err(bad(
                "a personal model is for its person only: give the agent an API key or an endpoint",
            ));
        }
        a.backend = x;
    }
    if let Some(x) = b.projects {
        a.projects = x;
    }
    if let Some(x) = b.budget_cents {
        a.budget_cents = x;
        // Ether stopped it at its budget: a higher budget starts it again.
        let month = month_of(now_ms());
        if a.stopped && before.over_budget(&month) && !a.over_budget(&month) {
            a.stopped = false;
        }
    }
    if let Some(x) = b.agent_id {
        let x = AgentIdSetup {
            identity_client_id: x.identity_client_id.trim().to_lowercase(),
            user: x.user.trim().to_string(),
        };
        a.agent_id = if x.identity_client_id.is_empty() && x.user.is_empty() {
            None
        } else {
            ether_sign_in::agent_id::check_setup(&x).map_err(bad)?;
            Some(x)
        };
    }
    if let Some(x) = b.stopped {
        a.stopped = x;
    }
    let saved = save_edit(&app, &t, &before, &a, b.version).await?;
    app.refusals.wake();
    Ok(Json(saved))
}

/// What an agent's Agent ID reaches on Azure DevOps.
#[derive(Serialize, ToSchema)]
pub struct AgentIdCheck {
    /// The organization that was asked; with several, all of them, with
    /// commas between.
    pub org: String,
    /// The name that Azure DevOps gives the agent user.
    pub acts_as: String,
    /// The repositories that the agent user can read there, together.
    pub repos: usize,
}

/// Asks Entra for the agent user's token and Azure DevOps who it is: the
/// same tokens as a run's. An owner uses it after the setup, so a mistake
/// shows here and not in the first run.
#[utoipa::path(post, path = "/agents/{id}/check", tag = "agents", params(("id" = String, Path)),
    responses((status = 200, body = AgentIdCheck), (status = 400, body = ApiError)))]
async fn check_agent(State(app): S, p: Me, Path(id): Path<String>) -> R<AgentIdCheck> {
    if !p.owner {
        return Err(forbidden("only an owner can check an agent"));
    }
    let mut orgs: Vec<String> = app
        .spaces
        .every::<GitConn>(DEPLOYMENT, None)
        .await?
        .into_iter()
        .filter(|c| c.host == GitHost::AzureDevops && c.auth == GitAuth::Entra)
        .filter_map(|c| c.org)
        .collect();
    if orgs.is_empty() {
        orgs.extend(app.credentials.git_hosts.ado_org());
    }
    let mut seen = HashSet::new();
    orgs.retain(|o| seen.insert(ether_git::ado::org_name(o).to_lowercase()));
    if orgs.is_empty() {
        return Err(bad(
            "connect Azure DevOps first (Settings, Shared Git), or set ETHER_ADO_ORG in Ether's settings on the server",
        ));
    }
    let agent = ActsAs::Agent { agent: id };
    let token = ether_identity::microsoft::entra_token(
        &app.credentials,
        &agent,
        &ether_git::ado::ado_scope(),
    )
    .await
    .map_err(|e| bad(Fail::from(e).words()))?;
    let (mut acts_as, mut repos) = (String::new(), 0);
    for org in &orgs {
        let ado = ether_git::ado::Ado::bearer(&app.credentials.git_hosts, org, &token);
        let said = |e: ether_git::github::GhError| {
            bad(format!(
                "Entra gave the agent user a token, but Azure DevOps ({org}) refused it: {e}. Give the agent user access there (deploy/azure/ado-grant.sh)"
            ))
        };
        acts_as = ado.login().await.map_err(said)?;
        repos += ado.repos().await.map_err(said)?.len();
    }
    Ok(Json(AgentIdCheck {
        org: orgs.join(", "),
        acts_as,
        repos,
    }))
}

/// The most runs that `GET /agents/{id}/runs` returns.
const AGENT_RUNS: usize = 50;

/// The recent runs of an agent, newest first (at most 50).
/// Only the runs of projects that the signed-in person may read.
#[utoipa::path(get, path = "/agents/{id}/runs", tag = "agents", params(("id" = String, Path)),
    responses((status = 200, body = Vec<Run>), (status = 404, body = ApiError)))]
async fn agent_runs(State(app): S, p: Me, Path(id): Path<String>) -> R<Vec<Run>> {
    let t = team(&app).await?;
    app.spaces
        .get::<Agent>(&t, &id)
        .await?
        .ok_or_else(|| not_found("agent"))?;
    // Agent runs are runs of team projects; a run's parent is its project.
    let mut out = Vec::new();
    for pr in app.spaces.every::<Project>(&t, None).await? {
        if !pr.readable_by(&p) {
            continue;
        }
        let q = Query::List {
            kind: Run::KIND.into(),
            parent: Some(pr.id),
            after: None,
            after_id: None,
            limit: Some(200),
            desc: true,
        };
        out.extend(
            app.spaces
                .first_q::<Run>(&t, q)
                .await?
                .into_iter()
                .filter(|r| matches!(&r.acts_as, ActsAs::Agent { agent } if *agent == id))
                .filter(|r| r.helper.is_none())
                .take(AGENT_RUNS),
        );
    }
    out.sort_by_key(|r| std::cmp::Reverse(r.started));
    out.truncate(AGENT_RUNS);
    Ok(Json(out))
}

// ---- What an agent does now ----

/// The most runs that a list reads of one project or space, newest first.
const MAX_RUNS: i64 = 5000;

fn newest(parent: Option<&str>, limit: i64) -> Query {
    Query::List {
        kind: Run::KIND.into(),
        parent: parent.map(String::from),
        after: None,
        after_id: None,
        limit: Some(limit),
        desc: true,
    }
}

/// An agent as the lists show it.
#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct ListedAgent {
    #[serde(flatten)]
    pub agent: Agent,
    /// What it works on now, if the person who asks may read it.
    pub working: Option<AgentWork>,
    /// When its last run changed; only runs that the person may read count.
    pub last_run: Option<u64>,
    /// How many of its PRs were merged this month.
    pub merged_this_month: u64,
}

/// The run that an agent works on.
#[derive(Clone, Debug, PartialEq, Serialize, ToSchema)]
pub struct AgentWork {
    pub space: String,
    pub thread: String,
    pub project: Option<String>,
    pub run_number: Option<u64>,
    pub state: RunState,
    pub started: u64,
    /// While it waits for subagents: how many (see [`crate::helpers`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub waits_for: Option<usize>,
}

/// `agents` with what they do. `readable`: the projects that the person who
/// asks may read.
pub async fn of_agents(
    app: &Core,
    team: &str,
    agents: Vec<Agent>,
    readable: &HashSet<String>,
) -> Res<Vec<ListedAgent>> {
    let runs = app
        .spaces
        .first_q::<Run>(team, newest(None, MAX_RUNS))
        .await?;
    let month = month_of(now_ms());
    Ok(agents
        .into_iter()
        .map(|agent| listed_agent(agent, &runs, readable, &month))
        .collect())
}

/// `runs`: newest first.
fn listed_agent(
    agent: Agent,
    runs: &[Run],
    readable: &HashSet<String>,
    month: &str,
) -> ListedAgent {
    let mine: Vec<&Run> = runs
        .iter()
        .filter(|r| matches!(&r.acts_as, ActsAs::Agent { agent: a } if *a == agent.id))
        // A helper is a part of the run that started it.
        .filter(|r| r.helper.is_none())
        .collect();
    let merged: BTreeSet<_> = mine
        .iter()
        .flat_map(|r| r.repos.iter().filter_map(|x| x.pr.as_ref()))
        .filter(|p| p.merged_at.is_some_and(|t| month_of(t) == month))
        .map(|p| (p.repo.to_lowercase(), p.url.as_str(), p.number))
        .collect();
    let merged_this_month = merged.len() as u64;
    let seen: Vec<&&Run> = mine
        .iter()
        .filter(|r| r.project.as_ref().is_some_and(|p| readable.contains(p)))
        .collect();
    // One that runs comes before one that waits.
    let now = seen
        .iter()
        .find(|r| r.state == RunState::Running)
        .or_else(|| seen.iter().find(|r| r.state.active()));
    ListedAgent {
        working: now.map(|r| AgentWork {
            waits_for: r.waits_on.as_ref().map(|w| w.helpers.len()),
            space: r.space.clone(),
            thread: r.thread.clone(),
            project: r.project.clone(),
            run_number: r.number,
            state: r.state,
            started: r.started,
        }),
        last_run: seen.iter().map(|r| r.updated).max(),
        merged_this_month,
        agent,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;
    use serde_json::json;

    fn run(id: &str, state: &str, more: Value) -> Run {
        let mut v = json!({
            "id": id, "space": "team", "thread": format!("th-{id}"), "project": "p1",
            "acts_as": {"kind": "agent", "agent": "ag1"}, "worker": "Rook", "backend": "b",
            "model": "m", "state": state, "step": 7, "plan": [], "holder": "", "holder_name": "",
            "lease_epoch": 0, "lease_until": 0, "repos": [], "spent_cents": 5, "tokens": 0,
            "question": null, "error": null, "activity": null, "started": 1, "updated": 2,
        });
        v.as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        serde_json::from_value(v).unwrap()
    }

    fn agent() -> Agent {
        serde_json::from_value(json!({
            "id": "ag1", "space": "team", "name": "Rook", "persona": "", "backend": "b",
            "model": "m", "projects": ["p1"], "budget_cents": 100, "spent_cents": 0,
            "month": "2026-12", "stopped": false, "created": 1,
        }))
        .unwrap()
    }

    fn with_pr(id: &str, number: u64, merged_at: Option<u64>) -> Run {
        let state = if merged_at.is_some() {
            "merged"
        } else {
            "open"
        };
        run(
            id,
            "done",
            json!({"repos": [{"host": "github", "name": "acme/app", "folder": "app", "pr": {
                "host": "github", "repo": "acme/app", "number": number,
                "url": format!("https://github.com/acme/app/pull/{number}"), "title": "t",
                "branch": "b", "state": state, "checks": "passed", "failed_checks": [],
                "review_comments": 0, "auto_fix": true, "merged_at": merged_at,
            }}]}),
        )
    }

    #[test]
    fn an_agent_counts_each_pr_merged_this_month_once() {
        let dec = 1_798_675_200_000; // 2026-12
        let runs = [
            with_pr("r1", 1, Some(dec)),
            // A later run of the same thread has the same PR.
            with_pr("r2", 1, Some(dec)),
            with_pr("r3", 2, Some(dec)),
            with_pr("r4", 3, None),
            with_pr("r5", 4, Some(1_709_164_800_000)),
        ];
        let a = listed_agent(agent(), &runs, &HashSet::from(["p1".into()]), "2026-12");
        assert_eq!(a.merged_this_month, 2);
        assert_eq!(a.working, None);
        assert_eq!(a.last_run, Some(2));
    }

    #[test]
    fn an_agent_shows_only_work_that_the_person_may_read() {
        let runs = [
            run("r1", "needs_input", json!({"number": 9})),
            run("r2", "running", json!({"number": 8})),
        ];
        let a = listed_agent(agent(), &runs, &HashSet::from(["p1".into()]), "2026-12");
        assert_eq!(a.working.unwrap().run_number, Some(8));
        let a = listed_agent(agent(), &runs, &HashSet::from(["p2".into()]), "2026-12");
        assert_eq!((a.working, a.last_run), (None, None));
    }
}
