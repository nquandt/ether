//! The inference gateway. A sandbox calls the node at
//! `/gw/<run token>/...` with the front shape of its backend (Anthropic
//! messages or OpenAI chat). The node adds the real credential and forwards
//! the call, so no credential is in the sandbox.
//!
//! The gateway has a listener of its own (`gateway_http` in the node config,
//! loopback by default), apart from the web app and the API. A tunnel or a
//! proxy in front of the node therefore never reaches it, and a leaked run
//! token does not work from outside the computer.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, LazyLock, Mutex};

use axum::body::Body;
use axum::extract::{Path, Request, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};
use tokio::net::TcpListener;

use crate::app::App;
use crate::types::{ActsAs, Backend, BackendKind};

/// The service of the gateway listener: `/gw/<run token>/...` and nothing
/// else (no web app, no API).
pub fn service(app: Arc<App>) -> axum::Router {
    axum::Router::new()
        .route("/gw/{token}/{*rest}", axum::routing::post(handle))
        .fallback(|| async { StatusCode::NOT_FOUND })
        .with_state(app)
}

/// Binds the gateway listener on each of `addrs`. They share one port: a
/// later address with port 0 takes the port of the first. An address whose
/// IP is `soft` (the Docker bridge that the node found by itself) may fail:
/// the node then warns and goes on without it.
pub async fn bind(
    addrs: &[String],
    soft: Option<IpAddr>,
) -> Result<Vec<TcpListener>, crate::Error> {
    let mut out: Vec<TcpListener> = Vec::new();
    for a in addrs {
        let mut addr: SocketAddr = match a.trim().parse() {
            Ok(x) => x,
            Err(_) => tokio::net::lookup_host(a.trim())
                .await
                .ok()
                .and_then(|mut i| i.next())
                .ok_or_else(|| {
                    format!("gateway_http: {a} is not an address (for example 127.0.0.1:4748)")
                })?,
        };
        if let Some(first) = out.first() {
            let port = first.local_addr()?.port();
            if addr.port() == 0 {
                addr.set_port(port);
            } else if addr.port() != port {
                return Err(format!(
                    "gateway_http: all addresses must use one port ({a} is not on port {port})"
                )
                .into());
            }
        }
        match TcpListener::bind(addr).await {
            Ok(l) => out.push(l),
            Err(e) if soft == Some(addr.ip()) => eprintln!(
                "gateway: cannot listen on the Docker bridge {addr} ({e}); Docker runs may not reach the model gateway. Set \"gateway_http\" in config.json"
            ),
            Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => {
                return Err(format!(
                    "the model gateway cannot listen on {addr}: the port is in use. Stop what uses it, or set \"gateway_http\" in config.json to another loopback address (for example [\"127.0.0.1:4758\"])"
                )
                .into());
            }
            Err(e) => {
                return Err(format!("the model gateway cannot listen on {addr}: {e}").into());
            }
        }
    }
    if out.is_empty() {
        return Err("gateway_http: no address for the model gateway".into());
    }
    Ok(out)
}

/// The answer on the main listener for `/gw/...`: the gateway is not there.
pub async fn not_here() -> StatusCode {
    StatusCode::NOT_FOUND
}

/// What one run token may call.
#[derive(Clone, Debug)]
pub struct Route {
    pub kind: BackendKind,
    /// The upstream base URL; the path after the token is appended.
    pub upstream: String,
    pub secret: Option<String>,
    /// For `pi_login`: the Pi provider.
    pub provider: Option<String>,
    /// The backend's ID. A `github_copilot` route reads the person's GitHub
    /// token from the store at each call, so a sign-out ends it at once.
    pub backend: String,
    /// For a personal login: the person who owns it.
    pub person: Option<String>,
    /// For the Assistant in a person's own space: the person whose history
    /// the run may search (`ether/recall`, `ether/thread`). None for every
    /// other run.
    pub recall: Option<String>,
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
        // The API base comes from the Copilot token at each call.
        BackendKind::GithubCopilot => ("openai-completions", String::new()),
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

/// The Pi `api` value and the route of a run's backend. A personal login
/// serves only runs that act as its own person.
pub fn route_for(
    backend: &Backend,
    acts_as: &ActsAs,
    model: &str,
    secret: Option<String>,
) -> Result<(&'static str, Route), String> {
    if backend.kind.is_personal() {
        let own = matches!(acts_as, ActsAs::Owner { person } if backend.person.as_deref() == Some(person.as_str()));
        if !own {
            return Err(format!(
                "{} is a personal login: it serves only its own person's runs",
                backend.name
            ));
        }
    }
    let (mut api, upstream) = shape(
        backend.kind,
        backend.base_url.as_deref(),
        backend.provider.as_deref(),
    );
    let mut secret = secret;
    if backend.kind == BackendKind::GithubCopilot {
        api = crate::copilot::api_of(model);
        secret = None;
    }
    Ok((
        api,
        Route {
            kind: backend.kind,
            upstream,
            secret,
            provider: backend.provider.clone(),
            backend: backend.id.clone(),
            person: backend.person.clone(),
            recall: None,
        },
    ))
}

/// `user` when the last message is the person's, else `agent` (a follow-up
/// after tool results). Copilot counts premium requests by it.
fn initiator(body: &Value) -> &'static str {
    let items = body["messages"].as_array().or(body["input"].as_array());
    let Some(last) = items.and_then(|a| a.last()) else {
        return "user";
    };
    let tool_part = last["content"].as_array().is_some_and(|parts| {
        parts
            .iter()
            .any(|p| p["type"] == "tool_result" || p["type"] == "function_call_output")
    });
    if last["role"] == "user" && !tool_part {
        "user"
    } else {
        "agent"
    }
}

/// Whether a request has an image, for the Copilot vision header.
fn has_image(body: &Value) -> bool {
    let items = body["messages"].as_array().or(body["input"].as_array());
    items.into_iter().flatten().any(|m| {
        m["content"].as_array().is_some_and(|parts| {
            parts.iter().any(|p| {
                matches!(
                    p["type"].as_str(),
                    Some("image" | "image_url" | "input_image")
                )
            })
        })
    })
}

pub async fn handle(
    State(app): State<Arc<App>>,
    Path((token, rest)): Path<(String, String)>,
    req: Request,
) -> Response {
    let Some(route) = ROUTES.lock().expect("lock").get(&token).cloned() else {
        return (StatusCode::UNAUTHORIZED, "unknown run token").into_response();
    };
    let headers = req.headers().clone();
    let body = match axum::body::to_bytes(req.into_body(), 64 * 1024 * 1024).await {
        Ok(b) => b,
        Err(e) => return (StatusCode::BAD_REQUEST, e.to_string()).into_response(),
    };
    if let Some(op) = rest.strip_prefix("ether/") {
        return ether_tool(&app, &route, op, &body).await;
    }
    if route.kind == BackendKind::Echo {
        return echo(&body);
    }
    let mut upstream = route.upstream.clone();
    let mut copilot = None;
    if route.kind == BackendKind::GithubCopilot {
        let person = route.person.clone().unwrap_or_default();
        let github_token = match app.secret(&route.backend).await {
            Ok(Some(t)) => t,
            Ok(None) => {
                return (
                    StatusCode::UNAUTHORIZED,
                    "the GitHub Copilot login is gone: sign in again in Settings, Models",
                )
                    .into_response();
            }
            Err(e) => return (StatusCode::SERVICE_UNAVAILABLE, e.to_string()).into_response(),
        };
        match app.copilot.token(&person, &github_token).await {
            Ok(t) => {
                upstream = t.api.clone();
                copilot = Some(t.token);
            }
            Err(e) => return (StatusCode::UNAUTHORIZED, e).into_response(),
        }
    }
    let url = format!("{upstream}/{rest}");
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
        (BackendKind::GithubCopilot, _) => {
            let v: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
            let mut o = crate::copilot::with_copilot_headers(out)
                .bearer_auth(copilot.unwrap_or_default())
                .header("Openai-Intent", "conversation-edits")
                .header("X-Initiator", initiator(&v));
            if has_image(&v) {
                o = o.header("Copilot-Vision-Request", "true");
            }
            o
        }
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
/// whole loop work with no model account. For tries of the web client: when
/// the task says "markdown", the answer shows the Markdown that models write;
/// when it says "fail me", the first two calls with that task fail (the run
/// fails after its one retry), and a Retry then works.
fn echo(body: &[u8]) -> Response {
    let req: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
    if let Some(e) = echo_failure(&req) {
        return (
            StatusCode::BAD_REQUEST,
            axum::Json(json!({"error": {"message": e, "type": "invalid_request_error"}})),
        )
            .into_response();
    }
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
    let recalled = msgs.iter().any(|m| {
        m["tool_calls"]
            .as_array()
            .is_some_and(|c| c.iter().any(|t| t["function"]["name"] == "recall_search"))
    });
    let stream = req["stream"].as_bool().unwrap_or(false);
    let recall_words = recall_words(&task);

    let first_line = task.lines().next().unwrap_or("the task").trim().to_string();
    let (tool, text): (Option<(&str, Value)>, String) = if let Some(q) = &recall_words
        && !recalled
    {
        (Some(("recall_search", json!({"q": q}))), String::new())
    } else if recall_words.is_some() && last["role"] == "tool" {
        let found = tool_results
            .last()
            .map(|m| text_of(&m["content"]))
            .unwrap_or_default();
        (None, format!("From your history:\n\n{found}"))
    } else if task.to_lowercase().contains("ask me") && !asked {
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
    } else if task.to_lowercase().contains("markdown") {
        (None, echo_markdown(&first_line))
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

/// The Assistant's recall tools (`sandbox/recall.ts`): a search of the
/// person's history, and the text of one thread. They answer only for the
/// person of the run, and only for what that person can read now.
async fn ether_tool(app: &App, route: &Route, op: &str, body: &[u8]) -> Response {
    let Some(person) = &route.recall else {
        return (
            StatusCode::FORBIDDEN,
            "recall is only for the Assistant, in the person's own space",
        )
            .into_response();
    };
    let person = match app
        .spaces
        .get::<crate::types::Person>(crate::model::DEPLOYMENT, person)
        .await
    {
        Ok(Some(p)) => p,
        Ok(None) => return (StatusCode::FORBIDDEN, "the person is gone").into_response(),
        Err(e) => return (StatusCode::SERVICE_UNAVAILABLE, e.to_string()).into_response(),
    };
    let args: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
    let text = |k: &str| {
        args[k]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from)
    };
    let out = match op {
        "recall" => {
            let filter = (|| -> Result<crate::recall::Filter, String> {
                Ok(crate::recall::Filter {
                    q: text("q").unwrap_or_default(),
                    from: text("from")
                        .map(|v| crate::recall::parse_time(&v, false))
                        .transpose()?,
                    to: text("to")
                        .map(|v| crate::recall::parse_time(&v, true))
                        .transpose()?,
                    space: text("space"),
                    kinds: crate::recall::parse_kinds(&text("kind").unwrap_or_default())?,
                    limit: args["limit"].as_u64().map(|n| n as usize),
                })
            })();
            match filter {
                Ok(f) => crate::recall::search(app, &person, &f)
                    .await
                    .map(|r| crate::recall::as_text(&r))
                    .map_err(|e| e.to_string()),
                Err(e) => Err(e),
            }
        }
        "thread" => {
            crate::recall::read_thread(
                app,
                &person,
                &text("space").unwrap_or_default(),
                &text("thread").unwrap_or_default(),
            )
            .await
        }
        _ => return (StatusCode::NOT_FOUND, "no such tool").into_response(),
    };
    match out {
        Ok(t) => (StatusCode::OK, t).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, e).into_response(),
    }
}

/// The tasks that said "fail me", with the calls that failed for each.
static ECHO_FAILS: LazyLock<Mutex<HashMap<String, u32>>> = LazyLock::new(Default::default);

/// The error of an Echo call that must fail: the first two calls whose task
/// says "fail me".
fn echo_failure(req: &Value) -> Option<String> {
    let task = req["messages"]
        .as_array()?
        .iter()
        .find(|m| m["role"] == "user")
        .map(|m| text_of(&m["content"]))?;
    if !task.to_lowercase().contains("fail me") {
        return None;
    }
    let mut fails = ECHO_FAILS.lock().expect("lock");
    let n = fails.entry(task).or_default();
    if *n >= 2 {
        return None;
    }
    *n += 1;
    Some("The try-out model failed on purpose: the task says \"fail me\".".into())
}

/// The answer to a task that says "markdown": the parts that models write.
fn echo_markdown(first_line: &str) -> String {
    format!(
        "## Plan for: {first_line}\n\n\
         Steps, with **bold**, *italic* and `code`:\n\n\
         - [x] Read the payouts worker\n\
         - [x] Add a retry queue with back-off\n\
         - [ ] Update the tests\n\
         - [ ] Open a PR\n\n\
         1. First\n\
         2. Second\n   - a nested point\n\n\
         ```ts\nexport const retries = 3;\nexport function backoff(n: number) {{\n  return 2 ** n * 1000;\n}}\n```\n\n\
         | File | Change |\n| :--- | ---: |\n| `src/worker.ts` | +12 |\n| `src/queue.ts` | +40 |\n\n\
         > Note: the old route stays as a redirect.\n\n\
         See https://example.com/docs for more."
    )
}

/// The words after "recall" in a task (for Echo): "recall roof cost" calls
/// the recall_search tool with "roof cost".
fn recall_words(task: &str) -> Option<String> {
    let at = task.to_ascii_lowercase().find("recall ")?;
    let words = task[at + "recall ".len()..].lines().next()?.trim();
    (!words.is_empty()).then(|| words.to_string())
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

#[cfg(test)]
mod tests {
    use super::*;

    fn call(task: &str) -> Value {
        json!({"messages": [{"role": "user", "content": task}]})
    }

    #[tokio::test]
    async fn a_port_in_use_is_a_clear_error() {
        let taken = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = taken.local_addr().unwrap().to_string();
        let e = bind(std::slice::from_ref(&addr), None)
            .await
            .expect_err("the port is taken")
            .to_string();
        assert!(e.contains("the port is in use"), "{e}");
        assert!(e.contains("gateway_http"), "{e}");
        assert!(e.contains(&addr), "{e}");
    }

    #[tokio::test]
    async fn the_addresses_share_the_port_of_the_first() {
        let ls = bind(&["127.0.0.1:0".into()], None).await.unwrap();
        assert_eq!(ls.len(), 1);
        let port = ls[0].local_addr().unwrap().port();
        assert_ne!(port, 0);
        drop(ls);

        let e = bind(&["127.0.0.1:0".into(), "127.0.0.1:1".into()], None)
            .await
            .expect_err("two ports")
            .to_string();
        assert!(e.contains("one port"), "{e}");

        // A soft address that cannot be bound (here: the port of the first,
        // taken by the first) is left out with a warning.
        let ls = bind(
            &["127.0.0.1:0".into(), "127.0.0.1:0".into()],
            Some([127, 0, 0, 1].into()),
        )
        .await
        .unwrap();
        assert_eq!(ls.len(), 1);
    }

    #[test]
    fn echo_fails_the_first_two_calls_of_a_fail_me_task_then_works() {
        let req = call("Please fail me, test 1");
        assert!(echo_failure(&req).is_some());
        assert!(echo_failure(&req).is_some());
        assert!(echo_failure(&req).is_none());
        assert!(echo_failure(&call("A normal task")).is_none());
    }

    #[test]
    fn echo_answers_markdown_with_a_task_list_code_and_a_table() {
        let md = echo_markdown("Show markdown");
        assert!(md.contains("- [x] Read the payouts worker"));
        assert!(md.contains("```ts\nexport const retries = 3;"));
        assert!(md.contains("| File | Change |\n| :--- | ---: |"));
    }

    async fn echo_json(req: Value) -> Value {
        let r = echo(req.to_string().as_bytes());
        let b = axum::body::to_bytes(r.into_body(), 1 << 20).await.unwrap();
        serde_json::from_slice(&b).unwrap()
    }

    #[tokio::test]
    async fn echo_recalls_then_answers_with_what_it_found() {
        assert_eq!(
            recall_words("Recall roof cost\nmore").as_deref(),
            Some("roof cost")
        );
        assert_eq!(recall_words("Tidy the README"), None);
        let first = echo_json(call("recall roof cost")).await;
        let tc = &first["choices"][0]["message"]["tool_calls"][0]["function"];
        assert_eq!(tc["name"], "recall_search");
        assert_eq!(tc["arguments"], json!({"q": "roof cost"}).to_string());
        let second = echo_json(json!({"messages": [
            {"role": "user", "content": "recall roof cost"},
            {"role": "assistant", "tool_calls": [{"id": "c1", "type": "function",
                "function": {"name": "recall_search", "arguments": "{}"}}]},
            {"role": "tool", "tool_call_id": "c1", "content": "1. [message] 2026-01-02 roof 12400"},
        ]}))
        .await;
        let text = second["choices"][0]["message"]["content"].as_str().unwrap();
        assert!(text.starts_with("From your history:"), "{text}");
        assert!(text.contains("roof 12400"), "{text}");
    }
}
