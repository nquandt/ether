//! The check of the person who asks, on a small router with no node. What a
//! whole node does with it is in `crates/ether/tests/gate.rs`.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use axum::Json;
use axum::http::StatusCode;

use axum::Router;
use axum::routing::get;
use ether_core::Core;
use ether_core::facts::wall_clock;
use ether_core::people::SESSION_LIFE_MS;
use ether_data::model::DEPLOYMENT;
use ether_data::types::{Person, Session};
use ether_data::util::sha256_hex;
use ether_http::{
    Fail, Gate, Groups, HasGate, Me, R, Recheck, SignIn, WrongGate, bad, session_ended,
};
use ether_testkit::{Client, Someone, TestCore, core, forwarded, gate, person};
use futures_util::future::BoxFuture;
use serde_json::{Value, json};

const T0: u64 = 1_800_000_000_000;
const DAY_MS: u64 = 24 * 3600 * 1000;

/// The state of a feature: it holds the gate that somebody else made.
struct Feature {
    gate: Arc<Gate>,
}

impl HasGate for Feature {
    fn gate(&self) -> &Gate {
        &self.gate
    }
}

async fn who(p: Me) -> R<Value> {
    Ok(Json(json!({ "id": p.id })))
}

fn router(gate: Arc<Gate>) -> Router {
    Router::new()
        .route("/who", get(who))
        .with_state(Arc::new(Feature { gate }))
}

#[expect(clippy::disallowed_methods, reason = "a test of the gate itself")]
fn new_gate(core: &Arc<Core>, sign_in: SignIn) -> Result<Arc<Gate>, WrongGate> {
    Gate::new(core.clone(), sign_in)
}

fn personal(core: &Arc<Core>) -> Router {
    router(gate(core))
}

/// The status and the body.
type Reply = (StatusCode, Value);

fn sign_in_first() -> Reply {
    let body = json!({ "code": "unauthorized", "message": "sign in first" });
    (StatusCode::UNAUTHORIZED, body)
}

fn is(who: &Someone) -> Reply {
    (StatusCode::OK, json!({ "id": who.id }))
}

/// A clock of `core` that stands until the test moves it.
fn clock(core: &Core) -> Arc<AtomicU64> {
    let now = Arc::new(AtomicU64::new(T0));
    let c = now.clone();
    core.set_clock(move || c.load(Ordering::SeqCst));
    now
}

/// `last_used` and `expires` of the only session.
async fn session(core: &Core) -> Option<(u64, u64)> {
    let all = core
        .spaces
        .every::<Session>(DEPLOYMENT, None)
        .await
        .unwrap();
    all.first().map(|s| (s.last_used, s.expires))
}

#[tokio::test]
async fn a_request_with_no_session_gets_401() {
    let core = core("http-none").await;
    person(&core, "Sam", true).await;
    let mut nobody = Client::direct(personal(&core));
    assert_eq!(nobody.send("GET", "/who", None).await, sign_in_first());
}

#[tokio::test]
async fn a_cookie_names_its_person() {
    let core = core("http-cookie").await;
    let sam = person(&core, "Sam", true).await;
    let kim = person(&core, "Kim", false).await;
    for one in [&sam, &kim] {
        let mut c = Client::direct(personal(&core)).signed_in(one);
        assert_eq!(c.send("GET", "/who", None).await, is(one));
    }
}

#[tokio::test]
async fn a_session_ends_when_it_expires() {
    let core = core("http-expired").await;
    let now = clock(&core);
    let sam = person(&core, "Sam", true).await;
    let mut c = Client::direct(personal(&core)).signed_in(&sam);
    now.store(T0 + SESSION_LIFE_MS, Ordering::SeqCst);
    assert_eq!(c.send("GET", "/who", None).await, sign_in_first());
    now.store(T0 + SESSION_LIFE_MS - 1, Ordering::SeqCst);
    assert_eq!(c.send("GET", "/who", None).await, is(&sam));
}

#[tokio::test]
async fn only_the_proof_of_a_forwarded_request_counts() {
    let core = core("http-proof").await;
    let sam = person(&core, "Sam", true).await;
    let kim = person(&core, "Kim", false).await;
    // The cookie of Kim is there each time.
    let mut good = Client::direct(forwarded(personal(&core), sam.token())).signed_in(&kim);
    assert_eq!(good.send("GET", "/who", None).await, is(&sam));
    for proof in ["", "unknown", sam.id.as_str()] {
        let mut c = Client::direct(forwarded(personal(&core), proof)).signed_in(&kim);
        let got = c.send("GET", "/who", None).await;
        assert_eq!(got, sign_in_first(), "{proof:?}");
    }
}

#[tokio::test]
async fn a_session_that_was_used_in_the_future_only_waits() {
    // The clock of this leader is behind the one of the leader before it.
    let core = core("http-behind").await;
    let now = clock(&core);
    let sam = person(&core, "Sam", true).await;
    let mut c = Client::direct(personal(&core)).signed_in(&sam);
    let used = Some((T0, T0 + SESSION_LIFE_MS));
    for behind in [1, DAY_MS, 2 * DAY_MS, SESSION_LIFE_MS, T0] {
        now.store(T0 - behind, Ordering::SeqCst);
        assert_eq!(c.send("GET", "/who", None).await, is(&sam), "{behind}");
        assert_eq!(session(&core).await, used, "{behind}");
    }
}

#[tokio::test]
async fn a_stream_ends_for_a_person_who_was_removed() {
    let core = core("http-removed").await;
    let sam = person(&core, "Sam", true).await;
    let kim = person(&core, "Kim", false).await;
    let id = |who: &Someone| sha256_hex(who.token());
    let ended = async |who: &Someone| session_ended(&core, &id(who), &who.id).await;
    assert!(!ended(&kim).await);
    let removed = json!({ "removed": true });
    let spaces = &core.spaces;
    spaces
        .patch::<Person>(DEPLOYMENT, &kim.id, removed)
        .await
        .unwrap();
    // The removal did not reach the session yet.
    let left = spaces.get::<Session>(DEPLOYMENT, &id(&kim)).await.unwrap();
    assert!(left.is_some());
    assert!(ended(&kim).await);
    assert!(!ended(&sam).await);
}

// ---- A store that fails ----

/// Asks as `who`, by cookie or by proof, while the store does not answer. A 401
/// would sign the person out in the app.
async fn is_unavailable(router: Router, who: &Someone, what: &str) {
    let mut c = Client::direct(router).signed_in(who);
    let (status, body) = c.send("GET", "/who", None).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{what}: {body}");
    assert_eq!(body["code"], "unavailable", "{what}");
    assert_eq!(c.header("retry-after"), Some("2"), "{what}");
}

#[tokio::test]
async fn a_failed_read_signs_nobody_out() {
    let core = core("http-read").await;
    let sam = person(&core, "Sam", true).await;
    let both = [
        ("cookie", personal(&core)),
        ("proof", forwarded(personal(&core), sam.token())),
    ];
    // The session is there, and the person after it cannot be read.
    let broken = json!({ "owner": "not a bool" });
    let spaces = &core.spaces;
    spaces
        .patch::<Person>(DEPLOYMENT, &sam.id, broken)
        .await
        .unwrap();
    spaces.get::<Person>(DEPLOYMENT, &sam.id).await.unwrap_err();
    for (how, router) in &both {
        is_unavailable(router.clone(), &sam, &format!("the person, {how}")).await;
    }
    spaces.forget(DEPLOYMENT);
    for (how, router) in &both {
        is_unavailable(router.clone(), &sam, &format!("the session, {how}")).await;
    }
}

/// The node loses the deployment space while the groups are read: the session was
/// read, and the write after the answer fails.
struct Lost {
    core: Arc<Core>,
    answer: Groups,
}

impl Recheck for Lost {
    fn recheck<'a>(&'a self, _: &'a str, _: u64) -> BoxFuture<'a, Result<Groups, Fail>> {
        self.core.spaces.forget(DEPLOYMENT);
        let answer = self.answer;
        Box::pin(async move { Ok(answer) })
    }
}

#[tokio::test]
async fn a_failed_write_signs_nobody_out() {
    for (name, answer) in [
        ("renewal", Groups::In),
        ("wait", Groups::LastKnown),
        ("end", Groups::Out),
    ] {
        let test = core(&format!("http-write-{name}")).await;
        let core = company(&test);
        let now = clock(&core);
        let sam = person(&core, "Sam", true).await;
        let lost = Lost {
            core: core.clone(),
            answer,
        };
        let gate = new_gate(&core, SignIn::Company(Arc::new(lost))).unwrap();
        now.store(T0 + DAY_MS, Ordering::SeqCst);
        is_unavailable(router(gate), &sam, name).await;
    }
}

// ---- A company ----

type Answer = fn() -> Result<Groups, Fail>;

/// Groups that say what the test wants, and write down who asked.
struct Fake {
    answer: Mutex<Answer>,
    asked: Mutex<Vec<(String, u64)>>,
}

impl Fake {
    fn new() -> Arc<Fake> {
        Arc::new(Fake {
            answer: Mutex::new(|| Ok(Groups::In)),
            asked: Mutex::default(),
        })
    }

    fn say(&self, answer: Answer) {
        *self.answer.lock().unwrap() = answer;
    }
}

impl Recheck for Fake {
    fn recheck<'a>(
        &'a self,
        person: &'a str,
        fresh_ms: u64,
    ) -> BoxFuture<'a, Result<Groups, Fail>> {
        self.asked.lock().unwrap().push((person.into(), fresh_ms));
        let answer = *self.answer.lock().unwrap();
        Box::pin(async move { answer() })
    }
}

/// The `Core` of a company, on the spaces of `core`.
fn company(core: &TestCore) -> Arc<Core> {
    Arc::new(Core {
        spaces: core.spaces.clone(),
        node_id: core.node_id.clone(),
        node_name: core.node_name.clone(),
        data_dir: core.data_dir.clone(),
        base_url: core.base_url.clone(),
        base_url_set: core.base_url_set,
        version: core.version,
        clock: wall_clock(),
        stopped: core.stopped.clone(),
        deployment_id: core.deployment_id.clone(),
        company: true,
        refusals: core.refusals.clone(),
    })
}

#[tokio::test]
async fn a_gate_that_does_not_match_its_deployment_is_refused() {
    let personal = core("http-wrong").await;
    let company = company(&personal);
    let why = |g: Result<Arc<Gate>, WrongGate>| g.err().map(|e| e.to_string());
    let no_check = why(new_gate(&company, SignIn::Personal));
    assert!(no_check.unwrap().contains("must check the groups"));
    let too_much = why(new_gate(&personal, SignIn::Company(Fake::new())));
    assert!(too_much.unwrap().contains("only a company"));
    assert!(new_gate(&company, SignIn::Company(Fake::new())).is_ok());
}

/// Each answer of the groups, for a session that is due.
#[tokio::test]
async fn a_session_of_a_company_renews_only_in_a_group() {
    let due = T0 + DAY_MS;
    let renewed = Some((due, due + SESSION_LIFE_MS));
    // It asks again after 15 minutes.
    let later = Some((due - DAY_MS + 15 * 60 * 1000, T0 + SESSION_LIFE_MS));
    let same = Some((T0, T0 + SESSION_LIFE_MS));
    let fail = |status, code: &str, message: &str| {
        let body = json!({ "code": code, "message": message });
        (status, body)
    };
    let down = || {
        let status = StatusCode::SERVICE_UNAVAILABLE;
        Err(Fail::new(status, "unavailable", "no leader"))
    };
    let cases: [(&str, Answer, Option<Reply>, _); 6] = [
        ("in", || Ok(Groups::In), None, renewed),
        ("last-known", || Ok(Groups::LastKnown), None, later),
        ("out", || Ok(Groups::Out), Some(sign_in_first()), None),
        (
            "unknown",
            || Ok(Groups::Unknown),
            Some(sign_in_first()),
            None,
        ),
        (
            "refused",
            || Err(bad("no")),
            Some(fail(StatusCode::BAD_REQUEST, "refused", "no")),
            same,
        ),
        (
            "down",
            down,
            Some(fail(
                StatusCode::SERVICE_UNAVAILABLE,
                "unavailable",
                "no leader",
            )),
            same,
        ),
    ];
    for (name, answer, want, stored) in cases {
        let test = core(&format!("http-groups-{name}")).await;
        let core = company(&test);
        let now = clock(&core);
        let sam = person(&core, "Sam", true).await;
        let groups = Fake::new();
        let gate = new_gate(&core, SignIn::Company(groups.clone())).unwrap();
        let mut c = Client::direct(router(gate)).signed_in(&sam);

        now.store(due - 1, Ordering::SeqCst);
        assert_eq!(c.send("GET", "/who", None).await, is(&sam), "{name}");
        assert!(groups.asked.lock().unwrap().is_empty(), "{name}");

        now.store(due, Ordering::SeqCst);
        groups.say(answer);
        let got = c.send("GET", "/who", None).await;
        assert_eq!(got, want.unwrap_or_else(|| is(&sam)), "{name}");
        assert_eq!(session(&core).await, stored, "{name}");
        let asked = groups.asked.lock().unwrap().clone();
        assert_eq!(asked, [(sam.id.clone(), 10 * 60 * 1000)], "{name}");
    }
}
