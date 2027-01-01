//! What the people of a deployment need of the other features: the work and
//! the projects of a person who is removed, the schedules of a person of a
//! company, and the node that holds a personal space. The rest is in the tests
//! of `ether-people`.
//!
//! Local only: a folder referee in a temp folder and no run slots (no run
//! starts, so no Docker and no Pi). `resume` and `Node::sync_people` are called
//! by the test, so no test waits for a timer.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use ether::Node;
use ether_automation::testing::{StartersWorld, starters_contract};
use ether_automation::triggers::{GitHosts, tick, tick_with};
use ether_data::model::DEPLOYMENT;
use ether_data::types::*;
use ether_mesh::node_id;
use ether_people::{MayStart, may_start, resume};
use ether_sign_in::entra_sign_in::GRACE_MS;
use ether_trust::{CertBody, ManualWall, Membership, OwnerKey, Spaces, TrustRoot};
use futures_util::future::BoxFuture;
use reqwest::StatusCode;
use serde_json::{Value, json};
use tempfile::TempDir;

use crate::fake_entra::{self, ADMIN, Browser, F, USERS, next_person};
use crate::test_node;

const T0: u64 = 1_800_000_000;
const HOUR: u64 = 3600 * 1000;
const DAY: u64 = 24 * HOUR;
const EXPIRED: (u16, &str, &str) = (400, "invalid_grant", "AADSTS700082: it has expired");
const DISABLED: (u16, &str, &str) = (400, "invalid_grant", "AADSTS50057: it is disabled");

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

    /// The same person at `node`.
    fn on(&self, node: &Node) -> Self {
        Client {
            cookie: self.cookie.clone(),
            ..Client::new(node)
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

async fn person(node: &Node, id: &str) -> Person {
    let app = node.app();
    let p = app.spaces.get::<Person>(DEPLOYMENT, id).await.unwrap();
    p.unwrap()
}

async fn project(c: &mut Client, name: &str, agent: &str) -> String {
    let body = json!({"name": name, "host": "github", "repo": format!("acme/{}", name.to_lowercase()), "agent": agent});
    id_of(&c.ok("POST", "/projects", Some(body)).await)
}

/// A model, a Git account and a Microsoft account of `person`, as the
/// sign-ins keep them.
async fn accounts(node: &Node, person: &str) {
    let sp = &node.app().spaces;
    let secret = |id: &str| Secret {
        id: id.into(),
        value: "a-secret".into(),
        created: 1,
    };
    let b: Backend = serde_json::from_value(json!({
        "id": "be-ben", "name": "Mine", "kind": "echo", "models": ["echo"],
        "default_model": "echo", "person": person, "base_url": null,
        "provider": null, "has_secret": true, "created": 1,
    }))
    .unwrap();
    sp.insert(DEPLOYMENT, &b).await.unwrap();
    sp.insert(DEPLOYMENT, &secret("be-ben")).await.unwrap();
    let g: GitConn = serde_json::from_value(json!({
        "id": "git-ben", "host": "github", "auth": "pat", "login": "ben",
        "org": null, "person": person, "created": 1,
    }))
    .unwrap();
    sp.insert(DEPLOYMENT, &g).await.unwrap();
    sp.insert(DEPLOYMENT, &secret("git-ben")).await.unwrap();
    let m = MsAccount {
        id: person.into(),
        person: person.into(),
        sealed: "sealed".into(),
        account: None,
        updated: 1,
    };
    sp.insert(DEPLOYMENT, &m).await.unwrap();
}

async fn accounts_left(node: &Node, person: &str) -> Vec<&'static str> {
    let sp = &node.app().spaces;
    let d = DEPLOYMENT;
    let mut left = Vec::new();
    if sp.get::<Backend>(d, "be-ben").await.unwrap().is_some() {
        left.push("backend");
    }
    if sp.get::<Secret>(d, "be-ben").await.unwrap().is_some() {
        left.push("backend secret");
    }
    if sp.get::<GitConn>(d, "git-ben").await.unwrap().is_some() {
        left.push("git");
    }
    if sp.get::<Secret>(d, "git-ben").await.unwrap().is_some() {
        left.push("git secret");
    }
    if sp.get::<MsAccount>(d, person).await.unwrap().is_some() {
        left.push("microsoft");
    }
    left
}

/// Reads the event stream to its end. The test hangs if it does not end.
async fn to_the_end(mut r: reqwest::Response) {
    while let Ok(Some(_)) = r.chunk().await {}
}

#[tokio::test(flavor = "multi_thread")]
async fn a_removal_ends_all_that_the_person_has_and_keeps_the_history() {
    let w = World::new();
    let node = w.start("node-a").await;
    let (mut ana, mut ben, agent) = team(&node).await;
    let agent = id_of(&agent);
    let (ana_id, ben_p) = (id_of(&me(&mut ana).await), me(&mut ben).await);
    let ben_id = id_of(&ben_p);
    let own = ben_p["space"].as_str().unwrap().to_string();
    // He lets this node hold his own space.
    let here = &node.app().node_id;
    ben.ok("PUT", &format!("/me/space-nodes/{here}"), None)
        .await;
    node.sync_people().await.unwrap();

    // One project with both, one of Ben alone, one that acts as Ben.
    let both = project(&mut ana, "Billing", &agent).await;
    ana.ok(
        "PATCH",
        &format!("/projects/{both}"),
        Some(json!({"add_member": ben_id})),
    )
    .await;
    let alone = project(&mut ben, "Docs", &agent).await;
    let mine = project(&mut ben, "Notes", &agent).await;
    ben.ok(
        "PATCH",
        &format!("/projects/{mine}"),
        Some(json!({"acts_as_owner": true})),
    )
    .await;
    for p in [&both, &mine] {
        ben.ok(
            "POST",
            &format!("/projects/{p}/schedules"),
            Some(json!({"name": "Nightly", "task": "Look", "every_minutes": 60})),
        )
        .await;
    }

    // A queued run and one that works (as a node would have it), both in
    // threads of Ben; and one of Ana.
    let start = |text: &str| Some(json!({"project": both, "text": text}));
    let queued = ben.ok("POST", "/threads", start("Fix the totals")).await;
    let works = ben.ok("POST", "/threads", start("Round the cents")).await;
    let hers = ana.ok("POST", "/threads", start("Ship it")).await;
    let team_space = queued["thread"]["space"].as_str().unwrap().to_string();
    let works_run = id_of(&works["run"]);
    let sp = &node.app().spaces;
    let running = json!({"state": "running", "lease_until": node.app().now() + 60_000});
    sp.patch::<Run>(&team_space, &works_run, running)
        .await
        .unwrap();
    // A chat of his own, in his own space.
    accounts(&node, &ben_id).await;
    let chat = ben
        .ok("POST", "/threads", Some(json!({"text": "A private note"})))
        .await;
    assert_eq!(chat["thread"]["space"], json!(own));
    let chat_id = id_of(&chat["thread"]);
    let item = ben
        .ok(
            "POST",
            "/work",
            Some(json!({"project": both, "title": "Round the cents"})),
        )
        .await;

    // A second device, and a sign-in that he approved but nobody used.
    let device = Session {
        id: "s-phone".into(),
        person: ben_id.clone(),
        created: 1,
        expires: u64::MAX / 4,
        last_used: 0,
        label: "Phone".into(),
        name: None,
        push: None,
    };
    sp.insert(DEPLOYMENT, &device).await.unwrap();
    let waiting = Pairing {
        id: "pair-1".into(),
        secret_hash: "x".into(),
        code: "K7F-29Q".into(),
        label: "Tablet".into(),
        created: 1,
        expires: u64::MAX / 4,
        state: PairState::Approved,
        person: Some(ben_id.clone()),
        used: false,
    };
    sp.insert(DEPLOYMENT, &waiting).await.unwrap();

    // The dialog says all of it first, and changes nothing.
    let plan = ana
        .ok("GET", &format!("/people/{ben_id}/removal"), None)
        .await;
    assert_eq!(
        plan,
        json!({
            "sessions": 2, "waiting_sign_ins": 1, "runs": 3, "projects": 3,
            "only_member": ["Docs", "Notes"], "models": 1, "git_accounts": 1,
            "microsoft": true, "schedules_stop": 1, "schedules_stay": 1,
            "entra": false, "last_owner": false,
        })
    );
    assert_eq!(accounts_left(&node, &ben_id).await.len(), 5);

    // His page is open.
    let stream = ben
        .http
        .get(format!("{}/api/v1/events", ben.base))
        .header("cookie", ben.cookie.clone().unwrap())
        .send()
        .await
        .unwrap();
    assert_eq!(stream.status(), StatusCode::OK);

    let p = ana
        .ok("DELETE", &format!("/people/{ben_id}/access"), None)
        .await;
    assert_eq!(p["removed"], true);
    assert_eq!(p["removed_by"], json!(ana_id));
    assert!(p["removed_at"].is_u64(), "{p}");
    // One run still works: its node must stop it first.
    assert!(p.get("cleared").is_none_or(Value::is_null), "{p}");
    to_the_end(stream).await;

    // Each kind of route: his cookie opens nothing.
    for (method, path, body) in [
        ("GET", "/me".to_string(), None),
        ("GET", "/people".into(), None),
        ("GET", "/projects".into(), None),
        ("GET", "/threads".into(), None),
        ("GET", format!("/s/{own}/threads/{chat_id}"), None),
        ("GET", "/inbox".into(), None),
        ("GET", "/work".into(), None),
        ("GET", "/backends".into(), None),
        ("GET", "/me/devices".into(), None),
        ("GET", "/audit".into(), None),
        ("GET", "/events".into(), None),
        ("POST", "/quick".into(), Some(json!({"text": "Hi"}))),
        ("POST", "/threads".into(), Some(json!({"text": "Hi"}))),
    ] {
        let (s, v) = ben.send(method, &path, body).await;
        assert_eq!(s, StatusCode::UNAUTHORIZED, "{method} {path}: {v}");
    }
    let none = sp
        .first::<Session>(DEPLOYMENT, Some(&ben_id))
        .await
        .unwrap();
    assert!(none.is_empty(), "{none:?}");
    let pair = sp.get::<Pairing>(DEPLOYMENT, "pair-1").await.unwrap();
    assert!(pair.is_none());

    // Accounts and secrets are gone.
    assert_eq!(accounts_left(&node, &ben_id).await, Vec::<&str>::new());

    // His work stops; hers goes on.
    let run = async |space: &str, id: String| {
        let r = sp.get::<Run>(space, &id).await.unwrap();
        r.unwrap()
    };
    assert_eq!(
        run(&team_space, id_of(&queued["run"])).await.state,
        RunState::Stopped
    );
    assert_eq!(
        run(&own, id_of(&chat["run"])).await.state,
        RunState::Stopped
    );
    assert!(run(&team_space, works_run.clone()).await.stop_requested);
    // A node that takes the run over starts it without the request: the next
    // look asks again. Once the run ended, the removal is complete.
    let over = json!({"stop_requested": false});
    sp.patch::<Run>(&team_space, &works_run, over)
        .await
        .unwrap();
    resume(&node.app().people).await;
    assert!(run(&team_space, works_run.clone()).await.stop_requested);
    assert!(person(&node, &ben_id).await.cleared.is_none());
    let ended = json!({"state": "stopped"});
    sp.patch::<Run>(&team_space, &works_run, ended)
        .await
        .unwrap();
    resume(&node.app().people).await;
    assert!(person(&node, &ben_id).await.cleared.is_some());
    let r = run(&team_space, id_of(&hers["run"])).await;
    assert_eq!((r.state, r.stop_requested), (RunState::Queued, false));

    // No membership is left; a project of his alone has the owner now.
    let members = async |id: &str| {
        let p = sp.get::<Project>(&team_space, id).await.unwrap();
        p.unwrap().members
    };
    assert_eq!(members(&both).await, [ana_id.as_str()]);
    assert_eq!(members(&alone).await, [ana_id.as_str()]);
    assert_eq!(members(&mine).await, [ana_id.as_str()]);

    // The schedule of the agent's project starts work; his own does not.
    let far = ether_data::util::now_ms() + 90 * 60_000;
    let t = tick(&node.app().automation, far).await.unwrap();
    assert_eq!(t.threads.len(), 1, "{t:?}");
    let th = sp.get::<Thread>(&team_space, &t.threads[0]).await.unwrap();
    assert_eq!(th.unwrap().project, Some(both.clone()));

    // The history stays, with his name.
    let view = ana
        .ok(
            "GET",
            &format!("/s/{team_space}/threads/{}", id_of(&works["thread"])),
            None,
        )
        .await;
    assert!(view.to_string().contains("Ben"), "{view}");
    let items = ana.ok("GET", "/work", None).await;
    assert!(items.to_string().contains(&id_of(&item)), "{items}");
    assert_eq!(person(&node, &ben_id).await.name, "Ben");

    // His own space is there, and the owner cannot read it.
    assert!(
        sp.get::<Thread>(&own, &chat_id).await.unwrap().is_some(),
        "the space stays"
    );
    let (s, _) = ana
        .send("GET", &format!("/s/{own}/threads/{chat_id}"), None)
        .await;
    assert!(
        s == StatusCode::NOT_FOUND || s == StatusCode::FORBIDDEN,
        "{s}"
    );

    // Again: nothing changes. Back in: nothing of it comes back.
    let again = ana
        .ok("DELETE", &format!("/people/{ben_id}/access"), None)
        .await;
    assert!(again["cleared"].is_u64());
    let p = ana
        .ok("PUT", &format!("/people/{ben_id}/access"), None)
        .await;
    assert_eq!(
        (&p["removed"], &p["inactive"]),
        (&json!(false), &json!(false))
    );
    assert!(p.get("removed_at").is_none_or(Value::is_null), "{p}");
    assert_eq!(members(&both).await, [ana_id.as_str()]);
    let (s, _) = ben.send("GET", "/me", None).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    node.stop().await;
}

// ---- The node of a personal space ----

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

// ---- A company ----

/// A node of a company, with a fake Entra.
struct Company {
    f: F,
    node: Node,
    base: String,
    /// Milliseconds that the node's clock is ahead.
    ahead: Arc<AtomicU64>,
    _tmp: TempDir,
}

impl Company {
    async fn new() -> Self {
        let f = fake_entra::start().await;
        let tmp = TempDir::new().unwrap();
        let owner = OwnerKey::generate();
        let dir = tmp.path().join("node-1");
        let id = node_id(&dir).unwrap().to_string();
        let member = Membership {
            trust: TrustRoot {
                deployment: "dep-1".into(),
                owners: vec![owner.id()],
            },
            cert: owner.certify(&CertBody::new("dep-1", &id, "node-1", Spaces::All, T0)),
        };
        let mut cfg = test_node::config(tmp.path().join("referee"), vec!["default".into()]);
        cfg.slots = 0;
        cfg.scheduler = false;
        cfg.entra = Some(fake_entra::config(&f));
        let node = Node::start(&dir, &cfg, Some(member), ManualWall::new(T0))
            .await
            .unwrap();
        let ahead = Arc::new(AtomicU64::new(0));
        let a = ahead.clone();
        node.app()
            .set_clock(move || ether_data::util::now_ms() + a.load(Ordering::SeqCst));
        Company {
            base: format!("http://{}", node.http()),
            f,
            node,
            ahead,
            _tmp: tmp,
        }
    }

    fn pass(&self, ms: u64) {
        self.ahead.fetch_add(ms, Ordering::SeqCst);
    }

    /// Signs a person in; gives the browser and the person's ID.
    async fn sign_in(&self, name: &str, group: &str) -> (Browser, String) {
        next_person(&self.f, &format!("sub-{name}"), name, &oid(name), group);
        let mut b = Browser::new(&self.base);
        b.sign_in().await.unwrap();
        let (_, me) = b.api("GET", "/me", None).await;
        (b, me["person"]["id"].as_str().unwrap().into())
    }

    fn entra_says(&self, e: Option<(u16, &'static str, &'static str)>) {
        self.f.lock().unwrap().refresh_error = e;
    }

    fn renewed(&self) -> u32 {
        self.f.lock().unwrap().renewed
    }

    async fn may(&self, person: &str) -> MayStart {
        may_start(&self.node.app().people, person).await
    }

    fn no_mistakes(&self) {
        assert_eq!(self.f.lock().unwrap().log.errors, Vec::<String>::new());
    }
}

fn oid(name: &str) -> String {
    format!("oid-{name}")
}

/// The company's servers hold each person's space: a member's own thread
/// starts, though the member chose no node.
#[tokio::test(flavor = "multi_thread")]
async fn a_member_of_a_company_starts_a_thread_of_their_own() {
    let w = Company::new().await;
    let (mut ana, _) = w.sign_in("ana", ADMIN).await;
    let (mut ben, _) = w.sign_in("ben", USERS).await;
    let echo =
        json!({"name": "Try-out", "kind": "echo", "models": ["echo"], "default_model": "echo"});
    let (s, v) = ana.api("POST", "/backends", Some(echo)).await;
    assert_eq!(s, 200, "{v}");
    let (_, me) = ben.api("GET", "/me", None).await;
    let hello = json!({"text": "hello"});
    let (s, v) = ben.api("POST", "/threads", Some(hello)).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["thread"]["space"], me["person"]["space"], "{v}");
    w.no_mistakes();
}

/// A project with an agent and an hourly schedule that ana added. Gives the
/// project's ID and the first time of the schedule.
async fn scheduled(ana: &mut Browser) -> (String, u64) {
    let echo = json!({"name": "Echo", "kind": "echo", "models": ["echo"], "default_model": "echo"});
    let (s, v) = ana.api("POST", "/backends", Some(echo)).await;
    assert_eq!(s, 200, "{v}");
    let agent = json!({"name": "Fixer", "projects": [], "backend": v["id"]});
    let (s, a) = ana.api("POST", "/agents", Some(agent)).await;
    assert_eq!(s, 200, "{a}");
    let p = json!({"name": "App", "host": "github", "repo": "acme/app", "agent": a["id"]});
    let (s, p) = ana.api("POST", "/projects", Some(p)).await;
    assert_eq!(s, 200, "{p}");
    let id = p["id"].as_str().unwrap().to_string();
    let first = ether_data::util::now_ms() + DAY;
    let hourly = json!({"name": "Report", "task": "Write it", "every_minutes": 60, "first": first});
    let path = format!("/projects/{id}/schedules");
    let (s, v) = ana.api("POST", &path, Some(hourly)).await;
    assert_eq!(s, 200, "{v}");
    (id, first)
}

/// The one thread that the schedule starts at `at`, and what it says.
async fn fired(w: &Company, at: u64) -> (Thread, String) {
    let app = w.node.app();
    let t = tick_with(&app.automation, at, &GitHosts).await.unwrap();
    assert_eq!(t.threads.len(), 1, "{t:?}");
    let id = &t.threads[0];
    let thread = app.spaces.get::<Thread>("default", id).await.unwrap();
    let said = app.spaces.first::<Message>("default", Some(id)).await;
    let said: Vec<String> = said.unwrap().into_iter().map(|m| m.body).collect();
    (thread.unwrap(), said.join("\n"))
}

/// A project that acts as an agent starts its schedules as the agent. The
/// person who added one may be signed out for long, or have no access: it
/// goes on, and Ether does not ask Entra about them.
#[tokio::test(flavor = "multi_thread")]
async fn a_schedule_of_an_agents_project_depends_on_no_person() {
    let w = Company::new().await;
    let (mut ana, ana_id) = w.sign_in("ana", ADMIN).await;
    let (_, first) = scheduled(&mut ana).await;

    // Nobody signed in for a year, and Entra wants them to.
    w.entra_says(Some(EXPIRED));
    w.pass(365 * DAY);
    let (t, said) = fired(&w, first).await;
    let run = t.run.clone().unwrap_or_else(|| panic!("{said}"));
    let app = w.node.app();
    let run = app.spaces.get::<Run>("default", &run).await.unwrap();
    assert!(matches!(run.unwrap().acts_as, ActsAs::Agent { .. }));
    // The thread belongs to the project, not to a person.
    assert_eq!(t.person(), None);

    // The person left the company.
    w.entra_says(Some(DISABLED));
    assert_eq!(w.may(&ana_id).await, MayStart::No);
    let (t, said) = fired(&w, first + HOUR).await;
    assert!(t.run.is_some(), "{said}");
    assert_eq!(w.renewed(), 0);
    w.no_mistakes();
}

/// A personal project acts as its person. When they must sign in again, its
/// schedule makes a thread that says so, and no run.
#[tokio::test(flavor = "multi_thread")]
async fn a_schedule_of_a_personal_project_says_who_must_sign_in() {
    let w = Company::new().await;
    let (mut ana, ana_id) = w.sign_in("ana", ADMIN).await;
    let (id, first) = scheduled(&mut ana).await;
    let mine = json!({"acts_as_owner": true});
    let (s, v) = ana
        .api("PATCH", &format!("/projects/{id}"), Some(mine))
        .await;
    assert_eq!(s, 200, "{v}");

    // Entra wants a new sign-in, and the last good check is old.
    w.entra_says(Some(EXPIRED));
    w.pass(GRACE_MS + DAY);
    let (t, said) = fired(&w, first).await;
    assert!(t.run.is_none());
    assert_eq!(t.state, ThreadState::Failed);
    assert_eq!(t.person(), Some(ana_id));
    assert!(said.contains("ana signs in to Ether again"), "{said}");
    w.no_mistakes();
}

/// Ana of the company, whose answers of Entra the test gives.
struct Ana {
    w: Company,
    id: String,
    starters: ether::people::Starters,
}

impl StartersWorld for Ana {
    fn starters(&self) -> &dyn ether_automation::Starters {
        &self.starters
    }

    fn core(&self) -> &ether_core::Core {
        &self.w.node.app().core
    }

    fn person(&self) -> &str {
        &self.id
    }

    fn make(&self, may: ether_automation::MayStart) -> BoxFuture<'_, ()> {
        use ether_automation::MayStart;
        Box::pin(async move {
            match may {
                MayStart::Yes => {
                    self.w.entra_says(None);
                    let (_, id) = self.w.sign_in("ana", ADMIN).await;
                    assert_eq!(id, self.id);
                }
                MayStart::SignIn => {
                    self.w.entra_says(Some(EXPIRED));
                    self.w.pass(GRACE_MS + DAY);
                }
                MayStart::No => self.w.entra_says(Some(DISABLED)),
            }
        })
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_people_of_a_company_keep_the_contract_of_the_automation() {
    let w = Company::new().await;
    let (_, id) = w.sign_in("ana", ADMIN).await;
    let starters = ether::people::Starters(w.node.app().people.clone());
    let ana = Ana { w, id, starters };
    starters_contract(&ana).await;
    ana.w.no_mistakes();
}
