//! The work items from Azure DevOps with the rest of the node: a person starts
//! one and changes it, and the outbox puts a comment there one time. How the
//! items come in, the schedules and the triggers are in the tests of
//! `ether-automation`.

use std::path::Path;

use axum::http::StatusCode;
use ether::Node;
use ether_data::types::WorkSync;
use ether_data::util::iso_of;
use ether_git::hosts::GitHosts;
use ether_mesh::node_id;
use ether_testkit::fake_work_items::{self, F, T, item};
use ether_trust::{CertBody, ManualWall, Membership, OwnerKey, Spaces, TrustRoot};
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
    async fn send(&mut self, method: &str, path: &str, body: Value) -> (StatusCode, Value) {
        let url = format!("{}/api/v1{path}", self.base);
        let mut req = self.http.request(method.parse().unwrap(), url);
        if let Some(c) = &self.cookie {
            req = req.header("cookie", c);
        }
        if !body.is_null() {
            req = req.json(&body);
        }
        let resp = req.send().await.unwrap();
        if let Some(c) = resp.headers().get("set-cookie") {
            self.cookie = Some(c.to_str().unwrap().split(';').next().unwrap().into());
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

    async fn get(&mut self, path: &str) -> Value {
        self.ok("GET", path, Value::Null).await
    }

    /// The item `AB#<n>`, or null.
    async fn item(&mut self, n: u64) -> Value {
        let all = self.get("/work").await;
        let key = format!("AB#{n}");
        let found = all.as_array().unwrap().iter().find(|i| i["key"] == *key);
        found.cloned().unwrap_or(Value::Null)
    }
}

async fn start_node(tmp: &Path) -> Node {
    let owner = OwnerKey::generate();
    let trust = TrustRoot {
        deployment: "dep-1".into(),
        owners: vec![owner.id()],
    };
    let dir = tmp.join("node");
    let id = node_id(&dir).unwrap().to_string();
    let body = CertBody::new("dep-1", &id, "node", Spaces::All, T0);
    let m = Membership {
        trust,
        cert: owner.certify(&body),
    };
    let mut cfg = test_node::config(tmp.join("referee"), vec!["default".into()]);
    // The test reads when it wants, and no run starts.
    cfg.slots = 0;
    cfg.scheduler = false;
    cfg.pr_poll_ms = 100;
    cfg.git_hosts = GitHosts::default();
    Node::start(&dir, &cfg, Some(m), ManualWall::new(T0))
        .await
        .expect("node starts")
}

struct World {
    _tmp: TempDir,
    node: Node,
    fake: F,
    c: Client,
    pid: String,
}

impl World {
    async fn new() -> World {
        let (fake, org) = fake_work_items::start().await;
        let tmp = TempDir::new().unwrap();
        let node = start_node(tmp.path()).await;
        let mut c = Client {
            http: reqwest::Client::new(),
            base: format!("http://{}", node.http()),
            cookie: None,
        };
        let (code, _) = node.app().new_claim(true).await.unwrap();
        c.ok("POST", "/claim", json!({"code": code, "name": "Ana"}))
            .await;
        let echo =
            json!({"name": "Echo", "kind": "echo", "models": ["echo"], "default_model": "echo"});
        c.ok("POST", "/backends", echo).await;
        let conn = json!({"host": "azure_devops", "token": "ado-test-token", "org": org});
        c.ok("POST", "/git", conn).await;
        let p = json!({"name": "App", "host": "azure_devops", "repo": "Web App/app"});
        let p = c.ok("POST", "/projects", p).await;
        World {
            pid: p["id"].as_str().unwrap().into(),
            _tmp: tmp,
            node,
            fake,
            c,
        }
    }

    fn path(&self) -> String {
        format!("/projects/{}/work-source", self.pid)
    }

    async fn turn_on(&mut self) -> Value {
        let b = json!({"host": "azure_devops", "project": "web app", "tag": " ether "});
        self.c.ok("PUT", &self.path(), b).await
    }

    /// Reads the items there now, as a person asks for it.
    async fn read(&mut self) {
        // One read of a project in 5 seconds: the last one was long ago.
        let id = format!("ws_{}", self.pid);
        let spaces = &self.node.app().spaces;
        spaces
            .patch::<WorkSync>("default", &id, json!({"at": 1}))
            .await
            .unwrap();
        let path = format!("{}/sync", self.path());
        self.c.ok("POST", &path, Value::Null).await;
    }
}

/// The rules of the copy hold in the routes of the work items too: Azure
/// DevOps is correct for the title, the text and the state, and a thread of
/// Ether stays with the item.
#[tokio::test(flavor = "multi_thread")]
async fn a_person_works_on_an_item_of_azure_devops() {
    let mut w = World::new().await;
    w.fake.lock().unwrap().items = vec![
        item(11, "User Story", "Show the total", "New"),
        item(12, "Task", "Fix the cart", "New"),
    ];
    w.turn_on().await;
    let id = |v: &Value| v["id"].as_str().unwrap().to_string();
    let (a, b) = (id(&w.c.item(11).await), id(&w.c.item(12).await));

    // The title, the text and the state are changed there only.
    let path = format!("/work/{a}");
    for b in [
        json!({"title": "x"}),
        json!({"body": "x"}),
        json!({"state": "done"}),
    ] {
        let (s, v) = w.c.send("PATCH", &path, b).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
        assert!(v["message"].as_str().unwrap().contains("Azure DevOps"));
    }

    // A person starts it: the board shows that it goes on, the thread knows
    // the item, and what Azure DevOps says does not take that away.
    let t = w.c.ok("POST", &format!("{path}/start"), Value::Null).await;
    assert_eq!(t["thread"]["source"]["number"], 11);
    assert_eq!(t["thread"]["source"]["host"], "azure_devops");
    assert_eq!(w.c.item(11).await["state"], "doing");
    fake_work_items::change(&w.fake, 11, |i| i.title = "Show the total with tax".into());
    w.read().await;
    let v = w.c.item(11).await;
    assert_eq!(v["title"], "Show the total with tax");
    assert_eq!(v["state"], "doing");
    assert_eq!(v["thread"], t["thread"]["id"]);

    // The started one and one with a comment are deleted there: they are
    // items of Ether now, which a person changes.
    let said = json!({"body": "Wait for the design"});
    w.c.ok("POST", &format!("/work/{b}/comments"), said).await;
    w.fake.lock().unwrap().items.clear();
    w.read().await;
    assert_eq!(w.c.item(11).await["source"]["live"], false);
    assert_eq!(w.c.item(12).await["source"]["live"], false);
    let done = json!({"state": "done"});
    w.c.ok("PATCH", &path, done).await;
    assert_eq!(w.c.item(11).await["state"], "done");
    w.node.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_comment_goes_to_azure_devops_one_time() {
    let mut w = World::new().await;
    {
        let mut f = w.fake.lock().unwrap();
        f.items = vec![item(5, "Task", "Fix it", "New")];
        f.comments = vec![json!({"id": 1, "text": "<div>Please use <b>UTC</b></div>",
            "createdDate": iso_of(T + 5000), "createdBy": {"id": "mia", "displayName": "Mia Chen"}})];
    }
    w.turn_on().await;
    let id = w.c.item(5).await["id"].as_str().unwrap().to_string();
    let body = json!({"body": "Use Vec<String>\nand no more"});
    w.c.ok("POST", &format!("/work/{id}/comments"), body).await;
    // The outbox sends it.
    let mut poll = tokio::time::interval(std::time::Duration::from_millis(50));
    while w.fake.lock().unwrap().comments.len() < 2 {
        poll.tick().await;
    }
    let sent = w.fake.lock().unwrap().comments[1].clone();
    let text = sent["text"].as_str().unwrap();
    assert!(
        text.starts_with("Ana in Ether:<br><br>Use Vec&lt;String&gt;<br>and no more"),
        "{text}"
    );
    // Azure DevOps can drop the hidden mark: the comment is Ether's own also
    // then, and shows one time.
    let plain = text.split("<!--").next().unwrap().trim().to_string();
    w.fake.lock().unwrap().comments[1]["text"] = json!(plain);
    let there = w.c.get(&format!("/work/{id}/source-comments")).await;
    assert_eq!(
        there,
        json!([{"id": 1, "author_name": "Mia Chen", "body": "Please use **UTC**", "created": T + 5000}])
    );
    let here = w.c.get(&format!("/work/{id}/comments")).await;
    assert_eq!(here.as_array().unwrap().len(), 1);
    w.node.stop().await;
}
