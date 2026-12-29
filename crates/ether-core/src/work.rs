//! Rules of the work that the run needs too, so they have no HTTP answer: who
//! may work in a project, and the helpers of a thread.

use ether_data::model::DEPLOYMENT;
use ether_data::types::{
    Agent, Assignee, Changes, FileChange, HelperInfo, ParentThread, Person, Project, Question, Run,
    RunState, Thread,
};

use crate::facts::Core;
use crate::spaces::{Res, SpaceError};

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
                .get::<Person>(DEPLOYMENT, person)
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

/// The helpers of a thread, in the order of their start.
pub async fn helpers_of(app: &Core, space: &str, parent: &str) -> Res<Vec<Thread>> {
    let mut all = app.spaces.every::<Thread>(space, Some(parent)).await?;
    all.retain(|t| t.helper.as_ref().is_some_and(|h| h.parent == parent));
    all.sort_by(|a, b| (a.created, &a.id).cmp(&(b.created, &b.id)));
    Ok(all)
}

/// The newest run of a thread.
pub async fn run_of(app: &Core, t: &Thread) -> Res<Option<Run>> {
    match &t.run {
        Some(r) => app.spaces.get::<Run>(&t.space, r).await,
        None => Ok(None),
    }
}

/// What the page of the parent shows.
pub async fn helper_infos(app: &Core, space: &str, parent: &str) -> Res<Vec<HelperInfo>> {
    let mut out = Vec::new();
    for t in helpers_of(app, space, parent).await? {
        let run = run_of(app, &t).await?;
        out.push(helper_info(&t, run.as_ref()));
    }
    Ok(out)
}

/// A helper with its newest run, as the page of the parent shows it.
pub fn helper_info(t: &Thread, run: Option<&Run>) -> HelperInfo {
    let works = run.is_some_and(|r| r.state.active());
    HelperInfo {
        id: t.id.clone(),
        title: t.title.clone(),
        state: run.map(|r| r.state),
        started: t.created,
        ended: run.filter(|_| !works).map(|r| r.updated),
        spent_cents: t.helper.as_ref().map_or(0, |h| h.spent_before)
            + run.map_or(0, |r| r.spent_cents),
        question: run.and_then(asks).map(|q| q.text.clone()),
        activity: run.and_then(|r| match works {
            true => r.activity.clone(),
            false => r.error.clone(),
        }),
        changes: run.and_then(own_changes),
    }
}

/// The files that a helper changed itself, in all its repositories.
pub fn own_changes(run: &Run) -> Option<Changes> {
    let mut all = Changes::default();
    for r in &run.repos {
        let Some(own) = &r.own else { continue };
        all.additions += own.additions;
        all.deletions += own.deletions;
        all.files.extend(own.files.iter().map(|f| FileChange {
            path: format!("{}/{}", r.folder, f.path),
            ..f.clone()
        }));
    }
    (!all.files.is_empty()).then_some(all)
}

/// The question that a helper waits on.
pub fn asks(r: &Run) -> Option<&Question> {
    let waits = r.state == RunState::NeedsInput && r.answer.is_none();
    r.question.as_ref().filter(|_| waits)
}

/// The parent of a helper.
pub async fn parent_of(app: &Core, t: &Thread) -> Res<Option<ParentThread>> {
    let Some(h) = &t.helper else { return Ok(None) };
    let p = app.spaces.get::<Thread>(&t.space, &h.parent).await?;
    Ok(p.map(|p| ParentThread {
        id: p.id,
        title: p.title,
    }))
}
