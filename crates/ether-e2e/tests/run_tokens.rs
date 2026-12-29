//! Which token opens which route of the gateway listener: a table of each kind
//! of token with each route. A pair that is not allowed gets its refusal, and
//! nothing reaches the model service, the Git host or the package host.
//!
//! What each route then does is in the tests of that route: `gateway` and
//! `git_route` of `ether`, `egress`, `services`, `owner` and `runner` here.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::{Request, State};
use ether::Node;
use ether_data::parts::GatewayLimits;
use ether_data::parts::GitLimits;
use ether_data::types::BackendKind;
use ether_egress as egress_gw;
use ether_egress::settings::FeedHost;
use ether_egress::settings::github::PublicGithub;
use ether_mesh::node_id;
use ether_run_tokens::{self as run_tokens, Route, RunAudit};
use ether_run_tokens::{GitCred, GitRoute, Guard};
use ether_runner_link::token::{self as runner_token, Claims};
use ether_runner_link::{self as runner_conn, Expect, RunnerConn};
use ether_sandbox::names::{HOST_HEADER, KEY_HEADER};
use ether_trust::{CertBody, ManualWall, Membership, OwnerKey, Spaces, TrustRoot};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::{Error, Message};

use crate::test_node;

const T0: u64 = 1_800_000_000;
const DEP: &str = "dep-tokens";
const GUARD: Duration = Duration::from_secs(60);
const PACKAGES: &str = "packages.example.test";

/// The path and the credential of each call that reached a service outside.
type Calls = Arc<Mutex<Vec<(String, String)>>>;

/// The model service, the Git host and the package host of the test, in one.
async fn outside() -> (String, Calls) {
    let calls = Calls::default();
    let app = axum::Router::new()
        .fallback(|State(calls): State<Calls>, req: Request| async move {
            let auth = req.headers().get("authorization");
            let auth = auth.map_or("", |v| v.to_str().unwrap()).to_string();
            let path = req.uri().path().to_string();
            calls.lock().unwrap().push((path, auth));
            axum::Json(json!({"ok": true}))
        })
        .with_state(calls.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (base, calls)
}

async fn start(tmp: &TempDir, outside: &str) -> Node {
    let owner = OwnerKey::generate();
    let dir = tmp.path().join("node-tokens");
    let id = node_id(&dir).unwrap().to_string();
    let body = CertBody::new(DEP, &id, "node-tokens", Spaces::All, T0);
    let member = Membership {
        trust: TrustRoot {
            deployment: DEP.into(),
            owners: vec![owner.id()],
        },
        cert: owner.certify(&body),
    };
    let mut cfg = test_node::config(tmp.path().join("referee"), vec!["default".into()]);
    cfg.slots = 0;
    cfg.egress.github = PublicGithub::Off;
    cfg.egress.feeds = vec![FeedHost {
        host: PACKAGES.into(),
        path: None,
        upstream: Some(format!("{outside}/packages")),
    }];
    Node::start(&dir, &cfg, Some(member), ManualWall::new(T0))
        .await
        .expect("node starts")
}

/// Opens the run token `tok-tokens-<run>` with a model, a key, a repository
/// and a Git credential of this run alone.
fn open(node: &Node, outside: &str, run: &str) -> String {
    let token = format!("tok-tokens-{run}");
    let route = Route {
        kind: BackendKind::OpenaiCompatible,
        upstream: format!("{outside}/model-{run}"),
        secret: Some(format!("key-{run}")),
        provider: None,
        backend: "be-tokens".into(),
        person: None,
        azure: None,
        recall: None,
    };
    let audit = RunAudit {
        core: node.app().core.clone(),
        space: "default".into(),
        run: format!("run-tokens-{run}"),
        calls: 0,
    };
    run_tokens::open_run(&token, route, GatewayLimits::default(), audit);
    let git = GitRoute {
        epoch: 1,
        name: format!("git.example/acme/{run}"),
        upstream: format!("{outside}/acme/{run}.git"),
        public: Some(format!("https://github.com/acme/{run}.git")),
        branch: "ether/run".into(),
        read_only: false,
        cred: GitCred::Header(format!("Basic git-{run}")),
        guard: Some(Guard::default()),
        protected: vec![],
        limits: GitLimits::default(),
        mirror: None,
    };
    assert!(run_tokens::open_git(&token, git, 0));
    token
}

fn sandbox(run: &str) -> String {
    format!("ether-tokens-{run}-e1")
}

/// Binds `token` to a new egress key of the sandbox of `run`, and to one of its
/// services VM.
fn egress_keys(token: &str, run: &str) -> (String, String) {
    let (own, services) = (egress_gw::new_key(), egress_gw::new_key());
    let sb = sandbox(run);
    assert!(run_tokens::bind_egress(token, &own, &sb));
    assert!(run_tokens::bind_services(
        token,
        &services,
        &format!("{sb}-svc"),
        &sb
    ));
    (own, services)
}

/// A kind of token, and the run it belongs to.
struct Row {
    name: &'static str,
    token: String,
    run: &'static str,
    other: &'static str,
}

const ROUTES: [&str; 14] = [
    "model",
    "model-other",
    "tool",
    "git",
    "git-other",
    "git-push",
    "runner",
    "docker",
    "services",
    "stream",
    "eg-git",
    "eg-other",
    "eg-packages",
    "eg-model",
];

/// What the gateway listener answers to `row` on `route`: the status, and for
/// an open WebSocket on `/runner` also the first frame of the node.
async fn ask(node: &Node, row: &Row, route: &str) -> String {
    let (gw, t, run, other) = (node.gateway(), &row.token, row.run, row.other);
    let http = reqwest::Client::new();
    let refs = |path: String, of: &str| format!("{path}/info/refs?service=git-{of}-pack");
    let get = |url: String| http.get(format!("http://{gw}{url}"));
    let egress = |host: &str, url: String| get(url).header(KEY_HEADER, t).header(HOST_HEADER, host);
    let body = json!({"model": "m", "messages": []});
    let call = |path: &str| http.post(format!("http://{gw}/gw/{t}/{path}")).json(&body);
    let req = match route {
        "model" => call("chat/completions"),
        "model-other" => call("v1/messages"),
        "tool" => call("ether/no_such_tool"),
        "git" => get(refs(
            format!("/git/{t}/git.example/acme/{run}.git"),
            "upload",
        )),
        "git-other" => get(refs(
            format!("/git/{t}/git.example/acme/{other}.git"),
            "upload",
        )),
        "git-push" => get(refs(
            format!("/git/{t}/git.example/acme/{run}.git"),
            "receive",
        )),
        "eg-git" => egress("github.com", refs(format!("/acme/{run}.git"), "upload")),
        "eg-other" => egress("github.com", refs(format!("/acme/{other}.git"), "upload")),
        "eg-packages" => egress(PACKAGES, "/some/package".into()),
        // The egress layer opens no model, whatever the path says.
        "eg-model" => egress("models.example.test", format!("/gw/{t}/chat/completions")),
        path => return dial(node, path, row).await,
    };
    let r = tokio::time::timeout(GUARD, req.send()).await.unwrap();
    r.unwrap().status().as_u16().to_string()
}

async fn dial(node: &Node, route: &str, row: &Row) -> String {
    let path = match route {
        "stream" => "services/stream/no-such-stream",
        other => other,
    };
    let mut req = format!("ws://{}/{path}", node.gateway())
        .into_client_request()
        .unwrap();
    let bearer = format!("Bearer {}", row.token).parse().unwrap();
    req.headers_mut().insert("authorization", bearer);
    let mut ws = match tokio_tungstenite::connect_async(req).await {
        Ok((ws, _)) => ws,
        Err(Error::Http(r)) => return r.status().as_u16().to_string(),
        Err(e) => panic!("{} on {route}: {e}", row.name),
    };
    if route != "runner" {
        return "101".into();
    }
    let hello = json!({
        "type": "hello", "versions": [1, 2], "run": format!("run-tokens-{}", row.run), "epoch": 1,
        "runner": {"version": "test"},
        "harness": {"name": "pi", "version": "1.5.2", "session_formats": [3]},
        "image": null, "ack": 0, "ops": [],
        "state": {"staged": true, "turn": "p1", "pending_tools": [], "parked": false}
    });
    ws.send(Message::Text(hello.to_string().into()))
        .await
        .unwrap();
    let first = tokio::time::timeout(GUARD, ws.next()).await.unwrap();
    let Some(Ok(Message::Text(t))) = first else {
        panic!("{} on {route}: {first:?}", row.name);
    };
    let frame: Value = serde_json::from_str(&t).unwrap();
    frame["type"].as_str().unwrap().into()
}

/// Run `a` has no runner, so its token works as a plain call. Run `b` has one:
/// its token is bound to the connection of its runner.
#[tokio::test(flavor = "multi_thread")]
async fn each_token_opens_only_its_own_routes() {
    let tmp = TempDir::new().unwrap();
    let (out, calls) = outside().await;
    let node = start(&tmp, &out).await;

    let plain = open(&node, &out, "a");
    let (egress_a, services_a) = egress_keys(&plain, "a");
    let bound = open(&node, &out, "b");
    let (egress_b, services_b) = egress_keys(&bound, "b");
    let ended = open(&node, &out, "c");
    let (egress_ended, services_ended) = egress_keys(&ended, "c");
    run_tokens::finish(&ended).await;

    let key = runner_token::key(&node.app().runner_link).await.unwrap();
    let now = node.app().now();
    let claims = |d: &str, b: String, x: u64| Claims {
        d: d.into(),
        s: "default".into(),
        r: "run-tokens-b".into(),
        b,
        e: 1,
        x,
    };
    let good = now + 60_000;
    let runner = runner_token::sign(&key, &claims(DEP, sandbox("b"), good));
    let forged = runner_token::sign(&[7; 32], &claims(DEP, sandbox("b"), good));
    let expired = runner_token::sign(&key, &claims(DEP, sandbox("b"), now - 1));
    let foreign = runner_token::sign(&key, &claims("dep-other", sandbox("b"), good));
    let vm = runner_token::sign(&key, &claims(DEP, sandbox("b") + "-svc", good));
    // Good, and for this sandbox, but of another run than the one that made it.
    let other_run = Claims {
        r: "run-tokens-a".into(),
        ..claims(DEP, sandbox("b"), good)
    };
    let other_run = runner_token::sign(&key, &other_run);
    let _conn: RunnerConn = runner_conn::expect(Expect {
        run: "run-tokens-b".into(),
        epoch: 1,
        runner_token: runner.clone(),
        gateway_token: Some(bound.clone()),
        node: node.app().node_id.clone(),
        sandbox: Some(sandbox("b")),
        ..Default::default()
    });

    let rows = [
        ("unknown", "not-a-token".to_string(), "a", "b"),
        ("run", plain, "a", "b"),
        ("run-bound", bound, "b", "a"),
        ("run-ended", ended, "c", "a"),
        ("runner", runner, "b", "a"),
        ("runner-forged", forged, "b", "a"),
        ("runner-expired", expired, "b", "a"),
        ("runner-foreign", foreign, "b", "a"),
        ("runner-other-run", other_run, "b", "a"),
        ("services-vm", vm, "b", "a"),
        ("egress", egress_a, "a", "b"),
        ("egress-bound", egress_b, "b", "a"),
        ("egress-ended", egress_ended, "c", "a"),
        ("egress-svc", services_a, "a", "b"),
        ("egress-svc-bound", services_b, "b", "a"),
        ("egress-svc-ended", services_ended, "c", "a"),
    ];
    let mut got = format!("{:<17}", "");
    got += &ROUTES.map(|r| format!("{r:<12}")).concat();
    let mut table = vec![got.trim_end().to_string()];
    let mut reached = Vec::new();
    for (name, token, run, other) in rows {
        let row = Row {
            name,
            token,
            run,
            other,
        };
        let mut line = format!("{name:<17}");
        for route in ROUTES {
            line += &format!("{:<12}", ask(&node, &row, route).await);
            for (path, auth) in calls.lock().unwrap().drain(..) {
                reached.push(format!("{name} {route}: {path} {auth}").trim_end().into());
            }
        }
        table.push(line.trim_end().to_string());
    }
    assert_eq!(table.join("\n"), ANSWERS.trim_matches('\n'));
    // Only the calls that are allowed, each with the credential of its own run.
    let reached: Vec<String> = reached;
    assert_eq!(reached.join("\n"), REACHED.trim_matches('\n'));
    node.stop().await;
}

const ANSWERS: &str = "
                 model       model-other tool        git         git-other   git-push    runner      docker      services    stream      eg-git      eg-other    eg-packages eg-model
unknown          401         401         401         404         404         404         401         401         401         401         403         403         403         403
run              200         403         400         200         404         200         401         401         401         401         403         403         403         403
run-bound        403         403         403         403         403         403         401         401         401         401         403         403         403         403
run-ended        401         401         401         404         404         404         401         401         401         401         403         403         403         403
runner           401         401         401         404         404         404         welcome     409         403         403         403         403         403         403
runner-forged    401         401         401         404         404         404         401         401         401         401         403         403         403         403
runner-expired   401         401         401         404         404         404         401         401         401         401         403         403         403         403
runner-foreign   401         401         401         404         404         404         401         401         401         401         403         403         403         403
runner-other-run 401         401         401         404         404         404         401         409         403         403         403         403         403         403
services-vm      401         401         401         404         404         404         refused     409         101         404         403         403         403         403
egress           401         401         401         404         404         404         401         401         401         401         200         403         200         403
egress-bound     401         401         401         404         404         404         401         401         401         401         200         403         200         403
egress-ended     401         401         401         404         404         404         401         401         401         401         403         403         403         403
egress-svc       401         401         401         404         404         404         401         401         401         401         403         403         200         403
egress-svc-bound 401         401         401         404         404         404         401         401         401         401         403         403         200         403
egress-svc-ended 401         401         401         404         404         404         401         401         401         401         403         403         403         403
";

const REACHED: &str = "
run model: /model-a/chat/completions Bearer key-a
run git: /acme/a.git/info/refs Basic git-a
run git-push: /acme/a.git/info/refs Basic git-a
egress eg-git: /acme/a.git/info/refs Basic git-a
egress eg-packages: /packages/some/package
egress-bound eg-git: /acme/b.git/info/refs Basic git-b
egress-bound eg-packages: /packages/some/package
egress-svc eg-packages: /packages/some/package
egress-svc-bound eg-packages: /packages/some/package
";
