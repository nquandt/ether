//! How far work is, for the lists: the number of a run, the step and the
//! plan of a running thread, and what a work item cost.
//!
//! The lists compute all of it from the runs that are stored; only the
//! number of a run is kept (`number.rs` of `ether-runs`).

use std::collections::{BTreeMap, BTreeSet, HashMap};

use serde::Serialize;
use utoipa::ToSchema;

use ether_core::facts::Core;
use ether_core::spaces::{Res, SpaceError};
use ether_data::model::{Obj, Query};
use ether_data::types::*;

/// The most runs that a list reads of one project or space, newest first.
const MAX_RUNS: i64 = 5000;

fn newest(parent: Option<&str>, limit: i64) -> Query {
    Query::List {
        kind: Run::KIND.into(),
        parent: parent.map(String::from),
        after: None,
        after_id: None,
        limit: Some(limit),
        desc: true,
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
        match app.spaces.first_q::<Run>(space, newest(None, 500)).await {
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
        for r in app
            .spaces
            .first_q::<Run>(team, newest(Some(p), MAX_RUNS))
            .await?
        {
            runs.entry(r.thread.clone()).or_default().push(r);
        }
    }
    for by_thread in runs.values_mut() {
        by_thread.sort_by_key(|r| std::cmp::Reverse(r.started));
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;
    use serde_json::json;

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
}
