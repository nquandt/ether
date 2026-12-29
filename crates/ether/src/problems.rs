//! Problems that a person must correct, as Inbox items: a Git connection, a
//! model sign-in or a private feed that its service refuses, an agent that stopped, an agent
//! that used its budget, and a node certificate that ends soon.
//!
//! - **Who sees one.** Only a person who can correct it: the person of a
//!   personal connection, else each owner. Each of them gets an item of
//!   their own, so a node of an earlier version, which knows only `person`,
//!   shows it to nobody else.
//! - **Once.** The leader of the deployment space compares what is wrong now
//!   with what the Inbox shows ([`reconcile`]). An open problem is one
//!   [`OpenProblem`], with the items that it made. A new item comes only
//!   when the cause went away and came back.
//! - **It closes by itself.** When the cause is gone, or the person can no
//!   longer correct it, the item closes.
//!
//! What a service refuses is known only when it is used. Each node hears the
//! answers of its own calls ([`Ear`]) and keeps the last refusal as a
//! [`Fault`] in the deployment space. A new credential (its secret is newer
//! than the refusal) or a good answer ends it.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::sync::watch;

use crate::app::App;
use ether_core::facts::Core;
use ether_core::spaces::Res;
use ether_data::model::DEPLOYMENT;
use ether_data::types::{
    Agent, Backend, BackendKind, GitAuth, GitConn, GitHost, InboxItem, InboxKind, Person,
    PrivateFeed, ProblemAbout, ProblemCause, Secret, obj,
};
use ether_data::util::{key_id, now_ms};

/// How often the leader looks for problems when nothing woke it.
pub const LOOK_EVERY: Duration = Duration::from_secs(15);

/// The same answer of a service is kept again after this time: another node
/// can have kept the opposite, or stored a new credential, in the meantime.
const KNOWN_FOR_MS: u64 = 60_000;

/// The last refusal of a connection's credential (kind `fault`), by the ID
/// of the connection. No secret and no text of the service.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Fault {
    pub id: String,
    pub at: u64,
}
obj!(Fault, "fault", sort: at);

/// A problem that is open now, and its Inbox items.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenProblem {
    /// From the cause and its subject: one at a time.
    pub id: String,
    pub since: u64,
    /// The space of the items.
    pub space: String,
    /// Each person with an item of this problem, and the item.
    pub items: Vec<(String, String)>,
}
obj!(OpenProblem, "openproblem", sort: since);

// ---- What the services answer ----

struct Heard {
    good: bool,
    at: u64,
    /// It is in the store.
    kept: bool,
}

/// What this node heard about the credentials of the connections.
#[derive(Default)]
pub struct Ctl {
    heard: Mutex<HashMap<String, Heard>>,
    wake: tokio::sync::Notify,
    /// One look at a time.
    looking: tokio::sync::Mutex<()>,
}

impl Ctl {
    /// Looks for problems at once.
    pub fn wake(&self) {
        self.wake.notify_one();
    }

    /// The service took (`good`) or refused the credential of `subject`.
    pub fn hear(&self, subject: &str, good: bool, at: u64) {
        let mut heard = self.heard.lock().expect("lock");
        let known = heard
            .get(subject)
            .is_some_and(|h| h.good == good && at < h.at + KNOWN_FOR_MS);
        if known {
            return;
        }
        let new = Heard {
            good,
            at,
            kept: false,
        };
        heard.insert(subject.into(), new);
        drop(heard);
        self.wake();
    }

    /// The status of an answer to a call with the credential of `subject`. Only
    /// 401 says that the credential itself is refused; a 403 or a 404 is about
    /// what it may do.
    fn status(&self, subject: &str, status: u16) {
        match status {
            401 => self.hear(subject, false, now_ms()),
            200..300 => self.hear(subject, true, now_ms()),
            _ => {}
        }
    }

    /// `subject` has a new credential: what was heard is about the old one.
    pub fn renewed(&self, subject: &str) {
        self.heard.lock().expect("lock").remove(subject);
        self.wake();
    }

    fn not_kept(&self) -> Vec<(String, bool, u64)> {
        let heard = self.heard.lock().expect("lock");
        heard
            .iter()
            .filter(|(_, h)| !h.kept)
            .map(|(k, h)| (k.clone(), h.good, h.at))
            .collect()
    }

    fn kept(&self, subject: &str, at: u64) {
        if let Some(h) = self.heard.lock().expect("lock").get_mut(subject)
            && h.at == at
        {
            h.kept = true;
        }
    }
}

impl ether_feeds::Problems for Ctl {
    fn answered(&self, feed: &str, status: u16) {
        self.status(feed, status);
    }

    fn changed(&self) {
        self.wake();
    }
}

/// Hears the answers of the calls with one connection's credential.
#[derive(Clone)]
pub struct Ear {
    ctl: Arc<Ctl>,
    subject: String,
}

impl Ear {
    pub fn new(app: &App, subject: &str) -> Self {
        Ear {
            ctl: app.problems.clone(),
            subject: subject.into(),
        }
    }

    /// For a client of a Git host.
    pub fn hears(self) -> ether_git::hosts::Ear {
        Arc::new(move |status| self.status(status))
    }

    /// The status of an answer.
    pub fn status(&self, status: u16) {
        self.ctl.status(&self.subject, status);
    }
}

/// Keeps what this node heard, so the leader sees it.
pub async fn keep(app: &App) -> Res<()> {
    for (subject, good, at) in app.problems.not_kept() {
        let old = app.spaces.get::<Fault>(DEPLOYMENT, &subject).await?;
        match (good, old) {
            (true, Some(_)) => app.spaces.delete::<Fault>(DEPLOYMENT, &subject).await?,
            (true, None) => {}
            (false, _) => {
                let f = Fault {
                    id: subject.clone(),
                    at,
                };
                app.spaces.put(DEPLOYMENT, &f).await?;
            }
        }
        app.problems.kept(&subject, at);
    }
    Ok(())
}

// ---- What is wrong now ----

/// A problem as it is now.
struct Problem {
    /// None: a certificate. A leader of an earlier version does not know a
    /// new cause and could then not close the item; the kind says enough.
    cause: Option<ProblemCause>,
    subject: String,
    /// The one person who can correct it; none: each owner.
    person: Option<String>,
    agent: Option<String>,
    kind: InboxKind,
    title: String,
    body: String,
}

/// The credential of `subject` was refused, and it is still the same one.
async fn faulty(app: &Core, faults: &[Fault], subject: &str) -> Res<bool> {
    let Some(f) = faults.iter().find(|f| f.id == subject) else {
        return Ok(false);
    };
    let secret = app.spaces.get::<Secret>(DEPLOYMENT, subject).await?;
    Ok(secret.is_none_or(|s| s.created <= f.at))
}

/// The connection whose refused credential `new` replaces: the same account
/// of the same person on the same host. The caller keeps its ID, so the
/// problem closes and nothing points to a dead connection.
pub async fn replaced_git(app: &Core, new: &GitConn) -> Res<Option<String>> {
    let faults = app.spaces.list::<Fault>(DEPLOYMENT, None).await?;
    for c in app.spaces.list::<GitConn>(DEPLOYMENT, None).await? {
        let same = (c.host, c.auth, &c.login, &c.org, &c.person, &c.app_id)
            == (
                new.host,
                new.auth,
                &new.login,
                &new.org,
                &new.person,
                &new.app_id,
            );
        if same && faulty(app, &faults, &c.id).await? {
            return Ok(Some(c.id));
        }
    }
    Ok(None)
}

/// The model whose refused key `new` replaces: the same service and person,
/// and the same name if several were refused. The caller keeps its ID, so
/// the agents and threads that use it go on.
pub async fn replaced_backend(app: &Core, new: &Backend) -> Res<Option<Backend>> {
    let faults = app.spaces.list::<Fault>(DEPLOYMENT, None).await?;
    let mut refused = Vec::new();
    for b in app.spaces.list::<Backend>(DEPLOYMENT, None).await? {
        let same = (b.kind, &b.person, &b.base_url, &b.provider)
            == (new.kind, &new.person, &new.base_url, &new.provider);
        if same && b.has_secret && faulty(app, &faults, &b.id).await? {
            refused.push(b);
        }
    }
    let named = refused.iter().position(|b| b.name == new.name);
    Ok(match (named, refused.len()) {
        (Some(i), _) => Some(refused.swap_remove(i)),
        (None, 1) => refused.pop(),
        _ => None,
    })
}

fn git_problem(c: &GitConn) -> Problem {
    let host = match c.host {
        GitHost::Github => "GitHub",
        GitHost::AzureDevops => "Azure DevOps",
    };
    let (title, body) = match (&c.person, c.auth) {
        (Some(_), GitAuth::User) => (
            format!("Your {host} sign-in ended"),
            format!(
                "{host} no longer takes the sign-in of {}. Your threads and changes are safe. Runs that need {host} fail until you connect again.",
                c.login
            ),
        ),
        (Some(_), _) => (
            format!("{host} refused your token"),
            format!(
                "The token of {} expired or was removed. Your threads and changes are safe. Runs that need {host} fail until you connect again.",
                c.login
            ),
        ),
        (None, _) => (
            format!("{host} refused the shared connection"),
            format!(
                "The connection {} expired or was removed on {host}. Threads and changes are safe. Agents cannot read or push until you connect it again.",
                c.login
            ),
        ),
    };
    Problem {
        cause: Some(ProblemCause::GitConnection),
        subject: c.id.clone(),
        person: c.person.clone(),
        agent: None,
        kind: InboxKind::Problem,
        title,
        body,
    }
}

fn feed_problem(f: &PrivateFeed) -> Problem {
    Problem {
        cause: Some(ProblemCause::PackageFeed),
        subject: f.id.clone(),
        person: None,
        agent: None,
        kind: InboxKind::Problem,
        title: format!("The private feed {} refused its credential", f.name),
        body: format!(
            "The credential for {} expired or was removed. Threads are safe. Runs cannot get packages from this feed until you give a new credential.",
            f.host
        ),
    }
}

fn model_problem(b: &Backend) -> Problem {
    let mine = b.person.is_some();
    let login = matches!(b.kind, BackendKind::GithubCopilot | BackendKind::PiLogin);
    let (title, body) = match (mine, login) {
        (true, true) => (
            format!("Your {} sign-in ended", b.name),
            format!(
                "{} no longer takes your sign-in. Your threads are safe. Runs with this model fail until you sign in again.",
                b.name
            ),
        ),
        (true, false) => (
            format!("{} refused your key", b.name),
            "The key expired or was removed. Your threads are safe. Runs with this model fail until you add a new key.".into(),
        ),
        (false, _) => (
            format!("{} refused its shared key", b.name),
            "The model's service no longer takes the key or the identity of Ether. Threads are safe. Agents that use this model fail until you correct it.".into(),
        ),
    };
    Problem {
        cause: Some(ProblemCause::ModelSignIn),
        subject: b.id.clone(),
        person: b.person.clone(),
        agent: None,
        kind: InboxKind::Problem,
        title,
        body,
    }
}

fn money(cents: i64) -> String {
    format!("${:.2}", cents as f64 / 100.0)
}

/// The agent used its budget of the month `month`.
pub fn over_budget(a: &Agent, month: &str) -> bool {
    a.month == month && a.spent_cents >= a.budget_cents
}

fn agent_problem(a: &Agent, month: &str) -> Problem {
    let (cause, kind, title, body) = if over_budget(a, month) {
        (
            ProblemCause::BudgetUsed,
            InboxKind::Budget,
            format!("{} used its budget and stopped", a.name),
            format!(
                "It used {} of {} this month. Its threads and changes are safe. It starts again when you raise the budget.",
                money(a.spent_cents),
                money(a.budget_cents)
            ),
        )
    } else {
        (
            ProblemCause::AgentStopped,
            InboxKind::Problem,
            format!("{} is stopped", a.name),
            "It starts no work, and its runs stopped. Its threads and changes are safe. It works again when you resume it.".into(),
        )
    };
    Problem {
        cause: Some(cause),
        subject: a.id.clone(),
        person: None,
        agent: Some(a.id.clone()),
        kind,
        title,
        body,
    }
}

/// The command is a line of its own: the web app shows it with a copy
/// button.
fn certificate_problem(c: &ether_api::certs::NodeCert) -> Problem {
    let day = crate::certs::day(c.expires);
    Problem {
        cause: None,
        subject: c.node.clone(),
        person: None,
        agent: None,
        kind: InboxKind::Certificate,
        title: format!("The certificate of {} ends on {day}", c.name),
        body: format!(
            "After that day, {} cannot work with the other nodes. Its data stays safe. Renew the certificate on the computer that has the owner key. The node takes it by itself.\n\nether owner --dir <owner-folder> renew --node {}",
            c.name, c.node
        ),
    }
}

async fn wrong_now(app: &App, team: &str, month: &str) -> Res<Vec<Problem>> {
    let faults = app.spaces.list::<Fault>(DEPLOYMENT, None).await?;
    let conns = app.spaces.list::<GitConn>(DEPLOYMENT, None).await?;
    let backends = app.spaces.list::<Backend>(DEPLOYMENT, None).await?;
    let feeds = app.spaces.list::<PrivateFeed>(DEPLOYMENT, None).await?;
    let mut out = Vec::new();
    for f in &feeds {
        if faulty(app, &faults, &f.id).await? {
            out.push(feed_problem(f));
        }
    }
    for c in &conns {
        if c.ended || faulty(app, &faults, &c.id).await? {
            out.push(git_problem(c));
        }
    }
    for b in &backends {
        if faulty(app, &faults, &b.id).await? {
            out.push(model_problem(b));
        }
    }
    for f in &faults {
        let known = conns.iter().any(|c| c.id == f.id)
            || backends.iter().any(|b| b.id == f.id)
            || feeds.iter().any(|p| p.id == f.id);
        if !known {
            app.spaces.delete::<Fault>(DEPLOYMENT, &f.id).await?;
        }
    }
    let ending = crate::certs::ending(app)
        .await
        .map_err(ether_core::spaces::SpaceError::Unavailable)?;
    out.extend(ending.iter().map(certificate_problem));
    for a in app.spaces.list::<Agent>(team, None).await? {
        if a.stopped {
            out.push(agent_problem(&a, month));
        }
    }
    Ok(out)
}

// ---- The Inbox ----

fn problem_id(p: &Problem) -> String {
    let cause = match p.cause {
        Some(c) => serde_json::to_string(&c).expect("causes serialize"),
        None => "certificate".into(),
    };
    key_id("pb", &[&cause, &p.subject])
}

/// Closes an item that no person closed.
async fn close(app: &Core, space: &str, id: &str, now: u64) -> Res<()> {
    match app.spaces.get::<InboxItem>(space, id).await? {
        Some(i) if i.resolved.is_none() => {
            app.spaces
                .patch::<InboxItem>(space, id, json!({"resolved": now}))
                .await
        }
        _ => Ok(()),
    }
}

/// Makes the Inbox say what is wrong now: a new item for each new problem
/// and person, and no open item for a problem that is gone. Only the leader
/// of the deployment space calls it.
pub async fn reconcile(app: &App) -> Res<()> {
    let _one = app.problems.looking.lock().await;
    let Some(team) = app.deployment().await?.map(|d| d.team_space) else {
        return Ok(());
    };
    let now = now_ms();
    let wrong = wrong_now(app, &team, &crate::runner::month_of(now)).await?;
    let owners: Vec<String> = app
        .spaces
        .list::<Person>(DEPLOYMENT, None)
        .await?
        .into_iter()
        .filter(|p| p.owner && !p.inactive && !p.removed)
        .map(|p| p.id)
        .collect();
    let mut open = app.spaces.list::<OpenProblem>(DEPLOYMENT, None).await?;
    for p in wrong {
        let id = problem_id(&p);
        let old = open
            .iter()
            .position(|o| o.id == id)
            .map(|i| open.swap_remove(i));
        let mut rec = old.clone().unwrap_or_else(|| OpenProblem {
            id: id.clone(),
            since: now,
            space: team.clone(),
            items: Vec::new(),
        });
        let who = match &p.person {
            Some(x) => vec![x.clone()],
            None => owners.clone(),
        };
        for (_, item) in rec.items.iter().filter(|(x, _)| !who.contains(x)) {
            close(app, &rec.space, item, now).await?;
        }
        rec.items.retain(|(x, _)| who.contains(x));
        for person in who {
            if !rec.items.iter().any(|(x, _)| *x == person) {
                let item = key_id("ib", &[&id, &rec.since.to_string(), &person]);
                rec.items.push((person, item));
            }
        }
        // First the record: an item without a record would never close.
        if old.as_ref() != Some(&rec) {
            app.spaces.put(DEPLOYMENT, &rec).await?;
        }
        // At each look: a node that stopped after the record made no item.
        for (person, item) in &rec.items {
            if app
                .spaces
                .get::<InboxItem>(&rec.space, item)
                .await?
                .is_none()
            {
                app.inbox(item_of(&p, &rec, person, item)).await?;
            }
        }
    }
    for gone in open {
        for (_, item) in &gone.items {
            close(app, &gone.space, item, now).await?;
        }
        app.spaces
            .delete::<OpenProblem>(DEPLOYMENT, &gone.id)
            .await?;
    }
    Ok(())
}

fn item_of(p: &Problem, rec: &OpenProblem, person: &str, id: &str) -> InboxItem {
    InboxItem {
        id: id.into(),
        space: rec.space.clone(),
        kind: p.kind,
        project: None,
        thread: None,
        run: None,
        agent: p.agent.clone(),
        person: Some(person.into()),
        title: p.title.clone(),
        body: p.body.clone(),
        options: Vec::new(),
        answer: None,
        resolved: None,
        snoozed_until: None,
        created: rec.since,
        effect: None,
        about: p.cause.map(|cause| ProblemAbout {
            cause,
            subject: p.subject.clone(),
        }),
        asker: None,
        pushed: None,
    }
}

/// The work of a node: it keeps what it heard, and the leader of the
/// deployment space looks for problems when something woke it and every
/// [`LOOK_EVERY`].
pub async fn run(app: Arc<App>, mut stopped: watch::Receiver<bool>) {
    let mut timer = tokio::time::interval(LOOK_EVERY);
    timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            _ = timer.tick() => {}
            _ = app.problems.wake.notified() => {}
            _ = stopped.changed() => return,
        }
        let work = async {
            keep(&app).await?;
            if app.spaces.leads(DEPLOYMENT) {
                reconcile(&app).await?;
            }
            Ok::<(), ether_core::spaces::SpaceError>(())
        };
        // Without the store now: the next turn does it.
        if let Err(e) = work.await {
            app.spaces.log_failed("the problems of the Inbox", &e);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_change_of_the_answer_is_kept_once() {
        let c = Ctl::default();
        c.hear("git_1", true, 10);
        assert_eq!(c.not_kept(), [("git_1".to_string(), true, 10)]);
        c.kept("git_1", 10);
        c.hear("git_1", true, 20);
        assert!(c.not_kept().is_empty(), "good again: nothing new");
        c.hear("git_1", false, 30);
        assert_eq!(c.not_kept(), [("git_1".to_string(), false, 30)]);
        c.hear("git_1", false, 40);
        c.kept("git_1", 30);
        assert!(c.not_kept().is_empty(), "refused again: nothing new");
        c.hear("git_1", true, 50);
        c.kept("git_1", 50);
        // Another node can have kept a refusal since.
        c.hear("git_1", true, 50 + KNOWN_FOR_MS);
        assert_eq!(c.not_kept().len(), 1);
    }

    #[test]
    fn a_new_credential_is_heard_from_the_start() {
        let c = Ctl::default();
        c.hear("git_1", false, 10);
        c.kept("git_1", 10);
        c.renewed("git_1");
        c.hear("git_1", false, 20);
        assert_eq!(c.not_kept(), [("git_1".to_string(), false, 20)]);
    }
}
