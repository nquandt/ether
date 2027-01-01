//! The model calls of a run through the gateway of a node: Azure OpenAI with
//! the managed identity of the node, a service that limits its calls, and a
//! personal login to GitHub Copilot. The services are fakes on loopback. What
//! needs no run is in the tests of `ether-models`, and the scheduled run of a
//! project on Azure with the real Pi is in githost.rs.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering::SeqCst};
use std::time::Duration;

use ether::Node;
use ether_data::parts::GatewayLimits;
use ether_data::types::{ActsAs, Backend, GatewayCall};
use ether_git::device_flow::SignInState;
use ether_model_gateway as gateway;
use ether_model_hosts::copilot::CopilotHosts;
use ether_models::testing::{GitHub, TOKEN_LIFE_MS, has_copilot_headers};
use ether_run_tokens::{self as run_tokens, Route, RunAudit};
use ether_testkit::{Client, GUARD, membership};
use ether_trust::{ManualWall, OwnerKey};
use reqwest::StatusCode;
use serde_json::{Value, json};
use tempfile::TempDir;

use crate::fake_azure::{Azure, FOUNDRY, GATEWAY, LIFE, Trouble};
use crate::test_node;

const T0: u64 = 1_800_000_000;
const COGNITIVE: &str = "https://cognitiveservices.azure.com";
const AI_GATEWAY: &str = "https://ai.gateway.azure.com";

/// A node with no place for a run, its owner, and the ID of the owner.
async fn start(tmp: &TempDir, copilot: CopilotHosts) -> (Node, Client, String) {
    let dir = tmp.path().join("node-1");
    let member = membership(&OwnerKey::generate(), &dir, "dep-1", "node-1");
    let mut cfg = test_node::config(tmp.path().join("referee"), vec!["default".into()]);
    cfg.slots = 0;
    cfg.copilot_hosts = copilot;
    let node = Node::start(&dir, &cfg, Some(member), ManualWall::new(T0))
        .await
        .expect("node starts");
    let (code, _) = node.app().new_claim(true).await.unwrap();
    let (ana, id) = claim(&node, json!(code), "Ana").await;
    (node, ana, id)
}

/// A person who comes in with a code, and their ID.
async fn claim(node: &Node, code: Value, name: &str) -> (Client, String) {
    let mut c = Client::new(&format!("http://{}/api/v1", node.http()));
    let body = json!({"code": code, "name": name});
    let me = c.ok("POST", "/claim", Some(body)).await;
    let id = me["id"].as_str().unwrap().to_string();
    (c, id)
}

fn direct(model: &str) -> Value {
    json!({"name": "Luna", "kind": "azure_openai", "azure": "foundry", "base_url": FOUNDRY,
        "models": [model], "default_model": model, "catalog": {model: "gpt-6-luna"}})
}

fn through_gateway(alias: &str) -> Value {
    json!({"name": "Luna", "kind": "azure_openai", "azure": "ai_gateway", "base_url": GATEWAY,
        "models": [alias], "default_model": alias, "catalog": {alias: "gpt-6-luna"}})
}

fn route(b: Value) -> Route {
    let b: Backend = serde_json::from_value(b).unwrap();
    let agent = ActsAs::Agent { agent: "a".into() };
    let (api, route) = gateway::route_for(&b, &agent, &b.default_model, None).unwrap();
    assert_eq!(api, "openai-responses");
    route
}

/// The gateway route of a run, for both connections.
#[tokio::test(flavor = "multi_thread")]
async fn a_run_reaches_azure_with_the_token_of_the_node() {
    let tmp = TempDir::new().unwrap();
    let (node, mut ana, _) = start(&tmp, CopilotHosts::default()).await;
    let azure = &node.app().model_hosts.azure;
    let az = Azure::start(|e, id, now, url| azure.set_fake(e, id, now, url)).await;
    let http = reqwest::Client::new();
    for (body, model, audience, path) in [
        (direct("fast"), "fast", COGNITIVE, "/openai/v1/responses"),
        (
            through_gateway("support/assistant"),
            "support/assistant",
            AI_GATEWAY,
            "/default/models/openai/v1/responses",
        ),
    ] {
        let mut b = ana.ok("POST", "/backends", Some(body)).await;
        for name in ["broken", "moved", "refused"] {
            b["models"].as_array_mut().unwrap().push(json!(name));
        }
        let run = format!("azure-run-token-{audience}").replace(['/', ':'], "");
        run_tokens::open(&run, route(b));
        let gw = format!("http://{}/gw/{run}", node.gateway());
        let post = |input: &str, model: &str| {
            http.post(format!("{gw}/responses"))
                .bearer_auth(&run)
                .header("api-key", "from-the-sandbox")
                .header("x-from-the-sandbox", "1")
                .json(&json!({"model": model, "input": input, "stream": true, "store": false}))
                .send()
        };

        // The answer streams: its first event comes while the model holds
        // the others.
        let mut r = post("hold", model).await.unwrap();
        assert_eq!(r.status(), StatusCode::OK);
        assert_eq!(r.headers()["content-type"], "text/event-stream");
        let first = r.chunk().await.unwrap().unwrap();
        let mut text = String::from_utf8(first.to_vec()).unwrap();
        assert!(text.contains("response.created"), "{text}");
        assert!(!text.contains("response.completed"), "{text}");
        az.go_on.notify_one();
        while let Some(c) = r.chunk().await.unwrap() {
            text.push_str(std::str::from_utf8(&c).unwrap());
        }
        assert!(text.contains("Hello from Azure."), "{text}");
        assert!(text.contains("response.completed"), "{text}");
        // Its usage is counted.
        let used = run_tokens::meter(&run).book(0, Default::default(), None);
        assert_eq!(used.tokens, 15);

        // Azure gets the token of the node, and none of the sandbox's
        // headers.
        let call = az.calls().pop().unwrap();
        assert_eq!(call.path, path);
        assert_eq!(call.body["model"], model);
        let auth = call.headers["authorization"].to_str().unwrap();
        assert!(auth.starts_with("Bearer az-token-"), "{auth}");
        for h in ["api-key", "x-from-the-sandbox"] {
            assert!(!call.headers.contains_key(h), "{h}");
        }

        // One token until it is near its end, then a new one, for the same
        // audience.
        let asked = az.asked();
        assert_eq!(asked.last().unwrap(), audience);
        assert_eq!(post("hi", model).await.unwrap().status(), StatusCode::OK);
        assert_eq!(az.asked(), asked);
        az.state.lock().unwrap().now += LIFE;
        assert_eq!(post("hi", model).await.unwrap().status(), StatusCode::OK);
        let again = az.asked();
        assert_eq!(again.len(), asked.len() + 1);
        assert_eq!(again.last().unwrap(), audience);

        // An error of the service comes as it is: no second try, and no
        // other endpoint.
        let calls = az.calls().len();
        let r = post("hi", "broken").await.unwrap();
        assert_eq!(r.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert!(r.text().await.unwrap().contains("The backend failed"));
        assert_eq!(az.calls().len(), calls + 1);
        assert_eq!(az.calls().pop().unwrap().path, path);

        // A redirect is not followed: the token stays.
        let r = post("hi", "moved").await.unwrap();
        assert_eq!(r.status(), StatusCode::BAD_GATEWAY);
        assert!(!r.headers().contains_key("location"));
        let said = r.text().await.unwrap();
        assert!(!said.contains("az-token"), "{said}");
        assert!(az.calls().iter().all(|c| c.path != "/stolen"));

        // A refused token is not used again.
        let asked = az.asked().len();
        let r = post("hi", "refused").await.unwrap();
        assert_eq!(r.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(post("hi", model).await.unwrap().status(), StatusCode::OK);
        assert_eq!(az.asked().len(), asked + 1);

        // Another deployment, or a tool that the service runs: not sent.
        let calls = az.calls().len();
        let r = post("hi", "another").await.unwrap();
        assert_eq!(r.status(), StatusCode::FORBIDDEN);
        let r = http
            .post(format!("{gw}/responses"))
            .json(&json!({"model": model, "input": "hi", "store": false,
                "tools": [{"type": "mcp", "server_url": "https://evil.example.com"}]}))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::FORBIDDEN);
        assert_eq!(az.calls().len(), calls);

        // Only the Responses API.
        let calls = az.calls().len();
        for other in [
            "chat/completions",
            "responses/resp_1",
            "files",
            "../responses",
        ] {
            let r = http
                .post(format!("{gw}/{other}"))
                .json(&json!({"model": model}))
                .send()
                .await
                .unwrap();
            assert!(r.status().is_client_error(), "{other}: {}", r.status());
        }
        assert_eq!(az.calls().len(), calls);
        run_tokens::close(&run);
    }

    // A stored endpoint of another host gets no token.
    let mut b = ana.ok("GET", "/backends", None).await[0].clone();
    b["base_url"] = "https://evil.example.com/openai/v1".into();
    let b: Backend = serde_json::from_value(b).unwrap();
    let agent = ActsAs::Agent { agent: "a".into() };
    assert!(gateway::route_for(&b, &agent, &b.default_model, None).is_err());
    node.stop().await;
}

/// Runs of one model share its limit, whatever the service says and how: the
/// calls wait on the node and go again, and the sandbox sees only the answer.
#[tokio::test(flavor = "multi_thread")]
async fn a_call_over_the_rate_limit_waits_and_goes_again() {
    let tmp = TempDir::new().unwrap();
    let (node, mut ana, _) = start(&tmp, CopilotHosts::default()).await;
    let azure = &node.app().model_hosts.azure;
    let az = Azure::start(|e, id, now, url| azure.set_fake(e, id, now, url)).await;
    let audit = |run: &str| RunAudit {
        core: node.app().core.clone(),
        space: "default".into(),
        run: run.into(),
        calls: 0,
    };
    let http = reqwest::Client::new();
    let post = |token: &str| {
        http.post(format!("http://{}/gw/{token}/responses", node.gateway()))
            .json(&json!({"model": "gpt-6-luna", "input": "hi", "stream": true, "store": false}))
            .send()
    };
    let limits = GatewayLimits::default();
    let backend = ana
        .ok("POST", "/backends", Some(direct("gpt-6-luna")))
        .await;
    let before = az.calls().len();
    for t in ["limit-a", "limit-b", "limit-c"] {
        run_tokens::open_run(t, route(backend.clone()), limits, audit(t));
    }
    az.state.lock().unwrap().trouble = [
        Trouble::Status(429, Some(5)),
        Trouble::InStream,
        Trouble::Status(429, Some(5)),
        Trouble::Status(529, Some(5)),
    ]
    .into();
    let (a, b, c) = tokio::join!(post("limit-a"), post("limit-b"), post("limit-c"));
    for r in [a, b, c] {
        let r = r.unwrap();
        assert_eq!(r.status(), StatusCode::OK);
        let text = r.text().await.unwrap();
        // The whole stream, from its first event, one time.
        assert_eq!(text.matches("event: response.created").count(), 1, "{text}");
        assert!(text.contains("Hello from Azure."), "{text}");
        assert!(!text.contains("rate limit"), "{text}");
    }
    assert_eq!(az.calls().len(), before + 7);
    // One audit record for each call of a sandbox, with the time it waited.
    let mut waited = 0;
    for t in ["limit-a", "limit-b", "limit-c"] {
        assert_eq!(run_tokens::waits(t), None);
        assert!(!run_tokens::gave_up(t));
        run_tokens::finish(t).await;
        let recs = node.app().spaces.first::<GatewayCall>("default", Some(t));
        let recs = recs.await.unwrap();
        assert_eq!(recs.len(), 1, "{recs:?}");
        assert_eq!(recs[0].status, 200);
        waited += recs[0].waited_ms;
    }
    assert!(waited >= 5, "{waited}");

    // Longer than a call may wait: the error says what to do.
    let t = "limit-d";
    run_tokens::open_run(t, route(backend.clone()), limits, audit(t));
    let long = Trouble::Status(429, Some(3 * 3_600_000));
    az.state.lock().unwrap().trouble = [long].into();
    let calls = az.calls().len();
    let r = post(t).await.unwrap();
    assert_eq!(r.status(), StatusCode::TOO_MANY_REQUESTS);
    let e = r.text().await.unwrap();
    for part in ["gpt-6-luna is over its rate limit", "3 hours", "more quota"] {
        assert!(e.contains(part), "{part}: {e}");
    }
    assert_eq!(az.calls().len(), calls + 1);
    assert!(run_tokens::gave_up(t));

    // The end of a run ends the wait of its call.
    let t = "limit-e";
    run_tokens::open_run(t, route(backend.clone()), limits, audit(t));
    let (r, ()) = tokio::join!(post(t), async {
        while run_tokens::waits(t).is_none() {
            tokio::task::yield_now().await;
        }
        run_tokens::finish(t).await;
    });
    assert_eq!(r.unwrap().status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(az.calls().len(), calls + 1);
    node.stop().await;
}

// ---- GitHub Copilot ----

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

/// The login is the person's own: a run of another person or of an agent never
/// has it. The gateway sends the Copilot token, and gets a new one in time.
#[tokio::test(flavor = "multi_thread")]
async fn a_person_signs_in_to_copilot_and_only_their_runs_use_it() {
    /// When the clock of the tokens starts, in ms.
    const T0_MS: u64 = T0 * 1000;
    let github = GitHub::start(T0_MS).await;
    let tmp = TempDir::new().unwrap();
    let (node, mut ana, ana_id) = start(&tmp, github.hosts()).await;
    let app = node.app().clone();
    let copilot = &app.model_hosts.copilot;
    let clock = Arc::new(AtomicU64::new(T0_MS));
    let now = clock.clone();
    copilot.set_clock(move || now.load(SeqCst));
    app.models.sign_ins.set_poll_unit(Duration::ZERO);
    let gw = format!("http://{}", node.gateway());
    let inv = ana.ok("POST", "/invites", None).await;
    let (mut ben, ben_id) = claim(&node, inv["code"].clone(), "Ben").await;
    // Ben lets this node hold his personal space.
    ben.ok("PUT", &format!("/me/space-nodes/{}", app.node_id), None)
        .await;
    node.sync_people().await.unwrap();

    ana.ok("POST", "/copilot/sign-in", None).await;
    let mut rx = app.models.sign_ins.watch(&ana_id).expect("a sign-in");
    let settled = rx.wait_for(|s| s.state != SignInState::Pending);
    let settled = tokio::time::timeout(GUARD, settled).await;
    let settled = settled.expect("the sign-in settles").unwrap().clone();
    assert_eq!(settled.state, SignInState::SignedIn, "{settled:?}");
    let be_id = settled.backend.unwrap();
    let to = json!({"default_model": "gemini-3.8-flash"});
    ana.ok("PATCH", &format!("/backends/{be_id}"), Some(to))
        .await;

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
        assert!(gateway::route_for(&backend, &other, "gemini-3.8-flash", secret.clone()).is_err());
    }

    // ---- The gateway ----
    let acts = ActsAs::Owner {
        person: ana_id.clone(),
    };
    let (api, route) =
        gateway::route_for(&backend, &acts, "gemini-3.8-flash", secret.clone()).unwrap();
    assert_eq!(api, "openai-completions");
    assert!(
        route.secret.is_none(),
        "the GitHub token is not in the route"
    );
    let (api, _) =
        gateway::route_for(&backend, &acts, "claude-sonnet-4.6", secret.clone()).unwrap();
    assert_eq!(api, "anthropic-messages");
    let run_token = "copilot-test-run-token";
    run_tokens::open(run_token, route);

    let (s, text) = chat_call(&gw, run_token, "user").await;
    assert_eq!(s, StatusCode::OK, "{text}");
    let (s, text) = chat_call(&gw, run_token, "tool").await;
    assert_eq!(s, StatusCode::OK, "{text}");
    // The token from the sign-in is still valid: no new exchange.
    assert_eq!(github.exchanges(), 1);
    {
        let chats = github.chats.lock().unwrap();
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
    clock.store(T0_MS + TOKEN_LIFE_MS - 4 * 60 * 1000, SeqCst);
    let (s, text) = chat_call(&gw, run_token, "user").await;
    assert_eq!(s, StatusCode::OK, "{text}");
    assert_eq!(github.exchanges(), 2);
    assert_eq!(
        github.chats.lock().unwrap()[2].0["authorization"],
        "Bearer cop-2;exp=1;proxy-ep=proxy.example.invalid"
    );
    let (s, _) = chat_call(&gw, run_token, "user").await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(github.exchanges(), 2);

    // ---- Signed out ----
    let (s, _) = ana.send("DELETE", "/copilot", None).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    assert_eq!(app.secret(&be_id).await.unwrap(), None);
    let (s, _) = chat_call(&gw, run_token, "user").await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    run_tokens::close(run_token);

    node.stop().await;
}

/// The setup counts a model as each way to get one gives it: in a team, the
/// login of one person is not enough.
#[tokio::test(flavor = "multi_thread")]
async fn a_team_has_a_model_only_when_it_is_shared() {
    let github = GitHub::start(T0 * 1000).await;
    let tmp = TempDir::new().unwrap();
    let (node, mut ana, ana_id) = start(&tmp, github.hosts()).await;
    let sign_ins = &node.app().models.sign_ins;
    sign_ins.set_poll_unit(Duration::ZERO);
    let has_model = async |c: &mut Client| c.ok("GET", "/setup", None).await["has_model"].clone();
    assert_eq!(has_model(&mut ana).await, false);

    ana.ok("POST", "/copilot/sign-in", None).await;
    let mut rx = sign_ins.watch(&ana_id).expect("a sign-in");
    let settled = rx.wait_for(|s| s.state != SignInState::Pending);
    let settled = tokio::time::timeout(GUARD, settled).await;
    let state = settled.expect("the sign-in settles").unwrap().state;
    assert_eq!(state, SignInState::SignedIn);
    for (mode, has) in [("just_me", true), ("team", false)] {
        ana.ok("PATCH", "/deployment", Some(json!({ "mode": mode })))
            .await;
        assert_eq!(has_model(&mut ana).await, has, "{mode}");
    }
    let echo = json!({"name": "Echo", "kind": "echo", "models": ["echo"], "default_model": "echo"});
    ana.ok("POST", "/backends", Some(echo)).await;
    assert_eq!(has_model(&mut ana).await, true);
    node.stop().await;
}
