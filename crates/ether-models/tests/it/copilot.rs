//! The sign-in to GitHub Copilot, against a fake GitHub. The node polls it with
//! no wait, and a test waits for the state of the sign-in.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering::SeqCst};
use std::time::Duration;

use axum::http::StatusCode;
use ether_data::types::Person;
use ether_git::device_flow::SignInState;
use ether_model_hosts::copilot::CopilotHosts;
use ether_models::testing::{GitHub, TOKEN, TOKEN_LIFE_MS};
use ether_testkit::{Client, GUARD};
use serde_json::{Value, json};

use crate::World;

/// When the clock of the tests starts, in ms.
const T0: u64 = 1_800_000_000_000;

struct Setup {
    w: World,
    github: Arc<GitHub>,
    /// The clock of the Copilot tokens.
    clock: Arc<AtomicU64>,
    ana: Client,
    ben: Client,
}

async fn setup(name: &str) -> Setup {
    let github = GitHub::start(T0).await;
    let w = World::with(name, github.hosts()).await;
    let clock = Arc::new(AtomicU64::new(T0));
    let now = clock.clone();
    w.hosts.copilot.set_clock(move || now.load(SeqCst));
    w.models.sign_ins.set_poll_unit(Duration::ZERO);
    Setup {
        ana: w.client(&w.ana),
        ben: w.client(&w.ben),
        w,
        github,
        clock,
    }
}

impl Setup {
    /// Waits until Ana's sign-in is over.
    async fn settled(&self) -> SignInState {
        let sign_in = self.w.models.sign_ins.watch(&self.w.ana.id);
        let mut rx = sign_in.expect("a sign-in");
        tokio::time::timeout(GUARD, rx.wait_for(|s| s.state != SignInState::Pending))
            .await
            .expect("the sign-in settles")
            .expect("the sign-in is followed")
            .state
    }

    /// Ana signs in, and gets her model.
    async fn sign_in(&mut self) -> Value {
        self.ana.ok("POST", "/copilot/sign-in", None).await;
        assert_eq!(self.settled().await, SignInState::SignedIn);
        let mut all = self.ana.ok("GET", "/backends", None).await;
        all[0].take()
    }

    async fn secret(&self, id: &str) -> Option<String> {
        self.w.core.secret(id).await.unwrap()
    }
}

#[tokio::test]
async fn a_sign_in_makes_the_model_of_the_person() {
    let mut s = setup("copilot-sign-in").await;
    // The model comes only from the sign-in.
    let by_hand =
        json!({"name": "Copilot", "kind": "github_copilot", "models": ["m"], "default_model": "m"});
    let (st, _) = s.ana.send("POST", "/backends", Some(by_hand)).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = s.ana.send("GET", "/copilot/sign-in", None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    let start = s.ana.ok("POST", "/copilot/sign-in", None).await;
    let page = format!("{}/login/device", s.github.base);
    let want = json!({"user_code": "ABCD-0001", "verification_uri": page,
        "expires_in": 900, "interval": 5});
    assert_eq!(start, want, "and no device code");
    assert_eq!(s.settled().await, SignInState::SignedIn);
    let state = s.ana.ok("GET", "/copilot/sign-in", None).await;
    assert_eq!(state["state"], "signed_in", "{state}");
    assert_eq!(state["login"], "octo-ana");
    // slow_down named a new interval; the node took it.
    assert_eq!(state["interval"], 10);
    assert_eq!(s.github.polls(), 4);
    // The first Copilot token, which shows that the person has Copilot.
    assert_eq!(s.github.exchanges(), 1);

    let list = s.ana.ok("GET", "/backends", None).await;
    let [be] = list.as_array().unwrap().as_slice() else {
        panic!("{list}")
    };
    let id = be["id"].as_str().unwrap();
    assert_eq!(state["backend"], id);
    assert_eq!(be["kind"], "github_copilot");
    assert_eq!(be["person"], s.w.ana.id.as_str());
    assert_eq!(be["account"], "octo-ana");
    assert_eq!(be["has_secret"], true);
    // Only the models that can call tools.
    assert_eq!(
        be["models"],
        json!(["claude-sonnet-4.6", "gemini-3.8-flash"])
    );
    assert_eq!(be["default_model"], "claude-sonnet-4.6");
    assert!(!be.to_string().contains(TOKEN));
    assert_eq!(s.secret(id).await.as_deref(), Some(TOKEN));

    // The sign-in and the model are the person's own.
    let (st, _) = s.ben.send("GET", "/copilot/sign-in", None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    assert_eq!(s.ben.ok("GET", "/backends", None).await, json!([]));
    // The person picks the default model, one of the list.
    let path = format!("/backends/{id}");
    let to = |m: &str| Some(json!({"default_model": m}));
    let (st, _) = s.ana.send("PATCH", &path, to("no-such-model")).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = s.ben.send("PATCH", &path, to("gemini-3.8-flash")).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = s.ben.send("DELETE", &path, None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let v = s.ana.ok("PATCH", &path, to("gemini-3.8-flash")).await;
    assert_eq!(v["default_model"], "gemini-3.8-flash");
}

#[tokio::test]
async fn a_copilot_token_is_used_until_shortly_before_its_end() {
    let mut s = setup("copilot-token").await;
    s.sign_in().await;
    let (copilot, ana) = (&s.w.hosts.copilot, &s.w.ana.id);
    let token = async || copilot.token(ana, TOKEN).await.unwrap();
    // The one of the sign-in, until 5 minutes before it ends.
    let end = T0 + TOKEN_LIFE_MS - 5 * 60 * 1000;
    s.clock.store(end - 1, SeqCst);
    let t = token().await;
    assert!(t.token.starts_with("cop-1;"), "{}", t.token);
    assert_eq!(t.api, s.github.base);
    s.clock.store(end, SeqCst);
    assert!(token().await.token.starts_with("cop-2;"));
    assert!(token().await.token.starts_with("cop-2;"));
    assert_eq!(s.github.exchanges(), 2);
    // Another GitHub token never gets the Copilot token of the first one.
    let e = copilot.token(ana, "gho_other").await.unwrap_err();
    assert!(e.contains("sign in to GitHub Copilot again"), "{e}");
}

#[tokio::test]
async fn a_cancelled_sign_in_ends_and_the_login_before_it_stays() {
    let mut s = setup("copilot-cancel").await;
    let be = s.sign_in().await;
    let again = s.ana.ok("POST", "/copilot/sign-in", None).await;
    assert_eq!(again["user_code"], "ABCD-0002");
    let mut rx = s.w.models.sign_ins.watch(&s.w.ana.id).unwrap();
    let (st, _) = s.ana.send("DELETE", "/copilot/sign-in", None).await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    assert_eq!(rx.borrow_and_update().state, SignInState::Cancelled);
    let (st, _) = s.ana.send("GET", "/copilot/sign-in", None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let id = be["id"].as_str().unwrap();
    assert_eq!(s.secret(id).await.as_deref(), Some(TOKEN));
}

#[tokio::test]
async fn a_sign_out_removes_the_model_and_its_token() {
    let mut s = setup("copilot-sign-out").await;
    let be = s.sign_in().await;
    let id = be["id"].as_str().unwrap();
    // It is Ben's own sign-out: Ana's login stays.
    let (st, _) = s.ben.send("DELETE", "/copilot", None).await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    assert_eq!(s.secret(id).await.as_deref(), Some(TOKEN));

    let (st, _) = s.ana.send("DELETE", "/copilot", None).await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    assert_eq!(s.ana.ok("GET", "/backends", None).await, json!([]));
    assert_eq!(s.secret(id).await, None);
    let (st, _) = s.ana.send("GET", "/copilot/sign-in", None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    // The Copilot token in memory is gone too.
    let copilot = &s.w.hosts.copilot;
    copilot.token(&s.w.ana.id, TOKEN).await.unwrap();
    assert_eq!(s.github.exchanges(), 2);
}

/// An owner removed the person while GitHub waited for the code.
#[tokio::test]
async fn a_removed_person_gets_no_login() {
    let mut s = setup("copilot-removed").await;
    let gone = Person {
        removed: true,
        ..s.w.ana.person.clone()
    };
    // Before the first poll: the sign-in starts without the route, which asks
    // for a session.
    let spaces = &s.w.core.spaces;
    spaces
        .put(ether_data::model::DEPLOYMENT, &gone)
        .await
        .unwrap();
    ether_models::copilot::start_sign_in(&s.w.models, &gone.id)
        .await
        .unwrap();
    assert_eq!(s.settled().await, SignInState::Failed);
    let state = s.w.models.sign_ins.status(&gone.id).unwrap();
    assert!(state.error.unwrap().contains("no access"));
    assert_eq!(s.github.exchanges(), 0);
    assert_eq!(s.ben.ok("GET", "/backends", None).await, json!([]));
}

/// The settings files of today have these keys, or none of them.
#[test]
fn the_settings_keep_their_keys() {
    let set = r#"{"github":"http://127.0.0.1:1","github_api":"http://127.0.0.1:2","api":null}"#;
    let hosts: CopilotHosts = serde_json::from_str(set).unwrap();
    assert_eq!(hosts.github(), "http://127.0.0.1:1");
    assert_eq!(hosts.github_api(), "http://127.0.0.1:2");
    assert_eq!(serde_json::to_string(&hosts).unwrap(), set);
    let none: CopilotHosts = serde_json::from_str("{}").unwrap();
    assert_eq!(none, CopilotHosts::default());
}
