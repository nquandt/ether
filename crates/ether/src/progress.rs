//! How far work is, for the lists: the number of a run, the step and the
//! plan of a running thread, what a work item cost, and what an agent does
//! now.
//!
//! The lists compute all of it from the runs that are stored; only the
//! number of a run is kept. A run gets its number when it starts, from a
//! counter of its project (or of the personal space), in the same write as
//! the run: two runs never have the same number, and no number is lost. A
//! run that a node of an older version started has none.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use serde::{Deserialize, Serialize};
use serde_json::json;
use utoipa::ToSchema;

use ether_core::facts::Core;
use ether_core::spaces::{Res, SpaceError};
use ether_data::model::{CHANGED, Cmd, Obj, Query, insert_cmd, put_cmd};
use ether_data::types::*;
use ether_data::util::now_ms;

/// The most runs that a list reads of one project or space, newest first.
const MAX_RUNS: i64 = 5000;

/// The next run number of a project or of a personal space. Its ID is the
/// project's, or the space's.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct RunCount {
    id: String,
    next: u64,
    #[serde(default)]
    version: u64,
}

impl Obj for RunCount {
    const KIND: &'static str = "runcount";
    fn id(&self) -> &str {
        &self.id
    }
    fn sort(&self) -> i64 {
        0
    }
}

fn newest(parent: Option<&str>, limit: i64) -> Query {
    Query::List {
        kind: Run::KIND.into(),
        parent: parent.map(String::from),
        after: None,
        limit: Some(limit),
        desc: true,
    }
}

/// Stores a new run with its number. With `once`, a run that is stored
/// already is refused. `more` goes into the same write.
pub(crate) async fn save_new_run(
    app: &Core,
    space: &str,
    run: &mut Run,
    once: bool,
    more: Vec<Cmd>,
) -> Res<()> {
    let scope = run.project.clone().unwrap_or_else(|| space.to_string());
    loop {
        let count = match app.spaces.get::<RunCount>(space, &scope).await? {
            Some(c) => c,
            None => {
                // The runs from before the numbers count too, so the first
                // number says about how many runs there were.
                let old = app
                    .spaces
                    .query(space, newest(run.project.as_deref(), i64::MAX))
                    .await?;
                RunCount {
                    id: scope.clone(),
                    next: old.as_array().map_or(0, |a| a.len() as u64) + 1,
                    version: 0,
                }
            }
        };
        run.number = Some(count.next);
        let mut cmds = vec![
            Cmd::Ensure {
                kind: RunCount::KIND.into(),
                id: scope.clone(),
                parent: None,
                sort: 0,
                data: serde_json::to_value(&count).expect("objects serialize"),
            },
            Cmd::Edit {
                kind: RunCount::KIND.into(),
                id: scope.clone(),
                patch: json!({"next": count.next + 1}),
                version: Some(count.version),
            },
            match once {
                true => insert_cmd(run),
                false => put_cmd(run),
            },
        ];
        cmds.extend(more.iter().cloned());
        let cmd = Cmd::Batch {
            cmds,
            effects: Vec::new(),
        };
        match app.spaces.write(space, cmd).await {
            Ok(_) => return Ok(()),
            // Another run took this number: that one started, so this ends.
            Err(SpaceError::Refused(why)) if why.contains(CHANGED) => {}
            Err(e) => return Err(e),
        }
    }
}

/// How far the newest run of a thread is.
#[derive(Clone, Debug, Default, PartialEq, Serialize, ToSchema)]
pub struct Progress {
    /// The number of the run in its project or space. None: a node of an
    /// older version started the run.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run_number: Option<u64>,
    /// While the run works: its last step.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub step: Option<u64>,
    /// While the run works and it has a plan: how many items the plan has.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan_size: Option<u64>,
    /// And how many of them are done.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan_done: Option<u64>,
    /// The question that the run waits on.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub question: Option<String>,
}

impl Progress {
    pub fn of(run: &Run) -> Progress {
        let works = matches!(run.state, RunState::Running | RunState::NeedsInput);
        let plan = works && !run.plan.is_empty();
        let done = run.plan.iter().filter(|p| p.state == "done").count();
        Progress {
            run_number: run.number,
            step: works.then_some(run.step),
            plan_size: plan.then_some(run.plan.len() as u64),
            plan_done: plan.then_some(done as u64),
            question: (run.state == RunState::NeedsInput)
                .then(|| run.question.as_ref().map(|q| q.text.clone()))
                .flatten(),
        }
    }
}

/// The progress of each thread in `threads`, by the ID of its newest run.
pub async fn of_threads(app: &Core, threads: &[Thread]) -> Res<HashMap<String, Progress>> {
    let mut out = HashMap::new();
    let spaces: BTreeSet<&str> = threads.iter().map(|t| t.space.as_str()).collect();
    for space in spaces {
        match app.spaces.list_q::<Run>(space, newest(None, 500)).await {
            Ok(runs) => out.extend(runs.iter().map(|r| (r.id.clone(), Progress::of(r)))),
            // The space closed since its threads were read.
            Err(SpaceError::Unavailable(_)) => continue,
            Err(e) => return Err(e),
        }
        // A run that works for a long time can be older than those.
        for t in threads.iter().filter(|t| t.space == space && t.works()) {
            if let Some(id) = &t.run
                && !out.contains_key(id)
                && let Some(r) = app.spaces.get::<Run>(space, id).await?
            {
                out.insert(id.clone(), Progress::of(&r));
            }
        }
    }
    Ok(out)
}

/// A work item as the lists show it.
#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct ListedItem {
    #[serde(flatten)]
    pub item: WorkItem,
    #[serde(flatten)]
    pub progress: Progress,
    /// What all its runs cost.
    pub spent_cents: i64,
    /// How many runs it had.
    pub runs: u64,
}

/// `items` of the team space with their runs. An item from before the
/// assignees shows the agent that works on it.
pub async fn of_items(app: &Core, team: &str, items: Vec<WorkItem>) -> Res<Vec<ListedItem>> {
    let projects: BTreeSet<&str> = items
        .iter()
        .filter(|i| i.thread.is_some())
        .map(|i| i.project.as_str())
        .collect();
    // The runs of each thread, newest first.
    let mut runs: BTreeMap<String, Vec<Run>> = BTreeMap::new();
    for p in projects {
        let q = newest(Some(p), MAX_RUNS);
        for r in app.spaces.list_q::<Run>(team, q).await? {
            runs.entry(r.thread.clone()).or_default().push(r);
        }
    }
    Ok(items
        .into_iter()
        .map(|mut item| {
            let mine = item.thread.as_ref().and_then(|t| runs.get(t));
            let mine = mine.map(Vec::as_slice).unwrap_or_default();
            if item.assignee.is_none()
                && let Some(ActsAs::Agent { agent }) = mine.first().map(|r| &r.acts_as)
            {
                item.assignee = Some(Assignee::Agent {
                    agent: agent.clone(),
                });
            }
            ListedItem {
                progress: mine.first().map(Progress::of).unwrap_or_default(),
                spent_cents: mine.iter().map(|r| r.spent_cents).sum(),
                runs: mine.len() as u64,
                item,
            }
        })
        .collect())
}

/// An agent as the lists show it.
#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct ListedAgent {
    #[serde(flatten)]
    pub agent: Agent,
    /// What it works on now, if the person who asks may read it.
    pub working: Option<AgentWork>,
    /// When its last run changed; only runs that the person may read count.
    pub last_run: Option<u64>,
    /// How many of its PRs were merged this month.
    pub merged_this_month: u64,
}

/// The run that an agent works on.
#[derive(Clone, Debug, PartialEq, Serialize, ToSchema)]
pub struct AgentWork {
    pub space: String,
    pub thread: String,
    pub project: Option<String>,
    pub run_number: Option<u64>,
    pub state: RunState,
    pub started: u64,
    /// While it waits for helpers: how many (see [`crate::helpers`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub waits_for: Option<usize>,
}

/// `agents` with what they do. `readable`: the projects that the person who
/// asks may read.
pub async fn of_agents(
    app: &Core,
    team: &str,
    agents: Vec<Agent>,
    readable: &HashSet<String>,
) -> Res<Vec<ListedAgent>> {
    let runs = app
        .spaces
        .list_q::<Run>(team, newest(None, MAX_RUNS))
        .await?;
    let month = ether_data::util::month_of(now_ms());
    Ok(agents
        .into_iter()
        .map(|agent| listed_agent(agent, &runs, readable, &month))
        .collect())
}

/// `runs`: newest first.
fn listed_agent(
    agent: Agent,
    runs: &[Run],
    readable: &HashSet<String>,
    month: &str,
) -> ListedAgent {
    let mine: Vec<&Run> = runs
        .iter()
        .filter(|r| matches!(&r.acts_as, ActsAs::Agent { agent: a } if *a == agent.id))
        // A helper is a part of the run that started it.
        .filter(|r| r.helper.is_none())
        .collect();
    let merged: BTreeSet<_> = mine
        .iter()
        .flat_map(|r| r.repos.iter().filter_map(|x| x.pr.as_ref()))
        .filter(|p| {
            p.merged_at
                .is_some_and(|t| ether_data::util::month_of(t) == month)
        })
        .map(|p| (p.repo.to_lowercase(), p.url.as_str(), p.number))
        .collect();
    let merged_this_month = merged.len() as u64;
    let seen: Vec<&&Run> = mine
        .iter()
        .filter(|r| r.project.as_ref().is_some_and(|p| readable.contains(p)))
        .collect();
    // One that runs comes before one that waits.
    let now = seen
        .iter()
        .find(|r| r.state == RunState::Running)
        .or_else(|| seen.iter().find(|r| r.state.active()));
    ListedAgent {
        working: now.map(|r| AgentWork {
            waits_for: r.waits_on.as_ref().map(|w| w.helpers.len()),
            space: r.space.clone(),
            thread: r.thread.clone(),
            project: r.project.clone(),
            run_number: r.number,
            state: r.state,
            started: r.started,
        }),
        last_run: seen.iter().map(|r| r.updated).max(),
        merged_this_month,
        agent,
    }
}

/// Whether `agent` may work in `project`: an owner gave it the project.
pub async fn agent_of(app: &Core, team: &str, agent: &str, project: &Project) -> Res<Agent> {
    let refused = |why: String| SpaceError::Refused(why);
    let a = app
        .spaces
        .get::<Agent>(team, agent)
        .await?
        .ok_or_else(|| refused("there is no such agent".into()))?;
    if !a.projects.contains(&project.id) {
        return Err(refused(format!(
            "{} is not assigned to project {}: an owner adds the project on the agent's page",
            a.name, project.name
        )));
    }
    Ok(a)
}

/// Checks who a work item of `project` goes to: an agent that may work in
/// the project, or a person who may read it.
pub async fn check_assignee(app: &Core, team: &str, project: &Project, who: &Assignee) -> Res<()> {
    match who {
        Assignee::Agent { agent } => agent_of(app, team, agent, project).await.map(|_| ()),
        Assignee::Person { person } => {
            let p = app
                .spaces
                .get::<Person>(ether_data::model::DEPLOYMENT, person)
                .await?
                .filter(|p| !p.removed)
                .ok_or_else(|| SpaceError::Refused("there is no such person".into()))?;
            match project.readable_by(&p) {
                true => Ok(()),
                false => Err(SpaceError::Refused(format!(
                    "{} is not a member of project {}",
                    p.name, project.name
                ))),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    fn run(id: &str, state: &str, more: Value) -> Run {
        let mut v = json!({
            "id": id, "space": "team", "thread": format!("th-{id}"), "project": "p1",
            "acts_as": {"kind": "agent", "agent": "ag1"}, "worker": "Rook", "backend": "b",
            "model": "m", "state": state, "step": 7, "plan": [], "holder": "", "holder_name": "",
            "lease_epoch": 0, "lease_until": 0, "repos": [], "spent_cents": 5, "tokens": 0,
            "question": null, "error": null, "activity": null, "started": 1, "updated": 2,
        });
        v.as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        serde_json::from_value(v).unwrap()
    }

    fn agent() -> Agent {
        serde_json::from_value(json!({
            "id": "ag1", "space": "team", "name": "Rook", "persona": "", "backend": "b",
            "model": "m", "projects": ["p1"], "budget_cents": 100, "spent_cents": 0,
            "month": "2026-12", "stopped": false, "created": 1,
        }))
        .unwrap()
    }

    #[test]
    fn progress_is_of_a_run_that_works() {
        let plan = json!({"number": 41, "plan": [
            {"text": "a", "state": "done"}, {"text": "b", "state": "doing"}, {"text": "c", "state": "todo"},
        ]});
        let p = Progress::of(&run("r", "running", plan.clone()));
        assert_eq!(
            (p.run_number, p.step, p.plan_size, p.plan_done),
            (Some(41), Some(7), Some(3), Some(1))
        );
        // Without a plan there is only the step, and an ended run has none.
        let p = Progress::of(&run("r", "running", json!({})));
        assert_eq!((p.step, p.plan_size, p.plan_done), (Some(7), None, None));
        let p = Progress::of(&run("r", "done", plan));
        assert_eq!((p.run_number, p.step, p.plan_size), (Some(41), None, None));
    }

    #[test]
    fn the_question_shows_only_while_the_run_waits() {
        let q = json!({"question": {"text": "Which seed?", "options": []}});
        assert_eq!(
            Progress::of(&run("r", "needs_input", q.clone())).question,
            Some("Which seed?".into())
        );
        assert_eq!(Progress::of(&run("r", "running", q)).question, None);
    }

    #[test]
    fn a_run_from_before_the_numbers_has_none() {
        let v = serde_json::to_value(Progress::of(&run("r", "done", json!({})))).unwrap();
        assert_eq!(v, json!({}));
    }

    fn with_pr(id: &str, number: u64, merged_at: Option<u64>) -> Run {
        let state = if merged_at.is_some() {
            "merged"
        } else {
            "open"
        };
        run(
            id,
            "done",
            json!({"repos": [{"host": "github", "name": "acme/app", "folder": "app", "pr": {
                "host": "github", "repo": "acme/app", "number": number,
                "url": format!("https://github.com/acme/app/pull/{number}"), "title": "t",
                "branch": "b", "state": state, "checks": "passed", "failed_checks": [],
                "review_comments": 0, "auto_fix": true, "merged_at": merged_at,
            }}]}),
        )
    }

    #[test]
    fn an_agent_counts_each_pr_merged_this_month_once() {
        let dec = 1_798_675_200_000; // 2026-12
        let runs = [
            with_pr("r1", 1, Some(dec)),
            // A later run of the same thread has the same PR.
            with_pr("r2", 1, Some(dec)),
            with_pr("r3", 2, Some(dec)),
            with_pr("r4", 3, None),
            with_pr("r5", 4, Some(1_709_164_800_000)),
        ];
        let a = listed_agent(agent(), &runs, &HashSet::from(["p1".into()]), "2026-12");
        assert_eq!(a.merged_this_month, 2);
        assert_eq!(a.working, None);
        assert_eq!(a.last_run, Some(2));
    }

    #[test]
    fn an_agent_shows_only_work_that_the_person_may_read() {
        let runs = [
            run("r1", "needs_input", json!({"number": 9})),
            run("r2", "running", json!({"number": 8})),
        ];
        let a = listed_agent(agent(), &runs, &HashSet::from(["p1".into()]), "2026-12");
        assert_eq!(a.working.unwrap().run_number, Some(8));
        let a = listed_agent(agent(), &runs, &HashSet::from(["p2".into()]), "2026-12");
        assert_eq!((a.working, a.last_run), (None, None));
    }
}
