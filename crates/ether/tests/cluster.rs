//! Two nodes on one folder referee, with no `ether join`: the second node
//! finds the leader by its record in the referee, sends whole requests to
//! it, and each node lists the other. A write is answered only once it is
//! in the bucket.
//!
//! Local only: direct addresses, a folder referee in a temp folder, and a
//! manual wall clock for certificates.

use ether::Node;
use ether_config::config::{NetworkKind, NodeConfig};
use ether_mesh::node_id;
use ether_trust::{CertBody, ManualWall, Membership, OwnerKey, Spaces, TrustRoot};
use reqwest::StatusCode;
use serde_json::{Value, json};
use tempfile::TempDir;

const T0: u64 = 1_800_000_000;

struct Client {
    http: reqwest::Client,
    base: String,
    cookie: Option<String>,
    /// The last answer came from the leader, whole.
    forwarded: bool,
}

impl Client {
    fn new(node: &Node) -> Self {
        Client {
            http: reqwest::Client::new(),
            base: format!("http://{}", node.http()),
            cookie: None,
            forwarded: false,
        }
    }

    fn on(&self, node: &Node) -> Self {
        Client {
            http: reqwest::Client::new(),
            base: format!("http://{}", node.http()),
            cookie: self.cookie.clone(),
            forwarded: false,
        }
    }

    async fn send(
        &mut self,
        method: &str,
        path: &str,
        body: Option<Value>,
    ) -> (StatusCode, String) {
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
        self.forwarded = resp.headers().contains_key("ether-forwarded");
        (resp.status(), resp.text().await.unwrap())
    }

    async fn ok(&mut self, method: &str, path: &str, body: Option<Value>) -> Value {
        let (s, text) = self.send(method, path, body).await;
        assert!(s.is_success(), "{method} {path}: {s} {text}");
        serde_json::from_str(&text).unwrap_or(Value::Null)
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
        let mut cfg = NodeConfig::new(
            self.tmp.path().join("referee"),
            vec!["default".into()],
            NetworkKind::Direct,
        );
        cfg.http = "127.0.0.1:0".into();
        cfg.slots = 0;
        Node::start(&dir, &cfg, Some(member), ManualWall::new(T0))
            .await
            .expect("node starts")
    }
}

async fn names_of_nodes(c: &mut Client) -> Vec<String> {
    let v = c.ok("GET", "/nodes", None).await;
    let mut names: Vec<String> = v["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| n["name"].as_str().unwrap().to_string())
        .collect();
    names.sort();
    names
}

#[tokio::test(flavor = "multi_thread")]
async fn a_second_node_joins_with_no_ticket_and_sends_whole_requests_to_the_leader() {
    let w = World::new();
    let a = w.start("node-a").await;
    let mut ana = Client::new(&a);
    let (code, _) = a.app().new_claim(true).await.unwrap();
    ana.ok("POST", "/claim", Some(json!({"code": code, "name": "Ana"})))
        .await;
    let inv = ana.ok("POST", "/invites", None).await;
    let mut ben = Client::new(&a);
    ben.ok(
        "POST",
        "/claim",
        Some(json!({"code": inv["code"], "name": "Ben"})),
    )
    .await;

    // B starts on the same referee: no ticket, no join.
    let b = w.start("node-b").await;
    assert!(!b.app().spaces.leads("deployment"));

    // Each person is who their own session says, through B.
    let mut ana_b = ana.on(&b);
    let me = ana_b.ok("GET", "/me", None).await;
    assert_eq!(me["person"]["name"], "Ana");
    assert!(ana_b.forwarded, "B sent the whole request to the leader");
    let mut ben_b = ben.on(&b);
    let me = ben_b.ok("GET", "/me", None).await;
    assert_eq!(me["person"]["name"], "Ben");
    // No session: no person, also through B.
    let mut nobody = Client::new(&b);
    let (s, _) = nobody.send("GET", "/me", None).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);

    // A write through B is on the leader once it is answered.
    ana_b
        .ok("PATCH", "/me", Some(json!({"name": "Ana Lee"})))
        .await;
    assert!(ana_b.forwarded);
    let me = ana.ok("GET", "/me", None).await;
    assert_eq!(me["person"]["name"], "Ana Lee");
    assert!(!ana.forwarded, "the leader serves its own requests");

    // Each node lists the other under Nodes.
    assert_eq!(names_of_nodes(&mut ana).await, ["node-a", "node-b"]);
    assert_eq!(names_of_nodes(&mut ana_b).await, ["node-a", "node-b"]);
    assert!(!ana_b.forwarded, "Nodes is about this node: served here");

    b.stop().await;
    a.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_write_is_answered_once_it_is_in_the_bucket() {
    let w = World::new();
    let a = w.start("node-a").await;
    let mut ana = Client::new(&a);
    let (code, _) = a.app().new_claim(true).await.unwrap();
    ana.ok("POST", "/claim", Some(json!({"code": code, "name": "Ana"})))
        .await;
    for name in ["One", "Two", "Three"] {
        let (before, _) = a.app().spaces.shipped("deployment").await.unwrap();
        ana.ok("PATCH", "/me", Some(json!({"name": name}))).await;
        let (_, shipped) = a.app().spaces.shipped("deployment").await.unwrap();
        assert!(shipped > before, "the answer came before the ship");
    }
    a.stop().await;
}
