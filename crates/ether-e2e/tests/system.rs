//! A company's deployment (Microsoft Entra sign-in) shows its owners the
//! system, and no nodes and no join ticket to anyone:
//!
//! - an owner gets the services (web app and gateway), the sandboxes, the
//!   store and the problems from `GET /system`; a member is refused, and so
//!   is a person with no session;
//! - `GET /nodes` is refused for everyone, the update state for members;
//! - the machine's own socket gives no ticket and joins with none, and the
//!   services still know each other through the store;
//! - a personal deployment has its nodes and its ticket, and no system view.
//!
//! Local only: direct addresses, a folder store and a fake Entra tenant.

use std::time::{Duration, Instant};

use ether::local::call;
use ether::{LocalRequest, LocalResponse, Node};
use ether_config::config::NodeConfig;
use ether_data::model::DEPLOYMENT;
use ether_data::types::{Backend, Run, RunState};
use ether_mesh::node_id;
use ether_operations::updates::{NodeUpdate, ServiceKind};
use ether_sandbox::sandbox::SandboxKind;
use ether_trust::{CertBody, ManualWall, Membership, OwnerKey, Spaces, TrustRoot};
use serde_json::{Value, json};
use tempfile::TempDir;

use crate::fake_entra::{self, ADMIN, Browser, USERS};
use crate::test_node;

const ANA_OID: &str = "11111111-1111-4111-8111-111111111111";
const BEN_OID: &str = "22222222-2222-4222-8222-222222222222";
/// The limit of a wait. Only a guard.
const GUARD: Duration = Duration::from_secs(60);

struct World {
    tmp: TempDir,
    owner: OwnerKey,
    /// The certificates begin now, so none is near its end.
    now: u64,
}

impl World {
    fn new() -> Self {
        World {
            tmp: TempDir::new().unwrap(),
            owner: OwnerKey::generate(),
            now: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_secs(),
        }
    }

    async fn start(&self, name: &str, set: impl FnOnce(&mut NodeConfig)) -> Node {
        let dir = self.tmp.path().join(name);
        let id = node_id(&dir).unwrap().to_string();
        let body = CertBody::new("dep-1", &id, name, Spaces::All, self.now);
        let member = Membership {
            trust: TrustRoot {
                deployment: "dep-1".into(),
                owners: vec![self.owner.id()],
            },
            cert: self.owner.certify(&body),
        };
        let mut cfg = test_node::config(self.tmp.path().join("referee"), vec!["default".into()]);
        cfg.slots = 0;
        set(&mut cfg);
        Node::start(&dir, &cfg, Some(member), ManualWall::new(self.now))
            .await
            .expect("node starts")
    }
}

async fn signed_in(f: &fake_entra::F, node: &Node, who: (&str, &str, &str)) -> Browser {
    let (name, oid, group) = who;
    fake_entra::next_person(f, &format!("sub-{name}"), name, oid, group);
    let mut b = Browser::new(&format!("http://{}", node.http()));
    b.sign_in().await.unwrap();
    b
}

/// What the updater of `node` reports by itself, a moment after the start.
async fn report(node: &Node, service: ServiceKind) {
    let app = node.app();
    let r = NodeUpdate {
        id: app.node_id.clone(),
        name: app.node_name.clone(),
        version: app.version.into(),
        service: Some(service),
        ..NodeUpdate::default()
    };
    app.spaces.put(DEPLOYMENT, &r).await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_company_shows_its_owners_the_system_and_no_one_a_node() {
    let f = fake_entra::start().await;
    let w = World::new();
    let web = w
        .start("web", |c| {
            c.entra = Some(fake_entra::config(&f));
            c.roles = ether_config::config::Roles::CONTROL;
        })
        .await;
    // The gateway gets no ticket: it knows the web app from the store.
    let gateway = w
        .start("gateway", |c| {
            c.entra = Some(fake_entra::config(&f));
            c.roles = ether_config::config::Roles::GATEWAY;
            c.sandbox = SandboxKind::Host;
            c.slots = 3;
        })
        .await;
    report(&web, ServiceKind::Web).await;
    report(&gateway, ServiceKind::Gateway).await;

    let mut ana = signed_in(&f, &web, ("Ana", ANA_OID, ADMIN)).await;
    let mut ben = signed_in(&f, &web, ("Ben", BEN_OID, USERS)).await;

    // An owner: the two services, once the web app has read the gateway's
    // record.
    let end = Instant::now() + GUARD;
    let v = loop {
        let (s, v) = ana.api("GET", "/system", None).await;
        assert_eq!(s, 200, "{v}");
        if v["problems"] == json!([]) {
            break v;
        }
        assert!(Instant::now() < end, "problems stay: {v}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    // A run of a person does not hear of them.
    let computers = ether::tools::Computers(web.app().operations.clone());
    ether_tools::testing::computers_contract(&computers, None).await;
    let version = web.app().version;
    // Each service says when its own certificate ends.
    let end_of = |n: &Node| n.app().spaces.mesh().cert().expires * 1000;
    assert_eq!(
        v["services"],
        json!([
            {"name": "web", "kind": "web", "version": version, "online": true, "cert_expires": end_of(&web)},
            {"name": "gateway", "kind": "gateway", "version": version, "online": true, "cert_expires": end_of(&gateway)},
        ])
    );
    assert_eq!(
        v["sandboxes"],
        json!({"running": 0, "suspended": 0, "limit": 3})
    );
    assert_eq!(v["store"]["kind"], "folder");
    // The Entra token key lasts, so the store is encrypted with a key from it.
    assert_eq!(v["store"]["encrypted"], true);

    // A member and a stranger: refused by the server.
    for (method, path) in [
        ("GET", "/system"),
        ("GET", "/updates"),
        ("POST", "/updates/check"),
    ] {
        let (s, v) = ben.api(method, path, None).await;
        assert_eq!(s, 403, "{method} {path}: {v}");
        assert_eq!(v["message"], "only an owner can see the system");
    }
    let mut nobody = Browser::new(&format!("http://{}", web.http()));
    assert_eq!(nobody.api("GET", "/system", None).await.0, 401);
    assert_eq!(ana.api("GET", "/updates", None).await.0, 200);

    // No nodes and no ticket, for the owner too.
    for b in [&mut ana, &mut ben] {
        let (s, v) = b.api("GET", "/nodes", None).await;
        assert_eq!(s, 403, "{v}");
        assert!(v.get("ticket").is_none(), "{v}");
        assert!(v.get("nodes").is_none(), "{v}");
    }
    let dir = w.tmp.path().join("web");
    for req in [LocalRequest::Ticket, LocalRequest::Join("x".into())] {
        let r = call(&dir, req).await.unwrap();
        let LocalResponse::Error(e) = r else {
            panic!("no refusal")
        };
        assert!(e.contains("no computer can be paired"), "{e}");
    }

    // The gateway stops: that is a problem, in words.
    gateway.stop().await;
    let (s, v) = ana.api("GET", "/system", None).await;
    assert_eq!(s, 200, "{v}");
    let problems: Vec<&str> = v["problems"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(
        problems.contains(&"gateway does not answer."),
        "{problems:?}"
    );
    web.stop().await;
}

/// A company's servers run everyone's personal chats: nobody opts a node in
/// there, and Ben has an empty list of nodes.
#[tokio::test(flavor = "multi_thread")]
async fn the_gateway_of_a_company_runs_the_personal_chat_of_a_member() {
    let f = fake_entra::start().await;
    let w = World::new();
    let node = w
        .start("node", |c| {
            c.entra = Some(fake_entra::config(&f));
            c.sandbox = SandboxKind::Host;
            c.slots = 1;
        })
        .await;
    let _ana = signed_in(&f, &node, ("Ana", ANA_OID, ADMIN)).await;
    let mut ben = signed_in(&f, &node, ("Ben", BEN_OID, USERS)).await;
    let (_, me) = ben.api("GET", "/me", None).await;
    assert_eq!(me["person"]["space_nodes"], json!([]), "{me}");

    let key = json!({"name": "Mine", "kind": "anthropic", "models": ["m"], "default_model": "m",
                     "secret": "sk-test", "personal": true});
    let (s, own) = ben.api("POST", "/backends", Some(key)).await;
    assert_eq!(s, 200, "{own}");
    // No call leaves this machine: the model is at a closed local port.
    let local = json!({"kind": "openai_compatible", "base_url": "http://127.0.0.1:9"});
    let spaces = &node.app().spaces;
    spaces
        .patch::<Backend>(DEPLOYMENT, own["id"].as_str().unwrap(), local)
        .await
        .unwrap();

    let (s, v) = ben
        .api("POST", "/threads", Some(json!({"text": "hello"})))
        .await;
    assert_eq!(s, 200, "{v}");
    let space = me["person"]["space"].as_str().unwrap();
    let run = v["run"]["id"].as_str().unwrap();
    let end = Instant::now() + GUARD;
    // How the run ends is not of interest here: the node took it.
    loop {
        let r = spaces.get::<Run>(space, run).await.unwrap().unwrap();
        if r.state != RunState::Queued {
            break;
        }
        assert!(Instant::now() < end, "no node takes the run: {r:?}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    node.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_personal_deployment_keeps_its_nodes_and_its_ticket() {
    let w = World::new();
    let node = w.start("mini-1", |_| {}).await;
    let http = reqwest::Client::new();
    let api = format!("http://{}/api/v1", node.http());
    let (code, _) = node.app().new_claim(true).await.unwrap();
    let r = http
        .post(format!("{api}/claim"))
        .json(&json!({"code": code, "name": "Ana"}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let cookie = r.headers()["set-cookie"].to_str().unwrap().to_string();
    let cookie = cookie.split(';').next().unwrap();
    let get = |path: &str| {
        http.get(format!("{api}{path}"))
            .header("cookie", cookie)
            .send()
    };

    let r = get("/nodes").await.unwrap();
    assert_eq!(r.status(), 200);
    let v: Value = r.json().await.unwrap();
    assert_eq!(v["nodes"][0]["name"], "mini-1");
    assert!(v["ticket"].as_str().is_some_and(|t| !t.is_empty()), "{v}");
    let r = call(&w.tmp.path().join("mini-1"), LocalRequest::Ticket)
        .await
        .unwrap();
    assert!(matches!(r, LocalResponse::Ticket(_)));
    // Its owner has the Nodes page, not the system view.
    assert_eq!(get("/system").await.unwrap().status(), 404);
    node.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn each_feature_has_its_turn_and_only_one_node_does_what_is_for_the_deployment() {
    let node = World::new().start("node-ticks", |_| {}).await;
    let ticks = |scheduler| -> Vec<_> {
        let of = ether::ticks::of(node.app(), scheduler, Duration::from_secs(30));
        let mut v: Vec<_> = of.iter().map(|t| (t.name, t.every.as_secs())).collect();
        v.sort();
        v
    };
    let each = [
        ("PR loop", 30),
        ("helpers", 30),
        ("late messages", 30),
        ("quick chats", 30),
    ];
    assert_eq!(ticks(false), each);
    let mut all = each.to_vec();
    all.extend([("notifications", 2), ("schedules", 30), ("work items", 30)]);
    all.sort();
    assert_eq!(ticks(true), all);
    // A PR event starts a turn of the PR loop.
    let of = ether::ticks::of(node.app(), true, Duration::from_secs(30));
    let woken: Vec<_> = of.iter().filter(|t| t.wake.is_some()).collect();
    let names: Vec<_> = woken.iter().map(|t| t.name).collect();
    assert_eq!(names, ["PR loop", "notifications"]);
    let wake = woken[0].wake.as_ref().unwrap();
    assert!(std::sync::Arc::ptr_eq(wake, &node.app().wake_prs));
    node.stop().await;
}
