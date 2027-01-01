//! The tests of the problems in the Inbox, as one program. They start no node:
//! they write the data that a feature writes, and tell the core what a service
//! said. The calls of the features, and the API of the Inbox, are in
//! `crates/ether-e2e/tests/problems.rs`.

use std::sync::{Arc, Mutex};

use ether_api::certs::NodeCert;
use ether_core::refusals::{Fault, keep};
use ether_data::model::{DEFAULT_SPACE, DEPLOYMENT};
use ether_data::types::{
    Agent, Backend, FeedAuth, GitConn, InboxItem, InboxKind, Person, PrivateFeed, ProblemCause,
};
use ether_data::util::{month_of, now_ms};
use ether_problems::{OpenProblem, Problems};
use ether_testkit::{Someone, TestCore, core, person, until};
use ether_trust::{CertBody, OwnerKey, Spaces};
use serde_json::json;
use tokio::sync::watch;

/// What the certificates say: the ones that end, or why nobody knows.
type Certs = Arc<Mutex<Result<Vec<NodeCert>, String>>>;

struct World {
    core: TestCore,
    problems: Arc<Problems>,
    certs: Certs,
    /// Ana and Cleo are owners, Ben is a member.
    ana: Someone,
    ben: Someone,
    cleo: Someone,
}

impl World {
    async fn new(name: &str) -> World {
        let core = core(name).await;
        let certs: Certs = Arc::new(Mutex::new(Ok(Vec::new())));
        let said = certs.clone();
        let ending = Arc::new(move || {
            let now = said.lock().unwrap().clone();
            Box::pin(async move { now }) as futures_util::future::BoxFuture<_>
        });
        World {
            problems: Problems::new(core.clone(), ending),
            certs,
            ana: person(&core, "Ana", true).await,
            ben: person(&core, "Ben", false).await,
            cleo: person(&core, "Cleo", true).await,
            core,
        }
    }

    async fn look(&self) {
        keep(&self.core).await.unwrap();
        self.problems.reconcile().await.unwrap();
    }

    /// The open items of `who`.
    async fn items(&self, who: &Person) -> Vec<InboxItem> {
        let mut all: Vec<InboxItem> = self.core.spaces.first(DEFAULT_SPACE, None).await.unwrap();
        all.retain(|i| i.person.as_ref() == Some(&who.id) && i.resolved.is_none());
        all
    }

    /// Who of Ana, Ben and Cleo has an open item.
    async fn told(&self) -> [bool; 3] {
        let has = async |p: &Person| match self.items(p).await.len() {
            0 => false,
            1 => true,
            n => panic!("{} has {n} items of one problem", p.name),
        };
        [
            has(&self.ana).await,
            has(&self.ben).await,
            has(&self.cleo).await,
        ]
    }

    async fn agent(&self, a: &Agent) {
        self.core.spaces.put(DEFAULT_SPACE, a).await.unwrap();
    }

    async fn conn(&self, id: &str, who: Option<&Person>, ended: bool) {
        let c: GitConn = serde_json::from_value(json!({"id": id, "host": "github",
            "auth": "pat", "login": "sam", "person": who.map(|p| &p.id), "ended": ended,
            "created": 1}))
        .unwrap();
        self.core.spaces.put(DEPLOYMENT, &c).await.unwrap();
    }
}

fn agent(stopped: bool, spent: i64) -> Agent {
    serde_json::from_value(
        json!({"id": "agent-forge", "space": DEFAULT_SPACE, "name": "Forge",
        "persona": "", "model": "m", "backend": "be-1", "projects": [], "budget_cents": 1000, "spent_cents": spent,
        "month": month_of(now_ms()), "stopped": stopped, "created": 1}),
    )
    .unwrap()
}

const NOBODY: [bool; 3] = [false; 3];
const OWNERS: [bool; 3] = [true, false, true];
const BEN: [bool; 3] = [false, true, false];

#[tokio::test]
async fn a_problem_is_one_item_for_each_person_who_can_correct_it() {
    let w = World::new("problems-who").await;
    w.look().await;
    assert_eq!(w.told().await, NOBODY);

    w.conn("git-ben", Some(&w.ben), false).await;
    w.look().await;
    assert_eq!(w.told().await, NOBODY, "GitHub refused nothing");
    w.core.refusals.status("git-ben", 401);
    w.look().await;
    w.look().await;
    assert_eq!(w.told().await, BEN);
    let item = w.items(&w.ben).await.remove(0);
    let about = item.about.unwrap();
    assert_eq!(about.cause, ProblemCause::GitConnection);
    assert_eq!(about.subject, "git-ben");
    assert_eq!(item.kind, InboxKind::Problem);

    // A good answer: the item closes, and a new refusal makes a new item.
    w.core.refusals.status("git-ben", 200);
    w.look().await;
    assert_eq!(w.told().await, NOBODY);
    w.core.refusals.status("git-ben", 401);
    w.look().await;
    assert_eq!(w.told().await, BEN);
    assert_ne!(w.items(&w.ben).await[0].id, item.id);

    // The connection is gone, and its fault goes too.
    let spaces = &w.core.spaces;
    spaces
        .delete::<GitConn>(DEPLOYMENT, "git-ben")
        .await
        .unwrap();
    w.look().await;
    assert_eq!(w.told().await, NOBODY);
    assert!(
        spaces
            .first::<Fault>(DEPLOYMENT, None)
            .await
            .unwrap()
            .is_empty()
    );
    let open = spaces.first::<OpenProblem>(DEPLOYMENT, None).await.unwrap();
    assert!(open.is_empty(), "{open:?}");
}

#[tokio::test]
async fn a_shared_problem_follows_who_is_an_owner_now() {
    let w = World::new("problems-owners").await;
    w.conn("git-bot", None, true).await;
    w.look().await;
    assert_eq!(w.told().await, OWNERS, "a sign-in that ended");

    // Ana puts hers away: it does not come back, and Cleo keeps hers.
    let own = w.items(&w.ana).await.remove(0);
    let done = json!({"resolved": now_ms()});
    let spaces = &w.core.spaces;
    spaces
        .patch::<InboxItem>(DEFAULT_SPACE, &own.id, done)
        .await
        .unwrap();
    w.look().await;
    assert_eq!(w.told().await, [false, false, true]);

    for (id, owner) in [(&w.cleo.id, false), (&w.ben.id, true)] {
        let patch = json!({"owner": owner});
        spaces.patch::<Person>(DEPLOYMENT, id, patch).await.unwrap();
    }
    w.look().await;
    assert_eq!(w.told().await, BEN);
    w.conn("git-bot", None, false).await;
    w.look().await;
    assert_eq!(w.told().await, NOBODY);
}

#[tokio::test]
async fn a_refused_model_and_a_refused_feed_say_what_to_correct() {
    let w = World::new("problems-model-feed").await;
    let be: Backend = serde_json::from_value(json!({"id": "be-mine", "name": "Claude",
        "kind": "anthropic", "person": w.ben.id, "default_model": "m", "models": ["m"],
        "has_secret": true, "created": 1}))
    .unwrap();
    let feed = PrivateFeed {
        id: "pf-company".into(),
        name: "Company".into(),
        host: "packages.example.com".into(),
        path: None,
        auth: FeedAuth::Bearer,
        user: None,
        ca: None,
        everywhere: true,
        projects: Vec::new(),
        created: 1,
    };
    w.core.spaces.put(DEPLOYMENT, &be).await.unwrap();
    w.core.spaces.put(DEPLOYMENT, &feed).await.unwrap();
    for id in ["be-mine", "pf-company"] {
        w.core.refusals.status(id, 401);
    }
    w.look().await;
    assert_eq!(w.told().await, [true; 3]);
    let of = async |p: &Person| w.items(p).await.remove(0);
    let (mine, shared) = (of(&w.ben).await, of(&w.ana).await);
    assert_eq!(mine.title, "Claude refused your key");
    assert_eq!(mine.about.unwrap().cause, ProblemCause::ModelSignIn);
    assert_eq!(
        shared.title,
        "The private feed Company refused its credential"
    );
    assert!(shared.body.contains("packages.example.com"));
    assert_eq!(shared.about.unwrap().cause, ProblemCause::PackageFeed);
}

#[tokio::test]
async fn an_agent_that_stopped_says_why() {
    let w = World::new("problems-agent").await;
    // The budget is used, and the agent still works.
    w.agent(&agent(false, 1000)).await;
    w.look().await;
    assert_eq!(w.told().await, NOBODY);
    w.agent(&agent(true, 1000)).await;
    w.look().await;
    assert_eq!(w.told().await, OWNERS);
    let item = w.items(&w.ana).await.remove(0);
    assert_eq!(item.kind, InboxKind::Budget);
    assert!(item.body.contains("$10.00 of $10.00"), "{}", item.body);
    assert_eq!(item.agent.as_deref(), Some("agent-forge"));

    // Stopped by an owner: another cause, so another item in its place.
    w.agent(&agent(true, 0)).await;
    w.look().await;
    assert_eq!(w.told().await, OWNERS);
    let item = w.items(&w.ana).await.remove(0);
    assert_eq!(item.about.unwrap().cause, ProblemCause::AgentStopped);

    // A node that stopped after it wrote the record left no item.
    let spaces = &w.core.spaces;
    spaces
        .delete::<InboxItem>(DEFAULT_SPACE, &item.id)
        .await
        .unwrap();
    w.look().await;
    assert_eq!(w.told().await, OWNERS);
    w.agent(&agent(false, 0)).await;
    w.look().await;
    assert_eq!(w.told().await, NOBODY);
}

#[tokio::test]
async fn a_certificate_that_ends_names_the_command_of_the_owner() {
    let w = World::new("problems-cert").await;
    let body = CertBody::new("dep-test", "node-9", "desk", Spaces::All, 1_800_000_000);
    let cert = NodeCert {
        node: "node-9".into(),
        name: "desk".into(),
        expires: 1_800_000_000_000,
        cert: OwnerKey::generate().certify(&body),
    };
    *w.certs.lock().unwrap() = Ok(vec![cert]);
    w.look().await;
    assert_eq!(w.told().await, OWNERS);
    let item = w.items(&w.ana).await.remove(0);
    assert_eq!(item.kind, InboxKind::Certificate);
    assert_eq!(item.title, "The certificate of desk ends on 2027-01-15");
    assert!(item.body.ends_with("renew --node node-9"), "{}", item.body);
    assert!(
        item.about.is_none(),
        "an older leader does not know a new cause"
    );

    // Nobody knows the certificates now: no item closes.
    *w.certs.lock().unwrap() = Err("the store does not answer".into());
    assert!(w.problems.reconcile().await.is_err());
    assert_eq!(w.told().await, OWNERS);
    *w.certs.lock().unwrap() = Ok(Vec::new());
    w.look().await;
    assert_eq!(w.told().await, NOBODY);
}

#[tokio::test]
async fn the_loop_looks_when_something_wakes_it_and_ends_with_the_node() {
    let w = World::new("problems-loop").await;
    let (stop, stopped) = watch::channel(false);
    let task = tokio::spawn(ether_problems::run(w.problems.clone(), stopped));
    w.agent(&agent(true, 0)).await;
    w.core.refusals.wake();
    until("the owners have an item", async || w.told().await == OWNERS).await;
    stop.send(true).unwrap();
    task.await.unwrap();
}
