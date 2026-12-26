//! Schedules and event triggers, with the rules of "When no node is on".
//!
//! Only the leader of the team space fires them. A schedule knows its next
//! time, so a node that starts after a pause computes the missed times and
//! applies the schedule's missed-run policy. Events come from the Git host:
//! the leader asks GitHub or Azure DevOps for what is new since the
//! project's watermark (catch-up), so events that came while no node was on
//! are not lost. A late event follows its trigger's late-event policy.
//!
//! Each fire makes a thread with an ID that follows from the schedule time or
//! the event ID. The thread is inserted, and an insert of an ID that exists is
//! refused, so a replayed tick or an event seen twice starts no second run.
//!
//! Only events of trusted authors fire (see [`crate::authors`]); the others
//! wait for a person ([`crate::outside`]).
//!
//! The decisions are pure functions of the time that the caller gives
//! ([`due`], [`fate`]); [`tick`] takes the time as an argument too.

use futures_util::future::BoxFuture;
use serde_json::json;

use crate::api::MayStart;
use crate::app::*;
use crate::authors::{Author, Check, Verdict};
use crate::model::DEPLOYMENT;
use crate::outside;
use crate::runner::{Host, git_conn, start_run_once, title_of};
use crate::spaces::{Res, SpaceError};
use crate::types::*;

/// A gap longer than this is a pause, not a failover. A schedule time or an
/// event that waited longer is "late" and shows in the Inbox.
pub const PAUSE_LIMIT_MS: u64 = 5 * 60 * 1000;
/// Catch-up asks from a little before the watermark, for clock differences
/// between the node and the Git host. Thread IDs remove the duplicates.
pub const OVERLAP_MS: u64 = 5 * 60 * 1000;
/// The shortest time between two runs of a schedule.
pub const MIN_EVERY_MS: u64 = 60 * 1000;

// ---- The decisions (pure) ----

/// What a schedule does at `now`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Due {
    /// The scheduled times to run now, one run each, oldest first.
    pub runs: Vec<u64>,
    /// How many scheduled times passed.
    pub passed: u64,
    /// The oldest passed time waited longer than the pause limit: Ether was
    /// paused, and the missed-run policy applied.
    pub late: bool,
    /// The next time after `now`.
    pub next: u64,
}

/// The fire decision of a schedule that runs every `every` ms from `next` on.
/// None when it is not due. On time (no pause), it runs once for its latest
/// passed time. After a pause, `policy` decides.
pub fn due(every: u64, next: u64, policy: &MissedRun, now: u64, pause_limit: u64) -> Option<Due> {
    if now < next {
        return None;
    }
    let every = every.max(1);
    let passed = (now - next) / every + 1;
    let latest = next + (passed - 1) * every;
    let late = now - next > pause_limit;
    let runs = if !late {
        vec![latest]
    } else {
        match policy {
            MissedRun::RunOnce => vec![latest],
            MissedRun::Skip => vec![],
            MissedRun::RunIfLate { within_ms } => {
                if now - latest < *within_ms {
                    vec![latest]
                } else {
                    vec![]
                }
            }
            MissedRun::RunEach { cap } => {
                let n = passed.min((*cap).max(1) as u64);
                (0..n).rev().map(|k| latest - k * every).collect()
            }
        }
    };
    Some(Due {
        runs,
        passed,
        late,
        next: latest + every,
    })
}

/// What happens with an event that Ether sees at `now`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fate {
    OnTime,
    /// Delivered, but it waited longer than the pause limit.
    Late,
    /// Older than the trigger allows: no run.
    Drop,
}

pub fn fate(policy: &LateEvent, created: u64, now: u64, pause_limit: u64) -> Fate {
    let age = now.saturating_sub(created);
    match policy {
        LateEvent::DropOlderThan { ms } if age > *ms => Fate::Drop,
        _ if age > pause_limit => Fate::Late,
        _ => Fate::OnTime,
    }
}

// ---- Events from the Git host ----

/// A new issue, work item or PR on the Git host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostEvent {
    /// Unique per host and repository, for example `github:o/r:issue:7`.
    pub id: String,
    pub kind: EventKind,
    pub number: u64,
    pub title: String,
    pub body: String,
    pub url: String,
    /// When it happened on the host, in ms.
    pub created: u64,
    /// Who opened it.
    pub author: Author,
}

impl HostEvent {
    pub(crate) fn source(&self, r: &ProjectRepo) -> SourceRef {
        SourceRef {
            host: r.host,
            repo: r.name.clone(),
            kind: self.kind,
            number: self.number,
            url: self.url.clone(),
        }
    }
}

/// The repository of the project that the event `id` is from; none if it
/// left the project. The work items of an Azure DevOps project are of no
/// repository: they go to the first one of that project in the list, so
/// that they come one time only.
pub(crate) fn repo_of<'a>(p: &'a Project, id: &str) -> Option<&'a ProjectRepo> {
    let id = id.to_lowercase();
    p.repos.iter().find(|r| {
        let name = r.name.to_lowercase();
        match r.host {
            GitHost::Github => id.starts_with(&format!("github:{name}:")),
            GitHost::AzureDevops => {
                let project = name.rsplit_once('/').map_or(name.as_str(), |(p, _)| p);
                id.starts_with(&format!("ado:{name}:"))
                    || id.starts_with(&format!("ado:{project}:workitem:"))
            }
        }
    })
}

/// The ID of the watermark of a repository of a project.
pub(crate) fn watermark_id(project: &str, host: GitHost, name: &str) -> String {
    format!("wm_{project}_{}", RunRepo::new(host, name, None).key())
}

/// The thread of an event for a trigger.
pub(crate) fn thread_id(t: &Trigger, event: &str) -> String {
    format!("th_e{}", &sha256_hex(&format!("{}:{event}", t.id))[..20])
}

/// For example `Issue #7 in o/r`.
pub(crate) fn event_line(ev: &HostEvent, repo: &str) -> String {
    let kind = match ev.kind {
        EventKind::Issue => "Issue",
        EventKind::PullRequest => "Pull request",
    };
    format!("{kind} #{} in {repo}", ev.number)
}

/// Fires a trigger for the event of a trusted author.
async fn fire_event(
    app: &App,
    p: &Project,
    r: &ProjectRepo,
    t: &Trigger,
    ev: &HostEvent,
    now: u64,
) -> Res<Option<String>> {
    let text = format!(
        "{}\n\n{}: {}\n{}\n\n{}\n\nIt happened at {}; Ether saw it at {}.",
        t.task,
        event_line(ev, &r.name),
        ev.title,
        ev.url,
        ev.body,
        iso_of(ev.created),
        iso_of(now)
    );
    let what = Fired {
        title: title_of(&format!("{}: {}", t.name, ev.title)),
        text,
        source: Some(ev.source(r)),
    };
    let fired = fire(
        app,
        &p.space,
        p,
        person_of(p, &t.created_by),
        thread_id(t, &ev.id),
        what,
    )
    .await?;
    if ev.kind == EventKind::PullRequest {
        // A PR event: read the PRs again now.
        app.wake_prs.notify_one();
    }
    Ok(fired)
}

// ---- The tick (on the leader) ----

/// What one tick did.
#[derive(Debug, Default)]
pub struct Tick {
    /// The new threads, each with a queued run (or a failure note).
    pub threads: Vec<String>,
    /// The lines of the "While Ether was paused" Inbox item, if any.
    pub paused: Vec<String>,
}

/// Fires the due schedules and catches up the events of the team space from
/// the Git hosts, if this node leads it. `now` is the time in ms.
pub async fn tick(app: &App, now: u64) -> Res<Tick> {
    tick_with(app, now, &GitHosts).await
}

/// Whether the project's agent may work for it: an owner added the project on
/// the agent. A project that acts as a person has no agent to ask.
pub(crate) fn assigned(p: &Project, agents: &[Agent]) -> bool {
    match &p.acts_as {
        ActsAs::Owner { .. } => true,
        ActsAs::Agent { agent } => agents
            .iter()
            .any(|a| &a.id == agent && a.projects.contains(&p.id)),
    }
}

/// [`tick`] with another event source.
pub async fn tick_with(app: &App, now: u64, source: &dyn Source) -> Res<Tick> {
    let mut out = Tick::default();
    let Some(d) = app.deployment().await? else {
        return Ok(out);
    };
    let team = d.team_space;
    if !app.spaces.leads(&team) {
        return Ok(out);
    }
    // An archived project is read-only: none of its schedules or triggers
    // starts a run.
    let projects: Vec<Project> = app
        .spaces
        .list::<Project>(&team, None)
        .await?
        .into_iter()
        .filter(|p| p.archived.is_none())
        .collect();
    // Seeded schedules and triggers are for display only.
    let schedules: Vec<Schedule> = app
        .spaces
        .list::<Schedule>(&team, None)
        .await?
        .into_iter()
        .filter(|s| !crate::seed::is_seed(&s.id))
        .collect();
    let triggers: Vec<Trigger> = app
        .spaces
        .list::<Trigger>(&team, None)
        .await?
        .into_iter()
        .filter(|t| !crate::seed::is_seed(&t.id))
        .collect();

    for s in &schedules {
        let Some(p) = projects.iter().find(|p| p.id == s.project) else {
            continue;
        };
        let Some(d) = due(s.every_ms, s.next, &s.missed, now, PAUSE_LIMIT_MS) else {
            continue;
        };
        for t in &d.runs {
            let id = format!("th_s{}", &sha256_hex(&format!("{}:{t}", s.id))[..20]);
            let late = now.saturating_sub(*t);
            let text = format!(
                "{}\n\nSchedule \"{}\": scheduled for {}, started at {}{}.",
                s.task,
                s.name,
                iso_of(*t),
                iso_of(now),
                if late > PAUSE_LIMIT_MS {
                    format!(" (late by {} min)", late / 60_000)
                } else {
                    String::new()
                }
            );
            if let Some(th) = fire(
                app,
                &team,
                p,
                person_of(p, &s.created_by),
                id,
                Fired {
                    title: title_of(&s.name),
                    text,
                    source: None,
                },
            )
            .await?
            {
                out.threads.push(th);
            }
        }
        if d.late {
            out.paused.push(match d.runs.len() {
                0 => format!("Schedule \"{}\" skipped {} missed times.", s.name, d.passed),
                n => format!(
                    "Schedule \"{}\" ran late: {n} run(s) for {} missed times.",
                    s.name, d.passed
                ),
            });
        }
        app.spaces
            .patch::<Schedule>(
                &team,
                &s.id,
                json!({"next": d.next, "last_run": d.runs.last().copied().or(s.last_run)}),
            )
            .await?;
    }

    let agents = app.spaces.list::<Agent>(&team, None).await?;
    for p in &projects {
        // The same rule as at the start of a run: an agent reads only for
        // the projects that an owner gave it.
        if !assigned(p, &agents) {
            continue;
        }
        let mine: Vec<&Trigger> = triggers.iter().filter(|t| t.project == p.id).collect();
        let Some(first) = mine.iter().map(|t| t.created).min() else {
            continue;
        };
        let mut held = app.spaces.list::<OutsideItem>(&team, Some(&p.id)).await?;
        for r in &p.repos {
            let wm_id = watermark_id(&p.id, r.host, &r.name);
            let mut since = None;
            // An older version has one for the project's one repository.
            for id in [&wm_id, &format!("wm_{}", p.id)] {
                if since.is_none() {
                    since = app.spaces.get::<Watermark>(&team, id).await?;
                }
            }
            let (since, from) = since.map(|w| (w.at, w.from)).unwrap_or((first, 0));
            let read = async {
                let host = source.host(app, p, r).await?;
                let since = since.saturating_sub(OVERLAP_MS);
                let events = match &host {
                    Host::Github(gh) => gh.events_since(&r.name, since).await,
                    Host::Ado(a) => a.events_since(&r.name, since).await,
                }
                .map_err(|e| e.0)?;
                Ok::<_, String>((host, events))
            };
            let (host, events) = match read.await {
                Ok(x) => x,
                Err(e) => {
                    // The watermark stays, so the next tick asks again. The
                    // other repositories go on.
                    eprintln!("catch-up {}: {e}", r.name);
                    continue;
                }
            };
            let check = Check::new(app, &host, &r.name, &p.trusted_authors, &p.members).await?;
            // Ask again for the authors that could not be checked.
            for i in held
                .iter_mut()
                .filter(|i| i.unchecked && i.resolved.is_none() && repo_of(p, &i.event) == Some(r))
            {
                let ev = i.event();
                let patch = match check.verdict(&ev.author).await {
                    Verdict::Unknown => continue,
                    Verdict::Untrusted => json!({"unchecked": false}),
                    Verdict::Trusted => {
                        for t in mine
                            .iter()
                            .filter(|t| t.on == ev.kind && ev.created >= t.created)
                        {
                            let th = fire_event(app, p, r, t, &ev, now).await?;
                            i.threads.push(thread_id(t, &ev.id));
                            out.threads.extend(th);
                        }
                        i.resolved = Some(now);
                        json!({"unchecked": false, "resolved": now, "threads": i.threads})
                    }
                };
                i.unchecked = false;
                app.spaces.patch::<OutsideItem>(&team, &i.id, patch).await?;
            }
            for ev in &events {
                // An event of another repository in the list, which reads it too.
                if repo_of(p, &ev.id).is_some_and(|x| x != r) || ev.created < from {
                    continue;
                }
                let mut new: Vec<(&Trigger, Fate)> = Vec::new();
                for t in mine
                    .iter()
                    .filter(|t| t.on == ev.kind && ev.created >= t.created)
                {
                    let id = thread_id(t, &ev.id);
                    if let Some(th) = app.spaces.get::<Thread>(&team, &id).await? {
                        // Fired before. If that stopped half way, it goes on; a
                        // run that a person started goes on by hand.
                        let half = th.run.is_none() && th.state == ThreadState::Idle;
                        if half && !held.iter().any(|i| i.event == ev.id) {
                            out.threads.extend(fire_event(app, p, r, t, ev, now).await?);
                        }
                        continue;
                    }
                    match fate(&t.late, ev.created, now, PAUSE_LIMIT_MS) {
                        // A dropped event leaves no thread, so report it only
                        // when it is new since the watermark.
                        Fate::Drop if ev.created <= since => {}
                        f => new.push((t, f)),
                    }
                }
                if new.is_empty() || held.iter().any(|i| i.event == ev.id) {
                    continue;
                }
                let verdict = check.verdict(&ev.author).await;
                if verdict != Verdict::Trusted {
                    // No run and no text of a stranger in the Inbox: it waits
                    // for a person, or for an answer of the host.
                    if new.iter().any(|(_, f)| *f != Fate::Drop) {
                        let unknown = verdict == Verdict::Unknown;
                        outside::hold(app, p, &mut held, ev, unknown, now).await?;
                    }
                    continue;
                }
                for (t, f) in new {
                    if f == Fate::Drop {
                        out.paused.push(format!(
                            "Trigger \"{}\" dropped #{} {}: it is older than the trigger allows.",
                            t.name, ev.number, ev.title
                        ));
                        continue;
                    }
                    if let Some(th) = fire_event(app, p, r, t, ev, now).await? {
                        out.threads.push(th);
                        if f == Fate::Late {
                            out.paused.push(format!(
                                "Trigger \"{}\" ran late for #{} {}.",
                                t.name, ev.number, ev.title
                            ));
                        }
                    }
                }
            }
            app.spaces
                .put(
                    &team,
                    &Watermark {
                        id: wm_id,
                        at: now,
                        from,
                    },
                )
                .await?;
        }
        outside::prune(app, p, &mut held, now).await?;
        outside::sync_line(app, p, &held, now).await?;
    }

    if !out.paused.is_empty() {
        let body = out.paused.join("\n");
        app.inbox(InboxItem {
            effect: None,
            about: None,
            asker: None,
            pushed: None,
            id: key_id("ib", &[&team, "paused", &body]),
            space: team.clone(),
            kind: InboxKind::Paused,
            project: None,
            thread: None,
            run: None,
            agent: None,
            person: None,
            title: "While Ether was paused".into(),
            body,
            options: Vec::new(),
            answer: None,
            resolved: None,
            snoozed_until: None,
            created: now,
        })
        .await?;
    }
    Ok(out)
}

/// Where catch-up reads the events of a project from, and asks about their
/// authors.
pub trait Source: Send + Sync {
    fn host<'a>(
        &'a self,
        app: &'a App,
        p: &'a Project,
        r: &'a ProjectRepo,
    ) -> BoxFuture<'a, Result<Host, String>>;
}

/// The project's Git host, through the connection that its runs use.
pub struct GitHosts;

impl Source for GitHosts {
    fn host<'a>(
        &'a self,
        app: &'a App,
        p: &'a Project,
        r: &'a ProjectRepo,
    ) -> BoxFuture<'a, Result<Host, String>> {
        Box::pin(async move {
            git_conn(app, r.host, &p.acts_as, Some(&r.name))
                .await
                .map(|(_, _, host)| host)
                .map_err(|e| e.to_string())
        })
    }
}

/// What a schedule or a trigger starts: the thread's title, the first
/// message, and the issue or PR it is for.
pub(crate) struct Fired {
    pub title: String,
    pub text: String,
    pub source: Option<SourceRef>,
}

/// Who a schedule or a trigger starts work for. A project that acts as an
/// agent starts it itself, as the agent: it does not depend on the person who
/// added the schedule, who can sign out, lose access or leave.
fn person_of<'a>(p: &Project, added_by: &'a str) -> Option<&'a str> {
    match p.acts_as {
        ActsAs::Agent { .. } => None,
        ActsAs::Owner { .. } => Some(added_by),
    }
}

/// Makes the thread `id` in the project with the text as its first message
/// and queues a run: for `person`, whose access is checked first, or with
/// none for the project's agent. None if the thread exists (fired before).
pub(crate) async fn fire(
    app: &App,
    team: &str,
    p: &Project,
    person: Option<&str>,
    id: String,
    what: Fired,
) -> Res<Option<String>> {
    let Fired {
        title,
        text,
        source,
    } = what;
    let starter = match person {
        None => None,
        Some(id) => match app.spaces.get::<Person>(DEPLOYMENT, id).await? {
            Some(s) => Some(s),
            None => {
                // The person who added it is gone: nothing can start as them.
                eprintln!("{title}: the person who added it is gone");
                return Ok(None);
            }
        },
    };
    let may = match &starter {
        None => MayStart::Yes,
        Some(s) if s.inactive || s.removed => MayStart::No,
        Some(s) => crate::api::may_start(app, &s.id).await,
    };
    if matches!(may, MayStart::No) {
        eprintln!("{title}: the person who added it has no access any more");
        return Ok(None);
    }
    let now = now_ms();
    let thread = Thread {
        source,
        id: id.clone(),
        space: team.into(),
        project: Some(p.id.clone()),
        repos: Vec::new(),
        title,
        created_by: person.unwrap_or_default().into(),
        worker: String::new(),
        state: ThreadState::Idle,
        run: None,
        work_item: None,
        prs: Vec::new(),
        created: now,
        updated: now,
        quick: false,
        expires: None,
        context: None,
        agent: None,
        imported: None,
        local: None,
        helper: None,
    };
    match app.spaces.insert(team, &thread).await {
        Ok(()) => {}
        Err(SpaceError::Refused(why)) => {
            // Fired before. If that stopped before its run started (a
            // restart, a new leader), it goes on: the message and the run
            // have IDs from the thread, so neither is made twice.
            match app.spaces.get::<Thread>(team, &id).await? {
                Some(t) if t.run.is_none() && t.state == ThreadState::Idle => {}
                Some(_) => return Ok(None),
                None => return Err(SpaceError::Refused(why)),
            }
        }
        Err(e) => return Err(e),
    }
    app.system_message_once(team, &id, &key_id("msg", &[&id, "fired"]), &text)
        .await?;
    let started = match &starter {
        Some(s) if matches!(may, MayStart::SignIn) => Err(refused(format!(
            "Ether could not check the Microsoft account of {} for more than three days. {} signs in to Ether again, then the next one starts",
            s.name, s.name
        ))),
        s => start_run_once(app, s.as_ref(), team, &id, key_id("run", &[&id, "fired"])).await,
    };
    if let Err(e) = started {
        let SpaceError::Refused(why) = e else {
            return Err(e);
        };
        app.add_message(
            team,
            &id,
            AuthorKind::System,
            "ether",
            "Ether",
            &format!("The run could not start: {why}"),
            None,
        )
        .await?;
        app.spaces
            .patch::<Thread>(team, &id, json!({"state": ThreadState::Failed}))
            .await?;
    }
    Ok(Some(id))
}

// ---- Times as text ----

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// A time in ms as RFC 3339 in UTC, for example `2026-12-20T10:00:00Z`.
pub fn iso_of(ms: u64) -> String {
    let secs = ms / 1000;
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

/// Parses an RFC 3339 time (`Z` or an offset, any fraction) into ms.
pub fn ms_of_iso(s: &str) -> Option<u64> {
    let b = s.as_bytes();
    if b.len() < 20 || b[4] != b'-' || b[7] != b'-' || b[13] != b':' || b[16] != b':' {
        return None;
    }
    let num = |r: std::ops::Range<usize>| s.get(r)?.parse::<i64>().ok();
    let (y, mo, d) = (num(0..4)?, num(5..7)?, num(8..10)?);
    let (h, mi, sec) = (num(11..13)?, num(14..16)?, num(17..19)?);
    let mut rest = &s[19..];
    let mut ms = 0i64;
    if let Some(frac) = rest.strip_prefix('.') {
        let n = frac.bytes().take_while(u8::is_ascii_digit).count();
        let digits = &frac[..n];
        let first3: String = digits.chars().chain("000".chars()).take(3).collect();
        ms = first3.parse().ok()?;
        rest = &frac[n..];
    }
    let offset = match rest {
        "Z" | "z" => 0,
        o if o.len() == 6 => {
            let sign = match &o[..1] {
                "+" => 1,
                "-" => -1,
                _ => return None,
            };
            sign * (o[1..3].parse::<i64>().ok()? * 60 + o[4..6].parse::<i64>().ok()?)
        }
        _ => return None,
    };
    let t =
        ((days_from_civil(y, mo, d) * 86_400 + h * 3600 + mi * 60 + sec) - offset * 60) * 1000 + ms;
    u64::try_from(t).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    const H: u64 = 3_600_000;
    const T: u64 = 4_102_444_800_000; // 2100-01-01T00:00:00Z
    const P: u64 = PAUSE_LIMIT_MS;

    #[test]
    fn not_due_before_its_time() {
        assert_eq!(due(H, T, &MissedRun::RunOnce, T - 1, P), None);
    }

    #[test]
    fn on_time_runs_once_whatever_the_policy() {
        for policy in [
            MissedRun::RunOnce,
            MissedRun::Skip,
            MissedRun::RunIfLate { within_ms: 1 },
            MissedRun::RunEach { cap: 5 },
        ] {
            let d = due(H, T, &policy, T + 30_000, P).unwrap();
            assert_eq!(d.runs, vec![T], "{policy:?}");
            assert!(!d.late);
            assert_eq!(d.next, T + H);
        }
        // A failover shorter than the pause limit is not a pause either.
        let d = due(H, T, &MissedRun::Skip, T + P, P).unwrap();
        assert_eq!((d.runs, d.late), (vec![T], false));
    }

    #[test]
    fn run_once_runs_one_time_for_all_missed_times() {
        // Paused from before T until T + 5.5 h: T .. T+5h passed.
        let now = T + 5 * H + H / 2;
        let d = due(H, T, &MissedRun::RunOnce, now, P).unwrap();
        assert_eq!(d.runs, vec![T + 5 * H]);
        assert_eq!(d.passed, 6);
        assert!(d.late);
        assert_eq!(d.next, T + 6 * H);
    }

    #[test]
    fn skip_runs_nothing_and_keeps_the_next_time() {
        let d = due(H, T, &MissedRun::Skip, T + 5 * H + H / 2, P).unwrap();
        assert!(d.runs.is_empty());
        assert!(d.late);
        assert_eq!(d.next, T + 6 * H);
    }

    #[test]
    fn run_if_late_looks_at_the_latest_missed_time() {
        let policy = MissedRun::RunIfLate { within_ms: 2 * H };
        // The latest missed time (T+5h) is 30 min old: run.
        let d = due(H, T, &policy, T + 5 * H + H / 2, P).unwrap();
        assert_eq!(d.runs, vec![T + 5 * H]);
        // A daily schedule whose only missed time is 3 h old: skip.
        let d = due(24 * H, T, &policy, T + 3 * H, P).unwrap();
        assert!(d.runs.is_empty());
        assert_eq!(d.next, T + 24 * H);
    }

    #[test]
    fn run_each_runs_the_latest_times_up_to_the_cap() {
        let now = T + 5 * H + H / 2;
        let d = due(H, T, &MissedRun::RunEach { cap: 3 }, now, P).unwrap();
        assert_eq!(d.runs, vec![T + 3 * H, T + 4 * H, T + 5 * H]);
        let d = due(H, T, &MissedRun::RunEach { cap: 10 }, now, P).unwrap();
        assert_eq!(d.runs.len(), 6);
        assert_eq!(d.runs[0], T);
        // A cap of 0 still runs the latest time.
        let d = due(H, T, &MissedRun::RunEach { cap: 0 }, now, P).unwrap();
        assert_eq!(d.runs, vec![T + 5 * H]);
    }

    #[test]
    fn late_events_are_delivered_or_dropped() {
        let deliver = LateEvent::DeliverLate;
        let drop = LateEvent::DropOlderThan { ms: H };
        assert_eq!(fate(&deliver, T, T + 1000, P), Fate::OnTime);
        assert_eq!(fate(&deliver, T, T + 10 * H, P), Fate::Late);
        assert_eq!(fate(&drop, T, T + 1000, P), Fate::OnTime);
        assert_eq!(fate(&drop, T, T + H / 2, P), Fate::Late);
        assert_eq!(fate(&drop, T, T + 2 * H, P), Fate::Drop);
        // An event "from the future" (clock difference) is on time.
        assert_eq!(fate(&drop, T + 1000, T, P), Fate::OnTime);
    }

    #[test]
    fn times_go_to_text_and_back() {
        assert_eq!(iso_of(T), "2100-01-01T00:00:00Z");
        assert_eq!(iso_of(0), "1970-01-01T00:00:00Z");
        assert_eq!(iso_of(1_798_761_599_000), "2026-12-31T23:59:59Z");
        assert_eq!(ms_of_iso("2100-01-01T00:00:00Z"), Some(T));
        assert_eq!(ms_of_iso("2026-12-31T23:59:59Z"), Some(1_798_761_599_000));
        assert_eq!(ms_of_iso("2100-01-01T00:00:00.5Z"), Some(T + 500));
        assert_eq!(ms_of_iso("2100-01-01T00:00:00.1234567Z"), Some(T + 123));
        assert_eq!(ms_of_iso("2100-01-01T01:00:00+01:00"), Some(T));
        assert_eq!(
            ms_of_iso("2024-02-29T12:00:00Z").map(iso_of).as_deref(),
            Some("2024-02-29T12:00:00Z")
        );
        assert_eq!(ms_of_iso("not a time"), None);
        assert_eq!(ms_of_iso("2100-01-01 00:00:00"), None);
    }
}
