//! The start of a run: who it acts as, with which model, on which branches, and
//! what it takes over from the run before it.

use ether_core::Core;
use ether_core::facts::refused;
use ether_core::spaces::{Res, SpaceError};
use ether_core::work::agent_of;
use ether_data::model::{Cmd, DEPLOYMENT, Obj, Query, THREAD_MOVED, patch_cmd};
use ether_data::sandbox_settings::MoreRoom;
use ether_data::types::*;
use ether_data::util::{is_seed, key_id, month_of, new_id, now_ms};
use serde_json::json;

use crate::changes::{carried, diff_cmd, diff_key, diff_repos};
use crate::kept::holder;
use crate::number::save_new_run;

/// What a queued run says until a node takes it.
fn waiting_text(app: &Core) -> &'static str {
    app.words("Waiting for a free node", "Waiting for a free sandbox")
}

/// Why a run with no person starts only in a project that acts as an agent.
const NO_PERSON: &str = "only a project that acts as an agent starts work with no person";

/// Who a run acts as, its backend and its worker name. With no `starter` the
/// project itself starts it (a schedule, a trigger, a fix of its PR): only a
/// project that acts as an agent can.
pub async fn actor(
    app: &Core,
    starter: Option<&Person>,
    space: &str,
    thread: &Thread,
    backend: Option<String>,
    model: Option<String>,
) -> Res<(ActsAs, Backend, String, String)> {
    if starter.is_some_and(|s| s.inactive || s.removed) {
        return Err(refused(ether_data::parts::INACTIVE));
    }
    let deployment = app.deployment().await?;
    let is_team = deployment.as_ref().and_then(|d| d.mode) == Some(Mode::Team);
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
    let backends = app.spaces.every::<Backend>(DEPLOYMENT, None).await?;
    let pick_person_backend = |want: Option<String>, person: &str| {
        Backend::of_person(&backends, person, is_team, want.as_deref()).map_err(refused)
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
            let a = agent_of(app, &team, &agent, project).await?;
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
    app: &Core,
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
    app: &Core,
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
pub async fn start_next(app: &Core, person: &Person, run: &Run) -> Res<Option<Run>> {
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
pub async fn read_late(app: &Core, space: &str, run: &str) -> Res<Option<Run>> {
    let Some(run) = app.spaces.get::<Run>(space, run).await? else {
        return Ok(None);
    };
    if run.state != RunState::Done || run.helper.is_some() {
        return Ok(None);
    }
    let q = Query::List {
        kind: Message::KIND.into(),
        parent: Some(run.thread.clone()),
        after: Some(run.seen_message as i64),
        after_id: None,
        limit: Some(50),
        desc: false,
    };
    let said = app.spaces.every_q::<Message>(space, q).await?;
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
pub async fn late_tick(app: &Core, spaces: &[String]) -> Res<()> {
    let since = now_ms().saturating_sub(LATE);
    for space in spaces.iter().filter(|s| app.spaces.leads(s)) {
        let q = Query::List {
            kind: Run::KIND.into(),
            parent: None,
            after: None,
            after_id: None,
            limit: Some(200),
            desc: true,
        };
        for r in app.spaces.first_q::<Run>(space, q).await? {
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
pub async fn open_pr(app: &Core, starter: &Person, space: &str, thread_id: &str) -> Res<Run> {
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
pub async fn may_start(app: &Core, person: &Person, thread: &Thread) -> Res<()> {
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

/// Starts the fix of a PR that failed, or that somebody commented on. `key` is
/// the ID of the run: a second call with it gives the same run. With no
/// `starter` the project starts it.
pub async fn start_fix(
    app: &Core,
    starter: Option<&Person>,
    space: &str,
    thread_id: &str,
    key: String,
) -> Res<Run> {
    start_run_as(
        app,
        starter,
        space,
        thread_id,
        None,
        None,
        Some(key),
        Why::FixPr,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn start_run_as(
    app: &Core,
    starter: Option<&Person>,
    space: &str,
    thread_id: &str,
    backend: Option<String>,
    model: Option<String>,
    key: Option<String>,
    why: Why,
) -> Res<Run> {
    loop {
        match start_run_as_once(
            app,
            starter,
            space,
            thread_id,
            backend.clone(),
            model.clone(),
            key.clone(),
            why,
        )
        .await
        {
            Err(SpaceError::Refused(message)) if message.contains(THREAD_MOVED) => continue,
            result => return result,
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn start_run_as_once(
    app: &Core,
    starter: Option<&Person>,
    space: &str,
    thread_id: &str,
    backend: Option<String>,
    model: Option<String>,
    key: Option<String>,
    why: Why,
) -> Res<Run> {
    if is_seed(thread_id) {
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
        return Err(refused(ether_data::parts::READ_ONLY));
    }
    if thread.local.is_some() {
        return Err(refused(ether_data::parts::IN_THE_TERMINAL));
    }
    if thread.helper.is_some() {
        return Err(refused(ether_data::parts::FOR_ITS_PARENT));
    }
    if let Some(id) = &key
        && let Some(r) = app.spaces.get::<Run>(space, id).await?
    {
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
        return Err(refused(ether_data::parts::ARCHIVED));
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
        prefer_node: holder(app, space, &thread.id, &thread.created_by)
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
    // All in one write: a run that is in the store has its session and the
    // thread's changes, and its thread shows it.
    let mut more = vec![patch_cmd::<Thread>(
        &thread.id,
        json!({"run": run.id, "state": ThreadState::Running, "worker": worker, "updated": now}),
    )];
    // The next run continues the Pi session of the previous one.
    if let Some(p) = &prev {
        let of_prev = |kind: &str| Query::Get {
            kind: kind.into(),
            id: p.id.clone(),
        };
        let st = app.spaces.query(space, of_prev("runstate")).await?;
        if !st.is_null() {
            more.push(Cmd::Put {
                kind: "runstate".into(),
                id: run.id.clone(),
                parent: None,
                sort: 0,
                data: json!({"session": st["session"], "from": p.id, "fresh": true,
                    "files": carried(&st, &finished)}),
            });
        }
        let diff = app.spaces.query(space, of_prev("diff")).await?;
        // A repository that left the list keeps its entry.
        let mut diff = diff_repos(&diff, p);
        diff.retain(|e| !finished.contains(&diff_key(e)));
        if !diff.is_empty() {
            more.push(diff_cmd(&run.id, &diff));
        }
    }
    save_new_run(app, space, &mut run, key.is_some(), more).await?;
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
pub fn repos_of(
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

/// `person` starts a failed run again: with the same checks as a new run.
/// `more`: in a sandbox with more of what ran out.
pub async fn retry(app: &Core, person: &Person, space: &str, run: &str, more: bool) -> Res<()> {
    let r = app
        .spaces
        .get::<Run>(space, run)
        .await?
        .ok_or_else(|| refused("no such run"))?;
    if is_seed(&r.id) {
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
        return Err(refused(ether_data::parts::ARCHIVED));
    }
    if r.helper.is_some() {
        return Err(refused(ether_data::parts::FOR_ITS_PARENT));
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
    // This run has the repositories and the agent of the project of before.
    let events = app
        .spaces
        .every::<ThreadEvent>(space, Some(&r.thread))
        .await?;
    if events
        .iter()
        .any(|e| e.field == "project" && e.at >= r.started)
    {
        return Err(refused(
            "the thread moved to another project after this run: send a message there",
        ));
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

#[cfg(test)]
mod tests {
    use serde_json::Value;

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
}
