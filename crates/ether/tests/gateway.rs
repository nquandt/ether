//! The model gateway has a listener of its own. The main listener (the web
//! app and the API, which a tunnel may serve) answers 404 for `/gw/...`,
//! also with a valid run token; the gateway listener serves the run token
//! and nothing else.
//!
//! A run token reaches only its backend's model endpoints, within the run's
//! limits, and each call leaves an audit record without headers or bodies
//! (against a fake upstream on loopback that records what reaches it).

use std::sync::{Arc, Mutex};

use axum::extract::State;
use axum::http::{HeaderMap, Uri};
use axum::response::IntoResponse;
use ether::Node;
use ether_data::parts::GatewayLimits;
use ether_data::tool_types::{ToolCall, ToolResult};
use ether_data::types::{BackendKind, GatewayCall};
use ether_mesh::node_id;
use ether_model_gateway::testing::{CLOSED, FakeTools, Heard, OPEN, run_tools_contract};
use ether_model_gateway::{ModelGateway, SILENCE};
use ether_run_tokens::{self as run_tokens, Route, RunAudit};
use ether_trust::{CertBody, ManualWall, Membership, OwnerKey, Spaces, TrustRoot};
use reqwest::StatusCode;
use serde_json::json;
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::test_node;
use crate::tools;

const T0: u64 = 1_800_000_000;

async fn start(tmp: &TempDir) -> Node {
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
    // A built web app: on the main listener, a path with no file gets its
    // page, so a `/gw` that fell through would answer 200.
    let web = tmp.path().join("web");
    std::fs::create_dir_all(&web).unwrap();
    std::fs::write(
        web.join("index.html"),
        "<!doctype html><title>Ether</title>",
    )
    .unwrap();
    let mut cfg = test_node::config(tmp.path().join("referee"), vec!["default".into()]);
    cfg.slots = 0;
    cfg.web = Some(web);
    Node::start(&dir, &cfg, Some(member), ManualWall::new(T0))
        .await
        .expect("node starts")
}

fn echo_route() -> Route {
    Route {
        kind: BackendKind::Echo,
        upstream: String::new(),
        secret: None,
        provider: None,
        backend: "be-test".into(),
        person: None,
        azure: None,
        recall: None,
    }
}

async fn chat(base: &str, token: &str) -> (StatusCode, String) {
    let r = reqwest::Client::new()
        .post(format!("{base}/gw/{token}/chat/completions"))
        .json(
            &json!({"model": "echo", "messages": [{"role": "user", "content": "Tidy the README"}]}),
        )
        .send()
        .await
        .unwrap();
    (r.status(), r.text().await.unwrap())
}

async fn get(url: &str) -> StatusCode {
    reqwest::get(url).await.unwrap().status()
}

#[tokio::test(flavor = "multi_thread")]
async fn the_gateway_is_only_on_its_own_listener() {
    let tmp = TempDir::new().unwrap();
    let node = start(&tmp).await;
    let main = format!("http://{}", node.http());
    let gw = format!("http://{}", node.gateway());
    assert_ne!(node.http(), node.gateway());
    assert!(node.gateway().ip().is_loopback(), "{}", node.gateway());

    let token = "gateway-listener-test-token";
    run_tokens::open(token, echo_route());

    // The main listener: 404 for the gateway, with a valid run token, for
    // any method and for the tools under it.
    let (s, text) = chat(&main, token).await;
    assert_eq!(s, StatusCode::NOT_FOUND, "{text}");
    assert!(!text.contains("<title>Ether</title>"), "{text}");
    let tool = reqwest::Client::new()
        .post(format!("{main}/gw/{token}/ether/recall"))
        .json(&json!({"q": "roof"}))
        .send()
        .await
        .unwrap();
    assert_eq!(tool.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        get(&format!("{main}/gw/{token}/models")).await,
        StatusCode::NOT_FOUND
    );
    assert_eq!(get(&format!("{main}/gw")).await, StatusCode::NOT_FOUND);
    // The rest of the main listener works as before.
    assert_eq!(get(&format!("{main}/api/v1/version")).await, StatusCode::OK);
    assert_eq!(get(&format!("{main}/")).await, StatusCode::OK);

    // The gateway listener serves the run token.
    let (s, text) = chat(&gw, token).await;
    assert_eq!(s, StatusCode::OK, "{text}");
    let v: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(v["model"], "echo");
    // An unknown token is refused there.
    let (s, _) = chat(&gw, "not-a-run-token").await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);

    // The gateway listener has no web app and no API.
    for path in [
        "/",
        "/index.html",
        "/threads/default/t1",
        "/api/v1/version",
        "/api/v1/me",
        "/api/openapi.json",
        "/.well-known/openid-configuration",
    ] {
        assert_eq!(
            get(&format!("{gw}{path}")).await,
            StatusCode::NOT_FOUND,
            "{path}"
        );
    }

    run_tokens::close(token);
    let (s, _) = chat(&gw, token).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    node.stop().await;
}

// ---- A fake upstream that records each call that reaches it ----

#[derive(Default)]
struct Upstream {
    /// The path and query, and the authorization header, of each call.
    calls: Mutex<Vec<(String, String)>>,
}

async fn fake_upstream() -> (String, Arc<Upstream>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let up = Arc::new(Upstream::default());
    let app = axum::Router::new()
        .fallback(
            |State(up): State<Arc<Upstream>>, uri: Uri, h: HeaderMap| async move {
                let auth = h
                    .get("authorization")
                    .map(|v| v.to_str().unwrap().to_string())
                    .unwrap_or_default();
                up.calls.lock().unwrap().push((uri.to_string(), auth));
                axum::Json(json!({"id": "up-1", "model": "fake", "choices": []}))
            },
        )
        .with_state(up.clone());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (base, up)
}

const SECRET: &str = "sk-test-owner-key";

fn upstream_route(base: &str) -> Route {
    Route {
        kind: BackendKind::OpenaiCompatible,
        upstream: base.into(),
        secret: Some(SECRET.into()),
        provider: None,
        backend: "be-test".into(),
        person: None,
        azure: None,
        recall: None,
    }
}

/// A service that streams an answer with its usage, as each API does it. Its
/// chat completions tell it only when the request asks for it.
async fn usage_upstream() -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let app = axum::Router::new().fallback(|uri: Uri, body: String| async move {
        let req: serde_json::Value = serde_json::from_str(&body).unwrap();
        let events = match uri.path() {
            "/v1/messages" => vec![
                json!({"type": "message_start", "message": {"usage":
                    {"input_tokens": 1000, "cache_read_input_tokens": 10_000, "output_tokens": 1}}}),
                json!({"type": "message_delta", "usage": {"output_tokens": 2000}}),
            ],
            _ => {
                let mut e = vec![json!({"choices": [{"delta": {"content": "Hi"}}]})];
                if req["stream_options"]["include_usage"] == true {
                    e.push(json!({"choices": [], "usage": {"prompt_tokens": 90, "completion_tokens": 10}}));
                }
                e
            }
        };
        if req["stream"] != true {
            return axum::Json(events.last().unwrap().clone()).into_response();
        }
        let text: String = events.iter().map(|e| format!("data: {e}\n\n")).collect();
        ([("content-type", "text/event-stream")], text).into_response()
    });
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    base
}

/// The count of a run comes from the provider's answers: the record of each
/// call has it, and the runner's report counts only where they told none.
#[tokio::test(flavor = "multi_thread")]
async fn the_gateway_counts_tokens_and_cost_of_each_answer() {
    let tmp = TempDir::new().unwrap();
    let node = start(&tmp).await;
    let base = usage_upstream().await;
    let sp = &node.app().spaces;
    let backend = |kind: &str| -> ether_data::types::Backend {
        serde_json::from_value(json!({
            "id": "be-test", "name": "M", "kind": kind, "models": ["m"], "default_model": "m",
            "base_url": null, "provider": null, "person": null, "has_secret": true, "created": 1,
        }))
        .unwrap()
    };
    for (kind, path, model, want) in [
        // 1000 * 3 + 10,000 * 0.3 + 2000 * 15
        (
            BackendKind::Anthropic,
            "v1/messages",
            "claude-sonnet-4-6",
            Some((13_000, 36_000)),
        ),
        // The gateway asks for the usage. A model that Ether does not know:
        // 90 * 2.5 + 10 * 10
        (
            BackendKind::Openai,
            "chat/completions",
            "own-model",
            Some((100, 325)),
        ),
        // Ether does not know what this service takes: no usage here.
        (
            BackendKind::OpenaiCompatible,
            "chat/completions",
            "own-model",
            None,
        ),
    ] {
        let name = serde_json::to_value(kind).unwrap();
        let name = name.as_str().unwrap();
        let (token, run) = (format!("usage-token-{name}"), format!("run-usage-{name}"));
        let mut route = upstream_route(&base);
        route.kind = kind;
        let audit = RunAudit {
            core: node.app().core.clone(),
            space: "default".into(),
            run: run.clone(),
            calls: 0,
        };
        run_tokens::open_run(&token, route, GatewayLimits::default(), audit);
        let meter = run_tokens::meter(&token);
        let none = ether_data::parts::Counted::default();
        let prices = || ether_model_gateway::prices(&backend(name));
        meter.start(prices(), none, &[]);
        let r = reqwest::Client::new()
            .post(format!("http://{}/gw/{token}/{path}", node.gateway()))
            .json(&json!({"model": model, "stream": true}))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::OK);
        // The answer itself is not changed.
        assert!(r.text().await.unwrap().ends_with("\n\n"));
        run_tokens::finish(&token).await;

        let recs = sp.list::<GatewayCall>("default", Some(&run)).await.unwrap();
        assert_eq!(recs.len(), 1);
        assert_eq!(recs[0].model.as_deref(), Some(model));
        let told = recs[0].cost_micros.map(|c| (recs[0].tokens(), c));
        assert_eq!(told, want, "{name}");
        let report = Some((7, 0.02));
        let b = meter.book(0, none, report);
        let (tokens, micros) = want.unwrap_or((7, 20_000));
        assert_eq!(
            (b.tokens, b.cents),
            (tokens, micros.div_ceil(10_000) as i64),
            "{name}"
        );

        // The run goes on elsewhere before it was booked: the same count,
        // from the record.
        let other = ether_usage::Meter::default();
        other.start(prices(), none, &recs);
        assert_eq!(other.book(0, none, report).tokens, tokens, "{name}");
    }
    node.stop().await;
}

/// A service that binds each thinking block to all that came before it, as
/// the newer Claude models do: the signature is the text of the request
/// before the block. It keeps each request it took or refused.
async fn binding_upstream() -> (String, Arc<Mutex<Vec<serde_json::Value>>>) {
    type Seen = Arc<Mutex<Vec<serde_json::Value>>>;
    async fn messages(
        State(seen): State<Seen>,
        axum::Json(v): axum::Json<serde_json::Value>,
    ) -> axum::response::Response {
        use axum::response::IntoResponse;
        seen.lock().unwrap().push(v.clone());
        let turns = v["messages"].as_array().unwrap();
        for (i, m) in turns.iter().enumerate() {
            assert_ne!(m["content"], json!([]), "an empty turn");
            for p in m["content"].as_array().into_iter().flatten() {
                if p["type"] == "thinking" && p["signature"] != signature(&v, i) {
                    return (
                        StatusCode::BAD_REQUEST,
                        axum::Json(json!({"type": "error", "error": {
                            "type": "invalid_request_error",
                            "message": format!("messages.{i}.content.0: Invalid `signature` in `thinking` block. The block is bound to a different conversation."),
                        }})),
                    )
                        .into_response();
                }
            }
        }
        axum::Json(json!({"next": signature(&v, turns.len())})).into_response()
    }
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let seen = Seen::default();
    let app = axum::Router::new()
        .route("/v1/messages", axum::routing::post(messages))
        .with_state(seen.clone());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (base, seen)
}

/// What a thinking block at the start of turn `i` of `v` is bound to.
fn signature(v: &serde_json::Value, i: usize) -> String {
    json!([v["tools"], v["messages"].as_array().unwrap()[..i]]).to_string()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_thread_goes_on_after_a_change_of_its_tools() {
    let tmp = TempDir::new().unwrap();
    let node = start(&tmp).await;
    let (base, seen) = binding_upstream().await;
    let token = "gateway-old-thinking-token";
    run_tokens::open(
        token,
        Route {
            kind: BackendKind::Anthropic,
            ..upstream_route(&base)
        },
    );
    let url = format!("http://{}/gw/{token}/v1/messages", node.gateway());
    let post = async |v: &serde_json::Value| {
        let r = reqwest::Client::new()
            .post(&url)
            .json(v)
            .send()
            .await
            .unwrap();
        (r.status(), r.json::<serde_json::Value>().await.unwrap())
    };
    let thinking =
        |s: &serde_json::Value| json!({"type": "thinking", "thinking": "", "signature": s});
    let text = |t: &str| json!({"type": "text", "text": t});

    // An earlier turn, with the tools of then.
    let mut v =
        json!({"tools": [{"name": "old"}], "messages": [{"role": "user", "content": "one"}]});
    let (s, first) = post(&v).await;
    assert_eq!(s, StatusCode::OK);

    // The next turn, after an update that has other tools: refused, then
    // sent again without the old thinking. The text stays; the turn that
    // was only thinking is gone.
    v["tools"] = json!([{"name": "new"}]);
    let turns = v["messages"].as_array_mut().unwrap();
    turns.push(json!({"role": "assistant", "content": [thinking(&first["next"]), text("two")]}));
    turns.push(
        json!({"role": "assistant", "content": [{"type": "redacted_thinking", "data": "x"}]}),
    );
    turns.push(json!({"role": "user", "content": "three"}));
    let (s, second) = post(&v).await;
    assert_eq!(s, StatusCode::OK, "{second}");
    {
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 3);
        assert_eq!(seen[1], v);
        assert_eq!(
            seen[2]["messages"],
            json!([
                {"role": "user", "content": "one"},
                {"role": "assistant", "content": [text("two")]},
                {"role": "user", "content": "three"},
            ])
        );
    }

    // The turn after that: the harness still sends the old blocks. The
    // gateway takes them out at once, and the new thinking stays valid.
    let turns = v["messages"].as_array_mut().unwrap();
    turns.push(json!({"role": "assistant", "content": [thinking(&second["next"]), text("four")]}));
    turns.push(json!({"role": "user", "content": "five"}));
    let (s, third) = post(&v).await;
    assert_eq!(s, StatusCode::OK, "{third}");
    {
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 4, "one request, with no refusal before it");
        assert_eq!(
            seen[3]["messages"][3]["content"],
            json!([thinking(&second["next"]), text("four")])
        );
    }

    // Any other 400 comes back as it is, once.
    let (base, up) = refusing_upstream().await;
    let token = "gateway-other-400-token";
    run_tokens::open(
        token,
        Route {
            kind: BackendKind::Anthropic,
            ..upstream_route(&base)
        },
    );
    let r = reqwest::Client::new()
        .post(format!("http://{}/gw/{token}/v1/messages", node.gateway()))
        .json(&v)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::BAD_REQUEST);
    assert_eq!(r.text().await.unwrap(), "max_tokens is too large");
    assert_eq!(up.calls.lock().unwrap().len(), 1);
    node.stop().await;
}

async fn refusing_upstream() -> (String, Arc<Upstream>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let up = Arc::new(Upstream::default());
    let app = axum::Router::new()
        .fallback(|State(up): State<Arc<Upstream>>, uri: Uri| async move {
            up.calls
                .lock()
                .unwrap()
                .push((uri.to_string(), String::new()));
            (StatusCode::BAD_REQUEST, "max_tokens is too large")
        })
        .with_state(up.clone());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (base, up)
}

/// A POST with the path exactly as given (an HTTP client would clean up
/// `..` and `%2e`), and the status of the answer.
async fn raw_post(addr: std::net::SocketAddr, path: &str, body: &str) -> u16 {
    let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
    let req = format!(
        "POST {path} HTTP/1.1\r\nhost: {addr}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    );
    s.write_all(req.as_bytes()).await.unwrap();
    let mut out = Vec::new();
    s.read_to_end(&mut out).await.unwrap();
    let text = String::from_utf8_lossy(&out);
    text.split(' ').nth(1).unwrap().parse().unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_token_reaches_only_its_model_endpoints_within_its_limits() {
    let tmp = TempDir::new().unwrap();
    let node = start(&tmp).await;
    let gw = node.gateway();
    let (base, up) = fake_upstream().await;
    let token = "gateway-allowlist-test-token";
    let run = "run-gw-test";
    run_tokens::open_run(
        token,
        upstream_route(&base),
        GatewayLimits {
            max_calls: 15,
            max_request_bytes: 1024,
            ..Default::default()
        },
        RunAudit {
            core: node.app().core.clone(),
            space: "default".into(),
            run: run.into(),
            calls: 0,
        },
    );
    let body = r#"{"model":"m","messages":[{"role":"user","content":"body-marker-7f3a"}]}"#;
    let p = |rest: &str| format!("/gw/{token}/{rest}");

    // The model endpoint works, with the owner's key added on the node.
    assert_eq!(raw_post(gw, &p("chat/completions"), body).await, 200);
    // Other endpoints of the provider, encoded and dot paths, and queries
    // that are not Pi's: 403, and nothing reaches the upstream.
    for rest in [
        "files",
        "batches",
        "fine_tuning/jobs",
        "v1/messages",
        "chat/completions/../../files",
        "chat%2fcompletions",
        "%2e%2e/files",
        "chat/%2e%2e/files",
        "chat//completions",
        "chat/completions?beta=true",
        "chat/completions?x=files",
        "ether/../files",
    ] {
        assert_eq!(raw_post(gw, &p(rest), body).await, 403, "{rest}");
    }
    // A body over the limit: 413, declared or not.
    let big = format!(r#"{{"model":"m","pad":"{}"}}"#, "x".repeat(2000));
    assert_eq!(raw_post(gw, &p("chat/completions"), &big).await, 413);
    let chunked = reqwest::Client::new()
        .post(format!("http://{gw}{}", p("chat/completions")))
        .body(reqwest::Body::wrap_stream(futures_stream(big.clone())))
        .send()
        .await
        .unwrap();
    assert_eq!(chunked.status(), StatusCode::PAYLOAD_TOO_LARGE);
    {
        let calls = up.calls.lock().unwrap();
        assert_eq!(calls.len(), 1, "{calls:?}");
        assert_eq!(calls[0].0, "/chat/completions");
        assert_eq!(calls[0].1, format!("Bearer {SECRET}"));
    }

    // The run used its 15 calls (1 + 12 refused paths + 2 too big): the
    // next one is refused with 429, with the reason, and not sent.
    let r = reqwest::Client::new()
        .post(format!("http://{gw}{}", p("chat/completions")))
        .body(body)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::TOO_MANY_REQUESTS);
    let text = r.text().await.unwrap();
    assert!(text.contains("limit of 15 model calls"), "{text}");
    assert_eq!(up.calls.lock().unwrap().len(), 1);

    // One audit record per admitted call, in order, with no secret, header
    // or body.
    run_tokens::finish(token).await;
    let recs: Vec<GatewayCall> = node
        .app()
        .spaces
        .list::<GatewayCall>("default", Some(run))
        .await
        .unwrap();
    assert_eq!(recs.len(), 15, "{recs:?}");
    assert_eq!(
        recs.iter().map(|r| r.seq).collect::<Vec<_>>(),
        (1..=15).collect::<Vec<_>>()
    );
    assert_eq!(recs[0].path, "chat/completions");
    assert_eq!(recs[0].status, 200);
    assert_eq!(recs[0].request_bytes, body.len() as u64);
    assert_eq!(recs[0].kind, BackendKind::OpenaiCompatible);
    assert_eq!(recs[1].path, "files");
    assert_eq!(recs[1].status, 403);
    assert_eq!(recs[13].status, 413);
    assert_eq!(recs[14].status, 413);
    assert_eq!(recs[0].model.as_deref(), Some("m"));
    let raw = serde_json::to_string(&recs).unwrap();
    for leak in [
        SECRET,
        token,
        "messages\":",
        "body-marker-7f3a",
        "authorization",
    ] {
        assert!(!raw.contains(leak), "{leak} in {raw}");
    }
    // The token is gone.
    assert_eq!(raw_post(gw, &p("chat/completions"), body).await, 401);
    node.stop().await;
}

/// A body in two chunks with no length, so only the read sees its size.
fn futures_stream(
    s: String,
) -> impl futures_util::Stream<Item = Result<Vec<u8>, std::io::Error>> + Send + 'static {
    let (a, b) = s.as_bytes().split_at(s.len() / 2);
    futures_util::stream::iter([Ok(a.to_vec()), Ok(b.to_vec())])
}

/// The end of a run does not wait for the model: a call that the service has
/// not answered ends with its run token, and still leaves its record. So a
/// node that stops in the middle of a turn hands the run over at once.
#[tokio::test(flavor = "multi_thread")]
async fn a_model_call_in_flight_ends_with_its_run() {
    let tmp = TempDir::new().unwrap();
    let node = start(&tmp).await;
    // A model that takes each call and never answers.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let (called, mut calls) = tokio::sync::mpsc::unbounded_channel();
    let app = axum::Router::new().fallback(move || {
        called.send(()).unwrap();
        std::future::pending::<StatusCode>()
    });
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (token, run) = ("gateway-in-flight-test-token", "run-gw-in-flight");
    run_tokens::open_run(
        token,
        upstream_route(&base),
        GatewayLimits::default(),
        RunAudit {
            core: node.app().core.clone(),
            space: "default".into(),
            run: run.into(),
            calls: 0,
        },
    );
    let url = format!("http://{}/gw/{token}/chat/completions", node.gateway());
    let call = tokio::spawn(reqwest::Client::new().post(url).body("{}").send());
    calls.recv().await.unwrap();

    run_tokens::finish(token).await;
    let status = call.await.unwrap().unwrap().status();
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    let recs = node
        .app()
        .spaces
        .list::<GatewayCall>("default", Some(run))
        .await
        .unwrap();
    assert_eq!(recs.iter().map(|r| r.status).collect::<Vec<_>>(), [503]);
    node.stop().await;
}

/// The run of a call is the one of its token, whatever the call says, and only
/// a tool call reaches the tools.
#[tokio::test]
async fn a_tool_call_acts_for_the_run_of_its_token() {
    let core = ether_testkit::core("gateway-tools").await;
    let fake = Arc::new(FakeTools::new("run-gw-tools-two"));
    let hosts = ether_model_hosts::ModelHosts::new(Default::default(), SILENCE);
    let gateway = ModelGateway::new(core.clone(), hosts, fake.clone());
    let post = async |token: &str, path: &str, input: &str| {
        let req = axum::extract::Request::post(format!("/gw/{token}/{path}"))
            .body(input.to_string().into())
            .unwrap();
        let caller = run_tokens::Caller::Http;
        let gone = std::future::pending();
        gateway.serve(caller, req, gone).await.status()
    };
    let (one, two, none) = ("tok-gw-tools-one", "tok-gw-tools-two", "tok-gw-tools-none");
    for (token, run) in [(one, "run-gw-tools-one"), (two, "run-gw-tools-two")] {
        let audit = RunAudit {
            core: core.clone(),
            space: "default".into(),
            run: run.into(),
            calls: 0,
        };
        run_tokens::open_run(token, echo_route(), GatewayLimits::default(), audit);
    }
    // A token of no run.
    run_tokens::open(none, echo_route());

    let input = r#"{"run":"run-gw-tools-two","token":"tok-gw-tools-two"}"#;
    let open = format!("ether/{OPEN}");
    let closed = format!("ether/{CLOSED}");
    assert_eq!(post(one, &open, input).await, StatusCode::OK);
    assert_eq!(post(one, &closed, input).await, StatusCode::NOT_FOUND);
    assert_eq!(post(two, &closed, "{}").await, StatusCode::OK);
    assert_eq!(post(none, &open, input).await, StatusCode::NOT_FOUND);
    let no = "tok-gw-tools-unknown";
    assert_eq!(post(no, &open, input).await, StatusCode::UNAUTHORIZED);
    // The two older tools are the gateway's own, for the Assistant alone.
    for old in ["ether/recall", "ether/thread"] {
        assert_eq!(post(one, old, "{}").await, StatusCode::FORBIDDEN);
    }
    assert_eq!(post(one, "chat/completions", "{}").await, StatusCode::OK);
    let heard = |run: &str, tool: &str, input: &str| Heard {
        run: ("default".into(), run.into()),
        tool: tool.into(),
        input: input.into(),
    };
    assert_eq!(
        fake.heard(),
        [
            heard("run-gw-tools-one", OPEN, input),
            heard("run-gw-tools-two", CLOSED, "{}"),
        ]
    );
    for t in [one, two, none] {
        run_tokens::finish(t).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_tools_of_the_node_keep_their_promises() {
    let tmp = TempDir::new().unwrap();
    let w = tools::world(&tmp).await;
    let app = w.node.app();
    // The list of the projects is for a person's own chats, not for an agent.
    let runs = [&w.agent_run, &w.ana_run].map(|c| (c.space.clone(), c.run.clone()));
    let done = async |(space, run): &(String, String)| {
        let calls = app.spaces.list::<ToolCall>(space, Some(run)).await;
        let calls = calls.unwrap();
        calls.iter().filter(|c| c.result == ToolResult::Ok).count()
    };
    let real = ether::run_tools::Tools(Arc::downgrade(app));
    run_tools_contract(&real, &runs, "ether_work_list", "ether_project_list", done).await;
    w.node.stop().await;
}
