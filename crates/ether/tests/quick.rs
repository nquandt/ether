//! Quick chats on a running node with a test clock:
//!
//! - a quick chat is a thread of the person's own space with the `quick`
//!   flag, the page context and an expiry 24 h after its last message;
//! - `GET /quick` lists the person's open quick chats only, and the thread
//!   list leaves them out;
//! - the leader's sweep closes a chat whose time is up (its messages and
//!   runs go too), but not while its run works;
//! - "Keep as thread" clears the flag and the expiry: the chat is a thread
//!   and never closes by itself.
//!
//! The node has no run slots, so a run stays queued until it is stopped. No
//! test waits on time: the clock moves by hand.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use ether::Node;
use ether_config::config::{NetworkKind, NodeConfig};
use ether_lease::{Cond, ObjectStore};
use ether_mesh::node_id;
use ether_trust::{CertBody, ManualWall, Membership, OwnerKey, Spaces, TrustRoot};
use reqwest::StatusCode;
use serde_json::{Value, json};
use tempfile::TempDir;

const T0: u64 = 1_800_000_000;
const HOUR: u64 = 3600 * 1000;

struct World {
    _tmp: TempDir,
    node: Node,
    clock: Arc<AtomicU64>,
    base: String,
}

impl World {
    fn now(&self) -> u64 {
        self.clock.load(Ordering::SeqCst)
    }

    /// Moves the clock to `at` ms after the start.
    fn at(&self, at: u64) {
        self.clock.store(T0 * 1000 + at, Ordering::SeqCst);
    }

    fn browser(&self) -> Browser {
        Browser {
            http: reqwest::Client::new(),
            base: self.base.clone(),
            cookie: None,
        }
    }

    /// Runs the leader's sweep now and gives the IDs that it closed.
    async fn sweep(&self) -> Vec<String> {
        ether::quick::sweep(self.node.app(), self.now())
            .await
            .unwrap()
    }
}

struct Browser {
    http: reqwest::Client,
    base: String,
    cookie: Option<String>,
}

impl Browser {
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
        assert_eq!(s, StatusCode::OK, "{method} {path}: {v}");
        v
    }

    async fn quick_ids(&mut self) -> Vec<String> {
        let list = self.ok("GET", "/quick", None).await;
        list.as_array()
            .unwrap()
            .iter()
            .map(|t| t["id"].as_str().unwrap().to_string())
            .collect()
    }

    async fn thread_ids(&mut self) -> Vec<String> {
        let list = self.ok("GET", "/threads", None).await;
        list.as_array()
            .unwrap()
            .iter()
            .map(|t| t["id"].as_str().unwrap().to_string())
            .collect()
    }

    async fn ask(&mut self, text: &str, context: &str) -> Value {
        self.ok(
            "POST",
            "/quick",
            Some(json!({"text": text, "context": context})),
        )
        .await["thread"]
            .clone()
    }
}

async fn start() -> World {
    let tmp = TempDir::new().unwrap();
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
    let node = Node::start(&dir, &cfg, Some(member), ManualWall::new(T0))
        .await
        .expect("node starts");
    let clock = Arc::new(AtomicU64::new(T0 * 1000));
    let c = clock.clone();
    node.app().set_clock(move || c.load(Ordering::SeqCst));
    let base = format!("http://{}", node.http());
    World {
        _tmp: tmp,
        node,
        clock,
        base,
    }
}

/// Ana claims the deployment and adds the Echo model; Ben joins.
async fn ana_and_ben(w: &World) -> (Browser, Browser) {
    let mut ana = w.browser();
    let (code, _) = w.node.app().new_claim(true).await.unwrap();
    ana.ok("POST", "/claim", Some(json!({"code": code, "name": "Ana"})))
        .await;
    ana.ok("PATCH", "/deployment", Some(json!({"mode": "team"})))
        .await;
    ana.ok(
        "POST",
        "/backends",
        Some(json!({"name": "Echo", "kind": "echo", "models": ["echo"], "default_model": "echo"})),
    )
    .await;
    let inv = ana.ok("POST", "/invites", None).await;
    let mut ben = w.browser();
    ben.ok(
        "POST",
        "/claim",
        Some(json!({"code": inv["code"], "name": "Ben"})),
    )
    .await;
    // Ben opts this node in to hold his personal space.
    let here = w.node.app().node_id.clone();
    ben.ok("PUT", &format!("/me/space-nodes/{here}"), None)
        .await;
    w.node.sync_people().await.unwrap();
    (ana, ben)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_quick_chat_is_a_flagged_thread_with_its_page() {
    let w = start().await;
    let (mut ana, _ben) = ana_and_ben(&w).await;
    let me = ana.ok("GET", "/me", None).await;
    let space = me["person"]["space"].as_str().unwrap().to_string();

    let (s, v) = ana
        .send(
            "POST",
            "/quick",
            Some(json!({"text": "  ", "context": "x"})),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");

    let view = ana
        .ok(
            "POST",
            "/quick",
            Some(json!({"text": "What is stuck, and why?", "context": " Billing · Work board\n · 29 items "})),
        )
        .await;
    let t = &view["thread"];
    assert_eq!(t["quick"], true);
    assert_eq!(t["space"], space.as_str());
    assert_eq!(t["project"], Value::Null);
    assert_eq!(t["context"], "Billing · Work board · 29 items");
    // The first message moves the expiry to 24 h after it.
    assert_eq!(t["expires"], json!(T0 * 1000 + 24 * HOUR));
    assert_eq!(view["messages"][0]["body"], "What is stuck, and why?");
    // It runs like any thread: the Assistant, as Ana.
    assert_eq!(view["run"]["worker"], "Assistant");
    assert_eq!(view["run"]["state"], "queued");

    // The same thread through the thread route.
    let id = t["id"].as_str().unwrap();
    let again = ana
        .ok("GET", &format!("/s/{space}/threads/{id}"), None)
        .await;
    assert_eq!(again["thread"]["quick"], true);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_list_has_the_persons_open_quick_chats_only() {
    let w = start().await;
    let (mut ana, mut ben) = ana_and_ben(&w).await;
    let plain = ana
        .ok("POST", "/threads", Some(json!({"text": "Tidy the README"})))
        .await["thread"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let first = ana.ask("What is stuck?", "Billing · Work board").await;
    w.at(HOUR);
    let second = ana.ask("Who leads Billing?", "Nodes · 3 online").await;
    let bens = ben.ask("What changed today?", "Inbox").await;

    // Newest first; Ben's chat and the plain thread are not in Ana's list.
    assert_eq!(
        ana.quick_ids().await,
        vec![
            second["id"].as_str().unwrap().to_string(),
            first["id"].as_str().unwrap().to_string()
        ]
    );
    assert_eq!(
        ben.quick_ids().await,
        vec![bens["id"].as_str().unwrap().to_string()]
    );
    // The thread list leaves quick chats out.
    assert_eq!(ana.thread_ids().await, vec![plain]);

    // The first closes 24 h after its message: out of the list at once.
    w.at(24 * HOUR);
    assert_eq!(
        ana.quick_ids().await,
        vec![second["id"].as_str().unwrap().to_string()]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_quick_chat_closes_24_h_after_its_last_message() {
    let w = start().await;
    let (mut ana, _ben) = ana_and_ben(&w).await;
    let t = ana.ask("What is stuck?", "Billing · Work board").await;
    let (space, id) = (
        t["space"].as_str().unwrap().to_string(),
        t["id"].as_str().unwrap().to_string(),
    );
    let path = format!("/s/{space}/threads/{id}");

    // A follow-up at 10 h moves the expiry to 34 h.
    w.at(10 * HOUR);
    let v = ana
        .ok(
            "POST",
            &format!("{path}/messages"),
            Some(json!({"text": "And BIL-220?"})),
        )
        .await;
    assert_eq!(v["thread"]["expires"], json!(T0 * 1000 + 34 * HOUR));

    // At 30 h it is open, and the sweep leaves it.
    w.at(30 * HOUR);
    assert!(w.sweep().await.is_empty());
    assert_eq!(ana.quick_ids().await, vec![id.clone()]);

    // At 34 h its time is up, but its run still waits: it stays until the
    // run ends.
    w.at(34 * HOUR);
    assert!(ana.quick_ids().await.is_empty());
    assert!(w.sweep().await.is_empty());
    ana.ok("GET", &path, None).await;

    // Stopped, the sweep closes it, with its messages, its run and the files
    // of its checkpoints (docs/design/step-files.md).
    let bucket = w.node.app().spaces.bucket();
    let files = format!("files/{space}/{id}/");
    let other = format!("files/{space}/another/p1");
    for k in [&format!("{files}p1"), &other] {
        bucket.put(k, b"a piece", Cond::IfAbsent).await.unwrap();
    }
    let v = ana.ok("POST", &format!("{path}/stop"), None).await;
    assert_eq!(v["run"]["state"], "stopped");
    let run = v["run"]["id"].as_str().unwrap().to_string();
    w.sweep().await;
    let (s, _) = ana.send("GET", &path, None).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let app = w.node.app();
    let msgs = app
        .spaces
        .list::<ether_data::types::Message>(&space, Some(&id))
        .await
        .unwrap();
    assert!(msgs.is_empty(), "{msgs:?}");
    let run = app
        .spaces
        .get::<ether_data::types::Run>(&space, &run)
        .await
        .unwrap();
    assert!(run.is_none());
    assert!(bucket.list(&files).await.unwrap().is_empty());
    assert!(bucket.get(&other).await.unwrap().is_some());
    // A sweep again finds nothing more.
    assert!(w.sweep().await.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn keep_as_thread_clears_the_flag_and_the_expiry() {
    let w = start().await;
    let (mut ana, mut ben) = ana_and_ben(&w).await;
    let t = ana
        .ask(
            "Why does the payouts test flake?",
            "Billing · Work list · BIL-220 selected",
        )
        .await;
    let (space, id) = (
        t["space"].as_str().unwrap().to_string(),
        t["id"].as_str().unwrap().to_string(),
    );

    // Only its person keeps it: Ben does not find it in his space.
    let (s, v) = ben.send("POST", &format!("/quick/{id}/keep"), None).await;
    assert_eq!(s, StatusCode::NOT_FOUND, "{v}");

    let v = ana.ok("POST", &format!("/quick/{id}/keep"), None).await;
    assert_eq!(v["thread"]["quick"], false);
    assert_eq!(v["thread"]["expires"], Value::Null);
    // The page stays with it.
    assert_eq!(
        v["thread"]["context"],
        "Billing · Work list · BIL-220 selected"
    );
    assert!(ana.quick_ids().await.is_empty());
    assert_eq!(ana.thread_ids().await, vec![id.clone()]);
    // A second keep changes nothing.
    let again = ana.ok("POST", &format!("/quick/{id}/keep"), None).await;
    assert_eq!(again["thread"]["quick"], false);

    // A message later sets no expiry, and no sweep closes it.
    let path = format!("/s/{space}/threads/{id}");
    w.at(HOUR);
    let v = ana
        .ok(
            "POST",
            &format!("{path}/messages"),
            Some(json!({"text": "Thanks"})),
        )
        .await;
    assert_eq!(v["thread"]["expires"], Value::Null);
    ana.ok("POST", &format!("{path}/stop"), None).await;
    w.at(30 * 24 * HOUR - HOUR);
    assert!(w.sweep().await.is_empty());
    ana.ok("GET", &path, None).await;
}
