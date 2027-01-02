//! The outbox of a space: the outside effects (a PR, a comment on the Git
//! host) that a change of the space asks for.
//!
//! The command that changes the space adds the effect as a row of the
//! `outbox` table in the same write, so the effect is in the log, the
//! snapshots and a restore like everything else. Only the leader of the
//! space carries the effects out: the oldest effect of each target first,
//! with backoff after a failure. A new leader goes on with the queue.
//!
//! An effect may be carried out and the node stop before it records the
//! result. So each effect has a stable key, and before it creates
//! something it looks for what an earlier try made: a PR by its head branch
//! and the marker in its body, a comment by its marker. The result goes into
//! the row, in the same write as what follows from it (the PR of the run,
//! the Inbox item).
//!
//! `ether` makes one [`Outbox`] and starts its loop with [`spawn`]. Who asks for
//! an effect only writes it: the builders are in `ether_data::effects`.

use ether_data::model::ALREADY_DONE;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use ether_core::Core;
use ether_core::spaces::Res;
use ether_data::effects::{
    AddComment, COMMENT, CommentOn, OPEN_PR, OpenPr, UPDATE_PR, UpdatePr, comment, pr_body_with,
    pr_description_id, source_comment,
};
use ether_data::model::{Cmd, NewEffect, Query};
use ether_data::types::{
    ActsAs, Checks, GitHost, InboxItem, InboxKind, ItemState, PrRef, RunRepo, StepKind, one_pr,
    one_repo, upgrade,
};
use ether_data::util::{key_id, review_pr_inbox_id};
use ether_git::hosts::Host;
use ether_identity::Credentials;
use tokio::sync::Notify;

/// Tries of an effect before it waits for a person (Retry in the Inbox).
pub const MAX_ATTEMPTS: u64 = 6;

/// The wait before the next try, after `attempts` failed tries: 5 s,
/// doubling, at most 10 minutes. Deterministic, so tests can step a clock.
pub fn backoff(attempts: u64) -> u64 {
    (5_000u64 << attempts.min(16)).min(600_000)
}

/// The hidden marker of a comment or a PR body that Ether posts. A retry
/// finds the earlier one by it.
pub fn marker(key: &str) -> String {
    format!("<!-- ether:{key} -->")
}

/// `text` with the marker of `key` at its end.
pub fn with_marker(text: &str, key: &str) -> String {
    format!("{}\n\n{}", text.trim_end(), marker(key))
}

/// A row of the outbox.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Effect {
    pub n: i64,
    pub key: String,
    pub kind: String,
    pub target: String,
    pub payload: Value,
    /// `to_do`, `done` or `failed`.
    pub state: String,
    pub attempts: u64,
    pub next_try: u64,
    pub last_error: Option<String>,
    pub result: Value,
    pub created: u64,
    pub updated: u64,
}

/// Whether a PR for `run` still waits here, whose Review item is for `person`
/// or for everybody. The write that ends its row adds the item.
pub async fn pr_comes(core: &Core, space: &str, run: &str, person: &str) -> Res<bool> {
    let q = Query::Outbox {
        due: None,
        state: Some("to_do".into()),
        key: None,
        limit: Some(1000),
    };
    let rows = core.spaces.query(space, q).await?;
    Ok(rows.as_array().into_iter().flatten().any(|e| {
        let p = &e["payload"];
        e["kind"] == OPEN_PR && p["run"] == run && p["person"].as_str().is_none_or(|p| p == person)
    }))
}

// ---- Where the outbox lives, and the Git hosts ----

/// The space whose outbox is drained: reads and writes through its leader.
pub trait SpaceIo: Send + Sync {
    fn space(&self) -> &str;
    fn query(&self, q: Query) -> impl Future<Output = Result<Value, String>> + Send;
    fn write(&self, cmd: Cmd) -> impl Future<Output = Result<Value, String>> + Send;
    /// A write in another space (the team space of a work item).
    fn write_in(&self, space: &str, cmd: Cmd)
    -> impl Future<Output = Result<Value, String>> + Send;
}

/// The Git host client for an effect.
pub trait Hosts: Send + Sync {
    fn host(
        &self,
        host: GitHost,
        acts_as: &ActsAs,
        repo: &str,
    ) -> impl Future<Output = Result<Host, String>> + Send;
}

/// A space of a running node.
pub struct NodeSpace {
    pub app: Arc<Outbox>,
    pub space: String,
}

impl SpaceIo for NodeSpace {
    fn space(&self) -> &str {
        &self.space
    }

    async fn query(&self, q: Query) -> Result<Value, String> {
        self.app
            .spaces
            .query(&self.space, q)
            .await
            .map_err(|e| e.to_string())
    }

    async fn write(&self, cmd: Cmd) -> Result<Value, String> {
        self.write_in(&self.space, cmd).await
    }

    async fn write_in(&self, space: &str, cmd: Cmd) -> Result<Value, String> {
        self.app
            .spaces
            .write(space, cmd)
            .await
            .map_err(|e| e.to_string())
    }
}

/// The Git connections of a running node.
pub struct NodeHosts(pub Arc<Outbox>);

impl Hosts for NodeHosts {
    async fn host(&self, host: GitHost, acts_as: &ActsAs, repo: &str) -> Result<Host, String> {
        ether_identity::connections::git_conn(&self.0.credentials, host, acts_as, Some(repo))
            .await
            .map(|(_, _, h)| h)
            .map_err(|e| e.to_string())
    }
}

/// The outbox of a node: a wake-up and one drain at a time.
pub struct Outbox {
    core: Arc<Core>,
    credentials: Arc<Credentials>,
    /// Drains at once, for an effect that is new or due again.
    pub kick: Arc<Notify>,
    busy: tokio::sync::Mutex<()>,
}

impl Outbox {
    /// `credentials` are the ones of the node: an effect goes out as the one
    /// that it names.
    pub fn new(core: Arc<Core>, credentials: Arc<Credentials>) -> Arc<Outbox> {
        Arc::new(Outbox {
            core,
            credentials,
            kick: Arc::default(),
            busy: Default::default(),
        })
    }
}

impl std::ops::Deref for Outbox {
    type Target = Core;
    fn deref(&self) -> &Core {
        &self.core
    }
}

// ---- Carrying effects out ----

/// The effects to carry out now.
pub async fn due<I: SpaceIo>(io: &I, now: u64) -> Result<Vec<Effect>, String> {
    let v = io
        .query(Query::Outbox {
            due: Some(now),
            state: None,
            key: None,
            limit: Some(50),
        })
        .await?;
    serde_json::from_value(v).map_err(|e| e.to_string())
}

/// The outbox rows, newest first, for a person or a test.
pub async fn list<I: SpaceIo>(io: &I, state: Option<&str>) -> Result<Vec<Effect>, String> {
    let v = io
        .query(Query::Outbox {
            due: None,
            state: state.map(String::from),
            key: None,
            limit: Some(500),
        })
        .await?;
    serde_json::from_value(v).map_err(|e| e.to_string())
}

/// What a drain did.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Drained {
    pub done: usize,
    pub failed: usize,
    /// Effects that gave up: they wait for Retry in the Inbox.
    pub gave_up: usize,
}

/// Carries out the effects that are due at `now`, the oldest of each target
/// first. Only the leader of the space calls it.
pub async fn drain<I: SpaceIo, H: Hosts>(
    io: &I,
    hosts: &H,
    now: u64,
    node: &str,
) -> Result<Drained, String> {
    revive_unknown_updates(io, now).await?;
    let mut out = Drained::default();
    for e in due(io, now).await? {
        let res = match hosts_for(hosts, &e).await {
            Ok(h) if e.kind == UPDATE_PR => perform_update(io, &h, &e).await,
            Ok(h) => perform(&h, &e).await,
            Err(err) => Err(err),
        };
        match res {
            Ok(result) => {
                record(io, &e, result, now, node).await?;
                out.done += 1;
            }
            Err(err) => {
                if fail(io, &e, &err, now).await? {
                    out.gave_up += 1;
                } else {
                    out.failed += 1;
                }
            }
        }
    }
    Ok(out)
}

/// An older leader cannot carry out a newer effect kind. Its retries remain
/// durable, and if they exhausted before an upgrade, the first newer leader
/// revives only rows failed for that specific compatibility reason.
async fn revive_unknown_updates<I: SpaceIo>(io: &I, now: u64) -> Result<(), String> {
    let raw = io
        .query(Query::Outbox {
            due: None,
            state: Some("failed".into()),
            key: None,
            limit: None,
        })
        .await?;
    let failed: Vec<Effect> = serde_json::from_value(raw).map_err(|x| x.to_string())?;
    for effect in failed.into_iter().filter(|e| {
        e.kind == UPDATE_PR
            && e.last_error
                .as_deref()
                .is_some_and(|x| x.contains("unknown effect kind"))
    }) {
        io.write(Cmd::OutboxRetry {
            key: effect.key,
            now,
        })
        .await?;
    }
    Ok(())
}

async fn hosts_for<H: Hosts>(hosts: &H, e: &Effect) -> Result<Host, String> {
    let host: GitHost = serde_json::from_value(e.payload["host"].clone())
        .map_err(|x| format!("effect {}: {x}", e.key))?;
    let acts_as: ActsAs = serde_json::from_value(e.payload["acts_as"].clone())
        .map_err(|x| format!("effect {}: {x}", e.key))?;
    let repo = e.payload["repo"].as_str().unwrap_or_default();
    hosts.host(host, &acts_as, repo).await
}

/// Carries out one effect on the Git host and returns its result. It first
/// looks for what an earlier try made, so it creates nothing twice. It
/// records nothing: [`drain`] does.
pub async fn perform(host: &Host, e: &Effect) -> Result<Value, String> {
    let mark = marker(&e.key);
    match e.kind.as_str() {
        OPEN_PR => {
            let p: OpenPr = serde_json::from_value(e.payload.clone()).map_err(|x| x.to_string())?;
            let pulls = match host {
                Host::Github(g) => g.pulls_for(&p.repo, &p.branch).await,
                Host::Ado(a) => a.pulls_for(&p.repo, &p.branch).await,
            }
            .map_err(|x| x.0)?;
            // The PR of an earlier try carries the marker; a PR of the branch
            // from before the outbox is open.
            let found = pulls
                .iter()
                .find(|x| {
                    x.body
                        .as_deref()
                        .is_some_and(|b| b.trim_end().ends_with(&mark))
                })
                .or_else(|| pulls.iter().find(|x| x.state == "open"));
            let (pull, created) = match found {
                Some(x) => (x.clone(), false),
                None => {
                    let body = with_marker(&p.body, &e.key);
                    let x = match host {
                        Host::Github(g) => {
                            g.create_pull(&p.repo, &p.branch, &p.base, &p.title, &body)
                                .await
                        }
                        Host::Ado(a) => {
                            a.create_pull(&p.repo, &p.branch, &p.base, &p.title, &body)
                                .await
                        }
                    }
                    .map_err(|x| x.0)?;
                    (x, true)
                }
            };
            let body = pull.body.clone().unwrap_or_default();
            let expected_body = with_marker(&p.body, &e.key);
            Ok(json!({
                "number": pull.number,
                "url": pull.html_url,
                "title": pull.title,
                "body": body,
                "title_written": created || pull.title == p.title,
                "text_written": created || same_text(&body, &expected_body),
                "head": pull.head.sha,
                "private": pull.private(),
                "created": created,
            }))
        }
        UPDATE_PR => Err("a PR update needs the space state".into()),
        COMMENT => {
            let c: AddComment =
                serde_json::from_value(e.payload.clone()).map_err(|x| x.to_string())?;
            let body = with_marker(&c.body, &e.key);
            let found: Vec<ether_git::github::Comment> = match (host, &c.on) {
                (Host::Github(g), CommentOn::Pr { number } | CommentOn::Issue { number }) => g
                    .comments(&c.repo, *number)
                    .await
                    .map_err(|x| x.0)?
                    .into_iter()
                    .filter(|x| x.body.contains(&mark))
                    .collect(),
                (Host::Ado(a), CommentOn::Pr { number }) => a
                    .pr_comments(&c.repo, *number)
                    .await
                    .map_err(|x| x.0)?
                    .into_iter()
                    .filter(|(k, x)| k.as_deref() == Some(e.key.as_str()) || x.body.contains(&mark))
                    .map(|(_, x)| x)
                    .collect(),
                (Host::Ado(a), CommentOn::WorkItem { number } | CommentOn::Issue { number }) => a
                    .work_item_comments(&c.repo, *number)
                    .await
                    .map_err(|x| x.0)?
                    .into_iter()
                    .filter(|x| x.body.contains(&mark))
                    .collect(),
                (Host::Github(_), CommentOn::WorkItem { .. }) => {
                    return Err("a work item is on Azure DevOps, not on GitHub".into());
                }
            };
            // Anybody can write a comment that looks like Ether's: only one of
            // its own account is the comment of an earlier try.
            let found = if found.is_empty() {
                None
            } else {
                let me = match host {
                    Host::Github(g) => g.me().await,
                    Host::Ado(a) => a.me().await,
                }
                .map_err(|x| x.0)?;
                found.into_iter().find(|x| {
                    let by = match host {
                        Host::Github(_) => &x.author.login,
                        Host::Ado(_) => &x.author.id,
                    };
                    !me.is_empty() && by.eq_ignore_ascii_case(&me)
                })
            };
            let (made, created) = match found {
                Some(x) => (x, false),
                None => {
                    let x = match (host, &c.on) {
                        (
                            Host::Github(g),
                            CommentOn::Pr { number }
                            | CommentOn::Issue { number }
                            | CommentOn::WorkItem { number },
                        ) => g.comment(&c.repo, *number, &body).await,
                        (Host::Ado(a), CommentOn::Pr { number }) => {
                            a.pr_comment(&c.repo, *number, &e.key, &body).await
                        }
                        (
                            Host::Ado(a),
                            CommentOn::WorkItem { number } | CommentOn::Issue { number },
                        ) => a.work_item_comment(&c.repo, *number, &body).await,
                    }
                    .map_err(|x| x.0)?;
                    (x, true)
                }
            };
            Ok(json!({"id": made.id, "created": created}))
        }
        k => Err(format!("unknown effect kind {k}")),
    }
}

async fn perform_update<I: SpaceIo>(io: &I, host: &Host, e: &Effect) -> Result<Value, String> {
    let mut p: UpdatePr = serde_json::from_value(e.payload.clone()).map_err(|x| x.to_string())?;
    let desc_id = pr_description_id(&p.thread, p.host, &p.repo);
    let raw = io
        .query(Query::Get {
            kind: "prdescription".into(),
            id: desc_id,
        })
        .await?;
    let description: Option<ether_data::types::PrDescription> = if raw.is_null() {
        None
    } else {
        Some(serde_json::from_value(raw).map_err(|x| x.to_string())?)
    };
    // An older queued effect reconciles to the newest saved choice instead of
    // reverting a later tool call.
    if let Some(latest) = &description {
        p.title.clone_from(&latest.title);
        p.text.clone_from(&latest.text);
    }
    let thread_value = io
        .query(Query::Get {
            kind: "thread".into(),
            id: p.thread.clone(),
        })
        .await?;
    let thread: ether_data::types::Thread =
        serde_json::from_value(thread_value).map_err(|x| x.to_string())?;
    let linked = thread.prs.iter().any(|pr| {
        pr.host == p.host
            && pr.repo.eq_ignore_ascii_case(&p.repo)
            && pr.number == p.number
            && pr.branch == p.branch
            && pr.state == "open"
    });
    if !linked {
        return Ok(json!({"unlinked": true}));
    }
    let pull = match host {
        Host::Github(g) => g.pull(&p.repo, p.number).await.map_err(|x| x.0)?,
        Host::Ado(a) => a.pull(&p.repo, p.number).await.map_err(|x| x.0)?,
    };
    if pull.state != "open" || pull.head.branch != p.branch {
        return Ok(json!({"closed": true}));
    }

    let mark_key = description
        .as_ref()
        .and_then(|d| d.marker_key.clone())
        .unwrap_or_else(|| key_id("fx", &[io.space(), OPEN_PR, &p.repo, &p.branch]));
    let mark = marker(&mark_key);
    let current_body = pull.body.clone().unwrap_or_default();
    // A person can change the title of the thread before or after its pull
    // request opens: each title that the thread had is from Ether.
    let titles = || std::iter::once(&thread.title).chain(&thread.past_titles);
    let old_footer = titles().find_map(|t| legacy_footer(&current_body, t, &mark));
    let footer = description
        .as_ref()
        .and_then(|d| d.footer.clone())
        .or_else(|| old_footer.clone());
    let desired_body = footer
        .as_deref()
        .map(|f| pr_body_with(&p.text, f, &mark_key));
    let title_is_ours = match description
        .as_ref()
        .and_then(|d| d.written_title.as_deref())
    {
        Some(written) => same_title(&pull.title, written),
        None => titles().any(|t| same_title(&pull.title, t)),
    };
    let title_already = same_title(&pull.title, &p.title);
    let body_is_ours = description
        .as_ref()
        .and_then(|d| d.written_text.as_deref())
        .is_some_and(|old| same_text(&current_body, old))
        || (description
            .as_ref()
            .and_then(|d| d.written_text.as_deref())
            .is_none()
            && old_footer.is_some());
    let body_already = desired_body
        .as_deref()
        .is_some_and(|body| same_text(&current_body, body));
    let change_title = (!title_already && title_is_ours).then_some(p.title.as_str());
    let change_body = desired_body
        .as_deref()
        .filter(|body| !same_text(&current_body, body) && body_is_ours);
    let updated = match (change_title, change_body) {
        (None, None) => pull,
        (title, body) => match host {
            Host::Github(g) => g
                .update_pull(&p.repo, p.number, title, body)
                .await
                .map_err(|x| x.0)?,
            Host::Ado(a) => a
                .update_pull(&p.repo, p.number, title, body)
                .await
                .map_err(|x| x.0)?,
        },
    };
    Ok(json!({
        "number": updated.number,
        "title": updated.title,
        "body": updated.body.unwrap_or_default(),
        "title_written": title_is_ours || title_already,
        "text_written": desired_body.is_some() && (body_is_ours || body_already),
        "title_preserved": !title_is_ours && !title_already,
        "text_preserved": !body_is_ours && !body_already,
        "desired_title": p.title,
        "desired_text": desired_body,
        "footer": footer,
        "marker_key": mark_key,
        "url": updated.html_url,
    }))
}

fn same_title(a: &str, b: &str) -> bool {
    a.trim() == b.trim()
}

/// Hosts may normalize line endings and trailing spaces. Those changes do not
/// make a field person-owned.
fn same_text(a: &str, b: &str) -> bool {
    fn normalize(s: &str) -> String {
        s.replace("\r\n", "\n")
            .replace('\r', "\n")
            .lines()
            .map(str::trim_end)
            .collect::<Vec<_>>()
            .join("\n")
            .trim_end()
            .to_string()
    }
    normalize(a) == normalize(b)
}

/// The footer of a PR text that Ether made with no text of an agent: the title
/// of the thread, then the footer and the marker. `None` is any other text.
fn legacy_footer(body: &str, title: &str, mark: &str) -> Option<String> {
    let body = body.replace("\r\n", "\n");
    let body = body.trim_end();
    let body = body.strip_suffix(mark).unwrap_or(body).trim_end();
    let footer = body
        .strip_prefix(title.trim_end())?
        .strip_prefix("\n\n---\n")?;
    (!footer.contains('\n')
        && footer.starts_with("Opened by ")
        && footer.contains(" in Ether (run `")
        && footer.ends_with("`)."))
    .then(|| footer.to_string())
}

/// Records the result of an effect, and what follows from it, in one write.
/// An effect that is done already (another drain recorded it) adds nothing.
pub async fn record<I: SpaceIo>(
    io: &I,
    e: &Effect,
    result: Value,
    now: u64,
    node: &str,
) -> Result<(), String> {
    let mut cmds = vec![Cmd::OutboxDone {
        key: e.key.clone(),
        result: result.clone(),
        now,
    }];
    let mut effects = Vec::new();
    let mut after = None;
    if e.kind == OPEN_PR {
        let p: OpenPr = serde_json::from_value(e.payload.clone()).map_err(|x| x.to_string())?;
        let (c, x, a) = opened(io, &p, &e.key, &result, now, node).await?;
        cmds.extend(c);
        effects.extend(x);
        after = a;
    } else if e.kind == UPDATE_PR {
        let p: UpdatePr = serde_json::from_value(e.payload.clone()).map_err(|x| x.to_string())?;
        if !result["closed"].as_bool().unwrap_or(false)
            && !result["unlinked"].as_bool().unwrap_or(false)
        {
            let id = pr_description_id(&p.thread, p.host, &p.repo);
            let current = io
                .query(Query::Get {
                    kind: "prdescription".into(),
                    id: id.clone(),
                })
                .await?;
            if !current.is_null() {
                let mut patch = serde_json::Map::new();
                if result["title_written"].as_bool() == Some(true) {
                    patch.insert("written_title".into(), result["desired_title"].clone());
                }
                if result["text_written"].as_bool() == Some(true) {
                    patch.insert("written_text".into(), result["desired_text"].clone());
                    patch.insert("footer".into(), result["footer"].clone());
                    patch.insert("marker_key".into(), result["marker_key"].clone());
                }
                if !patch.is_empty() {
                    cmds.push(Cmd::Patch {
                        kind: "prdescription".into(),
                        id,
                        patch: Value::Object(patch),
                    });
                }
            }
            let thread = io
                .query(Query::Get {
                    kind: "thread".into(),
                    id: p.thread.clone(),
                })
                .await?;
            if !thread.is_null() {
                let mut prs: Vec<PrRef> =
                    serde_json::from_value(thread["prs"].clone()).map_err(|x| x.to_string())?;
                if let Some(pr) = prs.iter_mut().find(|pr| {
                    pr.host == p.host
                        && pr.repo.eq_ignore_ascii_case(&p.repo)
                        && pr.number == p.number
                        && pr.branch == p.branch
                }) && result["title"]
                    .as_str()
                    .is_some_and(|title| pr.title != title)
                {
                    pr.title = result["title"].as_str().unwrap().into();
                    cmds.push(Cmd::Patch {
                        kind: "thread".into(),
                        id: p.thread.clone(),
                        patch: json!({"prs": prs}),
                    });
                }
            }
            let kept_title = result["title_preserved"].as_bool().unwrap_or(false);
            let kept_text = result["text_preserved"].as_bool().unwrap_or(false);
            if kept_title || kept_text {
                let what = match (kept_title, kept_text) {
                    (true, true) => "Kept the PR title and text changed on the Git host",
                    (true, false) => "Kept the PR title changed on the Git host",
                    (false, true) => "Kept the PR text changed on the Git host",
                    _ => unreachable!(),
                };
                cmds.push(Cmd::RunStep {
                    id: p.run.clone(),
                    step: json!({
                        "kind": StepKind::Note,
                        "title": what,
                        "detail": result["url"],
                        "node": node,
                        "created": now,
                    }),
                    patch: json!({"updated": now}),
                });
            }
        }
    }
    match io.write(Cmd::Batch { cmds, effects }).await {
        Ok(_) => {}
        // Recorded by another drain: nothing more to do.
        Err(x) if x.contains(ALREADY_DONE) => return Ok(()),
        Err(x) => return Err(x),
    }
    // The work item is in the team space, maybe another space: it follows
    // here, and the PR loop sets it again if this write is lost.
    if let Some((team, item, patch)) = after
        && let Err(x) = io_patch_other(io, &team, &item, patch).await
    {
        eprintln!("effect {}: the work item: {x}", e.key);
    }
    Ok(())
}

type Opened = (Vec<Cmd>, Vec<NewEffect>, Option<(String, String, Value)>);

/// What follows from an open PR: the PR of the run and the thread, a step,
/// the Review item, a comment on the source.
async fn opened<I: SpaceIo>(
    io: &I,
    p: &OpenPr,
    effect_key: &str,
    result: &Value,
    now: u64,
    node: &str,
) -> Result<Opened, String> {
    let number = result["number"].as_u64().unwrap_or(0);
    let url = result["url"].as_str().unwrap_or_default().to_string();
    let title = result["title"].as_str().unwrap_or_default().to_string();
    let run = io
        .query(Query::Get {
            kind: "run".into(),
            id: p.run.clone(),
        })
        .await?;
    let mut cmds = Vec::new();
    let mut effects = Vec::new();
    if run.is_null() {
        // The run is gone: only the row is recorded.
        return Ok((cmds, effects, None));
    }
    let repos: Vec<RunRepo> = stored("run", run, "repos")?;
    let old: Option<&PrRef> = repos
        .iter()
        .find(|r| r.is(p.host, &p.repo))
        .and_then(|r| r.pr.as_ref());
    let several = repos.len() > 1;
    let pr = PrRef {
        host: p.host,
        repo: p.repo.clone(),
        number,
        url: url.clone(),
        title: title.clone(),
        branch: p.branch.clone(),
        state: "open".into(),
        checks: Checks::Pending,
        failed_checks: Vec::new(),
        review_comments: old.as_ref().map(|o| o.review_comments).unwrap_or(0),
        outside_comments: old.as_ref().map(|o| o.outside_comments).unwrap_or(0),
        review: old.as_ref().map(|o| o.review).unwrap_or_default(),
        auto_fix: old.as_ref().map(|o| o.auto_fix).unwrap_or(true),
        head: result["head"].as_str().map(String::from),
        outside_push: false,
        branch_deleted: false,
        private: result["private"].as_bool(),
        ci_fixed: old.filter(|o| o.number == number).and_then(|o| o.ci_fixed),
        check_counts: None,
        merged_at: None,
    };
    cmds.push(Cmd::RunStep {
        id: p.run.clone(),
        step: json!({
            "kind": StepKind::Pr,
            "title": match several {
                true => format!("Opened PR #{number} in {}", p.repo),
                false => format!("Opened PR #{number}"),
            },
            "detail": url,
            "node": node,
            "created": now,
        }),
        patch: {
            let mut patch = one_repo(p.host, &p.repo, json!({"pr": pr}));
            patch["updated"] = json!(now);
            patch
        },
    });
    let description_id = pr_description_id(&p.thread, p.host, &p.repo);
    let description = io
        .query(Query::Get {
            kind: "prdescription".into(),
            id: description_id.clone(),
        })
        .await?;
    if !description.is_null() {
        let mut patch = serde_json::Map::new();
        if result["title_written"].as_bool() == Some(true) {
            patch.insert("written_title".into(), json!(p.title));
        }
        if result["text_written"].as_bool() == Some(true) {
            patch.insert(
                "written_text".into(),
                json!(with_marker(&p.body, effect_key)),
            );
            patch.insert(
                "footer".into(),
                json!(format!(
                    "Opened by {} in Ether (run `{}`).",
                    p.worker, p.run
                )),
            );
            patch.insert("marker_key".into(), json!(effect_key));
        }
        if !patch.is_empty() {
            cmds.push(Cmd::Patch {
                kind: "prdescription".into(),
                id: description_id,
                patch: Value::Object(patch),
            });
        }
    }
    let thread = io
        .query(Query::Get {
            kind: "thread".into(),
            id: p.thread.clone(),
        })
        .await?;
    if !thread.is_null() {
        cmds.push(Cmd::Patch {
            kind: "thread".into(),
            id: p.thread.clone(),
            patch: one_pr(&pr),
        });
        let prs: Vec<PrRef> = stored("thread", thread, "prs")?;
        effects.extend(links(io, p, &prs, &pr, now).await?);
        let item = InboxItem {
            id: review_pr_inbox_id(io.space(), &url),
            space: io.space().into(),
            kind: InboxKind::Review,
            project: p.project.clone(),
            thread: Some(p.thread.clone()),
            run: Some(p.run.clone()),
            agent: p.agent.clone(),
            person: p.person.clone(),
            title: match several {
                true => format!("Review PR #{number} in {}: {title}", p.repo),
                false => format!("Review PR #{number}: {title}"),
            },
            body: format!(
                "{} opened it. Review and merge it on the Git host.",
                p.worker
            ),
            options: Vec::new(),
            answer: None,
            resolved: None,
            snoozed_until: None,
            created: now,
            effect: None,
            about: None,
            asker: None,
            pushed: None,
            resolved_by_pr: Some(false),
        };
        cmds.push(ensure(&item));
    }
    if let Some(src) = &p.source {
        effects.push(source_comment(
            src,
            &p.acts_as,
            io.space(),
            &format!("opened {url}"),
            format!("{} opened a PR for this: {url}", p.worker),
            now,
        ));
    }
    let after = match (&p.team, &p.work_item) {
        (Some(t), Some(w)) => {
            let mut patch = one_pr(&pr);
            patch["state"] = json!(ItemState::Review);
            patch["updated"] = json!(now);
            Some((t.clone(), w.clone(), patch))
        }
        _ => None,
    };
    Ok((cmds, effects, after))
}

/// The list `field` of a stored object, which can be of an older version.
fn stored<T: serde::de::DeserializeOwned>(
    kind: &str,
    mut object: Value,
    field: &str,
) -> Result<Vec<T>, String> {
    upgrade(kind, &mut object);
    serde_json::from_value(object[field].take()).map_err(|x| x.to_string())
}

/// The comments that name the other open PRs of the thread on each of them,
/// so that a reviewer sees that they belong together. They come with the last
/// PR that the run opens: one comment on each, not one for each pair. None
/// where [`link_body`] has nothing to name.
async fn links<I: SpaceIo>(
    io: &I,
    p: &OpenPr,
    thread_prs: &[PrRef],
    pr: &PrRef,
    now: u64,
) -> Result<Vec<NewEffect>, String> {
    let mut prs: Vec<&PrRef> = thread_prs
        .iter()
        .filter(|x| x.state == "open" && !x.repo.is_empty() && !x.is_of(pr.host, &pr.repo))
        .collect();
    if prs.is_empty() {
        return Ok(Vec::new());
    }
    let more = list(io, Some("to_do")).await?.iter().any(|e| {
        e.kind == OPEN_PR
            && e.payload["thread"] == p.thread.as_str()
            && (e.payload["repo"] != p.repo.as_str() || e.payload["branch"] != p.branch.as_str())
    });
    if more {
        return Ok(Vec::new());
    }
    prs.push(pr);
    prs.sort_by(|a, b| a.url.cmp(&b.url));
    let all: Vec<&str> = prs.iter().map(|x| x.url.as_str()).collect();
    let what = format!("links {}", all.join(" "));
    Ok(prs
        .iter()
        .filter_map(|on| {
            let body = link_body(on, &prs)?;
            let c = AddComment {
                host: on.host,
                acts_as: p.acts_as.clone(),
                repo: on.repo.clone(),
                on: CommentOn::Pr { number: on.number },
                body,
            };
            let target = format!("pr:{}:{}", on.repo, on.branch);
            Some(comment(&c, io.space(), target, &what, now))
        })
        .collect())
}

/// What the comment on `on` says of the other PRs. Where everybody can read
/// it, it names no private repository. One that is not known counts as
/// private when it is named, and as public when the comment is on it.
fn link_body(on: &PrRef, prs: &[&PrRef]) -> Option<String> {
    let mut body = String::from("This PR is part of one change with:\n");
    let mut any = false;
    for x in prs.iter().filter(|x| x.url != on.url) {
        if on.private == Some(true) || x.private == Some(false) {
            body.push_str(&format!("\n- {} in {}: {}", x.title, x.repo, x.url));
            any = true;
        }
    }
    any.then_some(body)
}

async fn io_patch_other<I: SpaceIo>(
    io: &I,
    space: &str,
    item: &str,
    patch: Value,
) -> Result<(), String> {
    let cmd = Cmd::Patch {
        kind: "workitem".into(),
        id: item.into(),
        patch,
    };
    io.write_in(space, cmd).await.map(|_| ())
}

fn ensure(item: &InboxItem) -> Cmd {
    Cmd::Ensure {
        kind: "inbox".into(),
        id: item.id.clone(),
        parent: None,
        sort: item.created as i64,
        data: serde_json::to_value(item).expect("items serialize"),
    }
}

/// Records a failed try. Returns true when the effect gave up: it then
/// shows in the Inbox as a problem with Retry.
pub async fn fail<I: SpaceIo>(io: &I, e: &Effect, err: &str, now: u64) -> Result<bool, String> {
    let tries = e.attempts + 1;
    if tries < MAX_ATTEMPTS {
        io.write(Cmd::OutboxFailed {
            key: e.key.clone(),
            error: err.into(),
            now,
            next_try: Some(now + backoff(e.attempts)),
        })
        .await?;
        return Ok(false);
    }
    let what = match e.kind.as_str() {
        OPEN_PR => format!(
            "Ether could not open the PR for {} in {}",
            e.payload["branch"].as_str().unwrap_or_default(),
            e.payload["repo"].as_str().unwrap_or_default()
        ),
        COMMENT => format!(
            "Ether could not comment in {}",
            e.payload["repo"].as_str().unwrap_or_default()
        ),
        k => format!("Ether could not carry out {k}"),
    };
    let item = InboxItem {
        id: key_id("ib", &[io.space(), "effect", &e.key, &now.to_string()]),
        space: io.space().into(),
        kind: InboxKind::Problem,
        project: e.payload["project"].as_str().map(String::from),
        thread: e.payload["thread"].as_str().map(String::from),
        run: e.payload["run"].as_str().map(String::from),
        agent: e.payload["agent"].as_str().map(String::from),
        person: e.payload["person"].as_str().map(String::from),
        title: what,
        body: format!("It failed {tries} times. The last error:\n\n{err}"),
        options: vec!["Retry".into()],
        answer: None,
        resolved: None,
        snoozed_until: None,
        created: now,
        effect: Some(e.key.clone()),
        about: None,
        asker: None,
        pushed: None,
        resolved_by_pr: None,
    };
    io.write(Cmd::Batch {
        cmds: vec![
            Cmd::OutboxFailed {
                key: e.key.clone(),
                error: err.into(),
                now,
                next_try: None,
            },
            ensure(&item),
        ],
        effects: Vec::new(),
    })
    .await?;
    Ok(true)
}

/// The drain loop of a node: on the spaces that it leads, at each write
/// and every few seconds (for effects that wait for their next try).
pub fn spawn(
    app: Arc<Outbox>,
    mut stopped: tokio::sync::watch::Receiver<bool>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut changed = app.spaces.subscribe();
        let mut tick = tokio::time::interval(Duration::from_secs(2));
        loop {
            tokio::select! {
                _ = tick.tick() => {}
                r = changed.recv() => {
                    if let Err(tokio::sync::broadcast::error::RecvError::Closed) = r {
                        return;
                    }
                }
                _ = app.kick.notified() => {}
                _ = stopped.changed() => return,
            }
            drain_led(&app).await;
        }
    })
}

/// One drain of every space that this node leads.
pub async fn drain_led(app: &Arc<Outbox>) {
    let _one = app.busy.lock().await;
    let spaces = match ether_runs::spaces_of(app).await {
        Ok(s) => s,
        Err(_) => return,
    };
    let hosts = NodeHosts(app.clone());
    for space in spaces {
        if !app.spaces.leads(&space) {
            continue;
        }
        let io = NodeSpace {
            app: app.clone(),
            space: space.clone(),
        };
        if let Err(e) = drain(&io, &hosts, app.now(), &app.node_name).await {
            eprintln!("outbox {space}: {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// In a project with a public and a private repository, nothing that
    /// everybody can read names the private one.
    #[test]
    fn a_public_pr_names_no_private_one() {
        let pr = |repo: &str, private: Option<bool>| -> PrRef {
            let v = json!({
                "host": "github", "repo": repo, "number": 1, "title": format!("In {repo}"),
                "url": format!("https://h/{repo}/pull/1"), "branch": "ether/x", "state": "open",
                "checks": "none", "failed_checks": [], "review_comments": 0, "auto_fix": true,
                "private": private,
            });
            serde_json::from_value(v).unwrap()
        };
        let open = pr("o/open", Some(false));
        let hidden = pr("o/hidden", Some(true));
        let unknown = pr("o/unknown", None);
        let all = [&open, &hidden, &unknown];
        assert_eq!(link_body(&open, &all), None);
        let b = link_body(&unknown, &all).unwrap();
        assert!(b.contains("o/open") && !b.contains("hidden"), "{b}");
        let b = link_body(&hidden, &all).unwrap();
        assert!(b.contains("o/open") && b.contains("o/unknown"), "{b}");
        let more = pr("o/more", Some(false));
        let b = link_body(&open, &[&open, &hidden, &more]).unwrap();
        assert!(b.contains("o/more") && !b.contains("hidden"), "{b}");
    }
}
