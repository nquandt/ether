//! Making a project and archiving it.

use axum::http::StatusCode;
use ether_core::Core;
use ether_data::model::Query;
use ether_data::types::*;
use ether_data::util::{now_ms, repo_name};
use ether_http::projects::{admin_of, team};
use ether_http::{Fail, bad, forbidden, not_found};
use serde::Deserialize;
use utoipa::ToSchema;

#[derive(Deserialize, ToSchema)]
pub struct NewProject {
    pub name: String,
    pub key: Option<String>,
    /// The project's repositories: at least one, at most 20, each with a
    /// folder name (the last part of its name) of its own.
    #[serde(default)]
    pub repos: Vec<NewRepo>,
    /// `host`, `repo` and `default_branch`: one repository, for a client of
    /// an older version that sends no `repos`.
    pub host: Option<GitHost>,
    pub repo: Option<String>,
    pub default_branch: Option<String>,
    /// An agent ID; none means the project acts as its owner.
    pub agent: Option<String>,
}

/// A repository as a person gives it.
#[derive(Deserialize, ToSchema)]
pub struct NewRepo {
    pub host: GitHost,
    /// `owner/name` on GitHub; `project/repo` or `organization/project/repo`
    /// on Azure DevOps.
    pub name: String,
    /// `main` if it is left out.
    pub default_branch: Option<String>,
}

/// The list of a project, checked.
pub fn project_repos(list: Vec<NewRepo>) -> Result<Vec<ProjectRepo>, Fail> {
    let repos: Vec<ProjectRepo> = list
        .into_iter()
        .map(|r| ProjectRepo {
            host: r.host,
            name: repo_name(&r.name),
            default_branch: r
                .default_branch
                .map(|b| b.trim().to_string())
                .filter(|b| !b.is_empty())
                .unwrap_or_else(|| "main".into()),
        })
        .collect();
    if repos.is_empty() {
        return Err(bad("a project needs a repository"));
    }
    check_repos(repos.iter().map(|r| r.name.as_str())).map_err(bad)?;
    Ok(repos)
}

/// Adds `project` to the agent's projects, if it is not there: the owner of
/// the deployment assigns the agent when they set it on a project.
pub async fn assign(app: &Core, t: &str, agent: &mut Agent, project: &str) -> Result<(), Fail> {
    if !agent.projects.iter().any(|x| x == project) {
        agent.projects.push(project.to_string());
        app.spaces.put(t, &*agent).await?;
    }
    Ok(())
}

/// Makes the project with the ID `id`, once: a step that runs again finds
/// the project of its first run.
pub async fn make_project(
    app: &Core,
    p: &Person,
    b: NewProject,
    id: String,
) -> Result<Project, Fail> {
    let t = team(app).await?;
    if let Some(made) = app.spaces.get::<Project>(&t, &id).await? {
        return Ok(made);
    }
    let d = app
        .deployment()
        .await?
        .ok_or_else(|| not_found("deployment"))?;
    let mut agent = None;
    let acts_as = match b.agent {
        Some(a) => {
            agent = Some(
                app.spaces
                    .get::<Agent>(&t, &a)
                    .await?
                    .ok_or_else(|| not_found("agent"))?,
            );
            ActsAs::Agent { agent: a }
        }
        None if d.mode == Some(Mode::Team) => {
            return Err(bad("in a team, a project acts as an agent: choose one"));
        }
        None => ActsAs::Owner {
            person: p.id.clone(),
        },
    };
    let mut list = b.repos;
    if let (true, Some(name)) = (list.is_empty(), b.repo) {
        list.push(NewRepo {
            host: b.host.unwrap_or(GitHost::Github),
            name,
            default_branch: b.default_branch,
        });
    }
    let repos = project_repos(list)?;
    let key = b
        .key
        .filter(|k| !k.trim().is_empty())
        .unwrap_or_else(|| {
            b.name
                .chars()
                .filter(|c| c.is_ascii_alphabetic())
                .take(3)
                .collect::<String>()
        })
        .to_uppercase();
    let project = Project {
        version: 0,
        id,
        space: t.clone(),
        name: b.name.trim().into(),
        key,
        repos,
        acts_as,
        members: vec![p.id.clone()],
        next_item: 1,
        created: now_ms(),
        archived: None,
        git: None,
        needs: Default::default(),
        prefer_node: None,
        trusted_authors: Vec::new(),
        when_done: WhenDone::default(),
        sandbox: Default::default(),
        helpers: Default::default(),
        description: String::new(),
        hidden: false,
        work_source: None,
    };
    app.spaces.put(&t, &project).await?;
    // The owner assigns the agent at once; for anyone else, an owner adds
    // the project on the agent's page before the agent runs in it.
    if let (Some(a), true) = (agent.as_mut(), p.owner) {
        assign(app, &t, a, &project.id).await?;
    }
    Ok(project)
}

/// Archives the project, for the owner or the person who made it. Refused
/// while one of its threads works.
pub async fn archive(app: &Core, p: &Person, id: &str) -> Result<Project, Fail> {
    let t = team(app).await?;
    let mut pr = app
        .spaces
        .get::<Project>(&t, id)
        .await?
        .ok_or_else(|| not_found("project"))?;
    if !admin_of(p, &pr) {
        return Err(forbidden(
            "only the owner or the person who made the project archives it",
        ));
    }
    if pr.archived.is_some() {
        return Ok(pr);
    }
    let q = Query::List {
        kind: "thread".into(),
        parent: None,
        after: None,
        limit: Some(10_000),
        desc: true,
    };
    let working = app
        .spaces
        .list_q::<Thread>(&t, q)
        .await?
        .into_iter()
        // A helper stops with the thread that it works for.
        .filter(|th| th.project.as_deref() == Some(id) && th.works() && th.helper.is_none())
        .count();
    if working > 0 {
        let what = if working == 1 {
            "1 thread still works".to_string()
        } else {
            format!("{working} threads still work")
        };
        return Err(Fail::new(
            StatusCode::CONFLICT,
            "refused",
            format!("{what} in this project: stop it first, then archive"),
        ));
    }
    pr.archived = Some(now_ms());
    app.spaces.put(&t, &pr).await?;
    Ok(pr)
}
