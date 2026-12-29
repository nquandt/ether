//! Recall across projects, on a running node: the search finds what a person
//! can read now (their own space and the projects they are a member of,
//! archived ones too), and nothing else. Archive makes a project read-only.
//! The node has no run slots, so no run starts and the test needs no Docker
//! and no Pi.

use ether::Node;
use ether::gateway::{self, Route};
use ether_config::config::{NetworkKind, NodeConfig};
use ether_data::types::BackendKind;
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
    fn new(base: &str) -> Client {
        Client {
            http: reqwest::Client::new(),
            base: base.into(),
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
        assert_eq!(s, StatusCode::OK, "{method} {path}: {v}");
        v
    }

    /// The hits of a search, as (kind, thread title) pairs, sorted.
    async fn search(&mut self, query: &str) -> Vec<(String, String)> {
        let v = self.ok("GET", &format!("/search?{query}"), None).await;
        assert_eq!(v["missing"], json!([]), "{v}");
        let mut out: Vec<(String, String)> = v["hits"]
            .as_array()
            .unwrap()
            .iter()
            .map(|h| {
                (
                    h["kind"].as_str().unwrap().to_string(),
                    h["thread_title"].as_str().unwrap_or("").to_string(),
                )
            })
            .collect();
        out.sort();
        out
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

struct Team {
    node: Node,
    ana: Client,
    ben: Client,
    cy: Client,
    ana_id: String,
    ben_id: String,
    ana_space: String,
    house: String,
    house_thread: String,
}

/// Ana (the owner), Ben and Cy (members of the deployment). Ana makes the
/// House project and starts a thread in it, and keeps a thread in her own
/// space. Ben is a member of House; Cy is not.
async fn team(tmp: &TempDir) -> Team {
    let node = start(tmp).await;
    let base = format!("http://{}", node.http());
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
    let (mut cy, _) = join("Cy", &mut ana).await;
    // Invited people opt this node in to hold their personal spaces.
    let here = node.app().node_id.clone();
    for c in [&mut ben, &mut cy] {
        c.ok("PUT", &format!("/me/space-nodes/{here}"), None).await;
    }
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
        ana,
        ben,
        cy,
        ana_id: me["id"].as_str().unwrap().to_string(),
        ben_id,
        ana_space: me["space"].as_str().unwrap().to_string(),
        house,
        house_thread,
    }
}

fn pairs(v: &[(&str, &str)]) -> Vec<(String, String)> {
    v.iter()
        .map(|(a, b)| (a.to_string(), b.to_string()))
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn search_finds_only_what_a_person_reads_now() {
    let tmp = TempDir::new().unwrap();
    let mut t = team(&tmp).await;
    let house_title = "The roofer quoted 12400 for slate tiles";
    let own_title = "Private roofer savings plan";

    // The owner: her own space and her project.
    let ana = t.ana.search("q=roofer").await;
    assert_eq!(
        ana,
        pairs(&[
            ("message", own_title),
            ("message", house_title),
            ("thread", own_title),
            ("thread", house_title),
        ])
    );
    // A member: the project only, not Ana's own space.
    assert_eq!(
        t.ben.search("q=roofer").await,
        pairs(&[("message", house_title), ("thread", house_title)])
    );
    // Not a member: nothing.
    assert!(t.cy.search("q=roofer").await.is_empty());
    let (s, v) =
        t.cy.send("GET", &format!("/search?q=roofer&space={}", t.house), None)
            .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{v}");
    let (s, _) = t
        .ben
        .send(
            "GET",
            &format!("/search?q=roofer&space={}", t.ana_space),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN);

    // Filters: one space, one kind, a date range.
    assert_eq!(
        t.ana
            .search(&format!("q=roofer&space={}", t.ana_space))
            .await,
        pairs(&[("message", own_title), ("thread", own_title)])
    );
    assert_eq!(
        t.ana
            .search(&format!("q=roofer&space={}&kind=thread", t.house))
            .await,
        pairs(&[("thread", house_title)])
    );
    assert!(t.ana.search("q=roofer&from=2999-01-01").await.is_empty());
    assert_eq!(t.ana.search("q=roofer&to=2999-01-01").await.len(), 4);
    let (s, v) = t.ana.send("GET", "/search?q=roofer&kind=cost", None).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    let (s, _) = t.ana.send("GET", "/search?q=%20", None).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);

    // A hit carries its place and a link to its thread.
    let v = t.ben.ok("GET", "/search?q=12400&kind=message", None).await;
    let h = &v["hits"][0];
    assert_eq!(h["project"], t.house);
    assert_eq!(h["project_name"], "House");
    assert_eq!(h["archived"], false);
    assert_eq!(h["thread"], t.house_thread);
    assert_eq!(
        h["link"],
        format!(
            "/threads/{}/{}",
            h["space"].as_str().unwrap(),
            t.house_thread
        )
    );
    assert!(h["snippet"].as_str().unwrap().contains("**12400**"), "{h}");

    // A member who leaves the project finds nothing of it any more.
    t.ana
        .ok(
            "PATCH",
            &format!("/projects/{}", t.house),
            Some(json!({"remove_member": t.ben_id})),
        )
        .await;
    assert!(t.ben.search("q=roofer").await.is_empty());
    // Only the owner or the project's maker removes others; the last
    // member stays.
    let (s, _) =
        t.cy.send(
            "PATCH",
            &format!("/projects/{}", t.house),
            Some(json!({"remove_member": t.ana_id})),
        )
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let (s, _) = t
        .ana
        .send(
            "PATCH",
            &format!("/projects/{}", t.house),
            Some(json!({"remove_member": t.ana_id})),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);

    t.node.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_archived_project_is_read_only_and_still_found() {
    let tmp = TempDir::new().unwrap();
    let mut t = team(&tmp).await;
    let house = t.house.clone();
    let space = t.house_thread_space().await;

    // Only the owner or the project's maker archives it.
    let (s, v) = t
        .ben
        .send("POST", &format!("/projects/{house}/archive"), None)
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{v}");
    // Not while a thread works.
    let (s, v) = t
        .ana
        .send("POST", &format!("/projects/{house}/archive"), None)
        .await;
    assert_eq!(s, StatusCode::CONFLICT, "{v}");
    assert!(
        v["message"].as_str().unwrap().contains("stop it first"),
        "{v}"
    );
    t.ana
        .ok(
            "POST",
            &format!("/s/{space}/threads/{}/stop", t.house_thread),
            None,
        )
        .await;
    let pr = t
        .ana
        .ok("POST", &format!("/projects/{house}/archive"), None)
        .await;
    assert!(pr["archived"].is_u64(), "{pr}");

    // Writes are refused with a clear answer.
    let refused = [
        (
            "PATCH",
            format!("/projects/{house}"),
            Some(json!({"name": "Home"})),
        ),
        (
            "POST",
            "/threads".to_string(),
            Some(json!({"text": "More roof work", "project": house})),
        ),
        (
            "POST",
            format!("/s/{space}/threads/{}/messages", t.house_thread),
            Some(json!({"text": "And the gutters?"})),
        ),
        (
            "POST",
            "/work".to_string(),
            Some(json!({"project": house, "title": "Gutters"})),
        ),
        (
            "POST",
            format!("/projects/{house}/schedules"),
            Some(json!({"name": "Weekly", "task": "Check", "every_minutes": 60})),
        ),
    ];
    for (m, path, body) in refused {
        let (s, v) = t.ana.send(m, &path, body).await;
        assert_eq!(s, StatusCode::CONFLICT, "{m} {path}: {v}");
        assert_eq!(v["code"], "archived", "{v}");
        assert!(v["message"].as_str().unwrap().contains("read-only"), "{v}");
    }
    // Reads work; the search still finds it, marked as archived.
    t.ana
        .ok(
            "GET",
            &format!("/s/{space}/threads/{}", t.house_thread),
            None,
        )
        .await;
    let v = t
        .ben
        .ok("GET", &format!("/search?q=roofer&space={house}"), None)
        .await;
    assert_eq!(v["hits"].as_array().unwrap().len(), 2, "{v}");
    assert!(
        v["hits"]
            .as_array()
            .unwrap()
            .iter()
            .all(|h| h["archived"] == true)
    );
    // It is still in the list, with its archive time: the web app groups it.
    let list = t.ana.ok("GET", "/projects", None).await;
    let found = list
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == house)
        .unwrap();
    assert!(found["archived"].is_u64());

    // Unarchive: the owner or the maker only; then writes work again.
    let (s, _) = t
        .ben
        .send("POST", &format!("/projects/{house}/unarchive"), None)
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let pr = t
        .ana
        .ok("POST", &format!("/projects/{house}/unarchive"), None)
        .await;
    assert!(pr["archived"].is_null(), "{pr}");
    t.ana
        .ok(
            "POST",
            "/work",
            Some(json!({"project": house, "title": "Gutters"})),
        )
        .await;
    assert_eq!(
        t.ben.search("q=gutters&kind=work_item").await,
        pairs(&[("work_item", "")])
    );

    t.node.stop().await;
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
    gateway::open("tok-ana", route(Some(&t.ana_id)));
    gateway::open("tok-ben", route(Some(&t.ben_id)));
    gateway::open("tok-agent", route(None));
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

    gateway::close("tok-ana");
    gateway::close("tok-ben");
    gateway::close("tok-agent");
    t.node.stop().await;
}

impl Team {
    async fn house_thread_space(&mut self) -> String {
        let v = self
            .ana
            .ok(
                "GET",
                &format!("/search?q=roofer&space={}&kind=thread", self.house),
                None,
            )
            .await;
        v["hits"][0]["space"].as_str().unwrap().to_string()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_person_archives_a_thread_for_themselves_until_it_changes() {
    async fn archived(c: &mut Client, id: &str) -> bool {
        let list = c.ok("GET", "/threads", None).await;
        let mut all = list.as_array().unwrap().iter();
        let t = all.find(|t| t["id"] == id).expect("it is in the list");
        t["archived"].as_bool().unwrap()
    }

    let tmp = TempDir::new().unwrap();
    let mut t = team(&tmp).await;
    let id = t.house_thread.clone();
    let path = format!("/s/{}/threads/{id}", t.house_thread_space().await);
    let archive = format!("{path}/archive");

    // Not while it works, and not by a person who may not read it.
    let (s, v) = t.ana.send("POST", &archive, None).await;
    assert_eq!(s, StatusCode::CONFLICT, "{v}");
    let (s, v) = t.cy.send("POST", &archive, None).await;
    assert!(s.is_client_error(), "{s} {v}");

    t.ana.ok("POST", &format!("{path}/stop"), None).await;
    assert!(!archived(&mut t.ana, &id).await);
    let v = t.ana.ok("POST", &archive, None).await;
    assert_eq!(v["archived"], true, "{v}");
    assert!(archived(&mut t.ana, &id).await);
    assert_eq!(t.ana.ok("GET", &path, None).await["archived"], true);
    // Only for her: Ben keeps it. The search still finds it for both.
    assert!(!archived(&mut t.ben, &id).await);
    assert_eq!(t.ben.ok("GET", &path, None).await["archived"], false);
    assert!(!t.ana.search("q=roofer").await.is_empty());

    // Back by hand; a second time changes nothing.
    for _ in 0..2 {
        let v = t.ana.ok("POST", &format!("{path}/unarchive"), None).await;
        assert_eq!(v["archived"], false, "{v}");
    }
    assert!(!archived(&mut t.ana, &id).await);

    // Back by itself when something happens in it, and it stays back.
    t.ana.ok("POST", &archive, None).await;
    let text = json!({"text": "And the gutters?"});
    t.ben
        .ok("POST", &format!("{path}/messages"), Some(text))
        .await;
    assert!(!archived(&mut t.ana, &id).await);
    t.ana.ok("POST", &format!("{path}/stop"), None).await;
    assert!(!archived(&mut t.ana, &id).await);

    t.node.stop().await;
}
