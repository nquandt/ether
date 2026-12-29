//! A fake of Azure for the shared Azure OpenAI models, on loopback: the
//! managed identity endpoint (IMDS form), the Responses API of a Foundry
//! resource (`/openai/v1/responses`) and of an Azure AI Gateway
//! (`/default/models/openai/v1/responses`).
//!
//! It is strict where Azure is: each service takes only a token for its own
//! audience that is not expired, and refuses a request field that is not in
//! its reference. Its clock is the clock of the tokens.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use ether_bucket::entra::ManagedEndpoint;
use serde_json::{Value, json};
use tokio::sync::Notify;

pub const CLIENT_ID: &str = "11111111-2222-3333-4444-555555555555";
pub const FOUNDRY: &str = "https://acme.openai.azure.com";
pub const GATEWAY: &str = "https://acme-gw.ai.gateway.azure.com";
const FOUNDRY_PATH: &str = "/openai/v1/responses";
const GATEWAY_PATH: &str = "/default/models/openai/v1/responses";
const T: u64 = 1_800_000_000;
/// The life of a token, in seconds.
pub const LIFE: u64 = 3600;

/// A call to a model service, or to any other path.
#[derive(Clone, Debug)]
pub struct Call {
    pub path: String,
    pub headers: HeaderMap,
    pub body: Value,
}

/// An answer that is not the model's: what a service does in trouble.
#[derive(Clone, Debug)]
pub enum Trouble {
    /// A status, with `retry-after-ms` if there is one.
    Status(u16, Option<u64>),
    /// 200, and then a failure as the second event of the stream.
    InStream,
}

#[derive(Default)]
pub struct State_ {
    /// The answers to the next calls with a stream, before any good one.
    pub trouble: std::collections::VecDeque<Trouble>,
    pub now: u64,
    /// The time that passes after each model call, in seconds.
    pub per_call: u64,
    /// The managed identity endpoint has no identity.
    pub no_identity: bool,
    /// The resource of each token asked for.
    pub asked: Vec<String>,
    /// token → (resource, expires).
    tokens: HashMap<String, (String, u64)>,
    pub calls: Vec<Call>,
}

pub struct Azure {
    pub state: Mutex<State_>,
    /// A streamed answer to "hold" waits for this after its first item.
    pub go_on: Notify,
}

pub type F = Arc<Azure>;

/// The time in seconds.
pub type Clock = Arc<dyn Fn() -> u64 + Send + Sync>;

impl Azure {
    /// Starts the fake. `connect` gives a node what it needs to use it: the
    /// identity endpoint, the client ID, the clock of the tokens and the
    /// address of the models.
    pub async fn start(connect: impl FnOnce(ManagedEndpoint, Option<String>, Clock, &str)) -> F {
        let f = Arc::new(Azure {
            state: Mutex::new(State_ {
                now: T,
                ..Default::default()
            }),
            go_on: Notify::new(),
        });
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", l.local_addr().unwrap());
        let app = Router::new()
            .route("/identity", get(identity))
            .fallback(model)
            .with_state(f.clone());
        tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
        let clock = f.clone();
        connect(
            ManagedEndpoint::Imds(format!("{base}/identity")),
            Some(CLIENT_ID.into()),
            Arc::new(move || clock.state.lock().unwrap().now),
            &base,
        );
        f
    }

    pub fn calls(&self) -> Vec<Call> {
        self.state.lock().unwrap().calls.clone()
    }

    pub fn asked(&self) -> Vec<String> {
        self.state.lock().unwrap().asked.clone()
    }
}

async fn identity(
    State(f): State<F>,
    h: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let mut s = f.state.lock().unwrap();
    if s.no_identity {
        let e = json!({"error": "invalid_request", "error_description": "Identity not found"});
        return (StatusCode::BAD_REQUEST, axum::Json(e)).into_response();
    }
    assert_eq!(h["metadata"], "true");
    assert_eq!(q["api-version"], "2018-02-01");
    assert_eq!(q["client_id"], CLIENT_ID);
    let resource = q["resource"].clone();
    s.asked.push(resource.clone());
    let token = format!("az-token-{}", s.asked.len());
    let expires = s.now + LIFE;
    s.tokens.insert(token.clone(), (resource.clone(), expires));
    axum::Json(json!({
        "access_token": token,
        "expires_on": expires.to_string(),
        "resource": resource,
        "token_type": "Bearer",
    }))
    .into_response()
}

fn refuse(status: u16, message: &str) -> Response {
    let e = json!({"error": {"code": status.to_string(), "message": message}});
    (StatusCode::from_u16(status).unwrap(), axum::Json(e)).into_response()
}

async fn model(State(f): State<F>, uri: Uri, headers: HeaderMap, body: Bytes) -> Response {
    let path = uri.to_string();
    let body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let auth = headers.get("authorization").cloned();
    let known = {
        let mut s = f.state.lock().unwrap();
        s.calls.push(Call {
            path: path.clone(),
            headers,
            body: body.clone(),
        });
        let token = auth
            .as_ref()
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.strip_prefix("Bearer "));
        let known = token.and_then(|t| s.tokens.get(t)).cloned();
        let known = known.filter(|(_, expires)| s.now < *expires);
        s.now += s.per_call;
        known.map(|(resource, _)| resource)
    };
    let (audience, names) = match path.as_str() {
        FOUNDRY_PATH => (
            "https://cognitiveservices.azure.com",
            &["gpt-6-luna", "fast"][..],
        ),
        GATEWAY_PATH => ("https://ai.gateway.azure.com", &["support/assistant"][..]),
        _ => return refuse(404, "Resource not found"),
    };
    if known.as_deref() != Some(audience) {
        return refuse(
            401,
            "Access denied: the token is not valid for this service",
        );
    }
    let name = body["model"].as_str().unwrap_or_default();
    match name {
        "denied" => return refuse(403, "The principal lacks the required data action"),
        "refused" => return refuse(401, "The token is revoked"),
        "broken" => return refuse(500, "The backend failed"),
        "moved" => {
            return (StatusCode::TEMPORARY_REDIRECT, [("location", "/stolen")]).into_response();
        }
        n if !names.contains(&n) => return refuse(404, "The deployment does not exist"),
        _ => {}
    }
    if let Some(e) = bad_request(&body) {
        return refuse(400, &e);
    }
    let trouble = match body["stream"] == true {
        true => f.state.lock().unwrap().trouble.pop_front(),
        false => None,
    };
    const LIMIT: &str = "Your requests have exceeded the token rate limit.";
    match trouble {
        Some(Trouble::Status(status, wait)) => {
            let mut r = refuse(status, LIMIT);
            if let Some(ms) = wait {
                r.headers_mut().insert("retry-after-ms", ms.into());
            }
            return r;
        }
        Some(Trouble::InStream) => {
            let made = json!({"type": "response.created", "response": {"id": "resp_1"}});
            let failed = json!({"type": "response.failed", "response": {"id": "resp_1",
                "status": "failed", "error": {"code": "rate_limit_exceeded",
                "message": format!("{LIMIT} Please try again in 5ms.")}}});
            let text = format!("data: {made}\n\ndata: {failed}\n\n");
            return ([("content-type", "text/event-stream")], text).into_response();
        }
        None => {}
    }
    if body["stream"] != true {
        return axum::Json(
            json!({"id": "resp_1", "object": "response", "status": "completed",
            "model": name, "output": [message("OK")]}),
        )
        .into_response();
    }
    stream(f, &body)
}

/// Why the Responses API of Azure refuses this request.
fn bad_request(body: &Value) -> Option<String> {
    const FIELDS: [&str; 15] = [
        "include",
        "input",
        "instructions",
        "max_output_tokens",
        "model",
        "parallel_tool_calls",
        "prompt_cache_key",
        "prompt_cache_retention",
        "reasoning",
        "store",
        "stream",
        "temperature",
        "text",
        "tool_choice",
        "tools",
    ];
    for k in body.as_object()?.keys() {
        if !FIELDS.contains(&k.as_str()) {
            return Some(format!("Unknown parameter: '{k}'"));
        }
    }
    if body["max_output_tokens"].as_u64().is_some_and(|n| n < 16) {
        return Some("max_output_tokens is below the minimum of 16".into());
    }
    let items = body["input"].as_array()?;
    for i in items {
        let kind = i["type"].as_str().unwrap_or("message");
        if ![
            "message",
            "reasoning",
            "function_call",
            "function_call_output",
        ]
        .contains(&kind)
        {
            return Some(format!("Invalid input item: '{kind}'"));
        }
        // Each result follows the call that it answers.
        if kind == "function_call_output"
            && !items
                .iter()
                .any(|c| c["type"] == "function_call" && c["call_id"] == i["call_id"])
        {
            return Some("No tool call found for function call output".into());
        }
        // With `store: false` the service has no earlier thinking.
        if kind == "reasoning" && i["encrypted_content"].as_str() != Some("sealed-thinking") {
            return Some("The reasoning item was not found".into());
        }
    }
    None
}

fn message(text: &str) -> Value {
    json!({"type": "message", "id": "msg_1", "role": "assistant", "status": "completed",
        "content": [{"type": "output_text", "text": text, "annotations": []}]})
}

/// Thinks and calls the tool `write`; with the result, answers in text.
fn stream(f: F, body: &Value) -> Response {
    let items = body["input"].as_array().cloned().unwrap_or_default();
    let output = if items.iter().any(|i| i["type"] == "function_call_output") {
        vec![message("I wrote the notes on Azure.")]
    } else if body["tools"].as_array().is_some_and(|t| !t.is_empty()) {
        let args = json!({"path": "app/ether-notes.md", "content": "Notes from Azure\n"});
        vec![
            json!({"type": "reasoning", "id": "rs_1", "summary": [],
                "encrypted_content": "sealed-thinking"}),
            json!({"type": "function_call", "id": "fc_1", "call_id": "call_1", "name": "write",
                "arguments": args.to_string(), "status": "completed"}),
        ]
    } else {
        vec![message("Hello from Azure.")]
    };
    let mut events = vec![json!({"type": "response.created",
        "response": {"id": "resp_1", "status": "in_progress", "output": []}})];
    for (i, item) in output.iter().enumerate() {
        let mut open = item.clone();
        match item["type"].as_str() {
            Some("function_call") => open["arguments"] = "".into(),
            Some("message") => open["content"] = json!([]),
            _ => {}
        }
        events.push(json!({"type": "response.output_item.added", "output_index": i, "item": open}));
        if let Some(args) = item["arguments"].as_str() {
            let (a, b) = args.split_at(args.len() / 2);
            for delta in [a, b] {
                events.push(json!({"type": "response.function_call_arguments.delta",
                    "item_id": item["id"], "output_index": i, "delta": delta}));
            }
            events.push(json!({"type": "response.function_call_arguments.done",
                "item_id": item["id"], "output_index": i, "arguments": args}));
        }
        if item["type"] == "message" {
            let empty = json!({"type": "output_text", "text": "", "annotations": []});
            events.push(
                json!({"type": "response.content_part.added", "item_id": item["id"],
                "output_index": i, "content_index": 0, "part": empty}),
            );
            events.push(
                json!({"type": "response.output_text.delta", "item_id": item["id"],
                "output_index": i, "content_index": 0, "delta": item["content"][0]["text"]}),
            );
        }
        events.push(json!({"type": "response.output_item.done", "output_index": i, "item": item}));
    }
    events.push(
        json!({"type": "response.completed", "response": {"id": "resp_1",
        "status": "completed", "output": output, "usage": {"input_tokens": 10,
        "input_tokens_details": {"cached_tokens": 0}, "output_tokens": 5,
        "output_tokens_details": {"reasoning_tokens": 2}, "total_tokens": 15}}}),
    );
    let hold = body["input"] == "hold";
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<Result<String, std::io::Error>>();
    tokio::spawn(async move {
        for (i, e) in events.iter().enumerate() {
            let name = e["type"].as_str().unwrap();
            let _ = tx.send(Ok(format!("event: {name}\ndata: {e}\n\n")));
            if hold && i == 1 {
                f.go_on.notified().await;
            }
        }
    });
    let chunks =
        futures_util::stream::unfold(rx, |mut rx| async { rx.recv().await.map(|c| (c, rx)) });
    (
        [("content-type", "text/event-stream")],
        Body::from_stream(chunks),
    )
        .into_response()
}
