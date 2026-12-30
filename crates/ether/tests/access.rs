//! The upgrade of a deployment from before the access checks, and a change that
//! another site asks for. Who may do what in a project is in the tests of
//! `ether-projects` and `ether-threads`.
//!
//! Local only: direct addresses, a folder referee in a temp folder, a manual
//! wall clock for certificates, and no run slots (no run starts, so no
//! Docker and no Pi). Each node's view of the people is brought up to date
//! with `Node::sync_people`, so no test waits for a timer.

use ether::Node;
use ether_data::model::DEPLOYMENT;
use ether_data::types::Deployment;
use ether_mesh::node_id;
use ether_trust::{CertBody, ManualWall, Membership, OwnerKey, Spaces, TrustRoot};
use reqwest::StatusCode;
use serde_json::{Value, json};
use tempfile::TempDir;

use crate::test_node;

const T0: u64 = 1_800_000_000;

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

    async fn send(&mut self, method: &str, path: &str, body: Option<Value>) -> (StatusCode, Value) {
        let url = format!("{}/api/v1{path}", self.base);
        let mut req = self.http.request(method.parse().unwrap(), url);
        if let Some(c) = &self.cookie {
            req = req.header("cookie", c);
        }
        if let Some(b) = body {
            req = req.json(&b);
        }
        let resp = req.send().await.unwrap();
        if let Some(c) = resp.headers().get("set-cookie") {
            let c = c.to_str().unwrap();
            self.cookie = Some(c.split(';').next().unwrap().to_string());
        }
        let status = resp.status();
        let text = resp.text().await.unwrap();
        (status, serde_json::from_str(&text).unwrap_or(Value::Null))
    }

    async fn ok(&mut self, method: &str, path: &str, body: Option<Value>) -> Value {
        let (s, v) = self.send(method, path, body).await;
        assert!(s.is_success(), "{method} {path}: {s} {v}");
        v
    }
}

struct World {
    tmp: TempDir,
    owner: OwnerKey,
    trust: TrustRoot,
}

impl World {
    fn new() -> Self {
        let owner = OwnerKey::generate();
        let trust = TrustRoot {
            deployment: "dep-1".into(),
            owners: vec![owner.id()],
        };
        World {
            tmp: TempDir::new().unwrap(),
            owner,
            trust,
        }
    }

    async fn start(&self, name: &str) -> Node {
        let dir = self.tmp.path().join(name);
        let id = node_id(&dir).unwrap().to_string();
        let body = CertBody::new("dep-1", &id, name, Spaces::All, T0);
        let member = Membership {
            trust: self.trust.clone(),
            cert: self.owner.certify(&body),
        };
        let mut cfg = test_node::config(self.tmp.path().join("referee"), vec!["default".into()]);
        cfg.slots = 0;
        Node::start(&dir, &cfg, Some(member), ManualWall::new(T0))
            .await
            .expect("node starts")
    }
}

/// The agent `id`, from the list of agents.
async fn agent_of(c: &mut Client, id: &str) -> Value {
    let all = c.ok("GET", "/agents", None).await;
    all.as_array()
        .unwrap()
        .iter()
        .find(|a| a["id"] == id)
        .cloned()
        .unwrap_or_else(|| panic!("no agent {id} in {all}"))
}

/// A deployment from before the access checks: projects whose agent does
/// not list them. The node that leads the deployment space adds each one to
/// its agent once; a later change by the owner stays.
#[tokio::test]
async fn the_upgrade_assigns_each_project_to_its_agent_once() {
    let w = World::new();
    let node = w.start("node-a").await;
    let (mut ana, mut ben, agent) = team(&node).await;
    let agent_id = agent["id"].as_str().unwrap().to_string();
    // A new deployment starts with the upgrade done.
    let d = node
        .app()
        .spaces
        .get::<Deployment>(DEPLOYMENT, "deployment")
        .await
        .unwrap()
        .unwrap();
    assert!(d.agents_assigned);

    // Ben is not an owner, so his project is not on the agent: the shape of
    // the data before this upgrade. The deployment has not run it yet.
    let p = ben
        .ok(
            "POST",
            "/projects",
            Some(json!({"name": "Docs", "host": "github", "repo": "acme/docs", "agent": agent_id})),
        )
        .await;
    let pid = p["id"].as_str().unwrap().to_string();
    let a = agent_of(&mut ana, &agent_id).await;
    assert_eq!(a["projects"], json!([]), "{a}");
    node.app()
        .spaces
        .patch::<Deployment>(DEPLOYMENT, "deployment", json!({"agents_assigned": false}))
        .await
        .unwrap();

    node.sync_people().await.unwrap();
    let a = agent_of(&mut ana, &agent_id).await;
    assert_eq!(a["projects"], json!([pid]), "{a}");
    let view = ben
        .ok(
            "POST",
            "/threads",
            Some(json!({"project": pid, "text": "Write the guide"})),
        )
        .await;
    assert_eq!(view["run"]["state"], "queued");

    // Once only: the owner takes the project off the agent, and it stays off.
    ana.ok(
        "PATCH",
        &format!("/agents/{agent_id}"),
        Some(json!({"projects": []})),
    )
    .await;
    node.sync_people().await.unwrap();
    let a = agent_of(&mut ana, &agent_id).await;
    assert_eq!(a["projects"], json!([]), "{a}");

    node.stop().await;
}

/// Ana claims (the owner), Ben is invited; a team with a shared model and an
/// agent.
async fn team(node: &Node) -> (Client, Client, Value) {
    let mut ana = Client::new(node);
    let (code, _) = node.app().new_claim(true).await.unwrap();
    ana.ok("POST", "/claim", Some(json!({"code": code, "name": "Ana"})))
        .await;
    let inv = ana.ok("POST", "/invites", None).await;
    let mut ben = Client::new(node);
    ben.ok(
        "POST",
        "/claim",
        Some(json!({"code": inv["code"], "name": "Ben"})),
    )
    .await;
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
    (ana, ben, agent)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_change_from_another_site_is_refused() {
    let w = World::new();
    let node = w.start("node-a").await;
    let http = reqwest::Client::new();
    let url = format!("http://{}/api/v1/sign-out", node.http());
    for (site, refused) in [
        (Some("cross-site"), true),
        (Some("same-site"), true),
        (Some("same-origin"), false),
        (Some("none"), false),
        (None, false),
    ] {
        let mut req = http.post(&url);
        if let Some(s) = site {
            req = req.header("sec-fetch-site", s);
        }
        let status = req.send().await.unwrap().status();
        assert_eq!(
            status == StatusCode::FORBIDDEN,
            refused,
            "{site:?}: {status}"
        );
    }
    // Reads are not affected: a link from another site opens the page.
    let read = http
        .get(format!("http://{}/api/v1/version", node.http()))
        .header("sec-fetch-site", "cross-site");
    assert_eq!(read.send().await.unwrap().status(), StatusCode::OK);
    node.stop().await;
}
