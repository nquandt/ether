//! Work items from Azure DevOps ([`ether::work_source`]), against a fake one:
//! the open items come in, the outside title, text and state are correct, a
//! comment goes there one time, and an item that goes away there takes no
//! work of Ether with it.

use std::path::Path;
use std::sync::{Arc, Mutex};

use axum::extract::{Path as UrlPath, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use ether::Node;
use ether::triggers::GitHosts as AppHosts;
use ether::work_source::{EVERY_MS, tick_with};
use ether_config::config::{NetworkKind, NodeConfig};
use ether_data::util::iso_of;
use ether_git::hosts::GitHosts;
use ether_mesh::node_id;
use ether_trust::{CertBody, ManualWall, Membership, OwnerKey, Spaces, TrustRoot};
use serde_json::{Value, json};
use std::collections::HashMap;
use tempfile::TempDir;

const T0: u64 = 1_800_000_000;
const T: u64 = 1_700_000_000_000;

/// The fake: its items, its comments and the queries that it got.
#[derive(Default)]
struct Fake {
    /// Number, type, title, text, state, tags, the time of the last change.
    items: Vec<Item>,
    comments: Vec<Value>,
    queries: Vec<String>,
    /// Refuses each call about work items.
    refuses: bool,
}

#[derive(Clone)]
struct Item {
    id: u64,
    kind: &'static str,
    title: String,
    text: String,
    state: &'static str,
    tags: &'static str,
    changed: u64,
}

type F = Arc<Mutex<Fake>>;

fn item(id: u64, kind: &'static str, title: &str, state: &'static str) -> Item {
    Item {
        id,
        kind,
        title: title.into(),
        text: format!("<div>Text of <b>{id}</b></div>"),
        state,
        tags: "ether",
        changed: T + id,
    }
}

fn no() -> Response {
    let why = json!({"message": "TF401349: the agent may not read this"});
    (StatusCode::FORBIDDEN, Json(why)).into_response()
}

fn fake_ado(state: F) -> Router {
    async fn connection() -> Json<Value> {
        Json(json!({"authenticatedUser": {"id": "id-ether", "providerDisplayName": "Ether Bot"}}))
    }
    async fn repo() -> Json<Value> {
        Json(json!({"id": "r1", "name": "app", "defaultBranch": "refs/heads/main"}))
    }
    async fn category(State(s): State<F>, UrlPath((p, c)): UrlPath<(String, String)>) -> Response {
        if s.lock().unwrap().refuses {
            return no();
        }
        let kinds: &[&str] = match (p.as_str(), c.as_str()) {
            ("Web App", "Microsoft.RequirementCategory") => &["User Story"],
            ("Web App", "Microsoft.TaskCategory") => &["Task"],
            // This process has no category for bugs.
            _ => return (StatusCode::NOT_FOUND, "no such category").into_response(),
        };
        let kinds: Vec<Value> = kinds.iter().map(|k| json!({"name": k})).collect();
        Json(json!({"workItemTypes": kinds})).into_response()
    }
    async fn states(UrlPath((_, _)): UrlPath<(String, String)>) -> Json<Value> {
        Json(json!({"value": [
            {"name": "New", "category": "Proposed"},
            {"name": "Active", "category": "InProgress"},
            {"name": "Ready for test", "category": "Resolved"},
            {"name": "Closed", "category": "Completed"},
        ]}))
    }
    async fn wiql(
        State(s): State<F>,
        Query(q): Query<HashMap<String, String>>,
        Json(b): Json<Value>,
    ) -> Json<Value> {
        let mut f = s.lock().unwrap();
        let query = b["query"].as_str().unwrap().to_string();
        assert!(query.contains("NOT IN ('Closed')"), "{query}");
        assert!(query.contains("CONTAINS 'ether'"), "{query}");
        f.queries.push(query);
        let mut open: Vec<Item> = f.items.clone();
        open.retain(|i| i.state != "Closed" && i.tags.contains("ether"));
        open.sort_by_key(|i| std::cmp::Reverse(i.changed));
        open.truncate(q["$top"].parse().unwrap());
        let ids: Vec<Value> = open.iter().map(|i| json!({"id": i.id})).collect();
        Json(json!({"workItems": ids}))
    }
    async fn items(State(s): State<F>, Query(q): Query<HashMap<String, String>>) -> Json<Value> {
        assert_eq!(q["errorPolicy"], "omit");
        let ids: Vec<u64> = q["ids"].split(',').map(|i| i.parse().unwrap()).collect();
        assert!(ids.len() <= 200);
        let f = s.lock().unwrap();
        let all: Vec<Value> = ids
            .iter()
            .map(|n| match f.items.iter().find(|i| i.id == *n) {
                None => Value::Null,
                Some(i) => json!({"id": i.id, "fields": {
                    "System.TeamProject": "Web App",
                    "System.WorkItemType": i.kind,
                    "System.Title": i.title,
                    "System.Description": i.text,
                    "System.State": i.state,
                    "System.AssignedTo": {"displayName": "Mia Chen"},
                    "System.CreatedDate": iso_of(T),
                    "System.ChangedDate": iso_of(i.changed),
                }}),
            })
            .collect();
        Json(json!({"count": all.len(), "value": all}))
    }
    async fn talk(State(s): State<F>) -> Json<Value> {
        Json(json!({"comments": s.lock().unwrap().comments}))
    }
    async fn say(State(s): State<F>, Json(b): Json<Value>) -> Json<Value> {
        let mut f = s.lock().unwrap();
        let c = json!({"id": f.comments.len() + 1, "text": b["text"],
            "createdDate": iso_of(T + 9000), "createdBy": {"id": "id-ether", "displayName": "Ether Bot"}});
        f.comments.push(c.clone());
        Json(c)
    }
    async fn none() -> Json<Value> {
        Json(json!({"count": 0, "value": []}))
    }
    Router::new()
        .route("/org/_apis/connectionData", get(connection))
        .route("/org/{p}/_apis/git/repositories/{r}", get(repo))
        .route("/org/{p}/_apis/policy/configurations", get(none))
        .route(
            "/org/{p}/_apis/wit/workitemtypecategories/{c}",
            get(category),
        )
        .route("/org/{p}/_apis/wit/workitemtypes/{t}/states", get(states))
        .route("/org/{p}/_apis/wit/wiql", post(wiql))
        .route("/org/{p}/_apis/wit/workitems", get(items))
        .route(
            "/org/{p}/_apis/wit/workItems/{id}/comments",
            get(talk).post(say),
        )
        .with_state(state)
}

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
    let mut cfg = NodeConfig::new(
        tmp.join("referee"),
        vec!["default".into()],
        NetworkKind::Direct,
    );
    cfg.http = "127.0.0.1:0".into();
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
    /// The time of the next read.
    now: u64,
}

impl World {
    async fn new() -> World {
        let fake: F = Arc::default();
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let org = format!("http://{}/org", l.local_addr().unwrap());
        let router = fake_ado(fake.clone());
        tokio::spawn(async move { axum::serve(l, router).await.unwrap() });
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
            now: ether_data::util::now_ms() + EVERY_MS,
        }
    }

    fn path(&self) -> String {
        format!("/projects/{}/work-source", self.pid)
    }

    async fn turn_on(&mut self) -> Value {
        let b = json!({"host": "azure_devops", "project": "web app", "tag": " ether "});
        self.c.ok("PUT", &self.path(), b).await
    }

    /// The next read of the leader.
    async fn read(&mut self) -> Value {
        self.now += EVERY_MS;
        tick_with(self.node.app(), self.now, &AppHosts)
            .await
            .unwrap();
        self.c.get(&self.path()).await
    }

    fn change(&self, id: u64, f: impl FnOnce(&mut Item)) {
        let mut fake = self.fake.lock().unwrap();
        let i = fake.items.iter_mut().find(|i| i.id == id).unwrap();
        i.changed += 1000;
        f(i);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_items_of_azure_devops_come_in_and_azure_devops_is_correct() {
    let mut w = World::new().await;
    w.fake.lock().unwrap().items = vec![
        item(11, "User Story", "Show the total", "New"),
        item(12, "Task", "Fix the cart", "Active"),
        item(13, "Task", "Old one", "Closed"),
    ];
    let v = w.c.get(&w.path()).await;
    assert_eq!(v["choices"], json!(["Web App"]));
    assert_eq!(v["source"], Value::Null);

    let v = w.turn_on().await;
    // The name as the repository has it.
    assert_eq!(v["source"]["project"], "Web App");
    assert_eq!(v["source"]["tag"], "ether");
    assert_eq!(v["sync"]["items"], 2, "{v}");
    assert_eq!(v["sync"]["error"], Value::Null);

    let a = w.c.item(11).await;
    assert_eq!(a["title"], "Show the total");
    assert_eq!(a["body"], "Text of **11**");
    assert_eq!(a["state"], "todo");
    assert_eq!(a["source"]["kind"], "User Story");
    assert_eq!(a["source"]["state"], "New");
    assert_eq!(a["source"]["assigned_to"], "Mia Chen");
    let url = a["source"]["url"].as_str().unwrap();
    assert!(url.ends_with("/org/Web%20App/_workitems/edit/11"), "{url}");
    assert_eq!(w.c.item(12).await["state"], "doing");
    assert_eq!(w.c.item(13).await, Value::Null);

    // The same read again changes nothing, and makes no second copy.
    w.read().await;
    assert_eq!(w.c.get("/work").await.as_array().unwrap().len(), 2);
    assert_eq!(w.c.item(11).await, a);

    // The title, the text and the state are changed there only.
    let path = format!("/work/{}", a["id"].as_str().unwrap());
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
    w.change(11, |i| i.title = "Show the total with tax".into());
    w.read().await;
    let a = w.c.item(11).await;
    assert_eq!(a["title"], "Show the total with tax");
    assert_eq!(a["state"], "doing");
    assert_eq!(a["thread"], t["thread"]["id"]);

    w.change(11, |i| i.state = "Ready for test");
    w.change(12, |i| i.state = "Closed");
    w.read().await;
    assert_eq!(w.c.item(11).await["state"], "review");
    let b = w.c.item(12).await;
    assert_eq!(
        (&b["state"], &b["source"]["state"]),
        (&json!("done"), &json!("Closed"))
    );
    // Open again there: open again here.
    w.change(12, |i| i.state = "New");
    w.read().await;
    assert_eq!(w.c.item(12).await["state"], "todo");
    w.node.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_item_that_goes_away_takes_no_work_with_it() {
    let mut w = World::new().await;
    w.fake.lock().unwrap().items = (1..=6)
        .map(|n| item(n, "Task", &format!("Item {n}"), "New"))
        .collect();
    w.turn_on().await;
    let id = |v: &Value| v["id"].as_str().unwrap().to_string();
    let (two, four) = (id(&w.c.item(2).await), id(&w.c.item(4).await));
    w.c.ok("POST", &format!("/work/{two}/start"), Value::Null)
        .await;
    w.c.ok(
        "POST",
        &format!("/work/{four}/comments"),
        json!({"body": "Wait for the design"}),
    )
    .await;

    // A read that is refused changes nothing, and says why.
    w.fake.lock().unwrap().refuses = true;
    let v = w.read().await;
    assert!(
        v["sync"]["error"].as_str().unwrap().contains("TF401349"),
        "{v}"
    );
    assert_eq!(v["sync"]["items"], 6);
    assert_eq!(w.c.get("/work").await.as_array().unwrap().len(), 6);
    w.fake.lock().unwrap().refuses = false;

    // 1 and 2 are deleted there; 3 and 4 lose the tag.
    w.fake.lock().unwrap().items.retain(|i| i.id > 2);
    w.change(3, |i| i.tags = "");
    w.change(4, |i| i.tags = "");
    let v = w.read().await;
    assert_eq!(v["sync"]["error"], Value::Null);
    assert_eq!(v["sync"]["items"], 2);
    // Nobody did anything with 1 and 3. The others are items of Ether now.
    assert_eq!(w.c.item(1).await, Value::Null);
    assert_eq!(w.c.item(3).await, Value::Null);
    assert_eq!(w.c.item(2).await["source"]["live"], false);
    assert_eq!(w.c.item(4).await["source"]["live"], false);
    let done = json!({"state": "done"});
    w.c.ok("PATCH", &format!("/work/{two}"), done).await;
    // The tag comes back, and the copy with it.
    w.change(4, |i| i.tags = "ether");
    w.read().await;
    assert_eq!(w.c.item(4).await["source"]["live"], true);
    assert_eq!(w.c.item(2).await["state"], "done");

    // The project takes no more items: only the used ones stay.
    let v = w.c.ok("DELETE", &w.path(), Value::Null).await;
    assert_eq!((&v["source"], &v["sync"]), (&Value::Null, &Value::Null));
    let left = w.c.get("/work").await;
    let mut keys: Vec<&str> = left
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["key"].as_str().unwrap())
        .collect();
    keys.sort();
    assert_eq!(keys, ["AB#2", "AB#4"]);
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

#[tokio::test(flavor = "multi_thread")]
async fn a_source_that_ether_cannot_read_is_not_saved() {
    let mut w = World::new().await;
    let path = w.path();
    for (b, why) in [
        (
            json!({"host": "github", "project": "a/b"}),
            "Azure DevOps only",
        ),
        (
            json!({"host": "azure_devops", "project": "a/b/c"}),
            "as project",
        ),
        (
            json!({"host": "azure_devops", "project": "Nothing"}),
            "no project Nothing",
        ),
    ] {
        let (s, v) = w.c.send("PUT", &path, b).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
        assert!(v["message"].as_str().unwrap().contains(why), "{v}");
    }
    let v = w.c.get(&path).await;
    assert_eq!(v["source"], Value::Null);
    let (s, _) = w.c.send("POST", &format!("{path}/sync"), Value::Null).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    w.node.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_board_of_more_items_than_ether_takes_says_so() {
    let mut w = World::new().await;
    w.fake.lock().unwrap().items = (1..=230)
        .map(|n| item(n, "Task", &format!("Item {n}"), "New"))
        .collect();
    let v = w.turn_on().await;
    assert_eq!(
        (&v["sync"]["items"], &v["sync"]["more"]),
        (&json!(200), &json!(true))
    );
    // An old item changes: it comes in, and the one that it pushes out of the
    // list stays.
    w.change(1, |i| i.title = "New again".into());
    w.read().await;
    assert_eq!(w.c.item(1).await["title"], "New again");
    assert_eq!(w.c.item(31).await["title"], "Item 31");
    assert_eq!(w.c.get("/work").await.as_array().unwrap().len(), 201);
    w.node.stop().await;
}
