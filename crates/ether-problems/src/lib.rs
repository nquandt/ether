//! Problems that a person must correct, as Inbox items: a Git connection, a
//! model sign-in or a private feed that its service refuses, an agent that stopped, an agent
//! that used its budget, and a node certificate that ends soon.
//!
//! - **Who sees one.** Only a person who can correct it: the person of a
//!   personal connection, else each owner. Each of them gets an item of
//!   their own, so a node of an earlier version, which knows only `person`,
//!   shows it to nobody else.
//! - **Once.** The leader of the deployment space compares what is wrong now
//!   with what the Inbox shows ([`Problems::reconcile`]). An open problem is one
//!   [`OpenProblem`], with the items that it made. A new item comes only
//!   when the cause went away and came back.
//! - **It closes by itself.** When the cause is gone, or the person can no
//!   longer correct it, the item closes.
//!
//! Which credentials a service refused is in [`ether_core::refusals`].

use std::sync::Arc;
use std::time::Duration;

use futures_util::future::BoxFuture;
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::sync::{Mutex, watch};

use ether_api::certs::NodeCert;
use ether_core::facts::Core;
use ether_core::refusals::{Fault, faulty, keep};
use ether_core::spaces::{Res, SpaceError};
use ether_data::model::DEPLOYMENT;
use ether_data::types::{
    Agent, Backend, BackendKind, GitAuth, GitConn, GitHost, InboxItem, InboxKind, Person,
    PrivateFeed, ProblemAbout, ProblemCause, obj,
};
use ether_data::util::{day_of, key_id, month_of, now_ms};

/// How often the leader looks for problems when nothing woke it.
pub const LOOK_EVERY: Duration = Duration::from_secs(15);

/// The certificates of the nodes that end soon, or that ended not long ago.
/// An error is its reason: the look then changes no item.
pub type Ending = Arc<dyn Fn() -> BoxFuture<'static, Result<Vec<NodeCert>, String>> + Send + Sync>;

/// The look for problems of this node.
pub struct Problems {
    core: Arc<Core>,
    ending: Ending,
    /// One look at a time.
    looking: Mutex<()>,
}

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

fn agent_problem(a: &Agent, month: &str) -> Problem {
    let (cause, kind, title, body) = if a.over_budget(month) {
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
fn certificate_problem(c: &NodeCert) -> Problem {
    let day = day_of(c.expires);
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

impl Problems {
    async fn wrong_now(&self, team: &str, month: &str) -> Res<Vec<Problem>> {
        let app = &self.core;
        let faults = app.spaces.every::<Fault>(DEPLOYMENT, None).await?;
        let conns = app.spaces.every::<GitConn>(DEPLOYMENT, None).await?;
        let backends = app.spaces.every::<Backend>(DEPLOYMENT, None).await?;
        let feeds = app.spaces.every::<PrivateFeed>(DEPLOYMENT, None).await?;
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
        let ending = (self.ending)().await.map_err(SpaceError::Unavailable)?;
        out.extend(ending.iter().map(certificate_problem));
        for a in app.spaces.every::<Agent>(team, None).await? {
            if a.stopped {
                out.push(agent_problem(&a, month));
            }
        }
        Ok(out)
    }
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

impl Problems {
    pub fn new(core: Arc<Core>, ending: Ending) -> Arc<Problems> {
        Arc::new(Problems {
            core,
            ending,
            looking: Mutex::default(),
        })
    }

    /// Makes the Inbox say what is wrong now: a new item for each new problem
    /// and person, and no open item for a problem that is gone. Only the leader
    /// of the deployment space calls it.
    pub async fn reconcile(&self) -> Res<()> {
        let app = &self.core;
        let _one = self.looking.lock().await;
        let Some(team) = app.deployment().await?.map(|d| d.team_space) else {
            return Ok(());
        };
        let now = now_ms();
        let wrong = self.wrong_now(&team, &month_of(now)).await?;
        let owners: Vec<String> = app
            .spaces
            .every::<Person>(DEPLOYMENT, None)
            .await?
            .into_iter()
            .filter(|p| p.owner && !p.inactive && !p.removed)
            .map(|p| p.id)
            .collect();
        let mut open = app.spaces.every::<OpenProblem>(DEPLOYMENT, None).await?;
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
        resolved_by_pr: None,
    }
}

/// The work of a node: it keeps what it heard, and the leader of the
/// deployment space looks for problems when something woke it and every
/// [`LOOK_EVERY`].
pub async fn run(problems: Arc<Problems>, mut stopped: watch::Receiver<bool>) {
    let app = &problems.core;
    let mut timer = tokio::time::interval(LOOK_EVERY);
    timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            _ = timer.tick() => {}
            _ = app.refusals.woken() => {}
            _ = stopped.changed() => return,
        }
        let work = async {
            keep(app).await?;
            if app.spaces.leads(DEPLOYMENT) {
                problems.reconcile().await?;
            }
            Ok::<(), SpaceError>(())
        };
        // Without the store now: the next turn does it.
        if let Err(e) = work.await {
            app.spaces.log_failed("the problems of the Inbox", &e);
        }
    }
}
