//! Access in V1: project membership, the agent's projects, the personal
//! space opt-in, and the person's own proof on a forwarded request.
//!
//! Local only: direct addresses, a folder referee in a temp folder, a manual
//! wall clock for certificates, and no run slots (no run starts, so no
//! Docker and no Pi). Each node's view of the people is brought up to date
//! with `Node::sync_people`, so no test waits for a timer.

use ether::Node;
use ether_config::config::{NetworkKind, NodeConfig};
use ether_data::model::DEPLOYMENT;
use ether_data::types::{Deployment, Person};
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
        self.forwarded = resp.headers().contains_key("ether-forwarded");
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

fn ids(v: &Value) -> Vec<String> {
    v.as_array()
        .unwrap()
        .iter()
        .map(|x| x["id"].as_str().unwrap().to_string())
        .collect()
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
async fn a_project_is_for_its_members_and_the_owner() {
    let w = World::new();
    let node = w.start("node-a").await;
    let (mut ana, mut ben, agent) = team(&node).await;

    // Ana makes a project with the agent: as the owner, she assigns it.
    let p1 = ana
        .ok(
            "POST",
            "/projects",
            Some(json!({"name": "Billing", "host": "github", "repo": "acme/billing", "agent": agent["id"]})),
        )
        .await;
    let p1_id = p1["id"].as_str().unwrap().to_string();
    let agents = ana.ok("GET", "/agents", None).await;
    assert_eq!(agents[0]["projects"], json!([p1_id]));
    let view = ana
        .ok(
            "POST",
            "/threads",
            Some(json!({"project": p1_id, "text": "Fix the totals"})),
        )
        .await;
    let th = view["thread"]["id"].as_str().unwrap().to_string();
    let item = ana
        .ok(
            "POST",
            "/work",
            Some(json!({"project": p1_id, "title": "Round the cents"})),
        )
        .await;
    let item_id = item["id"].as_str().unwrap().to_string();
    let run = view["run"]["id"].as_str().unwrap().to_string();

    // Ben is not a member: the lists leave the project out.
    let v = ben.ok("GET", "/projects", None).await;
    assert!(ids(&v).is_empty(), "{v}");
    let v = ben.ok("GET", "/threads", None).await;
    assert!(!ids(&v).contains(&th), "{v}");
    let v = ben.ok("GET", "/work", None).await;
    assert!(ids(&v).is_empty(), "{v}");
    let agent_id = agent["id"].as_str().unwrap();
    let v = ben
        .ok("GET", &format!("/agents/{agent_id}/runs"), None)
        .await;
    assert!(ids(&v).is_empty(), "{v}");

    // And each read or change of it is refused.
    let refused = [
        ("GET", format!("/s/default/threads/{th}"), None),
        (
            "POST",
            format!("/s/default/threads/{th}/messages"),
            Some(json!({"text": "Hi"})),
        ),
        ("POST", format!("/s/default/threads/{th}/stop"), None),
        ("GET", format!("/s/default/runs/{run}/diff"), None),
        ("GET", format!("/s/default/runs/{run}/gateway"), None),
        (
            "PATCH",
            format!("/projects/{p1_id}"),
            Some(json!({"name": "Mine"})),
        ),
        ("GET", format!("/projects/{p1_id}/schedules"), None),
        ("GET", format!("/projects/{p1_id}/triggers"), None),
        (
            "POST",
            "/threads".to_string(),
            Some(json!({"project": p1_id, "text": "Run as me"})),
        ),
        (
            "POST",
            "/work".to_string(),
            Some(json!({"project": p1_id, "title": "Mine"})),
        ),
        ("POST", format!("/work/{item_id}/start"), None),
        (
            "PATCH",
            format!("/work/{item_id}"),
            Some(json!({"title": "Mine"})),
        ),
    ];
    for (m, path, body) in refused {
        let (s, v) = ben.send(m, &path, body).await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{m} {path}: {v}");
    }
    let p = ana.ok("GET", "/projects", None).await;
    assert_eq!(p[0]["name"], "Billing", "nothing changed");

    // Ana adds Ben: now he sees it. An unknown person is not added.
    let (s, v) = ana
        .send(
            "PATCH",
            &format!("/projects/{p1_id}"),
            Some(json!({"add_member": "p-nobody"})),
        )
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND, "{v}");
    let ben_id = ben.ok("GET", "/me", None).await["person"]["id"].clone();
    ana.ok(
        "PATCH",
        &format!("/projects/{p1_id}"),
        Some(json!({"add_member": ben_id})),
    )
    .await;
    assert_eq!(
        ids(&ben.ok("GET", "/projects", None).await),
        vec![p1_id.clone()]
    );
    assert!(ids(&ben.ok("GET", "/threads", None).await).contains(&th));
    ben.ok("GET", &format!("/s/default/threads/{th}"), None)
        .await;

    // The owner sees every project, also one she is not a member of.
    let p2 = ben
        .ok(
            "POST",
            "/projects",
            Some(json!({"name": "Docs", "host": "github", "repo": "acme/docs", "agent": agent["id"]})),
        )
        .await;
    let p2_id = p2["id"].as_str().unwrap().to_string();
    assert_eq!(p2["members"], json!([ben_id]));
    let all = ids(&ana.ok("GET", "/projects", None).await);
    assert!(all.contains(&p1_id) && all.contains(&p2_id), "{all:?}");

    node.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_starts_only_for_a_project_of_the_agent() {
    let w = World::new();
    let node = w.start("node-a").await;
    let (mut ana, mut ben, agent) = team(&node).await;

    // Ben makes a project with the agent; he is not an owner, so the agent
    // is not assigned to it, and a run is refused.
    let p = ben
        .ok(
            "POST",
            "/projects",
            Some(json!({"name": "Docs", "host": "github", "repo": "acme/docs", "agent": agent["id"]})),
        )
        .await;
    let pid = p["id"].as_str().unwrap().to_string();
    let (s, v) = ben
        .send(
            "POST",
            "/threads",
            Some(json!({"project": pid, "text": "Write the guide"})),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    assert!(
        v["message"]
            .as_str()
            .unwrap()
            .contains("Rook is not assigned to project Docs"),
        "{v}"
    );

    // The owner adds the project on the agent: the run starts.
    let agent_id = agent["id"].as_str().unwrap();
    ana.ok(
        "PATCH",
        &format!("/agents/{agent_id}"),
        Some(json!({"projects": [pid]})),
    )
    .await;
    let view = ben
        .ok(
            "POST",
            "/threads",
            Some(json!({"project": pid, "text": "Write the guide"})),
        )
        .await;
    assert_eq!(view["run"]["state"], "queued");
    assert_eq!(view["run"]["acts_as"]["agent"], agent["id"]);

    node.stop().await;
}

/// Starts the second node, and makes one request through it, so each node
/// knows the other as a peer.
async fn second(w: &World, c: &Client) -> Node {
    let b = w.start("node-b").await;
    let mut via_b = c.on(&b);
    via_b.ok("GET", "/me", None).await;
    assert!(via_b.forwarded);
    b
}

/// The node of `c`'s request, by the Nodes page: (this node's ID, the other
/// node's ID).
async fn node_ids(c: &mut Client) -> (String, String) {
    let v = c.ok("GET", "/nodes", None).await;
    let list = v["nodes"].as_array().unwrap();
    let this = list.iter().find(|n| n["this_node"] == true).unwrap();
    let other = list.iter().find(|n| n["this_node"] == false).unwrap();
    (
        this["id"].as_str().unwrap().to_string(),
        other["id"].as_str().unwrap().to_string(),
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn only_an_opted_in_node_holds_a_personal_space() {
    let w = World::new();
    let a = w.start("node-a").await;
    let (mut ana, mut ben, _) = team(&a).await;
    let b = second(&w, &ana).await;
    let me = ana.ok("GET", "/me", None).await;
    let space = me["person"]["space"].as_str().unwrap().to_string();
    let (a_id, b_id) = node_ids(&mut ana).await;
    // The first owner claimed on A: A holds her space.
    assert_eq!(me["person"]["space_nodes"], json!([a_id]));

    a.sync_people().await.unwrap();
    b.sync_people().await.unwrap();
    assert!(a.app().spaces.leads(&space));
    assert_eq!(
        b.app().spaces.leader_of(&space),
        None,
        "B takes no part in the lease of a space that it may not hold"
    );

    // Through B, her personal threads still work: B sends them to A.
    let mut ana_b = ana.on(&b);
    let t = ana_b
        .ok("POST", "/threads", Some(json!({"text": "Tidy the README"})))
        .await;
    assert_eq!(t["thread"]["space"], json!(space));
    let id = t["thread"]["id"].as_str().unwrap();
    let v = ana_b
        .ok("GET", &format!("/s/{space}/threads/{id}"), None)
        .await;
    assert!(ana_b.forwarded, "A served it");
    assert_eq!(v["thread"]["title"], "Tidy the README");
    b.sync_people().await.unwrap();
    assert!(!b.app().spaces.leads(&space));
    assert_eq!(b.app().spaces.leader_of(&space), None);

    // Ben opted no node in yet: no node holds his space.
    let (s, v) = ben
        .send("POST", "/threads", Some(json!({"text": "Mine"})))
        .await;
    assert_eq!(s, StatusCode::CONFLICT, "{v}");
    assert_eq!(v["code"], "no_space_node");
    let p = ben
        .ok("PUT", &format!("/me/space-nodes/{b_id}"), None)
        .await;
    assert_eq!(p["space_nodes"], json!([b_id]));
    let (s, _) = ben.send("PUT", "/me/space-nodes/n-unknown", None).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (s, _) = ben
        .send("DELETE", &format!("/me/space-nodes/{b_id}"), None)
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "the last node stays");
    a.sync_people().await.unwrap();
    b.sync_people().await.unwrap();
    let ben_space = p["space"].as_str().unwrap().to_string();
    assert!(b.app().spaces.leads(&ben_space));
    assert_eq!(a.app().spaces.leader_of(&ben_space), None);
    let mut ben_b = ben.on(&b);
    ben_b
        .ok("POST", "/threads", Some(json!({"text": "Mine"})))
        .await;

    // Ana opts B in too: B follows her space.
    ana.ok("PUT", &format!("/me/space-nodes/{b_id}"), None)
        .await;
    b.sync_people().await.unwrap();
    assert_eq!(b.app().spaces.leader_of(&space), Some(a_id.clone()));
    // And takes B back out: B leaves the lease.
    ana.ok("DELETE", &format!("/me/space-nodes/{b_id}"), None)
        .await;
    b.sync_people().await.unwrap();
    assert_eq!(b.app().spaces.leader_of(&space), None);
    assert!(a.app().spaces.leads(&space));

    b.stop().await;
    a.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_upgrade_keeps_the_owners_space_where_it_is() {
    let w = World::new();
    let a = w.start("node-a").await;
    let (mut ana, _, _) = team(&a).await;
    let b = second(&w, &ana).await;
    let me = ana.ok("GET", "/me", None).await;
    let pid = me["person"]["id"].as_str().unwrap().to_string();
    let space = me["person"]["space"].as_str().unwrap().to_string();
    let t = ana
        .ok(
            "POST",
            "/threads",
            Some(json!({"text": "Before the upgrade"})),
        )
        .await;
    let th = t["thread"]["id"].as_str().unwrap().to_string();
    assert!(a.app().spaces.leads(&space));

    // A person from before the opt-in: no list. The theme goes in the same
    // write and shows that it is there; the list itself is not read here,
    // because the node's own timer may have recorded the node already.
    a.app()
        .spaces
        .patch::<Person>(
            DEPLOYMENT,
            &pid,
            json!({"space_nodes": null, "theme": "dark"}),
        )
        .await
        .unwrap();
    let me = ana.ok("GET", "/me", None).await;
    assert_eq!(me["person"]["theme"], "dark");

    // The node that leads the space records itself, once; the other node
    // then leaves the space.
    b.sync_people().await.unwrap();
    a.sync_people().await.unwrap();
    b.sync_people().await.unwrap();
    let (a_id, _) = node_ids(&mut ana).await;
    let me = ana.ok("GET", "/me", None).await;
    assert_eq!(me["person"]["space_nodes"], json!([a_id]));
    assert!(a.app().spaces.leads(&space));
    assert_eq!(b.app().spaces.leader_of(&space), None);

    // Her space works as before, also through B.
    let v = ana
        .ok("GET", &format!("/s/{space}/threads/{th}"), None)
        .await;
    assert_eq!(v["thread"]["title"], "Before the upgrade");
    let mut ana_b = ana.on(&b);
    ana_b
        .ok(
            "POST",
            "/threads",
            Some(json!({"text": "After the upgrade"})),
        )
        .await;
    let list = ana.ok("GET", "/threads", None).await;
    assert_eq!(list.as_array().unwrap().len(), 2);

    b.stop().await;
    a.stop().await;
}

/// A forwarded request as a follower sends it, straight on the mesh: the
/// leader's answer head.
async fn forward(from: &Node, to: &Node, env: Value) -> Value {
    let raw = serde_json::to_vec(&env).unwrap();
    let (head, _) = from
        .mesh()
        .http_call(to.mesh().id(), raw, false)
        .await
        .expect("the call goes through");
    serde_json::from_slice(&head).unwrap()
}

fn envelope(person_or_proof: Value) -> Value {
    let mut env = json!({
        "space": "deployment",
        "method": "PATCH",
        "uri": "/me",
        "headers": [["content-type", "application/json"]],
        "body": serde_json::to_vec(&json!({"name": "Mallory"})).unwrap(),
    });
    env.as_object_mut()
        .unwrap()
        .extend(person_or_proof.as_object().unwrap().clone());
    env
}

#[tokio::test(flavor = "multi_thread")]
async fn a_forwarded_write_needs_the_persons_own_proof() {
    let w = World::new();
    let a = w.start("node-a").await;
    let (mut ana, _, _) = team(&a).await;
    let b = second(&w, &ana).await;
    let me = ana.ok("GET", "/me", None).await;
    let pid = me["person"]["id"].as_str().unwrap().to_string();

    // A node that names a person (as followers did before) gets no run on
    // the leader.
    let head = forward(&b, &a, envelope(json!({"person": pid}))).await;
    assert_eq!(head["moved"], true, "{head}");
    // A forged or empty proof is refused.
    for proof in ["forged", ""] {
        let head = forward(&b, &a, envelope(json!({"proof": proof}))).await;
        assert_eq!(head["status"], 401, "{proof}: {head}");
    }
    let me = ana.ok("GET", "/me", None).await;
    assert_eq!(me["person"]["name"], "Ana", "no write was made");

    // The person's own session works, straight and through B, which sends
    // it whole.
    let token = ana
        .cookie
        .as_deref()
        .unwrap()
        .split_once('=')
        .unwrap()
        .1
        .to_string();
    let head = forward(&b, &a, envelope(json!({"proof": token}))).await;
    assert_eq!(head["status"], 200, "{head}");
    let me = ana.ok("GET", "/me", None).await;
    assert_eq!(me["person"]["name"], "Mallory");
    let mut ana_b = ana.on(&b);
    ana_b.ok("PATCH", "/me", Some(json!({"name": "Ana"}))).await;
    assert!(ana_b.forwarded);
    assert_eq!(ana.ok("GET", "/me", None).await["person"]["name"], "Ana");

    b.stop().await;
    a.stop().await;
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

/// Ana's team with the project Billing of Rook, and the agent Wren. Ben is
/// not a member of Billing. Returns the IDs of the project and of Wren.
async fn billing(ana: &mut Client, rook: &Value) -> (String, String) {
    let p = ana
        .ok(
            "POST",
            "/projects",
            Some(json!({"name": "Billing", "host": "github", "repo": "acme/billing", "agent": rook["id"]})),
        )
        .await;
    let wren = ana
        .ok(
            "POST",
            "/agents",
            Some(json!({"name": "Wren", "backend": rook["backend"], "projects": [], "budget_cents": 500})),
        )
        .await;
    let id = |v: &Value| v["id"].as_str().unwrap().to_string();
    (id(&p), id(&wren))
}

/// Ends the newest run of a thread, so that the next message starts one.
async fn end_run(node: &Node, thread: &Value, spent_cents: i64) {
    let app = node.app();
    let run = thread["run"]["id"].as_str().unwrap();
    app.spaces
        .patch::<ether_data::types::Run>(
            "default",
            run,
            json!({"state": "done", "spent_cents": spent_cents}),
        )
        .await
        .unwrap();
    app.spaces
        .patch::<ether_data::types::Thread>(
            "default",
            thread["thread"]["id"].as_str().unwrap(),
            json!({"state": "done"}),
        )
        .await
        .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_thread_uses_the_agent_that_the_person_chose() {
    let w = World::new();
    let node = w.start("node-a").await;
    let (mut ana, _, rook) = team(&node).await;
    let (p, wren) = billing(&mut ana, &rook).await;
    let ask = |agent: Value| json!({"project": p, "text": "Fix the totals", "agent": agent});

    // Wren does not have the project yet, and an agent needs a project.
    let (s, v) = ana.send("POST", "/threads", Some(ask(json!(wren)))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    let why = v["message"].as_str().unwrap();
    assert!(
        why.contains("Wren is not assigned to project Billing"),
        "{v}"
    );
    let (s, v) = ana
        .send("POST", "/threads", Some(ask(json!("ag-nobody"))))
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    let (s, v) = ana
        .send(
            "POST",
            "/threads",
            Some(json!({"text": "Fix the totals", "agent": wren})),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");

    ana.ok(
        "PATCH",
        &format!("/agents/{wren}"),
        Some(json!({"projects": [p]})),
    )
    .await;
    let view = ana.ok("POST", "/threads", Some(ask(json!(wren)))).await;
    assert_eq!(view["run"]["acts_as"]["agent"], wren);
    assert_eq!(view["thread"]["worker"], "Wren");

    // The next run of the thread is by the same agent.
    end_run(&node, &view, 0).await;
    let th = view["thread"]["id"].as_str().unwrap();
    ana.ok(
        "POST",
        &format!("/s/default/threads/{th}/messages"),
        Some(json!({"text": "And the cents"})),
    )
    .await;
    let next = ana
        .ok("GET", &format!("/s/default/threads/{th}"), None)
        .await;
    assert_ne!(next["run"]["id"], view["run"]["id"]);
    assert_eq!(next["run"]["acts_as"]["agent"], wren);

    // With no choice, the project's own agent works.
    let view = ana.ok("POST", "/threads", Some(ask(Value::Null))).await;
    assert_eq!(view["run"]["acts_as"]["agent"], rook["id"]);
    node.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_runs_of_a_project_have_their_own_numbers() {
    let w = World::new();
    let node = w.start("node-a").await;
    let (mut ana, _, rook) = team(&node).await;
    let (p, _) = billing(&mut ana, &rook).await;
    let ask = json!({"project": p, "text": "Fix the totals"});
    let first = ana.ok("POST", "/threads", Some(ask.clone())).await;
    assert_eq!(first["run"]["number"], 1);
    let second = ana.ok("POST", "/threads", Some(ask.clone())).await;
    assert_eq!(second["run"]["number"], 2);

    // Two that start at the same time have two numbers.
    let (mut a, mut b) = (ana.on(&node), ana.on(&node));
    let (x, y) = tokio::join!(
        a.ok("POST", "/threads", Some(ask.clone())),
        b.ok("POST", "/threads", Some(ask.clone())),
    );
    let mut two = [&x, &y].map(|v| v["run"]["number"].as_u64().unwrap());
    two.sort();
    assert_eq!(two, [3, 4]);

    // Another project starts at 1.
    let docs = ana
        .ok(
            "POST",
            "/projects",
            Some(
                json!({"name": "Docs", "host": "github", "repo": "acme/docs", "agent": rook["id"]}),
            ),
        )
        .await;
    let v = ana
        .ok(
            "POST",
            "/threads",
            Some(json!({"project": docs["id"], "text": "Write the guide"})),
        )
        .await;
    assert_eq!(v["run"]["number"], 1);

    // The list says the number, and the step while the run works.
    let run = second["run"]["id"].as_str().unwrap();
    node.app()
        .spaces
        .patch::<ether_data::types::Run>(
            "default",
            run,
            json!({"state": "running", "step": 6, "plan": [
                {"text": "Read", "state": "done"},
                {"text": "Change", "state": "doing"},
                {"text": "Test", "state": "todo"},
            ]}),
        )
        .await
        .unwrap();
    let all = ana.ok("GET", "/threads", None).await;
    let row = all
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["id"] == second["thread"]["id"])
        .unwrap();
    assert_eq!(
        (
            &row["run_number"],
            &row["step"],
            &row["plan_size"],
            &row["plan_done"]
        ),
        (&json!(2), &json!(6), &json!(3), &json!(1)),
        "{row}"
    );
    node.stop().await;
}

/// A run of an older version has no number. The numbers start after such
/// runs, so that a new run does not look like the first one.
#[tokio::test(flavor = "multi_thread")]
async fn the_numbers_start_after_the_runs_of_an_older_version() {
    let w = World::new();
    let node = w.start("node-a").await;
    let (mut ana, _, rook) = team(&node).await;
    let (p, _) = billing(&mut ana, &rook).await;
    let app = node.app();
    for id in ["run-old-1", "run-old-2"] {
        let old = json!({
            "id": id, "space": "default", "thread": "th-old", "project": p,
            "acts_as": {"kind": "agent", "agent": rook["id"]}, "worker": "Rook", "backend": "b",
            "model": "echo", "state": "done", "step": 7, "plan": [], "holder": "", "holder_name": "",
            "lease_epoch": 0, "lease_until": 0, "repos": [], "spent_cents": 5, "tokens": 0,
            "question": null, "error": null, "activity": null, "started": 1, "updated": 2,
        });
        let old: ether_data::types::Run = serde_json::from_value(old).unwrap();
        app.spaces.put("default", &old).await.unwrap();
    }
    let v = ana
        .ok(
            "POST",
            "/threads",
            Some(json!({"project": p, "text": "Fix the totals"})),
        )
        .await;
    assert_eq!(v["run"]["number"], 3);
    node.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_work_item_has_an_assignee_a_creator_and_its_cost() {
    let w = World::new();
    let node = w.start("node-a").await;
    let (mut ana, mut ben, rook) = team(&node).await;
    let (p, wren) = billing(&mut ana, &rook).await;
    let ana_id = ana.ok("GET", "/me", None).await["person"]["id"].clone();
    let ben_id = ben.ok("GET", "/me", None).await["person"]["id"].clone();
    let item = ana
        .ok(
            "POST",
            "/work",
            Some(json!({"project": p, "title": "Round the cents"})),
        )
        .await;
    assert_eq!(item["created_by"], ana_id);
    assert_eq!(item["assignee"], Value::Null);
    let path = format!("/work/{}", item["id"].as_str().unwrap());
    let to_ben = json!({"assignee": {"kind": "person", "person": ben_id}});
    let to_wren = json!({"assignee": {"kind": "agent", "agent": wren}});

    // It goes only to who may work in the project.
    for (who, why) in [
        (&to_ben, "Ben is not a member of project Billing"),
        (&to_wren, "Wren is not assigned to project Billing"),
    ] {
        let (s, v) = ana.send("PATCH", &path, Some(who.clone())).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
        assert!(v["message"].as_str().unwrap().contains(why), "{v}");
        let mut new = who.clone();
        new["project"] = json!(p);
        new["title"] = json!("Mine");
        let (s, v) = ana.send("POST", "/work", Some(new)).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    }
    // And a person who is not a member changes nothing.
    for body in [to_ben.clone(), json!({"unassign": true})] {
        let (s, v) = ben.send("PATCH", &path, Some(body)).await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{v}");
    }

    ana.ok(
        "PATCH",
        &format!("/projects/{p}"),
        Some(json!({"add_member": ben_id})),
    )
    .await;
    let v = ben.ok("PATCH", &path, Some(to_ben)).await;
    assert_eq!(v["assignee"]["person"], ben_id);
    let v = ben
        .ok("PATCH", &path, Some(json!({"unassign": true})))
        .await;
    assert_eq!(v["assignee"], Value::Null);

    // The agent that has the item works on it.
    ana.ok(
        "PATCH",
        &format!("/agents/{wren}"),
        Some(json!({"projects": [p]})),
    )
    .await;
    ben.ok("PATCH", &path, Some(to_wren)).await;
    let v = ben.ok("POST", &format!("{path}/start"), None).await;
    let th = v["thread"]["id"].as_str().unwrap().to_string();
    let at = format!("/s/default/threads/{th}");
    let view = ben.ok("GET", &at, None).await;
    assert_eq!(view["run"]["acts_as"]["agent"], wren);

    // The spend is of all its runs.
    end_run(&node, &view, 120).await;
    ben.ok(
        "POST",
        &format!("{at}/messages"),
        Some(json!({"text": "And the tax"})),
    )
    .await;
    let view = ben.ok("GET", &at, None).await;
    end_run(&node, &view, 45).await;
    let all = ana.ok("GET", "/work", None).await;
    assert_eq!(
        (
            &all[0]["spent_cents"],
            &all[0]["runs"],
            &all[0]["run_number"]
        ),
        (&json!(165), &json!(2), &json!(2)),
        "{all}"
    );

    // An item with no assignee goes to the project's agent when it starts.
    let v = ana
        .ok(
            "POST",
            "/work",
            Some(json!({"project": p, "title": "Add the tax", "start": true})),
        )
        .await;
    assert_eq!(v["assignee"]["agent"], rook["id"]);
    node.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_agent_shows_its_work_only_to_the_members_of_the_project() {
    let w = World::new();
    let node = w.start("node-a").await;
    let (mut ana, mut ben, rook) = team(&node).await;
    let (p, _) = billing(&mut ana, &rook).await;
    ana.ok(
        "POST",
        "/threads",
        Some(json!({"project": p, "text": "Fix the totals"})),
    )
    .await;
    let id = rook["id"].as_str().unwrap();
    let a = agent_of(&mut ana, id).await;
    assert_eq!(a["working"]["project"], p, "{a}");
    assert_eq!(a["working"]["run_number"], 1);
    let a = agent_of(&mut ben, id).await;
    assert_eq!(a["working"], Value::Null, "{a}");
    assert_eq!(a["last_run"], Value::Null);
    node.stop().await;
}

/// How the directory shows the project `id` to `c`; null if it does not.
async fn found(c: &mut Client, id: &str) -> Value {
    let all = c.ok("GET", "/projects/directory", None).await;
    let one = all.as_array().unwrap().iter().find(|e| e["id"] == id);
    one.cloned().unwrap_or(Value::Null)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_person_finds_a_project_and_asks_to_join() {
    let w = World::new();
    let node = w.start("node-a").await;
    let (mut ana, mut ben, rook) = team(&node).await;
    let (p, _) = billing(&mut ana, &rook).await;
    let at = format!("/projects/{p}");
    let join = format!("{at}/join");
    ana.ok(
        "PATCH",
        &at,
        Some(json!({"description": " Invoices and tax. "})),
    )
    .await;

    // Ben finds it, and nothing of its content: also not its repositories.
    let e = found(&mut ben, &p).await;
    assert_eq!(
        e,
        json!({"id": p, "name": "Billing", "key": "BIL", "description": "Invoices and tax.",
            "members": 1, "admin": "Ana", "standing": "closed"})
    );
    assert_eq!(found(&mut ana, &p).await["standing"], "open");
    let (s, v) = ana.send("POST", &join, Some(json!({}))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");

    // He asks two times: there is one request, and he has no access yet.
    let long = json!({"note": "x".repeat(501)});
    let (s, v) = ben.send("POST", &join, Some(long)).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    let asks = json!({"note": "I do the tax rules."});
    let i = ben.ok("POST", &join, Some(asks.clone())).await;
    ben.ok("POST", &join, Some(asks.clone())).await;
    assert_eq!(found(&mut ben, &p).await["standing"], "asked");
    assert_eq!(ben.ok("GET", "/projects", None).await, json!([]));
    assert_eq!(ben.ok("GET", "/inbox", None).await, json!([]));
    let answer = format!("/s/default/inbox/{}", i["id"].as_str().unwrap());
    let yes = json!({"answer": "Add to the project"});
    let (s, v) = ben.send("POST", &answer, Some(yes.clone())).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "nobody lets themselves in: {v}");

    // He takes it back, and asks again.
    ben.ok("DELETE", &join, None).await;
    assert_eq!(found(&mut ben, &p).await["standing"], "closed");
    assert_eq!(ana.ok("GET", "/inbox", None).await, json!([]));
    let (s, _) = ben.send("DELETE", &join, None).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    ben.ok("POST", &join, Some(asks.clone())).await;

    // Ana declines: he hears it, and does not ask again on the same day.
    let inbox = ana.ok("GET", "/inbox", None).await;
    assert_eq!(inbox[0]["kind"], "join");
    assert_eq!(inbox[0]["title"], "Ben asks to join Billing");
    assert_eq!(inbox[0]["body"], "I do the tax rules.");
    let (s, v) = ana
        .send("POST", &answer, Some(json!({"answer": "Maybe"})))
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    ana.ok("POST", &answer, Some(json!({"answer": "Decline"})))
        .await;
    assert_eq!(found(&mut ben, &p).await["standing"], "declined");
    let news = ben.ok("GET", "/inbox", None).await;
    assert_eq!(
        news[0]["title"],
        "Your request to join Billing was declined"
    );
    assert!(news[0]["resolved"].is_u64(), "{news}");
    let (s, v) = ben.send("POST", &join, Some(asks.clone())).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");

    // A day later he asks again, and Ana adds him.
    let id = i["id"].as_str().unwrap();
    node.app()
        .spaces
        .patch::<ether_data::types::InboxItem>("default", id, json!({"resolved": 1}))
        .await
        .unwrap();
    ben.ok("POST", &join, Some(asks)).await;
    ana.ok("POST", &answer, Some(yes)).await;
    assert_eq!(
        ids(&ben.ok("GET", "/projects", None).await),
        std::slice::from_ref(&p)
    );
    let e = found(&mut ben, &p).await;
    assert_eq!((&e["standing"], &e["members"]), (&json!("open"), &json!(2)));
    let news = ben.ok("GET", "/inbox", None).await;
    assert_eq!(news.as_array().unwrap().len(), 1, "{news}");
    assert_eq!(news[0]["title"], "You are now a member of Billing");
    node.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_directory_keeps_hidden_archived_and_personal_projects_to_their_members() {
    let w = World::new();
    let node = w.start("node-a").await;
    let (mut ana, mut ben, rook) = team(&node).await;
    let (p, _) = billing(&mut ana, &rook).await;
    let at = format!("/projects/{p}");
    let join = format!("{at}/join");
    let ben_id = ben.ok("GET", "/me", None).await["person"]["id"].clone();

    // Nobody but the members and the owner can tell these from no project.
    let changes = [
        (
            "PATCH",
            at.clone(),
            json!({"hidden": true}),
            json!({"hidden": false}),
        ),
        (
            "PATCH",
            at.clone(),
            json!({"acts_as_owner": true}),
            json!({"agent": rook["id"]}),
        ),
    ];
    for (method, path, there, back) in changes {
        ana.ok(method, &path, Some(there)).await;
        assert_eq!(found(&mut ben, &p).await, Value::Null);
        assert_eq!(found(&mut ana, &p).await["standing"], "open");
        let hidden = ben.send("POST", &join, Some(json!({}))).await;
        let none = ben
            .send("POST", "/projects/prj_none/join", Some(json!({})))
            .await;
        assert_eq!(hidden, none);
        assert_eq!(hidden.0, StatusCode::NOT_FOUND);
        ana.ok(method, &path, Some(back)).await;
        assert_eq!(found(&mut ben, &p).await["standing"], "closed");
    }

    // An open request closes when a member adds the person in the settings.
    ben.ok("POST", &join, Some(json!({}))).await;
    ana.ok("PATCH", &at, Some(json!({"add_member": ben_id})))
        .await;
    let inbox = ana.ok("GET", "/inbox", None).await;
    assert!(inbox[0]["resolved"].is_u64(), "{inbox}");

    // A member who did not make the project does not hide it.
    let (s, v) = ben.send("PATCH", &at, Some(json!({"hidden": true}))).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{v}");

    // A request of a person who is removed from this Ether closes too.
    ben.ok("PATCH", &at, Some(json!({"remove_member": ben_id})))
        .await;
    ben.ok("POST", &join, Some(json!({}))).await;
    ana.ok(
        "DELETE",
        &format!("/people/{}/access", ben_id.as_str().unwrap()),
        None,
    )
    .await;
    node.sync_people().await.unwrap();
    let inbox = ana.ok("GET", "/inbox", None).await;
    assert!(
        inbox
            .as_array()
            .unwrap()
            .iter()
            .all(|i| i["resolved"].is_u64()),
        "{inbox}"
    );

    ana.ok("POST", &format!("{at}/archive"), None).await;
    assert_eq!(found(&mut ana, &p).await, Value::Null);
    node.stop().await;
}
