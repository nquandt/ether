//! Work items from Azure DevOps.
//!
//! A project can take the open work items of an Azure DevOps project
//! ([`WorkSource`]). Each one is a [`WorkItem`] of Ether with a
//! [`ItemSource`]: people and agents work with it as with any other item.
//!
//! **Azure DevOps is correct.** Ether reads the title, the text and the state
//! there and writes them over its copy. It never changes an item there; it
//! only adds comments (those that people and agents write on the item in
//! Ether, and the PR that it opened). Ether has the thread, the PRs, the
//! agent and the cost, which Azure DevOps does not know.
//!
//! **Who reads.** The identity that the project acts as, as for its triggers
//! ([`crate::triggers::Source`]). So the read goes on when no person is
//! signed in, and each member of the project sees what that identity can read
//! there.
//!
//! **When.** The leader of the team space reads every [`EVERY_MS`], and when
//! a person asks. The ID of an item follows from the project and the number
//! there, so two reads at a time make no second copy.
//!
//! **What goes.** An item that is completed there becomes done. An item that
//! no longer fits (it moved, or lost the tag) goes away when nobody in Ether
//! did anything with it; else it stays, as an item of Ether. A read that
//! fails changes nothing: the page of the project says why it failed.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use axum::Json;
use axum::extract::{Path, State};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use crate::api::{ApiError, Fail, Me, R, S, bad, forbidden, readable_project, writable};
use crate::app::{App, key_id, now_ms};
use crate::authors::{clip, one_line};
use crate::html_text::{escape, to_markdown};
use crate::model::{Cmd, NewEffect, insert_cmd, patch_cmd};
use crate::runner::Host;
use crate::spaces::{Res, SpaceError};
use crate::tools::types::WorkComment;
use crate::triggers::{GitHosts, Source, assigned, thread_id};
use crate::types::*;

/// The capability of a node that knows the routes of this module.
pub const CAP_WORK_SOURCE: &str = "work-source/1";

/// The time between two reads of a project's items.
pub const EVERY_MS: u64 = 2 * 60 * 1000;
/// The most open items of a project: the ones that changed last. It is also
/// the most that Azure DevOps gives in one call.
pub const MAX_ITEMS: usize = 200;
/// A completed item that nobody in Ether worked on goes away after this.
const KEEP_DONE_MS: u64 = 14 * 24 * 60 * 60 * 1000;
/// The longest text that Ether takes of an item.
const MAX_BODY: usize = 20_000;
/// A read that takes longer than this did not work.
const TIME_LIMIT: Duration = Duration::from_secs(60);

// ---- What Azure DevOps says ----

/// An item as Azure DevOps has it now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Outside {
    pub number: u64,
    pub kind: String,
    pub title: String,
    pub body: String,
    pub state: String,
    pub column: ItemState,
    pub assigned_to: Option<String>,
    pub created: u64,
    pub changed: u64,
    pub url: String,
}

/// The open items that fit, and whether there are more.
pub struct Open {
    pub items: Vec<Outside>,
    pub more: bool,
}

/// The column of a state category of Azure DevOps. A state of a category that
/// Ether does not know (or could not read) goes by its usual name.
pub fn column(category: Option<&str>, state: &str) -> ItemState {
    match category {
        Some("Proposed") => return ItemState::Todo,
        Some("InProgress") => return ItemState::Doing,
        Some("Resolved") => return ItemState::Review,
        Some("Completed" | "Removed") => return ItemState::Done,
        _ => {}
    }
    match state.to_lowercase().as_str() {
        "new" | "to do" | "proposed" | "approved" => ItemState::Todo,
        "resolved" => ItemState::Review,
        "closed" | "done" | "completed" | "removed" => ItemState::Done,
        _ => ItemState::Doing,
    }
}

/// The state that the board shows. Azure DevOps says when an item is done;
/// Ether knows that a thread works on it, and that a PR waits.
pub fn shown(column: ItemState, thread: bool, prs: &[PrRef]) -> ItemState {
    match column {
        ItemState::Done => ItemState::Done,
        _ if prs.iter().any(|p| p.state == "open") => ItemState::Review,
        ItemState::Todo if thread => ItemState::Doing,
        c => c,
    }
}

/// The name of an item: Azure DevOps itself uses it in GitHub.
pub fn item_key(number: u64) -> String {
    format!("AB#{number}")
}

fn item_id(project: &str, src: &WorkSource, number: u64) -> String {
    let there = src.project.to_lowercase();
    key_id(
        "wi",
        &["azure_devops", project, &there, &number.to_string()],
    )
}

/// A name of the project as a repository name has it, for the connection and
/// for the comments ([`crate::ado::split`] reads the project from it).
fn repo_name(project: &str) -> String {
    let last = project.rsplit('/').next().unwrap_or(project);
    format!("{project}/{last}")
}

/// Where Ether comments about the item: also the source of its thread.
pub fn source_ref(s: &ItemSource) -> SourceRef {
    SourceRef {
        host: s.host,
        repo: repo_name(&s.project),
        kind: EventKind::Issue,
        number: s.number,
        url: s.url.clone(),
    }
}

/// The Azure DevOps projects of the project's repositories.
fn choices(p: &Project) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for r in p.repos.iter().filter(|r| r.host == GitHost::AzureDevops) {
        let Some((name, _)) = r.name.rsplit_once('/') else {
            continue;
        };
        if !out.iter().any(|o| o.eq_ignore_ascii_case(name)) {
            out.push(name.into());
        }
    }
    out
}

/// The source as a person gave it, made regular.
fn checked(p: &Project, b: WorkSource) -> Result<WorkSource, String> {
    if b.host != GitHost::AzureDevops {
        return Err("Ether can take work items from Azure DevOps only".into());
    }
    let some = |s: Option<String>| s.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    let clean = |s: &str| s.len() <= 300 && !s.contains(|c: char| c.is_control());
    let name = b.project.trim().trim_matches('/').to_string();
    let parts: Vec<&str> = name.split('/').collect();
    let named = parts.iter().all(|x| {
        !x.trim().is_empty() && *x != "." && *x != ".." && !x.contains(['?', '#', '%', '\\'])
    });
    if parts.len() > 2 || !named || !clean(&name) {
        return Err("give the Azure DevOps project as project, or organization/project".into());
    }
    let known = choices(p)
        .into_iter()
        .find(|c| c.eq_ignore_ascii_case(&name));
    let area = some(b.area).map(|a| a.trim_matches('\\').to_string());
    let tag = some(b.tag);
    if !area.iter().chain(&tag).all(|s| clean(s)) {
        return Err("the area path or the tag is too long, or is not one line".into());
    }
    Ok(WorkSource {
        host: b.host,
        project: known.unwrap_or(name),
        area,
        tag,
    })
}

// ---- The read ----

async fn host_of(source: &dyn Source, app: &App, p: &Project, at: &str) -> Result<Host, String> {
    let r = ProjectRepo {
        host: GitHost::AzureDevops,
        name: repo_name(at),
        default_branch: String::new(),
    };
    source.host(app, p, &r).await
}

/// Reads what the project's source has now, and `also`: the open copies, which
/// may be completed or moved there.
async fn read(
    source: &dyn Source,
    app: &App,
    p: &Project,
    src: &WorkSource,
    also: &[u64],
) -> Result<(Open, Vec<Outside>), String> {
    let read = async {
        let Host::Ado(ado) = host_of(source, app, p, &src.project).await? else {
            return Err("this is not Azure DevOps".to_string());
        };
        let kinds = ado.work_kinds(&src.project).await.map_err(|e| e.0)?;
        let open = ado
            .open_work(
                &src.project,
                src.area.as_deref(),
                src.tag.as_deref(),
                &kinds,
            )
            .await
            .map_err(|e| e.0)?;
        let have: HashSet<u64> = open.items.iter().map(|i| i.number).collect();
        let rest: Vec<u64> = also.iter().copied().filter(|n| !have.contains(n)).collect();
        let rest = ado
            .work_by_number(&src.project, &rest, &kinds)
            .await
            .map_err(|e| e.0)?;
        Ok((open, rest))
    };
    match tokio::time::timeout(TIME_LIMIT, read).await {
        Ok(r) => r,
        Err(_) => Err("Azure DevOps did not answer in time".into()),
    }
}

fn copy_of(p: &Project, src: &WorkSource, o: &Outside) -> WorkItem {
    WorkItem {
        version: 0,
        id: item_id(&p.id, src, o.number),
        project: p.id.clone(),
        key: item_key(o.number),
        title: o.title.clone(),
        body: o.body.clone(),
        state: o.column,
        thread: None,
        prs: Vec::new(),
        created: o.created,
        updated: o.changed,
        assignee: None,
        created_by: None,
        source: Some(ItemSource {
            host: src.host,
            project: src.project.clone(),
            number: o.number,
            url: o.url.clone(),
            kind: o.kind.clone(),
            state: o.state.clone(),
            column: o.column,
            assigned_to: o.assigned_to.clone(),
            live: true,
        }),
    }
}

/// What to write so that `have` says what `now` says; none when it does.
fn change(have: &WorkItem, now: &WorkItem) -> Option<Value> {
    let state = shown(now.state, have.thread.is_some(), &have.prs);
    let same = have.title == now.title
        && have.body == now.body
        && have.state == state
        && have.source == now.source;
    (!same).then(|| {
        json!({
            "title": now.title,
            "body": now.body,
            "state": state,
            "source": now.source,
            "updated": have.updated.max(now.updated),
        })
    })
}

/// The copy goes from the source: it is deleted when nobody in Ether did
/// anything with it, else it becomes an item of Ether.
async fn let_go(app: &App, team: &str, i: &WorkItem) -> Res<Cmd> {
    let used = i.thread.is_some()
        || i.assignee.is_some()
        || !i.prs.is_empty()
        || !app
            .spaces
            .list::<WorkComment>(team, Some(&i.id))
            .await?
            .is_empty();
    let source = i.source.clone().map(|s| ItemSource { live: false, ..s });
    Ok(match used {
        true => patch_cmd::<WorkItem>(&i.id, json!({"source": source})),
        false => Cmd::Delete {
            kind: "workitem".into(),
            id: i.id.clone(),
        },
    })
}

/// The copies of the project, also the ones that are not live now.
async fn copies(app: &App, team: &str, project: &str) -> Res<Vec<WorkItem>> {
    let mut all = app.spaces.list::<WorkItem>(team, Some(project)).await?;
    all.retain(|i| i.source.is_some());
    Ok(all)
}

async fn write(app: &App, team: &str, cmds: Vec<Cmd>) -> Res<()> {
    // Another read at the same time can have made one of the items, which
    // refuses a whole batch: then each goes by itself.
    for part in cmds.chunks(50) {
        let all = Cmd::Batch {
            cmds: part.to_vec(),
            effects: Vec::new(),
        };
        match app.spaces.write(team, all).await {
            Err(SpaceError::Refused(_)) => {}
            r => {
                r?;
                continue;
            }
        }
        for c in part {
            match app.spaces.write(team, c.clone()).await {
                Err(SpaceError::Refused(_)) => {}
                r => drop(r?),
            }
        }
    }
    Ok(())
}

/// Reads the source of the project and brings the copies up to date.
pub async fn sync(app: &App, p: &Project, source: &dyn Source, now: u64) -> Res<WorkSync> {
    let team = &p.space;
    let id = sync_id(&p.id);
    let last = app.spaces.get::<WorkSync>(team, &id).await?;
    let mut said = last.unwrap_or(WorkSync {
        id,
        at: now,
        ok: None,
        error: None,
        items: 0,
        more: false,
    });
    said.at = now;
    let Some(src) = &p.work_source else {
        return Ok(said);
    };
    let have = copies(app, team, &p.id).await?;
    let ours = |i: &WorkItem| {
        i.source
            .as_ref()
            .is_some_and(|s| s.live && s.project.eq_ignore_ascii_case(&src.project))
    };
    let open: Vec<u64> = have
        .iter()
        .filter(|i| ours(i) && i.state != ItemState::Done)
        .filter_map(|i| i.source.as_ref().map(|s| s.number))
        .collect();
    let (found, rest) = match read(source, app, p, src, &open).await {
        Ok(x) => x,
        Err(e) => {
            said.error = Some(clip(&one_line(&e), 300).to_string());
            app.spaces.put(team, &said).await?;
            return Ok(said);
        }
    };
    // A person can have changed the source during the read.
    let same = app.spaces.get::<Project>(team, &p.id).await?;
    if !same.is_some_and(|x| x.work_source == p.work_source && x.archived.is_none()) {
        return Ok(said);
    }
    let by_id: HashMap<&str, &WorkItem> = have.iter().map(|i| (i.id.as_str(), i)).collect();
    let mut cmds = Vec::new();
    let mut fits: HashSet<String> = HashSet::new();
    for o in &found.items {
        let now = copy_of(p, src, o);
        match by_id.get(now.id.as_str()) {
            None => cmds.push(insert_cmd(&now)),
            Some(i) => cmds.extend(change(i, &now).map(|c| patch_cmd::<WorkItem>(&i.id, c))),
        }
        fits.insert(now.id);
    }
    let rest: HashMap<String, WorkItem> = rest
        .iter()
        .map(|o| copy_of(p, src, o))
        .map(|i| (i.id.clone(), i))
        .collect();
    for i in have.iter().filter(|i| !fits.contains(&i.id)) {
        if !i.source.as_ref().is_some_and(|s| s.live) {
            continue;
        }
        if !ours(i) {
            cmds.push(let_go(app, team, i).await?);
            continue;
        }
        match rest.get(&i.id) {
            // Completed there, or one of the many that Ether does not list.
            Some(o) if o.state == ItemState::Done || found.more => {
                cmds.extend(change(i, o).map(|c| patch_cmd::<WorkItem>(&i.id, c)));
            }
            Some(_) => cmds.push(let_go(app, team, i).await?),
            None if i.state == ItemState::Done => {
                let old = i.updated + KEEP_DONE_MS < now;
                if old && i.thread.is_none() {
                    cmds.push(let_go(app, team, i).await?);
                }
            }
            None => cmds.push(let_go(app, team, i).await?),
        }
    }
    write(app, team, cmds).await?;
    link_threads(app, p, src).await?;
    said.ok = Some(now);
    said.error = None;
    said.items = found.items.len() as u64;
    said.more = found.more;
    app.spaces.put(team, &said).await?;
    Ok(said)
}

/// A trigger starts a thread for a new item there: it is the thread of the
/// copy, so that nobody starts a second one.
async fn link_threads(app: &App, p: &Project, src: &WorkSource) -> Res<()> {
    let triggers: Vec<Trigger> = app
        .spaces
        .list::<Trigger>(&p.space, None)
        .await?
        .into_iter()
        .filter(|t| t.project == p.id && t.on == EventKind::Issue)
        .collect();
    if triggers.is_empty() {
        return Ok(());
    }
    for i in copies(app, &p.space, &p.id).await? {
        let Some(s) = i.source.as_ref().filter(|s| s.live) else {
            continue;
        };
        if i.thread.is_some() || i.state == ItemState::Done {
            continue;
        }
        let event = format!("ado:{}:workitem:{}", src.project, s.number);
        for t in &triggers {
            let id = thread_id(t, &event);
            let Some(th) = app.spaces.get::<Thread>(&p.space, &id).await? else {
                continue;
            };
            let state = shown(s.column, true, &th.prs);
            let cmds = vec![
                patch_cmd::<WorkItem>(
                    &i.id,
                    json!({"thread": th.id, "prs": th.prs, "state": state}),
                ),
                patch_cmd::<Thread>(&th.id, json!({"work_item": i.id})),
            ];
            write(app, &p.space, cmds).await?;
            break;
        }
    }
    Ok(())
}

fn sync_id(project: &str) -> String {
    format!("ws_{project}")
}

/// Reads the sources that are due, if this node leads the team space.
pub async fn tick(app: &App, now: u64) -> Res<()> {
    tick_with(app, now, &GitHosts).await
}

/// [`tick`] with another way to Azure DevOps.
pub async fn tick_with(app: &App, now: u64, source: &dyn Source) -> Res<()> {
    let Some(d) = app.deployment().await? else {
        return Ok(());
    };
    let team = d.team_space;
    if !app.spaces.leads(&team) {
        return Ok(());
    }
    let mut projects = app.spaces.list::<Project>(&team, None).await?;
    projects.retain(|p| p.work_source.is_some() && p.archived.is_none());
    if projects.is_empty() {
        return Ok(());
    }
    let agents = app.spaces.list::<Agent>(&team, None).await?;
    for p in projects.iter().filter(|p| assigned(p, &agents)) {
        let last = app.spaces.get::<WorkSync>(&team, &sync_id(&p.id)).await?;
        if last.is_some_and(|s| s.at + EVERY_MS > now) {
            continue;
        }
        let s = sync(app, p, source, now).await?;
        if let Some(e) = &s.error {
            eprintln!("work items of {}: {e}", p.name);
        }
    }
    Ok(())
}

// ---- Comments ----

/// What a comment of `name` says in Azure DevOps, where Ether's own identity
/// writes it.
fn outside_text(name: &str, body: &str) -> String {
    format!("{name} in Ether:\n\n{body}")
}

/// The effect that adds a comment on the copy to the item in Azure DevOps.
/// None: the item is of Ether only.
pub(crate) fn comment_effect(p: &Project, i: &WorkItem, c: &WorkComment) -> Option<NewEffect> {
    let s = i.source.as_ref().filter(|s| s.live)?;
    Some(crate::outbox::source_comment(
        &source_ref(s),
        &p.acts_as,
        &p.space,
        &c.id,
        escape(&outside_text(&c.author_name, &c.body)),
        c.created,
    ))
}

/// A comment of the item in Azure DevOps.
#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct OutsideComment {
    pub id: u64,
    pub author_name: String,
    /// Markdown.
    pub body: String,
    pub created: u64,
}

/// The words of a text, to see that two texts are one comment.
fn words(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The comments of a work item in Azure DevOps, the oldest first, without the
/// ones that Ether wrote there. Empty for an item that is of Ether only.
#[utoipa::path(get, path = "/work/{id}/source-comments", tag = "work", params(("id" = String, Path)),
    responses((status = 200, body = Vec<OutsideComment>), (status = 400, body = ApiError), (status = 404, body = ApiError)))]
async fn source_comments(
    State(app): S,
    Me(p): Me,
    Path(id): Path<String>,
) -> R<Vec<OutsideComment>> {
    let (t, i) = crate::tools::api::readable_item(&app, &p, &id).await?;
    let Some(s) = i.source.as_ref().filter(|s| s.live) else {
        return Ok(Json(Vec::new()));
    };
    let (_, pr) = readable_project(&app, &p, &i.project).await?;
    let host = host_of(&GitHosts, &app, &pr, &s.project).await;
    let Host::Ado(ado) = host.map_err(bad)? else {
        return Ok(Json(Vec::new()));
    };
    let read = ado.work_talk(&s.project, s.number);
    let all = match tokio::time::timeout(TIME_LIMIT, read).await {
        Ok(r) => r.map_err(|e| bad(one_line(&e.0)))?,
        Err(_) => return Err(bad("Azure DevOps did not answer in time")),
    };
    // Azure DevOps can take the hidden mark out of a comment.
    let own: HashSet<String> = app
        .spaces
        .list::<WorkComment>(&t, Some(&i.id))
        .await?
        .iter()
        .map(|c| words(&outside_text(&c.author_name, &c.body)))
        .collect();
    let mut out = Vec::new();
    for (mut c, marked) in all {
        c.body = clip(&c.body, MAX_BODY).to_string();
        if !marked && !own.contains(&words(&c.body)) {
            out.push(c);
        }
    }
    out.sort_by_key(|c| (c.created, c.id));
    Ok(Json(out))
}

// ---- The setting ----

/// Where a project takes its work items from, and how the last read went.
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct WorkSourceView {
    pub source: Option<WorkSource>,
    pub sync: Option<WorkSync>,
    /// The Azure DevOps projects of its repositories.
    pub choices: Vec<String>,
}

async fn view(app: &App, team: &str, p: &Project) -> Res<WorkSourceView> {
    let sync = app.spaces.get::<WorkSync>(team, &sync_id(&p.id)).await?;
    Ok(WorkSourceView {
        source: p.work_source.clone(),
        sync: sync.filter(|_| p.work_source.is_some()),
        choices: choices(p),
    })
}

async fn as_admin(app: &App, p: &Person, id: &str) -> Result<(String, Project), Fail> {
    let (t, pr) = readable_project(app, p, id).await?;
    writable(&pr)?;
    if !crate::api::admin_of(p, &pr) {
        return Err(forbidden(
            "only the owner of this Ether and the person who made the project change where its work items come from",
        ));
    }
    Ok((t, pr))
}

/// Where the project takes its work items from.
#[utoipa::path(get, path = "/projects/{id}/work-source", tag = "projects", params(("id" = String, Path)),
    responses((status = 200, body = WorkSourceView), (status = 404, body = ApiError)))]
async fn work_source(State(app): S, Me(p): Me, Path(id): Path<String>) -> R<WorkSourceView> {
    let (t, pr) = readable_project(&app, &p, &id).await?;
    Ok(Json(view(&app, &t, &pr).await?))
}

/// Takes the work items of an Azure DevOps project. Ether reads them first:
/// when that does not work, nothing changes and the answer says why.
#[utoipa::path(put, path = "/projects/{id}/work-source", tag = "projects", params(("id" = String, Path)),
    request_body = WorkSource,
    responses((status = 200, body = WorkSourceView), (status = 400, body = ApiError), (status = 403, body = ApiError)))]
async fn set_work_source(
    State(app): S,
    Me(p): Me,
    Path(id): Path<String>,
    Json(b): Json<WorkSource>,
) -> R<WorkSourceView> {
    let (t, mut pr) = as_admin(&app, &p, &id).await?;
    let src = checked(&pr, b).map_err(bad)?;
    let agents = app.spaces.list::<Agent>(&t, None).await?;
    if !assigned(&pr, &agents) {
        return Err(bad(
            "the agent of the project may not work in it yet: an owner of this Ether adds the project on the page of the agent",
        ));
    }
    read(&GitHosts, &app, &pr, &src, &[]).await.map_err(|e| {
        bad(format!(
            "Ether could not read the work items of {}: {}",
            src.project,
            one_line(&e)
        ))
    })?;
    let patch = json!({"work_source": src});
    app.spaces.patch::<Project>(&t, &pr.id, patch).await?;
    pr.work_source = Some(src);
    sync(&app, &pr, &GitHosts, now_ms()).await?;
    Ok(Json(view(&app, &t, &pr).await?))
}

/// The project takes no more work items from outside. The copies that nobody
/// worked with go away; the others stay as items of Ether.
#[utoipa::path(delete, path = "/projects/{id}/work-source", tag = "projects", params(("id" = String, Path)),
    responses((status = 200, body = WorkSourceView), (status = 403, body = ApiError)))]
async fn stop_work_source(State(app): S, Me(p): Me, Path(id): Path<String>) -> R<WorkSourceView> {
    let (t, mut pr) = as_admin(&app, &p, &id).await?;
    let mut cmds = vec![
        patch_cmd::<Project>(&pr.id, json!({"work_source": null})),
        Cmd::Delete {
            kind: "worksync".into(),
            id: sync_id(&pr.id),
        },
    ];
    for i in copies(&app, &t, &pr.id).await? {
        if i.source.as_ref().is_some_and(|s| s.live) {
            cmds.push(let_go(&app, &t, &i).await?);
        }
    }
    write(&app, &t, cmds).await?;
    pr.work_source = None;
    Ok(Json(view(&app, &t, &pr).await?))
}

/// Reads the work items of the project's source now.
#[utoipa::path(post, path = "/projects/{id}/work-source/sync", tag = "projects", params(("id" = String, Path)),
    responses((status = 200, body = WorkSourceView), (status = 400, body = ApiError)))]
async fn sync_work_source(State(app): S, Me(p): Me, Path(id): Path<String>) -> R<WorkSourceView> {
    let (t, pr) = readable_project(&app, &p, &id).await?;
    writable(&pr)?;
    if pr.work_source.is_none() {
        return Err(bad("this project takes no work items from outside"));
    }
    // Azure DevOps limits how much one identity reads.
    let last = app.spaces.get::<WorkSync>(&t, &sync_id(&pr.id)).await?;
    let now = now_ms();
    if !last.is_some_and(|s| s.error.is_none() && s.at + 5_000 > now) {
        sync(&app, &pr, &GitHosts, now).await?;
    }
    Ok(Json(view(&app, &t, &pr).await?))
}

pub(crate) fn routes() -> OpenApiRouter<Arc<App>> {
    OpenApiRouter::new()
        .routes(routes!(work_source, set_work_source, stop_work_source))
        .routes(routes!(sync_work_source))
        .routes(routes!(source_comments))
}

/// Why a person cannot change the title, the text or the state of a copy.
pub const CHANGE_THERE: &str = "this item comes from Azure DevOps: change its title, text and state there. Ether shows the change in a few minutes, or at once with \"Read now\" in the settings of the project";

/// Text of a field of an item, not longer than Ether takes.
pub(crate) fn field(v: &Value) -> String {
    clip(&to_markdown(v.as_str().unwrap_or_default()), MAX_BODY).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_state_goes_to_the_column_of_its_category() {
        assert_eq!(column(Some("Proposed"), "Ready"), ItemState::Todo);
        assert_eq!(column(Some("InProgress"), "Resolved"), ItemState::Doing);
        assert_eq!(column(Some("Resolved"), "x"), ItemState::Review);
        assert_eq!(column(Some("Completed"), "x"), ItemState::Done);
        assert_eq!(column(Some("Removed"), "x"), ItemState::Done);
        // With no category, by the usual name.
        assert_eq!(column(None, "To Do"), ItemState::Todo);
        assert_eq!(column(None, "Committed"), ItemState::Doing);
        assert_eq!(column(Some("Other"), "Closed"), ItemState::Done);
    }

    #[test]
    fn the_board_shows_the_work_in_ether_too() {
        use ItemState::*;
        assert_eq!(shown(Todo, false, &[]), Todo);
        assert_eq!(shown(Todo, true, &[]), Doing);
        assert_eq!(shown(Review, true, &[]), Review);
        assert_eq!(shown(Done, true, &[]), Done);
    }

    #[test]
    fn a_comment_goes_to_the_project_of_the_item() {
        assert_eq!(crate::ado::split(&repo_name("Web App")).0, "Web App");
        let named = repo_name("acme/Web App");
        assert_eq!(crate::ado::split(&named).0, "Web App");
        assert_eq!(crate::ado::org_in(&named), Some("acme"));
    }
}
