//! Recall across projects, on a running node: the token of a run finds what its
//! person can read now, and nothing else. The search of the API is in the tests
//! of `ether-threads`. The node has no run slots, so no run starts and the test
//! needs no Docker and no Pi.

use ether::Node;
use ether_data::types::BackendKind;
use ether_mesh::node_id;
use ether_run_tokens::{self as run_tokens, Route};
use ether_testkit::Client;
use ether_trust::{CertBody, ManualWall, Membership, OwnerKey, Spaces, TrustRoot};
use reqwest::StatusCode;
use serde_json::{Value, json};
use tempfile::TempDir;

use crate::test_node;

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
    let mut cfg = test_node::config(tmp.path().join("referee"), vec!["default".into()]);
    cfg.slots = 0;
    Node::start(&dir, &cfg, Some(member), ManualWall::new(T0))
        .await
        .expect("node starts")
}

struct Team {
    node: Node,
    ana_id: String,
    ben_id: String,
    ana_space: String,
    house_thread: String,
}

/// Ana (the owner) and Ben. Ana makes the House project and starts a thread in
/// it, and keeps a thread in her own space. Ben is a member of House.
async fn team(tmp: &TempDir) -> Team {
    let node = start(tmp).await;
    let base = format!("http://{}/api/v1", node.http());
    let mut ana = Client::new(&base);
    let (code, _) = node.app().new_claim(true).await.unwrap();
    let me = ana
        .ok("POST", "/claim", Some(json!({"code": code, "name": "Ana"})))
        .await;
    let join = async |name: &str, ana: &mut Client| {
        let inv = ana.ok("POST", "/invites", None).await;
        let mut c = Client::new(&base);
        let p = c
            .ok(
                "POST",
                "/claim",
                Some(json!({"code": inv["code"], "name": name})),
            )
            .await;
        (c, p["id"].as_str().unwrap().to_string())
    };
    let (mut ben, ben_id) = join("Ben", &mut ana).await;
    // Invited people opt this node in to hold their personal spaces.
    let here = node.app().node_id.clone();
    ben.ok("PUT", &format!("/me/space-nodes/{here}"), None)
        .await;
    node.sync_people().await.unwrap();
    ana.ok("PATCH", "/deployment", Some(json!({"mode": "team"})))
        .await;
    let be = ana
        .ok(
            "POST",
            "/backends",
            Some(json!({"name": "Echo", "kind": "echo", "models": ["echo"], "default_model": "echo"})),
        )
        .await;
    let agent = ana
        .ok(
            "POST",
            "/agents",
            Some(json!({"name": "Rook", "backend": be["id"], "projects": [], "budget_cents": 500})),
        )
        .await;
    let house = ana
        .ok(
            "POST",
            "/projects",
            Some(json!({"name": "House", "host": "github", "repo": "acme/house", "agent": agent["id"]})),
        )
        .await;
    let house = house["id"].as_str().unwrap().to_string();
    ana.ok(
        "PATCH",
        &format!("/projects/{house}"),
        Some(json!({"add_member": ben_id})),
    )
    .await;
    let t = ana
        .ok(
            "POST",
            "/threads",
            Some(json!({"text": "The roofer quoted 12400 for slate tiles", "project": house})),
        )
        .await;
    let house_thread = t["thread"]["id"].as_str().unwrap().to_string();
    ana.ok(
        "POST",
        "/threads",
        Some(json!({"text": "Private roofer savings plan"})),
    )
    .await;
    Team {
        node,
        ana_id: me["id"].as_str().unwrap().to_string(),
        ben_id,
        ana_space: me["space"].as_str().unwrap().to_string(),
        house_thread,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_assistant_recalls_through_its_run_token() {
    let tmp = TempDir::new().unwrap();
    let t = team(&tmp).await;
    let base = format!("http://{}", t.node.gateway());
    let route = |recall: Option<&str>| Route {
        kind: BackendKind::Echo,
        upstream: String::new(),
        secret: None,
        provider: None,
        backend: "be-test".into(),
        person: None,
        azure: None,
        recall: recall.map(String::from),
    };
    run_tokens::open("tok-ana", route(Some(&t.ana_id)));
    run_tokens::open("tok-ben", route(Some(&t.ben_id)));
    run_tokens::open("tok-agent", route(None));
    let http = reqwest::Client::new();
    let call = async |token: &str, tool: &str, body: Value| {
        let r = http
            .post(format!("{base}/gw/{token}/ether/{tool}"))
            .json(&body)
            .send()
            .await
            .unwrap();
        (r.status(), r.text().await.unwrap())
    };

    // The Assistant of Ana finds her own space and House.
    let (s, text) = call(
        "tok-ana",
        "recall",
        json!({"q": "roofer", "kind": "thread"}),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{text}");
    assert!(text.contains("Private roofer savings plan"), "{text}");
    assert!(text.contains("project House"), "{text}");
    assert!(
        text.contains(&format!("thread={}", t.house_thread)),
        "{text}"
    );
    // Ben's Assistant: House only.
    let (_, text) = call("tok-ben", "recall", json!({"q": "roofer"})).await;
    assert!(!text.contains("Private"), "{text}");
    assert!(text.contains("project House"), "{text}");
    // A run that is not an Assistant in a person's own space: refused.
    let (s, _) = call("tok-agent", "recall", json!({"q": "roofer"})).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let (s, _) = call("tok-none", "recall", json!({"q": "roofer"})).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);

    // Read a thread: a member reads it; another person's space is refused.
    let team_space = "default";
    let (s, text) = call(
        "tok-ben",
        "thread",
        json!({"space": team_space, "thread": t.house_thread}),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{text}");
    assert!(text.contains("12400"), "{text}");
    assert!(text.contains("project House"), "{text}");
    let (s, _) = call(
        "tok-ben",
        "thread",
        json!({"space": t.ana_space, "thread": "th-any"}),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);

    run_tokens::close("tok-ana");
    run_tokens::close("tok-ben");
    run_tokens::close("tok-agent");
    t.node.stop().await;
}
