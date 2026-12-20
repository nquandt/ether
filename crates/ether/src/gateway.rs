//! The inference gateway. A sandbox calls the node at
//! `/gw/<run token>/...` with the front shape of its backend (Anthropic
//! messages or OpenAI chat). The node adds the real credential and forwards
//! the call, so no credential is in the sandbox.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

use axum::body::Body;
use axum::extract::{Path, Request};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};

use crate::types::BackendKind;

/// What one run token may call.
#[derive(Clone, Debug)]
pub struct Route {
    pub kind: BackendKind,
    /// The upstream base URL; the path after the token is appended.
    pub upstream: String,
    pub secret: Option<String>,
    /// For `pi_login`: the Pi provider.
    pub provider: Option<String>,
}

static ROUTES: LazyLock<Mutex<HashMap<String, Route>>> = LazyLock::new(Default::default);

pub fn open(token: &str, route: Route) {
    ROUTES.lock().expect("lock").insert(token.into(), route);
}

pub fn close(token: &str) {
    ROUTES.lock().expect("lock").remove(token);
}

/// The Pi `api` value and the upstream base of a backend.
pub fn shape(
    kind: BackendKind,
    base_url: Option<&str>,
    provider: Option<&str>,
) -> (&'static str, String) {
    match kind {
        BackendKind::Anthropic => ("anthropic-messages", "https://api.anthropic.com".into()),
        BackendKind::Openai => ("openai-completions", "https://api.openai.com/v1".into()),
        BackendKind::OpenaiCompatible => (
            "openai-completions",
            base_url.unwrap_or_default().trim_end_matches('/').into(),
        ),
        BackendKind::Echo => ("openai-completions", String::new()),
        BackendKind::PiLogin => match provider.unwrap_or_default() {
            "anthropic" => ("anthropic-messages", "https://api.anthropic.com".into()),
            "github-copilot" => (
                "openai-completions",
                "https://api.individual.githubcopilot.com".into(),
            ),
            _ => ("openai-completions", base_url.unwrap_or_default().into()),
        },
    }
}

pub async fn handle(Path((token, rest)): Path<(String, String)>, req: Request) -> Response {
    let Some(route) = ROUTES.lock().expect("lock").get(&token).cloned() else {
        return (StatusCode::UNAUTHORIZED, "unknown run token").into_response();
    };
    let headers = req.headers().clone();
    let body = match axum::body::to_bytes(req.into_body(), 64 * 1024 * 1024).await {
        Ok(b) => b,
        Err(e) => return (StatusCode::BAD_REQUEST, e.to_string()).into_response(),
    };
    if route.kind == BackendKind::Echo {
        return echo(&body);
    }
    let url = format!("{}/{rest}", route.upstream);
    let client = reqwest::Client::new();
    let mut out = client.post(&url).body(body.to_vec());
    for (k, v) in headers.iter() {
        let name = k.as_str();
        if matches!(
            name,
            "content-type" | "accept" | "anthropic-version" | "anthropic-beta"
        ) || name.starts_with("openai-")
        {
            out = out.header(k, v);
        }
    }
    out = match (route.kind, route.secret.as_deref()) {
        (BackendKind::Anthropic, Some(k)) => out.header("x-api-key", k),
        (BackendKind::Openai | BackendKind::OpenaiCompatible, Some(k)) => out.bearer_auth(k),
        (BackendKind::PiLogin, _) => {
            let provider = route.provider.clone().unwrap_or_default();
            match crate::harness::pi_token(&provider).await {
                Some(t) => {
                    let mut o = out.bearer_auth(t);
                    if provider == "anthropic" {
                        o = o.header("anthropic-beta", "oauth-2025-04-20");
                    }
                    if provider == "github-copilot" {
                        o = o
                            .header("copilot-integration-id", "vscode-chat")
                            .header("editor-version", "vscode/1.99.0");
                    }
                    o
                }
                None => {
                    return (
                        StatusCode::UNAUTHORIZED,
                        format!("the Pi login for {provider} is not ready: run `pi auth login {provider}` on this node"),
                    )
                        .into_response();
                }
            }
        }
        _ => out,
    };
    match out.send().await {
        Err(e) => (StatusCode::BAD_GATEWAY, e.to_string()).into_response(),
        Ok(resp) => {
            let status =
                StatusCode::from_u16(resp.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
            let mut h = HeaderMap::new();
            if let Some(ct) = resp.headers().get("content-type") {
                h.insert("content-type", ct.clone());
            }
            (status, h, Body::from_stream(resp.bytes_stream())).into_response()
        }
    }
}

/// A model with fixed answers, in the OpenAI chat shape. It writes one file,
/// asks a question when the task says "ask me", and then ends. It makes the
/// whole loop work with no model account.
fn echo(body: &[u8]) -> Response {
    let req: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
    let msgs = req["messages"].as_array().cloned().unwrap_or_default();
    let last = msgs.last().cloned().unwrap_or(Value::Null);
    let task = msgs
        .iter()
        .rev()
        .find(|m| m["role"] == "user")
        .map(|m| text_of(&m["content"]))
        .unwrap_or_default();
    let tool_results: Vec<&Value> = msgs.iter().filter(|m| m["role"] == "tool").collect();
    let asked = msgs.iter().any(|m| {
        m["tool_calls"]
            .as_array()
            .is_some_and(|c| c.iter().any(|t| t["function"]["name"] == "ask_person"))
    });
    let wrote = msgs.iter().any(|m| {
        m["tool_calls"]
            .as_array()
            .is_some_and(|c| c.iter().any(|t| t["function"]["name"] == "write"))
    });
    let stream = req["stream"].as_bool().unwrap_or(false);

    let first_line = task.lines().next().unwrap_or("the task").trim().to_string();
    let (tool, text): (Option<(&str, Value)>, String) = if task.to_lowercase().contains("ask me")
        && !asked
    {
        (
            Some((
                "ask_person",
                json!({"question": "Keep the old route as a redirect?", "options": ["Keep as redirect", "Remove it"]}),
            )),
            String::new(),
        )
    } else if !wrote || last["role"] == "user" {
        let answer = tool_results
            .iter()
            .rev()
            .map(|m| text_of(&m["content"]))
            .next()
            .unwrap_or_default();
        let rounds = msgs.iter().filter(|m| m["role"] == "user").count();
        let mut content = format!("# Notes from Ether\n\nTask: {first_line}\n\nRound {rounds}.\n");
        if asked {
            content.push_str(&format!("\nAnswer from the person: {answer}\n"));
        }
        (
            Some((
                "write",
                json!({"path": "ether-notes.md", "content": content}),
            )),
            String::new(),
        )
    } else {
        (None, format!("I wrote `ether-notes.md` for: {first_line}"))
    };

    let id = format!("echo-{}", crate::app::random_hex(4));
    let usage = json!({"prompt_tokens": 120, "completion_tokens": 30, "total_tokens": 150});
    let (delta, finish) = match &tool {
        Some((name, args)) => (
            json!({"role": "assistant", "tool_calls": [{"index": 0, "id": format!("call_{id}"), "type": "function",
                "function": {"name": name, "arguments": args.to_string()}}]}),
            "tool_calls",
        ),
        None => (json!({"role": "assistant", "content": text}), "stop"),
    };
    if !stream {
        let mut message = delta.clone();
        if let Some(calls) = message["tool_calls"].as_array_mut() {
            for c in calls {
                c.as_object_mut().map(|o| o.remove("index"));
            }
        }
        let v = json!({"id": id, "object": "chat.completion", "model": "echo",
            "choices": [{"index": 0, "message": message, "finish_reason": finish}], "usage": usage});
        return (StatusCode::OK, axum::Json(v)).into_response();
    }
    let chunk = |delta: Value, finish: Option<&str>, usage: Option<Value>| {
        let mut c = json!({"id": id, "object": "chat.completion.chunk", "model": "echo",
            "choices": [{"index": 0, "delta": delta, "finish_reason": finish}]});
        if let Some(u) = usage {
            c["usage"] = u;
        }
        format!("data: {c}\n\n")
    };
    let mut sse = chunk(delta, None, None);
    sse.push_str(&chunk(json!({}), Some(finish), Some(usage)));
    sse.push_str("data: [DONE]\n\n");
    (StatusCode::OK, [("content-type", "text/event-stream")], sse).into_response()
}

fn text_of(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Array(a) => a
            .iter()
            .filter_map(|p| p["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}
