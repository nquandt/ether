//! The seed paths (`/api/seed`): off without `--allow-seed`, owner only,
//! seeded objects need a `seed-` ID, an answer or a stop ends a seeded run at
//! once, and removal deletes exactly the seeded and marked objects.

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
}

impl Client {
    async fn send(&mut self, method: &str, path: &str, body: Option<Value>) -> (StatusCode, Value) {
        let url = format!("{}{path}", self.base);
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

    async fn api(&mut self, method: &str, path: &str, body: Option<Value>) -> (StatusCode, Value) {
        self.send(method, &format!("/api/v1{path}"), body).await
    }
}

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
    let mut cfg = NodeConfig::new(
        tmp.path().join("referee"),
        vec!["default".into()],
        NetworkKind::Direct,
    );
    cfg.http = "127.0.0.1:0".into();
    cfg.slots = 0;
    Node::start(&dir, &cfg, Some(member), ManualWall::new(T0))
        .await
        .expect("node starts")
}

fn thread(id: &str, run: &str, state: &str) -> Value {
    json!({"id": id, "space": "", "project": null, "repo": null, "title": "Seeded thread",
        "created_by": "", "worker": "Assistant", "state": state, "run": run,
        "work_item": null, "pr": null, "created": 1, "updated": 2})
}

fn run(id: &str, thread: &str, state: &str, person: &str) -> Value {
    json!({"id": id, "space": "", "thread": thread, "project": null,
        "acts_as": {"kind": "owner", "person": person}, "worker": "Assistant",
        "backend": "", "model": "demo", "state": state, "step": 1, "plan": [],
        "holder": "", "holder_name": "", "lease_epoch": 0, "lease_until": 0,
        "repo": null, "base": null, "branch": null, "pr": null, "changes": null,
        "spent_cents": 0, "tokens": 0,
        "question": {"text": "Which one?", "options": ["A", "B"]},
        "error": null, "activity": null, "started": 1, "updated": 2})
}

#[tokio::test(flavor = "multi_thread")]
async fn seed_writes_and_removes_exactly_the_demo_data() {
    let tmp = TempDir::new().unwrap();
    let node = start(&tmp).await;
    let base = format!("http://{}", node.http());
    let mut c = Client {
        http: reqwest::Client::new(),
        base: base.clone(),
        cookie: None,
    };
    let (code, _) = node.app().new_claim(true).await.unwrap();
    let (s, me) = c
        .api("POST", "/claim", Some(json!({"code": code, "name": "Ana"})))
        .await;
    assert_eq!(s, StatusCode::OK, "{me}");
    let pid = me["id"].as_str().unwrap().to_string();

    // Off by default.
    let (s, v) = c.send("POST", "/api/seed", Some(json!({}))).await;
    assert_eq!(s, StatusCode::NOT_FOUND, "{v}");
    ether::seed::allow(true);

    // Owner only.
    let (s, inv) = c.api("POST", "/invites", None).await;
    assert_eq!(s, StatusCode::OK);
    let mut ben = Client {
        http: reqwest::Client::new(),
        base: base.clone(),
        cookie: None,
    };
    let (s, _) = ben
        .api(
            "POST",
            "/claim",
            Some(json!({"code": inv["code"], "name": "Ben"})),
        )
        .await;
    assert_eq!(s, StatusCode::OK);
    let (s, _) = ben.send("DELETE", "/api/seed", None).await;
    assert_eq!(s, StatusCode::FORBIDDEN);

    // A seeded object needs a seed- ID.
    let (s, v) = c
        .send(
            "POST",
            "/api/seed",
            Some(json!({"put": [{"space": "me", "kind": "thread", "data": thread("th_1", "seed-r1", "needs_you")}]})),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");

    // A real thread, which removal must keep.
    let (s, be) = c
        .api(
            "POST",
            "/backends",
            Some(json!({"name": "Echo", "kind": "echo", "models": ["echo"], "default_model": "echo"})),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{be}");
    let (s, real) = c
        .api("POST", "/threads", Some(json!({"text": "A real thread"})))
        .await;
    assert_eq!(s, StatusCode::OK, "{real}");

    // Two seeded threads with a run that waits for an answer, a message
    // and an Inbox item; and a member marked as seeded.
    let msg = json!({"id": "seed-m1", "thread": "seed-t1", "author": "agent", "author_id": "x",
        "author_name": "Rook", "body": "Which one?", "from": null, "created": 3});
    let inbox = json!({"id": "seed-i1", "space": "", "kind": "question", "project": null,
        "thread": "seed-t1", "run": "seed-r1", "person": null, "title": "Which one?", "body": "",
        "options": ["A", "B"], "answer": null, "resolved": null, "snoozed_until": null, "created": 3});
    // A file with its content; what it is comes from the bytes.
    let file = json!({"id": "seed-f1", "thread": "seed-t1", "run": "seed-r1", "worker": "Rook",
        "name": "a/page.html", "version": 1, "created": 3, "kind": "image", "content": "PHA+aGk="});
    let ben_person = ben_id(&mut c).await;
    let (s, v) = c
        .send(
            "POST",
            "/api/seed",
            Some(json!({
                "put": [
                    {"space": "me", "kind": "thread", "data": thread("seed-t1", "seed-r1", "needs_you")},
                    {"space": "me", "kind": "run", "data": run("seed-r1", "seed-t1", "needs_input", &pid)},
                    {"space": "me", "kind": "message", "data": msg},
                    {"space": "me", "kind": "inbox", "data": inbox},
                    {"space": "me", "kind": "savedfile", "data": file},
                    {"space": "me", "kind": "thread", "data": thread("seed-t2", "seed-r2", "running")},
                    {"space": "me", "kind": "run", "data": run("seed-r2", "seed-t2", "running", &pid)},
                ],
                "mark": [{"space": "deployment", "kind": "person", "id": ben_person}],
            })),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["written"], 7);
    assert_eq!(v["marked"], 1);
    let space = me["space"].as_str().unwrap().to_string();
    let (s, t1) = c
        .api("GET", &format!("/s/{space}/threads/seed-t1"), None)
        .await;
    assert_eq!(s, StatusCode::OK, "{t1}");
    assert_eq!(t1["thread"]["space"], space);
    assert_eq!(t1["run"]["state"], "needs_input");
    // A working seeded run is held far ahead, so no node takes it.
    assert!(t1["run"]["lease_until"].as_u64().unwrap() > 4_000_000_000_000);
    assert_eq!(t1["messages"].as_array().unwrap().len(), 1);

    let (s, v) = c
        .api("GET", &format!("/s/{space}/threads/seed-t1/files"), None)
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v[0]["name"], "page.html");
    assert_eq!(v[0]["kind"], "html");
    let page = c
        .http
        .get(format!(
            "{base}/api/v1/s/{space}/threads/seed-t1/files/seed-f1/content"
        ))
        .header("cookie", c.cookie.as_ref().unwrap())
        .send()
        .await
        .unwrap();
    assert_eq!(page.text().await.unwrap(), "<p>hi");

    // An answer ends the seeded question; a stop ends the seeded run.
    let (s, v) = c
        .api(
            "POST",
            &format!("/s/{space}/threads/seed-t1/messages"),
            Some(json!({"text": "A"})),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["run"]["state"], "done");
    assert_eq!(v["thread"]["state"], "idle");
    let (s, v) = c
        .api("POST", &format!("/s/{space}/threads/seed-t2/stop"), None)
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["run"]["state"], "stopped");

    // Removal: the seeded objects, the messages of a seeded thread (also
    // the one the person wrote) and the marked member go; the rest stays.
    let (s, v) = c.send("DELETE", "/api/seed", None).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["removed"], 8);
    let (s, _) = c
        .api("GET", &format!("/s/{space}/threads/seed-t1"), None)
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (_, list) = c.api("GET", "/threads", None).await;
    let ids: Vec<&str> = list
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, vec![real["thread"]["id"].as_str().unwrap()]);
    let (_, inbox) = c.api("GET", "/inbox", None).await;
    assert!(inbox.as_array().unwrap().is_empty(), "{inbox}");
    let (_, people) = c.api("GET", "/people", None).await;
    assert_eq!(people.as_array().unwrap().len(), 1, "{people}");
    // The removed member's session is gone too.
    let (s, _) = ben.api("GET", "/me", None).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    // Nothing is left to remove.
    let (_, v) = c.send("DELETE", "/api/seed", None).await;
    assert_eq!(v["removed"], 0);
}

async fn ben_id(c: &mut Client) -> String {
    let (_, people) = c.api("GET", "/people", None).await;
    people
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["name"] == "Ben")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string()
}
