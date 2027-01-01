//! A company's people with no Microsoft Graph permission: the groups come
//! from the ID token, and from a new one that Ether makes with the person's
//! kept refresh token (a session renewal, a schedule). The fake has no
//! Graph. Also: an owner removes a person at once.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use ether_core::people::SESSION_COOKIE;
use ether_data::model::DEPLOYMENT;
use ether_data::types::{Person, Session};
use ether_data::util::sha256_hex;
use ether_people::{MayStart, may_start};
use ether_sign_in::entra_sign_in::GRACE_MS;
use ether_testkit::fake_entra::{self, ADMIN, Browser, F, Hold, USERS, next_person};
use serde_json::{Value, json};

use crate::world::Site;

/// Turns a hang into a failure. No wait comes near it.
const GUARD: Duration = Duration::from_secs(60);
const DAY: u64 = 24 * 3600 * 1000;
const DOWN: (u16, &str, &str) = (503, "temporarily_unavailable", "AADSTS90033: try later");
const EXPIRED: (u16, &str, &str) = (400, "invalid_grant", "AADSTS700082: it has expired");
const DISABLED: (u16, &str, &str) = (400, "invalid_grant", "AADSTS50057: it is disabled");

struct World {
    f: F,
    site: Site,
    /// Milliseconds that the clock is ahead.
    ahead: Arc<AtomicU64>,
}

impl World {
    /// `name` is the name of the node: each test has its own.
    async fn new(name: &str) -> Self {
        let f = fake_entra::start().await;
        let site = Site::of_company(name, &fake_entra::config(&f)).await;
        let ahead = Arc::new(AtomicU64::new(0));
        let a = ahead.clone();
        site.core
            .set_clock(move || ether_data::util::now_ms() + a.load(Ordering::SeqCst));
        World { f, site, ahead }
    }

    fn pass(&self, ms: u64) {
        self.ahead.fetch_add(ms, Ordering::SeqCst);
    }

    /// Signs a person in; gives the browser and the person's ID.
    async fn sign_in(&self, name: &str, group: &str) -> (Browser, String) {
        next_person(&self.f, &format!("sub-{name}"), name, &oid(name), group);
        let mut b = Browser::new(&self.site.base);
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
        may_start(&self.site.people, person).await
    }

    /// A request with a session that the browser does not have any more.
    async fn signed(&self, method: &str, path: &str, token: &str) -> (u16, String) {
        let url = format!("{}/api/v1{path}", self.site.base);
        let r = reqwest::Client::new()
            .request(method.parse().unwrap(), url)
            .header("cookie", format!("{SESSION_COOKIE}={token}"));
        let r = r.send().await.unwrap();
        (r.status().as_u16(), r.text().await.unwrap())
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
    let w = World::new("entra-renew").await;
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
    let w = World::new("entra-outage").await;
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
    let w = World::new("entra-fresh").await;
    let (mut phone, ben_id) = w.sign_in("ben", USERS).await;
    let (mut laptop, _) = w.sign_in("ben", USERS).await;
    let (mut tablet, _) = w.sign_in("ben", USERS).await;
    w.pass(DAY + 1);
    assert!(me(&mut phone).await.is_some());
    assert!(me(&mut laptop).await.is_some());
    assert_eq!(w.renewed(), 1, "one answer for both");

    w.groups("ben", &[]);
    let spaces = &w.site.core.spaces;
    let inactive = json!({"inactive": true});
    let done = spaces.patch::<Person>(DEPLOYMENT, &ben_id, inactive).await;
    done.unwrap();
    assert!(me(&mut tablet).await.is_none());
    assert_eq!(w.renewed(), 2);
    let left = spaces.first::<Session>(DEPLOYMENT, Some(&ben_id)).await;
    assert_eq!(left.unwrap().len(), 0);
    w.no_mistakes();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_schedule_checks_its_person_with_no_session() {
    let w = World::new("entra-starts").await;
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

/// The person signs out, or an owner removes them, while Entra is asked
/// about them. Whatever it says then, the request and the session are over.
#[tokio::test(flavor = "multi_thread")]
async fn a_session_that_ends_while_the_groups_are_read_stays_ended() {
    let w = World::new("entra-race").await;
    let (f, spaces) = (&w.f, &w.site.core.spaces);
    for (name, removed, outage) in [
        ("race-out-in", false, false),
        ("race-out-down", false, true),
        ("race-gone-in", true, false),
        ("race-gone-down", true, true),
    ] {
        let (ben, id) = w.sign_in(name, USERS).await;
        let token = ben.session().unwrap();
        w.pass(DAY);
        // The owner's session is new, so it asks Entra nothing.
        let (boss, _) = w.sign_in("race-boss", ADMIN).await;
        let boss = boss.session().unwrap();
        let hold = Hold::new();
        {
            let mut f = f.lock().unwrap();
            f.hold = Some(hold.clone());
            f.refresh_error = outage.then_some(DOWN);
        }
        let end = async {
            let came = tokio::time::timeout(GUARD, hold.came.acquire()).await;
            came.expect("the gate asks Entra").unwrap().forget();
            if !removed {
                let r = w.signed("POST", "/sign-out", &token).await;
                assert_eq!(r.0, 204, "{name}: {r:?}");
                hold.go.add_permits(1);
                return;
            }
            // The removal waits for the same check with its last part. Its
            // first write says that the person is removed.
            let path = format!("/people/{id}/access");
            let marked = async {
                let mut changes = spaces.subscribe();
                while !spaces
                    .get::<Person>(DEPLOYMENT, &id)
                    .await
                    .unwrap()
                    .unwrap()
                    .removed
                {
                    changes.recv().await.unwrap();
                }
                hold.go.add_permits(1);
            };
            let (r, ()) = tokio::join!(w.signed("DELETE", &path, &boss), marked);
            assert_eq!(r.0, 200, "{name}: {r:?}");
        };
        let ((status, _), ()) = tokio::join!(w.signed("GET", "/me", &token), end);
        assert_eq!(status, 401, "{name}");
        let id = sha256_hex(&token);
        let stored = spaces.get::<Session>(DEPLOYMENT, &id).await.unwrap();
        assert!(stored.is_none(), "{name}");
        assert_eq!(w.signed("GET", "/me", &token).await.0, 401, "{name}");
        let mut f = f.lock().unwrap();
        f.hold = None;
        f.refresh_error = None;
    }
    // Each case did ask: two answers and two outages.
    assert_eq!((w.renewed(), f.lock().unwrap().refresh_errors), (2, 2));
    w.no_mistakes();
}

#[tokio::test(flavor = "multi_thread")]
async fn an_owner_removes_a_person_at_once() {
    let w = World::new("entra-removed").await;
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
