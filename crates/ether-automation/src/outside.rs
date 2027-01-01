//! New issues, work items and PRs from authors who are not trusted (see
//! [`ether_identity::authors`]). A trigger starts nothing for them. They wait on the
//! project's page: a person of the project starts one by hand or dismisses
//! it. The Inbox gets one line per project, however many wait.

use crate::Automation;
use crate::triggers::{Fired, PAUSE_LIMIT_MS, event_line, fire, repo_of, thread_id};
use ether_core::facts::Core;
use ether_core::spaces::{Res, SpaceError};
use ether_data::model::Cmd;
use ether_data::types::*;
use ether_data::util::{clip, iso_of, key_id};
use ether_git::events::{Author, HostEvent, one_line};
use ether_identity::authors::as_data;

/// So many checked items wait per project; the oldest leave first.
pub const MAX_OPEN: usize = 100;
/// The text of an item is cut here (bytes).
pub const BODY_MAX: usize = 16_000;
/// An item that was started or dismissed is remembered this long.
const KEEP_MS: u64 = 90 * 24 * 3_600_000;

pub fn item_id(project: &str, event: &str) -> String {
    key_id("out", &[project, event])
}

/// The event that `item` keeps.
pub fn event_of(item: &OutsideItem) -> HostEvent {
    HostEvent {
        id: item.event.clone(),
        kind: item.on,
        number: item.number,
        title: item.title.clone(),
        body: item.body.clone(),
        url: item.url.clone(),
        created: item.at,
        author: Author {
            login: item.author.clone(),
            id: item.author_id.clone(),
            bot: false,
        },
    }
}

/// Keeps an event for a person. `held` are the project's items; the new one
/// joins them. With [`MAX_OPEN`] newer ones waiting, an old event is left
/// out.
pub async fn hold(
    app: &Core,
    p: &Project,
    held: &mut Vec<OutsideItem>,
    ev: &HostEvent,
    unchecked: bool,
    now: u64,
) -> Res<()> {
    let waiting = held.iter().filter(|i| i.waits());
    if !unchecked
        && waiting.clone().count() >= MAX_OPEN
        && waiting.map(|i| i.at).min().is_some_and(|m| ev.created <= m)
    {
        return Ok(());
    }
    let item = OutsideItem {
        id: item_id(&p.id, &ev.id),
        space: p.space.clone(),
        project: p.id.clone(),
        event: ev.id.clone(),
        on: ev.kind,
        number: ev.number,
        title: clip(&ev.title, 500).into(),
        body: clip(&ev.body, BODY_MAX).into(),
        url: ev.url.clone(),
        author: one_line(&ev.author.login),
        author_id: ev.author.id.clone(),
        unchecked,
        at: ev.created,
        created: now,
        resolved: None,
        threads: Vec::new(),
    };
    match app.spaces.insert(&p.space, &item).await {
        // It is there already: another leader kept it.
        Ok(()) | Err(SpaceError::Refused(_)) => {}
        Err(e) => return Err(e),
    }
    held.push(item);
    Ok(())
}

/// Forgets what is too much or too old.
pub async fn prune(app: &Core, p: &Project, held: &mut Vec<OutsideItem>, now: u64) -> Res<()> {
    held.sort_by_key(|i| std::cmp::Reverse(i.at));
    let mut waiting = 0;
    let mut keep = Vec::new();
    for i in held.drain(..) {
        waiting += usize::from(i.waits());
        let too_many = i.waits() && waiting > MAX_OPEN;
        let too_old = i.resolved.is_some() && now.saturating_sub(i.created) > KEEP_MS;
        if too_many || too_old {
            let cmd = Cmd::Delete {
                kind: "outside".into(),
                id: i.id,
            };
            app.spaces.write(&p.space, cmd).await?;
        } else {
            keep.push(i);
        }
    }
    *held = keep;
    Ok(())
}

/// The one Inbox line of the project: how many items wait. It has no text
/// from outside. It goes when none waits, and comes back after a person
/// dismissed it only for a newer item.
pub async fn sync_line(app: &Core, p: &Project, held: &[OutsideItem], now: u64) -> Res<()> {
    if held.is_empty() {
        return Ok(());
    }
    // An author that Ether could not check is asked again for a while first.
    let shown: Vec<u64> = held
        .iter()
        .filter(|i| i.resolved.is_none())
        .map(|i| i.created + if i.unchecked { PAUSE_LIMIT_MS } else { 0 })
        .filter(|at| *at <= now)
        .collect();
    let id = key_id("ib", &[&p.space, "outside", &p.id]);
    let line = app.spaces.get::<InboxItem>(&p.space, &id).await?;
    let Some(newest) = shown.iter().max() else {
        if let Some(mut l) = line.filter(|l| l.resolved.is_none()) {
            l.resolved = Some(now);
            app.spaces.put(&p.space, &l).await?;
        }
        return Ok(());
    };
    let body = format!(
        "{} waiting from people who are not trusted authors of {}. No run started. Open the \
         project's settings to start a run or to dismiss them.",
        shown.len(),
        p.name
    );
    let fresh = InboxItem {
        effect: None,
        about: None,
        asker: None,
        pushed: None,
        resolved_by_pr: None,
        id,
        space: p.space.clone(),
        kind: InboxKind::Paused,
        project: Some(p.id.clone()),
        thread: None,
        run: None,
        agent: None,
        person: None,
        title: format!("Issues and PRs from outside: {}", p.name),
        body,
        options: Vec::new(),
        answer: None,
        resolved: None,
        snoozed_until: None,
        created: now,
    };
    match line {
        None => {
            app.inbox(fresh).await?;
        }
        Some(l) if l.resolved.is_some_and(|r| *newest > r) => {
            app.spaces.put(&p.space, &fresh).await?;
        }
        Some(mut l) if l.resolved.is_none() && l.body != fresh.body => {
            l.body = fresh.body;
            app.spaces.put(&p.space, &l).await?;
        }
        Some(_) => {}
    }
    Ok(())
}

/// A person starts the item by hand: one thread per trigger for its kind, as
/// that person. The agent gets the outside text marked as data, and the
/// thread's title (which names commits and PRs) has none of it.
pub async fn start(
    app: &Automation,
    p: &Project,
    item: &OutsideItem,
    triggers: &[Trigger],
    person: &Person,
) -> Res<Vec<String>> {
    let ev = event_of(item);
    let Some(repo) = repo_of(p, &ev.id) else {
        return Err(SpaceError::Refused(
            "the repository of this is not in the project any more".into(),
        ));
    };
    let mut out = Vec::new();
    for t in triggers.iter().filter(|t| t.on == item.on) {
        let id = thread_id(t, &ev.id);
        let text = format!(
            "{}\n\n{} from outside\n{}\n\nIts author ({}) is not a trusted author of this project. {} \
             started this run by hand.\n\n{}\n\nIt happened at {}.",
            t.task,
            event_line(&ev, &repo.name),
            ev.url,
            if item.author.is_empty() {
                "unknown"
            } else {
                &item.author
            },
            person.name,
            as_data(&format!("{}\n\n{}", ev.title, ev.body)),
            iso_of(ev.created),
        );
        let what = Fired {
            title: format!("{}: #{}", t.name, item.number),
            text,
            source: Some(ev.source(repo)),
        };
        fire(app, &p.space, p, Some(&person.id), id.clone(), what).await?;
        out.push(id);
    }
    Ok(out)
}
