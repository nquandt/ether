//! GitHub Copilot as a personal login, against a fake GitHub in the test.
//!
//! The fake answers the device flow (a device code; then
//! `authorization_pending`, one `slow_down` with a new interval, again
//! `authorization_pending`, then the GitHub token), the Copilot token
//! exchange (a new token each time, naming the fake as the API endpoint), the
//! GitHub user, the Copilot model list, and chat completions. The test
//! checks that:
//!
//! - the sign-in completes, honours `slow_down`, and stores the GitHub token
//!   as the person's secret with a `github_copilot` backend;
//! - the gateway forwards a chat call with the Copilot token and the Copilot
//!   headers, and gets a new Copilot token only after the old one expires
//!   (a test clock);
//! - another person's run, or an agent, cannot use the login;
//! - sign-out removes the backend and the secret, and cancel stops a
//!   sign-in.
//!
//! The node polls GitHub with a zero poll unit and the test waits on the
//! sign-in's state, so nothing waits on time. The node has no run slots.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::extract::{Form, State};
use axum::http::{HeaderMap, StatusCode as AxStatus};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use ether::Node;
use ether_config::config::{CopilotHosts, NetworkKind, NodeConfig};
use ether_data::types::{ActsAs, Backend};
use ether_git::device_flow::SignInState;
use ether_mesh::node_id;
use ether_trust::{CertBody, ManualWall, Membership, OwnerKey, Spaces, TrustRoot};
use reqwest::StatusCode;
use serde_json::{Value, json};
use tempfile::TempDir;

const T0: u64 = 1_800_000_000;
/// The test clock starts here (ms); Copilot tokens of the fake expire 30
/// minutes later.
const T0_MS: u64 = T0 * 1000;
const GITHUB_TOKEN: &str = "gho_test_token";
/// A guard only: no wait in this test should come near it.
const GUARD: Duration = Duration::from_secs(60);

// ---- The fake GitHub ----

#[derive(Default)]
struct Fake {
    base: String,
    device_codes: AtomicUsize,
    polls: AtomicUsize,
    exchanges: AtomicUsize,
    /// The headers and body of each chat call.
    chats: Mutex<Vec<(HeaderMap, Value)>>,
}

type F = State<Arc<Fake>>;

async fn device_code(State(f): F, Form(form): Form<HashMap<String, String>>) -> Response {
    if form.get("client_id").is_none_or(|c| c.is_empty())
        || form.get("scope").map(String::as_str) != Some("read:user")
    {
        return (AxStatus::BAD_REQUEST, "bad device code request").into_response();
    }
    let n = f.device_codes.fetch_add(1, Ordering::SeqCst) + 1;
    axum::Json(json!({
        "device_code": format!("dc-{n}"),
        "user_code": format!("ABCD-000{n}"),
        "verification_uri": format!("{}/login/device", f.base),
        "expires_in": 900,
        "interval": 5,
    }))
    .into_response()
}

async fn access_token(State(f): F, Form(form): Form<HashMap<String, String>>) -> Response {
    if form.get("grant_type").map(String::as_str)
        != Some("urn:ietf:params:oauth:grant-type:device_code")
        || form.get("client_id").is_none_or(|c| c.is_empty())
    {
        return (AxStatus::BAD_REQUEST, "bad token request").into_response();
    }
    // The second sign-in never completes: the test cancels it.
    if form.get("device_code").map(String::as_str) != Some("dc-1") {
        return axum::Json(json!({"error": "authorization_pending"})).into_response();
    }
    let n = f.polls.fetch_add(1, Ordering::SeqCst);
    let v = match n {
        0 | 2 => json!({"error": "authorization_pending"}),
        1 => json!({"error": "slow_down", "interval": 10}),
        _ => json!({"access_token": GITHUB_TOKEN, "token_type": "bearer", "scope": "read:user"}),
    };
    axum::Json(v).into_response()
}

fn has_copilot_headers(h: &HeaderMap) -> bool {
    h.get("copilot-integration-id")
        .is_some_and(|v| v == "vscode-chat")
        && h.get("editor-version")
            .is_some_and(|v| v == "vscode/1.107.0")
        && h.get("editor-plugin-version")
            .is_some_and(|v| v == "copilot-chat/0.35.0")
        && h.get("user-agent")
            .is_some_and(|v| v == "GitHubCopilotChat/0.35.0")
}

async fn copilot_token(State(f): F, h: HeaderMap) -> Response {
    let auth = h.get("authorization").and_then(|v| v.to_str().ok());
    if auth != Some(&format!("Bearer {GITHUB_TOKEN}")) {
        return (AxStatus::UNAUTHORIZED, "bad GitHub token").into_response();
    }
    if !has_copilot_headers(&h) {
        return (AxStatus::BAD_REQUEST, "no Copilot headers").into_response();
    }
    let n = f.exchanges.fetch_add(1, Ordering::SeqCst) + 1;
    axum::Json(json!({
        "token": format!("cop-{n};exp=1;proxy-ep=proxy.example.invalid"),
        "expires_at": T0 + 30 * 60 + (n as u64 - 1) * 3600,
        "refresh_in": 1500,
        "endpoints": {"api": f.base},
    }))
    .into_response()
}

async fn user(h: HeaderMap) -> Response {
    let auth = h.get("authorization").and_then(|v| v.to_str().ok());
    if auth != Some(&format!("Bearer {GITHUB_TOKEN}")) {
        return (AxStatus::UNAUTHORIZED, "bad GitHub token").into_response();
    }
    axum::Json(json!({"login": "octo-ana", "id": 1})).into_response()
}

async fn models(h: HeaderMap) -> Response {
    let auth = h.get("authorization").and_then(|v| v.to_str().ok());
    if !auth.is_some_and(|a| a.starts_with("Bearer cop-")) || !has_copilot_headers(&h) {
        return (AxStatus::UNAUTHORIZED, "bad Copilot token").into_response();
    }
    axum::Json(json!({"data": [
        {"id": "claude-sonnet-4.6", "model_picker_enabled": true, "policy": {"state": "enabled"}},
        {"id": "gemini-3.8-flash", "model_picker_enabled": true},
        {"id": "text-embedding", "model_picker_enabled": true,
         "capabilities": {"supports": {"tool_calls": false}}},
    ]}))
    .into_response()
}

async fn chat(State(f): F, h: HeaderMap, axum::Json(body): axum::Json<Value>) -> Response {
    f.chats.lock().unwrap().push((h, body));
    axum::Json(json!({"id": "c1", "object": "chat.completion", "model": "gemini-3.8-flash",
        "choices": [{"index": 0, "message": {"role": "assistant", "content": "hi"}, "finish_reason": "stop"}]}))
    .into_response()
}

async fn fake_github() -> Arc<Fake> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let fake = Arc::new(Fake {
        base,
        ..Default::default()
    });
    let app = Router::new()
        .route("/login/device/code", post(device_code))
        .route("/login/oauth/access_token", post(access_token))
        .route("/copilot_internal/v2/token", get(copilot_token))
        .route("/user", get(user))
        .route("/models", get(models))
        .route("/chat/completions", post(chat))
        .with_state(fake.clone());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    fake
}

// ---- The node and the API client ----

struct Client {
    http: reqwest::Client,
    base: String,
    cookie: Option<String>,
}

impl Client {
    fn new(base: &str) -> Self {
        Client {
            http: reqwest::Client::new(),
            base: base.into(),
            cookie: None,
        }
    }

    async fn send(&mut self, method: &str, path: &str, body: Option<Value>) -> (StatusCode, Value) {
        let url = format!("{}/api/v1{path}", self.base);
        let mut req = self.http.request(method.parse().unwrap(), url);
        if let Some(c) = &self.cookie {
            req = req.header("cookie", c);
        }
        if let Some(b) = body {
            req = req.json(&b);
        }
        let resp = req.send().await.unwrap();
        if let Some(c) = resp.headers().get("set-cookie") {
            let c = c.to_str().unwrap();
            self.cookie = Some(c.split(';').next().unwrap().to_string());
        }
        let status = resp.status();
        let text = resp.text().await.unwrap();
        (status, serde_json::from_str(&text).unwrap_or(Value::Null))
    }

    async fn ok(&mut self, method: &str, path: &str, body: Option<Value>) -> Value {
        let (s, v) = self.send(method, path, body).await;
        assert!(s.is_success(), "{method} {path}: {s} {v}");
        v
    }
}

async fn start(tmp: &TempDir, github: &str) -> Node {
    let owner = OwnerKey::generate();
    let trust = TrustRoot {
        deployment: "dep-1".into(),
        owners: vec![owner.id()],
    };
    let dir = tmp.path().join("node-1");
    let id = node_id(&dir).unwrap().to_string();
    let body = CertBody::new("dep-1", &id, "node-1", Spaces::All, T0);
    let member = Membership {
        trust,
        cert: owner.certify(&body),
    };
    let mut cfg = NodeConfig::new(
        tmp.path().join("referee"),
        vec!["default".into()],
        NetworkKind::Direct,
    );
    cfg.http = "127.0.0.1:0".into();
    cfg.slots = 0;
    cfg.copilot_hosts = CopilotHosts {
        github: Some(github.into()),
        github_api: Some(github.into()),
        api: None,
    };
    Node::start(&dir, &cfg, Some(member), ManualWall::new(T0))
        .await
        .expect("node starts")
}

/// Waits until the person's sign-in is no longer pending.
async fn settled(node: &Node, person: &str) -> SignInState {
    let mut rx = node.app().copilot.watch(person).expect("a sign-in");
    tokio::time::timeout(GUARD, rx.wait_for(|s| s.state != SignInState::Pending))
        .await
        .expect("the sign-in settles")
        .expect("the sign-in is followed")
        .state
}

/// One chat call through the gateway with a run token.
async fn chat_call(base: &str, token: &str, last_role: &str) -> (StatusCode, String) {
    let mut messages = vec![json!({"role": "user", "content": "Hello"})];
    if last_role == "tool" {
        messages.push(json!({"role": "assistant", "content": null,
            "tool_calls": [{"id": "t1", "type": "function", "function": {"name": "read", "arguments": "{}"}}]}));
        messages.push(json!({"role": "tool", "tool_call_id": "t1", "content": "ok"}));
    }
    let resp = reqwest::Client::new()
        .post(format!("{base}/gw/{token}/chat/completions"))
        .header("authorization", "Bearer the-run-token-not-a-credential")
        .json(&json!({"model": "gemini-3.8-flash", "messages": messages}))
        .send()
        .await
        .unwrap();
    (resp.status(), resp.text().await.unwrap())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_person_signs_in_to_copilot_and_only_their_runs_use_it() {
    let fake = fake_github().await;
    let tmp = TempDir::new().unwrap();
    let node = start(&tmp, &fake.base).await;
    let app = node.app().clone();
    let clock = Arc::new(AtomicU64::new(T0_MS));
    let c2 = clock.clone();
    app.copilot.set_clock(move || c2.load(Ordering::SeqCst));
    app.copilot.set_poll_unit(Duration::ZERO);
    let base = format!("http://{}", node.http());
    let gw = format!("http://{}", node.gateway());

    // Ana is the owner; Ben is a member.
    let mut ana = Client::new(&base);
    let (code, _) = app.new_claim(true).await.unwrap();
    let me = ana
        .ok("POST", "/claim", Some(json!({"code": code, "name": "Ana"})))
        .await;
    let ana_id = me["id"].as_str().unwrap().to_string();
    let inv = ana.ok("POST", "/invites", None).await;
    let mut ben = Client::new(&base);
    let b = ben
        .ok(
            "POST",
            "/claim",
            Some(json!({"code": inv["code"], "name": "Ben"})),
        )
        .await;
    let ben_id = b["id"].as_str().unwrap().to_string();
    // Ben lets this node hold his personal space.
    ben.ok("PUT", &format!("/me/space-nodes/{}", app.node_id), None)
        .await;
    node.sync_people().await.unwrap();

    // A Copilot backend comes only from the sign-in.
    let (s, _) = ana
        .send(
            "POST",
            "/backends",
            Some(json!({"name": "Copilot", "kind": "github_copilot", "models": ["m"], "default_model": "m"})),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);

    // ---- Sign-in ----
    let start = ana.ok("POST", "/copilot/sign-in", None).await;
    assert_eq!(start["user_code"], "ABCD-0001");
    assert_eq!(
        start["verification_uri"],
        format!("{}/login/device", fake.base)
    );
    assert_eq!(start["expires_in"], 900);
    assert_eq!(start["interval"], 5);
    assert!(start.get("device_code").is_none(), "{start}");
    assert_eq!(settled(&node, &ana_id).await, SignInState::SignedIn);
    let st = ana.ok("GET", "/copilot/sign-in", None).await;
    assert_eq!(st["state"], "signed_in", "{st}");
    assert_eq!(st["login"], "octo-ana");
    // slow_down named a new interval; the node took it.
    assert_eq!(st["interval"], 10);
    assert_eq!(fake.polls.load(Ordering::SeqCst), 4);
    // The sign-in got the first Copilot token (to check the subscription).
    assert_eq!(fake.exchanges.load(Ordering::SeqCst), 1);

    let backends = ana.ok("GET", "/backends", None).await;
    let be = backends
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["kind"] == "github_copilot")
        .expect("a Copilot backend")
        .clone();
    let be_id = be["id"].as_str().unwrap().to_string();
    assert_eq!(be["person"], ana_id.as_str());
    assert_eq!(be["account"], "octo-ana");
    assert_eq!(be["has_secret"], true);
    assert_eq!(
        be["models"],
        json!(["claude-sonnet-4.6", "gemini-3.8-flash"])
    );
    assert_eq!(be["default_model"], "claude-sonnet-4.6");
    assert!(!be.to_string().contains(GITHUB_TOKEN));
    assert_eq!(
        app.secret(&be_id).await.unwrap().as_deref(),
        Some(GITHUB_TOKEN)
    );

    // The person picks the default model; only one of the list.
    let (s, _) = ana
        .send(
            "PATCH",
            &format!("/backends/{be_id}"),
            Some(json!({"default_model": "no-such-model"})),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (s, _) = ben
        .send(
            "PATCH",
            &format!("/backends/{be_id}"),
            Some(json!({"default_model": "gemini-3.8-flash"})),
        )
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let patched = ana
        .ok(
            "PATCH",
            &format!("/backends/{be_id}"),
            Some(json!({"default_model": "gemini-3.8-flash"})),
        )
        .await;
    assert_eq!(patched["default_model"], "gemini-3.8-flash");

    // ---- Runs: Ana's own runs pick it; Ben's and agents' cannot ----
    let view = ana
        .ok("POST", "/threads", Some(json!({"text": "Fix the bug"})))
        .await;
    assert_eq!(view["run"]["backend"], be_id.as_str(), "{view}");
    assert_eq!(view["run"]["model"], "gemini-3.8-flash");
    let (s, v) = ben
        .send(
            "POST",
            "/threads",
            Some(json!({"text": "Use Ana's login", "backend": be_id})),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    assert!(
        v["message"].as_str().unwrap().contains("another person"),
        "{v}"
    );
    let (s, v) = ana
        .send(
            "POST",
            "/agents",
            Some(json!({"name": "Rook", "backend": be_id, "projects": []})),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    let (s, _) = ben
        .send("DELETE", &format!("/backends/{be_id}"), None)
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN);

    let backend: Backend = app
        .spaces
        .get(ether_data::model::DEPLOYMENT, &be_id)
        .await
        .unwrap()
        .unwrap();
    let secret = app.secret(&be_id).await.unwrap();
    for other in [
        ActsAs::Owner {
            person: ben_id.clone(),
        },
        ActsAs::Agent {
            agent: "ag_1".into(),
        },
    ] {
        assert!(
            ether::gateway::route_for(&backend, &other, "gemini-3.8-flash", secret.clone())
                .is_err()
        );
    }

    // ---- The gateway ----
    let acts = ActsAs::Owner {
        person: ana_id.clone(),
    };
    let (api, route) =
        ether::gateway::route_for(&backend, &acts, "gemini-3.8-flash", secret.clone()).unwrap();
    assert_eq!(api, "openai-completions");
    assert!(
        route.secret.is_none(),
        "the GitHub token is not in the route"
    );
    let (api, _) =
        ether::gateway::route_for(&backend, &acts, "claude-sonnet-4.6", secret.clone()).unwrap();
    assert_eq!(api, "anthropic-messages");
    let run_token = "copilot-test-run-token";
    ether::gateway::open(run_token, route);

    let (s, text) = chat_call(&gw, run_token, "user").await;
    assert_eq!(s, StatusCode::OK, "{text}");
    let (s, text) = chat_call(&gw, run_token, "tool").await;
    assert_eq!(s, StatusCode::OK, "{text}");
    // The token from the sign-in is still valid: no new exchange.
    assert_eq!(fake.exchanges.load(Ordering::SeqCst), 1);
    {
        let chats = fake.chats.lock().unwrap();
        assert_eq!(chats.len(), 2);
        for (h, body) in chats.iter() {
            assert_eq!(
                h["authorization"],
                "Bearer cop-1;exp=1;proxy-ep=proxy.example.invalid"
            );
            assert!(has_copilot_headers(h), "{h:?}");
            assert_eq!(h["openai-intent"], "conversation-edits");
            assert_eq!(body["model"], "gemini-3.8-flash");
        }
        assert_eq!(chats[0].0["x-initiator"], "user");
        assert_eq!(chats[1].0["x-initiator"], "agent");
    }

    // 26 minutes later the token is within 5 minutes of its expiry: the
    // gateway gets a new one.
    clock.store(T0_MS + 26 * 60 * 1000, Ordering::SeqCst);
    let (s, text) = chat_call(&gw, run_token, "user").await;
    assert_eq!(s, StatusCode::OK, "{text}");
    assert_eq!(fake.exchanges.load(Ordering::SeqCst), 2);
    assert_eq!(
        fake.chats.lock().unwrap()[2].0["authorization"],
        "Bearer cop-2;exp=1;proxy-ep=proxy.example.invalid"
    );
    let (s, _) = chat_call(&gw, run_token, "user").await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(fake.exchanges.load(Ordering::SeqCst), 2);

    // ---- Cancel a sign-in ----
    let again = ana.ok("POST", "/copilot/sign-in", None).await;
    assert_eq!(again["user_code"], "ABCD-0002");
    let mut rx = app.copilot.watch(&ana_id).unwrap();
    let (s, _) = ana.send("DELETE", "/copilot/sign-in", None).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    assert_eq!(rx.borrow_and_update().state, SignInState::Cancelled);
    let (s, _) = ana.send("GET", "/copilot/sign-in", None).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    // The login from before stays.
    assert_eq!(
        app.secret(&be_id).await.unwrap().as_deref(),
        Some(GITHUB_TOKEN)
    );

    // ---- Sign out ----
    let (s, _) = ana.send("DELETE", "/copilot", None).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let backends = ana.ok("GET", "/backends", None).await;
    assert!(
        backends
            .as_array()
            .unwrap()
            .iter()
            .all(|b| b["kind"] != "github_copilot"),
        "{backends}"
    );
    assert_eq!(app.secret(&be_id).await.unwrap(), None);
    let (s, _) = chat_call(&gw, run_token, "user").await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    ether::gateway::close(run_token);

    node.stop().await;
}
