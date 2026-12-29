//! A stop always ends: the node stops while browsers hold connections open
//! (the live event stream, an idle keep-alive connection) and while a run is
//! busy in a step that never ends by itself (a clone from a Git host that
//! does not answer).
//!
//! The time limits here are guards only. Each test sets the bounds of the
//! stop so that the guard tells apart the outcomes: the drain bound is far
//! above the guard, so a stop within the guard drained by itself; the run
//! hand-over bound is small, so the stuck run is left at once.

use std::time::Duration;

use axum::Router;
use axum::routing::get;
use ether::Node;
use ether_config::config::{NetworkKind, NodeConfig};
use ether_git::hosts::GitHosts;
use ether_mesh::node_id;
use ether_sandbox::harness::SandboxKind;
use ether_trust::{CertBody, ManualWall, Membership, OwnerKey, Spaces, TrustRoot};
use reqwest::StatusCode;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::time::timeout;

const T0: u64 = 1_800_000_000;
/// A guard only: no wait in these tests should come near it.
const GUARD: Duration = Duration::from_secs(60);
/// Far above the guard: a stop that ends within the guard did not need it.
const LONG: Duration = Duration::from_secs(600);

async fn start(tmp: &TempDir, edit: impl FnOnce(&mut NodeConfig)) -> Node {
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
    edit(&mut cfg);
    Node::start(&dir, &cfg, Some(member), ManualWall::new(T0))
        .await
        .expect("node starts")
}

/// Claims the deployment; returns the session cookie.
async fn claim(node: &Node, http: &reqwest::Client) -> String {
    let (code, _) = node.app().new_claim(true).await.unwrap();
    let resp = http
        .post(format!("http://{}/api/v1/claim", node.http()))
        .json(&json!({"code": code, "name": "Ana"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let c = resp.headers()["set-cookie"].to_str().unwrap();
    c.split(';').next().unwrap().to_string()
}

async fn post(http: &reqwest::Client, node: &Node, cookie: &str, path: &str, body: Value) -> Value {
    let resp = http
        .post(format!("http://{}/api/v1{path}", node.http()))
        .header("cookie", cookie)
        .json(&body)
        .send()
        .await
        .unwrap();
    let status = resp.status();
    let v: Value = resp.json().await.unwrap_or(Value::Null);
    assert_eq!(status, StatusCode::OK, "{path}: {v}");
    v
}

/// The live event stream and an idle keep-alive connection do not hold the
/// stop: the stream ends when the node stops, and the HTTP server drains by
/// itself, well before its bound.
#[tokio::test(flavor = "multi_thread")]
async fn a_stop_ends_while_browsers_hold_connections() {
    let tmp = TempDir::new().unwrap();
    let node = start(&tmp, |c| c.stop_drain_ms = LONG.as_millis() as u64).await;
    let http = reqwest::Client::new();
    let cookie = claim(&node, &http).await;

    // An idle keep-alive connection: the client keeps it in its pool.
    let resp = http
        .get(format!("http://{}/api/v1/version", node.http()))
        .send()
        .await
        .unwrap();
    assert!(resp.status().is_success());
    resp.bytes().await.unwrap();

    // The live event stream, as the web client opens it. The first event
    // shows that the stream runs.
    let mut events = reqwest::Client::new()
        .get(format!("http://{}/api/v1/events", node.http()))
        .header("cookie", &cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(events.status(), StatusCode::OK);
    let first = timeout(GUARD, events.chunk())
        .await
        .expect("an event within the guard")
        .unwrap()
        .expect("the stream runs");
    assert!(String::from_utf8_lossy(&first).contains("change"));

    timeout(GUARD, node.stop())
        .await
        .expect("the node stops without its drain bound");

    // The stream ended (it was not cut off by an abort: the drain bound was
    // not reached).
    let end = timeout(GUARD, async {
        loop {
            match events.chunk().await {
                Ok(Some(_)) => continue,
                other => return other,
            }
        }
    })
    .await
    .expect("the stream ends");
    assert!(matches!(end, Ok(None)), "{end:?}");
    drop(http);
}

/// Before the node stops for an update, the open event streams get a
/// `restart` event with the new version, so the browser shows an update and
/// not a failure. The stop then ends by itself: the update loop does not
/// hold it for the drain bound.
#[tokio::test(flavor = "multi_thread")]
async fn a_restart_for_an_update_is_told_to_the_browsers_first() {
    let tmp = TempDir::new().unwrap();
    let node = start(&tmp, |c| c.stop_drain_ms = LONG.as_millis() as u64).await;
    let http = reqwest::Client::new();
    let cookie = claim(&node, &http).await;
    let mut events = http
        .get(format!("http://{}/api/v1/events", node.http()))
        .header("cookie", &cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(events.status(), StatusCode::OK);
    let first = timeout(GUARD, events.chunk())
        .await
        .expect("an event within the guard")
        .unwrap()
        .expect("the stream runs");
    assert!(!String::from_utf8_lossy(&first).contains("restart"));

    node.app().updater.request_restart("9.9.9");
    let told = timeout(GUARD, async {
        let mut seen = String::new();
        while let Ok(Some(c)) = events.chunk().await {
            seen.push_str(&String::from_utf8_lossy(&c));
            if seen.contains("event: restart") && seen.contains('}') {
                break;
            }
        }
        seen
    })
    .await
    .expect("the restart event within the guard");
    let line = told
        .lines()
        .skip_while(|l| *l != "event: restart")
        .find_map(|l| l.strip_prefix("data: "))
        .expect("the data of the restart event");
    let notice: Value = serde_json::from_str(line).unwrap();
    assert_eq!(notice, json!({"version": "9.9.9"}));

    timeout(GUARD, node.stop())
        .await
        .expect("the node stops without its drain bound");
}

/// A Git host that takes connections and never answers. It says when the
/// first one comes, so the test knows that the run is in its clone.
async fn silent_host() -> (String, tokio::sync::oneshot::Receiver<()>) {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    let (tx, rx) = tokio::sync::oneshot::channel();
    tokio::spawn(async move {
        let mut tx = Some(tx);
        let mut held = Vec::new();
        while let Ok((s, _)) = l.accept().await {
            held.push(s);
            if let Some(tx) = tx.take() {
                let _ = tx.send(());
            }
        }
    });
    (format!("http://{addr}"), rx)
}

/// A run that does not hand over (its clone hangs) does not hold the stop:
/// after the hand-over bound the node leaves it, as runs are durable.
#[tokio::test(flavor = "multi_thread")]
async fn a_stop_leaves_a_run_that_does_not_hand_over() {
    let tmp = TempDir::new().unwrap();
    // The REST API of the fake GitHub: only the user of the token
    // and the repository that the token reaches.
    let api = {
        let router = Router::new()
            .route(
                "/user",
                get(|| async { axum::Json(json!({"login": "ether-bot", "id": 1})) }),
            )
            .route(
                "/repos/team/app",
                get(|| async { axum::Json(json!({"default_branch": "main"})) }),
            );
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(l, router).await.unwrap() });
        format!("http://{addr}")
    };
    let (git, mut cloning) = silent_host().await;
    let node = start(&tmp, |c| {
        c.slots = 1;
        c.sandbox = SandboxKind::Host;
        c.pr_poll_ms = 100;
        c.git_hosts = GitHosts {
            github_api: Some(api),
            github_git: Some(git),
            ado_git: None,
            ..Default::default()
        };
        c.stop_runs_ms = 200;
        c.stop_drain_ms = LONG.as_millis() as u64;
    })
    .await;
    let http = reqwest::Client::new();
    let cookie = claim(&node, &http).await;
    let be = post(
        &http,
        &node,
        &cookie,
        "/backends",
        json!({"name": "Echo", "kind": "echo", "models": ["echo"], "default_model": "echo"}),
    )
    .await;
    post(
        &http,
        &node,
        &cookie,
        "/git",
        json!({"host": "github", "token": "gh-test-token"}),
    )
    .await;
    let p = post(
        &http,
        &node,
        &cookie,
        "/projects",
        json!({"name": "App", "host": "github", "repo": "team/app"}),
    )
    .await;
    post(
        &http,
        &node,
        &cookie,
        "/threads",
        json!({"project": p["id"], "text": "Write the notes", "backend": be["id"]}),
    )
    .await;

    // The run is in its clone, which never ends by itself.
    timeout(GUARD, &mut cloning)
        .await
        .expect("the run clones within the guard")
        .unwrap();

    timeout(GUARD, node.stop())
        .await
        .expect("the node stops after the hand-over bound");
}
