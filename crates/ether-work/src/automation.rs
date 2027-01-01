//! Making a schedule and a trigger.

use ether_core::Core;
use ether_data::types::*;
use ether_data::util::now_ms;
use ether_http::projects::member_project;
use ether_http::{Fail, bad};
use serde::Deserialize;
use utoipa::ToSchema;

/// The shortest time between two runs of a schedule.
const MIN_EVERY_MS: u64 = 60 * 1000;

#[derive(Deserialize, ToSchema)]
pub struct NewSchedule {
    pub name: String,
    /// The first message of each run's thread.
    pub task: String,
    /// The time between two runs, in minutes (at least 1).
    pub every_minutes: u64,
    /// The first time, in ms. Default: one interval from now.
    pub first: Option<u64>,
    /// Default: run once.
    pub missed: Option<MissedRun>,
}

/// Makes the schedule with the ID `sid`, once.
pub async fn make_schedule(
    app: &Core,
    p: &Person,
    id: &str,
    b: NewSchedule,
    sid: String,
) -> Result<Schedule, Fail> {
    let (t, pr) = member_project(app, p, id).await?;
    if let Some(made) = app.spaces.get::<Schedule>(&t, &sid).await? {
        return Ok(made);
    }
    let every_ms = b.every_minutes.saturating_mul(60_000);
    if every_ms < MIN_EVERY_MS {
        return Err(bad("a schedule runs at most once a minute"));
    }
    if b.task.trim().is_empty() || b.name.trim().is_empty() {
        return Err(bad("give the schedule a name and a task"));
    }
    let now = now_ms();
    let s = Schedule {
        id: sid,
        space: t.clone(),
        project: pr.id,
        name: b.name.trim().into(),
        task: b.task.trim().into(),
        every_ms,
        next: b.first.unwrap_or(now + every_ms),
        missed: b.missed.unwrap_or_default(),
        created_by: p.id.clone(),
        last_run: None,
        created: now,
    };
    app.spaces.insert(&t, &s).await?;
    Ok(s)
}

#[derive(Deserialize, ToSchema)]
pub struct NewTrigger {
    pub name: String,
    pub on: EventKind,
    /// The first message of each run's thread; the event follows it.
    pub task: String,
    /// Default: deliver late.
    pub late: Option<LateEvent>,
}

/// Makes the trigger with the ID `tid`, once.
pub async fn make_trigger(
    app: &Core,
    p: &Person,
    id: &str,
    b: NewTrigger,
    tid: String,
) -> Result<Trigger, Fail> {
    let (t, pr) = member_project(app, p, id).await?;
    if let Some(made) = app.spaces.get::<Trigger>(&t, &tid).await? {
        return Ok(made);
    }
    if b.task.trim().is_empty() || b.name.trim().is_empty() {
        return Err(bad("give the trigger a name and a task"));
    }
    let agents = app.spaces.every::<Agent>(&t, None).await?;
    if !assigned(&pr, &agents) {
        return Err(bad(format!(
            "the agent is not assigned to project {}: an owner adds the project on the agent's page",
            pr.name
        )));
    }
    let tr = Trigger {
        id: tid,
        space: t.clone(),
        project: pr.id,
        name: b.name.trim().into(),
        on: b.on,
        task: b.task.trim().into(),
        late: b.late.unwrap_or_default(),
        created_by: p.id.clone(),
        created: now_ms(),
    };
    app.spaces.insert(&t, &tr).await?;
    Ok(tr)
}

/// Whether the project's agent may work for it: an owner added the project on
/// the agent. A project that acts as a person has no agent to ask.
pub fn assigned(p: &Project, agents: &[Agent]) -> bool {
    match &p.acts_as {
        ActsAs::Owner { .. } => true,
        ActsAs::Agent { agent } => agents
            .iter()
            .any(|a| &a.id == agent && a.projects.contains(&p.id)),
    }
}
