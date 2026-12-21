//! The model gateway has a listener of its own. The main listener (the web
//! app and the API, which a tunnel may serve) answers 404 for `/gw/...`,
//! also with a valid run token; the gateway listener serves the run token
//! and nothing else.

use ether::gateway::{self, Route};
use ether::types::BackendKind;
use ether::{NetworkKind, Node, NodeConfig};
use ether_mesh::node_id;
use ether_trust::{CertBody, ManualWall, Membership, OwnerKey, Spaces, TrustRoot};
use reqwest::StatusCode;
use serde_json::json;
use tempfile::TempDir;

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
    let mut cfg = NodeConfig::new(
        tmp.path().join("referee"),
        vec!["default".into()],
        NetworkKind::Direct,
    );
    cfg.http = "127.0.0.1:0".into();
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
    gateway::open(token, echo_route());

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

    gateway::close(token);
    let (s, _) = chat(&gw, token).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    node.stop().await;
}
