//! The projects: their list, their settings, and their archive.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, State};
use serde::Deserialize;
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use crate::{Projects, S};
use ether_api::setup::ApiError;
use ether_data::model::DEPLOYMENT;
use ether_data::types::*;
use ether_data::util::{new_id, now_ms};
use ether_http::projects::{admin_of, readable_project, team};
use ether_http::{ChangedError, Fail, Me, R, bad, forbidden, not_found, save_edit, writable};
use ether_work::{NewProject, NewRepo, archive, assign, make_project, project_repos};

pub fn routes() -> OpenApiRouter<Arc<Projects>> {
    OpenApiRouter::new()
        .routes(routes!(projects, add_project))
        .routes(routes!(patch_project))
        .routes(routes!(archive_project))
        .routes(routes!(unarchive_project))
}

/// The projects that the signed-in person is a member of (all of them for
/// the owner of the deployment).
#[utoipa::path(get, path = "/projects", tag = "projects", responses((status = 200, body = Vec<Project>)))]
async fn projects(State(app): S, p: Me) -> R<Vec<Project>> {
    let t = team(&app).await?;
    let mut list = app.spaces.every::<Project>(&t, None).await?;
    list.retain(|pr| pr.readable_by(&p));
    Ok(Json(list))
}

#[utoipa::path(post, path = "/projects", tag = "projects", request_body = NewProject,
    responses((status = 200, body = Project)))]
async fn add_project(State(app): S, p: Me, Json(b): Json<NewProject>) -> R<Project> {
    Ok(Json(make_project(&app, &p, b, new_id("prj")).await?))
}

#[derive(Deserialize, ToSchema)]
pub struct ProjectPatch {
    pub name: Option<String>,
    pub agent: Option<String>,
    /// Acts as the signed-in owner (only while the project has one member).
    pub acts_as_owner: Option<bool>,
    /// Adds a person (by ID) as a member. Any member, or the owner, adds.
    pub add_member: Option<String>,
    /// Removes a member. The owner of the deployment and the person who made
    /// the project remove anyone; a member removes themselves. The last
    /// member stays.
    pub remove_member: Option<String>,
    /// The whole list of repositories. The owner or the person who made the
    /// project. New runs only: a run that works keeps its list.
    pub repos: Option<Vec<NewRepo>>,
    /// The default branch of a project with one repository.
    pub default_branch: Option<String>,
    /// The `version` of the object when the form opened. If it changed
    /// since, nothing is saved: 409 `changed` with the current object. Leave
    /// it out to save anyway (the last write wins).
    pub version: Option<u64>,
    /// What the project's runs need of a node (kind, image, labels); new
    /// runs only. The owner or the person who made the project.
    pub needs: Option<ether_data::parts::Needs>,
    /// The preferred machine for new runs (a node ID); "" clears it. The
    /// owner or the person who made the project.
    pub prefer_node: Option<String>,
    /// More accounts on the Git host whose issues, PRs, comments and reviews
    /// may start and steer agents: GitHub logins, or Azure DevOps sign-in
    /// names. The whole list. The owner or the person who made the project.
    pub trusted_authors: Option<Vec<String>>,
    /// What happens with the changes at the end of a message: `open_pr`
    /// pushes and opens the PR, `keep` keeps them until a person asks.
    pub when_done: Option<WhenDone>,
    /// The setup command and the size of the project's sandboxes, all of it.
    /// Inside the deployment's `sandbox_limits`. The owner or the person who
    /// made the project.
    pub sandbox: Option<ether_data::sandbox_settings::ProjectSandbox>,
    /// Whether the project's agents may start subagents, and how many can work
    /// at the same time for one thread (1 to 3). The owner or the person who
    /// made the project. The stored/API field name remains `helpers`.
    pub helpers: Option<ProjectHelpers>,
    /// What the project is for: at most 300 characters.
    pub description: Option<String>,
    /// `true`: people who are not members do not find it in the directory.
    /// The owner or the person who made the project.
    pub hidden: Option<bool>,
}

/// The names as Ether keeps them: no `@`, no empty or double ones.
fn author_names(list: Vec<String>) -> Result<Vec<String>, Fail> {
    let mut out: Vec<String> = Vec::new();
    for n in list {
        let n = n.trim().trim_start_matches('@').to_string();
        if n.chars().count() > 200 || n.chars().any(char::is_control) {
            return Err(bad("a trusted author is a login of at most 200 characters"));
        }
        if !n.is_empty() && !out.iter().any(|o| o.to_lowercase() == n.to_lowercase()) {
            out.push(n);
        }
    }
    if out.len() > 100 {
        return Err(bad("a project takes at most 100 trusted authors"));
    }
    Ok(out)
}

/// Changes a project. Only a member, or the owner of the deployment.
#[utoipa::path(patch, path = "/projects/{id}", tag = "projects", params(("id" = String, Path)),
    request_body = ProjectPatch, responses((status = 200, body = Project), (status = 403, body = ApiError), (status = 409, body = ChangedError)))]
async fn patch_project(
    State(app): S,
    p: Me,
    Path(id): Path<String>,
    Json(b): Json<ProjectPatch>,
) -> R<Project> {
    let (t, mut pr) = readable_project(&app, &p, &id).await?;
    writable(&pr)?;
    let before = pr.clone();
    let mut added = None;
    if let Some(n) = b.name {
        pr.name = n;
    }
    if let Some(d) = b.description {
        let d = d.trim();
        if d.chars().count() > 300 {
            return Err(bad("a description has at most 300 characters"));
        }
        pr.description = d.into();
    }
    if let Some(h) = b.hidden {
        if !admin_of(&p, &pr) {
            return Err(forbidden(
                "only the owner or the person who made the project hides it",
            ));
        }
        pr.hidden = h;
    }
    if let Some(bch) = b.default_branch {
        match pr.repos.as_mut_slice() {
            [r] => r.default_branch = bch,
            _ => return Err(bad("send `repos`: the project has several repositories")),
        }
    }
    if let Some(list) = b.repos {
        if !admin_of(&p, &pr) {
            return Err(forbidden(
                "only the owner or the person who made the project sets its repositories",
            ));
        }
        pr.repos = project_repos(list)?;
    }
    if let Some(w) = b.when_done {
        pr.when_done = w;
    }
    if let Some(h) = b.helpers {
        if !admin_of(&p, &pr) {
            return Err(forbidden(
                "only the owner or the person who made the project changes its subagent settings",
            ));
        }
        if !(1..=ether_data::parts::MOST).contains(&h.at_once) {
            return Err(bad("1, 2 or 3 subagents can work at the same time"));
        }
        pr.helpers = h;
    }
    if let Some(a) = b.agent {
        let mut agent = app
            .spaces
            .get::<Agent>(&t, &a)
            .await?
            .ok_or_else(|| not_found("agent"))?;
        if p.owner {
            assign(&app, &t, &mut agent, &pr.id).await?;
        }
        pr.acts_as = ActsAs::Agent { agent: a };
    }
    if b.acts_as_owner == Some(true) {
        if pr.members.len() > 1 {
            return Err(bad(
                "a project with more than one member acts as an agent, never as a person",
            ));
        }
        pr.acts_as = ActsAs::Owner {
            person: p.id.clone(),
        };
    }
    if let Some(m) = b.add_member {
        if matches!(pr.acts_as, ActsAs::Owner { .. }) {
            return Err(bad(
                "set an agent first: other members must never start runs on the owner's credentials",
            ));
        }
        app.spaces
            .get::<Person>(DEPLOYMENT, &m)
            .await?
            .ok_or_else(|| not_found("person"))?;
        if !pr.members.contains(&m) {
            pr.members.push(m.clone());
        }
        added = Some(m);
    }
    if let Some(m) = b.remove_member {
        if m != p.id && !admin_of(&p, &pr) {
            return Err(forbidden(
                "only the owner or the person who made the project removes other members",
            ));
        }
        if !pr.members.contains(&m) {
            return Err(not_found("member"));
        }
        if pr.members.len() == 1 {
            return Err(bad("a project keeps at least one member"));
        }
        pr.members.retain(|x| *x != m);
    }
    if (b.needs.is_some() || b.prefer_node.is_some()) && !admin_of(&p, &pr) {
        return Err(forbidden(
            "only the owner or the person who made the project sets where its runs go",
        ));
    }
    if let Some(list) = b.trusted_authors {
        if !admin_of(&p, &pr) {
            return Err(forbidden(
                "only the owner or the person who made the project sets its trusted authors",
            ));
        }
        pr.trusted_authors = author_names(list)?;
    }
    if let Some(s) = b.sandbox {
        if !admin_of(&p, &pr) {
            return Err(forbidden(
                "only the owner or the person who made the project sets its sandbox",
            ));
        }
        let limits = app
            .deployment()
            .await?
            .map(|d| d.sandbox_limits)
            .unwrap_or_default();
        pr.sandbox = s.checked(&limits).map_err(bad)?;
    }
    if let Some(n) = b.needs {
        pr.needs = n;
    }
    if let Some(n) = b.prefer_node {
        pr.prefer_node = Some(n).filter(|n| !n.is_empty());
    }
    let saved = save_edit(&app, &t, &before, &pr, b.version).await?;
    if let Some(m) = added {
        ether_work::join::close(&app, &t, &saved.id, &m, true).await?;
    }
    // The events of a repository that is new in the list count from now.
    let had = |r: &ProjectRepo| {
        before
            .repos
            .iter()
            .any(|o| o.host == r.host && o.name.eq_ignore_ascii_case(&r.name))
    };
    for r in saved.repos.iter().filter(|r| !had(r)) {
        let id = ether_data::types::watermark_id(&saved.id, r.host, &r.name);
        let at = now_ms();
        app.spaces.put(&t, &Watermark { id, at, from: at }).await?;
    }
    Ok(Json(saved))
}

/// Archives a project: it becomes read-only and leaves the main project
/// list. Nothing is deleted; its threads, work items and search stay. Only
/// the owner of the deployment or the person who made the project archives
/// it, and only while none of its threads works.
#[utoipa::path(post, path = "/projects/{id}/archive", tag = "projects", params(("id" = String, Path)),
    responses((status = 200, body = Project), (status = 403, body = ApiError), (status = 409, body = ApiError)))]
async fn archive_project(State(app): S, p: Me, Path(id): Path<String>) -> R<Project> {
    Ok(Json(archive(&app, &p, &id).await?))
}

/// Unarchives a project: it is writable again and back in the main list.
#[utoipa::path(post, path = "/projects/{id}/unarchive", tag = "projects", params(("id" = String, Path)),
    responses((status = 200, body = Project), (status = 403, body = ApiError)))]
async fn unarchive_project(State(app): S, p: Me, Path(id): Path<String>) -> R<Project> {
    let t = team(&app).await?;
    let mut pr = app
        .spaces
        .get::<Project>(&t, &id)
        .await?
        .ok_or_else(|| not_found("project"))?;
    if !admin_of(&p, &pr) {
        return Err(forbidden(
            "only the owner or the person who made the project unarchives it",
        ));
    }
    pr.archived = None;
    app.spaces.put(&t, &pr).await?;
    Ok(Json(pr))
}
