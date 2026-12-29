//! Demo data for a test or demo deployment (`scripts/seed-demo.mjs`).
//!
//! The public API cannot make some states honestly: a run that ran, its
//! steps, a PR card, an agent's messages, an Inbox item. `POST /api/seed`
//! writes such objects as they are, and `DELETE /api/seed` removes every
//! seeded object again. Both answer 404 unless the node runs with
//! `--allow-seed` (`ether up --allow-seed` or `ether node run --allow-seed`),
//! and only the owner may call them. The paths are not in the OpenAPI
//! document: they are not part of the API.
//!
//! Every seeded object is marked: objects written here must have an ID that
//! starts with `seed-`, and objects that the script made through the public
//! API (a project, an agent, a member, a work item) are marked with
//! `mark`; `put` may then rewrite a marked object (to link a work item to a
//! seeded thread). The marks are objects of kind `seedmark` in the deployment space;
//! `DELETE /api/seed` deletes exactly the marked objects (with the messages
//! of a thread, the steps of a run, the sessions of a person) and the marks.
//!
//! Seeded objects are for display only: the runner never takes a seeded run,
//! the PR loop never asks the Git host about a seeded PR, and the scheduler
//! never fires a seeded schedule or trigger (see [`is_seed`]).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::api::Me;
use crate::app::App;
use ether_core::facts::Core;
use ether_data::model::{Cmd, DEPLOYMENT, Obj, Query, put_cmd};
use ether_data::tool_types::{ToolCall, ToolCard, WorkComment};
use ether_data::types::*;
use ether_data::util::now_ms;

/// The ID prefix of seeded objects.
pub const PREFIX: &str = "seed-";

static ALLOWED: AtomicBool = AtomicBool::new(false);

/// Turns the seed paths on or off for this process (`--allow-seed`).
pub fn allow(on: bool) {
    ALLOWED.store(on, Ordering::SeqCst);
}

pub fn allowed() -> bool {
    ALLOWED.load(Ordering::SeqCst)
}

/// A seeded object: display only, nothing acts on it.
pub fn is_seed(id: &str) -> bool {
    id.starts_with(PREFIX)
}

/// The kinds that `put` writes.
const PUT_KINDS: &[&str] = &[
    "thread",
    "message",
    "run",
    "step",
    "workitem",
    "inbox",
    "schedule",
    "trigger",
    "diff",
    "agent",
    "gwcall",
    "gitcall",
    "egresscall",
    "toolcall",
    "toolcard",
    "workcomment",
    "savedfile",
];
/// The kinds that `mark` accepts (made through the public API).
const MARK_KINDS: &[&str] = &[
    "project", "agent", "person", "backend", "workitem", "schedule", "trigger", "thread", "inbox",
];

#[derive(Deserialize)]
pub struct SeedBody {
    #[serde(default)]
    pub put: Vec<SeedObj>,
    #[serde(default)]
    pub mark: Vec<SeedRef>,
}

/// An object to write: `space` is `team`, `me` (the caller's own space) or
/// `deployment`; `data` is the object as the API returns it.
#[derive(Deserialize)]
pub struct SeedObj {
    pub space: String,
    pub kind: String,
    pub data: Value,
}

#[derive(Clone, Deserialize, Serialize)]
pub struct SeedRef {
    pub space: String,
    pub kind: String,
    pub id: String,
}

#[derive(Serialize)]
pub struct SeedDone {
    pub written: usize,
    pub marked: usize,
}

#[derive(Serialize)]
pub struct Removed {
    pub removed: usize,
}

type Fail = (StatusCode, Json<Value>);

fn fail(status: StatusCode, msg: impl Into<String>) -> Fail {
    let code = match status {
        StatusCode::NOT_FOUND => "not_found",
        StatusCode::FORBIDDEN => "forbidden",
        _ => "refused",
    };
    (status, Json(json!({"code": code, "message": msg.into()})))
}

fn bad(msg: impl Into<String>) -> Fail {
    fail(StatusCode::BAD_REQUEST, msg)
}

fn space_err(e: ether_core::spaces::SpaceError) -> Fail {
    match e {
        ether_core::spaces::SpaceError::Refused(w) => bad(w),
        ether_core::spaces::SpaceError::Unavailable(w) => fail(StatusCode::SERVICE_UNAVAILABLE, w),
    }
}

/// Refuses unless the node allows seeding and the caller is an owner.
fn gate(p: &Person) -> Result<(), Fail> {
    if !allowed() {
        return Err(fail(
            StatusCode::NOT_FOUND,
            "seeding is off: start the node with --allow-seed (test and demo deployments only)",
        ));
    }
    if !p.owner {
        return Err(fail(StatusCode::FORBIDDEN, "only an owner can seed"));
    }
    Ok(())
}

async fn resolve(app: &Core, p: &Person, space: &str) -> Result<String, Fail> {
    Ok(match space {
        "team" => {
            app.deployment()
                .await
                .map_err(space_err)?
                .ok_or_else(|| bad("no deployment yet: claim it first"))?
                .team_space
        }
        "me" => p.space.clone(),
        "deployment" => DEPLOYMENT.into(),
        other => {
            return Err(bad(format!(
                "unknown space {other}: use team, me or deployment"
            )));
        }
    })
}

fn mark_cmd(r: &SeedRef) -> Cmd {
    Cmd::Put {
        kind: "seedmark".into(),
        id: mark_id(&r.space, &r.kind, &r.id),
        parent: None,
        sort: 0,
        data: serde_json::to_value(r).expect("a mark serializes"),
    }
}

/// Far in the future: the lease of a seeded run that shows as working, so no
/// node would think that its holder stopped.
const FAR: u64 = 100 * 365 * 24 * 3600 * 1000;

fn typed<T: Obj + serde::de::DeserializeOwned>(data: Value) -> Result<(String, Cmd), Fail> {
    let o: T = serde_json::from_value(data).map_err(|e| bad(format!("bad {}: {e}", T::KIND)))?;
    Ok((o.id().to_string(), put_cmd(&o)))
}

/// The command that writes one seeded object, and its ID.
/// `marked`: the object is already marked as seeded (the script made it
/// through the public API and now fills in what that API cannot set, such as
/// the thread of a work item).
fn put_of(
    app: &Core,
    space: &str,
    kind: &str,
    marked: bool,
    mut data: Value,
) -> Result<(String, Cmd), Fail> {
    if !PUT_KINDS.contains(&kind) {
        return Err(bad(format!("seed cannot write a {kind}")));
    }
    let id = data["id"].as_str().unwrap_or_default().to_string();
    if !is_seed(&id) && !marked {
        return Err(bad(format!(
            "a seeded object needs an ID that starts with {PREFIX}, or a mark: {kind} {id:?}"
        )));
    }
    // The space comes from the request, so the links of the web app work.
    if matches!(
        kind,
        "thread" | "run" | "inbox" | "schedule" | "trigger" | "toolcard"
    ) {
        data["space"] = json!(space);
    }
    match kind {
        "thread" => typed::<Thread>(data),
        "message" => typed::<Message>(data),
        "run" => {
            let working = matches!(
                data["state"].as_str(),
                Some("running" | "needs_input" | "queued")
            );
            if working && data["holder"].as_str().unwrap_or_default().is_empty() {
                data["holder"] = json!(app.node_id);
                data["holder_name"] = json!(app.node_name);
                data["lease_until"] = json!(now_ms() + FAR);
            }
            typed::<Run>(data)
        }
        "step" => typed::<Step>(data),
        "gwcall" => typed::<GatewayCall>(data),
        "gitcall" => typed::<GitCall>(data),
        "egresscall" => typed::<EgressCall>(data),
        "toolcall" => typed::<ToolCall>(data),
        "toolcard" => typed::<ToolCard>(data),
        "workcomment" => typed::<WorkComment>(data),
        "workitem" => typed::<WorkItem>(data),
        "inbox" => typed::<InboxItem>(data),
        "schedule" => typed::<Schedule>(data),
        "trigger" => typed::<Trigger>(data),
        // A marked agent, with what it spent (for the budget views).
        "agent" => typed::<Agent>(data),
        // The diff of a run: `{id: <run ID>, text}`, or with a list `repos`
        // of `{key, host, name, folder, text}`.
        _ => {
            let diff = match data["repos"].is_array() {
                true => json!({"repos": data["repos"]}),
                false => json!({"text": data["text"].as_str().unwrap_or_default()}),
            };
            Ok((
                id.clone(),
                Cmd::Put {
                    kind: "diff".into(),
                    id,
                    parent: None,
                    sort: 0,
                    data: diff,
                },
            ))
        }
    }
}

fn mark_id(space: &str, kind: &str, id: &str) -> String {
    format!("{PREFIX}mark:{space}:{kind}:{id}")
}

async fn is_marked(app: &Core, space: &str, kind: &str, id: &str) -> Result<bool, Fail> {
    let v = app
        .spaces
        .query(
            DEPLOYMENT,
            Query::Get {
                kind: "seedmark".into(),
                id: mark_id(space, kind, id),
            },
        )
        .await
        .map_err(space_err)?;
    Ok(!v.is_null())
}

/// Writes the commands, many at a time: each write waits until it is in the
/// bucket, and writes at the same time ship together.
async fn write_all(app: &Core, cmds: Vec<(String, Cmd)>) -> Result<(), Fail> {
    let mut cmds = cmds.into_iter().peekable();
    while cmds.peek().is_some() {
        let chunk: Vec<_> = cmds.by_ref().take(64).collect();
        futures_util::future::try_join_all(
            chunk
                .into_iter()
                .map(|(space, cmd)| async move { app.spaces.write(&space, cmd).await }),
        )
        .await
        .map_err(space_err)?;
    }
    Ok(())
}

/// `POST /api/seed`: writes seeded objects and marks objects that the
/// script made through the public API.
pub async fn put(
    State(app): State<Arc<App>>,
    Me(p): Me,
    Json(b): Json<SeedBody>,
) -> Result<Json<SeedDone>, Fail> {
    gate(&p)?;
    // Check everything first: a bad object writes nothing.
    let mut objects = Vec::new();
    let mut files = Vec::new();
    let mut marks = Vec::new();
    for o in b.put {
        let space = resolve(&app, &p, &o.space).await?;
        let id = o.data["id"].as_str().unwrap_or_default();
        let marked = !is_seed(id) && is_marked(&app, &space, &o.kind, id).await?;
        // A file has bytes too: they go to the bucket, after the checks.
        let id = if o.kind == "savedfile" && is_seed(id) {
            let (f, bytes) = crate::files::demo(o.data).map_err(bad)?;
            let id = f.file.id.clone();
            files.push((space.clone(), f, bytes));
            id
        } else {
            let (id, cmd) = put_of(&app, &space, &o.kind, marked, o.data)?;
            objects.push((space.clone(), cmd));
            id
        };
        marks.push(SeedRef {
            space,
            kind: o.kind,
            id,
        });
    }
    let written = marks.len();
    for m in b.mark {
        if !MARK_KINDS.contains(&m.kind.as_str()) {
            return Err(bad(format!("seed cannot mark a {}", m.kind)));
        }
        let space = resolve(&app, &p, &m.space).await?;
        let found = app
            .spaces
            .query(
                &space,
                Query::Get {
                    kind: m.kind.clone(),
                    id: m.id.clone(),
                },
            )
            .await
            .map_err(space_err)?;
        if found.is_null() {
            return Err(bad(format!("no {} {} to mark", m.kind, m.id)));
        }
        marks.push(SeedRef {
            space,
            kind: m.kind,
            id: m.id,
        });
    }
    let marked = marks.len() - written;
    // The marks first: an object is never there without its mark.
    write_all(
        &app,
        marks
            .iter()
            .map(|r| (DEPLOYMENT.to_string(), mark_cmd(r)))
            .collect(),
    )
    .await?;
    for (space, mut f, bytes) in files {
        f.pieces = crate::step_files::save_out(&app, &space, &f.file.thread, &bytes)
            .await
            .map_err(|e| fail(StatusCode::SERVICE_UNAVAILABLE, e))?;
        objects.push((space, put_cmd(&f)));
    }
    write_all(&app, objects).await?;
    Ok(Json(SeedDone { written, marked }))
}

async fn children(app: &Core, space: &str, kind: &str, parent: &str) -> Result<Vec<String>, Fail> {
    let list = app
        .spaces
        .query(
            space,
            Query::List {
                kind: kind.into(),
                parent: Some(parent.into()),
                after: None,
                limit: Some(100_000),
                desc: false,
            },
        )
        .await
        .map_err(space_err)?;
    Ok(list
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|v| v["id"].as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default())
}

fn delete(space: &str, kind: &str, id: &str) -> (String, Cmd) {
    (
        space.to_string(),
        Cmd::Delete {
            kind: kind.into(),
            id: id.into(),
        },
    )
}

/// `DELETE /api/seed`: deletes every marked object, its messages, steps or
/// sessions, and the marks. Nothing else.
pub async fn remove(State(app): State<Arc<App>>, Me(p): Me) -> Result<Json<Removed>, Fail> {
    gate(&p)?;
    let marks = app
        .spaces
        .query(
            DEPLOYMENT,
            Query::List {
                kind: "seedmark".into(),
                parent: None,
                after: None,
                limit: Some(100_000),
                desc: false,
            },
        )
        .await
        .map_err(space_err)?;
    let marks: Vec<SeedRef> = serde_json::from_value(marks).map_err(|e| bad(e.to_string()))?;
    let mut cmds = Vec::new();
    let mut people = Vec::new();
    for m in &marks {
        let (space, kind, id) = (m.space.as_str(), m.kind.as_str(), m.id.as_str());
        match kind {
            "thread" => {
                for c in children(&app, space, "message", id).await? {
                    cmds.push(delete(space, "message", &c));
                }
                crate::files::forget(&app, space, id)
                    .await
                    .map_err(space_err)?;
                crate::step_files::forget(&app, space, id)
                    .await
                    .map_err(space_err)?;
            }
            "run" => {
                for c in children(&app, space, "step", id).await? {
                    cmds.push(delete(space, "step", &c));
                }
                cmds.push(delete(space, "runstate", id));
                cmds.push(delete(space, "diff", id));
            }
            "person" => {
                for c in children(&app, DEPLOYMENT, "session", id).await? {
                    cmds.push(delete(DEPLOYMENT, "session", &c));
                }
                people.push(id.to_string());
            }
            _ => {}
        }
        cmds.push(delete(space, kind, id));
    }
    // A project that stays (one the script reused) loses the seeded members.
    if !people.is_empty()
        && let Some(d) = app.deployment().await.map_err(space_err)?
    {
        let t = d.team_space;
        for pr in app
            .spaces
            .list::<Project>(&t, None)
            .await
            .map_err(space_err)?
        {
            if pr.members.iter().any(|m| people.contains(m)) {
                let members: Vec<&String> =
                    pr.members.iter().filter(|m| !people.contains(m)).collect();
                app.spaces
                    .patch::<Project>(&t, &pr.id, json!({ "members": members }))
                    .await
                    .map_err(space_err)?;
            }
        }
    }
    // The objects first, then the marks: a removal that fails half way can
    // run again.
    write_all(&app, cmds).await?;
    write_all(
        &app,
        marks
            .iter()
            .map(|m| delete(DEPLOYMENT, "seedmark", &mark_id(&m.space, &m.kind, &m.id)))
            .collect(),
    )
    .await?;
    Ok(Json(Removed {
        removed: marks.len(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_seed_ids_are_seeded() {
        assert!(is_seed("seed-run-1"));
        assert!(!is_seed("run_0123"));
        assert!(!is_seed("th_sseed-1"));
    }
}
