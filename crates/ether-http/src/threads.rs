//! Who may read a thread, where a new one goes, and a thread as its page
//! shows it.

use axum::http::StatusCode;
use ether_core::Core;
use ether_core::spaces::SpaceError;
use ether_core::work;
use ether_data::types::{
    ArchivedThread, HelperInfo, Message, ParentThread, Person, Project, Run, Step, Thread,
    ThreadRepo, WorkItem, check_repos,
};
use ether_data::util::repo_name;
use serde::Serialize;
use utoipa::ToSchema;

use crate::fail::{Fail, bad, forbidden, not_found, writable};
use crate::projects::{may_read, readable_project, team};

/// A thread that `p` may read: in the team space or their own, and of a
/// project that they are a member of.
pub async fn readable_thread(
    app: &Core,
    p: &Person,
    space: &str,
    id: &str,
) -> Result<Thread, Fail> {
    let t = team(app).await?;
    if !app.can_see(p, space, &t) {
        return Err(forbidden("this space is private"));
    }
    let thread = app
        .spaces
        .get::<Thread>(space, id)
        .await?
        .ok_or_else(|| not_found("thread"))?;
    may_read(app, p, thread.project.as_deref()).await?;
    Ok(thread)
}

#[derive(Serialize, ToSchema)]
pub struct ThreadView {
    pub thread: Thread,
    /// The person who asks archived it, and nothing happened in it since.
    pub archived: bool,
    pub messages: Vec<Message>,
    pub run: Option<Run>,
    pub steps: Vec<Step>,
    pub project: Option<Project>,
    pub work_item: Option<WorkItem>,
    /// The agents that help the one of this thread, in the order of their
    /// start.
    pub helpers: Vec<HelperInfo>,
    /// For the thread of a helper: the thread that it works for.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent: Option<ParentThread>,
    /// Public hosts refused by the node when this run failed.
    #[serde(default)]
    pub refused_public_hosts: Vec<RefusedPublicHost>,
}

#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct RefusedPublicHost {
    pub host: String,
    pub open: bool,
    pub locked: bool,
    pub can_allow: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preset: Option<String>,
}

pub async fn thread_view(
    app: &Core,
    p: &Person,
    space: &str,
    id: &str,
) -> Result<ThreadView, Fail> {
    let t = team(app).await?;
    let thread = readable_thread(app, p, space, id).await?;
    let messages = app.spaces.every::<Message>(space, Some(id)).await?;
    let run = match &thread.run {
        Some(r) => app.spaces.get::<Run>(space, r).await?,
        None => None,
    };
    let steps = match &thread.run {
        Some(r) => app.spaces.list::<Step>(space, Some(r)).await?,
        None => Vec::new(),
    };
    let project = match &thread.project {
        Some(pid) => app.spaces.get::<Project>(&t, pid).await?,
        None => None,
    };
    let work_item = match &thread.work_item {
        Some(w) => app.spaces.get::<WorkItem>(&t, w).await?,
        None => None,
    };
    let archived = match app.spaces.get::<ArchivedThread>(&p.space, id).await {
        Ok(mark) => mark.is_some_and(|a| a.holds(&thread)),
        // A personal space can be paused while the team space is on.
        Err(SpaceError::Unavailable(_)) => false,
        Err(e) => return Err(e.into()),
    };
    let helpers = work::helper_infos(app, space, id).await?;
    let parent = work::parent_of(app, &thread).await?;
    Ok(ThreadView {
        helpers,
        parent,
        archived,
        thread,
        messages,
        run,
        steps,
        project,
        work_item,
        refused_public_hosts: Vec::new(),
    })
}

/// Where a new thread of `p` goes: its space, its project, and for a
/// personal thread its repositories. An error if `p` may not start one
/// there.
pub async fn place_of(
    app: &Core,
    p: &Person,
    project: Option<&str>,
    agent: Option<&str>,
    repos: &[ThreadRepo],
) -> Result<(String, Option<Project>, Vec<ThreadRepo>), Fail> {
    let (space, project) = match project {
        Some(id) if !id.starts_with("me-") => {
            let (t, pr) = readable_project(app, p, id).await?;
            writable(&pr)?;
            (t, Some(pr))
        }
        _ => {
            // A company's servers hold everyone's space (Entra sign-in).
            if !app.company() && p.space_nodes.as_ref().is_some_and(|l| l.is_empty()) {
                return Err(Fail::new(
                    StatusCode::CONFLICT,
                    "no_space_node",
                    "no node holds your personal space yet: in Settings, My devices, let a node hold it",
                ));
            }
            (p.space.clone(), None)
        }
    };
    if let Some(a) = agent {
        let Some(pr) = &project else {
            return Err(bad(
                "an agent works in a project only: choose a project, or leave out the agent",
            ));
        };
        work::agent_of(app, &space, a, pr).await?;
    }
    if project.is_some() {
        return Ok((space, project, Vec::new()));
    }
    let mut repos = repos.to_vec();
    for r in &mut repos {
        r.name = repo_name(&r.name);
    }
    check_repos(repos.iter().map(|r| r.name.as_str())).map_err(bad)?;
    Ok((space, None, repos))
}
