//! The API that [`super::apply`] writes through. The person must be able to
//! write in the project; everything is written as that person.
//!
//! The ID of each object comes from the project and the ID in the source, so
//! a request that comes again changes nothing. `dry_run` only counts.

use std::collections::HashMap;
use std::sync::Arc;

use axum::Json;
use axum::extract::{DefaultBodyLimit, Path, State};
use data_encoding::BASE64;
use serde::{Deserialize, Serialize};
use serde_json::json;
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use super::{ImportMessage, sha};
use crate::api::readable_project;
use crate::app::App;
use crate::files::{self, SavedFile, ThreadFile};
use ether_api::setup::ApiError;
use ether_core::facts::Core;
use ether_core::spaces::SpaceError;
use ether_data::model::{Cmd, insert_cmd, patch_cmd, put_cmd};
use ether_data::parts::ToolLine;
use ether_data::types::{
    AuthorKind, Imported, ItemState, Message, Person, Project, Thread, ThreadState, WorkItem,
};
use ether_data::util::{key_id, now_ms};
use ether_http::{Fail, Me, R, bad, not_found, writable};

/// The capability of a node that knows these paths.
pub const CAP_IMPORT: &str = "import/1";
/// The largest file: with base64 it must go through `MAX_BODY`.
pub const MAX_FILE: usize = 5 << 20;
/// A request may go on to the leader, which takes no more.
const MAX_BODY: usize = 8 << 20;
/// The most messages of one request.
pub const MAX_MESSAGES: usize = 200;
const MAX_TITLE: usize = 200;
const MAX_ID: usize = 500;

type S = State<Arc<App>>;

pub fn routes() -> OpenApiRouter<Arc<App>> {
    OpenApiRouter::new()
        .routes(routes!(import_thread))
        .routes(routes!(import_file))
        .routes(routes!(import_item))
        .layer(DefaultBodyLimit::max(MAX_BODY))
}

/// What a request did, or would do.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct Counts {
    pub added: u64,
    pub changed: u64,
    pub same: u64,
}

impl Counts {
    pub fn add(&mut self, o: Counts) {
        self.added += o.added;
        self.changed += o.changed;
        self.same += o.same;
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct ImportDone {
    /// The ID in Ether.
    pub id: String,
    pub counts: Counts,
}

/// A part of a thread. A long thread comes in more than one request, each
/// with the same head.
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct ImportThread {
    /// The kind of the source: "Claude Code".
    pub kind: String,
    /// The stable ID in the source.
    pub id: String,
    pub title: String,
    pub created: u64,
    pub updated: u64,
    /// The source ID of the thread that started this one.
    #[serde(default)]
    pub parent: Option<String>,
    /// At most 200.
    pub messages: Vec<ImportMessage>,
    #[serde(default)]
    pub dry_run: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct ImportFile {
    pub kind: String,
    /// The stable ID in the source.
    pub id: String,
    /// The source ID of the thread.
    pub thread: String,
    pub name: String,
    pub sha256: String,
    pub created: u64,
    /// The bytes as base64, at most 5 MB of them. Not needed in a dry run.
    #[serde(default)]
    pub content: String,
    #[serde(default)]
    pub dry_run: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct ImportItem {
    pub id: String,
    pub title: String,
    pub body: String,
    pub state: ItemState,
    pub created: u64,
    pub updated: u64,
    #[serde(default)]
    pub dry_run: bool,
}

fn thread_id(project: &str, source: &str) -> String {
    key_id("th", &["import", project, source])
}

/// The project, if `p` may write in it.
async fn target(app: &Core, p: &Person, id: &str) -> Result<(String, Project), Fail> {
    let (t, pr) = readable_project(app, p, id).await?;
    writable(&pr)?;
    Ok((t, pr))
}

fn check_id(id: &str) -> Result<(), Fail> {
    match id.trim().is_empty() || id.len() > MAX_ID {
        true => Err(bad("a source ID has 1 to 500 characters")),
        false => Ok(()),
    }
}

/// A title as one line.
fn title(s: &str) -> Result<String, Fail> {
    let one: Vec<&str> = s.split_whitespace().collect();
    match one.is_empty() {
        true => Err(bad("the title is empty")),
        false => Ok(super::cut(&one.join(" "), MAX_TITLE)),
    }
}

/// Adds the messages of a thread from another tool to a project. A message
/// that is there already changes only if its content is new. Nothing is
/// deleted, and no run starts.
#[utoipa::path(post, path = "/projects/{id}/import/threads", tag = "import",
    params(("id" = String, Path)), request_body = ImportThread,
    responses((status = 200, body = ImportDone), (status = 403, body = ApiError), (status = 409, body = ApiError)))]
async fn import_thread(
    State(app): S,
    Me(p): Me,
    Path(id): Path<String>,
    Json(b): Json<ImportThread>,
) -> R<ImportDone> {
    let (space, pr) = target(&app, &p, &id).await?;
    check_id(&b.id)?;
    let kind = title(&b.kind)?;
    if b.messages.len() > MAX_MESSAGES {
        return Err(bad(format!(
            "send at most {MAX_MESSAGES} messages in one request"
        )));
    }
    let now = now_ms();
    let tid = thread_id(&pr.id, &b.id);
    let old = app.spaces.get::<Thread>(&space, &tid).await?;
    let thread = Thread {
        id: tid.clone(),
        space: space.clone(),
        project: Some(pr.id.clone()),
        repos: Vec::new(),
        title: title(&b.title)?,
        created_by: old
            .as_ref()
            .map_or_else(|| p.id.clone(), |t| t.created_by.clone()),
        worker: kind.clone(),
        state: ThreadState::Done,
        run: None,
        work_item: None,
        prs: Vec::new(),
        created: b.created.min(now),
        updated: b.updated.min(now),
        source: None,
        quick: false,
        expires: None,
        context: None,
        agent: None,
        imported: Some(Imported {
            kind,
            at: old
                .as_ref()
                .and_then(|t| t.imported.as_ref())
                .map_or(now, |i| i.at),
            source: b.id.clone(),
            parent: b.parent.as_deref().map(|s| thread_id(&pr.id, s)),
        }),
        local: None,
        helper: None,
    };
    let have: HashMap<String, Message> = match &old {
        Some(_) => app
            .spaces
            .every::<Message>(&space, Some(&tid))
            .await?
            .into_iter()
            .map(|m| (m.id.clone(), m))
            .collect(),
        None => HashMap::new(),
    };
    let mut counts = Counts::default();
    let mut cmds = Vec::new();
    let as_json = |t: &Thread| serde_json::to_value(t).expect("a thread serializes");
    if old.as_ref().map(as_json) != Some(as_json(&thread)) {
        cmds.push(put_cmd(&thread));
    }
    for m in b.messages {
        check_id(&m.id)?;
        let new = message(&pr, &p, &tid, m, now);
        match have.get(&new.id) {
            // The person who imported first stays the author.
            Some(o)
                if o.body == new.body
                    && o.author == new.author
                    && o.tools == new.tools
                    && (o.author == AuthorKind::Person || o.author_name == new.author_name) =>
            {
                counts.same += 1;
                continue;
            }
            Some(_) => counts.changed += 1,
            None => counts.added += 1,
        }
        cmds.push(put_cmd(&new));
    }
    if !b.dry_run && !cmds.is_empty() {
        let effects = Vec::new();
        app.spaces
            .write(&space, Cmd::Batch { cmds, effects })
            .await?;
    }
    Ok(Json(ImportDone { id: tid, counts }))
}

fn message(pr: &Project, p: &Person, thread: &str, m: ImportMessage, now: u64) -> Message {
    let (author_id, author_name) = match m.author {
        AuthorKind::Person => (p.id.clone(), p.name.clone()),
        AuthorKind::Agent => ("import".into(), super::cut(&m.name, MAX_TITLE)),
        AuthorKind::System => ("ether".into(), "Ether".into()),
    };
    Message {
        id: key_id("msg", &[thread, &m.id]),
        thread: thread.into(),
        author: m.author,
        author_id,
        author_name,
        body: m.text,
        from: None,
        client_id: None,
        created: m.at.min(now),
        tools: m
            .tools
            .into_iter()
            .map(|t| ToolLine {
                thread: t.thread.map(|s| thread_id(&pr.id, &s)),
                ..t
            })
            .collect(),
    }
}

/// Adds a file to an imported thread. The same content of the same file is
/// added once; other content under the same name is its next version.
#[utoipa::path(post, path = "/projects/{id}/import/files", tag = "import",
    params(("id" = String, Path)), request_body = ImportFile,
    responses((status = 200, body = ImportDone), (status = 403, body = ApiError), (status = 409, body = ApiError)))]
async fn import_file(
    State(app): S,
    Me(p): Me,
    Path(id): Path<String>,
    Json(b): Json<ImportFile>,
) -> R<ImportDone> {
    let (space, pr) = target(&app, &p, &id).await?;
    check_id(&b.id)?;
    let tid = thread_id(&pr.id, &b.thread);
    let fid = key_id("sf", &["import", &tid, &b.id, &b.sha256]);
    let done = |added, same| {
        let changed = 0;
        Ok(Json(ImportDone {
            id: fid.clone(),
            counts: Counts {
                added,
                changed,
                same,
            },
        }))
    };
    let all = app.spaces.every::<SavedFile>(&space, Some(&tid)).await?;
    if all.iter().any(|f| f.file.id == fid) {
        return done(0, 1);
    }
    let name = ether_api::file_names::clean_name(&b.name);
    let mine = || all.iter().filter(|f| f.file.name == name);
    let last = mine().max_by_key(|f| f.file.version);
    if last.is_some_and(|f| f.file.sha256 == b.sha256) {
        return done(0, 1);
    }
    if b.dry_run {
        return done(1, 0);
    }
    if !app
        .spaces
        .get::<Thread>(&space, &tid)
        .await?
        .is_some_and(|t| t.imported.is_some())
    {
        return Err(not_found("imported thread"));
    }
    let data = BASE64
        .decode(b.content.as_bytes())
        .map_err(|_| bad("the content is not base64"))?;
    if data.is_empty() || data.len() > MAX_FILE {
        return Err(bad("the file is empty, or larger than 5 MB"));
    }
    if sha(&data) != b.sha256 {
        return Err(bad("the content does not have this sha256"));
    }
    let names: std::collections::HashSet<&str> = all.iter().map(|f| f.file.name.as_str()).collect();
    let used: u64 = all.iter().map(|f| f.file.size).sum();
    if (last.is_none() && names.len() >= files::MAX_NAMES)
        || mine().count() >= files::MAX_VERSIONS
        || used + data.len() as u64 > files::MAX_THREAD
    {
        return Err(bad("this thread has no room for more files"));
    }
    let (kind, content_type) = files::kind_of(&name, &data);
    let pieces = crate::step_files::save_out(&app, &space, &tid, &data)
        .await
        .map_err(|e| {
            eprintln!("an imported file of {tid}: {e}");
            SpaceError::Unavailable("Ether cannot store this file now".into())
        })?;
    let new = SavedFile {
        file: ThreadFile {
            id: fid.clone(),
            thread: tid.clone(),
            run: String::new(),
            worker: title(&b.kind)?,
            version: last.map_or(1, |f| f.file.version + 1),
            name,
            kind,
            content_type: content_type.into(),
            size: data.len() as u64,
            sha256: b.sha256.clone(),
            created: b.created.min(now_ms()),
        },
        pieces: pieces.clone(),
        call: None,
    };
    if let Err(e) = app.spaces.insert(&space, &new).await {
        // The answer of a store that did not answer may be lost: the bytes
        // stay then.
        if matches!(e, SpaceError::Refused(_)) {
            crate::step_files::drop_out(&app, &space, &tid, pieces).await;
            // The same request on another connection was first.
            if app.spaces.get::<SavedFile>(&space, &fid).await?.is_some() {
                return done(0, 1);
            }
        }
        return Err(e.into());
    }
    done(1, 0)
}

/// Adds a work item from another tracker, once: an item that is there
/// already stays as it is, because people change it in Ether.
#[utoipa::path(post, path = "/projects/{id}/import/work", tag = "import",
    params(("id" = String, Path)), request_body = ImportItem,
    responses((status = 200, body = ImportDone), (status = 403, body = ApiError), (status = 409, body = ApiError)))]
async fn import_item(
    State(app): S,
    Me(p): Me,
    Path(id): Path<String>,
    Json(b): Json<ImportItem>,
) -> R<ImportDone> {
    let (space, pr) = target(&app, &p, &id).await?;
    check_id(&b.id)?;
    let wid = key_id("wi", &["import", &pr.id, &b.id]);
    let done = |added, same| {
        Ok(Json(ImportDone {
            id: wid.clone(),
            counts: Counts {
                added,
                changed: 0,
                same,
            },
        }))
    };
    if app.spaces.get::<WorkItem>(&space, &wid).await?.is_some() {
        return done(0, 1);
    }
    let title = title(&b.title)?;
    if b.dry_run {
        return done(1, 0);
    }
    let now = now_ms();
    let n = pr.next_item;
    let item = WorkItem {
        version: 0,
        id: wid.clone(),
        project: pr.id.clone(),
        key: format!("{}-{n}", pr.key),
        title,
        body: b.body,
        state: b.state,
        thread: None,
        prs: Vec::new(),
        created: b.created.min(now),
        updated: b.updated.min(now),
        assignee: None,
        created_by: Some(p.id.clone()),
        source: None,
    };
    let cmds = vec![
        insert_cmd(&item),
        patch_cmd::<Project>(&pr.id, json!({"next_item": n + 1})),
    ];
    let effects = Vec::new();
    match app.spaces.write(&space, Cmd::Batch { cmds, effects }).await {
        Ok(_) => done(1, 0),
        Err(e @ SpaceError::Refused(_)) => match app.spaces.get::<WorkItem>(&space, &wid).await? {
            Some(_) => done(0, 1),
            None => Err(e.into()),
        },
        Err(e) => Err(e.into()),
    }
}
