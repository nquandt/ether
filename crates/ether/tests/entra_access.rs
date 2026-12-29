//! A company's people with no Microsoft Graph permission: the groups come
//! from the ID token, and from a new one that Ether makes with the person's
//! kept refresh token (a session renewal, a schedule). The fake has no
//! Graph. Also: an owner removes a person at once.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use ether::Node;
use ether::api::{MayStart, may_start};
use ether::triggers::{GitHosts, tick_with};
use ether_data::model::DEPLOYMENT;
use ether_data::types::{ActsAs, Message, Person, Run, Session, Thread, ThreadState};
use ether_mesh::node_id;
use ether_sign_in::entra_sign_in::GRACE_MS;
use ether_trust::{CertBody, ManualWall, Membership, OwnerKey, Spaces, TrustRoot};
use serde_json::{Value, json};
use tempfile::TempDir;

use crate::fake_entra::{self, ADMIN, Browser, F, USERS, next_person};
use crate::test_node;

const T0: u64 = 1_800_000_000;
const HOUR: u64 = 3600 * 1000;
const DAY: u64 = 24 * HOUR;
const DOWN: (u16, &str, &str) = (503, "temporarily_unavailable", "AADSTS90033: try later");
const EXPIRED: (u16, &str, &str) = (400, "invalid_grant", "AADSTS700082: it has expired");
const DISABLED: (u16, &str, &str) = (400, "invalid_grant", "AADSTS50057: it is disabled");

struct World {
    f: F,
    node: Node,
    base: String,
    /// Milliseconds that the node's clock is ahead.
    ahead: Arc<AtomicU64>,
    _tmp: TempDir,
}

impl World {
    async fn new() -> Self {
        let f = fake_entra::start().await;
        let tmp = TempDir::new().unwrap();
        let owner = OwnerKey::generate();
        let dir = tmp.path().join("node-1");
        let id = node_id(&dir).unwrap().to_string();
        let member = Membership {
            trust: TrustRoot {
                deployment: "dep-1".into(),
                owners: vec![owner.id()],
            },
            cert: owner.certify(&CertBody::new("dep-1", &id, "node-1", Spaces::All, T0)),
        };
        let mut cfg = test_node::config(tmp.path().join("referee"), vec!["default".into()]);
        cfg.slots = 0;
        cfg.scheduler = false;
        cfg.entra = Some(fake_entra::config(&f));
        let node = Node::start(&dir, &cfg, Some(member), ManualWall::new(T0))
            .await
            .unwrap();
        let ahead = Arc::new(AtomicU64::new(0));
        let a = ahead.clone();
        node.app()
            .set_clock(move || ether_data::util::now_ms() + a.load(Ordering::SeqCst));
        World {
            base: format!("http://{}", node.http()),
            f,
            node,
            ahead,
            _tmp: tmp,
        }
    }

    fn pass(&self, ms: u64) {
        self.ahead.fetch_add(ms, Ordering::SeqCst);
    }

    /// Signs a person in; gives the browser and the person's ID.
    async fn sign_in(&self, name: &str, group: &str) -> (Browser, String) {
        next_person(&self.f, &format!("sub-{name}"), name, &oid(name), group);
        let mut b = Browser::new(&self.base);
        b.sign_in().await.unwrap();
        let (_, me) = b.api("GET", "/me", None).await;
        (b, me["person"]["id"].as_str().unwrap().into())
    }

    fn groups(&self, name: &str, groups: &[&str]) {
        let mut f = self.f.lock().unwrap();
        f.directory.get_mut(&oid(name)).unwrap().2 = groups.iter().map(|g| (*g).into()).collect();
    }

    fn entra_says(&self, e: Option<(u16, &'static str, &'static str)>) {
        self.f.lock().unwrap().refresh_error = e;
    }

    fn renewed(&self) -> u32 {
        self.f.lock().unwrap().renewed
    }

    async fn may(&self, person: &str) -> MayStart {
        may_start(self.node.app(), person).await
    }

    fn no_mistakes(&self) {
        assert_eq!(self.f.lock().unwrap().log.errors, Vec::<String>::new());
    }
}

fn oid(name: &str) -> String {
    format!("oid-{name}")
}

async fn me(b: &mut Browser) -> Option<Value> {
    let (s, v) = b.api("GET", "/me", None).await;
    match s {
        200 => Some(v["person"].clone()),
        401 => None,
        s => panic!("{s}: {v}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_session_renews_with_no_graph_and_follows_the_groups() {
    let w = World::new().await;
    let (mut ana, _) = w.sign_in("ana", ADMIN).await;
    let (mut ben, _) = w.sign_in("ben", USERS).await;
    assert_eq!(me(&mut ana).await.unwrap()["owner"], true);
    assert_eq!(w.renewed(), 0);

    // A week of use, with no new sign-in: one new ID token a day.
    for day in 1..=7 {
        w.pass(DAY + 1);
        assert!(me(&mut ben).await.is_some(), "day {day}");
        assert!(me(&mut ben).await.is_some());
        assert_eq!(w.renewed(), day);
    }

    // Ana leaves the admin group: a member. Then Ben leaves both groups.
    w.groups("ana", &[USERS]);
    assert_eq!(me(&mut ana).await.unwrap()["owner"], false);
    w.groups("ana", &[ADMIN]);
    w.groups("ben", &[]);
    w.pass(DAY + 1);
    assert_eq!(me(&mut ana).await.unwrap()["owner"], true);
    assert!(me(&mut ben).await.is_none());
    let (_, people) = ana.api("GET", "/people", None).await;
    let gone = people
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["name"] == "ben");
    assert_eq!(gone.unwrap()["inactive"], true, "{people}");

    // Back in the group: he signs in again.
    let (mut ben, _) = w.sign_in("ben", USERS).await;
    assert_eq!(me(&mut ben).await.unwrap()["inactive"], false);
    w.no_mistakes();
}

#[tokio::test(flavor = "multi_thread")]
async fn an_outage_of_entra_signs_nobody_out_at_once_and_loses_no_account() {
    let w = World::new().await;
    let (mut ben, _) = w.sign_in("ben", USERS).await;
    let (mut ana, ana_id) = w.sign_in("ana", ADMIN).await;
    w.pass(DAY + 1);
    w.entra_says(Some(DOWN));
    assert!(me(&mut ana).await.is_some());
    // The next session does not wait for an answer of its own.
    assert!(me(&mut ben).await.is_some());
    assert_eq!(w.f.lock().unwrap().refresh_errors, 1);
    assert_eq!(w.may(&ana_id).await, MayStart::Yes);

    // It is back: the kept refresh token still works.
    w.entra_says(None);
    w.pass(16 * 60 * 1000);
    assert!(me(&mut ana).await.is_some());
    assert!(me(&mut ben).await.is_some());
    assert_eq!(w.renewed(), 2);

    // No answer for longer than the last one counts.
    w.entra_says(Some(DOWN));
    w.pass(GRACE_MS + 1);
    assert_eq!(w.may(&ana_id).await, MayStart::SignIn);
    assert!(me(&mut ana).await.is_none());
    w.no_mistakes();
}

/// An answer of Entra from a moment ago is good enough for a second device. It is
/// not for a person who is inactive since then: Entra is asked again.
#[tokio::test(flavor = "multi_thread")]
async fn a_fresh_answer_does_not_renew_an_inactive_person() {
    let w = World::new().await;
    let (mut phone, ben_id) = w.sign_in("ben", USERS).await;
    let (mut laptop, _) = w.sign_in("ben", USERS).await;
    let (mut tablet, _) = w.sign_in("ben", USERS).await;
    w.pass(DAY + 1);
    assert!(me(&mut phone).await.is_some());
    assert!(me(&mut laptop).await.is_some());
    assert_eq!(w.renewed(), 1, "one answer for both");

    w.groups("ben", &[]);
    let spaces = &w.node.app().spaces;
    let inactive = json!({"inactive": true});
    let done = spaces.patch::<Person>(DEPLOYMENT, &ben_id, inactive).await;
    done.unwrap();
    assert!(me(&mut tablet).await.is_none());
    assert_eq!(w.renewed(), 2);
    let left = spaces.list::<Session>(DEPLOYMENT, Some(&ben_id)).await;
    assert_eq!(left.unwrap().len(), 0);
    w.no_mistakes();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_schedule_checks_its_person_with_no_session() {
    let w = World::new().await;
    let (_, ana) = w.sign_in("ana", ADMIN).await;
    let (_, ben) = w.sign_in("ben", USERS).await;
    let (_, cy) = w.sign_in("cy", USERS).await;
    // Two weeks with nobody online: each start keeps the account fresh.
    for _ in 0..14 {
        w.pass(DAY);
        assert_eq!(w.may(&ben).await, MayStart::Yes);
    }
    // Out of the groups: the next start does not happen.
    w.groups("ben", &[]);
    assert_eq!(w.may(&ben).await, MayStart::No);
    // A disabled account, at once too.
    w.entra_says(Some(DISABLED));
    assert_eq!(w.may(&cy).await, MayStart::No);
    // Entra wants a new sign-in, long after the last one: the person is told.
    w.entra_says(Some(EXPIRED));
    assert_eq!(w.may(&ana).await, MayStart::SignIn);
    // They sign in: it goes on, also when the token is refused the same day.
    w.entra_says(None);
    let (_, again) = w.sign_in("ana", ADMIN).await;
    assert_eq!(again, ana);
    w.entra_says(Some(EXPIRED));
    assert_eq!(w.may(&ana).await, MayStart::Yes);
    w.no_mistakes();
}

/// A project with an agent and an hourly schedule that ana added. Gives the
/// project's ID and the first time of the schedule.
async fn scheduled(ana: &mut Browser) -> (String, u64) {
    let echo = json!({"name": "Echo", "kind": "echo", "models": ["echo"], "default_model": "echo"});
    let (s, v) = ana.api("POST", "/backends", Some(echo)).await;
    assert_eq!(s, 200, "{v}");
    let agent = json!({"name": "Fixer", "projects": [], "backend": v["id"]});
    let (s, a) = ana.api("POST", "/agents", Some(agent)).await;
    assert_eq!(s, 200, "{a}");
    let p = json!({"name": "App", "host": "github", "repo": "acme/app", "agent": a["id"]});
    let (s, p) = ana.api("POST", "/projects", Some(p)).await;
    assert_eq!(s, 200, "{p}");
    let id = p["id"].as_str().unwrap().to_string();
    let first = ether_data::util::now_ms() + DAY;
    let hourly = json!({"name": "Report", "task": "Write it", "every_minutes": 60, "first": first});
    let path = format!("/projects/{id}/schedules");
    let (s, v) = ana.api("POST", &path, Some(hourly)).await;
    assert_eq!(s, 200, "{v}");
    (id, first)
}

/// The one thread that the schedule starts at `at`, and what it says.
async fn fired(w: &World, at: u64) -> (Thread, String) {
    let app = w.node.app();
    let t = tick_with(app, at, &GitHosts).await.unwrap();
    assert_eq!(t.threads.len(), 1, "{t:?}");
    let id = &t.threads[0];
    let thread = app.spaces.get::<Thread>("default", id).await.unwrap();
    let said = app.spaces.list::<Message>("default", Some(id)).await;
    let said: Vec<String> = said.unwrap().into_iter().map(|m| m.body).collect();
    (thread.unwrap(), said.join("\n"))
}

/// A project that acts as an agent starts its schedules as the agent. The
/// person who added one may be signed out for long, or have no access: it
/// goes on, and Ether does not ask Entra about them.
#[tokio::test(flavor = "multi_thread")]
async fn a_schedule_of_an_agents_project_depends_on_no_person() {
    let w = World::new().await;
    let (mut ana, ana_id) = w.sign_in("ana", ADMIN).await;
    let (_, first) = scheduled(&mut ana).await;

    // Nobody signed in for a year, and Entra wants them to.
    w.entra_says(Some(EXPIRED));
    w.pass(365 * DAY);
    let (t, said) = fired(&w, first).await;
    let run = t.run.clone().unwrap_or_else(|| panic!("{said}"));
    let app = w.node.app();
    let run = app.spaces.get::<Run>("default", &run).await.unwrap();
    assert!(matches!(run.unwrap().acts_as, ActsAs::Agent { .. }));
    // The thread belongs to the project, not to a person.
    assert_eq!(t.person(), None);

    // The person left the company.
    w.entra_says(Some(DISABLED));
    assert_eq!(w.may(&ana_id).await, MayStart::No);
    let (t, said) = fired(&w, first + HOUR).await;
    assert!(t.run.is_some(), "{said}");
    assert_eq!(w.renewed(), 0);
    w.no_mistakes();
}

/// A personal project acts as its person. When they must sign in again, its
/// schedule makes a thread that says so, and no run.
#[tokio::test(flavor = "multi_thread")]
async fn a_schedule_of_a_personal_project_says_who_must_sign_in() {
    let w = World::new().await;
    let (mut ana, ana_id) = w.sign_in("ana", ADMIN).await;
    let (id, first) = scheduled(&mut ana).await;
    let mine = json!({"acts_as_owner": true});
    let (s, v) = ana
        .api("PATCH", &format!("/projects/{id}"), Some(mine))
        .await;
    assert_eq!(s, 200, "{v}");

    // Entra wants a new sign-in, and the last good check is old.
    w.entra_says(Some(EXPIRED));
    w.pass(GRACE_MS + DAY);
    let (t, said) = fired(&w, first).await;
    assert!(t.run.is_none());
    assert_eq!(t.state, ThreadState::Failed);
    assert_eq!(t.person(), Some(ana_id));
    assert!(said.contains("ana signs in to Ether again"), "{said}");
    w.no_mistakes();
}

#[tokio::test(flavor = "multi_thread")]
async fn an_owner_removes_a_person_at_once() {
    let w = World::new().await;
    let (mut ana, ana_id) = w.sign_in("ana", ADMIN).await;
    let (mut ben, ben_id) = w.sign_in("ben", USERS).await;
    let access = |id: &str| format!("/people/{id}/access");

    // Only an owner, and not themselves.
    let (s, _) = ben.api("DELETE", &access(&ana_id), None).await;
    assert_eq!(s, 403);
    let (s, _) = ana.api("DELETE", &access(&ana_id), None).await;
    assert_eq!(s, 400);
    let (s, _) = ana.api("DELETE", &access("p-none"), None).await;
    assert_eq!(s, 404);

    let (s, p) = ana.api("DELETE", &access(&ben_id), None).await;
    assert_eq!(s, 200, "{p}");
    assert_eq!(p["removed"], true);
    assert!(me(&mut ben).await.is_none());
    assert_eq!(w.may(&ben_id).await, MayStart::No);

    // Still in the group, but the sign-in is refused.
    next_person(&w.f, "sub-ben", "ben", &oid("ben"), USERS);
    let e = ben.sign_in().await.unwrap_err();
    assert!(e.contains("an owner removed you"), "{e}");
    assert!(me(&mut ben).await.is_none());

    let (s, _) = ben.api("PUT", &access(&ben_id), None).await;
    assert_eq!(s, 401);
    let (s, p) = ana.api("PUT", &access(&ben_id), None).await;
    assert_eq!(s, 200, "{p}");
    let (mut ben, again) = w.sign_in("ben", USERS).await;
    assert_eq!(again, ben_id);
    assert_eq!(me(&mut ben).await.unwrap()["inactive"], false);
    w.no_mistakes();
}
