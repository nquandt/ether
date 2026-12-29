//! The audit view: who may read it, its filters, pages and files, and how
//! long the records stay. The records are put in the store as a gateway
//! writes them; no run starts.

use ether::Node;
use ether::audit;
use ether_data::types::*;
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

    /// The content type, the content disposition and the text of a file.
    async fn file(&self, path: &str) -> (String, String, String) {
        let url = format!("{}/api/v1{path}", self.base);
        let cookie = self.cookie.clone().unwrap_or_default();
        let r = self.http.get(url).header("cookie", cookie);
        let r = r.send().await.unwrap().error_for_status().unwrap();
        let h = |n: &str| r.headers()[n].to_str().unwrap().to_string();
        let (kind, name) = (h("content-type"), h("content-disposition"));
        (kind, name, r.text().await.unwrap())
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

fn id_of(v: &Value) -> String {
    v["id"].as_str().unwrap().to_string()
}

async fn me(c: &mut Client) -> Value {
    c.ok("GET", "/me", None).await["person"].clone()
}

async fn project(c: &mut Client, name: &str, agent: &str) -> String {
    let body = json!({"name": name, "host": "github", "repo": format!("acme/{}", name.to_lowercase()), "agent": agent});
    id_of(&c.ok("POST", "/projects", Some(body)).await)
}

/// A run of `project` with its thread, and one record of each kind at the
/// times `at`, `at + 1` and `at + 2`. The Git call was refused.
async fn a_run(
    node: &Node,
    space: &str,
    id: &str,
    acts: Value,
    starter: &str,
    state: &str,
    at: u64,
) {
    let sp = &node.app().spaces;
    let project = acts["project"].clone();
    let mut acts = acts;
    acts.as_object_mut().unwrap().remove("project");
    let th: Thread = serde_json::from_value(json!({
        "id": format!("th-{id}"), "space": space, "project": project, "repos": [],
        "title": "A private title", "created_by": starter, "worker": "Rook", "state": "done",
        "run": id, "work_item": null, "prs": [], "created": at, "updated": at,
    }))
    .unwrap();
    sp.insert(space, &th).await.unwrap();
    let run: Run = serde_json::from_value(json!({
        "id": id, "space": space, "thread": th.id, "project": project, "acts_as": acts,
        "worker": "Rook", "backend": "be", "model": "m", "state": state, "step": 0, "plan": [],
        "holder": "", "holder_name": "", "lease_epoch": 0, "lease_until": 0, "repos": [],
        "spent_cents": 0, "tokens": 0, "question": null, "error": null, "activity": null,
        "started": at, "updated": at,
    }))
    .unwrap();
    sp.insert(space, &run).await.unwrap();
    let gw: GatewayCall = serde_json::from_value(json!({
        "id": format!("{id}-gw"), "run": id, "seq": 1, "kind": "anthropic", "path": "v1/messages",
        "request_bytes": 10, "status": 200, "ms": 5, "model": "claude-sonnet-4-6",
        "input_tokens": 100, "output_tokens": 20, "cost_micros": 600, "created": at,
    }))
    .unwrap();
    sp.insert(space, &gw).await.unwrap();
    let git: GitCall = serde_json::from_value(json!({
        "id": format!("{id}-git"), "run": id, "epoch": 1, "seq": 1, "op": "push",
        "service": "receive-pack", "repo": "github.com/acme/app", "bytes_in": 7, "bytes_out": 0,
        "status": 403, "result": "refused: a push to \"main\", not allowed", "ms": 2, "created": at + 1,
    }))
    .unwrap();
    sp.insert(space, &git).await.unwrap();
    let net: EgressCall = serde_json::from_value(json!({
        "id": format!("{id}-net"), "run": id, "seq": 1, "host": "=cmd.example.com", "port": 443,
        "mode": "pass", "result": "ok", "bytes_up": 1, "bytes_down": 2, "created": at + 2,
    }))
    .unwrap();
    sp.insert(space, &net).await.unwrap();
}

fn ids(v: &Value) -> Vec<&str> {
    let list = v["entries"].as_array().unwrap();
    list.iter().map(|e| e["id"].as_str().unwrap()).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn owners_and_project_admins_read_filter_and_export_the_audit() {
    let w = World::new();
    let node = w.start("node-a").await;
    let (mut ana, mut ben, agent) = team(&node).await;
    let agent = id_of(&agent);
    let (ana_id, ben_id) = (id_of(&me(&mut ana).await), id_of(&me(&mut ben).await));
    let hers = project(&mut ana, "Billing", &agent).await;
    let his = project(&mut ben, "Docs", &agent).await;
    ana.ok(
        "PATCH",
        &format!("/projects/{hers}"),
        Some(json!({"add_member": ben_id})),
    )
    .await;
    let t = node.app().deployment().await.unwrap().unwrap().team_space;
    let by_agent = |p: &str| json!({"kind": "agent", "agent": agent, "project": p});
    a_run(&node, &t, "r1", by_agent(&hers), &ana_id, "done", 1000).await;
    a_run(&node, &t, "r2", by_agent(&his), &ben_id, "done", 2000).await;
    a_run(&node, &t, "r3", by_agent(&his), "", "done", 3000).await;

    // A member reads none of it, and the one who made a project only that
    // one. Without a sign-in there is no answer.
    for path in ["/audit", "/audit/export"] {
        for (q, want) in [
            (String::new(), StatusCode::FORBIDDEN),
            (format!("?project={hers}"), StatusCode::FORBIDDEN),
            ("?project=pr-none".into(), StatusCode::FORBIDDEN),
            (format!("?person={ben_id}"), StatusCode::FORBIDDEN),
            (format!("?project={his}"), StatusCode::OK),
        ] {
            let (s, v) = ben.send("GET", &format!("{path}{q}"), None).await;
            assert_eq!(s, want, "{path}{q}: {v}");
        }
        let (s, _) = Client::new(&node).send("GET", path, None).await;
        assert_eq!(s, StatusCode::UNAUTHORIZED);
    }
    let v = ben.ok("GET", &format!("/audit?project={his}"), None).await;
    assert_eq!(
        ids(&v),
        ["r3-net", "r3-git", "r3-gw", "r2-net", "r2-git", "r2-gw"]
    );

    // The owner reads all, page by page, newest first.
    let mut all: Vec<String> = Vec::new();
    let mut next = String::new();
    loop {
        let v = ana.ok("GET", &format!("/audit?limit=4{next}"), None).await;
        assert_eq!(v["keep_days"], 0);
        all.extend(ids(&v).iter().map(|s| s.to_string()));
        match v["next"].as_str() {
            Some(c) => next = format!("&cursor={c}"),
            None => break,
        }
    }
    let want: Vec<String> = ["r3", "r2", "r1"]
        .iter()
        .flat_map(|r| ["net", "git", "gw"].map(|k| format!("{r}-{k}")))
        .collect();
    assert_eq!(all, want);

    for (q, want) in [
        (format!("person={ben_id}&kind=model"), vec!["r2-gw"]),
        (
            format!("agent={agent}&kind=git&from=2000"),
            vec!["r3-git", "r2-git"],
        ),
        ("result=failed&to=1500".into(), vec!["r1-git"]),
        (format!("project={hers}&result=ok"), vec!["r1-net", "r1-gw"]),
        ("agent=ag-none".into(), vec![]),
    ] {
        let v = ana.ok("GET", &format!("/audit?{q}"), None).await;
        assert_eq!(ids(&v), want, "{q}");
    }
    for q in ["kind=other", "cursor=x"] {
        let (s, _) = ana.send("GET", &format!("/audit?{q}"), None).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{q}");
    }

    // One entry, with the names; no title of a thread.
    let v = ana
        .ok("GET", &format!("/audit?person={ben_id}&kind=model"), None)
        .await;
    let e = &v["entries"][0];
    assert_eq!(
        json!([
            e["person_name"],
            e["agent_name"],
            e["project_name"],
            e["target"],
            e["tokens"],
            e["cost_micros"]
        ]),
        json!(["Ben", "Rook", "Docs", "claude-sonnet-4-6", 120, 600])
    );
    assert!(!v.to_string().contains("private title"), "{v}");

    // The files have all that the filter takes.
    let (kind, name, text) = ana
        .file(&format!("/audit/export?project={his}&format=csv"))
        .await;
    assert!(kind.starts_with("text/csv"), "{kind}");
    assert!(name.contains("ether-audit.csv"), "{name}");
    let lines: Vec<_> = text.lines().collect();
    assert_eq!(lines.len(), 7, "{text}");
    assert!(lines[0].starts_with("created,time,kind"), "{text}");
    assert!(lines[1].contains(",'=cmd.example.com:443,"), "{text}");
    assert!(
        lines[2].contains("\"refused: a push to \"\"main\"\", not allowed\""),
        "{text}"
    );
    let (_, _, text) = ana.file("/audit/export?format=json").await;
    let list: Vec<ether_data::audit::AuditEntry> = serde_json::from_str(&text).unwrap();
    assert_eq!(list.len(), 9);
    let (_, _, text) = ana.file("/audit/export?format=json&agent=none").await;
    assert_eq!(serde_json::from_str::<Value>(&text).unwrap(), json!([]));
    node.stop().await;
}

/// The old records go, in each space that the node leads; those of a run
/// that works stay with their run.
#[tokio::test(flavor = "multi_thread")]
async fn old_records_are_deleted_and_a_working_run_keeps_its_own() {
    let w = World::new();
    let node = w.start("node-a").await;
    let (mut ana, _, agent) = team(&node).await;
    let agent = id_of(&agent);
    let p = project(&mut ana, "Billing", &agent).await;
    let who = me(&mut ana).await;
    let own = who["space"].as_str().unwrap().to_string();
    let t = node.app().deployment().await.unwrap().unwrap().team_space;
    let acts = || json!({"kind": "agent", "agent": agent, "project": p});
    a_run(&node, &t, "old", acts(), &id_of(&who), "done", 1000).await;
    a_run(
        &node,
        &t,
        "works",
        acts(),
        &id_of(&who),
        "needs_input",
        1000,
    )
    .await;
    a_run(&node, &t, "new", acts(), &id_of(&who), "done", 5000).await;
    let mine = json!({"kind": "owner", "person": who["id"], "project": null});
    a_run(&node, &own, "own", mine, &id_of(&who), "done", 1000).await;

    assert_eq!(audit::prune(node.app(), 1002).await.unwrap(), 4);
    let v = ana.ok("GET", "/audit", None).await;
    let left = [
        "new-net",
        "new-git",
        "new-gw",
        "works-net",
        "old-net",
        "works-git",
        "works-gw",
    ];
    assert_eq!(ids(&v), left);
    let sp = &node.app().spaces;
    let own_left = |v: usize| assert_eq!(v, 0);
    own_left(
        sp.list::<GatewayCall>(&own, Some("own"))
            .await
            .unwrap()
            .len(),
    );
    own_left(sp.list::<GitCall>(&own, Some("own")).await.unwrap().len());
    // The runs and threads stay.
    assert!(sp.get::<Run>(&t, "old").await.unwrap().is_some());
    assert_eq!(audit::prune(node.app(), 1002).await.unwrap(), 0);
    node.stop().await;
}
