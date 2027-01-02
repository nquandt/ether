//! Who may read a thread, where a new one goes, and a thread as its page
//! shows it.

use axum::http::StatusCode;
use ether_core::Core;
use ether_core::spaces::SpaceError;
use ether_core::work;
use ether_data::types::{
    ArchivedThread, ChatLink, HelperInfo, Message, ParentThread, Person, Project, Run, Step,
    Thread, ThreadEvent, ThreadRepo, ThreadState, WorkItem, check_repos,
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
    /// The newest 50 metadata changes, newest first.
    #[serde(default)]
    pub events: Vec<ThreadEvent>,
    pub run: Option<Run>,
    /// The newest 500 steps; older steps are counted in `older_steps`.
    pub steps: Vec<Step>,
    /// The number of earlier steps omitted from `steps`.
    pub older_steps: usize,
    /// The time of the step immediately before the visible steps, for timing
    /// the first visible step without its earlier history.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_step_created: Option<u64>,
    /// The sandbox location line, which may be older than the visible steps.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub setup_location: Option<String>,
    /// Whether any step in this run is a failed command.
    #[serde(skip)]
    #[schema(ignore)]
    pub has_failed_command: bool,
    pub project: Option<Project>,
    pub work_item: Option<WorkItem>,
    /// The agents that help the one of this thread, in the order of their
    /// start.
    pub helpers: Vec<HelperInfo>,
    /// For the thread of a subagent: the thread that it works for.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent: Option<ParentThread>,
    /// The Assistant chat that started this thread. When it cannot be read,
    /// only `private` is set.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub started_from: Option<StartedFrom>,
    /// Threads started from this chat, newest first and readable now.
    pub started: Vec<StartedThread>,
    /// Public hosts refused by the node when this run failed.
    #[serde(default)]
    pub refused_public_hosts: Vec<RefusedPublicHost>,
}

#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct StartedFrom {
    pub private: bool,
    /// Whether this thread was copied from the private source.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub copy: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub space: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
}

#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct StartedThread {
    pub id: String,
    pub space: String,
    pub title: String,
    pub state: ThreadState,
    /// This destination is a copy rather than a thread started from the chat.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub copy: bool,
    /// The project name for a copy, only when its reader can still open it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project_name: Option<String>,
}

#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct RefusedPublicHost {
    pub host: String,
    pub open: bool,
    pub locked: bool,
    pub can_allow: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preset: Option<String>,
}

/// Resolve the private source link only after checking that the reader can
/// still open the source chat. Missing, closed and unreadable chats all have
/// the same opaque result.
async fn started_from(
    app: &Core,
    p: &Person,
    thread: &Thread,
) -> Result<Option<StartedFrom>, Fail> {
    if !thread.from_chat {
        return Ok(None);
    }
    let copied = app
        .spaces
        .every::<ThreadEvent>(&thread.space, Some(&thread.id))
        .await?
        .iter()
        .any(|event| event.field == "copied");
    let team_space = team(app).await?;
    let mut spaces = vec![p.space.as_str()];
    if team_space != p.space {
        spaces.push(&team_space);
    }
    for source_space in spaces {
        let Ok(Some(link)) = app.spaces.get::<ChatLink>(source_space, &thread.id).await else {
            continue;
        };
        if link.space != thread.space {
            continue;
        }
        let Ok(source) = readable_thread(app, p, source_space, &link.parent).await else {
            continue;
        };
        if source.space != source_space {
            continue;
        }
        if source.quick && !source.expires.is_some_and(|expires| expires > app.now()) {
            continue;
        }
        return Ok(Some(StartedFrom {
            private: false,
            copy: link.copy || copied,
            space: Some(source.space),
            id: Some(source.id),
            title: Some(source.title),
        }));
    }
    Ok(Some(StartedFrom {
        private: true,
        copy: copied,
        space: None,
        id: None,
        title: None,
    }))
}

/// The links out of a chat are resolved at read time. A link remains in the
/// source space, but disappears from this answer as soon as its destination
/// is deleted or no longer readable.
async fn started(app: &Core, p: &Person, thread: &Thread) -> Vec<StartedThread> {
    if thread.quick && !thread.expires.is_some_and(|expires| expires > app.now()) {
        return Vec::new();
    }
    let Ok(mut links) = app
        .spaces
        .every::<ChatLink>(&thread.space, Some(&thread.id))
        .await
    else {
        return Vec::new();
    };
    links.sort_by_key(|link| std::cmp::Reverse((link.created, link.id.clone())));
    let mut out = Vec::new();
    for link in links {
        let Ok(target) = readable_thread(app, p, &link.space, &link.id).await else {
            continue;
        };
        if target.space != link.space {
            continue;
        }
        let project_name = if link.copy {
            match target.project.as_deref() {
                Some(project) => app
                    .spaces
                    .get::<Project>(&target.space, project)
                    .await
                    .ok()
                    .flatten()
                    .map(|project| project.name),
                None => None,
            }
        } else {
            None
        };
        out.push(StartedThread {
            id: target.id,
            space: target.space,
            title: target.title,
            state: target.state,
            copy: link.copy,
            project_name,
        });
    }
    out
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
    let mut events = app.spaces.every::<ThreadEvent>(space, Some(id)).await?;
    events.sort_by_key(|event| std::cmp::Reverse((event.at, event.id.clone())));
    events.truncate(50);
    let run = match &thread.run {
        Some(r) => app.spaces.get::<Run>(space, r).await?,
        None => None,
    };
    let all_steps = match &thread.run {
        Some(r) => app.spaces.every::<Step>(space, Some(r)).await?,
        None => Vec::new(),
    };
    let has_failed_command = all_steps
        .iter()
        .any(|step| step.kind == ether_data::types::StepKind::Error && step.command.is_some());
    let setup_location = run
        .as_ref()
        .and_then(|run| run.start.as_ref())
        .and_then(|start| {
            all_steps
                .iter()
                .find(|step| {
                    step.seq == start.at && step.kind == ether_data::types::StepKind::Setup
                })
                .map(|step| step.title.clone())
        });
    let first_visible = all_steps.len().saturating_sub(500);
    let older_steps = first_visible;
    let previous_step_created = first_visible
        .checked_sub(1)
        .and_then(|i| all_steps.get(i))
        .map(|step| step.created);
    let steps = all_steps.into_iter().skip(first_visible).collect();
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
    let started_from = started_from(app, p, &thread).await?;
    let started = started(app, p, &thread).await;
    Ok(ThreadView {
        helpers,
        parent,
        started_from,
        started,
        archived,
        thread,
        messages,
        events,
        run,
        steps,
        older_steps,
        previous_step_created,
        setup_location,
        has_failed_command,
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
