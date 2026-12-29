//! Azure OpenAI with the node's managed identity, direct to Foundry and
//! through an Azure AI Gateway, against a fake Azure on loopback
//! (support/fake_azure.rs). The scheduled run of a project with the real Pi
//! is in githost.rs.

use ether::Node;
use ether::gateway::{self, Route, RunAudit};
use ether_config::config::GatewayLimits;
use ether_data::types::{ActsAs, Backend, GatewayCall};
use ether_mesh::node_id;
use ether_trust::{CertBody, ManualWall, Membership, OwnerKey, Spaces, TrustRoot};
use reqwest::StatusCode;
use serde_json::{Value, json};
use tempfile::TempDir;

use crate::fake_azure::{Azure, FOUNDRY, GATEWAY, LIFE, Trouble};
use crate::test_node;

const T0: u64 = 1_800_000_000;
const COGNITIVE: &str = "https://cognitiveservices.azure.com";
const AI_GATEWAY: &str = "https://ai.gateway.azure.com";

struct Client {
    http: reqwest::Client,
    base: String,
    cookie: Option<String>,
}

impl Client {
    fn new(node: &Node) -> Self {
        Client {
            http: reqwest::Client::new(),
            base: format!("http://{}", node.http()),
            cookie: None,
        }
    }

    async fn send(&mut self, method: &str, path: &str, body: Value) -> (StatusCode, Value) {
        let url = format!("{}/api/v1{path}", self.base);
        let mut req = self.http.request(method.parse().unwrap(), url);
        if let Some(c) = &self.cookie {
            req = req.header("cookie", c);
        }
        let resp = req.json(&body).send().await.unwrap();
        if let Some(c) = resp.headers().get("set-cookie") {
            let c = c.to_str().unwrap();
            self.cookie = Some(c.split(';').next().unwrap().to_string());
        }
        let status = resp.status();
        let text = resp.text().await.unwrap();
        (status, serde_json::from_str(&text).unwrap_or(Value::Null))
    }

    async fn ok(&mut self, method: &str, path: &str, body: Value) -> Value {
        let (s, v) = self.send(method, path, body).await;
        assert!(s.is_success(), "{method} {path}: {s} {v}");
        v
    }

    /// The message of a refused POST /backends.
    async fn refused(&mut self, body: Value) -> String {
        let (s, v) = self.send("POST", "/backends", body.clone()).await;
        assert!(s.is_client_error(), "{body}: {s} {v}");
        v.to_string()
    }
}

async fn start(tmp: &TempDir) -> (Node, Client) {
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
    let mut cfg = test_node::config(tmp.path().join("referee"), vec!["default".into()]);
    cfg.slots = 0;
    let node = Node::start(&dir, &cfg, Some(member), ManualWall::new(T0))
        .await
        .expect("node starts");
    let mut ana = Client::new(&node);
    let (code, _) = node.app().new_claim(true).await.unwrap();
    ana.ok("POST", "/claim", json!({"code": code, "name": "Ana"}))
        .await;
    (node, ana)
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

#[tokio::test(flavor = "multi_thread")]
async fn an_owner_connects_a_shared_azure_model_without_a_key() {
    let tmp = TempDir::new().unwrap();
    let (node, mut ana) = start(&tmp).await;
    let az =
        Azure::start(|e, id, now, url| node.app().azure_models.set_fake(e, id, now, url)).await;

    // Direct to Foundry: the name is a known one, so there is no choice.
    let mut b = direct("gpt-6-luna");
    b["catalog"] = json!({});
    let b = ana.ok("POST", "/backends", b).await;
    assert_eq!(b["base_url"], format!("{FOUNDRY}/openai/v1"));
    assert_eq!(b["azure"], "foundry");
    assert_eq!(b["catalog"], json!({"gpt-6-luna": "gpt-6-luna"}));
    assert_eq!(
        (&b["has_secret"], &b["person"]),
        (&json!(false), &Value::Null)
    );
    assert_eq!(az.asked(), [COGNITIVE]);

    // Through the gateway, with an alias and the full URL of its catalog.
    let mut g = through_gateway("support/assistant");
    g["base_url"] = format!("{GATEWAY}/default/models/openai/v1/responses").into();
    let g = ana.ok("POST", "/backends", g).await;
    assert_eq!(g["base_url"], format!("{GATEWAY}/default/models/openai/v1"));
    assert_eq!(g["azure"], "ai_gateway");
    assert_eq!(g["catalog"], json!({"support/assistant": "gpt-6-luna"}));
    assert_eq!(az.asked(), [COGNITIVE, AI_GATEWAY]);

    // Refused before any call to Azure.
    let calls = az.calls().len();
    assert_eq!(calls, 2);
    let with = |k: &str, v: Value| {
        let mut b = direct("fast");
        b[k] = v;
        b
    };
    for (body, why) in [
        (with("azure", Value::Null), "choose the connection"),
        (with("base_url", Value::Null), "not a URL"),
        (
            with("base_url", json!(GATEWAY)),
            "Azure AI Gateway, not of a Foundry",
        ),
        (
            with("base_url", json!("https://evil.example.com")),
            "not the address of a Foundry",
        ),
        (
            with("azure", json!("ai_gateway")),
            "Foundry resource, not of an Azure AI Gateway",
        ),
        (with("secret", json!("sk-1")), "takes no API key"),
        (with("personal", json!(true)), "a model of your own"),
        (
            with("catalog", json!({})),
            "choose which Azure OpenAI model fast is",
        ),
        (with("catalog", json!({"fast": "claude-9"})), "choose which"),
        (with("default_model", json!("")), "deployment name"),
    ] {
        let said = ana.refused(body.clone()).await;
        assert!(said.contains(why), "{body}: {said}");
    }
    let inv = ana.ok("POST", "/invites", Value::Null).await;
    let mut ben = Client::new(&node);
    ben.ok(
        "POST",
        "/claim",
        json!({"code": inv["code"], "name": "Ben"}),
    )
    .await;
    let said = ben.refused(direct("fast")).await;
    assert!(said.contains("only an owner"), "{said}");
    assert_eq!(az.calls().len(), calls);

    // The answers of Azure say what to do.
    for (body, why) in [
        (direct("nope"), vec!["(404)", "Check the deployment name"]),
        (
            direct("denied"),
            vec!["(403)", "data action", "Cognitive Services OpenAI User"],
        ),
        (
            through_gateway("denied"),
            vec!["(403)", "AI Gateway Models User"],
        ),
        (
            through_gateway("nope"),
            vec!["(404)", "lists the Responses API"],
        ),
        (direct("broken"), vec!["(500)", "The backend failed."]),
        (direct("moved"), vec!["redirect (307)"]),
    ] {
        let said = ana.refused(body.clone()).await;
        for w in why {
            assert!(said.contains(w), "{body}: {said}");
        }
        assert!(!said.contains("az-token"), "{said}");
    }
    // The gateway's failures never became a direct call.
    let paths: Vec<String> = az.calls()[calls..].iter().map(|c| c.path.clone()).collect();
    let (f, g) = (
        "/openai/v1/responses",
        "/default/models/openai/v1/responses",
    );
    assert_eq!(paths, [f, f, g, g, f, f]);

    // Nothing of a refused one is kept.
    let list = ana.ok("GET", "/backends", Value::Null).await;
    assert_eq!(list.as_array().unwrap().len(), 2);
    let known = ana.ok("GET", "/azure-models", Value::Null).await;
    assert!(known.as_array().unwrap().contains(&json!("gpt-6-luna")));
    node.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_node_with_no_managed_identity_says_so() {
    let tmp = TempDir::new().unwrap();
    let (node, mut ana) = start(&tmp).await;
    let az =
        Azure::start(|e, id, now, url| node.app().azure_models.set_fake(e, id, now, url)).await;
    az.state.lock().unwrap().no_identity = true;
    let said = ana.refused(direct("gpt-6-luna")).await;
    assert!(said.contains("no Azure token"), "{said}");
    assert!(said.contains("Identity not found"), "{said}");
    assert!(az.calls().is_empty());
    node.stop().await;
}

/// The gateway route of a run, for both connections.
#[tokio::test(flavor = "multi_thread")]
async fn a_run_reaches_azure_with_the_token_of_the_node() {
    let tmp = TempDir::new().unwrap();
    let (node, mut ana) = start(&tmp).await;
    let az =
        Azure::start(|e, id, now, url| node.app().azure_models.set_fake(e, id, now, url)).await;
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
        let mut b = ana.ok("POST", "/backends", body).await;
        for name in ["broken", "moved", "refused"] {
            b["models"].as_array_mut().unwrap().push(json!(name));
        }
        let run = format!("azure-run-token-{audience}").replace(['/', ':'], "");
        gateway::open(&run, route(b));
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
        let used = gateway::meter(&run).book(0, Default::default(), None);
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
        gateway::close(&run);
    }

    // A stored endpoint of another host gets no token.
    let mut b = ana.ok("GET", "/backends", Value::Null).await[0].clone();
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
    let (node, mut ana) = start(&tmp).await;
    let az =
        Azure::start(|e, id, now, url| node.app().azure_models.set_fake(e, id, now, url)).await;
    let audit = |run: &str| RunAudit {
        app: node.app().clone(),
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
    let backend = ana.ok("POST", "/backends", direct("gpt-6-luna")).await;
    let before = az.calls().len();
    for t in ["limit-a", "limit-b", "limit-c"] {
        gateway::open_run(t, route(backend.clone()), limits, audit(t));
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
        assert_eq!(gateway::waits(t), None);
        assert!(!gateway::gave_up(t));
        gateway::finish(t).await;
        let recs = node.app().spaces.list::<GatewayCall>("default", Some(t));
        let recs = recs.await.unwrap();
        assert_eq!(recs.len(), 1, "{recs:?}");
        assert_eq!(recs[0].status, 200);
        waited += recs[0].waited_ms;
    }
    assert!(waited >= 5, "{waited}");

    // Longer than a call may wait: the error says what to do.
    let t = "limit-d";
    gateway::open_run(t, route(backend.clone()), limits, audit(t));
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
    assert!(gateway::gave_up(t));

    // The end of a run ends the wait of its call.
    let t = "limit-e";
    gateway::open_run(t, route(backend.clone()), limits, audit(t));
    let (r, ()) = tokio::join!(post(t), async {
        while gateway::waits(t).is_none() {
            tokio::task::yield_now().await;
        }
        gateway::finish(t).await;
    });
    assert_eq!(r.unwrap().status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(az.calls().len(), calls + 1);
    node.stop().await;
}
