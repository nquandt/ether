//! Runs: placement, the run loop with a commit after each model call and
//! each tool call, resume on another node, and the PR loop.
//!
//! A run has a session lease with an epoch (`RunTake`). Every commit carries
//! the epoch, so the leader refuses a commit from a node that lost the run.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::process::Command;

use crate::app::*;
use crate::failure::{FailedTry, Failure};
use crate::gateway;
use crate::harness::{Pi, SandboxKind, Spec};
use crate::model::{Cmd, DEPLOYMENT, Query, merge};
use crate::remote::Remote;
use crate::runner_protocol::{CheckpointRepo, StageSetup};
use crate::sandbox::Size;
use crate::sandbox_settings::{MoreRoom, SandboxLimits};
use crate::spaces::{Res, SpaceError};
use crate::start_steps::{Start, StartState, StartWhat};
use crate::throttle::Why as Limit;
use crate::tools::registry::Who;
use crate::types::*;

mod waiting;

/// The runs that run on the node of `app` now.
pub fn running_count(app: &App) -> usize {
    app.running.load(Ordering::SeqCst)
}

/// What a queued run says until a node takes it.
fn waiting_text(app: &App) -> &'static str {
    app.words("Waiting for a free node", "Waiting for a free sandbox")
}

/// Ether fixes a PR by itself at most this many times.
const MAX_FIX_RUNS: u32 = 3;

pub fn title_of(text: &str) -> String {
    let line = text
        .lines()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("New thread")
        .trim();
    let mut t: String = line.chars().take(60).collect();
    if line.chars().count() > 60 {
        t.push('…');
    }
    t
}

/// `YYYY-MM` of a time in ms.
pub fn month_of(ms: u64) -> String {
    let days = (ms / 86_400_000) as i64;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}-{m:02}")
}

pub(crate) fn slug(text: &str) -> String {
    let s: String = text
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let parts: Vec<&str> = s.split('-').filter(|p| !p.is_empty()).take(5).collect();
    parts.join("-")
}

// ---- Starting and controlling runs (any node, through the store) ----

/// Why a personal chat of a team does not start on a shared model.
const OWN_MODEL: &str = "a personal chat uses a model of your own, not the shared models of the agents: add one in Settings, My models";

/// Why nothing starts for a person who left the Entra groups, or whom an
/// owner removed.
const INACTIVE: &str = "this person has no access to this Ether any more";

/// Why a run with no person starts only in a project that acts as an agent.
const NO_PERSON: &str = "only a project that acts as an agent starts work with no person";

/// Who a run acts as, its backend and its worker name. With no `starter` the
/// project itself starts it (a schedule, a trigger, a fix of its PR): only a
/// project that acts as an agent can.
pub(crate) async fn actor(
    app: &App,
    starter: Option<&Person>,
    space: &str,
    thread: &Thread,
    backend: Option<String>,
    model: Option<String>,
) -> Res<(ActsAs, Backend, String, String)> {
    if starter.is_some_and(|s| s.inactive || s.removed) {
        return Err(refused(INACTIVE));
    }
    let deployment = app.deployment().await?;
    let is_team = deployment.as_ref().and_then(|d| d.mode) == Some(crate::types::Mode::Team);
    let team = deployment.map(|d| d.team_space).unwrap_or_default();
    let project = match &thread.project {
        Some(p) => app.spaces.get::<Project>(&team, p).await?,
        None => None,
    };
    if let Some(p) = &project
        && let Some(starter) = starter
        && !p.readable_by(starter)
    {
        return Err(refused(format!(
            "{} is not a member of project {}",
            starter.name, p.name
        )));
    }
    let backends = app.spaces.list::<Backend>(DEPLOYMENT, None).await?;
    let pick_person_backend = |want: Option<String>, person: &str| -> Res<Backend> {
        // A personal model serves only its own person, and in a team the
        // shared models serve only the agents; with no choice, the person's
        // own model comes first.
        let usable = |b: &&Backend| b.serves_person(person, is_team);
        if let Some(id) = &want
            && let Some(b) = backends.iter().find(|b| &b.id == id && !usable(b))
        {
            return Err(refused(if b.is_personal() {
                "that model is another person's: choose another model"
            } else {
                OWN_MODEL
            }));
        }
        let found = match &want {
            Some(id) => backends.iter().filter(usable).find(|b| &b.id == id),
            None => backends
                .iter()
                .filter(usable)
                .find(|b| b.is_personal())
                .or_else(|| backends.iter().find(usable)),
        };
        found.cloned().ok_or_else(|| {
            refused(if is_team {
                OWN_MODEL
            } else {
                "add a model first: Settings, My models or Shared models"
            })
        })
    };
    // The agent that the person chose for the thread comes before the
    // project's. The rules are the same for both.
    let acting = project.as_ref().map(|p| match &thread.agent {
        Some(agent) => ActsAs::Agent {
            agent: agent.clone(),
        },
        None => p.acts_as.clone(),
    });
    match acting {
        Some(ActsAs::Agent { agent }) => {
            let project = project.as_ref().expect("an agent comes from a project");
            let a = crate::progress::agent_of(app, &team, &agent, project).await?;
            if a.stopped {
                return Err(refused(format!(
                    "{} is stopped: start it on its Agent page",
                    a.name
                )));
            }
            if a.month == month_of(now_ms()) && a.spent_cents >= a.budget_cents {
                return Err(refused(format!(
                    "{} used its whole budget for this month",
                    a.name
                )));
            }
            let be = backends
                .iter()
                .find(|b| b.id == a.backend)
                .cloned()
                .ok_or_else(|| refused("the agent's model is gone"))?;
            if be.is_personal() {
                return Err(refused(
                    "a personal model is for its person only: give the agent an API key or an endpoint",
                ));
            }
            let model = model.unwrap_or(a.model.clone());
            Ok((ActsAs::Agent { agent: a.id }, be, model, a.name))
        }
        Some(ActsAs::Owner { person }) => {
            let starter = starter.ok_or_else(|| refused(NO_PERSON))?;
            if person != starter.id {
                return Err(refused(
                    "this project acts as its owner, so only its owner can start runs",
                ));
            }
            let be = pick_person_backend(backend, &person)?;
            let model = model.unwrap_or(be.default_model.clone());
            Ok((ActsAs::Owner { person }, be, model, "Assistant".into()))
        }
        None => {
            let starter = starter.ok_or_else(|| refused(NO_PERSON))?;
            if space != starter.space {
                return Err(refused("a personal space is for its person only"));
            }
            let be = pick_person_backend(backend, &starter.id)?;
            let model = model.unwrap_or(be.default_model.clone());
            Ok((
                ActsAs::Owner {
                    person: starter.id.clone(),
                },
                be,
                model,
                "Assistant".into(),
            ))
        }
    }
}

/// Queues a run for a thread. A node with a free slot takes it.
pub async fn start_run(
    app: &App,
    starter: &Person,
    space: &str,
    thread_id: &str,
    backend: Option<String>,
    model: Option<String>,
) -> Res<Run> {
    let why = Why::Message;
    start_run_as(
        app,
        Some(starter),
        space,
        thread_id,
        backend,
        model,
        None,
        why,
    )
    .await
}

/// Queues a run with the ID `key` (see [`key_id`]), once: a step that runs
/// again finds the run of its first run, and starts no second one. With no
/// `starter`, the project starts it as its agent.
pub async fn start_run_once(
    app: &App,
    starter: Option<&Person>,
    space: &str,
    thread_id: &str,
    key: String,
) -> Res<Run> {
    let why = Why::Message;
    start_run_as(app, starter, space, thread_id, None, None, Some(key), why).await
}

/// Starts the run after `run`, which ended, for a message that it did not
/// read. Everyone who finds such a message gets the same run. None: the
/// thread has a later run already, which looks for itself.
pub async fn start_next(app: &App, person: &Person, run: &Run) -> Res<Option<Run>> {
    let thread = app.spaces.get::<Thread>(&run.space, &run.thread).await?;
    if thread.is_none_or(|t| t.run.as_ref() != Some(&run.id)) {
        return Ok(None);
    }
    let key = key_id("run", &[&run.id, "next"]);
    let (space, id, why) = (&run.space, &run.thread, Why::Late);
    let once = Some(key.clone());
    match start_run_as(app, Some(person), space, id, None, None, once, why).await {
        Ok(r) => Ok(Some(r)),
        // Another caller saved it at the same moment.
        Err(e) => match app.spaces.get::<Run>(space, &key).await? {
            Some(r) => Ok(Some(r)),
            None => Err(e),
        },
    }
}

/// A message can come after the last look of a run at its thread and before
/// its end is in the store. No run would read it: the next one starts here.
/// It reads only the store, so it can run at any time and again.
pub async fn read_late(app: &App, space: &str, run: &str) -> Res<Option<Run>> {
    let Some(run) = app.spaces.get::<Run>(space, run).await? else {
        return Ok(None);
    };
    if run.state != RunState::Done || run.helper.is_some() {
        return Ok(None);
    }
    let q = Query::List {
        kind: <Message as crate::model::Obj>::KIND.into(),
        parent: Some(run.thread.clone()),
        after: Some(run.seen_message as i64),
        limit: Some(50),
        desc: false,
    };
    let said = app.spaces.list_q::<Message>(space, q).await?;
    let Some(m) = said.iter().find(|m| m.author == AuthorKind::Person) else {
        return Ok(None);
    };
    match app.spaces.get::<Person>(DEPLOYMENT, &m.author_id).await? {
        Some(p) => start_next(app, &p, &run).await,
        None => Ok(None),
    }
}

/// How long after its end [`late_tick`] looks at a run.
const LATE: u64 = 60 * 60 * 1000;

/// [`read_late`] for the runs that ended in the last hour, in the spaces that
/// this node leads: the node of a run can stop just after the run's end.
pub async fn late_tick(app: &App, spaces: &[String]) -> Res<()> {
    let since = now_ms().saturating_sub(LATE);
    for space in spaces.iter().filter(|s| app.spaces.leads(s)) {
        let q = Query::List {
            kind: <Run as crate::model::Obj>::KIND.into(),
            parent: None,
            after: None,
            limit: Some(200),
            desc: true,
        };
        for r in app.spaces.list_q::<Run>(space, q).await? {
            if r.state != RunState::Done || r.updated < since {
                continue;
            }
            match read_late(app, space, &r.id).await {
                // The person may not start a run there any more.
                Ok(_) | Err(SpaceError::Refused(_)) => {}
                Err(e) => return Err(e),
            }
        }
    }
    Ok(())
}

/// Opens the PR (or updates the open one) with the changes that the thread
/// keeps: a run that takes the thread's sandbox, or a new one from the
/// checkpoint, and ships with no turn of the model.
pub async fn open_pr(app: &App, starter: &Person, space: &str, thread_id: &str) -> Res<Run> {
    let thread = app
        .spaces
        .get::<Thread>(space, thread_id)
        .await?
        .ok_or_else(|| refused("no such thread"))?;
    let last = match &thread.run {
        Some(r) => app.spaces.get::<Run>(space, r).await?,
        None => None,
    };
    let last = last.ok_or_else(|| refused(NOTHING_KEPT))?;
    if last.state.active() {
        return Err(refused(
            "the thread still works: open the PR when it is done, or ask for it in a message",
        ));
    }
    if last.kept.is_none() {
        return Err(refused(NOTHING_KEPT));
    }
    // Two people who press at the same time get the same run.
    let key = Some(key_id("run", &[&last.id, "open-pr"]));
    let why = Why::OpenPr;
    let run = start_run_as(app, Some(starter), space, thread_id, None, None, key, why).await?;
    // The thread shows who asked, and the agent reads it before its next turn.
    app.system_message_once(
        space,
        thread_id,
        &key_id("msg", &[&run.id, "open-pr"]),
        &format!(
            "{} asked for the PR: Ether ships the changes that the thread kept.",
            starter.name
        ),
    )
    .await?;
    Ok(run)
}

const NOTHING_KEPT: &str = "this thread has no changes that wait for a PR";

/// Whether `person` may start the next run of `thread` now.
pub(crate) async fn may_start(app: &App, person: &Person, thread: &Thread) -> Res<()> {
    actor(app, Some(person), &thread.space, thread, None, None)
        .await
        .map(drop)
}

/// What a run is for.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Why {
    Message,
    /// A message that the last run did not read (see [`start_next`]).
    Late,
    /// A fix that the PR loop asks for: it goes to the PR, whatever the
    /// project's default is.
    FixPr,
    /// Only to ship the kept changes.
    OpenPr,
}

#[allow(clippy::too_many_arguments)]
async fn start_run_as(
    app: &App,
    starter: Option<&Person>,
    space: &str,
    thread_id: &str,
    backend: Option<String>,
    model: Option<String>,
    key: Option<String>,
    why: Why,
) -> Res<Run> {
    if crate::seed::is_seed(thread_id) {
        return Err(refused(
            "this is a demo thread (seed data): start a new thread to run work",
        ));
    }
    let thread = app
        .spaces
        .get::<Thread>(space, thread_id)
        .await?
        .ok_or_else(|| refused("no such thread"))?;
    if thread.imported.is_some() {
        return Err(refused(crate::import::READ_ONLY));
    }
    if thread.local.is_some() {
        return Err(refused(crate::local_session::IN_THE_TERMINAL));
    }
    if thread.helper.is_some() {
        return Err(refused(crate::helpers::FOR_ITS_PARENT));
    }
    if let Some(id) = &key
        && let Some(r) = app.spaces.get::<Run>(space, id).await?
    {
        if thread.run.as_deref() != Some(id.as_str()) {
            app.spaces
                .patch::<Thread>(
                    space,
                    &thread.id,
                    json!({"run": id, "state": ThreadState::Running, "worker": r.worker, "updated": now_ms()}),
                )
                .await?;
        }
        return Ok(r);
    }
    let (acts_as, be, model, worker) = actor(app, starter, space, &thread, backend, model).await?;
    let team = app
        .deployment()
        .await?
        .map(|d| d.team_space)
        .unwrap_or_default();
    let project = match &thread.project {
        Some(p) => app.spaces.get::<Project>(&team, p).await?,
        None => None,
    };
    if project.as_ref().is_some_and(|p| p.archived.is_some()) {
        return Err(refused(crate::api::ARCHIVED));
    }
    // A later run in the same thread goes on with the same branch and PR.
    let prev = match &thread.run {
        Some(r) => app.spaces.get::<Run>(space, r).await?,
        None => None,
    };
    let (repos, finished) = repos_of(project.as_ref(), &thread, prev.as_ref());
    let now = now_ms();
    let id = key.clone().unwrap_or_else(|| new_id("run"));
    let mut run = Run {
        repos,
        activity: Some(waiting_text(app).into()),
        seen_message: prev.as_ref().map(|p| p.seen_message).unwrap_or(0),
        fix_runs: prev.as_ref().map(|p| p.fix_runs).unwrap_or(0),
        needs: project
            .as_ref()
            .map(|p| p.needs.clone())
            .unwrap_or_default(),
        // Best where the sandbox of the thread's last turn still is.
        prefer_node: crate::kept::holder(app, space, &thread.id, &thread.created_by)
            .await
            .or_else(|| project.as_ref().and_then(|p| p.prefer_node.clone())),
        end_choice: matches!(why, Why::FixPr | Why::OpenPr).then_some(EndChoice {
            what: WhenDone::OpenPr,
            reason: None,
        }),
        kept: prev.as_ref().and_then(|p| p.kept.clone()),
        ship_only: why == Why::OpenPr,
        more_room: prev.as_ref().and_then(|p| p.more_room),
        // A run with a key is one that Ether starts.
        starter: starter
            .filter(|_| why == Why::Late || why == Why::Message && key.is_none())
            .map(|p| p.id.clone()),
        ..Run::queued(
            id,
            &thread,
            acts_as,
            worker.clone(),
            be.id.clone(),
            model,
            now,
        )
    };
    crate::progress::save_new_run(app, space, &mut run, key.is_some()).await?;
    // The next run continues the Pi session of the previous one.
    if let Some(p) = &prev {
        let st = app
            .spaces
            .query(
                space,
                Query::Get {
                    kind: "runstate".into(),
                    id: p.id.clone(),
                },
            )
            .await?;
        if !st.is_null() {
            app.spaces
                .write(
                    space,
                    Cmd::Put {
                        kind: "runstate".into(),
                        id: run.id.clone(),
                        parent: None,
                        sort: 0,
                        data: json!({"session": st["session"], "from": p.id, "fresh": true,
                            "files": crate::step_files::carried(&st, &finished)}),
                    },
                )
                .await?;
        }
        let diff = app
            .spaces
            .query(
                space,
                Query::Get {
                    kind: "diff".into(),
                    id: p.id.clone(),
                },
            )
            .await?;
        // A repository that left the list keeps its entry.
        let mut diff = diff_repos(&diff, p);
        diff.retain(|e| !finished.contains(&diff_key(e)));
        if !diff.is_empty() {
            put_diff(app, space, &run.id, &diff).await?;
        }
    }
    app.spaces
        .patch::<Thread>(
            space,
            &thread.id,
            json!({"run": run.id, "state": ThreadState::Running, "worker": worker, "updated": now}),
        )
        .await?;
    Ok(run)
}

/// A later run goes on with the branch and the PR of `prev`: no PR yet, or
/// one that is open on a branch that is still there.
pub fn continues_pr(prev: &RunRepo) -> bool {
    match &prev.pr {
        None => true,
        Some(pr) => pr.state == "open" && !pr.branch_deleted,
    }
}

/// The repositories of a run that starts: the list of its project, or of its
/// personal thread. Each goes on from `prev`, the thread's run before. A
/// merged or closed PR, or a deleted branch, is finished work: that
/// repository gets a new branch from the base and a new PR. Also the keys of
/// these, except where the thread keeps changes.
fn repos_of(
    project: Option<&Project>,
    thread: &Thread,
    prev: Option<&Run>,
) -> (Vec<RunRepo>, Vec<String>) {
    let mut list: Vec<RunRepo> = match project {
        Some(p) => p
            .repos
            .iter()
            .map(|r| RunRepo::new(r.host, &r.name, Some(r.default_branch.clone())))
            .collect(),
        None => thread
            .repos
            .iter()
            .map(|r| RunRepo::new(r.host, &r.name, None))
            .collect(),
    };
    let mut finished = Vec::new();
    let mut new = Vec::new();
    let mut branch = None;
    for (i, r) in list.iter_mut().enumerate() {
        // By its name: two in one list never have the same, and a run of an
        // older version does not know its host.
        let old = prev
            .iter()
            .flat_map(|p| &p.repos)
            .find(|o| o.name.eq_ignore_ascii_case(&r.name));
        match old {
            Some(o) if continues_pr(o) => {
                branch = branch.or(o.branch.clone());
                let mut o = o.clone();
                o.host = r.host;
                o.folder = r.folder.clone();
                o.name = r.name.clone();
                o.base = o.base.or(r.base.take());
                if let Some(pr) = &mut o.pr {
                    pr.host = r.host;
                    pr.repo = r.name.clone();
                }
                *r = o;
            }
            // Kept changes are in no PR: they go on also when that PR is
            // finished.
            Some(o) if o.kept => {
                r.changes = o.changes.clone();
                r.kept = true;
                r.kept_print = o.kept_print.clone();
            }
            Some(_) => finished.push(r.key()),
            None => new.push(i),
        }
    }
    // One that is new in the list takes the branch name of the others.
    for i in new {
        list[i].branch = branch.clone();
    }
    (list, finished)
}

/// The entries of a run's diff object, one for each repository with a saved
/// change. The one text of an older version is that of the run's one
/// repository.
pub fn diff_repos(v: &Value, run: &Run) -> Vec<Value> {
    if let Some(list) = v["repos"].as_array() {
        return list.clone();
    }
    match (v["text"].as_str(), run.repos.first()) {
        (Some(text), Some(r)) => vec![diff_entry(r, text, &v["restore"], &v["start"])],
        _ => Vec::new(),
    }
}

/// `text` is the whole change against the base (for people); `restore` is
/// the change against `start`, the commit that the run started from (for a
/// resume).
fn diff_entry(r: &RunRepo, text: &str, restore: &Value, start: &Value) -> Value {
    json!({"key": r.key(), "host": r.host, "name": r.name, "folder": r.folder,
           "text": text, "restore": restore, "start": start})
}

/// The print of a kept change: equal while the change is the same, also when
/// it moved to another commit (no blob IDs and no line numbers).
fn kept_print(diff: &str) -> String {
    use sha2::Digest as _;
    let mut h = sha2::Sha256::new();
    for l in diff.lines() {
        if !l.starts_with("index ") && !l.starts_with("@@ ") {
            h.update(l);
            h.update("\n");
        }
    }
    data_encoding::HEXLOWER.encode(&h.finalize())
}

fn diff_key(entry: &Value) -> String {
    entry["key"].as_str().unwrap_or_default().to_string()
}

async fn put_diff(app: &App, space: &str, run: &str, repos: &[Value]) -> Res<()> {
    let mut data = json!({ "repos": repos });
    // The form of v0.1.7, for the nodes that are not updated yet.
    if let [one] = repos {
        for f in ["text", "restore", "start"] {
            data[f] = one[f].clone();
        }
    }
    app.spaces
        .write(
            space,
            Cmd::Put {
                kind: "diff".into(),
                id: run.into(),
                parent: None,
                sort: 0,
                data,
            },
        )
        .await
        .map(|_| ())
}

pub async fn answer(app: &App, space: &str, run: &str, text: &str) -> Res<()> {
    // No node runs a seeded run: the answer ends its question at once.
    if crate::seed::is_seed(run)
        && let Some(r) = app.spaces.get::<Run>(space, run).await?
    {
        app.spaces
            .patch::<Run>(
                space,
                run,
                json!({"answer": text, "question": null, "state": RunState::Done, "activity": null}),
            )
            .await?;
        return app
            .spaces
            .patch::<Thread>(space, &r.thread, json!({"state": ThreadState::Idle}))
            .await;
    }
    app.spaces
        .patch::<Run>(space, run, json!({"answer": text}))
        .await
}

/// Stops run `run`. The request is in the store before the look at the run,
/// and a node that takes or parks a run looks at the request after its own
/// write: one of the two always sees the other, so no Stop is lost.
pub async fn request_stop(app: &App, space: &str, run: &str) -> Res<()> {
    let get = || async {
        let r = app.spaces.get::<Run>(space, run).await?;
        r.ok_or_else(|| refused("no such run"))
    };
    get().await?;
    app.spaces
        .patch::<Run>(space, run, json!({"stop_requested": true}))
        .await?;
    let r = get().await?;
    // No node runs a queued, a parked or a seeded run: it stops at once. A
    // taken run is queued until its first commit: its node stops it.
    let free = r.lease_until < app.now();
    let parked = r.parked && r.state == RunState::NeedsInput;
    if (free && (r.state == RunState::Queued || parked)) || crate::seed::is_seed(&r.id) {
        app.spaces
            .patch::<Run>(
                space,
                run,
                json!({"state": RunState::Stopped, "activity": null, "question": null,
                       "ui_request": null, "waiting": null, "waits_on": null, "updated": now_ms()}),
            )
            .await?;
        app.spaces
            .patch::<Thread>(space, &r.thread, json!({"state": ThreadState::Idle}))
            .await?;
        crate::helpers::parent_ended(app, &r).await?;
        app.wake_runs.notify_one();
    }
    Ok(())
}

/// A Stop that came while run `run` parked: it stops now. It must not wait
/// for a free slot, because the helpers of the run can hold all of them.
pub async fn stop_parked(app: &App, space: &str, run: &str) -> Res<()> {
    match app.spaces.get::<Run>(space, run).await? {
        Some(r) if r.parked && r.stop_requested => request_stop(app, space, run).await,
        _ => Ok(()),
    }
}

/// `person` starts a failed run again: with the same checks as a new run.
/// `more`: in a sandbox with more of what ran out.
pub async fn retry(app: &App, person: &Person, space: &str, run: &str, more: bool) -> Res<()> {
    let r = app
        .spaces
        .get::<Run>(space, run)
        .await?
        .ok_or_else(|| refused("no such run"))?;
    if crate::seed::is_seed(&r.id) {
        return Err(refused(
            "this is a demo run (seed data): start a new thread to run work",
        ));
    }
    if let (Some(p), Some(d)) = (&r.project, app.deployment().await?)
        && app
            .spaces
            .get::<Project>(&d.team_space, p)
            .await?
            .is_some_and(|p| p.archived.is_some())
    {
        return Err(refused(crate::api::ARCHIVED));
    }
    if r.helper.is_some() {
        return Err(refused(crate::helpers::FOR_ITS_PARENT));
    }
    if r.state != RunState::Failed {
        return Err(refused("only a failed run starts again"));
    }
    let thread = app
        .spaces
        .get::<Thread>(space, &r.thread)
        .await?
        .ok_or_else(|| refused("no such thread"))?;
    if thread.run.as_deref() != Some(run) {
        return Err(refused("the thread has a newer run: send a message there"));
    }
    actor(
        app,
        Some(person),
        space,
        &thread,
        Some(r.backend.clone()),
        None,
    )
    .await?;
    let mut patch = json!({"state": RunState::Queued, "holder": "", "lease_until": 0, "error": null,
        "stop_requested": false, "activity": waiting_text(app), "failure": null, "tries": []});
    if more {
        let limits = app
            .deployment()
            .await?
            .map(|d| d.sandbox_limits)
            .unwrap_or_default();
        let room = r.failure.as_ref().and_then(|f| f.room(&limits));
        let room = room.ok_or_else(|| {
            refused("this deployment allows no larger sandbox: retry the run as it was")
        })?;
        let had = r.more_room.unwrap_or_default();
        patch["more_room"] = json!(MoreRoom {
            memory_gb: room.memory_gb.or(had.memory_gb),
            disk_gb: room.disk_gb.or(had.disk_gb),
        });
    }
    app.spaces.patch::<Run>(space, run, patch).await?;
    app.spaces
        .patch::<Thread>(space, &r.thread, json!({"state": ThreadState::Running}))
        .await
}

/// The first turn of a run that moved to another node, with nothing new to
/// say. A turn is never empty (see [`prompt_text`]).
pub const CONTINUE_MOVED: &str = "Ether moved this run to another node after a stop. Your files are as you left them. Continue the task from where you stopped.";
/// The first turn of a retry, or of a later run, that goes on from the
/// saved session with nothing new to say.
pub const CONTINUE_RETRY: &str = "Ether started this run again from where it stopped. Your files are as you left them. Continue the task from where you stopped; if it is done, say so and end with the summary.";

/// The text of the first turn of a run: the messages after `seen` (with a
/// saved session, the person's only: the session has the agent's own), the
/// note first. With nothing new: [`CONTINUE_MOVED`] for a run that moved, or
/// [`CONTINUE_RETRY`] for one that goes on from its saved session. With no
/// session and no messages, nothing (a thread has its first message).
pub fn prompt_text(
    msgs: &[Message],
    seen: u64,
    has_session: bool,
    resumed: bool,
    note: Option<String>,
) -> String {
    let mut new: Vec<String> = note.into_iter().collect();
    new.extend(
        msgs.iter()
            .filter(|m| m.created > seen)
            .filter(|m| !(has_session && m.author == AuthorKind::Agent))
            .map(|m| match m.author {
                AuthorKind::Agent if !has_session => format!("(Your earlier answer) {}", m.body),
                _ => m.body.clone(),
            }),
    );
    if new.is_empty() {
        if resumed {
            return CONTINUE_MOVED.into();
        }
        if has_session {
            return CONTINUE_RETRY.into();
        }
    }
    new.join("\n\n")
}

// ---- The runner on each node ----

pub struct Runner {
    pub app: Arc<App>,
    pub sandbox: SandboxKind,
    /// The gateway base as a sandbox sees it.
    pub gateway: String,
    /// The session lease of a run; the node renews it at a third of this.
    pub run_lease: Duration,
    /// Fire schedules and catch up events, on the leader of the team space.
    pub scheduler: bool,
    /// How often the leader reads the open PRs.
    pub pr_poll: Duration,
    /// The microsandbox home of the node (`msb_home` in the config).
    pub msb_home: Option<std::path::PathBuf>,
    /// The limits of a run on the model gateway.
    pub gateway_limits: crate::gateway::GatewayLimits,
    /// The limits of a run on the Git route.
    pub git_limits: crate::git_route::GitLimits,
    /// The folder of the Git mirror cache, if it is on.
    pub git_mirror: Option<PathBuf>,
    /// How long a run that waits on a question keeps its sandbox
    /// (`sandbox_idle_ms`); then it parks.
    pub idle: Duration,
    /// The runs of this node that wait on a question, with the time since
    /// when, and the one that `place` asked to park now for a queued run.
    pub idle_runs: Idle,
    /// The sandbox group of this machine. A run whose kind can run
    /// `ether-runner` goes through it (see [`runner_command`]); none: every
    /// run takes the stdio path.
    pub group: Option<Arc<dyn crate::sandbox::SandboxGroup>>,
    /// The deployment and this node, for sandbox names and labels.
    pub deployment: String,
    pub node_id: String,
    /// The node's sandbox listener (the gateway listener).
    pub listener: std::net::SocketAddr,
    /// The image and the node's address for runs on the ACA sandbox group,
    /// from the node setting `aca`; none: no runs on it.
    pub aca_runs: Option<crate::sandbox::aca::AcaRuns>,
    /// The node's egress gateway (see [`crate::egress_gw`]).
    pub egress: Option<Arc<crate::egress_gw::NodeEgress>>,
    /// The local group's egress proxy sends the ruled hosts' calls to the
    /// egress gateway.
    pub egress_local: bool,
}

/// The harness of a run: Pi over stdio on this node, or `ether-runner` in a
/// sandbox of the node's group. Both take Pi's RPC commands and give Pi's
/// events, so the run's lifecycle code is the same for both.
pub enum Harness {
    Local(Box<Pi>),
    Remote(Box<Remote>),
}

impl Harness {
    pub async fn send(&mut self, v: Value) -> std::io::Result<()> {
        match self {
            Harness::Local(p) => p.send(v).await,
            Harness::Remote(r) => {
                r.send(&v);
                Ok(())
            }
        }
    }

    pub async fn next(&mut self) -> Option<Value> {
        match self {
            Harness::Local(p) => p.next().await,
            Harness::Remote(r) => r.next().await,
        }
    }

    pub fn exit_reason(&self) -> String {
        match self {
            Harness::Local(p) => p.exit_reason(),
            Harness::Remote(r) => r.exit_reason(),
        }
    }

    /// The run's `runstate` now: the harness session, and through the
    /// runner the files of the same step.
    pub fn state(&self) -> Option<Value> {
        match self {
            Harness::Local(p) => p.session().map(|s| json!({"session": s})),
            Harness::Remote(r) => r.state(),
        }
    }

    pub async fn stop(self) {
        match self {
            Harness::Local(p) => (*p).stop().await,
            Harness::Remote(r) => r.stop().await,
        }
    }
}

/// The command that starts `ether-runner` in a sandbox of `kind`, or none
/// where the kind does not run it on this node yet:
///
/// - host (tests only): the command in `ETHER_HOST_RUNNER`, else in the
///   file `host-runner.json` of the data folder, a JSON array such as
///   `["node", "<checkout>/runner/src/main.ts"]`; the host kind has no image
///   to take the runner from.
/// - microsandbox: the image's `ether-runner`.
///   `ETHER_SANDBOX_RUNNER=0` goes back to Pi over stdio, which has open
///   internet access and loses more after a power cut; it goes away in a
///   release after 0.1.22.
/// - aca: the image's `ether-runner` (the image is the node setting
///   `aca.image`; a node whose `aca` lacks a setting for runs has no slots,
///   see [`crate::harness::check_slots`]).
pub fn runner_command(kind: SandboxKind, data_dir: &Path) -> Option<Vec<String>> {
    match kind {
        SandboxKind::Host => std::env::var("ETHER_HOST_RUNNER")
            .ok()
            .or_else(|| std::fs::read_to_string(data_dir.join("host-runner.json")).ok())
            .and_then(|v| serde_json::from_str::<Vec<String>>(&v).ok())
            .filter(|c| !c.is_empty()),
        SandboxKind::Microsandbox => (std::env::var("ETHER_SANDBOX_RUNNER").as_deref() != Ok("0"))
            .then(|| vec!["ether-runner".to_string()]),
        SandboxKind::Aca => Some(vec!["ether-runner".to_string()]),
    }
}

/// The changes of a `git diff --numstat`.
fn changes_of(stat: &str) -> Changes {
    let mut ch = Changes::default();
    for l in stat.lines().filter(|l| !l.trim().is_empty()) {
        let mut p = l.split('\t');
        let a = p.next().unwrap_or("0").parse().unwrap_or(0);
        let d = p.next().unwrap_or("0").parse().unwrap_or(0);
        let path = p.next().unwrap_or_default().to_string();
        ch.additions += a;
        ch.deletions += d;
        ch.files.push(FileChange {
            path,
            additions: a,
            deletions: d,
        });
    }
    ch
}

/// The runs of a node that wait on a question (see [`Runner::idle_runs`]).
#[derive(Default)]
pub struct Idle {
    since: std::sync::Mutex<std::collections::BTreeMap<String, tokio::time::Instant>>,
    park: std::sync::Mutex<Option<String>>,
}

impl Idle {
    fn start(&self, run: &str) {
        self.since
            .lock()
            .expect("lock")
            .insert(run.to_string(), tokio::time::Instant::now());
    }

    fn end(&self, run: &str) {
        self.since.lock().expect("lock").remove(run);
        let mut p = self.park.lock().expect("lock");
        if p.as_deref() == Some(run) {
            *p = None;
        }
    }

    fn any(&self) -> bool {
        !self.since.lock().expect("lock").is_empty()
    }

    /// Asks the run that has waited longest to park, unless a park is
    /// under way. True if one was asked.
    fn park_oldest(&self) -> bool {
        let mut p = self.park.lock().expect("lock");
        if p.is_some() {
            return false;
        }
        let since = self.since.lock().expect("lock");
        *p = since
            .iter()
            .min_by_key(|(_, t)| **t)
            .map(|(id, _)| id.clone());
        p.is_some()
    }

    fn asked(&self, run: &str) -> bool {
        self.park.lock().expect("lock").as_deref() == Some(run)
    }
}

/// Whether a node may take run `r` at `now`: queued, or its node stopped
/// (the lease ran out). A taken run stays queued until its first commit, so
/// the lease counts there too: a slow start is not a free run. A parked run that waits on a question waits with
/// no node until the answer or a Stop comes.
fn claimable(r: &Run, now: u64) -> bool {
    match r.state {
        RunState::Queued | RunState::Running => r.lease_until < now,
        RunState::NeedsInput => {
            r.lease_until < now && (!r.parked || r.answer.is_some() || r.stop_requested)
        }
        _ => false,
    }
}

/// Whether a run that has waited on a question since `since` parks now: the
/// idle window is over, or `place` asked for its slot.
fn park_due(since: tokio::time::Instant, window: Duration, asked: bool) -> bool {
    asked || since.elapsed() >= window
}

impl Runner {
    /// Places runs on this node while it has free slots, and runs the PR loop
    /// for the spaces that it leads. At a stop, each run hands over: it saves
    /// its session and frees its lease, so another node resumes it at once.
    /// The task ends when the runs have handed over; an abort of the task
    /// aborts the runs too.
    pub fn spawn(
        self: Arc<Self>,
        mut stop: tokio::sync::watch::Receiver<bool>,
    ) -> tokio::task::JoinHandle<()> {
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(
                Duration::from_secs(2)
                    .min(self.pr_poll)
                    .max(Duration::from_millis(50)),
            );
            let mut next_pr = tokio::time::Instant::now();
            let mut next_tick = tokio::time::Instant::now();
            let mut jobs = tokio::task::JoinSet::new();
            // The read of the work items from outside goes by itself, so a
            // slow answer holds no run and no schedule. The set ends it with
            // this task.
            let mut reads = tokio::task::JoinSet::new();
            // The notifications too: a push service can be slow.
            let mut pushes = tokio::task::JoinSet::new();
            loop {
                tokio::select! {
                    _ = tick.tick() => {}
                    _ = self.app.wake_prs.notified() => {
                        next_pr = tokio::time::Instant::now();
                    }
                    // A runner of a sandbox that outlived its gateway dialed
                    // this node: place now, so it is adopted at once.
                    _ = self.app.wake_runs.notified() => {}
                    _ = stop.changed() => {
                        while jobs.join_next().await.is_some() {}
                        self.app.keeper.drain(&self.app).await;
                        return;
                    }
                }
                while jobs.try_join_next().is_some() {}
                if let Err(e) = self.place(&mut jobs, &stop).await
                    && !matches!(e, SpaceError::Unavailable(_))
                {
                    eprintln!("runner: {e}");
                }
                while pushes.try_join_next().is_some() {}
                if self.scheduler && pushes.is_empty() {
                    let app = self.app.clone();
                    pushes.spawn(async move {
                        if let Err(e) = crate::push::tick(&app, app.now()).await
                            && !matches!(e, SpaceError::Unavailable(_))
                        {
                            eprintln!("notifications: {e}");
                        }
                    });
                }
                if tokio::time::Instant::now() >= next_pr {
                    next_pr = tokio::time::Instant::now() + self.pr_poll;
                    if let Err(e) = self.pr_loop().await {
                        self.app.spaces.log_failed("PR loop", &e);
                    }
                }
                if tokio::time::Instant::now() >= next_tick {
                    next_tick = tokio::time::Instant::now() + Duration::from_secs(30);
                    if self.scheduler
                        && let Err(e) = crate::triggers::tick(&self.app, now_ms()).await
                        && !matches!(e, SpaceError::Unavailable(_))
                    {
                        eprintln!("schedules: {e}");
                    }
                    while reads.try_join_next().is_some() {}
                    if self.scheduler && reads.is_empty() {
                        let app = self.app.clone();
                        reads.spawn(async move {
                            if let Err(e) = crate::work_source::tick(&app, now_ms()).await
                                && !matches!(e, SpaceError::Unavailable(_))
                            {
                                eprintln!("work items: {e}");
                            }
                        });
                    }
                    if let Err(e) = self.stop_lost_helpers().await
                        && !matches!(e, SpaceError::Unavailable(_))
                    {
                        eprintln!("helpers: {e}");
                    }
                    if let Err(e) = self.read_late_messages().await
                        && !matches!(e, SpaceError::Unavailable(_))
                    {
                        eprintln!("late messages: {e}");
                    }
                    // Quick chats close 24 h after their last message, on the
                    // leader of each personal space.
                    if let Err(e) = crate::quick::sweep(&self.app, self.app.now()).await
                        && !matches!(e, SpaceError::Unavailable(_))
                    {
                        eprintln!("quick chats: {e}");
                    }
                }
            }
        })
    }

    async fn spaces(&self) -> Res<Vec<String>> {
        spaces_of(&self.app).await
    }

    /// See [`late_tick`]. The loop does it each 30 seconds.
    pub async fn read_late_messages(&self) -> Res<()> {
        late_tick(&self.app, &self.spaces().await?).await
    }

    /// See [`crate::helpers::tick`]. The loop does it each 30 seconds.
    pub async fn stop_lost_helpers(&self) -> Res<()> {
        crate::helpers::tick(&self.app, &self.spaces().await?).await
    }

    async fn place(
        self: &Arc<Self>,
        jobs: &mut tokio::task::JoinSet<()>,
        stop: &tokio::sync::watch::Receiver<bool>,
    ) -> Res<()> {
        // A node that waits to update takes no new runs; a node with no
        // gateway role takes none at all.
        if self.app.updater.draining() || !self.app.roles.gateway {
            return Ok(());
        }
        let full = || {
            self.app.image_missing.load(Ordering::SeqCst)
                || running_count(&self.app) >= self.app.slots
        };
        for space in self.spaces().await? {
            // A full node still reads the runs if it leads the space (the
            // queued reasons) or has an idle run to park for a queued one.
            let leads = self.app.spaces.leads(&space);
            if full() && !leads && !self.idle_runs.any() {
                continue;
            }
            let q = Query::List {
                kind: "run".into(),
                parent: None,
                after: None,
                limit: Some(100),
                desc: true,
            };
            let runs = match self.app.spaces.list_q::<Run>(&space, q).await {
                Ok(r) => r,
                Err(SpaceError::Unavailable(_)) => continue,
                Err(e) => return Err(e),
            };
            // The run leases are on the app clock (the wall clock; tests set
            // it), the same clock as the renewals in `Job::run`.
            let now = self.app.now();
            let mine = self.app.board.mine();
            let others = self.app.board.live(now);
            for r in runs.into_iter().rev() {
                // A seeded run is for display only (see `crate::seed`).
                if crate::seed::is_seed(&r.id) {
                    continue;
                }
                if !claimable(&r, now) {
                    // A parked run that waits for helpers comes back when its
                    // wait is over, as the store says.
                    let waits = r.parked && r.waits_on.is_some() && r.lease_until < now;
                    if !waits
                        || !r.state.active()
                        || crate::helpers::wait_end(&self.app, &r).await?.is_none()
                    {
                        continue;
                    }
                }
                if leads && r.state == RunState::Queued {
                    self.note_waiting(&space, &r, mine.as_ref(), &others).await;
                }
                // A run whose sandbox still runs in this node's group moves
                // by reattach: the owner is the gateway of the sandbox's
                // group, and the sandbox has its slot already.
                let adopt = self.adoptable(&r).await;
                if let Some(a) = adopt {
                    self.take(jobs, stop, &space, r, now, Some(a)).await;
                    continue;
                }
                // The claim rule (see `crate::dispatch`). A node whose
                // capacity is not known takes any run, as before.
                let claim = match &mine {
                    Some(m) => {
                        let repos: Vec<String> = r.repos.iter().map(|x| x.name.clone()).collect();
                        let want = crate::dispatch::Want {
                            needs: &r.needs,
                            prefer: r.prefer_node.as_deref(),
                            repos: &repos,
                            since: r.started.max(r.lease_until),
                        };
                        crate::dispatch::claim(&self.app.node_id, m, &others, &want, now)
                    }
                    None => crate::dispatch::Claim::Take,
                };
                if claim != crate::dispatch::Claim::Take {
                    continue;
                }
                if full() {
                    // Out of slots, and no other live node has one for this
                    // run: the run that has waited longest on a question
                    // parks, and its slot goes to this run.
                    let elsewhere = others
                        .iter()
                        .any(|(_, c)| c.free > 0 && crate::dispatch::qualifies(c, &r.needs));
                    if !elsewhere {
                        self.idle_runs.park_oldest();
                    }
                    continue;
                }
                self.take(jobs, stop, &space, r, now, None).await;
            }
        }
        Ok(())
    }

    /// Takes run `r` at the next epoch and runs it: in a new sandbox, or in
    /// the sandbox `adopt` that is there.
    async fn take(
        self: &Arc<Self>,
        jobs: &mut tokio::task::JoinSet<()>,
        stop: &tokio::sync::watch::Receiver<bool>,
        space: &str,
        r: Run,
        now: u64,
        adopt: Option<crate::remote::Adopt>,
    ) {
        let take = Cmd::RunTake {
            id: r.id.clone(),
            node: self.app.node_id.clone(),
            now,
            ttl: self.run_lease.as_millis() as u64,
        };
        let Ok(epoch) = self.app.spaces.write(space, take).await else {
            return;
        };
        let epoch = epoch.as_u64().unwrap_or(0);
        self.app.running.fetch_add(1, Ordering::SeqCst);
        let me = self.clone();
        let space = space.to_string();
        let stop = stop.clone();
        jobs.spawn(async move {
            let app = me.app.clone();
            let mut job = Job::new(me, space.clone(), r, epoch, stop);
            job.adopt = adopt;
            let res = job.run().await;
            job.finish(res).await;
            app.keeper.run_ended(&app, &job.run.runner_sandbox);
            // A free slot, for a helper or for a parent whose wait is over.
            if job.run.helper.is_some() || job.run.waits_on.is_some() {
                app.wake_runs.notify_one();
            }
        });
    }

    /// The sandbox of run `r` to adopt, if it still runs where this node
    /// reaches it: in a shared group (it outlived its gateway), or one that
    /// this node made (the node restarted). A sandbox that is gone or
    /// stopped is none: the run restages from its checkpoint.
    async fn adoptable(&self, r: &Run) -> Option<crate::remote::Adopt> {
        if r.runner_sandbox.is_empty()
            || !matches!(r.state, RunState::Running | RunState::NeedsInput)
            || r.parked
        {
            return None;
        }
        let group = self.group.as_ref()?;
        let sb = crate::sandbox::SandboxRef {
            name: r.runner_sandbox.clone(),
            kind: self.sandbox,
        };
        let info = group.inspect(&sb).await.ok().flatten()?;
        if info.state != crate::sandbox::SandboxState::Running {
            return None;
        }
        let shared = self.app.group_shared.load(Ordering::SeqCst);
        if !shared
            && !info.label(crate::sandbox::LABEL_NODE).is_some_and(|l| {
                l == self.app.node_id || l == crate::sandbox::label_value(&self.app.node_id)
            })
        {
            return None;
        }
        // A sandbox that an earlier run of the thread made: the kept record
        // says whether this run has it for sure.
        let made = info.label(crate::sandbox::LABEL_RUN)?;
        let origin = if made == r.id || made == crate::sandbox::label_value(&r.id) {
            None
        } else {
            let k = self
                .app
                .spaces
                .get::<KeptSandbox>(&r.space, &sb.name)
                .await
                .ok()
                .flatten()?;
            if k.run.as_deref() != Some(r.id.as_str()) || !k.ready {
                return None;
            }
            Some(k.origin)
        };
        Some(crate::remote::Adopt {
            sandbox: sb.name,
            since: info.epoch()?,
            origin,
        })
    }

    /// On the leader of the space: write why no node takes the queued run
    /// `r`, from the live node records (this node's capacity included), if
    /// it changed.
    async fn note_waiting(
        &self,
        space: &str,
        r: &Run,
        mine: Option<&crate::sandbox::Capacity>,
        others: &[(String, crate::sandbox::Capacity)],
    ) {
        let mut all = others.to_vec();
        if let Some(m) = mine {
            let mut m = m.clone();
            m.image_missing = self.app.image_missing.load(Ordering::SeqCst);
            m.free = crate::dispatch::free(&m, running_count(&self.app));
            all.push((self.app.node_id.clone(), m));
        }
        let why = crate::dispatch::reason(&all, &r.needs, self.app.company());
        if why == r.waiting {
            return;
        }
        let _ = self
            .app
            .spaces
            .patch::<Run>(space, &r.id, json!({ "waiting": why }))
            .await;
    }

    /// The PR loop: on the leader of a space, watch the PRs of finished
    /// runs. A failed check or a new review comment goes back to the thread,
    /// and a new run in the same thread pushes a fix to the same PR. One fix
    /// run is for all the PRs of the thread that need one now.
    async fn pr_loop(&self) -> Res<()> {
        let app = &self.app;
        for space in self.spaces().await? {
            if !app.spaces.leads(&space) {
                continue;
            }
            let threads = app
                .spaces
                .list_q::<Thread>(
                    &space,
                    Query::List {
                        kind: "thread".into(),
                        parent: None,
                        after: None,
                        limit: Some(200),
                        desc: true,
                    },
                )
                .await?;
            // A helper has no PR.
            for t in threads.into_iter().filter(|t| t.helper.is_none()) {
                let Some(run_id) = &t.run else { continue };
                let Some(run) = app.spaces.get::<Run>(&space, run_id).await? else {
                    continue;
                };
                // A seeded PR card has a demo number: never ask the Git host.
                if crate::seed::is_seed(&run.id) {
                    continue;
                }
                if let Err(e) = self.watch_prs(&space, &t, &run).await {
                    eprintln!("PR loop: {e}");
                }
            }
        }
        Ok(())
    }

    /// Reads the PRs of a finished run again, now: their state (merged,
    /// closed, reopened), head (a push from outside) and branch, then their
    /// checks and reviews. For tests and for a PR event.
    pub async fn check_pr(&self, space: &str, thread: &str) -> Result<(), String> {
        let app = &self.app;
        let t = app
            .spaces
            .get::<Thread>(space, thread)
            .await
            .map_err(|e| e.to_string())?
            .ok_or("no such thread")?;
        let Some(run_id) = &t.run else { return Ok(()) };
        let Some(run) = app
            .spaces
            .get::<Run>(space, run_id)
            .await
            .map_err(|e| e.to_string())?
        else {
            return Ok(());
        };
        self.watch_prs(space, &t, &run).await
    }

    /// Reads the PR of each repository of `run`, and starts one fix run for
    /// what they need. A PR that cannot be read does not stop the others.
    async fn watch_prs(&self, space: &str, t: &Thread, run: &Run) -> Result<(), String> {
        let mut errors = Vec::new();
        let mut notes = Vec::new();
        let mut patches = Vec::new();
        for r in &run.repos {
            let Some(pr) = r.pr.as_ref().filter(|p| watched(run, p)) else {
                continue;
            };
            match self.watch_pr(space, t, run, r, pr).await {
                Ok(Some((note, mut patch))) => {
                    patch["host"] = json!(r.host);
                    patch["name"] = json!(r.name);
                    notes.push(note);
                    patches.push(patch);
                }
                Ok(None) => {}
                Err(e) => errors.push(format!("{}: {e}", pr.url)),
            }
        }
        if !notes.is_empty() {
            self.fix(space, t, run, &notes.join("\n\n"), json!(patches))
                .await?;
        }
        match errors.is_empty() {
            true => Ok(()),
            false => Err(errors.join("; ")),
        }
    }

    /// Starts the fix run of `run`'s thread with `note`; `patches` has what
    /// it answers, for each repository.
    async fn fix(
        &self,
        space: &str,
        t: &Thread,
        run: &Run,
        note: &str,
        patches: Value,
    ) -> Result<(), String> {
        let app = &self.app;
        // An agent goes on with its PR also when the person who started the
        // thread has left.
        let starter = match &run.acts_as {
            ActsAs::Agent { .. } => None,
            ActsAs::Owner { .. } => Some(
                app.spaces
                    .get::<Person>(DEPLOYMENT, &t.created_by)
                    .await
                    .map_err(|e| e.to_string())?
                    .ok_or("the thread's person is gone")?,
            ),
        };
        // The message and the fix run have IDs made from what they answer
        // (the failed commit or the newest comment): if this stops half
        // way, the next check makes only what is missing.
        let what = patches.to_string();
        app.system_message_once(space, &t.id, &key_id("msg", &[&run.id, &what]), note)
            .await
            .map_err(|e| e.to_string())?;
        let new = start_run_as(
            app,
            starter.as_ref(),
            space,
            &t.id,
            None,
            None,
            Some(key_id("run", &[&run.id, &what])),
            Why::FixPr,
        )
        .await
        .map_err(|e| e.to_string())?;
        let patch = json!({"repos": {"set": patches}});
        let mut fixed = patch.clone();
        fixed["fix_runs"] = json!(run.fix_runs + 1);
        app.spaces
            .patch::<Run>(space, &new.id, fixed)
            .await
            .map_err(|e| e.to_string())?;
        app.spaces
            .patch::<Run>(space, &run.id, patch)
            .await
            .map_err(|e| e.to_string())
    }

    /// Reads one PR and records how it is now. What the agent must fix in
    /// it, if something is new, with the fields that say what it answers.
    async fn watch_pr(
        &self,
        space: &str,
        t: &Thread,
        run: &Run,
        r: &RunRepo,
        pr: &PrRef,
    ) -> Result<Option<(String, Value)>, String> {
        let app = &self.app;
        let repo = r.name.clone();
        let git = GitCtx::for_repo(app, run, r, None)
            .await
            .map_err(|e| e.to_string())?;
        let (pull, checks, reviews, branch) = match &git.host {
            Host::Github(gh) => {
                let pull = gh.pull(&repo, pr.number).await.map_err(|e| e.0)?;
                let checks = gh.checks(&repo, &pull.head.sha).await.map_err(|e| e.0)?;
                let reviews = gh.reviews(&repo, pr.number).await.map_err(|e| e.0)?;
                let branch = gh.branch_exists(&repo, &pr.branch).await.map_err(|e| e.0)?;
                (pull, checks, reviews, branch)
            }
            Host::Ado(a) => {
                let pull = a.pull(&repo, pr.number).await.map_err(|e| e.0)?;
                let checks = a.checks(&repo, pr.number).await.map_err(|e| e.0)?;
                let reviews = a.reviews(&repo, pr.number).await.map_err(|e| e.0)?;
                let branch = a.branch_exists(&repo, &pr.branch).await.map_err(|e| e.0)?;
                (pull, checks, reviews, branch)
            }
        };
        // Anybody can comment on and review a PR of a public repository: only
        // what trusted authors wrote counts.
        let project = match &run.project {
            Some(p) => {
                let d = app.deployment().await.map_err(|e| e.to_string())?;
                let team = d.map(|d| d.team_space).unwrap_or_default();
                app.spaces
                    .get::<Project>(&team, p)
                    .await
                    .map_err(|e| e.to_string())?
            }
            None => None,
        };
        let (named, people) = match project {
            Some(p) => (p.trusted_authors, p.members),
            None => (Vec::new(), vec![t.created_by.clone()]),
        };
        let check = crate::authors::Check::new(app, &git.host, &repo, &named, &people)
            .await
            .map_err(|e| e.to_string())?;
        let judged = crate::authors::judge(&check, reviews, r.seen_comment, pr.review).await;
        let mut next = pr.clone();
        next.state = if pull.merged_at.is_some() {
            "merged".into()
        } else {
            pull.state.clone()
        };
        next.branch_deleted = !branch;
        next.private = pull.private().or(next.private);
        if !pull.head.sha.is_empty() {
            // A head that Ether did not push: someone pushed or force-pushed
            // to the branch. The next run starts from it (it fetches the
            // branch), and a fix for the old head is not needed.
            if pr.head.as_ref().is_some_and(|h| *h != pull.head.sha) {
                next.outside_push = true;
            }
            next.head = Some(pull.head.sha.clone());
        }
        next.checks = if !checks.failed.is_empty() {
            Checks::Failed
        } else if checks.pending > 0 {
            Checks::Pending
        } else if checks.passed > 0 {
            Checks::Passed
        } else {
            Checks::None
        };
        // Ether worked on the failed checks until they passed.
        let mut tries = r.ci_tries;
        if next.outside_push {
            tries = 0;
        } else if next.checks == Checks::Passed && tries > 0 {
            next.ci_fixed = Some(CiFixed {
                at: now_ms(),
                tries,
            });
            tries = 0;
        }
        next.failed_checks = checks.failed.clone();
        next.check_counts = checks.counts();
        if let Some(at) = &pull.merged_at {
            next.merged_at = pr
                .merged_at
                .or_else(|| crate::triggers::ms_of_iso(at))
                .or_else(|| Some(now_ms()));
        }
        let fresh = judged.fresh;
        next.review_comments = judged.count;
        next.outside_comments = judged.outside;
        next.review = judged.review;
        if next.state != pr.state
            || next.checks != pr.checks
            || next.check_counts != pr.check_counts
            || next.failed_checks != pr.failed_checks
            || next.review_comments != pr.review_comments
            || next.outside_comments != pr.outside_comments
            || next.review != pr.review
            || next.head != pr.head
            || next.outside_push != pr.outside_push
            || next.branch_deleted != pr.branch_deleted
            || tries != r.ci_tries
        {
            app.spaces
                .patch::<Run>(
                    space,
                    &run.id,
                    one_repo(r.host, &r.name, json!({"pr": next, "ci_tries": tries})),
                )
                .await
                .map_err(|e| e.to_string())?;
            app.spaces
                .patch::<Thread>(space, &t.id, one_pr(&next))
                .await
                .map_err(|e| e.to_string())?;
            if let Some(w) = &t.work_item {
                let team = app
                    .deployment()
                    .await
                    .ok()
                    .flatten()
                    .map(|d| d.team_space)
                    .unwrap_or_default();
                if let Ok(Some(item)) = app.spaces.get::<WorkItem>(&team, w).await {
                    let mut patch = one_pr(&next);
                    patch["state"] = json!(match item.source.as_ref().filter(|s| s.live) {
                        // The outside tool says when it is done.
                        Some(s) => {
                            let open = (next.state == "open").then(|| next.clone());
                            let others =
                                item.prs.iter().filter(|p| !p.is_of(next.host, &next.repo));
                            let prs: Vec<PrRef> = others.cloned().chain(open).collect();
                            crate::work_source::shown(s.column, true, &prs)
                        }
                        None => item_state(&item.prs, &next),
                    });
                    let _ = app.spaces.patch::<WorkItem>(&team, w, patch).await;
                }
            }
        }
        // A fix would push the changes that the thread keeps with it.
        if next.state != "open"
            || next.branch_deleted
            || !pr.auto_fix
            || run.kept.is_some()
            || run.fix_runs >= MAX_FIX_RUNS
        {
            return Ok(None);
        }
        // Which PR, when the run has several repositories.
        let the_pr = match run.repos.len() {
            1 => "the PR".to_string(),
            _ => format!("the PR in {}", r.name),
        };
        let mut note = None;
        let mut patch = json!({});
        if !checks.failed.is_empty()
            && checks.pending == 0
            && r.fixed_sha.as_deref() != Some(&pull.head.sha)
        {
            note = Some(format!(
                "CI failed on {the_pr} ({}). Fix it and push to the same branch.\n\n{}",
                checks
                    .failed
                    .iter()
                    .map(|n| crate::authors::one_line(n))
                    .collect::<Vec<_>>()
                    .join(", "),
                crate::authors::as_data(&checks.details)
            ));
            patch["fixed_sha"] = json!(pull.head.sha);
            patch["ci_tries"] = json!(tries + 1);
        } else if !fresh.is_empty() {
            let mut text = format!(
                "New review comments on {the_pr}. Answer them with a fix on the same branch.\n",
            );
            for c in &fresh {
                match (&c.path, c.line) {
                    (Some(p), Some(l)) => {
                        text.push_str(&format!("\n- {} on {p}:{l}: {}", c.name, c.body))
                    }
                    (Some(p), None) => text.push_str(&format!("\n- {} on {p}: {}", c.name, c.body)),
                    _ => text.push_str(&format!("\n- {}: {}", c.name, c.body)),
                }
            }
            note = Some(text);
            patch["seen_comment"] = json!(fresh.iter().map(|c| c.id).max().unwrap_or(0));
        }
        Ok(note.map(|n| (n, patch)))
    }
}

/// The state of a work item whose PRs are `prs`, with `next` as it is now:
/// done when each is merged or closed, and at least one is merged.
fn item_state(prs: &[PrRef], next: &PrRef) -> ItemState {
    let all = || {
        prs.iter()
            .filter(|p| !p.is_of(next.host, &next.repo))
            .chain([next])
    };
    match all().all(|p| p.state != "open") && all().any(|p| p.state == "merged") {
        true => ItemState::Done,
        false => ItemState::Review,
    }
}

/// The spaces with runs that this node may serve: the team space and each
/// person's space.
pub(crate) async fn spaces_of(app: &App) -> Res<Vec<String>> {
    let Some(d) = app.deployment().await? else {
        return Ok(Vec::new());
    };
    let mut out = vec![d.team_space];
    // A personal space only on a node that its person opted in. A company's
    // servers serve everyone's space, and nobody opts them in.
    let me = &app.node_id;
    for p in app.spaces.list::<Person>(DEPLOYMENT, None).await? {
        if app.company() || p.opted_in(me) {
            out.push(p.space);
        }
    }
    let mesh = app.spaces.mesh();
    out.retain(|s| mesh.allows(s));
    Ok(out)
}

/// The PR loop reads this PR: the run is finished and the PR is not merged.
/// A closed PR is read too, so a reopen is seen.
fn watched(run: &Run, pr: &PrRef) -> bool {
    pr.state != "merged"
        && !(pr.state == "closed" && pr.branch_deleted)
        && !matches!(
            run.state,
            RunState::Queued | RunState::Running | RunState::NeedsInput
        )
}

// ---- Git ----

/// The connections and their tokens: [`crate::connections`].
pub use crate::connections::git_conn;

pub enum Host {
    Github(crate::github::Github),
    Ado(crate::ado::Ado),
}

struct GitCtx {
    host: Host,
    token: String,
    author: (String, String),
}

impl GitCtx {
    /// The Git context of `run` for `repo`. In the run, `sandbox` is its sandbox, which
    /// acts as the run's bound identity (see [`crate::identity::bind`]);
    /// after it (watching the PR), None: the run's acting identity.
    async fn for_repo(app: &App, run: &Run, repo: &RunRepo, sandbox: Option<&str>) -> Res<GitCtx> {
        let name = Some(repo.name.as_str());
        let (conn, token, host) = match sandbox {
            Some(s) => crate::identity::token_for_sandbox(app, s, repo.host, name).await?,
            None => git_conn(app, repo.host, &run.acts_as, name).await?,
        };
        let author = match (&run.acts_as, &host) {
            (ActsAs::Agent { .. }, _) => (
                format!("{} (Ether agent)", run.worker),
                "agent@ether.invalid".to_string(),
            ),
            // Microsoft Entra: the person themself.
            (ActsAs::Owner { person }, Host::Ado(_)) if conn.auth == GitAuth::Entra => {
                match app.spaces.get::<Person>(DEPLOYMENT, person).await? {
                    Some(p) => (
                        p.name.clone(),
                        p.email.unwrap_or_else(|| "ether@ether.invalid".into()),
                    ),
                    None => (conn.login.clone(), "ether@ether.invalid".into()),
                }
            }
            // An installation token has no `/user`: the app's bot is the actor.
            (ActsAs::Owner { .. }, Host::Github(_)) if conn.auth == GitAuth::App => {
                (conn.login.clone(), "ether@users.noreply.github.com".into())
            }
            (ActsAs::Owner { .. }, Host::Github(gh)) => gh
                .identity()
                .await
                .unwrap_or((conn.login.clone(), "ether@users.noreply.github.com".into())),
            (ActsAs::Owner { .. }, Host::Ado(_)) => {
                (conn.login.clone(), "ether@ether.invalid".into())
            }
        };
        Ok(GitCtx {
            host,
            token,
            author,
        })
    }

    async fn default_branch(&self, repo: &str) -> String {
        match &self.host {
            Host::Github(gh) => gh.default_branch(repo).await.ok(),
            Host::Ado(a) => a.default_branch(repo).await.ok(),
        }
        .unwrap_or_else(|| "main".into())
    }

    fn auth(&self, repo: &str) -> (String, String) {
        match &self.host {
            Host::Github(gh) => gh.git_auth(repo, &self.token),
            Host::Ado(a) => a.git_auth(repo, &self.token),
        }
    }

    /// The Git route of a run on `repo` and `branch`: the sandbox names the
    /// repository `<host>/<repo>` (on Azure DevOps
    /// `<org URL without the scheme>/<project>/<repo>`, see
    /// [`crate::ado::Ado::route_name`]), and the node adds the run's
    /// credential at each call. A project's policy narrows the node's limits.
    fn route(
        &self,
        run: &Run,
        sandbox: &str,
        repo: &RunRepo,
        project: Option<&Project>,
        limits: crate::git_route::GitLimits,
        mirror: Option<PathBuf>,
    ) -> crate::git_route::GitRoute {
        let branch = repo.branch.clone().unwrap_or_default();
        let repo = repo.name.as_str();
        let (upstream, _) = self.auth(repo);
        let host = upstream
            .split_once("://")
            .map(|(_, r)| r)
            .unwrap_or(&upstream)
            .split('/')
            .next()
            .unwrap_or_default()
            .to_string();
        let git = project.and_then(|p| p.git.clone()).unwrap_or_default();
        let name = match &self.host {
            Host::Github(_) => format!("{host}/{repo}"),
            Host::Ado(a) => a.route_name(repo),
        };
        let public = match &self.host {
            Host::Github(_) => format!("https://github.com/{repo}.git"),
            Host::Ado(a) => a.public_url(repo),
        };
        crate::git_route::GitRoute {
            epoch: run.lease_epoch,
            name,
            upstream,
            public: Some(public),
            branch,
            read_only: run.helper.is_some(),
            cred: crate::git_route::GitCred::Conn {
                host: match self.host {
                    Host::Github(_) => GitHost::Github,
                    Host::Ado(_) => GitHost::AzureDevops,
                },
                sandbox: sandbox.into(),
                repo: repo.into(),
            },
            guard: None,
            protected: git.protected,
            limits: limits.narrow(git.limits),
            mirror,
        }
    }
}

/// The clone of a run's workspace: a full clone. Never a partial clone
/// (`--filter`): git fetches missing objects later, at checkout or in the
/// sandbox, and only the clone carries the token.
fn clone_args<'a>(header: &'a str, url: &'a str, folder: &'a str) -> [&'a str; 7] {
    ["-c", header, "clone", "--no-checkout", "-q", url, folder]
}

/// A repository of a run, with what the node needs to serve it.
struct RepoGit {
    repo: RunRepo,
    ctx: GitCtx,
}

/// A repository whose branch is on the host: its head, and whether this ship
/// pushed it.
struct Pushed<'a> {
    git: &'a RepoGit,
    head: String,
    pushed: bool,
    /// The commits of the branch, if the runner counts them.
    commits: Option<u32>,
}

async fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_TERMINAL_PROMPT", "0")
        // A run that a stop leaves (see `Node::stop`) ends its git too.
        .kill_on_drop(true)
        .output()
        .await
        .map_err(|e| format!("git: {e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        // Never show the auth header in an error.
        let err: String = err
            .lines()
            .filter(|l| !l.contains("Authorization"))
            .collect::<Vec<_>>()
            .join("\n");
        return Err(format!(
            "git {}: {}",
            args.first().unwrap_or(&""),
            err.trim()
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).to_string())
}

// ---- One run on this node ----

/// What the agent hears of its keep folder (`KEEP` in the runner).
const KEEP_FOLDER: &str = "- Your work folder is saved at each step, and may move to a new sandbox. Not saved: caches, build output and files above 20 MB. Put a file that must stay but is not part of the change in .ether/keep/ in the work folder.\n";

struct Job {
    r: Arc<Runner>,
    space: String,
    run: Run,
    epoch: u64,
    work: PathBuf,
    token: String,
    agent: Option<Agent>,
    /// The node stops: hand the run over.
    stop: tokio::sync::watch::Receiver<bool>,
    /// A message for Pi when the run resumes.
    note: Option<String>,
    /// For each steer of the turn: what the run had read before it.
    steers: Vec<u64>,
    /// Since when the run waits on a question with its sandbox up.
    idle_since: Option<tokio::time::Instant>,
    /// The run's sandbox is there: reattach to it, no new sandbox.
    adopt: Option<crate::remote::Adopt>,
    /// The acks of a run through the runner: each commit holds them.
    acks: Option<Arc<crate::remote::Acks>>,
    /// Removes the step files that no commit names any more.
    keeper: Option<crate::step_files::Keeper>,
    /// A released sandbox's connection: it gets `moved` once the lease is
    /// free (a drain).
    moving: Option<crate::runner_conn::RunnerConn>,
    /// The kept record of the run's sandbox, if an earlier run of the
    /// thread made it (see [`crate::kept`]).
    kept: Option<KeptSandbox>,
    /// The sandbox of the run that is done: it stays for the next one.
    idle: Option<crate::remote::Idle>,
    /// What a next run must equal to use the sandbox of this one.
    print: String,
    /// The person that the thread's runs act for.
    person: String,
    /// The kept sandbox was of no use: `run_inner` goes again, with a new
    /// one.
    again: bool,
    no_reuse: bool,
    /// The entries of the run's diff object (see [`diff_repos`]).
    diff: Vec<Value>,
    /// The project's default for the changes at the end of a message.
    when_done: WhenDone,
    /// The shell command of the next step to commit.
    command: Option<String>,
    /// What the run waits for, as its activity shows it.
    waits: Option<Limit>,
    /// The model's service took no calls for too long: no retry at once.
    no_retry: bool,
    /// The gateway's count of the run's model calls.
    meter: Option<Arc<crate::usage::Meter>>,
    /// The size of the run's sandbox, and the setup command that it runs.
    size: Size,
    /// The size of its Docker VM, if it has Docker.
    docker: Option<Size>,
    setup: Option<StageSetup>,
    limits: SandboxLimits,
    /// The shell command that the agent runs now, for the text of a failure.
    during: Option<String>,
    /// The commands whose silence the person knows of: one notification each.
    told_quiet: std::collections::HashSet<String>,
}

enum End {
    Done,
    Stopped,
    Fenced,
    /// The node stops; another node resumes the run.
    Handover,
    /// The run waited on a question past the idle window (or its slot went
    /// to a queued run): the session is saved, the sandbox stops, and the
    /// answer resumes the run on any node.
    Parked,
}

impl Job {
    fn new(
        r: Arc<Runner>,
        space: String,
        run: Run,
        epoch: u64,
        stop: tokio::sync::watch::Receiver<bool>,
    ) -> Self {
        let work = r.app.data_dir.join("work").join(&run.id);
        Job {
            r,
            space,
            run,
            epoch,
            work,
            token: random_hex(24),
            agent: None,
            stop,
            note: None,
            steers: Vec::new(),
            idle_since: None,
            adopt: None,
            acks: None,
            keeper: None,
            moving: None,
            kept: None,
            idle: None,
            print: String::new(),
            person: String::new(),
            again: false,
            no_reuse: false,
            diff: Vec::new(),
            when_done: WhenDone::default(),
            command: None,
            waits: None,
            no_retry: false,
            meter: None,
            size: Size::default(),
            docker: None,
            setup: None,
            limits: SandboxLimits::default(),
            during: None,
            told_quiet: Default::default(),
        }
    }

    fn app(&self) -> &App {
        &self.r.app
    }

    /// A fenced commit: a step, a change to the run, and the harness state.
    async fn commit(
        &mut self,
        step: Option<(StepKind, String, Option<String>)>,
        patch: Value,
        state: Option<Value>,
    ) -> Result<(), String> {
        self.commit_with(step, patch, state, Vec::new()).await
    }

    /// [`Job::commit`] with outside effects for the outbox, in the same
    /// write: they are carried out once the commit is durable.
    async fn commit_with(
        &mut self,
        step: Option<(StepKind, String, Option<String>)>,
        patch: Value,
        state: Option<Value>,
        effects: Vec<crate::model::NewEffect>,
    ) -> Result<(), String> {
        self.commit_and(step, patch, state, effects, Vec::new())
            .await
            .map(drop)
    }

    /// [`Job::commit_with`] and `more` commands in one write: all of it or
    /// nothing. The answers of `more`.
    async fn commit_and(
        &mut self,
        step: Option<(StepKind, String, Option<String>)>,
        patch: Value,
        state: Option<Value>,
        effects: Vec<crate::model::NewEffect>,
        more: Vec<Cmd>,
    ) -> Result<Vec<Value>, String> {
        let now = now_ms();
        let mut patch = patch;
        let (step_v, sid, seq) = match step {
            Some((kind, title, detail)) => {
                let seq = self.run.step + 1;
                let s = Step {
                    id: format!("{}-{seq:06}", self.run.id),
                    run: self.run.id.clone(),
                    seq,
                    kind,
                    title,
                    detail,
                    command: self.command.take(),
                    node: self.app().node_name.clone(),
                    created: now,
                };
                patch["step"] = json!(seq);
                (
                    Some(serde_json::to_value(&s).expect("steps serialize")),
                    Some(s.id),
                    seq,
                )
            }
            None => (None, None, 0),
        };
        patch["updated"] = json!(now);
        // Through the runner: the commit holds what the run has taken, so
        // a new owner starts after it (see `crate::remote::Acks`).
        let held = self.acks.as_ref().map(|a| a.held());
        if let Some(h) = held {
            patch["runner_ack"] = json!(h);
        }
        let files = state.as_ref().and_then(crate::step_files::manifest_of);
        let cmd = Cmd::RunCommit {
            id: self.run.id.clone(),
            epoch: self.epoch,
            step: step_v,
            sort: seq as i64,
            step_id: sid,
            patch: patch.clone(),
            state,
            effects,
        };
        let alone = more.is_empty();
        let cmd = match alone {
            true => cmd,
            false => Cmd::Batch {
                cmds: std::iter::once(cmd).chain(more).collect(),
                effects: Vec::new(),
            },
        };
        let out = self
            .app()
            .spaces
            .write(&self.space, cmd)
            .await
            .map_err(|e| e.to_string())?;
        if let (Some(a), Some(h)) = (&self.acks, held) {
            a.committed(h);
        }
        if let (Some(k), Some(f)) = (&self.keeper, files) {
            k.committed(f);
        }
        let (out, more) = match out {
            Value::Array(mut a) if !alone && !a.is_empty() => {
                let more = a.split_off(1);
                (a.remove(0), more)
            }
            out => (out, Vec::new()),
        };
        // The store may number the step after one that the leader added.
        let seq = out.as_u64().unwrap_or(seq);
        if seq > 0 {
            self.run.step = seq;
            patch["step"] = json!(seq);
        }
        // Keep the local copy in step with what was committed.
        let mut v = serde_json::to_value(&self.run).expect("runs serialize");
        crate::model::merge_obj("run", &mut v, &patch);
        if let Ok(r) = serde_json::from_value(v) {
            self.run = r;
        }
        Ok(more)
    }

    async fn thread_patch(&self, patch: Value) {
        let _ = self
            .app()
            .spaces
            .patch::<Thread>(&self.space, &self.run.thread, patch)
            .await;
    }

    async fn run(&mut self) -> Result<End, String> {
        let app = self.r.app.clone();
        let resumed = self.run.state != RunState::Queued;
        // A run that waits on a question: its answer, or it parks again. A
        // reattached run goes on where it is: its runner has the question.
        let adopt = self.adopt.is_some();
        let waiting =
            !adopt && self.run.state == RunState::NeedsInput && self.run.ui_request.is_some();
        let moved = moved_text(&self.run, &app.node_name, app.company());
        let mut patch = json!({"holder_name": app.node_name, "parked": false, "waiting": null});
        // A Stop can come between the take and this write: keep the request.
        if !waiting && !adopt {
            patch["state"] = json!(RunState::Running);
            patch["activity"] = json!("Setting up");
            // An earlier try can have stopped in the middle of a wait.
            patch["waits_on"] = Value::Null;
            patch["ui_request"] = Value::Null;
        }
        let step = moved.map(|t| (StepKind::Note, t, None));
        self.commit(step, patch, None).await?;
        // A reattached run can wait on a question: that stays as it is.
        if !waiting && !self.waits_now() {
            self.thread_patch(json!({"state": ThreadState::Running}))
                .await;
        }

        // The lease renewal.
        let (lost_tx, mut lost) = tokio::sync::watch::channel(false);
        let renew = {
            let app = app.clone();
            let (space, id, epoch) = (self.space.clone(), self.run.id.clone(), self.epoch);
            let ttl = self.r.run_lease;
            tokio::spawn(async move {
                loop {
                    tokio::time::sleep(ttl / 3).await;
                    let cmd = Cmd::RunRenew {
                        id: id.clone(),
                        node: app.node_id.clone(),
                        epoch,
                        now: app.now(),
                        ttl: ttl.as_millis() as u64,
                    };
                    match app.spaces.write(&space, cmd).await {
                        Ok(_) => {}
                        Err(SpaceError::Refused(_)) => {
                            let _ = lost_tx.send(true);
                            return;
                        }
                        Err(SpaceError::Unavailable(_)) => {}
                    }
                }
            })
        };
        let res = match waiting {
            true => self.wait_for_answer(&mut lost).await,
            false => Ok(None),
        };
        let res = match res {
            Ok(None) => loop {
                self.again = false;
                let res = self.run_inner(resumed, &mut lost).await;
                if !self.again {
                    break res;
                }
                // With a new sandbox now, from the checkpoint. The old run
                // token is dead.
                self.no_reuse = true;
                self.token = random_hex(24);
            },
            Ok(Some(end)) => Ok(end),
            Err(e) => Err(e),
        };
        renew.abort();
        res
    }

    /// A resumed run that waits on a question: take the answer, then save it
    /// in the session as the result of the question, in the same commit as
    /// the answer step. Pi then goes on from that point, as the first node's
    /// Pi would have. With no answer yet the run parks (it holds no slot
    /// while it waits). Some(end) when the run ends first.
    async fn wait_for_answer(
        &mut self,
        lost: &mut tokio::sync::watch::Receiver<bool>,
    ) -> Result<Option<End>, String> {
        let app = self.r.app.clone();
        if *lost.borrow() {
            return Ok(Some(End::Fenced));
        }
        if *self.stop.borrow() {
            return Ok(Some(End::Handover));
        }
        let Some(cur) = app
            .spaces
            .get::<Run>(&self.space, &self.run.id)
            .await
            .map_err(|e| e.to_string())?
        else {
            return Ok(Some(End::Stopped));
        };
        if cur.lease_epoch != self.epoch {
            return Ok(Some(End::Fenced));
        }
        if cur.stop_requested {
            return Ok(Some(End::Stopped));
        }
        // No answer yet: no need to hold a slot for it. Park; the answer
        // brings the run back. A wait for helpers has its answer in the
        // store too.
        let wait = match &cur.waits_on {
            Some(_) => match crate::helpers::wait_end(&app, &cur).await {
                Ok(Some(end)) => Some(end),
                Ok(None) => return Ok(Some(End::Parked)),
                Err(e) => return Err(e.to_string()),
            },
            None => None,
        };
        let answer = match (&wait, cur.answer.clone()) {
            (Some(w), _) => w.text.clone(),
            (None, Some(a)) => a,
            (None, None) => return Ok(Some(End::Parked)),
        };
        let st = app
            .spaces
            .query(
                &self.space,
                Query::Get {
                    kind: "runstate".into(),
                    id: self.run.id.clone(),
                },
            )
            .await
            .map_err(|e| e.to_string())?;
        let session = st["session"]
            .as_str()
            .and_then(|s| crate::harness::with_answer(s, &answer));
        if session.is_none() {
            // No open question in the session: give the answer as a message.
            self.note = Some(match &wait {
                Some(_) => format!("Your wait for helpers is over.\n\n{answer}"),
                None => format!("The answer to your question: {answer}"),
            });
        }
        let (step, mut patch) = self.answered(&answer, wait.as_ref());
        patch["activity"] = json!("Setting up");
        self.commit(
            Some(step),
            patch,
            // The files stay those of the session.
            session.map(|s| {
                let mut st = st.clone();
                st["session"] = json!(s);
                st
            }),
        )
        .await?;
        self.heard(&cur, wait.as_ref()).await;
        self.thread_patch(json!({"state": ThreadState::Running}))
            .await;
        Ok(None)
    }

    /// The agent has the answer of its wait. If this write fails, it hears
    /// the same report once more.
    async fn heard(&self, run: &Run, wait: Option<&crate::helpers::WaitEnd>) {
        if let (Some(w), Some(call)) = (wait, &run.ui_request) {
            let done = crate::helpers::heard(&self.r.app, &self.space, call, &w.told).await;
            if let Err(e) = done {
                crate::log_line(&format!("[{}] the wait has no mark: {e}", run.id));
            }
        }
    }

    /// Whether the run waits on a question or for helpers.
    fn waits_now(&self) -> bool {
        self.run.state == RunState::NeedsInput && self.run.ui_request.is_some()
    }

    /// The activity of a run that waits.
    fn waiting_activity(&self) -> String {
        match &self.run.waits_on {
            Some(w) => crate::helpers::waits_for(w.helpers.len()),
            None if self.run.helper.is_some() => "Waits for an answer".into(),
            None => "Waiting for you".into(),
        }
    }

    /// The step and the change of the run when it goes on after a question,
    /// or after a wait for helpers (`wait`).
    fn answered(
        &mut self,
        answer: &str,
        wait: Option<&crate::helpers::WaitEnd>,
    ) -> ((StepKind, String, Option<String>), Value) {
        let step = match (wait, &self.run.waits_on) {
            (Some(_), Some(w)) => {
                let title = crate::helpers::waited_for(w.helpers.len());
                let detail = match answer.len() > 4000 {
                    true => format!("{}\n…", &answer[..floor(answer, 4000)]),
                    false => answer.to_string(),
                };
                (StepKind::Tool, title, Some(detail))
            }
            _ if self.run.helper.is_some() => {
                let title = "The agent that started it answered".to_string();
                (StepKind::Answer, title, Some(answer.to_string()))
            }
            _ => (StepKind::Answer, format!("You answered: {answer}"), None),
        };
        self.run.seen_message = match wait {
            // A message that is not in the answer comes with the next prompt
            // or as a steer.
            Some(w) => w.seen.unwrap_or(self.run.seen_message),
            None => now_ms(),
        };
        let patch = json!({"answer": null, "ui_request": null, "question": null, "waits_on": null,
            "state": RunState::Running, "activity": "Working", "seen_message": self.run.seen_message});
        (step, patch)
    }

    async fn run_inner(
        &mut self,
        resumed: bool,
        lost: &mut tokio::sync::watch::Receiver<bool>,
    ) -> Result<End, String> {
        let app = self.r.app.clone();
        let backend = app
            .spaces
            .get::<Backend>(DEPLOYMENT, &self.run.backend)
            .await
            .map_err(|e| e.to_string())?
            .ok_or("the run's model is gone")?;
        let deployment = app.deployment().await.map_err(|e| e.to_string())?;
        self.limits = deployment
            .as_ref()
            .map(|d| d.sandbox_limits)
            .unwrap_or_default();
        let team = deployment.map(|d| d.team_space).unwrap_or_default();
        if let ActsAs::Agent { agent } = &self.run.acts_as {
            self.agent = app
                .spaces
                .get::<Agent>(&team, agent)
                .await
                .map_err(|e| e.to_string())?;
        }

        // The harness: Pi over stdio on this node, or ether-runner in a
        // sandbox of the node's group (see `crate::remote`). The Assistant's
        // recall tools work on both: through the runner, each call goes to
        // the gateway's tool route on the runner connection.
        let recall_person = self.recall_person().await;
        let project = match &self.run.project {
            Some(p) => app.spaces.get::<Project>(&team, p).await.ok().flatten(),
            None => None,
        };
        self.sandbox_settings(project.as_ref());
        let remote = self.remote_kind();
        if remote.is_none() && self.run.repos.len() > 1 {
            return Err(
                "this machine cannot run a task with several repositories: its sandbox kind \
                 has no ether-runner"
                    .into(),
            );
        }

        // The workspace. On the stdio path: a fresh full clone here, with
        // the saved diff on top. Through the runner: the runner clones in
        // its sandbox through the Git route, and the node keeps no clone.
        let _ = std::fs::remove_dir_all(&self.work);
        std::fs::create_dir_all(&self.work).map_err(|e| e.to_string())?;
        let ws = self.work.join("repo");
        // The sandbox of this lease acts as the run's identity: bound here,
        // in the deployment's records, before any call on its behalf. A
        // reattach keeps the sandbox, and its binding.
        let mut adopt = self.adopt.clone().filter(|_| remote.is_some());
        self.when_done = project.as_ref().map(|p| p.when_done).unwrap_or_default();
        let sandbox_egress = match &remote {
            Some((_, kind, _)) => self.sandbox_egress(*kind).await?,
            None => None,
        };
        if let Some((_, kind, command)) = &remote {
            self.person = app
                .spaces
                .get::<Thread>(&self.space, &self.run.thread)
                .await
                .map_err(|e| e.to_string())?
                .map(|t| t.created_by)
                .unwrap_or_default();
            self.print = self.print_of(*kind, command, project.as_ref(), sandbox_egress.as_ref());
        }
        if let Some(a) = &adopt
            && a.origin.is_some()
        {
            self.kept = app
                .spaces
                .get::<KeptSandbox>(&self.space, &a.sandbox)
                .await
                .map_err(|e| e.to_string())?;
        }
        // The sandbox of the thread's last turn, if it still is as this run
        // would make it (see `crate::kept`), or the new one that waits for
        // this message: its print has no thread.
        let mut reuse = None;
        let typist = match &remote {
            Some((_, kind, command)) if self.run.helper.is_none() && !self.run.ship_only => {
                let thread = std::mem::take(&mut self.run.thread);
                let egress = sandbox_egress.as_ref();
                let print = self.print_of(*kind, command, project.as_ref(), egress);
                self.run.thread = thread;
                Some((self.person.clone(), print))
            }
            _ => None,
        };
        if remote.is_some()
            && adopt.is_none()
            && !resumed
            && self.run.retries == 0
            && !self.no_reuse
            && let Some(mut t) = app
                .keeper
                .pick(
                    &app,
                    &self.space,
                    &self.run.thread,
                    &self.run.id,
                    &self.print,
                    typist.as_ref().map(|(p, print)| (&**p, &**print)),
                )
                .await
            && let Some(h) = t.held.take()
        {
            let (id, run, who) = (&h.rec.id, &self.run.id, &self.run.acts_as);
            let bound = match h.fresh {
                true => crate::identity::bind(&app, id, &self.space, run, who).await,
                false => crate::identity::rebind(&app, id, &self.space, run, who).await,
            };
            match bound {
                Ok(()) => reuse = Some((t, h)),
                Err(e) => {
                    app.keeper.drop_rec(&app, &h.rec, &e.to_string()).await;
                }
            }
        }
        let fresh = reuse.as_ref().is_some_and(|(_, h)| h.fresh);
        // This run has its slot; the warm sandboxes have the rest.
        if remote.is_some() {
            app.keeper.make_room(&app).await;
        }
        let sandbox = match (&adopt, &reuse) {
            (Some(a), _) => a.sandbox.clone(),
            (_, Some((_, h))) => h.rec.id.clone(),
            _ => crate::sandbox::sandbox_name(&self.r.deployment, &self.run.id, self.epoch),
        };
        if reuse.is_none() {
            crate::identity::bind(&app, &sandbox, &self.space, &self.run.id, &self.run.acts_as)
                .await
                .map_err(|e| e.to_string())?;
        }
        std::fs::create_dir_all(&ws).map_err(|e| e.to_string())?;
        let v = app
            .spaces
            .query(
                &self.space,
                Query::Get {
                    kind: "diff".into(),
                    id: self.run.id.clone(),
                },
            )
            .await
            .map_err(|e| e.to_string())?;
        self.diff = diff_repos(&v, &self.run);
        // A run of an older version does not know its host.
        let mut whole = false;
        for r in &mut self.run.repos {
            let host = project
                .iter()
                .flat_map(|p| &p.repos)
                .find(|x| x.name.eq_ignore_ascii_case(&r.name))
                .map(|x| x.host);
            if let Some(h) = host.filter(|h| *h != r.host) {
                r.host = h;
                if let Some(pr) = &mut r.pr {
                    pr.host = h;
                }
                whole = true;
            }
        }
        let (gits, no_git) = self.gits(&sandbox).await?;
        if remote.is_none()
            && let Some(g) = gits.first()
        {
            use {StartState::*, StartWhat::Clone};
            // Before the "Set up" step, whose number the start has.
            self.begin_start();
            let what = format!("Cloning {}", g.repo.name);
            let patch = self.start_step(Clone, Running, &what, None);
            self.commit(None, patch, None).await?;
            let merged = self.clone_here(g, &ws).await?;
            let what = format!("Cloned {}", g.repo.name);
            let patch = self.start_step(Clone, Done, &what, None);
            self.commit(None, patch, None).await?;
            // Besides the answer of the person, if there is one.
            if let Some(merged) = merged {
                self.note = Some(match self.note.take() {
                    Some(n) => format!("{n}\n\n{merged}"),
                    None => merged,
                });
            }
        }
        let branch = gits.first().and_then(|g| g.repo.branch.clone());
        for g in &gits {
            if let Some(r) = self.run.repos.iter_mut().find(|r| r.key() == g.repo.key()) {
                r.base = g.repo.base.clone();
                r.branch = g.repo.branch.clone();
            }
        }
        let setup_title = match adopt {
            Some(_) if app.company() => "Reattached to the sandbox".to_string(),
            None if app.company() => "Set up the sandbox".to_string(),
            Some(_) => format!("Reattached on {}", app.node_name),
            None => format!("Set up on {}", app.node_name),
        };
        // Entry by entry: the outbox may write the PR of an earlier try now.
        let repos = match whole {
            true => json!(self.run.repos),
            false => json!({"set": gits.iter().map(|g| json!({
                "host": g.repo.host, "name": g.repo.name, "folder": g.repo.folder,
                "base": g.repo.base, "branch": g.repo.branch,
            })).collect::<Vec<_>>()}),
        };
        let mut setup = json!({"repos": repos, "activity": "Starting the sandbox"});
        if adopt.is_none() {
            // The command of the sandbox before it is gone.
            setup["quiet"] = Value::Null;
        }
        if remote.is_some() {
            // The run's current sandbox, and the acks from the store: a
            // fresh sandbox starts at 0, a reattach where the store is.
            let acked = match (&adopt, &reuse) {
                (Some(_), _) => self.run.runner_ack,
                (_, Some((_, h))) => h.rec.acked,
                _ => 0,
            };
            self.acks = Some(crate::remote::Acks::stored(acked));
            setup["runner_sandbox"] = json!(sandbox);
            if adopt.is_some() {
                setup["activity"] = match self.waits_now() {
                    true => json!(self.waiting_activity()),
                    false => json!("Working"),
                };
            }
        }
        if reuse.is_some() && !fresh {
            self.begin_start();
            let title = "Waking the thread's sandbox";
            merge(
                &mut setup,
                &self.start_step(StartWhat::Wake, StartState::Running, title, None),
            );
        } else if adopt.is_some() {
            // It is there already, and its runner tells the rest.
            merge(&mut setup, &self.start_there());
        } else {
            if remote.is_some() || gits.is_empty() {
                self.begin_start();
            }
            let title = "Creating the sandbox";
            merge(
                &mut setup,
                &self.start_step(StartWhat::Create, StartState::Running, title, None),
            );
        }
        let branch_note = branch.map(|b| format!("Branch {b}"));
        let mut held = None;
        if let Some((_taken, mut h)) = reuse {
            // The claim: the record and the run change in one write, so of
            // this and a give-up one wins.
            let mut claim = json!({"run": self.run.id, "ready": false, "node": app.node_id});
            let mut place = None;
            if fresh {
                // From now on it is a sandbox of this thread.
                claim["thread"] = json!(self.run.thread);
                claim["print"] = json!(self.print);
                place = Some(Cmd::Touch {
                    kind: "kept".into(),
                    id: h.rec.id.clone(),
                    parent: Some(self.run.thread.clone()),
                    patch: json!({}),
                });
            } else {
                setup["activity"] = json!("Waking the sandbox");
            }
            let claim = std::iter::once(crate::kept::edit(&h.rec, claim));
            match self
                .commit_and(None, setup, None, Vec::new(), claim.chain(place).collect())
                .await
            {
                Ok(out) => {
                    h.rec = out
                        .first()
                        .and_then(crate::kept::edited)
                        .ok_or("a bad kept record")?;
                }
                Err(e) => {
                    crate::log_line(&format!("[{sandbox}] the kept sandbox was not taken: {e}"));
                    self.again = true;
                    return Err(e);
                }
            }
            adopt = Some(crate::remote::Adopt {
                sandbox: h.rec.id.clone(),
                since: h.rec.since,
                origin: Some(h.rec.origin.clone()),
            });
            held = Some(h);
        } else {
            self.commit(
                Some((StepKind::Setup, setup_title, branch_note.clone())),
                setup,
                None,
            )
            .await?;
        }

        // Only to ship: the stdio path has all it needs in the clone.
        if self.run.ship_only && remote.is_none() {
            if let Some(g) = gits.first() {
                self.ship(g, &ws).await?;
            }
            return Ok(End::Done);
        }

        // The harness.
        let st = app
            .spaces
            .query(
                &self.space,
                Query::Get {
                    kind: "runstate".into(),
                    id: self.run.id.clone(),
                },
            )
            .await
            .map_err(|e| e.to_string())?;
        let session = st["session"].as_str().map(String::from);
        let fresh_from_prev = st["fresh"].as_bool() == Some(true);
        // Again at each start: the mode or the model may be other than when
        // the run was made.
        if let ActsAs::Owner { person } = &self.run.acts_as {
            let team = app.deployment().await.map_err(|e| e.to_string())?;
            let team = team.and_then(|d| d.mode) == Some(crate::types::Mode::Team);
            if !backend.is_personal() && !backend.serves_person(person, team) {
                return Err(OWN_MODEL.into());
            }
        }
        let secret = app.secret(&backend.id).await.map_err(|e| e.to_string())?;
        let (api, mut route) =
            gateway::route_for(&backend, &self.run.acts_as, &self.run.model, secret)?;
        route.recall = recall_person;
        let recall = route.recall.is_some();
        let model_entry = crate::pi_models::entry(
            route.kind,
            route.provider.as_deref(),
            api,
            &self.run.model,
            backend.catalog_name(&self.run.model),
        );
        let quick = self.quick_rules().await;
        // The calls of the run so far (a resumed run keeps its count): the
        // seq of its last audit record.
        let earlier = app
            .spaces
            .every::<crate::types::GatewayCall>(&self.space, Some(&self.run.id))
            .await
            .unwrap_or_default();
        let calls = earlier.last().map_or(0, |c| c.seq);
        gateway::open_run(
            &self.token,
            route,
            self.r.gateway_limits,
            gateway::RunAudit {
                app: app.clone(),
                space: self.space.clone(),
                run: self.run.id.clone(),
                calls,
            },
        );
        let meter = gateway::meter(&self.token);
        meter.start(
            crate::usage::Prices::of(&backend),
            self.run.counted,
            &earlier,
        );
        self.meter = Some(meter);
        // The Git route of the run on the same token: the runner's clone,
        // fetch and push go through it (the stdio path still clones here).
        let mut stage_repos = Vec::new();
        if !gits.is_empty() {
            let git_calls = app
                .spaces
                .query(
                    &self.space,
                    Query::List {
                        kind: "gitcall".into(),
                        parent: Some(self.run.id.clone()),
                        after: None,
                        limit: Some(1),
                        desc: true,
                    },
                )
                .await
                .ok()
                .and_then(|v| v[0]["seq"].as_u64())
                .unwrap_or(0);
            let mut routes = Vec::new();
            for g in &gits {
                let route = g.ctx.route(
                    &self.run,
                    &sandbox,
                    &g.repo,
                    project.as_ref(),
                    self.r.git_limits,
                    self.r.git_mirror.clone(),
                );
                // Through the egress layer the sandbox clones the real URL and
                // the egress gateway maps it to the route; else the route's
                // `/git/<run token>/` form on the runner's local forward.
                let remote = match (&sandbox_egress, &route.public) {
                    (Some(_), Some(public)) => public.clone(),
                    _ => route.name.clone(),
                };
                let key = g.repo.key();
                let saved = self.diff.iter().find(|e| diff_key(e) == key);
                stage_repos.push(crate::runner_protocol::StageRepo {
                    folder: g.repo.folder.clone(),
                    remote,
                    base: g.repo.base.clone().unwrap_or_default(),
                    branch: g.repo.branch.clone().unwrap_or_default(),
                    author: crate::runner_protocol::GitAuthor {
                        name: g.ctx.author.0.clone(),
                        email: g.ctx.author.1.clone(),
                    },
                    diff: saved.and_then(|e| {
                        crate::remote::saved_diff(e["restore"].as_str(), e["start"].as_str())
                    }),
                    change: crate::step_files::change_of(&st, &key),
                    // A helper works at the commit of its parent's change.
                    kept: g.repo.kept || self.run.helper.is_some(),
                });
                routes.push(route);
            }
            gateway::open_gits(&self.token, routes, git_calls);
        }
        // Whose saved change is finished work, by key and folder. In a
        // folder that is not in the list any more, nothing is there.
        let mut finished: Vec<(String, String)> = Vec::new();
        for r in &self.run.repos {
            if !crate::step_files::change_of(&st, &r.key()) {
                finished.push((r.key(), r.folder.clone()));
            }
        }
        for k in crate::step_files::finished_of(&st) {
            if !finished.iter().any(|(f, _)| *f == k) {
                finished.push((k, String::new()));
            }
        }
        // The runner registers the tools of the registry; the stdio path has
        // only the older recall tools.
        let who = match (&self.run.project, &quick) {
            _ if self.run.helper.is_some() => Who::Helper,
            (Some(_), _) => Who::Project,
            (None, Some(_)) => Who::QuickChat,
            (None, None) => Who::Assistant,
        };
        let tools = remote.is_some().then_some(who);
        let mut instructions = self.instructions(recall, tools, quick.as_deref());
        let mut run_tools = crate::tools::registry::for_run(who, !self.run.repos.is_empty());
        // Only through the runner: a wait must last over a stop of the node.
        if remote.is_some()
            && let Some(n) = crate::helpers::offered(&app, &self.run)
                .await
                .map_err(|e| e.to_string())?
        {
            run_tools.extend(crate::helpers::tools());
            instructions.push_str(&crate::helpers::rules(n));
        }
        let has_session = session.is_some();
        let mut pi = match remote {
            Some((group, kind, command)) => {
                let (work, _) = crate::remote::folders(kind);
                let (image, listener) = self.image_and_listener(kind);
                // The runner's token names the run that made the sandbox.
                let origin = adopt.as_ref().and_then(|a| a.origin.as_deref());
                let since = adopt.as_ref().map_or(self.epoch, |a| a.since);
                let scope = crate::step_files::Scope {
                    deployment: self.r.deployment.clone(),
                    space: self.space.clone(),
                    thread: self.run.thread.clone(),
                    owner: crate::identity::label(&self.run.acts_as),
                    meter: Default::default(),
                };
                if adopt.is_none() || fresh {
                    crate::step_files::sweep(&app, &scope, &self.run.id, self.epoch, &st).await;
                }
                self.keeper = Some(crate::step_files::Keeper::start(
                    app.clone(),
                    scope.clone(),
                    &st,
                ));
                let files = crate::step_files::stage(&app, &st, self.run.helper.is_some()).await;
                instructions.push_str(KEEP_FOLDER);
                let runner_token = match crate::runner_token::issue(
                    &app,
                    &self.r.deployment,
                    &self.space,
                    origin.unwrap_or(&self.run.id),
                    &sandbox,
                    since,
                )
                .await
                {
                    Ok(t) => t,
                    Err(e) => {
                        gateway::finish(&self.token).await;
                        return Err(format!("no runner token: {e}"));
                    }
                };
                let restore = ((adopt.is_none() || fresh) && has_session).then(|| {
                    crate::kept::restore_note(!stage_repos.is_empty()) + &self.left_note()
                });
                let spec = crate::remote::RemoteSpec {
                    app: Some(app.clone()),
                    group,
                    kind,
                    image,
                    command,
                    deployment: self.r.deployment.clone(),
                    node: self.r.node_id.clone(),
                    space: self.space.clone(),
                    run: self.run.id.clone(),
                    epoch: self.epoch,
                    identity: crate::identity::label(&self.run.acts_as),
                    listener,
                    // The ACA egress cannot add a header to the upgrade.
                    token_in_env: kind == SandboxKind::Aca,
                    gateway_token: self.token.clone(),
                    egress: sandbox_egress.clone(),
                    runner_token,
                    adopt: adopt.clone(),
                    acks: self.acks.clone().unwrap_or_default(),
                    files: Some(scope),
                    size: self.size,
                    docker: self.docker,
                    stage: crate::runner_protocol::Stage {
                        work: work.into(),
                        instructions,
                        model: self.run.model.clone(),
                        model_entry: Some(model_entry),
                        api: api.into(),
                        tools: run_tools,
                        session: crate::remote::saved_session(session),
                        answer: None,
                        restore,
                        git: None,
                        diff: None,
                        files: Some(files),
                        repos: (!stage_repos.is_empty()).then_some(stage_repos),
                        ship_only: self.run.ship_only,
                        setup: self.setup.clone(),
                    },
                    finished,
                };
                if let Some(h) = held {
                    match self.reuse(spec, h, branch_note, lost).await {
                        Ok(r) => Harness::Remote(Box::new(r)),
                        Err(r) => return r,
                    }
                } else {
                    match Remote::start(spec).await {
                        Ok(r) => {
                            if adopt.is_none() {
                                let patch = self.created();
                                self.commit(None, patch, None).await?;
                            }
                            Harness::Remote(Box::new(r))
                        }
                        Err(e) => {
                            gateway::finish(&self.token).await;
                            return Err(e);
                        }
                    }
                }
            }
            None => {
                let spec = Spec {
                    run: self.run.id.clone(),
                    kind: self.r.sandbox,
                    workspace: ws.clone(),
                    home: self.work.join("pi"),
                    gateway: self.r.gateway.clone(),
                    token: self.token.clone(),
                    api: api.into(),
                    model: self.run.model.clone(),
                    model_entry,
                    instructions,
                    recall,
                    repo: !self.run.repos.is_empty(),
                    session,
                    msb_home: self.r.msb_home.clone(),
                    size: self.size,
                };
                let pi = match Pi::start(&spec).await {
                    Ok(p) => p,
                    Err(e) => {
                        gateway::finish(&self.token).await;
                        return Err(format!("the sandbox did not start: {e}"));
                    }
                };
                Harness::Local(Box::new(pi))
            }
        };
        if !no_git.is_empty() && self.adopt.is_none() {
            let mut told = String::from(
                "Ether could not clone these repositories, so their folders are not there:\n",
            );
            for (name, why) in &no_git {
                told.push_str(&format!("- {name}: {why}\n"));
                let title = format!("Could not clone {name}");
                let step = (StepKind::Error, title, Some(why.clone()));
                self.commit(Some(step), json!({}), None).await?;
            }
            self.note = Some(match self.note.take() {
                Some(n) => format!("{told}\n{n}"),
                None => told,
            });
        }
        if let (Harness::Local(_), false) = (&pi, self.run.ship_only) {
            // Pi is there at once: it has no connection to wait for.
            let title = "Created the sandbox";
            self.start_step(StartWhat::Create, StartState::Done, title, None);
            let patch = self.start_ready().unwrap_or_else(|| json!({}));
            self.commit(None, patch, None).await?;
            if self.setup.is_some() {
                let step = (
                    StepKind::Error,
                    "The setup command did not run".to_string(),
                    Some("The sandbox of this machine has no ether-runner, which runs it.".into()),
                );
                self.commit(Some(step), json!({}), None).await?;
            }
        }
        let res = if self.run.ship_only {
            self.commit(None, json!({"activity": "Opening the PR"}), None)
                .await
                .map(|()| End::Done)
        } else {
            self.drive(&mut pi, &ws, resumed && !fresh_from_prev, has_session, lost)
                .await
        };
        // Through the runner, the end of a run happens while the sandbox is
        // still there: park saves the session, ship pushes through the Git
        // route (which needs the run token).
        let mut res = res;
        if let Harness::Remote(r) = &mut pi {
            // No reconnect in time with the sandbox still there: in a shared
            // group another gateway may reach it; hand over, keep it.
            if res.is_err() && r.gave_up_alive() && app.group_shared.load(Ordering::SeqCst) {
                res = Ok(End::Handover);
            }
            match &res {
                Ok(End::Parked) => {
                    if let Err(e) = r.park().await {
                        res = Err(e);
                    }
                }
                // A helper pushes nothing: its change stays in the store, for
                // its parent.
                Ok(End::Done) if self.run.helper.is_some() => {
                    let saved = self.save_changes(&r.changes()).await;
                    let end = match saved {
                        Ok(s) => self.commit(None, s, r.state()).await,
                        Err(e) => Err(e),
                    };
                    if let Err(e) = end {
                        res = Err(e);
                    }
                }
                Ok(End::Done) if !gits.is_empty() => {
                    if let Some(s) = r.state() {
                        let _ = self.commit(None, json!({}), Some(s)).await;
                    }
                    let now = r.changes();
                    let end = match self.keeps(&now) {
                        true => self.keep(&now).await,
                        false => self.ship_remote(&gits, r).await,
                    };
                    if let Err(e) = end {
                        res = Err(e);
                    }
                }
                _ => {}
            }
        }
        let shipped = matches!(pi, Harness::Remote(_));
        let state = pi.state();
        // In a shared group the sandbox outlives this node's hold on the
        // run: at a drain (or when another node took the run) it is let go,
        // not destroyed, and the next owner adopts it.
        let shared = app.group_shared.load(Ordering::SeqCst);
        match pi {
            Harness::Remote(r) if shared && matches!(res, Ok(End::Handover | End::Fenced)) => {
                let conn = r.release();
                if matches!(res, Ok(End::Handover)) {
                    self.moving = Some(conn);
                }
            }
            // The next message of the thread goes on in it. It is idle only
            // once the run is done in the store (see `Job::finish`).
            Harness::Remote(r)
                if matches!(res, Ok(End::Done))
                    && r.reusable()
                    && self.windows(r.ruled(), app.now()).is_some() =>
            {
                self.idle = Some(r.keep());
            }
            pi => {
                // The record goes first: nothing may find the sandbox.
                self.forget_kept().await;
                pi.stop().await
            }
        }
        gateway::finish(&self.token).await;
        // The calls that no message of the runner told of.
        if !matches!(res, Ok(End::Fenced)) {
            self.book_rest().await;
        }
        let end = res?;
        if matches!(end, End::Fenced) {
            return Ok(End::Fenced);
        }
        if let Some(s) = state
            && let Err(e) = self.commit(None, json!({}), Some(s)).await
            && let Some(idle) = self.idle.take()
        {
            // The checkpoint is the state: with none, the sandbox goes.
            self.end_idle(idle, &format!("its session was not saved: {e}"))
                .await;
        }
        if matches!(end, End::Stopped | End::Handover | End::Parked) {
            return Ok(end);
        }
        if !shipped
            && self.run.helper.is_none()
            && let Some(g) = gits.first()
        {
            let now = [self.diff(&ws).await?];
            if self.keeps(&now) {
                self.keep(&now).await?;
            } else {
                self.ship(g, &ws).await?;
            }
        }
        Ok(End::Done)
    }

    /// The Git side of each repository of the run, with its base and the run
    /// branch: the same name in each. The ones that Ether cannot reach, with
    /// why; an error if it reaches none.
    async fn gits(&self, sandbox: &str) -> Result<(Vec<RepoGit>, Vec<(String, String)>), String> {
        let app = self.app();
        let all = futures_util::future::join_all(self.run.repos.iter().map(|r| async move {
            let ctx = GitCtx::for_repo(app, &self.run, r, Some(sandbox)).await?;
            let mut repo = r.clone();
            if repo.base.is_none() {
                repo.base = Some(ctx.default_branch(&r.name).await);
            }
            Ok::<_, SpaceError>(RepoGit { repo, ctx })
        }))
        .await;
        let (mut gits, mut failed) = (Vec::new(), Vec::new());
        for (r, g) in self.run.repos.iter().zip(all) {
            match g {
                Ok(g) => gits.push(g),
                Err(e) => failed.push((r.name.clone(), e.to_string())),
            }
        }
        if gits.is_empty() && !failed.is_empty() {
            return Err(match failed.as_slice() {
                [(_, why)] => why.clone(),
                _ => format!(
                    "Ether can reach none of the {} repositories:\n{}",
                    failed.len(),
                    lines(&failed)
                ),
            });
        }
        if gits.iter().any(|g| g.repo.branch.is_none()) {
            let t = title_of_run(app, &self.space, &self.run.thread).await;
            let id = &self.run.id[self.run.id.len() - 6..];
            for g in gits.iter_mut().filter(|g| g.repo.branch.is_none()) {
                g.repo.branch = Some(format!("ether/{}-{id}", slug(&t)));
            }
        }
        Ok((gits, failed))
    }

    /// What the agent hears of its work in repositories that left the list.
    fn left_note(&self) -> String {
        let left: Vec<&str> = self
            .diff
            .iter()
            .filter(|e| !self.run.repos.iter().any(|r| r.key() == diff_key(e)))
            .filter_map(|e| e["name"].as_str())
            .collect();
        match left.is_empty() {
            true => String::new(),
            false => format!(
                " Not in the task any more, so their folders are not there: {}. Ether keeps your \
                 last change in them.",
                left.join(", ")
            ),
        }
    }

    /// The stdio path: a fresh full clone of the run's one repository in its
    /// folder of `ws`, with the saved change on top. Also what the agent must
    /// know of kept changes that did not fit.
    async fn clone_here(&self, g: &RepoGit, ws: &Path) -> Result<Option<String>, String> {
        let (url, header) = g.ctx.auth(&g.repo.name);
        let (base, branch) = (
            g.repo.base.clone().unwrap_or_default(),
            g.repo.branch.clone().unwrap_or_default(),
        );
        git(ws, &clone_args(&header, &url, &g.repo.folder)).await?;
        let dir = ws.join(&g.repo.folder);
        if git(&dir, &["for-each-ref", "--count=1"])
            .await?
            .trim()
            .is_empty()
        {
            return Err(crate::failure::empty_repo(&g.repo.name));
        }
        git(&dir, &["checkout", "-q", &base]).await?;
        git(&dir, &["checkout", "-q", "-B", &branch]).await?;
        // A pushed branch: start from it.
        let pushed = git(&dir, &["-c", &header, "fetch", "-q", "origin", &branch])
            .await
            .is_ok();
        if pushed {
            git(&dir, &["reset", "-q", "--hard", "FETCH_HEAD"]).await?;
        }
        let mut base_sha = git(&dir, &["rev-parse", &format!("origin/{base}")])
            .await?
            .trim()
            .to_string();
        let key = g.repo.key();
        let diff = self.diff.iter().find(|e| diff_key(e) == key);
        // Kept changes are in no branch: they go on from the commit where
        // they started, also when the base has moved on.
        let kept = g.repo.kept;
        if kept
            && !pushed
            && let Some(s) = diff.and_then(|e| e["start"].as_str())
            && git(&dir, &["cat-file", "-e", &format!("{s}^{{commit}}")])
                .await
                .is_ok()
        {
            git(&dir, &["reset", "-q", "--hard", s]).await?;
            base_sha = s.to_string();
        }
        std::fs::write(self.work.join("base"), &base_sha).map_err(|e| e.to_string())?;
        let start = git(&dir, &["rev-parse", "HEAD"]).await?.trim().to_string();
        std::fs::write(self.work.join("start"), &start).map_err(|e| e.to_string())?;
        // The saved change goes back on top only when the branch is where the
        // run started; else it is pushed already, or it is kept and goes on
        // the branch as it is now.
        let same = diff.is_some_and(|e| e["start"].as_str() == Some(start.as_str()));
        if let Some(text) = diff
            .and_then(|e| e["restore"].as_str())
            .filter(|t| !t.is_empty())
            && (same || kept)
        {
            std::fs::write(self.work.join("saved.diff"), text).map_err(|e| e.to_string())?;
            let p = self.work.join("saved.diff").to_string_lossy().into_owned();
            if !same {
                return merge_kept(&dir, &g.repo.folder, &p, text, self.run.ship_only).await;
            }
            git(&dir, &["apply", "--index", "--whitespace=nowarn", &p]).await?;
        }
        Ok(None)
    }

    /// Takes in the change of each repository that is there: the run's diff
    /// object, and the patch of the run's `repos` for the next commit. A
    /// repository that is not there keeps what was saved.
    async fn save_changes(&mut self, now: &[CheckpointRepo]) -> Result<Value, String> {
        let before = self.diff.clone();
        let mut set = Vec::new();
        for c in now {
            let Some(r) = repo_in(&self.run, &c.folder) else {
                continue;
            };
            let key = r.key();
            let new = (!c.diff_base.is_empty() || !c.diff_start.is_empty())
                .then(|| diff_entry(r, &c.diff_base, &json!(c.diff_start), &json!(c.start)));
            let changes = changes_of(&c.numstat);
            let mut new_state = json!({"host": r.host, "name": r.name});
            if !changes.files.is_empty() || r.changes.is_some() {
                new_state["changes"] = json!(changes);
                new_state["unpushed"] = json!(!c.diff_start.trim().is_empty());
            }
            if self.run.helper.is_some() {
                new_state["own"] = json!(c.own.as_deref().map(changes_of));
            }
            if new_state.as_object().is_some_and(|s| s.len() > 2) {
                set.push(new_state);
            }
            let at = self.diff.iter().position(|e| diff_key(e) == key);
            match (at, new) {
                (Some(i), Some(e)) => self.diff[i] = e,
                (None, Some(e)) => self.diff.push(e),
                (Some(i), None) => {
                    self.diff.remove(i);
                }
                (None, None) => {}
            }
        }
        if self.diff != before {
            put_diff(self.app(), &self.space, &self.run.id, &self.diff)
                .await
                .map_err(|e| e.to_string())?;
        }
        Ok(match set.is_empty() {
            true => json!({}),
            false => json!({"repos": {"set": set}}),
        })
    }

    /// The image and the node's address for a sandbox of `kind`.
    fn image_and_listener(&self, kind: SandboxKind) -> (String, crate::remote::Listener) {
        match (kind, &self.r.aca_runs) {
            (SandboxKind::Aca, Some(a)) => (
                a.image.clone(),
                crate::remote::Listener::At {
                    host: a.host.clone(),
                    port: a.port,
                    tls: a.tls,
                },
            ),
            _ => (
                crate::remote::image_of(kind),
                crate::remote::Listener::Local(self.r.listener),
            ),
        }
    }

    /// The fingerprint of the sandbox that this run would make: a kept one
    /// is used again only if its own is equal. Everything that decides what
    /// is in a sandbox, what it may reach, and for whom.
    fn print_of(
        &self,
        kind: SandboxKind,
        command: &[String],
        project: Option<&Project>,
        egress: Option<&crate::remote::SandboxEgress>,
    ) -> String {
        let (image, listener) = self.image_and_listener(kind);
        // A local address is one node's, and so are the sandboxes behind it:
        // they end with the node. A shared group has the gateway's name.
        let listener = match listener {
            crate::remote::Listener::Local(_) => "local".to_string(),
            at => format!("{at:?}"),
        };
        crate::kept::print(&json!({
            "node": [env!("CARGO_PKG_VERSION"), crate::runner_protocol::VERSIONS],
            "deployment": self.r.deployment,
            "for": print_for(&self.run, &self.person, self.agent.as_ref(), project),
            "kind": kind,
            "image": image,
            "command": command,
            "listener": listener,
            "egress": egress.map(print_egress),
            "size": self.size,
            "docker": self.docker,
            "setup": self.setup,
        }))
    }

    /// The windows of the run's sandbox if it goes idle at `now`.
    fn windows(&self, ruled: bool, now: u64) -> Option<(u64, u64)> {
        let born = self.kept.as_ref().map_or(self.run.started, |k| k.born);
        self.app().keeper.windows(self.app(), born, ruled, now)
    }

    /// Brings the kept sandbox to this run. An error is what `run_inner`
    /// returns: the end of the run, or a second go with a new sandbox.
    async fn reuse(
        &mut self,
        spec: crate::remote::RemoteSpec,
        held: crate::kept::Held,
        note: Option<String>,
        lost: &mut tokio::sync::watch::Receiver<bool>,
    ) -> Result<Remote, Result<End, String>> {
        let app = self.r.app.clone();
        let rec = held.rec.clone();
        let fresh = held.fresh;
        let mut stop = self.stop.clone();
        let r = tokio::select! {
            r = Remote::reuse(spec, held) => r.map_err(Err),
            _ = stop.wait_for(|s| *s) => Err(Ok(End::Handover)),
            _ = lost.wait_for(|l| *l) => Err(Ok(End::Fenced)),
            _ = stop_wanted(&app, &self.space, &self.run.id) => Err(Ok(End::Stopped)),
        };
        let why = match r {
            Ok(r) => {
                let step = (
                    StepKind::Setup,
                    match (app.company(), fresh) {
                        (true, true) => "Set up the sandbox".to_string(),
                        (false, true) => format!("Set up on {}", app.node_name),
                        (true, false) => "Continued in the same sandbox".to_string(),
                        (false, false) => {
                            format!("Continued in the same sandbox on {}", app.node_name)
                        }
                    },
                    note,
                );
                let ready = crate::kept::edit(&rec, json!({"ready": true}));
                let title = "Woke the thread's sandbox";
                let mut woke = match fresh {
                    // Its runner is there, and tells the rest.
                    true => self.created(),
                    false => self.start_step(StartWhat::Wake, StartState::Done, title, None),
                };
                woke["activity"] = json!("Working");
                match self
                    .commit_and(Some(step), woke, None, Vec::new(), vec![ready])
                    .await
                {
                    Ok(out) => {
                        self.kept = out.first().and_then(crate::kept::edited);
                        return Ok(r);
                    }
                    Err(e) => Err(e),
                }
            }
            Err(e) => e,
        };
        gateway::finish(&self.token).await;
        let end = match why {
            Ok(end) => {
                app.keeper.drop_rec(&app, &rec, "its run ended").await;
                Ok(end)
            }
            Err(e) => {
                app.keeper.drop_rec(&app, &rec, &e).await;
                self.again = true;
                Err(e)
            }
        };
        Err(end)
    }

    /// Deletes the kept record of the run's sandbox, if it has one. A record
    /// that stays is the keeper's to end: its run is over.
    async fn forget_kept(&mut self) {
        if let Some(k) = self.kept.take()
            && let Err(e) = crate::kept::delete(self.app(), &k).await
        {
            eprintln!("[{}] the kept record was not removed: {e}", k.id);
        }
    }

    /// The sandbox of a finished run does not stay after all.
    async fn end_idle(&mut self, idle: crate::remote::Idle, why: &str) {
        crate::log_line(&format!(
            "[{}] the sandbox is not kept: {why}",
            idle.sb.name
        ));
        self.forget_kept().await;
        idle.conn.send(&crate::runner_protocol::Down::Stop);
        if let Err(e) = idle.group.destroy(&idle.sb).await {
            eprintln!("[{}] the sandbox was not removed: {e}", idle.sb.name);
        }
    }

    /// The end of a run whose sandbox stays: "done" and the idle record are
    /// one write. The run's token, its Git route and its egress key are dead
    /// by now. False: nothing is written, and the sandbox is gone.
    async fn done_and_idle(&mut self, idle: crate::remote::Idle, done: Value) -> bool {
        let app = self.r.app.clone();
        let now = app.now();
        let Some((warm_until, until)) = self.windows(idle.layer.ruled(), now) else {
            self.end_idle(idle, "the node stops").await;
            return false;
        };
        let acked = self.acks.as_ref().map_or(0, |a| a.held());
        let mut rec = match &self.kept {
            Some(k) => KeptSandbox {
                node: app.node_id.clone(),
                run: None,
                ready: false,
                acked,
                warm_until,
                until,
                idle: now,
                ..k.clone()
            },
            None => KeptSandbox {
                id: idle.sb.name.clone(),
                space: self.space.clone(),
                thread: self.run.thread.clone(),
                project: self.run.project.clone(),
                agent: agent_of(&self.run),
                person: self.person.clone(),
                origin: self.run.id.clone(),
                since: self.adopt.as_ref().map_or(self.epoch, |a| a.since),
                born: self.run.started,
                print: self.print.clone(),
                node: app.node_id.clone(),
                run: None,
                ready: false,
                acked,
                warm_until,
                until,
                idle: now,
                version: 0,
            },
        };
        let cmd = match &self.kept {
            Some(k) => crate::kept::edit(
                k,
                json!({"node": rec.node, "run": null, "ready": false, "acked": acked,
                       "warm_until": warm_until, "until": until, "idle": now}),
            ),
            None => crate::model::insert_cmd(&rec),
        };
        // Before the write: the next run of the thread may come at once.
        let place = app.keeper.reserve(&rec);
        let more = self.at_the_end(vec![cmd]).await;
        match self.commit_and(None, done, None, Vec::new(), more).await {
            Ok(out) => {
                if self.kept.take().is_some()
                    && let Some(r) = out.first().and_then(crate::kept::edited)
                {
                    rec = r;
                }
            }
            Err(e) => {
                app.keeper.cancel(&rec);
                self.end_idle(idle, &e).await;
                return false;
            }
        }
        idle.conn.ack(acked);
        // A new egress key now, so that it applies when the next run comes.
        // No run has it: it opens nothing.
        let mut failed = None;
        let mut key = None;
        if idle.layer.ruled() {
            let k = crate::sandbox::Secret::new(crate::egress_gw::new_key());
            match idle
                .group
                .set_egress(&idle.sb, &idle.layer.policy(Some(&k)))
                .await
            {
                Ok(()) => key = Some((k, tokio::time::Instant::now())),
                Err(e) => failed = Some(format!("its egress key was not changed: {e}")),
            }
        }
        let id = rec.id.clone();
        place.fill(crate::kept::Held {
            rec,
            conn: Some(idle.conn),
            keepalive: Some(idle.keepalive),
            key,
            fresh: false,
        });
        if let Some(why) = failed {
            app.keeper.discard(&app, &id, &why).await;
        }
        true
    }

    /// The egress layer of the run's sandbox: on a local group when the
    /// node's proxy sends the ruled hosts to the egress gateway (with the
    /// deployment CA), on the ACA group when `aca.egress_gateway` names the gateway.
    async fn sandbox_egress(
        &self,
        kind: SandboxKind,
    ) -> Result<Option<crate::remote::SandboxEgress>, String> {
        let Some(eg) = &self.r.egress else {
            return Ok(None);
        };
        let cfg = eg.config();
        let mut rewrite_to = None;
        let trust = match kind {
            SandboxKind::Aca => {
                let Some(to) = self
                    .r
                    .aca_runs
                    .as_ref()
                    .and_then(|a| a.egress_gateway.clone())
                else {
                    return Ok(None);
                };
                rewrite_to = Some(to);
                crate::remote::Trust::File(crate::remote::ACA_EGRESS_CA_FILE.into())
            }
            _ => {
                if !(self.r.egress_local && cfg.intercept) {
                    return Ok(None);
                }
                let ca = eg
                    .ca()
                    .await
                    .map_err(|e| format!("the deployment's egress CA: {e}"))?;
                crate::remote::Trust::Pem(ca.cert_pem().to_string())
            }
        };
        // First, as on ACA the first rule that matches wins.
        let mut ruled = self
            .r
            .app
            .private_feeds
            .hosts(&self.r.app, self.run.project.as_deref())
            .await
            .map_err(|e| format!("the private feeds: {e}"))?;
        for h in crate::egress_gw::ruled_hosts(cfg) {
            if !ruled.contains(&h) {
                ruled.push(h);
            }
        }
        Ok(Some(crate::remote::SandboxEgress {
            ruled,
            bypass: cfg.bypass.clone(),
            github: cfg.github.to_string(),
            key: crate::sandbox::Secret::new(crate::egress_gw::new_key()),
            trust,
            rewrite_to,
        }))
    }

    /// The sandbox group, kind and runner command for a run through the
    /// runner, or none for the stdio path: the node has no group, or its
    /// kind does not run the runner yet (see [`runner_command`]). The stdio
    /// path has one repository at most.
    #[allow(clippy::type_complexity)]
    fn remote_kind(
        &self,
    ) -> Option<(
        Arc<dyn crate::sandbox::SandboxGroup>,
        SandboxKind,
        Vec<String>,
    )> {
        let group = self.r.group.clone()?;
        if self.r.sandbox == SandboxKind::Aca && self.r.aca_runs.is_none() {
            return None;
        }
        // Several repositories and a setup command need the runner, also
        // where nothing else does.
        let runner = self.run.repos.len() > 1 || self.setup.is_some();
        let image = self.r.sandbox == SandboxKind::Microsandbox;
        let command = runner_command(self.r.sandbox, &self.r.app.data_dir)
            .or_else(|| (image && runner).then(|| vec!["ether-runner".into()]))?;
        Some((group, self.r.sandbox, command))
    }

    /// The person whose history this run may search: only the Assistant in
    /// the person's own space (no project, acting as the person).
    async fn recall_person(&self) -> Option<String> {
        if self.run.project.is_some() {
            return None;
        }
        let ActsAs::Owner { person } = &self.run.acts_as else {
            return None;
        };
        let p = self
            .app()
            .spaces
            .get::<Person>(crate::model::DEPLOYMENT, person)
            .await
            .ok()
            .flatten()?;
        (p.space == self.space).then_some(p.id)
    }

    /// The rules of a quick chat, if the run's thread is one.
    async fn quick_rules(&self) -> Option<String> {
        let t = self
            .app()
            .spaces
            .get::<Thread>(&self.space, &self.run.thread)
            .await
            .ok()
            .flatten()?;
        crate::quick::rules(&t)
    }

    fn instructions(&self, recall: bool, tools: Option<Who>, quick: Option<&str>) -> String {
        // The same text for each message: what changes from one to the next
        // (a failed clone, a new sandbox) comes in the prompt.
        let mut s = String::from("You work inside Ether, in a sandbox, in the folder /work.\n");
        s.push_str(&repos_text(&self.run.repos));
        if self.run.helper.is_some() {
            s.push_str(crate::helpers::OWN_RULES);
        }
        s.push_str(match self.run.helper {
            Some(_) => "",
            None =>
            "- Do the task completely. Run the tests if the project has them.\n\
             - Start your first answer with a short plan as a checklist (`- [ ] step`), and send the checklist again with `- [x]` as you finish steps.\n\
             - Use ask_person only when you cannot decide safely by yourself.\n\
             - End with a short summary of what you changed.\n",
        });
        if !self.run.repos.is_empty() && self.run.helper.is_none() {
            s.push_str(end_rules(self.when_done));
        }
        if let Some(who) = tools {
            s.push_str(crate::tools::registry::rules(who));
        } else if recall {
            s.push_str(
                "\nYou are the person's Assistant, in their own space. You can look back at their whole history: \
                 recall_search finds their past threads, messages, decisions, plans, work items and PRs, in their own space \
                 and in every project they are a member of (archived projects too); recall_read_thread reads one thread. \
                 When the person asks about earlier work (what was decided, what it cost, what the plan was), \
                 search first, read the threads that matter, and say which thread and date each fact comes from.\n",
            );
        }
        if let Some(q) = quick {
            s.push_str(q);
        }
        if let Some(a) = &self.agent
            && !a.persona.trim().is_empty()
        {
            s.push_str(&format!(
                "\nYou are {}, an agent of this team.\n{}\n",
                a.name, a.persona
            ));
        }
        s
    }

    /// The prompt. With a saved Pi session: the messages that the session
    /// did not see yet. With no session (a first run, or a retry before the
    /// first commit): the whole thread. See [`prompt_text`].
    async fn prompt(&mut self, resumed: bool, has_session: bool) -> Result<String, String> {
        let msgs = self
            .app()
            .spaces
            .list::<Message>(&self.space, Some(&self.run.thread))
            .await
            .map_err(|e| e.to_string())?;
        let seen = if has_session {
            self.run.seen_message
        } else {
            0
        };
        self.run.seen_message = msgs.last().map(|m| m.created).unwrap_or(0);
        let note = self.note.take();
        Ok(prompt_text(&msgs, seen, has_session, resumed, note))
    }

    async fn drive(
        &mut self,
        pi: &mut Harness,
        ws: &Path,
        resumed: bool,
        has_session: bool,
        lost: &mut tokio::sync::watch::Receiver<bool>,
    ) -> Result<End, String> {
        if self.waits_now() {
            // A reattached run that waits: its harness has the turn already,
            // and a message of the person since then belongs to the wait.
            self.idle_since = Some(tokio::time::Instant::now());
            self.r.idle_runs.start(&self.run.id);
        } else {
            let prompt = self.prompt(resumed, has_session).await?;
            let seen = self.run.seen_message;
            // The runner takes the turn once its sandbox is ready.
            let activity = match self.starting() {
                true => "Starting the sandbox",
                false => "Thinking",
            };
            self.commit(
                None,
                json!({"seen_message": seen, "activity": activity}),
                None,
            )
            .await?;
            pi.send(json!({"id": "p1", "type": "prompt", "message": prompt}))
                .await
                .map_err(|e| e.to_string())?;
        }
        let mut tick = tokio::time::interval(Duration::from_secs(1));
        let mut text_now = String::new();
        // The end event of a tool has no arguments: keep them from the start.
        let mut tool_args: std::collections::HashMap<String, Value> = Default::default();
        let mut stop = self.stop.clone();
        loop {
            tokio::select! {
                _ = lost.changed() => return Ok(End::Fenced),
                _ = async { stop.wait_for(|s| *s).await.is_ok() } => return Ok(End::Handover),
                _ = tick.tick() => {
                    if let Some(end) = self.check(pi).await? {
                        return Ok(end);
                    }
                }
                ev = pi.next() => {
                    let Some(ev) = ev else {
                        // Let the stderr reader take in the last lines.
                        tokio::time::sleep(Duration::from_millis(200)).await;
                        return Err(self.run.model_error.clone().unwrap_or_else(|| pi.exit_reason()));
                    };
                    let what = ev["type"].as_str().unwrap_or_default();
                    if !matches!(what, "runner_setup" | "runner_connected")
                        && let Some(mut patch) = self.start_ready()
                    {
                        // A runner of an older version does not say it.
                        patch["activity"] = json!("Thinking");
                        self.commit(None, patch, None).await?;
                    }
                    match what {
                        "runner_connected" => {
                            let patch = self.start_step(StartWhat::Connect, StartState::Done, "Connected", None);
                            self.commit(None, patch, None).await?;
                        }
                        "response" if ev["success"] == false => {
                            return Err(format!("Pi refused {}: {}", ev["command"], ev["error"]));
                        }
                        "runner_setup" => self.on_setup(&ev).await?,
                        "message_update" => {
                            if ev["assistantMessageEvent"]["type"] == "text_delta" {
                                text_now.push_str(ev["assistantMessageEvent"]["delta"].as_str().unwrap_or_default());
                            }
                        }
                        "message_end" if ev["message"]["role"] == "assistant" => {
                            text_now.clear();
                            let msg = &ev["message"];
                            if msg["stopReason"] == "error" {
                                let e = msg["errorMessage"].as_str().unwrap_or("the model call failed");
                                if gateway::gave_up(&self.token) {
                                    self.no_retry = true;
                                    return Err(e.into());
                                }
                                // The harness may try it again by itself.
                                let patch = json!({"activity": "Trying the model again", "model_error": e});
                                self.commit(None, patch, None).await?;
                                continue;
                            }
                            self.on_assistant(&ev["message"], pi).await?;
                        }
                        "tool_execution_start" => {
                            let id = ev["toolCallId"].as_str().unwrap_or_default().to_string();
                            tool_args.insert(id, ev["args"].clone());
                            self.during = ev["args"]["command"].as_str().map(short_command);
                            let title = tool_title(&ev["toolName"], &ev["args"], false);
                            if !self.waits_now() {
                                self.commit(None, json!({"activity": title}), None).await?;
                            }
                        }
                        "tool_execution_end" => {
                            let mut ev = ev;
                            if let Some(a) = tool_args.remove(ev["toolCallId"].as_str().unwrap_or_default())
                                && ev["args"].is_null() {
                                    ev["args"] = a;
                                }
                            self.during = None;
                            self.on_quiet(&ev["toolCallId"], None, None).await?;
                            self.on_tool(&ev, pi, ws).await?;
                        }
                        "tool_quiet" => {
                            let id = &ev["toolCallId"];
                            let args = tool_args.get(id.as_str().unwrap_or_default());
                            let command = args.and_then(|a| a["command"].as_str());
                            self.on_quiet(id, ev["quiet_ms"].as_u64(), command).await?;
                        }
                        "extension_ui_request" => {
                            self.on_ui(&ev, pi).await?;
                        }
                        "ether_tool_call" => self.on_helper_tool(&ev, pi).await?,
                        "agent_settled" => {
                            if let Some(e) = self.run.model_error.clone().filter(|_| ev["aborted"] != true) {
                                return Err(e);
                            }
                            // The agent ended before it read them: the next
                            // run does (see `read_late`).
                            if let Some(n) = ev["steers"].as_u64()
                                && let Some(seen) = self.steers.get(n as usize).copied()
                            {
                                self.run.seen_message = seen;
                                self.commit(None, json!({"seen_message": seen}), None).await?;
                            }
                            return Ok(if ev["aborted"] == true { End::Stopped } else { End::Done });
                        }
                        _ => {}
                    }
                }
            }
        }
    }

    /// The command of the tool call `id` gives no output for `ms`. None: it
    /// gives output again, or it ended.
    async fn on_quiet(
        &mut self,
        id: &Value,
        ms: Option<u64>,
        command: Option<&str>,
    ) -> Result<(), String> {
        let id = id.as_str().unwrap_or_default();
        let Some(ms) = ms else {
            if self.run.quiet.as_ref().is_some_and(|q| q.call == id) {
                self.commit(None, json!({"quiet": null}), None).await?;
            }
            return Ok(());
        };
        // A node that took the run over did not see the start of the command:
        // its text has it.
        let activity = self.run.activity.as_deref().unwrap_or_default();
        let command = match command {
            Some(c) => short_command(c),
            None => activity.split('`').nth(1).unwrap_or("a command").into(),
        };
        let now = now_ms();
        let quiet = QuietCommand {
            call: id.into(),
            command,
            since: now.saturating_sub(ms),
        };
        let mut more = Vec::new();
        if !self.told_quiet.contains(id)
            && let Some(person) = self.who_waits().await?
        {
            let n = crate::notice::Notice::of_quiet(&self.run, person, id, now);
            more.push(crate::model::put_cmd(&n));
        }
        self.commit_and(None, json!({"quiet": quiet}), None, Vec::new(), more)
            .await?;
        self.told_quiet.insert(id.into());
        Ok(())
    }

    /// The person who waits for the run: the one whose message started it,
    /// else the one of the thread. For a helper, the one of the thread that
    /// it works for. None when the project itself started it.
    async fn who_waits(&self) -> Result<Option<String>, String> {
        if let Some(p) = &self.run.starter {
            return Ok(Some(p.clone()));
        }
        let id = self.run.helper.as_ref().unwrap_or(&self.run.thread);
        let t = self.app().spaces.get::<Thread>(&self.space, id).await;
        Ok(t.map_err(|e| e.to_string())?.and_then(|t| t.person()))
    }

    /// A step of the runner's own setup (the project's tools): what it does
    /// now, or a line in the thread's setup steps when it ended.
    async fn on_setup(&mut self, ev: &Value) -> Result<(), String> {
        // The text comes from the sandbox: not more than a step needs.
        let cut = |k: &str, n: usize| {
            ev[k]
                .as_str()
                .map(|s| s.chars().take(n).collect::<String>())
        };
        if ev["what"] == crate::start_steps::READY {
            let mut patch = self.start_ready().unwrap_or_else(|| json!({}));
            patch["activity"] = json!("Thinking");
            return self.commit(None, patch, None).await;
        }
        let title = cut("title", 200).unwrap_or_default();
        let what = crate::start_steps::what_of(ev["what"].as_str());
        let state = match ev["state"].as_str() {
            Some("running") => StartState::Running,
            Some("failed") => StartState::Failed,
            _ => StartState::Done,
        };
        let mut patch = self.start_step(what, state, &title, cut("detail", 4000));
        if state == StartState::Running {
            patch["activity"] = json!(title);
            return self.commit(None, patch, None).await;
        }
        // The "Set up" step says it, or the end of the run does.
        if what == StartWhat::Clone {
            return self.commit(None, patch, None).await;
        }
        // A failed setup does not end the run; the thread shows it as an error.
        let kind = if ev["state"] == "failed" {
            StepKind::Error
        } else {
            StepKind::Setup
        };
        if what == StartWhat::Command {
            self.command = self.setup.as_ref().map(|s| s.command.clone());
        }
        if !self.starting() {
            patch["activity"] = json!("Thinking");
        }
        self.commit(Some((kind, title, cut("detail", 4000))), patch, None)
            .await
    }

    /// Each second: a stop, an answer, a steer message, the kill switch.
    async fn check(&mut self, pi: &mut Harness) -> Result<Option<End>, String> {
        let app = self.r.app.clone();
        let Some(cur) = app
            .spaces
            .get::<Run>(&self.space, &self.run.id)
            .await
            .map_err(|e| e.to_string())?
        else {
            return Ok(Some(End::Stopped));
        };
        if cur.lease_epoch != self.epoch {
            return Ok(Some(End::Fenced));
        }
        if cur.stop_requested {
            let _ = pi.send(json!({"type": "abort"})).await;
            return Ok(Some(End::Stopped));
        }
        if let Some(a) = &self.agent {
            let team = a.space.clone();
            if let Ok(Some(now)) = app.spaces.get::<Agent>(&team, &a.id).await
                && now.stopped
            {
                let _ = pi.send(json!({"type": "abort"})).await;
                return Ok(Some(End::Stopped));
            }
        }
        let waits = gateway::waits(&self.token);
        if waits != self.waits {
            self.waits = waits;
            let activity = match waits {
                Some(Limit::Rate) => "Waiting for the model's rate limit",
                Some(Limit::Busy) => "Waiting for the model: it has no capacity",
                None => "Thinking",
            };
            self.commit(None, json!({"activity": activity}), None)
                .await?;
        }
        let wait = match self.waits_now() {
            true => crate::helpers::wait_end(&app, &cur)
                .await
                .map_err(|e| e.to_string())?,
            false => None,
        };
        let answer = match &wait {
            Some(w) => Some(w.text.clone()),
            None => cur.answer.clone().filter(|_| cur.waits_on.is_none()),
        };
        if let (Some(answer), Some(req)) = (answer, cur.ui_request.clone()) {
            pi.send(json!({"type": "extension_ui_response", "id": req, "value": answer}))
                .await
                .map_err(|e| e.to_string())?;
            self.idle_since = None;
            self.r.idle_runs.end(&self.run.id);
            let (step, patch) = self.answered(&answer, wait.as_ref());
            self.commit(Some(step), patch, None).await?;
            self.heard(&cur, wait.as_ref()).await;
            self.thread_patch(json!({"state": ThreadState::Running}))
                .await;
            return Ok(None);
        }
        // Waiting on a question past the idle window: park.
        if let Some(since) = self.idle_since
            && park_due(since, self.r.idle, self.r.idle_runs.asked(&self.run.id))
        {
            return Ok(Some(End::Parked));
        }
        // Steer with new messages.
        if cur.state == RunState::Running {
            let msgs = app
                .spaces
                .list_q::<Message>(
                    &self.space,
                    Query::List {
                        kind: "message".into(),
                        parent: Some(self.run.thread.clone()),
                        after: Some(self.run.seen_message as i64),
                        limit: Some(50),
                        desc: false,
                    },
                )
                .await
                .map_err(|e| e.to_string())?;
            let new: Vec<_> = msgs
                .iter()
                .filter(|m| m.author == AuthorKind::Person)
                .collect();
            let before = self.run.seen_message;
            if let Some(last) = msgs.last() {
                self.run.seen_message = last.created;
            }
            if !new.is_empty() {
                self.steers.push(before);
                let text = new
                    .iter()
                    .map(|m| m.body.clone())
                    .collect::<Vec<_>>()
                    .join("\n\n");
                pi.send(json!({"type": "steer", "message": text}))
                    .await
                    .map_err(|e| e.to_string())?;
                let seen = self.run.seen_message;
                self.commit(
                    Some((StepKind::Steer, "You steered the run".into(), Some(text))),
                    json!({"seen_message": seen}),
                    None,
                )
                .await?;
            }
        }
        Ok(None)
    }

    async fn on_assistant(&mut self, msg: &Value, pi: &Harness) -> Result<(), String> {
        let text: String = msg["content"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter(|c| c["type"] == "text")
                    .filter_map(|c| c["text"].as_str())
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .unwrap_or_default();
        let usage = &msg["usage"];
        let cost = usage["cost"]["total"].as_f64().unwrap_or(0.0);
        let tokens = usage["totalTokens"].as_u64().unwrap_or(0);
        let (cents, mut patch) = self.book(Some((tokens, cost)));
        patch["model_error"] = Value::Null;
        let plan = plan_of(&text);
        if !plan.is_empty() {
            patch["plan"] = json!(plan);
        }
        let title = if text.trim().is_empty() {
            "Model call".to_string()
        } else {
            title_of(&text)
        };
        self.commit(
            Some((
                StepKind::Model,
                title,
                (!text.trim().is_empty()).then(|| text.clone()),
            )),
            patch,
            pi.state(),
        )
        .await?;
        if !text.trim().is_empty() {
            let (id, name) = (self.worker_id(), self.run.worker.clone());
            self.app()
                .add_message(
                    &self.space,
                    &self.run.thread,
                    AuthorKind::Agent,
                    &id,
                    &name,
                    &text,
                    None,
                )
                .await
                .map_err(|e| e.to_string())?;
        }
        if cents > 0 {
            self.spend(cents).await?;
        }
        Ok(())
    }

    /// What the model calls used since the last booking: the cents, and the
    /// change to the run. `report` is what the runner says of its message.
    fn book(&self, report: Option<(u64, f64)>) -> (i64, Value) {
        let Some(m) = &self.meter else {
            return (0, json!({}));
        };
        let b = m.book(self.run.tokens, self.run.counted, report);
        let patch = json!({
            "tokens": self.run.tokens.saturating_add(b.tokens),
            "spent_cents": self.run.spent_cents.saturating_add(b.cents),
            "counted": b.counted,
        });
        (b.cents, patch)
    }

    async fn book_rest(&mut self) {
        let (cents, patch) = self.book(None);
        if patch["counted"] == json!(self.run.counted) || patch["tokens"] == self.run.tokens {
            return;
        }
        if let Err(e) = self.commit(None, patch, None).await {
            eprintln!(
                "[{}] the last model calls were not booked: {e}",
                self.run.id
            );
            return;
        }
        if cents > 0
            && let Err(e) = self.spend(cents).await
        {
            eprintln!("[{}] the budget has not the last calls: {e}", self.run.id);
        }
    }

    fn worker_id(&self) -> String {
        match &self.run.acts_as {
            ActsAs::Agent { agent } => agent.clone(),
            ActsAs::Owner { .. } => "assistant".into(),
        }
    }

    async fn spend(&mut self, cents: i64) -> Result<(), String> {
        let Some(a) = self.agent.clone() else {
            return Ok(());
        };
        let app = self.r.app.clone();
        let month = month_of(now_ms());
        if a.month != month {
            let _ = app
                .spaces
                .patch::<Agent>(&a.space, &a.id, json!({"month": month, "spent_cents": 0}))
                .await;
        }
        let spent = app
            .spaces
            .write(
                &a.space,
                Cmd::Spend {
                    agent: a.id.clone(),
                    cents,
                },
            )
            .await
            .map_err(|e| e.to_string())?
            .as_i64()
            .unwrap_or(0);
        let fresh = app
            .spaces
            .get::<Agent>(&a.space, &a.id)
            .await
            .map_err(|e| e.to_string())?;
        let Some(fresh) = fresh else { return Ok(()) };
        if spent * 100 >= fresh.budget_cents * 100 {
            let _ = app
                .spaces
                .patch::<Agent>(&a.space, &a.id, json!({"stopped": true}))
                .await;
            // The owners get an Inbox item (see `crate::problems`).
            app.problems.wake();
        } else if spent * 100 >= fresh.budget_cents * 80 && fresh.warned.as_deref() != Some(&month)
        {
            let _ = app
                .spaces
                .patch::<Agent>(&a.space, &a.id, json!({"warned": month}))
                .await;
            let _ = app.inbox(budget_item(&fresh, &self.run, &month)).await;
        }
        self.agent = Some(fresh);
        Ok(())
    }

    async fn on_tool(&mut self, ev: &Value, pi: &Harness, ws: &Path) -> Result<(), String> {
        let name = ev["toolName"].as_str().unwrap_or("tool");
        // Their steps come with the answer.
        if name == "ask_person" || name == crate::helpers::WAIT && ev["isError"] != true {
            return Ok(());
        }
        let title = tool_title(&ev["toolName"], &ev["args"], true);
        let out: String = ev["result"]["content"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|c| c["text"].as_str())
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .unwrap_or_default();
        let detail = if out.len() > 4000 {
            format!("{}\n…", &out[..floor(&out, 4000)])
        } else {
            out
        };
        let mut patch = match self.waits_now() {
            // Another call of the same message still waits.
            true => json!({}),
            false => json!({"activity": "Thinking"}),
        };
        if ev["isError"] != true
            && let Some(c) = end_choice(name, &ev["args"])
        {
            patch["end_choice"] = json!(c);
        }
        if matches!(name, "write" | "edit" | "bash" | crate::helpers::TAKE)
            && !self.run.repos.is_empty()
        {
            let now = match pi {
                Harness::Local(_) => self.diff(ws).await.into_iter().collect(),
                Harness::Remote(r) => r.changes(),
            };
            let saved = self.save_changes(&now).await?;
            crate::model::merge(&mut patch, &saved);
        }
        let kind = if ev["isError"] == true {
            StepKind::Error
        } else {
            StepKind::Tool
        };
        self.command = (name == "bash")
            .then(|| ev["args"]["command"].as_str())
            .flatten()
            .map(|c| c.chars().take(4000).collect());
        self.commit(Some((kind, title, Some(detail))), patch, pi.state())
            .await
    }

    /// A call of one of the tools of [`crate::helpers`]. The answer goes to
    /// the runner first: the next commit acks the call, so a call with no
    /// answer comes again after a stop of this node.
    async fn on_helper_tool(&mut self, ev: &Value, pi: &mut Harness) -> Result<(), String> {
        let app = self.r.app.clone();
        let (call, name) = (
            ev["id"].as_str().unwrap_or_default().to_string(),
            ev["name"].as_str().unwrap_or_default().to_string(),
        );
        let mut take = None;
        let answer = if name == crate::helpers::WAIT {
            let waits = match self.waits_now() {
                true => Err(ONE_WAIT.to_string()),
                false => crate::helpers::wait(&app, &self.run, &call, &ev["args"]).await,
            };
            match waits {
                Ok(w) => return self.wait_for_helpers(call, w).await,
                Err(e) => Err(e),
            }
        } else if name == crate::helpers::TAKE {
            let can = matches!(&*pi, Harness::Remote(r) if r.can(crate::runner_protocol::TAKE));
            let to = &self.r.deployment;
            match crate::helpers::take(&app, to, &self.run, &call, &ev["args"], can).await {
                Ok(crate::helpers::Taken::Nothing(t)) => Ok(t),
                // The runner says how the merge ended.
                Ok(crate::helpers::Taken::Change(c)) => {
                    take = Some(c);
                    Ok(String::new())
                }
                Err(e) => Err(e),
            }
        } else {
            let state = pi.state();
            crate::helpers::on_call(
                &app,
                &self.r.deployment,
                &self.run,
                &call,
                &name,
                &ev["args"],
                state,
            )
            .await
        };
        let (text, is_error) = match answer {
            Ok(t) => (t, false),
            Err(e) => (e, true),
        };
        pi.send(
            json!({"type": "extension_ui_response", "id": call, "value": text, "is_error": is_error,
            "take": take}),
        )
        .await
        .map_err(|e| e.to_string())
    }

    /// The run waits for helpers: as on a question, but no person has to do
    /// anything, so there is no Inbox item and the thread still works.
    async fn wait_for_helpers(&mut self, call: String, w: HelperWait) -> Result<(), String> {
        let activity = crate::helpers::waits_for(w.helpers.len());
        self.commit(
            None,
            json!({"state": RunState::NeedsInput, "waits_on": w, "ui_request": call,
                "activity": activity}),
            None,
        )
        .await?;
        self.idle_since = Some(tokio::time::Instant::now());
        self.r.idle_runs.start(&self.run.id);
        Ok(())
    }

    async fn on_ui(&mut self, ev: &Value, pi: &mut Harness) -> Result<(), String> {
        let method = ev["method"].as_str().unwrap_or_default();
        if !matches!(method, "select" | "input" | "confirm" | "editor") {
            return Ok(());
        }
        if self.run.waits_on.is_some() {
            return pi
                .send(
                    json!({"type": "extension_ui_response", "id": ev["id"], "value": ONE_WAIT,
                    "is_error": true}),
                )
                .await
                .map_err(|e| e.to_string());
        }
        let text = ev["title"].as_str().unwrap_or("A question").to_string();
        let options: Vec<String> = match method {
            "confirm" => vec!["Yes".into(), "No".into()],
            _ => ev["options"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|x| x.as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default(),
        };
        let q = Question {
            text: text.clone(),
            options: options.clone(),
        };
        let id = ev["id"].as_str().unwrap_or_default().to_string();
        let activity = self.waiting_activity();
        self.commit(
            Some((StepKind::Question, format!("{} asks: {text}", self.run.worker), None)),
            json!({"state": RunState::NeedsInput, "question": q, "ui_request": id, "activity": activity}),
            None,
        )
        .await?;
        self.idle_since = Some(tokio::time::Instant::now());
        self.r.idle_runs.start(&self.run.id);
        // The question of a helper goes to its parent, which waits for it:
        // no person has to do anything.
        if self.run.helper.is_some() {
            self.app().wake_runs.notify_one();
            return Ok(());
        }
        self.thread_patch(json!({"state": ThreadState::NeedsYou}))
            .await;
        let thread = self
            .app()
            .spaces
            .get::<Thread>(&self.space, &self.run.thread)
            .await
            .map_err(|e| e.to_string())?;
        let item = InboxItem {
            effect: None,
            about: None,
            asker: None,
            pushed: None,
            id: key_id("ib", &[&self.run.id, "question", &id, &text]),
            space: self.space.clone(),
            kind: InboxKind::Question,
            project: self.run.project.clone(),
            thread: Some(self.run.thread.clone()),
            run: Some(self.run.id.clone()),
            agent: agent_of(&self.run),
            person: thread.as_ref().and_then(Thread::person),
            title: text,
            body: format!(
                "{} · {}",
                self.run.worker,
                thread.map(|t| t.title).unwrap_or_default()
            ),
            options,
            answer: None,
            resolved: None,
            snoozed_until: None,
            created: now_ms(),
        };
        self.app().inbox(item).await.map_err(|e| e.to_string())?;
        Ok(())
    }

    /// The working tree of the stdio path against the base and against the
    /// start, with new files.
    async fn diff(&self, ws: &Path) -> Result<CheckpointRepo, String> {
        let folder = self
            .run
            .repos
            .first()
            .map(|r| r.folder.clone())
            .ok_or("no repository")?;
        let ws = &ws.join(&folder);
        let base = std::fs::read_to_string(self.work.join("base")).map_err(|e| e.to_string())?;
        let base = base.trim();
        let start = std::fs::read_to_string(self.work.join("start")).map_err(|e| e.to_string())?;
        let start = start.trim();
        git(ws, &["add", "-A"]).await?;
        Ok(CheckpointRepo {
            diff_base: git(ws, &["diff", "--cached", "--binary", base]).await?,
            diff_start: git(ws, &["diff", "--cached", "--binary", start]).await?,
            numstat: git(ws, &["diff", "--cached", "--numstat", base]).await?,
            folder,
            base: Some(base.into()),
            start: Some(start.into()),
            own: None,
        })
    }

    /// Commits the changes, pushes the branch and opens the PR. Each part
    /// checks what exists first, so a replay makes no second PR.
    async fn ship(&mut self, g: &RepoGit, ws: &Path) -> Result<(), String> {
        let branch = g.repo.branch.clone().unwrap_or_default();
        let now = self.diff(ws).await?;
        let saved = self.save_changes(std::slice::from_ref(&now)).await?;
        self.commit(None, saved, None).await?;
        let pr = repo_in(&self.run, &now.folder).is_some_and(|r| r.pr.is_some());
        if now.diff_base.trim().is_empty() && !pr {
            return self.settle(Vec::new(), &[]).await;
        }
        let ws = &ws.join(&now.folder);
        let (url, header) = g.ctx.auth(&g.repo.name);
        let msg = self.commit_message().await?;
        let status = git(ws, &["status", "--porcelain"]).await?;
        if !status.trim().is_empty() {
            git(
                ws,
                &[
                    "-c",
                    &format!("user.name={}", g.ctx.author.0),
                    "-c",
                    &format!("user.email={}", g.ctx.author.1),
                    "commit",
                    "-q",
                    "-m",
                    &msg,
                ],
            )
            .await?;
        }
        let head = git(ws, &["rev-parse", "HEAD"]).await?.trim().to_string();
        let remote = git(
            ws,
            &[
                "-c",
                &header,
                "ls-remote",
                &url,
                &format!("refs/heads/{branch}"),
            ],
        )
        .await
        .unwrap_or_default();
        let pushed = !remote.starts_with(&head);
        if pushed {
            git(
                ws,
                &[
                    "-c",
                    &header,
                    "push",
                    "-q",
                    &url,
                    &format!("HEAD:refs/heads/{branch}"),
                ],
            )
            .await?;
        }
        let base = std::fs::read_to_string(self.work.join("base")).map_err(|e| e.to_string())?;
        let range = format!("{}..HEAD", base.trim());
        let commits = git(ws, &["rev-list", "--count", &range]).await?;
        let one = Pushed {
            git: g,
            head,
            pushed,
            commits: commits.trim().parse().ok(),
        };
        self.shipped(vec![one], &[]).await
    }

    /// Whether the changes stay in the thread at the end of this message: as
    /// the agent chose. With no choice, a message that changed nothing leaves
    /// kept changes as they are; else the project's default counts. `now`:
    /// what is in the work folder.
    fn keeps(&self, now: &[CheckpointRepo]) -> bool {
        match &self.run.end_choice {
            Some(c) => c.what == WhenDone::Keep,
            None => self.when_done == WhenDone::Keep || self.only_kept(now),
        }
    }

    /// Whether the work folder has only the changes that an earlier message
    /// kept, and all of them.
    fn only_kept(&self, now: &[CheckpointRepo]) -> bool {
        self.run.kept.is_some()
            && self.run.repos.iter().all(|r| {
                match now.iter().find(|c| is_at(&self.run, r, &c.folder)) {
                    Some(c) if r.kept => r.kept_print == Some(kept_print(&c.diff_start)),
                    Some(c) => c.diff_start.trim().is_empty(),
                    None => true,
                }
            })
    }

    /// The end of a message that keeps its changes: no push, no PR, in no
    /// repository. The next message, or [`open_pr`], goes on from the saved
    /// changes. `now`: what is in the work folder; a repository that is not
    /// there stays as it was.
    async fn keep(&mut self, now: &[CheckpointRepo]) -> Result<(), String> {
        let same = self.only_kept(now);
        let saved = self.save_changes(now).await?;
        self.commit(None, saved, None).await?;
        let (mut set, mut prs, mut any) = (Vec::new(), Vec::new(), false);
        for r in &self.run.repos {
            // Against the start: what the branch on the host does not have.
            let kept = match now.iter().find(|c| is_at(&self.run, r, &c.folder)) {
                Some(c) => !c.diff_start.trim().is_empty(),
                None => r.kept,
            };
            any |= kept;
            if kept && let Some(pr) = r.open_pr() {
                prs.push(match self.run.repos.len() {
                    1 => format!("PR #{}", pr.number),
                    _ => format!("PR #{} in {}", pr.number, r.name),
                });
            }
            let print = match now.iter().find(|c| is_at(&self.run, r, &c.folder)) {
                Some(c) if kept => Some(kept_print(&c.diff_start)),
                Some(_) => None,
                None => r.kept_print.clone(),
            };
            if kept != r.kept || print != r.kept_print {
                set.push(
                    json!({"host": r.host, "name": r.name, "kept": kept, "kept_print": print}),
                );
            }
        }
        let mut patch = json!({"kept": null});
        if !set.is_empty() {
            patch["repos"] = json!({"set": set});
        }
        if !any {
            if self.run.kept.is_some() || !set.is_empty() {
                self.commit(None, patch, None).await?;
            }
            return Ok(());
        }
        // A message that changed nothing keeps them for the earlier reason.
        let reason = match &self.run.end_choice {
            Some(c) => c.reason.clone(),
            None if same => self.run.kept.as_ref().and_then(|k| k.reason.clone()),
            None => None,
        };
        patch["kept"] = json!(KeptChanges {
            reason: reason.clone()
        });
        let title = match prs.is_empty() {
            true => "Kept the changes: no push, no PR".into(),
            false => format!("Kept the changes: no push to {}", prs.join(", ")),
        };
        self.commit(Some((StepKind::Note, title, reason)), patch, None)
            .await
    }

    /// The end of a message that ships: no change waits any more, except in
    /// the repositories `stay` (by key), whose changes no push took. In one
    /// commit with `effects`.
    async fn settle(
        &mut self,
        effects: Vec<crate::model::NewEffect>,
        stay: &[String],
    ) -> Result<(), String> {
        let kept = || self.run.repos.iter().filter(|r| r.kept);
        let set: Vec<Value> = kept()
            .filter(|r| !stay.contains(&r.key()))
            .map(|r| json!({"host": r.host, "name": r.name, "kept": false}))
            .collect();
        let mut patch = json!({});
        if self.run.kept.is_some() && set.len() == kept().count() {
            patch["kept"] = Value::Null;
        }
        if !set.is_empty() {
            patch["repos"] = json!({"set": set});
        }
        if effects.is_empty() && patch == json!({}) {
            return Ok(());
        }
        self.commit_with(None, patch, None, effects).await
    }

    /// The commit message of the run's changes: the thread's title.
    async fn commit_message(&self) -> Result<String, String> {
        let thread = self
            .app()
            .spaces
            .get::<Thread>(&self.space, &self.run.thread)
            .await
            .map_err(|e| e.to_string())?;
        let title = thread
            .map(|t| t.title)
            .unwrap_or_else(|| "Changes from Ether".into());
        Ok(format!(
            "{title}\n\nRun {} by {} in Ether.",
            self.run.id, self.run.worker
        ))
    }

    /// Ship through the runner: it commits and pushes the run branch of each
    /// repository through the Git route; then the same PR effects as a
    /// node-side push. A push that fails does not take the others back: they
    /// get their PRs, and then the run fails with the names of the ones that
    /// were not pushed. Their work is in the checkpoint, so a retry pushes it.
    async fn ship_remote(&mut self, gits: &[RepoGit], r: &mut Remote) -> Result<(), String> {
        let now = r.changes();
        let saved = self.save_changes(&now).await?;
        self.commit(None, saved, None).await?;
        let changed: Vec<String> = match now.is_empty() && self.run.ship_only {
            // With no turn there is no checkpoint: the changes are the saved
            // ones.
            true => self
                .diff
                .iter()
                .filter(|e| !e["text"].as_str().unwrap_or_default().trim().is_empty())
                .map(diff_key)
                .collect(),
            false => now
                .iter()
                .filter(|c| !c.diff_base.trim().is_empty())
                .filter_map(|c| repo_in(&self.run, &c.folder).map(RunRepo::key))
                .collect(),
        };
        if changed.is_empty() && !self.run.repos.iter().any(|r| r.pr.is_some()) {
            let stay: Vec<String> = self
                .run
                .repos
                .iter()
                .filter(|r| {
                    !self.run.ship_only && !now.iter().any(|c| is_at(&self.run, r, &c.folder))
                })
                .map(RunRepo::key)
                .collect();
            return self.settle(Vec::new(), &stay).await;
        }
        let several = self.run.repos.len() > 1;
        let msg = self.commit_message().await?;
        let mut failed: Vec<(String, String)> = Vec::new();
        let mut kept_out = Vec::new();
        let mut done = Vec::new();
        // The kept changes that no push takes now stay kept.
        let mut stay: Vec<String> = self.run.repos.iter().map(RunRepo::key).collect();
        for s in r.ship(&msg).await? {
            let Some(repo) = repo_in(&self.run, &s.folder).cloned() else {
                continue;
            };
            kept_out.extend(s.kept_out.iter().map(|f| match several {
                true => format!("{}/{f}", repo.folder),
                false => f.clone(),
            }));
            if let Some(e) = s.error {
                failed.push((repo.name, e));
                continue;
            }
            stay.retain(|k| *k != repo.key());
            // One with no change gets nothing.
            if !changed.contains(&repo.key()) && repo.pr.is_none() {
                continue;
            }
            let Some(git) = gits.iter().find(|g| g.repo.key() == repo.key()) else {
                continue;
            };
            match s.head.filter(|h| !h.is_empty()) {
                Some(head) => done.push(Pushed {
                    git,
                    head,
                    pushed: s.pushed,
                    commits: s.commits,
                }),
                None => {
                    stay.push(repo.key());
                    failed.push((repo.name, "the runner shipped no commit".into()));
                }
            }
        }
        if self.run.ship_only {
            // Asked for its PR, and Ether could not reach it.
            for r in self.run.repos.iter().filter(|r| r.kept) {
                if stay.contains(&r.key()) && !failed.iter().any(|(n, _)| *n == r.name) {
                    failed.push((r.name.clone(), "Ether could not clone it".into()));
                }
            }
        }
        if !kept_out.is_empty() {
            self.commit(
                Some((
                    StepKind::Note,
                    "Kept secret files out of the commit".into(),
                    Some(kept_out.join("\n")),
                )),
                json!({}),
                None,
            )
            .await?;
        }
        self.shipped(done, &stay).await?;
        if failed.is_empty() {
            return Ok(());
        }
        if !several {
            return Err(failed.remove(0).1);
        }
        for (name, why) in &failed {
            let step = (
                StepKind::Error,
                format!("Could not push to {name}"),
                Some(why.clone()),
            );
            self.commit(Some(step), json!({}), None).await?;
        }
        Err(format!("the push failed:\n{}", lines(&failed)))
    }

    /// After the pushes: a push step for each repository, and its PR (opened
    /// or commented on) through the outbox. `stay`: see [`Job::settle`].
    async fn shipped(&mut self, done: Vec<Pushed<'_>>, stay: &[String]) -> Result<(), String> {
        let thread = self
            .app()
            .spaces
            .get::<Thread>(&self.space, &self.run.thread)
            .await
            .map_err(|e| e.to_string())?;
        let title = thread
            .as_ref()
            .map(|t| t.title.clone())
            .unwrap_or_else(|| "Changes from Ether".into());
        let team = self
            .app()
            .deployment()
            .await
            .ok()
            .flatten()
            .map(|d| d.team_space);
        let now = now_ms();
        let space = self.space.clone();
        let several = self.run.repos.len() > 1;
        // The PRs are outside effects: the leader of the space opens each (or
        // finds the one that an earlier try opened). They go into the outbox
        // in one commit after the last push: the first PR that opens must
        // know of the others. A stop before that commit loses nothing: the
        // next try finds the branches pushed and comes here again.
        let mut open = Vec::new();
        for Pushed {
            git,
            head,
            pushed,
            commits,
        } in done
        {
            let (host, repo) = (git.repo.host, git.repo.name.clone());
            let branch = git.repo.branch.clone().unwrap_or_default();
            let of = |what: String, to: &str| match several {
                true => format!("{what} {to} {repo}"),
                false => what,
            };
            let pr_open = self
                .run
                .repos
                .iter()
                .find(|r| r.key() == git.repo.key())
                .and_then(|r| r.open_pr().cloned());
            let mut effects = Vec::new();
            match &pr_open {
                Some(pr) if pushed => {
                    let c = crate::outbox::AddComment {
                        host,
                        acts_as: self.run.acts_as.clone(),
                        repo: repo.clone(),
                        on: crate::outbox::CommentOn::Pr { number: pr.number },
                        body: format!(
                            "{} pushed `{}` to this PR (run `{}`).",
                            self.run.worker,
                            head.chars().take(12).collect::<String>(),
                            self.run.id
                        ),
                    };
                    effects.push(crate::outbox::comment(
                        &c,
                        &space,
                        format!("pr:{repo}:{branch}"),
                        &head,
                        now,
                    ));
                }
                Some(_) => {}
                None => {
                    let body = format!(
                        "{title}\n\n---\nOpened by {} in Ether (run `{}`).",
                        self.run.worker, self.run.id
                    );
                    let p = crate::outbox::OpenPr {
                        host,
                        acts_as: self.run.acts_as.clone(),
                        repo: repo.clone(),
                        branch: branch.clone(),
                        base: git.repo.base.clone().unwrap_or_else(|| "main".into()),
                        title: title.clone(),
                        body,
                        run: self.run.id.clone(),
                        thread: self.run.thread.clone(),
                        worker: self.run.worker.clone(),
                        project: self.run.project.clone(),
                        agent: agent_of(&self.run),
                        person: thread.as_ref().and_then(Thread::person),
                        team: team.clone(),
                        work_item: thread.as_ref().and_then(|t| t.work_item.clone()),
                        source: thread.as_ref().and_then(|t| t.source.clone()),
                    };
                    open.push(crate::outbox::open_pr(&p, &space, now));
                }
            }
            if pushed {
                let step = (
                    StepKind::Push,
                    of(format!("Pushed {branch}"), "to"),
                    Some(head.clone()),
                );
                let mut now = json!({"kept": false, "unpushed": false});
                if let Some(n) = commits {
                    now["commits"] = json!(n);
                }
                let patch = one_repo(host, &repo, now);
                self.commit_with(Some(step), patch, None, effects).await?;
            }
            // With several repositories, only the ones that got something.
            if let Some(mut pr) = pr_open
                && (pushed || !several || pr.head.as_ref() != Some(&head))
            {
                pr.head = Some(head);
                pr.outside_push = false;
                let step = (
                    StepKind::Pr,
                    of(format!("Updated PR #{}", pr.number), "in"),
                    Some(pr.url.clone()),
                );
                self.commit(Some(step), one_repo(host, &repo, json!({"pr": pr})), None)
                    .await?;
                self.thread_patch(one_pr(&pr)).await;
            }
        }
        self.settle(open, stay).await?;
        self.app().outbox.kick.notify_one();
        Ok(())
    }

    async fn finish(&mut self, res: Result<End, String>) {
        let app = self.r.app.clone();
        let _ = std::fs::remove_dir_all(&self.work);
        self.r.idle_runs.end(&self.run.id);
        if !matches!(res, Ok(End::Done))
            && let Some(idle) = self.idle.take()
        {
            self.end_idle(idle, "its run did not end well").await;
        }
        match res {
            Ok(End::Parked) => {
                // Free the lease and the slot; `place` takes the run again
                // once the answer (or a Stop) is in.
                let activity = self.waiting_activity();
                let _ = self
                    .commit(
                        None,
                        json!({"lease_until": 0, "parked": true, "activity": activity}),
                        None,
                    )
                    .await;
                if let Err(e) = stop_parked(self.app(), &self.space, &self.run.id).await {
                    self.app().spaces.log_failed("stop of a parked run", &e);
                }
            }
            Ok(End::Fenced) => {
                eprintln!(
                    "run {}: another node took it; this node stopped its sandbox",
                    self.run.id
                );
            }
            Ok(End::Handover) => {
                // Free the lease: another node takes the run at once, in the
                // state that it was in.
                let _ = self
                    .commit(
                        None,
                        json!({"lease_until": 0, "activity": self.r.app.words(
                            "Moving to another node", "Moving to another gateway")}),
                        None,
                    )
                    .await;
                // A released sandbox: its runner dials the stable name now,
                // and the next gateway adopts it with no wait for the lease.
                if let Some(conn) = self.moving.take() {
                    conn.moved(0);
                }
            }
            Ok(End::Done) => {
                let done = json!({"state": RunState::Done, "activity": null, "question": null});
                let kept = match self.idle.take() {
                    Some(idle) => self.done_and_idle(idle, done.clone()).await,
                    None => false,
                };
                if !kept {
                    let more = self.at_the_end(Vec::new()).await;
                    let _ = self.commit_and(None, done, None, Vec::new(), more).await;
                }
                self.stop_helpers().await;
                // The tick does it if this fails.
                if let Err(e) = read_late(&app, &self.space, &self.run.id).await {
                    eprintln!("run {}: a late message: {e}", self.run.id);
                }
            }
            Ok(End::Stopped) => {
                let mut patch = self.end_start(StartState::Stopped);
                patch["state"] = json!(RunState::Stopped);
                patch["activity"] = Value::Null;
                patch["waits_on"] = Value::Null;
                let _ = self
                    .commit(Some((StepKind::Note, "Stopped".into(), None)), patch, None)
                    .await;
                self.thread_patch(json!({"state": ThreadState::Idle, "updated": now_ms()}))
                    .await;
                self.stop_helpers().await;
            }
            Err(e) => {
                eprintln!("run {}: {e}", self.run.id);
                // The same words, whoever found it; and no try can end it.
                let empty = crate::failure::is_empty_repo(&e);
                let e = match self.run.repos.as_slice() {
                    [r] if empty => crate::failure::empty_repo(&r.name),
                    _ => e,
                };
                let failure = self.failure(&e);
                let mut patch = self.end_start(StartState::Failed);
                patch["tries"] = self.tried(&e);
                if self.run.retries == 0 && !self.no_retry && !empty {
                    merge(
                        &mut patch,
                        &json!({"state": RunState::Queued, "retries": 1, "holder": "",
                        "lease_until": 0, "activity": "Retrying"}),
                    );
                    // Rule: retry a failed step one time by itself.
                    let _ = self
                        .commit(
                            Some((
                                StepKind::Error,
                                "Failed, retrying once".into(),
                                Some(e.clone()),
                            )),
                            patch,
                            None,
                        )
                        .await;
                    return;
                }
                merge(
                    &mut patch,
                    &json!({"state": RunState::Failed, "error": e, "activity": null,
                        "failure": failure, "waits_on": null}),
                );
                let _ = self
                    .commit(
                        Some((StepKind::Error, "Failed".into(), Some(e.clone()))),
                        patch,
                        None,
                    )
                    .await;
                self.thread_patch(json!({"state": ThreadState::Failed, "updated": now_ms()}))
                    .await;
                self.stop_helpers().await;
                // Its parent hears it, not a person.
                if self.run.helper.is_some() {
                    return;
                }
                let thread = app
                    .spaces
                    .get::<Thread>(&self.space, &self.run.thread)
                    .await
                    .ok()
                    .flatten();
                let steps = match self.run.step {
                    1 => "1 step".to_string(),
                    n => format!("{n} steps"),
                };
                let prs: Vec<String> = self
                    .run
                    .repos
                    .iter()
                    .filter_map(|r| r.pr.as_ref())
                    .map(|p| format!("#{}", p.number))
                    .collect();
                let safe = match prs.as_slice() {
                    [] => format!("Saved: {steps}. No PR yet."),
                    [p] => format!("Saved: {steps}. The PR {p} is safe."),
                    l => format!("Saved: {steps}. The PRs {} are safe.", l.join(", ")),
                };
                let item = InboxItem {
                    effect: None,
                    about: None,
                    asker: None,
                    pushed: None,
                    id: key_id("ib", &[&self.run.id, "failed", &self.run.step.to_string()]),
                    space: self.space.clone(),
                    kind: InboxKind::Failed,
                    project: self.run.project.clone(),
                    thread: Some(self.run.thread.clone()),
                    run: Some(self.run.id.clone()),
                    agent: agent_of(&self.run),
                    person: thread.as_ref().and_then(Thread::person),
                    title: format!(
                        "{} stopped: {}",
                        self.run.worker,
                        thread.map(|t| t.title).unwrap_or_default()
                    ),
                    body: format!("{e}\n\n{safe}"),
                    options: failure.options(),
                    answer: None,
                    resolved: None,
                    snoozed_until: None,
                    created: now_ms(),
                };
                let _ = app.inbox(item).await;
            }
        }
    }
}

/// A second question or wait while one is open.
const ONE_WAIT: &str = "one question or wait at a time: this message has another one open, so call it again after that";

/// The start of the run's sandbox, and why the run failed.
impl Job {
    /// The commands of the write that ends the run well: `cmds`, the state of
    /// the thread, and then the notice for the person who started it. The next
    /// run can come right after this write, so nothing of the thread follows.
    async fn at_the_end(&self, mut cmds: Vec<Cmd>) -> Vec<Cmd> {
        let id = &self.run.thread;
        let thread = self.app().spaces.get::<Thread>(&self.space, id).await;
        if let Ok(Some(t)) = thread
            && t.run.as_ref() == Some(&self.run.id)
        {
            let done = json!({"state": ThreadState::Done, "updated": now_ms()});
            cmds.push(crate::model::patch_cmd::<Thread>(id, done));
        }
        let n = crate::notice::Notice::of_run(&self.run, now_ms());
        cmds.extend(n.as_ref().map(crate::model::put_cmd));
        cmds
    }

    /// The run ended: its helpers too. What this does not reach, the tick
    /// does (see [`crate::helpers::tick`]).
    async fn stop_helpers(&self) {
        if let Err(e) = crate::helpers::parent_ended(self.app(), &self.run).await {
            eprintln!("[{}] its helpers still work: {e}", self.run.id);
        }
    }

    /// What the project sets for this run's sandbox.
    fn sandbox_settings(&mut self, project: Option<&Project>) {
        let own = project.map(|p| p.sandbox.clone()).unwrap_or_default();
        self.size = own.size(self.run.more_room.as_ref(), &self.limits);
        self.docker = own.docker_size(&self.limits);
        self.setup = own.setup.clone().map(|command| StageSetup {
            command,
            limit_ms: own.setup_limit_ms(&self.limits),
        });
    }

    /// A new sandbox: its start begins with nothing. With no turn to come,
    /// the run has none.
    fn begin_start(&mut self) {
        self.run.start = (!self.run.ship_only).then(|| Start::new(self.run.step + 1));
    }

    /// Whether the agent waits for the sandbox.
    fn starting(&self) -> bool {
        self.run.start.as_ref().is_some_and(|s| s.ready.is_none())
    }

    /// The patch with the run's start.
    fn start_patch(&self) -> Value {
        match &self.run.start {
            Some(s) => json!({"start": s}),
            None => json!({}),
        }
    }

    fn start_step(
        &mut self,
        what: StartWhat,
        state: StartState,
        title: &str,
        detail: Option<String>,
    ) -> Value {
        if let Some(s) = &mut self.run.start {
            s.set(what, state, title, detail, now_ms());
        }
        self.start_patch()
    }

    /// The sandbox is made; its runner dials now.
    fn created(&mut self) -> Value {
        self.start_step(
            StartWhat::Create,
            StartState::Done,
            "Created the sandbox",
            None,
        );
        self.start_step(
            StartWhat::Connect,
            StartState::Running,
            "Waiting for the sandbox to connect",
            None,
        )
    }

    /// A reattached run whose sandbox was still starting.
    fn start_there(&mut self) -> Value {
        let now = now_ms();
        let Some(s) = self.run.start.as_mut().filter(|s| s.ready.is_none()) else {
            return json!({});
        };
        let first = |s: &&mut crate::start_steps::StartStep| {
            matches!(
                s.what,
                StartWhat::Create | StartWhat::Connect | StartWhat::Wake
            ) && s.state == StartState::Running
        };
        for x in s.steps.iter_mut().filter(first) {
            x.state = StartState::Done;
            x.ended = Some(now.max(x.started));
        }
        self.start_patch()
    }

    /// The agent begins: the patch, if it had not begun.
    fn start_ready(&mut self) -> Option<Value> {
        let s = self.run.start.as_mut()?;
        s.ready(now_ms()).then(|| self.start_patch())
    }

    fn end_start(&mut self, state: StartState) -> Value {
        match self.run.start.as_mut() {
            Some(s) if s.ready.is_none() => s.end(state, now_ms()),
            _ => return json!({}),
        }
        self.start_patch()
    }

    fn failure(&mut self, error: &str) -> Failure {
        Failure::of(
            error,
            self.during.take(),
            self.r.sandbox,
            &self.size,
            &self.limits,
        )
    }

    /// The tries of the run, with this one.
    fn tried(&self, error: &str) -> Value {
        let mut l = self.run.tries.clone();
        l.push(FailedTry {
            node: self.app().node_name.clone(),
            error: error.into(),
            step: self.run.step,
            at: now_ms(),
        });
        json!(l)
    }
}

/// The line in the thread when another node goes on with a run: its node
/// went away, or gave it over. None for each other start.
fn moved_text(run: &Run, node: &str, company: bool) -> Option<String> {
    if run.state != RunState::Running
        || run.parked
        || run.holder_name.is_empty()
        || run.holder_name == node
    {
        return None;
    }
    let gave = run.lease_until == 0;
    let from = match run.step {
        0 => "from the start".to_string(),
        n => format!("from step {n}"),
    };
    Some(match (company, gave) {
        (true, _) => format!("Ether moved this run to another gateway. It continues {from}."),
        (false, true) => format!(
            "{} gave this run to {node}. It continues {from}.",
            run.holder_name
        ),
        (false, false) => format!(
            "{} went offline. {node} continues this run {from}.",
            run.holder_name
        ),
    })
}

/// A command in a sentence: its first line, not too long.
fn short_command(c: &str) -> String {
    let line = c.trim().lines().next().unwrap_or_default();
    match line.chars().count() > 80 {
        true => line.chars().take(79).chain(['…']).collect(),
        false => line.into(),
    }
}

/// What the agent hears about the end of its message, in a run with a
/// repository. It is part of the system prompt, so it depends on the
/// project's setting only: the same text for each message of a thread.
fn end_rules(when_done: WhenDone) -> &'static str {
    match when_done {
        WhenDone::OpenPr => {
            "- Do not commit or push yourself. When your message ends, Ether commits your changes, pushes the branch and opens the PR (or updates the open one), one for each repository that you changed.\n\
             - If the person does not want a push or a PR now, call keep_changes. Ether then pushes nothing for this message, and the changes stay in the thread. It counts for one message: call it again in the next one while the person still wants no push. The last call of keep_changes or open_pr counts.\n\
             - If an earlier message kept changes, a message in which you change no file does not push them. If the person asks for the push or the PR then, call open_pr.\n\
             - Never say that nothing is pushed if you changed a file and did not call keep_changes.\n"
        }
        WhenDone::Keep => {
            "- Do not commit or push yourself. In this project Ether keeps your changes in the thread when your message ends: it pushes nothing and opens no PR. The person can open the PR from the thread.\n\
             - If the person asks for a push or a PR, call open_pr. When your message ends, Ether then commits the changes, pushes the branch and opens the PR (or updates the open one), one for each repository that you changed. It counts for one message. The last call of keep_changes or open_pr counts.\n\
             - Never say that a PR is opened or updated if you did not call open_pr, or if the message is not from Ether about its PR.\n"
        }
    }
}

/// What a tool call says about the end of the message (`remote::end_tools`).
fn end_choice(tool: &str, args: &Value) -> Option<EndChoice> {
    let what = match tool {
        "keep_changes" => WhenDone::Keep,
        "open_pr" => WhenDone::OpenPr,
        _ => return None,
    };
    let reason = args["reason"]
        .as_str()
        .map(|r| r.trim().chars().take(500).collect::<String>())
        .filter(|r| !r.is_empty());
    Some(EndChoice { what, reason })
}

/// Puts kept changes on a branch that moved on, in the node's clone (as
/// `putBack` in runner/src/workspace.ts). The answer is what the agent must
/// know: conflicts, or a patch that Git could not merge. With no turn after
/// it (`ship_only`) both are errors.
async fn merge_kept(
    ws: &Path,
    folder: &str,
    patch: &str,
    text: &str,
    ship_only: bool,
) -> Result<Option<String>, String> {
    let args = ["apply", "--3way", "--whitespace=nowarn", patch];
    if git(ws, &args).await.is_ok() {
        return Ok(None);
    }
    if ship_only {
        return Err("the branch has moved on, and the kept changes do not fit on it: send a message, so that the agent brings them together".into());
    }
    let open = git(ws, &["diff", "--name-only", "--diff-filter=U"]).await?;
    let open: Vec<String> = open.lines().map(|f| format!("{folder}/{f}")).collect();
    if !open.is_empty() {
        return Ok(Some(format!(
            "(From Ether) The branch has moved on since your last changes. Ether merged them, with conflicts to solve (look for <<<<<<<) in: {}",
            open.join(", ")
        )));
    }
    let to = ".git/kept-changes.patch";
    std::fs::write(ws.join(to), text).map_err(|e| e.to_string())?;
    Ok(Some(format!(
        "(From Ether) The branch has moved on since your last changes, and Git could not put them back. They are not in the work folder: they are the patch {folder}/{to}. Bring them back first."
    )))
}

/// Whom and what a sandbox works for, in its fingerprint.
fn print_for(run: &Run, person: &str, agent: Option<&Agent>, project: Option<&Project>) -> Value {
    json!({
        "space": run.space,
        "thread": run.thread,
        "person": person,
        "acts_as": run.acts_as,
        "agent_id": agent.map(|a| &a.agent_id),
        "project": project.map(|p| json!({
            "id": p.id, "repos": p.repos,
            "acts_as": p.acts_as, "git": p.git, "needs": p.needs,
        })),
        // Each in its own folder.
        "repos": run.repos.iter().map(|r| json!([r.host, r.name, r.folder])).collect::<Vec<_>>(),
    })
}

/// Whether an answer for `folder` is of the repository `r`.
fn is_at(run: &Run, r: &RunRepo, folder: &str) -> bool {
    repo_in(run, folder).is_some_and(|x| x.key() == r.key())
}

/// The repository of the run in `folder`. The empty folder is that of a
/// runner which took its stage from an older version: the only one.
fn repo_in<'a>(run: &'a Run, folder: &str) -> Option<&'a RunRepo> {
    match folder.is_empty() {
        true => run.repos.first(),
        false => run.repos.iter().find(|r| r.folder == folder),
    }
}

/// What the agent hears of the repositories of its task.
fn repos_text(repos: &[RunRepo]) -> String {
    let mut s = match repos.len() {
        0 => return String::new(),
        1 => String::from("The repository of the task is in its own folder there:\n"),
        _ => String::from("The repositories of the task are there, each in its own folder:\n"),
    };
    for r in repos {
        let host = match r.host {
            GitHost::Github => "GitHub",
            GitHost::AzureDevops => "Azure DevOps",
        };
        let base = match &r.base {
            Some(b) => format!(", base branch {b}"),
            None => String::new(),
        };
        s.push_str(&format!(
            "- /work/{}: {} on {host}{base}\n",
            r.folder, r.name
        ));
    }
    s.push_str(
        "Before you work in a repository, read its AGENTS.md or CLAUDE.md, if it has one. \
         Run the commands for a repository in its folder, Git too: /work itself is not a \
         Git repository.\n",
    );
    s
}

/// A list of repositories with what went wrong in each.
fn lines(l: &[(String, String)]) -> String {
    l.iter()
        .map(|(name, why)| format!("- {name}: {why}"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// The egress policy of a sandbox, in its fingerprint: all but the key,
/// which each run has its own of.
fn print_egress(e: &crate::remote::SandboxEgress) -> Value {
    json!([
        e.ruled,
        e.bypass,
        e.github,
        format!("{:?}", e.trust),
        format!("{:?}", e.rewrite_to)
    ])
}

/// Returns once the person asked run `id` to stop.
async fn stop_wanted(app: &App, space: &str, id: &str) {
    loop {
        tokio::time::sleep(Duration::from_secs(1)).await;
        if let Ok(Some(r)) = app.spaces.get::<Run>(space, id).await
            && r.stop_requested
        {
            return;
        }
    }
}

async fn title_of_run(app: &App, space: &str, thread: &str) -> String {
    app.spaces
        .get::<Thread>(space, thread)
        .await
        .ok()
        .flatten()
        .map(|t| t.title)
        .unwrap_or_else(|| "task".into())
}

/// The agent that a run acts as, if any.
fn agent_of(run: &Run) -> Option<String> {
    match &run.acts_as {
        ActsAs::Agent { agent } => Some(agent.clone()),
        ActsAs::Owner { .. } => None,
    }
}

/// The warning at 80% of the budget. What comes at 100% is a problem that
/// closes by itself: see [`crate::problems`].
fn budget_item(a: &Agent, run: &Run, month: &str) -> InboxItem {
    InboxItem {
        effect: None,
        about: None,
        asker: None,
        pushed: None,
        id: key_id(
            "ib",
            &[&a.id, "budget", "80", month, &a.budget_cents.to_string()],
        ),
        space: a.space.clone(),
        kind: InboxKind::Budget,
        project: run.project.clone(),
        // A helper talks with nobody: the thread that it works for.
        thread: Some(run.helper.as_ref().unwrap_or(&run.thread).clone()),
        run: run.helper.is_none().then(|| run.id.clone()),
        agent: Some(a.id.clone()),
        person: None,
        title: format!("{} used 80% of its budget", a.name),
        body: format!(
            "{:.2} of {:.2} this month.",
            a.spent_cents as f64 / 100.0,
            a.budget_cents as f64 / 100.0
        ),
        options: Vec::new(),
        answer: None,
        resolved: None,
        snoozed_until: None,
        created: now_ms(),
    }
}

fn floor(s: &str, mut i: usize) -> usize {
    while !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

fn plan_of(text: &str) -> Vec<PlanItem> {
    text.lines()
        .filter_map(|l| {
            let t = l.trim_start();
            let (state, rest) = if let Some(r) = t.strip_prefix("- [ ] ") {
                ("todo", r)
            } else {
                let r = t
                    .strip_prefix("- [x] ")
                    .or_else(|| t.strip_prefix("- [X] "))?;
                ("done", r)
            };
            Some(PlanItem {
                text: rest.trim().into(),
                state: state.into(),
            })
        })
        .collect::<Vec<_>>()
        .into_iter()
        .scan(false, |doing, mut p| {
            if p.state == "todo" && !*doing {
                p.state = "doing".into();
                *doing = true;
            }
            Some(p)
        })
        .collect()
}

pub(crate) fn tool_title(name: &Value, args: &Value, done: bool) -> String {
    if let Some(t) = crate::tools::title(name.as_str().unwrap_or_default(), args, done) {
        return t;
    }
    let path = args["path"].as_str().unwrap_or_default();
    match name.as_str().unwrap_or_default() {
        "write" => format!("{} {path}", if done { "Wrote" } else { "Writing" }),
        "edit" => format!("{} {path}", if done { "Edited" } else { "Editing" }),
        "read" => format!("{} {path}", if done { "Read" } else { "Reading" }),
        "keep_changes" => format!(
            "{} the changes in the thread",
            if done { "Will keep" } else { "Keeping" }
        ),
        "open_pr" => format!("{} the PR", if done { "Will open" } else { "Opening" }),
        "bash" => {
            let c = args["command"].as_str().unwrap_or_default();
            let c: String = c.chars().take(80).collect();
            format!("{} `{c}`", if done { "Ran" } else { "Running" })
        }
        "grep" | "find" | "ls" => format!(
            "Searched {}",
            args["pattern"]
                .as_str()
                .or(args["path"].as_str())
                .unwrap_or("")
        ),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a_run(state: RunState) -> Run {
        serde_json::from_value(json!({
            "id": "run-1", "space": "default", "thread": "th-1",
            "acts_as": {"kind": "owner", "person": "p-1"},
            "worker": "Rook", "backend": "be-1", "model": "m", "state": state,
            "step": 0, "plan": [], "holder": "", "holder_name": "",
            "lease_epoch": 1, "lease_until": 0, "spent_cents": 0, "tokens": 0,
            "started": 1, "updated": 1
        }))
        .expect("a run")
    }

    fn pr(repo: &str, state: &str) -> PrRef {
        serde_json::from_value(json!({
            "host": "github", "repo": repo, "number": 1, "url": format!("https://h/{repo}/1"),
            "title": "T", "branch": "ether/x", "state": state, "checks": "none",
            "failed_checks": [], "review_comments": 0, "auto_fix": true
        }))
        .expect("a PR")
    }

    fn a_project(repos: &[&str]) -> Project {
        let repos: Vec<Value> = repos
            .iter()
            .map(|n| json!({"host": "github", "name": n, "default_branch": "main"}))
            .collect();
        serde_json::from_value(json!({
            "id": "p1", "space": "s1", "name": "Notes", "key": "NOT", "repos": repos,
            "acts_as": {"kind": "owner", "person": "ana"},
            "members": ["ana"], "next_item": 1, "created": 1
        }))
        .expect("a project")
    }

    /// Each repository goes on or starts again by its own PR; one that is new
    /// takes the branch name of the others.
    #[test]
    fn each_repository_goes_on_from_its_own_pr() {
        let thread: Thread = serde_json::from_value(json!({
            "id": "t1", "space": "s1", "project": "p1", "title": "T", "created_by": "ana",
            "worker": "Dev", "state": "done", "run": "r1", "work_item": null,
            "created": 1, "updated": 1
        }))
        .unwrap();
        let mut prev = a_run(RunState::Done);
        let old = |name: &str, state: &str| {
            let mut r = RunRepo::new(GitHost::Github, name, Some("main".into()));
            r.branch = Some("ether/x".into());
            r.pr = Some(pr(name, state));
            r.seen_comment = 5;
            r
        };
        prev.repos = vec![
            old("o/a", "open"),
            old("o/b", "merged"),
            old("o/gone", "open"),
        ];
        // Kept changes go on also when the PR before them is finished: on a
        // new branch, with no PR.
        let mut kept = old("o/k", "merged");
        kept.kept = true;
        prev.repos.push(kept);
        let p = a_project(&["o/a", "o/b", "o/c", "o/k"]);
        let (mut now, finished) = repos_of(Some(&p), &thread, Some(&prev));
        assert_eq!(finished, ["github:o/b"]);
        let k = now.pop().unwrap();
        assert!(k.kept && k.branch.is_none() && k.pr.is_none());
        assert!(now.iter().all(|r| !r.kept));
        let of: Vec<_> = now
            .iter()
            .map(|r| {
                (
                    r.name.as_str(),
                    r.branch.as_deref(),
                    r.pr.is_some(),
                    r.seen_comment,
                )
            })
            .collect();
        assert_eq!(
            of,
            [
                ("o/a", Some("ether/x"), true, 5),
                ("o/b", None, false, 0),
                ("o/c", Some("ether/x"), false, 0),
            ]
        );
        assert!(now.iter().all(|r| r.base.as_deref() == Some("main")));
    }

    #[test]
    fn a_work_item_is_done_when_all_its_prs_are() {
        let two = [pr("o/a", "open"), pr("o/b", "open")];
        assert_eq!(item_state(&two, &pr("o/a", "merged")), ItemState::Review);
        let two = [pr("o/a", "merged"), pr("o/b", "open")];
        assert_eq!(item_state(&two, &pr("o/b", "closed")), ItemState::Done);
        let two = [pr("o/a", "closed"), pr("o/b", "open")];
        assert_eq!(item_state(&two, &pr("o/b", "closed")), ItemState::Review);
        assert_eq!(item_state(&[], &pr("o/a", "merged")), ItemState::Done);
    }

    #[test]
    fn the_diff_of_an_older_run_is_that_of_its_repository() {
        let mut run = a_run(RunState::Done);
        run.repos = vec![RunRepo::new(GitHost::Github, "o/a", None)];
        let old = json!({"text": "d", "restore": "r", "start": "s"});
        let new = diff_repos(&old, &run);
        assert_eq!(new.len(), 1);
        assert_eq!(diff_key(&new[0]), "github:o/a");
        assert_eq!(
            (&new[0]["restore"], &new[0]["folder"]),
            (&json!("r"), &json!("a"))
        );
        assert_eq!(diff_repos(&json!({"repos": new}), &run), new);
        assert!(diff_repos(&Value::Null, &run).is_empty());
    }

    /// Any change of whom a sandbox works for, or with which project
    /// settings, changes its fingerprint.
    #[test]
    fn the_fingerprint_covers_identity_and_project_settings() {
        let run = || -> Run {
            serde_json::from_value(json!({
                "id": "r1", "space": "s1", "thread": "t1", "project": "p1",
                "acts_as": {"kind": "agent", "agent": "ag1"},
                "worker": "Dev", "backend": "b", "model": "m", "state": "queued",
                "step": 0, "plan": [], "holder": "", "holder_name": "", "lease_epoch": 0,
                "lease_until": 0, "repo": "o/r", "base": "main", "branch": null, "pr": null,
                "changes": null, "spent_cents": 0, "tokens": 0, "question": null,
                "error": null, "activity": null, "started": 1, "updated": 1
            }))
            .unwrap()
        };
        let project = || -> Project {
            serde_json::from_value(json!({
                "id": "p1", "space": "s1", "name": "Notes", "key": "NOT", "host": "github",
                "repo": "o/r", "default_branch": "main",
                "acts_as": {"kind": "agent", "agent": "ag1"},
                "members": ["ana"], "next_item": 1, "created": 1
            }))
            .unwrap()
        };
        let print =
            |r: &Run, who: &str, p: &Project| crate::kept::print(&print_for(r, who, None, Some(p)));
        let base = print(&run(), "ana", &project());
        // The next run of the thread: the same.
        let mut next = run();
        next.id = "r2".into();
        next.started = 2;
        next.repos[0].branch = Some("ether/x".into());
        assert_eq!(print(&next, "ana", &project()), base);

        assert_ne!(print(&run(), "bob", &project()), base);
        let owner = ActsAs::Owner {
            person: "ana".into(),
        };
        let runs: [fn(&mut Run); 4] = [
            |r| r.thread = "t2".into(),
            |r| r.space = "s2".into(),
            |r| r.repos[0].name = "o/other".into(),
            |r| {
                r.acts_as = ActsAs::Agent {
                    agent: "ag2".into(),
                }
            },
        ];
        for change in runs {
            let mut r = run();
            change(&mut r);
            assert_ne!(print(&r, "ana", &project()), base);
        }
        let mut r = run();
        r.acts_as = owner.clone();
        assert_ne!(print(&r, "ana", &project()), base);
        let projects: [fn(&mut Project); 6] = [
            |p| p.id = "p2".into(),
            |p| p.repos[0].name = "o/other".into(),
            |p| p.repos[0].default_branch = "dev".into(),
            |p| p.repos.push(p.repos[0].clone()),
            |p| {
                p.git = Some(crate::types::ProjectGit {
                    limits: None,
                    protected: vec!["release".into()],
                })
            },
            |p| p.needs.labels = vec!["gpu".into()],
        ];
        for change in projects {
            let mut p = project();
            change(&mut p);
            assert_ne!(print(&run(), "ana", &p), base);
        }
        let mut p = project();
        p.acts_as = owner;
        assert_ne!(print(&run(), "ana", &p), base);
    }

    #[test]
    fn the_fingerprint_covers_the_egress_policy_but_not_the_key() {
        let egress = || crate::remote::SandboxEgress {
            ruled: vec!["github.com".into()],
            bypass: Vec::new(),
            github: "on".into(),
            key: crate::sandbox::Secret::new(crate::egress_gw::new_key()),
            trust: crate::remote::Trust::Pem("ca".into()),
            rewrite_to: None,
        };
        let base = print_egress(&egress());
        assert_eq!(print_egress(&egress()), base, "each run has its own key");
        let mut e = egress();
        e.github = "off".into();
        assert_ne!(print_egress(&e), base);
        let mut e = egress();
        e.ruled.push("feed.example".into());
        assert_ne!(print_egress(&e), base);
        let mut e = egress();
        e.bypass.push("pinned.example".into());
        assert_ne!(print_egress(&e), base);
        let mut e = egress();
        e.trust = crate::remote::Trust::Pem("another ca".into());
        assert_ne!(print_egress(&e), base);
    }

    #[test]
    fn which_runs_a_node_may_take() {
        let now = 1_000;
        let mut q = a_run(RunState::Queued);
        assert!(claimable(&q, now));
        q.lease_until = now + 1;
        assert!(!claimable(&q, now), "taken; its first commit is on the way");
        q.lease_until = now - 1;
        assert!(
            claimable(&q, now),
            "its node stopped before the first commit"
        );
        let mut r = a_run(RunState::Running);
        r.lease_until = now + 1;
        assert!(!claimable(&r, now), "its node renews the lease");
        r.lease_until = now - 1;
        assert!(claimable(&r, now), "its node stopped");

        let mut w = a_run(RunState::NeedsInput);
        w.lease_until = now - 1;
        assert!(claimable(&w, now), "not parked: its node stopped");
        w.parked = true;
        assert!(!claimable(&w, now), "parked, no answer");
        w.answer = Some("yes".into());
        assert!(claimable(&w, now), "the answer is in");
        w.answer = None;
        w.stop_requested = true;
        assert!(claimable(&w, now), "a Stop is in");
        w.lease_until = now + 1;
        assert!(!claimable(&w, now), "a node holds it");
        for s in [
            RunState::Done,
            RunState::Failed,
            RunState::Stopped,
            RunState::Paused,
        ] {
            assert!(!claimable(&a_run(s), now));
        }
    }

    /// The idle window on the paused clock: a waiting run parks at the end
    /// of `sandbox_idle_ms` (10 min by default), or at once when `place`
    /// wants its slot for a queued run.
    #[tokio::test(start_paused = true)]
    async fn a_waiting_run_parks_after_the_idle_window() {
        let window = Duration::from_millis(crate::config::default_sandbox_idle_ms());
        assert_eq!(window, Duration::from_secs(600));
        let idle = Idle::default();
        idle.start("run-a");
        tokio::time::advance(Duration::from_secs(60)).await;
        idle.start("run-b");
        let since = |id: &str| idle.since.lock().unwrap()[id];
        tokio::time::advance(Duration::from_secs(530)).await;
        assert!(!park_due(since("run-a"), window, idle.asked("run-a")));
        tokio::time::advance(Duration::from_secs(10)).await;
        assert!(park_due(since("run-a"), window, false), "10 min for run-a");
        assert!(!park_due(since("run-b"), window, false));

        // Out of slots: the oldest waiting run parks first, one at a time.
        assert!(idle.park_oldest());
        assert!(idle.asked("run-a") && !idle.asked("run-b"));
        assert!(!idle.park_oldest(), "one park at a time");
        idle.end("run-a");
        assert!(idle.park_oldest());
        assert!(idle.asked("run-b"));
        assert!(park_due(since("run-b"), window, idle.asked("run-b")));
        idle.end("run-b");
        assert!(!idle.any());
        assert!(!idle.park_oldest(), "nothing to park");
    }

    /// A partial clone broke the first real run on GitHub: the checkout
    /// fetched the files without the token and git asked for a username.
    #[test]
    fn the_workspace_is_a_full_clone_with_the_token() {
        let args = clone_args("http.extraheader=AUTHORIZATION: x", "https://h/r.git", "r");
        assert!(!args.iter().any(|a| a.starts_with("--filter")), "{args:?}");
        assert_eq!(&args[..2], &["-c", "http.extraheader=AUTHORIZATION: x"]);
        assert!(args.contains(&"https://h/r.git"));
    }

    #[test]
    fn month_of_known_dates() {
        assert_eq!(month_of(0), "1970-01");
        assert_eq!(month_of(1_798_675_200_000), "2026-12");
        assert_eq!(month_of(1_709_164_800_000), "2024-02");
    }

    #[test]
    fn plan_marks_the_first_open_item_as_doing() {
        let p = plan_of("Plan:\n- [x] read\n- [ ] edit\n- [ ] test\n");
        let states: Vec<_> = p.iter().map(|x| x.state.as_str()).collect();
        assert_eq!(states, ["done", "doing", "todo"]);
    }

    #[test]
    fn titles_and_slugs() {
        assert_eq!(
            title_of("\n  Retry failed payouts\nmore"),
            "Retry failed payouts"
        );
        assert_eq!(
            slug("Retry failed payouts, please!"),
            "retry-failed-payouts-please"
        );
    }

    fn msg(author: AuthorKind, body: &str, created: u64) -> Message {
        Message {
            id: format!("m{created}"),
            thread: "th-1".into(),
            author,
            author_id: "p-1".into(),
            author_name: "P".into(),
            body: body.into(),
            from: None,
            client_id: None,
            created,
            tools: Vec::new(),
        }
    }

    /// The print of a change is that of its lines, not of where it is.
    #[test]
    fn a_kept_print_is_of_the_change_itself() {
        let at = |blob: &str, line: u32, text: &str| {
            kept_print(&format!(
                "diff --git a/x b/x\nindex {blob}..2 100644\n--- a/x\n+++ b/x\n@@ -{line} +{line} @@\n-a\n+{text}\n"
            ))
        };
        assert_eq!(at("1", 3, "b"), at("7", 9, "b"));
        assert_ne!(at("1", 3, "b"), at("1", 3, "c"));
    }

    /// The stdio path's tools are the ones of the runner path, in words too:
    /// the agent hears the same on both.
    #[test]
    fn the_tools_for_the_end_of_a_message_are_the_same_on_both_paths() {
        let ts = crate::harness::END_EXTENSION;
        for t in crate::remote::end_tools() {
            assert!(ts.contains(&format!("name: \"{}\"", t.name)), "{}", t.name);
            assert!(ts.contains(&t.description), "{}", t.description);
            assert!(end_choice(&t.name, &json!({})).is_some());
        }
        assert!(ts.contains(crate::remote::KEEP_ANSWER));
        assert!(ts.contains(crate::remote::OPEN_PR_ANSWER));
        let c = end_choice("keep_changes", &json!({"reason": " Not yet "})).unwrap();
        assert_eq!(c.what, WhenDone::Keep);
        assert_eq!(c.reason.as_deref(), Some("Not yet"));
        assert_eq!(end_choice("write", &json!({"reason": "x"})), None);
    }

    /// Kept changes in the node's clone, on a branch that moved on: merged,
    /// or conflicts for the agent, or an error with no agent to solve them.
    #[tokio::test]
    async fn kept_changes_go_on_a_branch_that_moved_on() {
        let tmp = tempfile::TempDir::new().unwrap();
        let ws = tmp.path().join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let commit = [
            "-c",
            "user.name=T",
            "-c",
            "user.email=t@example.invalid",
            "commit",
            "-qam",
            "x",
        ];
        let file = ws.join("a.txt");
        git(&ws, &["init", "-q"]).await.unwrap();
        git(&ws, &["config", "core.autocrlf", "false"])
            .await
            .unwrap();
        std::fs::write(&file, "1\n2\n3\n4\n5\n6\n7\n8\n9\n").unwrap();
        git(&ws, &["add", "-A"]).await.unwrap();
        git(&ws, &commit).await.unwrap();
        std::fs::write(&file, "one\n2\n3\n4\n5\n6\n7\n8\n9\n").unwrap();
        let text = git(&ws, &["diff", "--binary"]).await.unwrap();
        let patch = tmp.path().join("kept.diff");
        std::fs::write(&patch, &text).unwrap();
        let patch = patch.to_string_lossy().into_owned();

        // Another line changed on the branch.
        std::fs::write(&file, "1\n2\n3\n4\n5\n6\n7\n8\nnine\n").unwrap();
        git(&ws, &commit).await.unwrap();
        assert_eq!(merge_kept(&ws, "app", &patch, &text, true).await, Ok(None));
        let now = std::fs::read_to_string(&file).unwrap();
        assert_eq!(now, "one\n2\n3\n4\n5\n6\n7\n8\nnine\n");

        // The same line changed on the branch.
        git(&ws, &["reset", "-q", "--hard"]).await.unwrap();
        std::fs::write(&file, "uno\n2\n3\n4\n5\n6\n7\n8\nnine\n").unwrap();
        git(&ws, &commit).await.unwrap();
        let e = merge_kept(&ws, "app", &patch, &text, true)
            .await
            .unwrap_err();
        assert!(e.contains("send a message"), "{e}");
        git(&ws, &["reset", "-q", "--hard"]).await.unwrap();
        let note = merge_kept(&ws, "app", &patch, &text, false).await.unwrap();
        assert!(note.as_deref().unwrap().contains("app/a.txt"), "{note:?}");
        let now = std::fs::read_to_string(&file).unwrap();
        assert!(now.contains("uno") && now.contains("one"), "{now}");
    }

    /// Runs and projects from before this field read as they worked then.
    #[test]
    fn stored_runs_with_no_choice_for_their_changes_load() {
        let r = a_run(RunState::Done);
        assert!(r.end_choice.is_none() && r.kept.is_none() && !r.ship_only);
        assert_eq!(WhenDone::default(), WhenDone::OpenPr);
    }

    /// A retry or a move that goes on from the saved session with nothing
    /// new still sends a turn: a continue instruction, never "".
    #[test]
    fn a_resume_with_nothing_new_sends_a_continue_instruction() {
        let msgs = vec![
            msg(AuthorKind::Person, "Fix the build", 10),
            msg(AuthorKind::Agent, "Working on it", 20),
        ];
        // A retry (queued again) from the saved session: all seen.
        assert_eq!(prompt_text(&msgs, 20, true, false, None), CONTINUE_RETRY);
        // The session saw the person's message; the agent's own is in it.
        assert_eq!(prompt_text(&msgs, 10, true, false, None), CONTINUE_RETRY);
        // A run that moved to another node.
        assert_eq!(prompt_text(&msgs, 20, true, true, None), CONTINUE_MOVED);
        assert_eq!(prompt_text(&msgs, 20, false, true, None), CONTINUE_MOVED);
        // A new message, or a note, is the turn.
        let mut more = msgs.clone();
        more.push(msg(AuthorKind::Person, "Also the docs", 30));
        assert_eq!(prompt_text(&more, 20, true, false, None), "Also the docs");
        assert_eq!(
            prompt_text(
                &msgs,
                20,
                true,
                true,
                Some("The answer to your question: yes".into())
            ),
            "The answer to your question: yes"
        );
        // No session: the whole thread.
        assert_eq!(
            prompt_text(&msgs, 0, false, false, None),
            "Fix the build\n\n(Your earlier answer) Working on it"
        );
    }
}
