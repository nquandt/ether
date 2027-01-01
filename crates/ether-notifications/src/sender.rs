//! What goes out, to whom and when: the leader of each space looks at its open
//! items, its cards that wait and its notices.

use std::collections::{HashMap, HashSet};

use ether_api::local::LATE_MS;
use ether_core::Core;
use ether_core::spaces::{Res, SpaceError};
use ether_data::model::{Cmd, DEPLOYMENT, Obj, Query};
use ether_data::notice::{About, Notice};
use ether_data::tool_types::{CardState, ToolCard};
use ether_data::types::{Agent, InboxItem, InboxKind, Person, Project, PushTo, Session};
use ether_data::util::is_seed;
use ether_http::projects::in_inbox;
use futures_util::future::join_all;
use serde_json::{Value, json};

use crate::news::{Fate, look};
use crate::web_push::{Sent, note, signer};
use crate::{DELAY_MS, Notifications};

/// The time between two tries of an item that did not go out.
const AGAIN_MS: u64 = 60_000;

/// What the state of the sender is for: no space is read again when nothing
/// changed in it.
#[derive(Default)]
pub(crate) struct Seen {
    /// The number of the last write that was looked at, for each space where
    /// nothing waits.
    quiet: HashMap<String, u64>,
    /// The next try of an item that did not go out everywhere.
    again: HashMap<String, u64>,
    /// The items, with their time, that a device has.
    done: HashSet<(String, u64, String)>,
}

/// The first line: what it is, and where.
fn heading(i: &InboxItem, agent: Option<&str>, project: Option<&str>) -> String {
    let who = agent.unwrap_or("An agent");
    let what = match i.kind {
        InboxKind::Question => format!("{who} asks"),
        InboxKind::Review => "Ready for review".into(),
        InboxKind::Failed => "A run failed".into(),
        InboxKind::Budget => "Budget".into(),
        InboxKind::Paused => "Ether was paused".into(),
        InboxKind::Certificate => "Certificate".into(),
        InboxKind::Problem => "Problem".into(),
        InboxKind::Join => "Request to join".into(),
    };
    match project {
        Some(p) => format!("{what} · {p}"),
        None => what,
    }
}

/// What goes out: an item of the Inbox, a card that waits for approval, or a
/// notice with its text.
enum What {
    Item(InboxItem),
    Card(ToolCard),
    Notice {
        n: Notice,
        space: String,
        title: String,
        body: String,
    },
}

impl What {
    fn id(&self) -> &str {
        match self {
            What::Item(i) => &i.id,
            What::Card(c) => &c.id,
            What::Notice { n, .. } => &n.id,
        }
    }

    /// The time from which it needs the person, if it does.
    fn due(&self) -> Option<u64> {
        match self {
            What::Item(i) => {
                let at = i.snoozed_until.unwrap_or(i.created);
                (i.resolved.is_none() && i.pushed.is_none_or(|p| p < at)).then_some(at)
            }
            // A card without a run is one that the person just made.
            What::Card(c) => {
                (c.state == CardState::Waiting && c.run.is_some() && c.pushed.is_none())
                    .then_some(c.created)
            }
            What::Notice { n, .. } => Some(n.at),
        }
    }

    fn is_for(&self, p: &Person, projects: &[Project]) -> bool {
        match self {
            What::Item(i) => in_inbox(i, p, projects),
            What::Card(c) => c.person == p.id,
            What::Notice { n, .. } => n.person == p.id,
        }
    }

    /// Whether a device of such a person wants it.
    fn is_wanted(&self, to: &PushTo) -> bool {
        match self {
            What::Notice { n, .. } => match n.about {
                About::Finished { .. } => to.finished,
                About::Asks { .. } | About::Quiet { .. } => true,
            },
            _ => true,
        }
    }

    fn heading(&self, agents: &[Agent], projects: &[Project]) -> String {
        let i = match self {
            What::Item(i) => i,
            What::Card(_) => return "Needs your approval".into(),
            What::Notice { title, .. } => return title.clone(),
        };
        let agent = agents.iter().find(|a| Some(&a.id) == i.agent.as_ref());
        let project = projects.iter().find(|p| Some(&p.id) == i.project.as_ref());
        heading(
            i,
            agent.map(|a| a.name.as_str()),
            project.map(|p| p.name.as_str()),
        )
    }

    fn title(&self) -> &str {
        match self {
            What::Item(i) => &i.title,
            What::Card(c) => &c.title,
            What::Notice { body, .. } => body,
        }
    }

    /// The page where the person can act on it.
    fn page(&self) -> String {
        match self {
            What::Item(InboxItem {
                space,
                thread: Some(t),
                ..
            })
            | What::Card(ToolCard {
                space, thread: t, ..
            }) => format!("/threads/{space}/{t}"),
            What::Item(_) => "/inbox".into(),
            What::Notice { n, space, .. } => format!("/threads/{space}/{}", n.thread),
        }
    }

    async fn mark(&self, app: &Core, space: &str, now: u64) -> Res<()> {
        let kind = match self {
            What::Item(_) => InboxItem::KIND,
            What::Card(_) => ToolCard::KIND,
            What::Notice { n, .. } => return app.spaces.delete::<Notice>(space, &n.id).await,
        };
        patch(app, space, kind, self.id(), json!({ "pushed": now })).await
    }
}

// ---- The sender ----

struct Reader {
    person: Person,
    devices: Vec<(String, PushTo)>,
}

/// The people with a device that takes notifications.
async fn readers(app: &Core, now: u64) -> Res<Vec<Reader>> {
    let mut by: HashMap<String, Vec<(String, PushTo)>> = HashMap::new();
    for s in app.spaces.every::<Session>(DEPLOYMENT, None).await? {
        if let Some(to) = s.push
            && s.expires > now
        {
            by.entry(s.person).or_default().push((s.id, to));
        }
    }
    let mut out = Vec::new();
    for (id, devices) in by {
        if let Some(person) = app.spaces.get::<Person>(DEPLOYMENT, &id).await?
            && !person.removed
            && !person.inactive
        {
            out.push(Reader { person, devices });
        }
    }
    Ok(out)
}

/// The items that the Inbox shows of a space.
pub(crate) async fn newest(app: &Core, space: &str) -> Res<Vec<InboxItem>> {
    app.spaces
        .first_q(
            space,
            Query::List {
                kind: InboxItem::KIND.into(),
                parent: None,
                after: None,
                after_id: None,
                limit: Some(200),
                desc: true,
            },
        )
        .await
}

/// Changes an object, if it is still there.
async fn patch(app: &Core, space: &str, kind: &str, id: &str, patch: Value) -> Res<()> {
    let cmd = Cmd::Patch {
        kind: kind.into(),
        id: id.into(),
        patch,
    };
    match app.spaces.write(space, cmd).await {
        Ok(_) | Err(SpaceError::Refused(_)) => Ok(()),
        Err(e) => Err(e),
    }
}

/// The device takes no notifications any more.
pub(crate) async fn forget(app: &Core, session: &str) -> Res<()> {
    let off = json!({ "push": null });
    patch(app, DEPLOYMENT, Session::KIND, session, off).await
}

impl Notifications {
    /// How many open items the Inbox of the person shows. Like the Inbox, it
    /// leaves out a personal space that no node holds now.
    async fn open_items(&self, p: &Person, projects: &[Project], now: u64) -> Option<usize> {
        let mut n = 0;
        for space in self.core.spaces_of(p).await.ok()? {
            let list = match newest(&self.core, &space).await {
                Err(SpaceError::Unavailable(_)) if space == p.space => continue,
                list => list.ok()?,
            };
            n += list
                .iter()
                .filter(|i| i.resolved.is_none() && i.snoozed_until.is_none_or(|t| t <= now))
                .filter(|i| in_inbox(i, p, projects))
                .count();
        }
        if let Ok(cards) = self.core.spaces.every::<ToolCard>(&p.space, None).await {
            n += cards
                .iter()
                .filter(|c| c.person == p.id)
                .filter(|c| matches!(c.state, CardState::Waiting | CardState::Failed))
                .count();
        }
        Some(n)
    }

    /// Sends what is due in the spaces that this node leads. A space that this
    /// node just lost does not stop the others.
    pub async fn tick(&self, now: u64) -> Res<()> {
        let app = &*self.core;
        let mut seen = self.seen.lock().await;
        let spaces = app.spaces.leading();
        seen.quiet.retain(|s, _| spaces.contains(s));
        seen.again.retain(|_, at| now < *at + LATE_MS);
        seen.done.retain(|(_, at, _)| now < *at + LATE_MS);
        let mut result = Ok(());
        for space in spaces.iter().filter(|s| *s != DEPLOYMENT) {
            match self.tick_space(space, &mut seen, now).await {
                Ok(()) | Err(SpaceError::Unavailable(_)) => {}
                Err(e) => result = Err(e),
            }
        }
        result
    }

    async fn tick_space(&self, space: &str, seen: &mut Seen, now: u64) -> Res<()> {
        let app = &*self.core;
        let seq = app.spaces.seq(space).await?;
        if seen.quiet.get(space) == Some(&seq) {
            return Ok(());
        }
        let mut waits = false;
        let mut out = Vec::new();
        let items = newest(app, space).await?.into_iter().map(What::Item);
        let cards = app.spaces.every::<ToolCard>(space, None).await?;
        for w in items.chain(cards.into_iter().map(What::Card)) {
            // The items of the demo are no work of a person.
            if is_seed(w.id()) {
                continue;
            }
            let Some(at) = w.due().filter(|at| now < at + LATE_MS) else {
                continue;
            };
            let from = seen.again.get(w.id()).copied().unwrap_or(0);
            if now < (at + DELAY_MS).max(from) {
                waits = true;
            } else {
                out.push((at, w));
            }
        }
        let mut notices = Vec::new();
        for n in app.spaces.every::<Notice>(space, None).await? {
            let from = seen.again.get(&n.id).copied().unwrap_or(0);
            if n.at + LATE_MS <= now {
                app.spaces.delete::<Notice>(space, &n.id).await?;
            } else if now < (n.at + DELAY_MS).max(from) {
                waits = true;
            } else {
                notices.push(n);
            }
        }
        if !notices.is_empty() {
            out.extend(self.news(space, notices, now).await?);
        }
        if !out.is_empty() {
            waits |= self.send_all(space, out, seen, now).await?;
        }
        if waits {
            seen.quiet.remove(space);
        } else {
            // A write after this read has a higher number.
            seen.quiet.insert(space.into(), seq);
        }
        Ok(())
    }

    /// The notices that are still news, with their text. The others go, unless
    /// their time comes later.
    async fn news(&self, space: &str, notices: Vec<Notice>, now: u64) -> Res<Vec<(u64, What)>> {
        let app = &*self.core;
        let readers = readers(app, now).await?;
        let Some(team) = app.deployment().await?.map(|d| d.team_space) else {
            return Ok(Vec::new());
        };
        let projects = app.spaces.every::<Project>(&team, None).await?;
        let mut out = Vec::new();
        for n in notices {
            let at = n.at;
            let mut w = What::Notice {
                n: n.clone(),
                space: space.into(),
                title: String::new(),
                body: String::new(),
            };
            // Most people have no such device: then nothing more is read.
            let reader = readers.iter().find(|r| {
                r.person.id == n.person
                    && app.can_see(&r.person, space, &team)
                    && r.devices.iter().any(|(_, to)| w.is_wanted(to))
            });
            let fate = match reader {
                Some(r) => look(self, space, &n, &r.person, &projects, now).await?,
                None => Fate::Drop,
            };
            match fate {
                Fate::Hold => {}
                Fate::Drop => w.mark(app, space, now).await?,
                Fate::Send { title: t, body: b } => {
                    if let What::Notice { title, body, .. } = &mut w {
                        (*title, *body) = (t, b);
                    }
                    out.push((at, w));
                }
            }
        }
        Ok(out)
    }

    /// Sends `items` of `space` to each device that must have them. True when
    /// one must go again.
    async fn send_all(
        &self,
        space: &str,
        items: Vec<(u64, What)>,
        seen: &mut Seen,
        now: u64,
    ) -> Res<bool> {
        let app = &*self.core;
        let readers = readers(app, now).await?;
        if readers.is_empty() {
            return Ok(false);
        }
        let Some(team) = app.deployment().await?.map(|d| d.team_space) else {
            return Ok(false);
        };
        let projects = app.spaces.every::<Project>(&team, None).await?;
        let agents = app.spaces.every::<Agent>(&team, None).await?;
        let key = signer(app).await?;
        let mut waits = false;
        for (at, w) in items {
            let title = w.heading(&agents, &projects);
            let id = w.id();
            let mut calls = Vec::new();
            for r in &readers {
                if !app.can_see(&r.person, space, &team) || !w.is_for(&r.person, &projects) {
                    continue;
                }
                let mine: Vec<_> = r
                    .devices
                    .iter()
                    .filter(|(s, to)| {
                        to.since <= at
                            && w.is_wanted(to)
                            && !seen.done.contains(&(id.into(), at, s.clone()))
                    })
                    .collect();
                if mine.is_empty() {
                    continue;
                }
                // A notice is not in the Inbox: the number stays.
                let open = match &w {
                    What::Notice { .. } => None,
                    _ => self.open_items(&r.person, &projects, now).await,
                };
                for (session, to) in mine {
                    let n = note(&to.origin, &title, w.title(), &w.page(), id, open);
                    let key = &key;
                    calls.push(async move { (session, self.services.send(key, to, id, &n).await) });
                }
            }
            if calls.is_empty() {
                // For nobody with a device: no write. When each device has it, the
                // mark was not written yet.
                let has = seen.done.iter().any(|(i, t, _)| i == id && *t == at);
                if !has && !matches!(w, What::Notice { .. }) {
                    continue;
                }
            }
            let mut again = false;
            for (session, sent) in join_all(calls).await {
                match sent {
                    Sent::Yes => {}
                    Sent::Gone => forget(app, session).await?,
                    Sent::Refused(why) => eprintln!("a notification was refused: {why}"),
                    Sent::Later(why) => {
                        eprintln!("a notification waits: {why}");
                        again = true;
                        continue;
                    }
                }
                seen.done.insert((id.into(), at, session.clone()));
            }
            if again {
                seen.again.insert(id.into(), now + AGAIN_MS);
                waits = true;
            } else {
                w.mark(app, space, now).await?;
            }
        }
        Ok(waits)
    }
}
