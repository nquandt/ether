//! An owner removes a person in one step: what ends, what stays, who may,
//! and a removal that did not come to its end goes on.
//!
//! Local only: a folder referee in a temp folder and no run slots (no run
//! starts, so no Docker and no Pi). `offboard::resume` is called by the test
//! where the order matters, so no test waits for a timer.

use ether::Node;
use ether::offboard;
use ether_config::config::{NetworkKind, NodeConfig};
use ether_data::model::DEPLOYMENT;
use ether_data::types::*;
use ether_mesh::node_id;
use ether_trust::{CertBody, ManualWall, Membership, OwnerKey, Spaces, TrustRoot};
use reqwest::StatusCode;
use serde_json::{Value, json};
use tempfile::TempDir;

const T0: u64 = 1_800_000_000;

pub struct Client {
    http: reqwest::Client,
    base: String,
    cookie: Option<String>,
    /// The last answer came from the leader, whole.
    forwarded: bool,
}

impl Client {
    pub fn new(node: &Node) -> Self {
        Client {
            http: reqwest::Client::new(),
            base: format!("http://{}", node.http()),
            cookie: None,
            forwarded: false,
        }
    }

    pub async fn send(
        &mut self,
        method: &str,
        path: &str,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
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

    /// The content type, the content disposition and the text of a file.
    pub async fn file(&self, path: &str) -> (String, String, String) {
        let url = format!("{}/api/v1{path}", self.base);
        let cookie = self.cookie.clone().unwrap_or_default();
        let r = self.http.get(url).header("cookie", cookie);
        let r = r.send().await.unwrap().error_for_status().unwrap();
        let h = |n: &str| r.headers()[n].to_str().unwrap().to_string();
        let (kind, name) = (h("content-type"), h("content-disposition"));
        (kind, name, r.text().await.unwrap())
    }

    pub async fn ok(&mut self, method: &str, path: &str, body: Option<Value>) -> Value {
        let (s, v) = self.send(method, path, body).await;
        assert!(s.is_success(), "{method} {path}: {s} {v}");
        v
    }
}

pub struct World {
    tmp: TempDir,
    owner: OwnerKey,
    trust: TrustRoot,
}

impl World {
    pub fn new() -> Self {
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

    pub async fn start(&self, name: &str) -> Node {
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

/// Ana claims (the owner), Ben is invited; a team with a shared model and an
/// agent.
pub async fn team(node: &Node) -> (Client, Client, Value) {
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

pub fn id_of(v: &Value) -> String {
    v["id"].as_str().unwrap().to_string()
}

pub async fn me(c: &mut Client) -> Value {
    c.ok("GET", "/me", None).await["person"].clone()
}

async fn person(node: &Node, id: &str) -> Person {
    let app = node.app();
    let p = app.spaces.get::<Person>(DEPLOYMENT, id).await.unwrap();
    p.unwrap()
}

pub async fn project(c: &mut Client, name: &str, agent: &str) -> String {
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
    let none = sp.list::<Session>(DEPLOYMENT, Some(&ben_id)).await.unwrap();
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
    offboard::resume(node.app()).await;
    assert!(run(&team_space, works_run.clone()).await.stop_requested);
    assert!(person(&node, &ben_id).await.cleared.is_none());
    let ended = json!({"state": "stopped"});
    sp.patch::<Run>(&team_space, &works_run, ended)
        .await
        .unwrap();
    offboard::resume(node.app()).await;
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
    let t = ether::triggers::tick(node.app(), far).await.unwrap();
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

#[tokio::test(flavor = "multi_thread")]
async fn only_an_owner_removes_and_never_the_last_one_or_themselves() {
    let w = World::new();
    let node = w.start("node-a").await;
    let (mut ana, mut ben, _) = team(&node).await;
    let (ana_id, ben_id) = (id_of(&me(&mut ana).await), id_of(&me(&mut ben).await));
    let access = |id: &str| format!("/people/{id}/access");

    for (method, path) in [
        ("GET", format!("/people/{ana_id}/removal")),
        ("DELETE", access(&ana_id)),
        ("DELETE", access(&ben_id)),
        ("PUT", access(&ben_id)),
    ] {
        let (s, v) = ben.send(method, &path, None).await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{method} {path}: {v}");
    }
    let (s, v) = ana.send("DELETE", &access(&ana_id), None).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert!(v.to_string().contains("yourself"), "{v}");
    let plan = ana
        .ok("GET", &format!("/people/{ana_id}/removal"), None)
        .await;
    assert_eq!(plan["last_owner"], true);
    for (method, path) in [
        ("GET", "/people/p-none/removal".to_string()),
        ("DELETE", access("p-none")),
        ("PUT", access("p-none")),
    ] {
        let (s, _) = ana.send(method, &path, None).await;
        assert_eq!(s, StatusCode::NOT_FOUND, "{method} {path}");
    }

    // Two owners remove each other at the same moment: one of them stays.
    let sp = &node.app().spaces;
    sp.patch::<Person>(DEPLOYMENT, &ben_id, json!({"owner": true}))
        .await
        .unwrap();
    let (a, b) = (person(&node, &ana_id).await, person(&node, &ben_id).await);
    let (x, y) = tokio::join!(
        offboard::remove(node.app(), &a, &ben_id),
        offboard::remove(node.app(), &b, &ana_id)
    );
    assert_eq!(
        usize::from(x.is_ok()) + usize::from(y.is_ok()),
        1,
        "{x:?} {y:?}"
    );
    let no = if x.is_ok() { y } else { x };
    assert!(matches!(no, Err(offboard::No::NotOwner)), "{no:?}");
    node.stop().await;
}

/// The node stopped after the first write: the person is out at once, and
/// the next look finishes the rest. A person whom an older version removed
/// stays as they are until an owner removes them again.
#[tokio::test(flavor = "multi_thread")]
async fn a_removal_that_stopped_in_the_middle_goes_on() {
    let w = World::new();
    let node = w.start("node-a").await;
    let (mut ana, mut ben, agent) = team(&node).await;
    let (ana_id, ben_id) = (id_of(&me(&mut ana).await), id_of(&me(&mut ben).await));
    accounts(&node, &ben_id).await;
    let docs = project(&mut ben, "Docs", &id_of(&agent)).await;
    let sp = &node.app().spaces;

    // Removed by a version before this one: the background job leaves it.
    let old = json!({"removed": true, "inactive": true});
    sp.patch::<Person>(DEPLOYMENT, &ben_id, old).await.unwrap();
    offboard::resume(node.app()).await;
    assert_eq!(accounts_left(&node, &ben_id).await.len(), 5);
    assert!(person(&node, &ben_id).await.cleared.is_none());
    // His session is still there, but it opens nothing.
    let (s, _) = ben.send("GET", "/projects", None).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);

    let first = json!({"owner": false, "removed_at": 5, "removed_by": ana_id});
    sp.patch::<Person>(DEPLOYMENT, &ben_id, first)
        .await
        .unwrap();
    offboard::resume(node.app()).await;
    assert_eq!(accounts_left(&node, &ben_id).await, Vec::<&str>::new());
    let d = sp
        .get::<Deployment>(DEPLOYMENT, "deployment")
        .await
        .unwrap();
    let t = d.unwrap().team_space;
    let p = sp.get::<Project>(&t, &docs).await.unwrap().unwrap();
    assert_eq!(p.members, [ana_id]);
    let p = person(&node, &ben_id).await;
    assert!(p.cleared.is_some());
    assert_eq!(p.removed_at, Some(5));
    node.stop().await;
}
