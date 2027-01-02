//! Previewing and copying a person's private root thread into a project.

use std::collections::HashMap;
use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, Query as AxumQuery, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use ether_core::Core;
use ether_core::pieces;
use ether_data::model::{Cmd, Obj};
use ether_data::saved_files::{MAX_THREAD, SavedFile, ThreadFile};
use ether_data::types::{
    AuthorKind, ChatLink, KeptSandbox, Message, Person, Run, RunState, Thread, ThreadEvent,
    ThreadLink, ThreadState,
};
use ether_data::util::{key_id, new_id, now_ms, sha, sha256_hex};
use ether_http::projects::member_project;
use ether_http::threads::{ThreadView, readable_thread};
use ether_http::{Fail, Me, bad, not_found};
use serde::{Deserialize, Serialize};
use serde_json::json;
use utoipa::{IntoParams, ToSchema};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use crate::move_thread::{project_access, project_readers};
use crate::{S, Threads};

const NOT_GOING: &[&str] = &[
    "Commands and their output",
    "Runs, steps, diffs and model session",
    "Checkpoints, sandboxes, costs and inbox items",
    "Pull requests, subagents and changes lists",
];

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct CopyQuery {
    /// The project to copy the thread to.
    pub to: String,
}

#[derive(Deserialize, ToSchema)]
pub struct CopyRequest {
    /// The project to copy the thread to.
    pub to: String,
    /// The preview fingerprint.
    pub print: String,
    /// A client-generated key, unique to this open copy form.
    pub key: String,
}

#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct CopyMessage {
    pub author: AuthorKind,
    pub author_name: String,
    pub text: String,
    pub created: u64,
}

#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct CopyFile {
    /// The source file ID, used only to open this file in the private preview.
    pub source_id: String,
    pub name: String,
    pub size: u64,
}

#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct CopyContent {
    pub title: String,
    pub note: String,
    pub tags: Vec<String>,
    pub links: Vec<ThreadLink>,
    pub messages: Vec<CopyMessage>,
    pub files: Vec<CopyFile>,
}

/// The exact safe content to copy, who can read it, and why it may not happen.
#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct CopyDetails {
    pub to: String,
    pub to_name: String,
    pub readers: Vec<String>,
    pub content: CopyContent,
    pub not_going: Vec<String>,
    pub kept_changes: bool,
    pub reasons: Vec<String>,
    /// SHA-256 of the safe content, destination, and stable reader identities.
    pub print: String,
}

struct CopyPlan {
    details: CopyDetails,
    source: Thread,
    messages: Vec<Message>,
    files: Vec<(SavedFile, Option<Vec<u8>>)>,
}

pub fn routes() -> OpenApiRouter<Arc<Threads>> {
    OpenApiRouter::new()
        .routes(routes!(preview))
        .routes(routes!(copy_thread))
}

fn private_thread(person: &Person, space: &str) -> Result<(), Fail> {
    if space != person.space {
        return Err(not_found("thread"));
    }
    Ok(())
}

async fn plan(
    app: &Core,
    person: &Person,
    space: &str,
    id: &str,
    to: &str,
) -> Result<CopyPlan, Fail> {
    private_thread(person, space)?;
    let source = readable_thread(app, person, space, id).await?;
    let (team, target) = project_access(app, person, to).await?;
    let mut reasons = Vec::new();
    if target.archived.is_some() {
        reasons.push("The destination project is archived.".to_string());
    } else {
        member_project(app, person, to).await?;
    }
    if source.helper.is_some() {
        reasons.push("A subagent session cannot be copied.".into());
    }
    if source.quick {
        reasons.push("A quick chat cannot be copied.".into());
    }
    if source.project.is_some() {
        reasons.push("A session in a project can be moved instead.".into());
    }

    let run = match source.run.as_deref() {
        Some(run) => app.spaces.get::<Run>(space, run).await?,
        None => None,
    };
    if run
        .as_ref()
        .is_some_and(|run| matches!(run.state, RunState::Queued | RunState::Running))
    {
        reasons.push("Wait for the run to finish before copying.".into());
    }
    if source.local.as_ref().is_some_and(|local| local.open) {
        reasons.push("End the local session before copying.".into());
    }

    let mut messages = app.spaces.every::<Message>(space, Some(id)).await?;
    messages.sort_by_key(|message| (message.created, message.id.clone()));
    if messages.is_empty() {
        reasons.push("A session with no messages cannot be copied.".into());
    }
    let files = newest_files(app, space, &source, &mut reasons).await?;
    let kept_changes = run.as_ref().is_some_and(|run| run.kept.is_some())
        || !app
            .spaces
            .every::<KeptSandbox>(space, Some(id))
            .await?
            .is_empty();
    let (readers, mut audience) = project_readers(app, &target).await?;
    audience.sort_by(|a, b| a.0.cmp(&b.0));
    let content = CopyContent {
        title: source.title.clone(),
        note: source.note.clone(),
        tags: merged_tags(&source),
        links: source.links.clone(),
        messages: messages
            .iter()
            .map(|message| CopyMessage {
                author: message.author,
                author_name: message.author_name.clone(),
                text: message.body.clone(),
                created: message.created,
            })
            .collect(),
        files: files
            .iter()
            .map(|(file, _)| CopyFile {
                source_id: file.file.id.clone(),
                name: file.file.name.clone(),
                size: file.file.size,
            })
            .collect(),
    };
    let mut details = CopyDetails {
        to: target.id.clone(),
        to_name: target.name.clone(),
        readers,
        content,
        not_going: NOT_GOING.iter().map(|line| (*line).to_string()).collect(),
        kept_changes,
        reasons,
        print: String::new(),
    };
    let file_hashes: Vec<(String, String)> = files
        .iter()
        .map(|(file, data)| {
            (
                file.file.id.clone(),
                data.as_deref()
                    .map(sha)
                    .unwrap_or_else(|| file.file.sha256.clone()),
            )
        })
        .collect();
    let print_data = json!({
        "details": details,
        "audience": audience,
        "file_hashes": file_hashes,
        "team": team,
    });
    details.print = sha256_hex(&serde_json::to_string(&print_data).unwrap_or_default());
    Ok(CopyPlan {
        details,
        source,
        messages,
        files,
    })
}

async fn newest_files(
    app: &Core,
    space: &str,
    thread: &Thread,
    reasons: &mut Vec<String>,
) -> Result<Vec<(SavedFile, Option<Vec<u8>>)>, Fail> {
    let mut latest = HashMap::<String, SavedFile>::new();
    for file in app
        .spaces
        .every::<SavedFile>(space, Some(&thread.id))
        .await?
    {
        let name = file.file.name.clone();
        if latest.get(&name).is_none_or(|old| {
            (file.file.version, file.file.created, file.file.id.as_str())
                > (old.file.version, old.file.created, old.file.id.as_str())
        }) {
            latest.insert(name, file);
        }
    }
    let mut latest: Vec<_> = latest.into_values().collect();
    latest.sort_by(|a, b| a.file.name.cmp(&b.file.name));
    let total = latest
        .iter()
        .fold(0_u64, |total, file| total.saturating_add(file.file.size));
    if total > MAX_THREAD {
        reasons.push("The saved files are too large to copy together.".into());
        return Ok(latest.into_iter().map(|file| (file, None)).collect());
    }
    let mut files = Vec::with_capacity(latest.len());
    for file in latest {
        let bytes = pieces::read_out(app, space, &thread.id, &file.pieces)
            .await
            .map_err(|error| {
                eprintln!("a private file of {}: {error}", thread.id);
                ether_core::spaces::SpaceError::Unavailable(
                    "Ether cannot read a saved file now".into(),
                )
            })?
            .ok_or_else(|| not_found("file"))?;
        if bytes.len() as u64 != file.file.size {
            return Err(not_found("file"));
        }
        files.push((file, Some(bytes)));
    }
    Ok(files)
}

fn merged_tags(thread: &Thread) -> Vec<String> {
    let mut tags = thread.tags.clone();
    let mut folded: std::collections::HashSet<String> =
        tags.iter().map(|tag| tag.to_lowercase()).collect();
    for tag in &thread.agent_tags {
        if folded.insert(tag.to_lowercase()) {
            tags.push(tag.clone());
        }
    }
    tags
}

fn no_store() -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CACHE_CONTROL,
        "no-store".parse().expect("static header"),
    );
    headers
}

fn conflict(code: &str, message: impl Into<String>) -> Response {
    (no_store(), Fail::new(StatusCode::CONFLICT, code, message)).into_response()
}

async fn discard_staged(app: &Core, space: &str, thread: &str, files: &[(String, Vec<String>)]) {
    for (_, refs) in files {
        pieces::drop_out(app, space, thread, refs.clone()).await;
    }
}

#[utoipa::path(get, path = "/s/{space}/threads/{id}/copy", tag = "threads", operation_id = "copy_preview",
    params(("space" = String, Path), ("id" = String, Path), CopyQuery),
    responses((status = 200, body = CopyDetails), (status = 403, body = ether_api::setup::ApiError),
        (status = 404, body = ether_api::setup::ApiError), (status = 409, body = ether_api::setup::ApiError)))]
async fn preview(
    State(app): S,
    person: Me,
    Path((space, id)): Path<(String, String)>,
    AxumQuery(query): AxumQuery<CopyQuery>,
) -> Result<Response, Fail> {
    let plan = plan(&app, &person, &space, &id, &query.to).await?;
    Ok((no_store(), Json(plan.details)).into_response())
}

#[utoipa::path(post, path = "/s/{space}/threads/{id}/copy", tag = "threads",
    params(("space" = String, Path), ("id" = String, Path)), request_body = CopyRequest,
    responses((status = 200, body = ThreadView), (status = 403, body = ether_api::setup::ApiError),
        (status = 404, body = ether_api::setup::ApiError), (status = 409, body = ether_api::setup::ApiError)))]
async fn copy_thread(
    State(app): S,
    person: Me,
    Path((space, id)): Path<(String, String)>,
    Json(request): Json<CopyRequest>,
) -> Result<Response, Fail> {
    private_thread(&person, &space)?;
    if request.key.is_empty()
        || request.key.len() > 200
        || !request
            .key
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
    {
        return Err(bad("the copy key is invalid"));
    }
    let (team, target) = project_access(&app, &person, &request.to).await?;
    if target.archived.is_none() {
        member_project(&app, &person, &request.to).await?;
    }
    let thread_id = key_id("th", &[&person.id, &id, &request.key]);
    if let Some(existing) = app.spaces.get::<Thread>(&team, &thread_id).await?
        && existing.created_by == person.id
        && existing.project.as_deref() == Some(request.to.as_str())
        && existing.from_chat
    {
        save_link(&app, &person, &space, &id, &team, &existing.id).await?;
        let view = crate::threads::thread_view(&app, &person, &team, &existing.id).await?;
        return Ok((no_store(), Json(view)).into_response());
    }
    if target.archived.is_some() {
        return Err(ether_http::Fail::new(
            StatusCode::CONFLICT,
            "archived",
            "This project is archived.",
        ));
    }
    let initial_plan = plan(&app, &person, &space, &id, &request.to).await?;
    if initial_plan.details.print != request.print {
        return Ok(conflict(
            "changed",
            "The session changed; review the preview again.",
        ));
    }
    if !initial_plan.details.reasons.is_empty() {
        return Ok(conflict("refused", initial_plan.details.reasons.join(" ")));
    }
    let at = now_ms();
    let copied = copied_thread(
        &initial_plan.source,
        &thread_id,
        &person.id,
        &request.to,
        &team,
        at,
    );
    let mut commands = records(&initial_plan, &copied, &person.id, at)?;
    let mut stored_pieces: Vec<(String, Vec<String>)> = Vec::new();
    for (source_file, data) in &initial_plan.files {
        let Some(data) = data.as_deref() else {
            unreachable!("an oversized file list is refused before writing");
        };
        let refs = pieces::save_out(&app, &team, &thread_id, data)
            .await
            .map_err(|error| {
                eprintln!("a copied file of {thread_id}: {error}");
                ether_core::spaces::SpaceError::Unavailable(
                    "Ether cannot store a copied file now".into(),
                )
            });
        match refs {
            Ok(refs) => stored_pieces.push((source_file.file.id.clone(), refs)),
            Err(error) => {
                discard_staged(&app, &team, &thread_id, &stored_pieces).await;
                return Err(error.into());
            }
        }
    }
    let fresh = match plan(&app, &person, &space, &id, &request.to).await {
        Ok(fresh) if fresh.details.print == request.print => fresh,
        Ok(_) => {
            discard_staged(&app, &team, &thread_id, &stored_pieces).await;
            return Ok(conflict(
                "changed",
                "The session changed; review the preview again.",
            ));
        }
        Err(error) => {
            discard_staged(&app, &team, &thread_id, &stored_pieces).await;
            return Err(error);
        }
    };
    for ((source, _), (_, refs)) in fresh.files.iter().zip(&stored_pieces) {
        let mut saved = source.clone();
        saved.file = copied_file(&fresh, &copied, source);
        saved.pieces = refs.clone();
        saved.call = None;
        match insert(&saved) {
            Ok(command) => commands.push(command),
            Err(error) => {
                discard_staged(&app, &team, &thread_id, &stored_pieces).await;
                return Err(error);
            }
        }
    }
    let batch = Cmd::Batch {
        cmds: std::mem::take(&mut commands),
        effects: Vec::new(),
    };
    if let Err(error) = app.spaces.write(&team, batch).await {
        if matches!(error, ether_core::spaces::SpaceError::Refused(_)) {
            for (_, refs) in stored_pieces {
                pieces::drop_out(&app, &team, &thread_id, refs).await;
            }
            if let Some(existing) = app.spaces.get::<Thread>(&team, &thread_id).await?
                && existing.created_by == person.id
                && existing.project.as_deref() == Some(request.to.as_str())
                && existing.from_chat
            {
                save_link(&app, &person, &space, &id, &team, &existing.id).await?;
                let view = crate::threads::thread_view(&app, &person, &team, &existing.id).await?;
                return Ok((no_store(), Json(view)).into_response());
            }
        }
        return Err(error.into());
    }
    save_link(&app, &person, &space, &id, &team, &thread_id).await?;
    app.wake_runs.notify_one();
    let view = crate::threads::thread_view(&app, &person, &team, &thread_id).await?;
    Ok((no_store(), Json(view)).into_response())
}

fn copied_thread(
    source: &Thread,
    id: &str,
    person: &str,
    project: &str,
    space: &str,
    at: u64,
) -> Thread {
    Thread {
        id: id.into(),
        space: space.into(),
        project: Some(project.into()),
        repos: Vec::new(),
        title: source.title.clone(),
        past_titles: Vec::new(),
        note: source.note.clone(),
        tags: merged_tags(source),
        agent_tags: Vec::new(),
        rejected_agent_tags: Vec::new(),
        links: source.links.clone(),
        created_by: person.into(),
        worker: "Assistant".into(),
        state: ThreadState::Idle,
        run: None,
        work_item: None,
        prs: Vec::new(),
        created: at,
        updated: at,
        source: None,
        quick: false,
        expires: None,
        context: None,
        agent: None,
        imported: None,
        local: None,
        from_chat: true,
        helper: None,
    }
}

fn records(plan: &CopyPlan, copied: &Thread, person: &str, at: u64) -> Result<Vec<Cmd>, Fail> {
    let mut commands = vec![insert(copied)?];
    for message in &plan.messages {
        let new = Message {
            id: key_id("msg", &["copy", &copied.id, &message.id]),
            thread: copied.id.clone(),
            author: message.author,
            author_id: message.author_id.clone(),
            author_name: message.author_name.clone(),
            body: message.body.clone(),
            from: None,
            client_id: None,
            created: message.created,
            tools: Vec::new(),
        };
        commands.push(insert(&new)?);
    }
    let event = ThreadEvent {
        id: new_id("te"),
        thread: copied.id.clone(),
        who: person.into(),
        at,
        field: "copied".into(),
        run: None,
        worker: None,
        added: Vec::new(),
        removed: Vec::new(),
    };
    commands.push(insert(&event)?);
    Ok(commands)
}

fn copied_file(plan: &CopyPlan, copied: &Thread, source: &SavedFile) -> ThreadFile {
    let bytes = plan
        .files
        .iter()
        .find(|(candidate, _)| candidate.file.id == source.file.id)
        .and_then(|(_, bytes)| bytes.as_deref())
        .expect("a writable copy has bytes for every preview file");
    ThreadFile {
        id: key_id("sf", &["copy", &copied.id, &source.file.id]),
        thread: copied.id.clone(),
        run: String::new(),
        worker: "Assistant".into(),
        name: source.file.name.clone(),
        version: 1,
        kind: source.file.kind,
        content_type: source.file.content_type.clone(),
        size: bytes.len() as u64,
        sha256: sha(bytes),
        created: source.file.created,
    }
}

fn insert<T: Obj + Serialize>(object: &T) -> Result<Cmd, Fail> {
    let data = serde_json::to_value(object)
        .map_err(|error| ether_core::spaces::SpaceError::Unavailable(error.to_string()))?;
    Ok(Cmd::Insert {
        kind: T::KIND.into(),
        id: object.id().into(),
        parent: object.parent().map(str::to_string),
        sort: object.sort(),
        data,
    })
}

async fn save_link(
    app: &Core,
    person: &Person,
    source_space: &str,
    source_id: &str,
    team: &str,
    copied_id: &str,
) -> Result<(), Fail> {
    if app
        .spaces
        .get::<Thread>(source_space, source_id)
        .await?
        .is_none_or(|source| source.space != person.space)
    {
        return Err(not_found("thread"));
    }
    let link = ChatLink {
        id: copied_id.into(),
        parent: source_id.into(),
        space: team.into(),
        created: now_ms(),
        copy: true,
    };
    let cmd = Cmd::Ensure {
        kind: "chatlink".into(),
        id: link.id.clone(),
        parent: Some(source_id.into()),
        sort: link.created as i64,
        data: serde_json::to_value(link)
            .map_err(|error| ether_core::spaces::SpaceError::Unavailable(error.to_string()))?,
    };
    app.spaces.write(source_space, cmd).await?;
    Ok(())
}
