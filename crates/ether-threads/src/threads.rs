//! The threads of a person and of their projects: the lists, a new thread, its
//! messages, its PR, and its stop.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, RawQuery, State};
use axum::http::StatusCode;
use futures_util::{StreamExt, TryStreamExt, stream};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use crate::progress::{self, Progress};
use crate::{S, Threads};
use ether_api::setup::ApiError;
use ether_core::Core;
use ether_core::spaces::SpaceError;
use ether_data::model::{Obj, Query};
use ether_data::types::*;
use ether_data::util::{new_id, now_ms};
use ether_http::projects::{in_readable, member_project, readable_ids, readable_project};
use ether_http::threads::{RefusedPublicHost, ThreadView, place_of};
use ether_http::{Fail, Me, R, bad, writable};

pub(crate) async fn thread_view(
    app: &Threads,
    p: &ether_data::types::Person,
    space: &str,
    id: &str,
) -> Result<ThreadView, Fail> {
    let mut view = ether_http::threads::thread_view(app, p, space, id).await?;
    let Some(run) = &view.run else {
        return Ok(view);
    };
    let failed_setup = run.start.as_ref().is_some_and(|start| {
        start
            .steps
            .iter()
            .any(|step| step.state == ether_data::start_steps::StartState::Failed)
    });
    let failed_command = !failed_setup && view.has_failed_command;
    if !failed_setup && !failed_command {
        return Ok(view);
    }
    let records = app.spaces.every::<EgressCall>(space, Some(&run.id)).await?;
    let mut hosts = Vec::new();
    for record in records
        .into_iter()
        .filter(|record| record.result == "refused: public host")
    {
        if hosts.len() == 20 {
            break;
        }
        if !hosts.contains(&record.host) {
            hosts.push(record.host);
        }
    }
    if hosts.is_empty() {
        return Ok(view);
    }
    let statuses = match app
        .refused_hosts
        .status(&hosts, run.project.as_deref())
        .await
    {
        Ok(statuses) => statuses,
        Err(error) => {
            ether_data::log::log_line(&format!(
                "thread refused-host settings were not available: {error:?}"
            ));
            return Ok(view);
        }
    };
    let project = if p.owner {
        if let Some(id) = run.project.as_deref() {
            match app.deployment().await {
                Ok(deployment) => {
                    let team = deployment.map(|d| d.team_space).unwrap_or_default();
                    match app.spaces.get::<Project>(&team, id).await {
                        Ok(Some(project)) if project.archived.is_none() => {
                            Some((project.id, project.name))
                        }
                        Ok(_) => None,
                        Err(error) => {
                            ether_data::log::log_line(&format!(
                                "thread refused-host project was not available: {error:?}"
                            ));
                            None
                        }
                    }
                }
                Err(error) => {
                    ether_data::log::log_line(&format!(
                        "thread refused-host deployment was not available: {error:?}"
                    ));
                    None
                }
            }
        } else {
            None
        }
    } else {
        None
    };
    for (host, status) in hosts.into_iter().zip(statuses) {
        if !status.eligible {
            continue;
        }
        view.refused_public_hosts.push(RefusedPublicHost {
            host,
            open: status.open,
            locked: status.locked,
            can_allow: p.owner && !status.open && !status.locked && status.can_allow,
            project_id: project.as_ref().map(|(id, _)| id.clone()),
            project_name: project.as_ref().map(|(_, name)| name.clone()),
            preset: status.preset,
        });
    }
    Ok(view)
}

pub fn routes() -> OpenApiRouter<Arc<Threads>> {
    OpenApiRouter::new()
        .routes(routes!(threads, new_thread))
        .routes(routes!(get_thread))
        .routes(routes!(patch_thread))
        .routes(routes!(project_tags))
        .routes(routes!(space_tags))
        .routes(routes!(post_message))
        .routes(routes!(archive_thread))
        .routes(routes!(unarchive_thread))
        .routes(routes!(stop_thread))
        .routes(routes!(open_thread_pr))
}

#[derive(IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ThreadFilter {
    /// Only the threads of this project (or a personal space ID).
    pub project: Option<String>,
    /// Include subagents whose parent is in the list. Older clients omit this.
    pub subagents: Option<bool>,
    /// Require every listed tag (may be repeated).
    pub tag: Option<Vec<String>>,
}

fn thread_filter(raw: Option<&str>) -> Result<ThreadFilter, Fail> {
    let (mut project, mut subagents, mut tag) = (None, None, Vec::new());
    for (key, value) in url::form_urlencoded::parse(raw.unwrap_or_default().as_bytes()) {
        match key.as_ref() {
            "project" => project = Some(value.into_owned()),
            "subagents" => {
                subagents = Some(
                    value
                        .parse()
                        .map_err(|_| bad("subagents must be true or false"))?,
                )
            }
            "tag" => tag.push(value.into_owned()),
            _ => {}
        }
    }
    Ok(ThreadFilter {
        project,
        subagents,
        tag: (!tag.is_empty()).then_some(tag),
    })
}

/// A thread as one person sees it in a list.
#[derive(Serialize, ToSchema)]
pub struct ListedThread {
    #[serde(flatten)]
    pub thread: Thread,
    /// The person archived it, and nothing happened in it since. Only this
    /// person's lists leave it out.
    pub archived: bool,
    #[serde(flatten)]
    pub progress: Progress,
}

/// The most threads of one space in a list, without their subagents.
const MOST_LISTED: usize = 200;

/// How many pages of threads a list reads at most.
const MOST_PAGES: usize = 10;

/// The newest threads of a space that lists show, and its subagents. None in
/// place of these if the space has more threads than were read: then ask for
/// those of each parent. A subagent takes the place of no thread.
async fn listed(app: &Core, space: &str) -> Result<(Vec<Thread>, Option<Vec<Thread>>), SpaceError> {
    const PAGE: usize = 500;
    let (mut roots, mut subagents) = (Vec::new(), Vec::new());
    let (mut after, mut after_id) = (None, None);
    let mut all = false;
    for _ in 0..MOST_PAGES {
        let q = Query::List {
            kind: Thread::KIND.into(),
            parent: None,
            after,
            after_id,
            limit: Some(PAGE as i64),
            desc: true,
        };
        let rows = app.spaces.first_q::<serde_json::Value>(space, q).await?;
        all = rows.len() < PAGE;
        after = rows.last().and_then(|r| r["updated"].as_i64());
        after_id = rows.last().and_then(|r| r["id"].as_str().map(Into::into));
        for t in rows
            .into_iter()
            .filter_map(|r| serde_json::from_value::<Thread>(r).ok())
        {
            if !t.unlisted() {
                roots.push(t);
            } else if t.helper.is_some() {
                subagents.push(t);
            }
        }
        if all || after.is_none() || roots.len() >= MOST_LISTED {
            break;
        }
    }
    roots.truncate(MOST_LISTED);
    Ok((roots, all.then_some(subagents)))
}

#[utoipa::path(get, path = "/threads", tag = "threads", params(ThreadFilter),
    responses((status = 200, body = Vec<ListedThread>)))]
async fn threads(State(app): S, p: Me, RawQuery(raw): RawQuery) -> R<Vec<ListedThread>> {
    let f = thread_filter(raw.as_deref())?;
    let ids = readable_ids(&app, &p).await?;
    let mut out = Vec::new();
    let mut subagents = std::collections::HashMap::new();
    for space in app.spaces_of(&p).await? {
        if let Some(pr) = &f.project
            && pr.starts_with("me-")
            && *pr != space
        {
            continue;
        }
        match listed(&app, &space).await {
            Ok((roots, seen)) => {
                out.extend(roots);
                subagents.insert(space, seen);
            }
            // A personal space can be paused while the team space is on.
            Err(SpaceError::Unavailable(_)) if space == p.space => {}
            Err(e) => return Err(e.into()),
        }
    }
    if let Some(pr) = &f.project
        && !pr.starts_with("me-")
    {
        out.retain(|t| t.project.as_deref() == Some(pr));
    }
    // Only the threads of the projects that the person may read.
    out.retain(|t| in_readable(t.project.as_deref(), &ids));
    let tags = clean_tags(f.tag.as_deref().unwrap_or_default())?;
    out.retain(|thread| has_tags(&thread.tags, &tags));
    out.sort_by_key(|t| std::cmp::Reverse(t.updated));

    let marks: std::collections::BTreeMap<String, ArchivedThread> =
        match app.spaces.every::<ArchivedThread>(&p.space, None).await {
            Ok(l) => l.into_iter().map(|a| (a.id.clone(), a)).collect(),
            Err(SpaceError::Unavailable(_)) => Default::default(),
            Err(e) => return Err(e.into()),
        };
    let parent_archive: std::collections::HashMap<(String, String), bool> = out
        .iter()
        .map(|parent| {
            (
                (parent.space.clone(), parent.id.clone()),
                marks.get(&parent.id).is_some_and(|mark| mark.holds(parent)),
            )
        })
        .collect();
    if f.subagents.unwrap_or(false) {
        // Only those of the threads that are in the list: one whose parent
        // the person cannot read is in no list.
        let mut children = Vec::new();
        for (space, seen) in subagents {
            match seen {
                Some(seen) => children.extend(seen),
                None => {
                    let parents: Vec<String> = out
                        .iter()
                        .filter(|t| t.space == space)
                        .map(|t| t.id.clone())
                        .collect();
                    let (spaces, space) = (&app.spaces, &space);
                    let lists: Vec<Vec<Thread>> = stream::iter(parents)
                        .map(|id| async move { spaces.every(space, Some(&id)).await })
                        .buffered(8)
                        .try_collect()
                        .await?;
                    children.extend(lists.into_iter().flatten());
                }
            }
        }
        let parents: std::collections::HashMap<(&str, &str), &Thread> = out
            .iter()
            .map(|t| ((t.space.as_str(), t.id.as_str()), t))
            .collect();
        children.retain(|c| {
            c.helper
                .as_ref()
                .and_then(|h| parents.get(&(c.space.as_str(), h.parent.as_str())))
                .is_some_and(|parent| c.project == parent.project)
        });
        out.extend(children);
        out.sort_by_key(|t| std::cmp::Reverse(t.updated));
    }
    let mut runs = progress::of_threads(&app, &out).await?;
    let out = out
        .into_iter()
        .map(|thread| ListedThread {
            archived: if let Some(helper) = &thread.helper {
                parent_archive
                    .get(&(thread.space.clone(), helper.parent.clone()))
                    .copied()
                    .unwrap_or(false)
            } else {
                marks.get(&thread.id).is_some_and(|a| a.holds(&thread))
            },
            progress: thread
                .run
                .as_ref()
                .and_then(|r| runs.remove(r))
                .unwrap_or_default(),
            thread,
        })
        .collect();
    Ok(Json(out))
}

/// Archives a thread for the person who asks: it leaves their lists until
/// something new happens in it. Nothing is deleted, search still finds it,
/// and other people keep it in their lists.
#[utoipa::path(post, path = "/s/{space}/threads/{id}/archive", tag = "threads",
    params(("space" = String, Path), ("id" = String, Path)),
    responses((status = 200, body = ThreadView), (status = 409, body = ApiError)))]
async fn archive_thread(
    State(app): S,
    p: Me,
    Path((space, id)): Path<(String, String)>,
) -> R<ThreadView> {
    let mut view = thread_view(&app, &p, &space, &id).await?;
    if view.thread.works() {
        return Err(Fail::new(
            StatusCode::CONFLICT,
            "refused",
            "this thread still works or waits for an answer: stop it first, then archive",
        ));
    }
    let mark = ArchivedThread {
        id,
        space,
        seen: view.thread.updated,
        at: now_ms(),
    };
    app.spaces.put(&p.space, &mark).await?;
    view.archived = true;
    Ok(Json(view))
}

/// Puts an archived thread back in the lists of the person who asks.
#[utoipa::path(post, path = "/s/{space}/threads/{id}/unarchive", tag = "threads",
    params(("space" = String, Path), ("id" = String, Path)),
    responses((status = 200, body = ThreadView)))]
async fn unarchive_thread(
    State(app): S,
    p: Me,
    Path((space, id)): Path<(String, String)>,
) -> R<ThreadView> {
    let mut view = thread_view(&app, &p, &space, &id).await?;
    let cmd = ether_data::model::Cmd::Delete {
        kind: ArchivedThread::KIND.into(),
        id,
    };
    app.spaces.write(&p.space, cmd).await?;
    view.archived = false;
    Ok(Json(view))
}

#[derive(Deserialize, ToSchema)]
pub struct NewThread {
    /// A project ID; none means the person's own space.
    pub project: Option<String>,
    /// For a personal thread: the repositories to work on, at most 20, each
    /// with a folder name (the last part of its name) of its own.
    #[serde(default)]
    pub repos: Vec<ThreadRepo>,
    /// One GitHub repository (`owner/name`), for a client of an older version
    /// that sends no `repos`.
    pub repo: Option<String>,
    pub text: String,
    /// A model backend for a personal thread; else the first one.
    pub backend: Option<String>,
    pub model: Option<String>,
    pub from: Option<String>,
    /// For a project thread: the agent that works in it, one that has the
    /// project in its list. None: the agent of the project.
    pub agent: Option<String>,
}

#[utoipa::path(post, path = "/threads", tag = "threads", request_body = NewThread,
    responses((status = 200, body = ThreadView)))]
async fn new_thread(State(app): S, p: Me, Json(b): Json<NewThread>) -> R<ThreadView> {
    let text = b.text.trim();
    if text.is_empty() {
        return Err(bad("describe the task"));
    }
    let mut repos = b.repos.clone();
    if let (true, Some(name)) = (repos.is_empty(), b.repo.filter(|r| r.contains('/'))) {
        repos.push(ThreadRepo {
            host: GitHost::Github,
            name,
        });
    }
    let (space, project, repos) =
        place_of(&app, &p, b.project.as_deref(), b.agent.as_deref(), &repos).await?;
    let title = ether_data::util::title_of(text);
    let now = now_ms();
    let thread = Thread {
        source: None,
        id: new_id("th"),
        space: space.clone(),
        project: project.as_ref().map(|x| x.id.clone()),
        repos,
        title,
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
        created: now,
        updated: now,
        quick: false,
        expires: None,
        context: None,
        agent: b.agent,
        imported: None,
        local: None,
        from_chat: false,
        helper: None,
    };
    app.spaces.put(&space, &thread).await?;
    app.add_message(
        &space,
        &thread.id,
        AuthorKind::Person,
        &p.id,
        &p.name,
        text,
        b.from.clone(),
    )
    .await?;
    ether_runs::start_run(&app, &p, &space, &thread.id, b.backend, b.model).await?;
    Ok(Json(thread_view(&app, &p, &space, &thread.id).await?))
}

#[utoipa::path(get, path = "/s/{space}/threads/{id}", tag = "threads",
    params(("space" = String, Path), ("id" = String, Path)), responses((status = 200, body = ThreadView)))]
async fn get_thread(
    State(app): S,
    p: Me,
    Path((space, id)): Path<(String, String)>,
) -> R<ThreadView> {
    Ok(Json(thread_view(&app, &p, &space, &id).await?))
}

#[derive(Clone, Deserialize, ToSchema)]
pub struct ThreadDetailsPatch {
    /// A one-line title of 1 to 200 characters.
    pub title: Option<String>,
    /// Plain text, at most 4,000 characters.
    pub note: Option<String>,
    /// Replaces the tags; at most 20 unique tags of 1 to 40 characters.
    pub tags: Option<Vec<String>>,
    /// The tags when the person opened the form. A tag that came after that,
    /// from an agent or another person, stays. Without it, `tags` is the whole
    /// list.
    pub tags_before: Option<Vec<String>>,
    /// Replaces the links; at most 20 HTTP or HTTPS addresses of 2,000
    /// characters, each with a text of at most 200 characters.
    pub links: Option<Vec<ThreadLink>>,
}

/// The most titles of before that a thread keeps: the first one and the newest.
const PAST_TITLES: usize = 20;
const LINK_URL: usize = 2_000;
const LINK_TEXT: usize = 200;

fn past_titles(thread: &Thread) -> Vec<String> {
    let mut past = thread.past_titles.clone();
    if !past.contains(&thread.title) {
        past.push(thread.title.clone());
    }
    if past.len() > PAST_TITLES {
        past.remove(1);
    }
    past
}

fn clean_links(links: Vec<ThreadLink>) -> Result<Vec<ThreadLink>, Fail> {
    if links.len() > 20 {
        return Err(bad("a thread can have at most 20 links"));
    }
    links
        .into_iter()
        .map(|link| {
            let address = link.url.trim();
            if address.chars().count() > LINK_URL {
                return Err(bad(
                    "the address of a link can have at most 2,000 characters",
                ));
            }
            let ok = url::Url::parse(address)
                .is_ok_and(|u| matches!(u.scheme(), "http" | "https") && u.host_str().is_some());
            if !ok || address.contains(char::is_control) {
                return Err(bad("each link must be an HTTP or HTTPS address"));
            }
            let text = link
                .text
                .as_deref()
                .map(str::trim)
                .filter(|t| !t.is_empty());
            if text.is_some_and(|t| t.chars().count() > LINK_TEXT || t.contains(char::is_control)) {
                return Err(bad(
                    "the text of a link must be one line of at most 200 characters",
                ));
            }
            Ok(ThreadLink {
                url: address.into(),
                text: text.map(str::to_string),
            })
        })
        .collect()
}

fn clean_tags(tags: &[String]) -> Result<Vec<String>, Fail> {
    ether_data::types::clean_thread_tags(tags).map_err(bad)
}

fn has_tag(tags: &[String], wanted: &str) -> bool {
    let wanted = wanted.to_lowercase();
    tags.iter().any(|tag| tag.to_lowercase() == wanted)
}

fn has_tags(thread: &[String], wanted: &[String]) -> bool {
    wanted.iter().all(|wanted| has_tag(thread, wanted))
}

#[utoipa::path(patch, path = "/s/{space}/threads/{id}", tag = "threads",
    params(("space" = String, Path), ("id" = String, Path)), request_body = ThreadDetailsPatch,
    responses((status = 200, body = ThreadView), (status = 400, body = ApiError),
        (status = 403, body = ApiError), (status = 404, body = ApiError)))]
async fn patch_thread(
    State(app): S,
    p: Me,
    Path((space, id)): Path<(String, String)>,
    Json(b): Json<ThreadDetailsPatch>,
) -> R<ThreadView> {
    let mut thread = ether_http::threads::readable_thread(&app, &p, &space, &id).await?;
    let tags_before = b.tags_before.clone().unwrap_or_else(|| thread.tags.clone());
    let now = now_ms();
    for attempt in 0..=1 {
        if let Some(project) = &thread.project {
            member_project(&app, &p, project).await?;
        }
        let mut patch = serde_json::Map::new();
        let mut events = Vec::new();
        if let Some(title) = &b.title {
            let title = title.trim();
            let len = title.chars().count();
            if len == 0 || len > 200 || title.contains(char::is_control) {
                return Err(bad("the title must be one line of 1 to 200 characters"));
            }
            if title != thread.title {
                patch.insert("title".into(), serde_json::json!(title));
                patch.insert(
                    "past_titles".into(),
                    serde_json::json!(past_titles(&thread)),
                );
                events.push(thread_event(
                    &thread,
                    &p,
                    now,
                    "title",
                    Vec::new(),
                    Vec::new(),
                ));
            }
        }
        if let Some(note) = &b.note {
            if note.chars().count() > 4_000 {
                return Err(bad("a note can have at most 4,000 characters"));
            }
            if *note != thread.note {
                patch.insert("note".into(), serde_json::json!(note));
                events.push(thread_event(
                    &thread,
                    &p,
                    now,
                    "note",
                    Vec::new(),
                    Vec::new(),
                ));
            }
        }
        let tags = b.tags.as_ref().map(|tags| clean_tags(tags)).transpose()?;
        if let Some(links) = &b.links {
            let links = clean_links(links.clone())?;
            if links != thread.links {
                let added: Vec<_> = links
                    .iter()
                    .filter(|link| !thread.links.contains(link))
                    .map(|link| serde_json::to_value(link).expect("a link serializes"))
                    .collect();
                let removed: Vec<_> = thread
                    .links
                    .iter()
                    .filter(|link| !links.contains(link))
                    .map(|link| serde_json::to_value(link).expect("a link serializes"))
                    .collect();
                patch.insert("links".into(), serde_json::json!(links));
                events.push(thread_event(&thread, &p, now, "links", added, removed));
            }
        }
        let event_data: Vec<_> = events
            .iter()
            .map(|event| serde_json::to_value(event).expect("a thread event serializes"))
            .collect();
        if let Some(tags) = tags {
            let added_by_person: Vec<_> = tags
                .iter()
                .filter(|tag| !has_tag(&tags_before, tag))
                .cloned()
                .collect();
            let mut all = tags;
            for tag in &thread.tags {
                if !has_tag(&tags_before, tag) && !has_tag(&all, tag) {
                    all.push(tag.clone());
                }
            }
            let tags = clean_tags(&all)?;
            let result = app
                .spaces
                .write(
                    &space,
                    ether_data::model::Cmd::ThreadTags {
                        id: id.clone(),
                        expected: thread.tags.clone(),
                        tags,
                        editor: ether_data::model::ThreadTagEditor::Person {
                            person: p.id.clone(),
                            added: added_by_person,
                        },
                        at: now,
                        event_id: new_id("the"),
                        patch: serde_json::Value::Object(patch),
                        events: event_data,
                    },
                )
                .await?;
            if result["state"] == "changed" {
                if attempt == 1 {
                    return Err(Fail::new(
                        StatusCode::CONFLICT,
                        "changed",
                        "The tags changed while you were saving; try again.",
                    ));
                }
                thread = ether_http::threads::readable_thread(&app, &p, &space, &id).await?;
                continue;
            }
        } else if !patch.is_empty() {
            let mut cmds = vec![ether_data::model::Cmd::Patch {
                kind: Thread::KIND.into(),
                id: id.clone(),
                patch: serde_json::Value::Object(patch),
            }];
            cmds.extend(events.iter().map(|event| ether_data::model::Cmd::Insert {
                kind: ThreadEvent::KIND.into(),
                id: event.id.clone(),
                parent: Some(id.clone()),
                sort: event.at as i64,
                data: serde_json::to_value(event).expect("a thread event serializes"),
            }));
            app.spaces
                .write(
                    &space,
                    ether_data::model::Cmd::Batch {
                        cmds,
                        effects: Vec::new(),
                    },
                )
                .await?;
        }
        break;
    }
    Ok(Json(thread_view(&app, &p, &space, &id).await?))
}

fn thread_event(
    thread: &Thread,
    person: &Person,
    at: u64,
    field: &str,
    added: Vec<serde_json::Value>,
    removed: Vec<serde_json::Value>,
) -> ThreadEvent {
    ThreadEvent {
        id: new_id("the"),
        thread: thread.id.clone(),
        who: person.id.clone(),
        at,
        field: field.into(),
        run: None,
        worker: None,
        added,
        removed,
    }
}

#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct TagCount {
    pub tag: String,
    pub count: usize,
}

async fn tags_of(app: &Core, space: &str, project: Option<&str>) -> Result<Vec<TagCount>, Fail> {
    let threads = app.spaces.every::<Thread>(space, None).await?;
    let mut tags = std::collections::BTreeMap::<String, (String, usize)>::new();
    for thread in threads
        .into_iter()
        .filter(|thread| project.is_none_or(|project| thread.project.as_deref() == Some(project)))
    {
        for tag in thread.tags {
            let key = tag.to_lowercase();
            let entry = tags.entry(key).or_insert_with(|| (tag.clone(), 0));
            entry.1 += 1;
        }
    }
    Ok(tags
        .into_values()
        .map(|(tag, count)| TagCount { tag, count })
        .collect())
}

#[utoipa::path(get, path = "/projects/{id}/tags", tag = "threads",
    params(("id" = String, Path)), responses((status = 200, body = Vec<TagCount>), (status = 403, body = ApiError)))]
async fn project_tags(State(app): S, p: Me, Path(id): Path<String>) -> R<Vec<TagCount>> {
    let (space, project) = readable_project(&app, &p, &id).await?;
    Ok(Json(tags_of(&app, &space, Some(&project.id)).await?))
}

#[utoipa::path(get, path = "/s/{space}/tags", tag = "threads",
    params(("space" = String, Path)), responses((status = 200, body = Vec<TagCount>), (status = 403, body = ApiError)))]
async fn space_tags(State(app): S, p: Me, Path(space): Path<String>) -> R<Vec<TagCount>> {
    if space != p.space {
        return Err(ether_http::forbidden(
            "you can read tags only in your own space",
        ));
    }
    Ok(Json(tags_of(&app, &space, None).await?))
}

#[derive(Deserialize, ToSchema)]
pub struct NewMessage {
    pub text: String,
    pub from: Option<String>,
    /// An ID that the client makes for this message (at most 64 characters).
    /// A second post with the same ID in the same thread, by the same person,
    /// adds nothing and answers the thread as it is: a client can send a
    /// message again after it lost the answer.
    pub client_id: Option<String>,
}

/// Adds a message. While a run works, the message steers it; else it starts
/// a new run in the same thread. A repeated `client_id` adds nothing.
#[utoipa::path(post, path = "/s/{space}/threads/{id}/messages", tag = "threads",
    params(("space" = String, Path), ("id" = String, Path)), request_body = NewMessage,
    responses((status = 200, body = ThreadView)))]
async fn post_message(
    State(app): S,
    p: Me,
    Path((space, id)): Path<(String, String)>,
    Json(b): Json<NewMessage>,
) -> R<ThreadView> {
    let view = thread_view(&app, &p, &space, &id).await?;
    if let Some(pr) = &view.project {
        writable(pr)?;
    }
    if let Some(why) = view.thread.read_only() {
        return Err(Fail::new(StatusCode::CONFLICT, "refused", why));
    }
    let text = b.text.trim();
    if text.is_empty() {
        return Err(bad("write a message"));
    }
    let client_id = b.client_id.filter(|c| !c.is_empty());
    if let Some(c) = &client_id {
        if c.len() > 64 {
            return Err(bad("client_id is longer than 64 characters"));
        }
        let seen = view
            .messages
            .iter()
            .any(|m| m.author_id == p.id && m.client_id.as_deref() == Some(c.as_str()));
        if seen {
            return Ok(Json(view));
        }
    }
    // Refused, not kept: a message must not act on the computer hours later.
    let terminal = match &view.thread.local {
        Some(l) => Some(app.terminals.terminal(&id, l)?),
        None => None,
    };
    // Such a run has no turn, so nothing would read the message.
    if view
        .run
        .as_ref()
        .is_some_and(|r| r.ship_only && r.state.active())
    {
        return Err(Fail::new(
            StatusCode::CONFLICT,
            "refused",
            "Ether opens the PR of this thread now: send the message again when that is done",
        ));
    }
    let m = Message {
        id: new_id("msg"),
        thread: id.clone(),
        author: AuthorKind::Person,
        author_id: p.id.clone(),
        author_name: p.name.clone(),
        body: text.into(),
        from: b.from,
        client_id,
        created: now_ms(),
        tools: Vec::new(),
    };
    app.put_message(&space, &m).await?;
    if let Some(t) = terminal {
        t.send(ether_api::local::Order::Say { text: text.into() });
        return Ok(Json(thread_view(&app, &p, &space, &id).await?));
    }
    // Read again: the run can have ended since then, and it did not read this
    // message. The next run has the ID that the tick for late messages gives
    // it, so the two never start two runs for one message.
    let run = match &view.run {
        Some(r) => app.spaces.get::<Run>(&space, &r.id).await?,
        None => None,
    };
    match &run {
        None => drop(ether_runs::start_run(&app, &p, &space, &id, None, None).await?),
        Some(r) if !r.state.active() => {
            ether_runs::start_next(&app, &p, r).await?;
        }
        Some(r) if r.state == RunState::NeedsInput => match r.waits_on {
            // The message ends the wait: the run finds it in the thread.
            Some(_) => app.wake_runs.notify_one(),
            None => ether_runs::answer(&app, &space, &r.id, text).await?,
        },
        Some(_) => {}
    }
    Ok(Json(thread_view(&app, &p, &space, &id).await?))
}

/// Opens the PR (or updates the open one) with the changes that the thread
/// keeps. It starts a run that ships them with no turn of the model. For the
/// people who can send a message in the thread. 409 while the thread works,
/// or when it keeps no changes.
#[utoipa::path(post, path = "/s/{space}/threads/{id}/pr", tag = "threads",
    params(("space" = String, Path), ("id" = String, Path)),
    responses((status = 200, body = ThreadView), (status = 403, body = ApiError), (status = 409, body = ApiError)))]
async fn open_thread_pr(
    State(app): S,
    p: Me,
    Path((space, id)): Path<(String, String)>,
) -> R<ThreadView> {
    let view = thread_view(&app, &p, &space, &id).await?;
    if let Some(pr) = &view.project {
        writable(pr)?;
    }
    if let Some(why) = view.thread.read_only() {
        return Err(Fail::new(StatusCode::CONFLICT, "refused", why));
    }
    ether_runs::open_pr(&app, &p, &space, &id)
        .await
        .map_err(|e| match e {
            SpaceError::Refused(w) => Fail::new(StatusCode::CONFLICT, "refused", w),
            e => e.into(),
        })?;
    Ok(Json(thread_view(&app, &p, &space, &id).await?))
}

#[utoipa::path(post, path = "/s/{space}/threads/{id}/stop", tag = "threads",
    params(("space" = String, Path), ("id" = String, Path)), responses((status = 200, body = ThreadView)))]
async fn stop_thread(
    State(app): S,
    p: Me,
    Path((space, id)): Path<(String, String)>,
) -> R<ThreadView> {
    let view = thread_view(&app, &p, &space, &id).await?;
    if let Some(l) = &view.thread.local {
        app.terminals
            .terminal(&id, l)?
            .send(ether_api::local::Order::Stop);
        return Ok(Json(view));
    }
    if let Some(r) = view.run {
        ether_runs::request_stop(&app, &app.wake_runs, &space, &r.id).await?;
    }
    Ok(Json(thread_view(&app, &p, &space, &id).await?))
}
