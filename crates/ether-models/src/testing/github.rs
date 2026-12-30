//! A fake GitHub with Copilot, on loopback: the device flow (a device code;
//! then `authorization_pending`, one `slow_down` with a new interval, again
//! `authorization_pending`, then the GitHub token), the exchange for a Copilot
//! token (a new one each time, which names the fake as the API), the GitHub
//! user, the model list, and chat completions. The second sign-in never
//! completes.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::extract::{Form, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use serde_json::{Value, json};

use ether_model_hosts::copilot::CopilotHosts;

/// The GitHub token of the person who signs in.
pub const TOKEN: &str = "gho_test_token";
/// The first Copilot token ends this long after the `now` of
/// [`GitHub::start`], and each later one an hour after the one before.
pub const TOKEN_LIFE_MS: u64 = 30 * 60 * 1000;

pub struct GitHub {
    pub base: String,
    /// In ms.
    now: u64,
    device_codes: AtomicUsize,
    polls: AtomicUsize,
    exchanges: AtomicUsize,
    /// The headers and the body of each chat call.
    pub chats: Mutex<Vec<(HeaderMap, Value)>>,
}

type F = State<Arc<GitHub>>;

impl GitHub {
    /// `now` is the time of the clock of the Copilot tokens, in ms.
    pub async fn start(now: u64) -> Arc<GitHub> {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let fake = Arc::new(GitHub {
            base: format!("http://{}", listener.local_addr().unwrap()),
            now,
            device_codes: AtomicUsize::new(0),
            polls: AtomicUsize::new(0),
            exchanges: AtomicUsize::new(0),
            chats: Mutex::default(),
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

    /// The setting of a node that signs in here.
    pub fn hosts(&self) -> CopilotHosts {
        CopilotHosts {
            github: Some(self.base.clone()),
            github_api: Some(self.base.clone()),
            api: None,
        }
    }

    /// How often the node asked if the person entered the code.
    pub fn polls(&self) -> usize {
        self.polls.load(Ordering::SeqCst)
    }

    /// How many Copilot tokens the node got.
    pub fn exchanges(&self) -> usize {
        self.exchanges.load(Ordering::SeqCst)
    }
}

/// Whether a call has the headers of a Copilot client.
pub fn has_copilot_headers(h: &HeaderMap) -> bool {
    h.get("copilot-integration-id")
        .is_some_and(|v| v == "vscode-chat")
        && h.get("editor-version")
            .is_some_and(|v| v == "vscode/1.107.0")
        && h.get("editor-plugin-version")
            .is_some_and(|v| v == "copilot-chat/0.35.0")
        && h.get("user-agent")
            .is_some_and(|v| v == "GitHubCopilotChat/0.35.0")
}

async fn device_code(State(f): F, Form(form): Form<HashMap<String, String>>) -> Response {
    if form.get("client_id").is_none_or(|c| c.is_empty())
        || form.get("scope").map(String::as_str) != Some("read:user")
    {
        return (StatusCode::BAD_REQUEST, "bad device code request").into_response();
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
        return (StatusCode::BAD_REQUEST, "bad token request").into_response();
    }
    // The second sign-in never completes: a test cancels it.
    if form.get("device_code").map(String::as_str) != Some("dc-1") {
        return axum::Json(json!({"error": "authorization_pending"})).into_response();
    }
    let n = f.polls.fetch_add(1, Ordering::SeqCst);
    let v = match n {
        0 | 2 => json!({"error": "authorization_pending"}),
        1 => json!({"error": "slow_down", "interval": 10}),
        _ => json!({"access_token": TOKEN, "token_type": "bearer", "scope": "read:user"}),
    };
    axum::Json(v).into_response()
}

/// Whether a call has the GitHub token.
fn signed_in(h: &HeaderMap) -> bool {
    let auth = h.get("authorization").and_then(|v| v.to_str().ok());
    auth == Some(&format!("Bearer {TOKEN}"))
}

async fn copilot_token(State(f): F, h: HeaderMap) -> Response {
    if !signed_in(&h) {
        return (StatusCode::UNAUTHORIZED, "bad GitHub token").into_response();
    }
    if !has_copilot_headers(&h) {
        return (StatusCode::BAD_REQUEST, "no Copilot headers").into_response();
    }
    let n = f.exchanges.fetch_add(1, Ordering::SeqCst) + 1;
    axum::Json(json!({
        "token": format!("cop-{n};exp=1;proxy-ep=proxy.example.invalid"),
        "expires_at": (f.now + TOKEN_LIFE_MS) / 1000 + (n as u64 - 1) * 3600,
        "refresh_in": 1500,
        "endpoints": {"api": f.base},
    }))
    .into_response()
}

async fn user(h: HeaderMap) -> Response {
    if !signed_in(&h) {
        return (StatusCode::UNAUTHORIZED, "bad GitHub token").into_response();
    }
    axum::Json(json!({"login": "octo-ana", "id": 1})).into_response()
}

async fn models(h: HeaderMap) -> Response {
    let auth = h.get("authorization").and_then(|v| v.to_str().ok());
    if !auth.is_some_and(|a| a.starts_with("Bearer cop-")) || !has_copilot_headers(&h) {
        return (StatusCode::UNAUTHORIZED, "bad Copilot token").into_response();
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
