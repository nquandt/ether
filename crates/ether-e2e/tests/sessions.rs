//! The end of a session where more than one node has a part in it: a request
//! that another node sends on, an Ether with no leader, and a stream that stays
//! open. What the check does on one node is in the tests of `ether-people` and
//! in `crates/ether/tests/gate.rs`.
//!
//! Local only: direct addresses, a folder referee in a temp folder, a manual
//! wall clock for certificates, no run slots, and a clock of the node that
//! only the test moves where a time counts.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use data_encoding::BASE64;
use ether::Node;
use ether_config::config::{NetworkKind, NodeConfig};
use ether_core::checkpoint::CheckpointKey;
use ether_core::people::SESSION_COOKIE;
use ether_data::model::DEPLOYMENT;
use ether_data::types::Session;
use ether_data::util::sha256_hex;
use ether_mesh::{Mesh, MeshConfig, Network, node_id};
use ether_sign_in::entra_sign_in::GRACE_MS;
use ether_trust::{CertBody, ManualWall, Membership, OwnerKey, Spaces, TrustRoot};
use futures_util::StreamExt;
use serde_json::{Value, json};
use tempfile::TempDir;

use crate::fake_entra::{self, Browser, USERS};

const T0: u64 = 1_800_000_000;
const HOUR: u64 = 3600 * 1000;
const DAY: u64 = 24 * HOUR;
/// Turns a hang into a failure. No wait comes near it.
const GUARD: Duration = Duration::from_secs(60);

// ---- The nodes and the requests ----

struct World {
    tmp: TempDir,
    owner: OwnerKey,
}

impl World {
    fn new() -> Self {
        World {
            tmp: TempDir::new().unwrap(),
            owner: OwnerKey::generate(),
        }
    }

    fn member(&self, dir: &std::path::Path, name: &str, spaces: Spaces) -> Membership {
        let id = node_id(dir).unwrap().to_string();
        let body = CertBody::new("dep-1", &id, name, spaces, T0);
        Membership {
            trust: TrustRoot {
                deployment: "dep-1".into(),
                owners: vec![self.owner.id()],
            },
            cert: self.owner.certify(&body),
        }
    }

    async fn start(&self, name: &str) -> Node {
        self.start_with(name, Spaces::All, |_| {}).await
    }

    async fn start_with(
        &self,
        name: &str,
        spaces: Spaces,
        set: impl FnOnce(&mut NodeConfig),
    ) -> Node {
        let dir = self.tmp.path().join(name);
        let member = self.member(&dir, name, spaces);
        let mut cfg = NodeConfig::new(
            self.tmp.path().join("referee"),
            vec!["default".into()],
            NetworkKind::Direct,
        );
        cfg.http = "127.0.0.1:0".into();
        cfg.slots = 0;
        cfg.scheduler = false;
        // A write waits for nothing but its own ship.
        cfg.ship_group_ms = 1;
        set(&mut cfg);
        Node::start(&dir, &cfg, Some(member), ManualWall::new(T0))
            .await
            .expect("node starts")
    }

    /// A member of the deployment that is only the caller of `to`: it takes
    /// no lease and serves nothing.
    async fn caller(&self, name: &str, to: &Node) -> Mesh {
        self.caller_with(name, Spaces::All, to).await
    }

    async fn caller_with(&self, name: &str, spaces: Spaces, to: &Node) -> Mesh {
        let dir = self.tmp.path().join(name);
        let member = self.member(&dir, name, spaces);
        let cfg = MeshConfig {
            data_dir: dir,
            network: Network::Direct,
        };
        let mesh = Mesh::start(cfg, Some(member), ManualWall::new(T0))
            .await
            .unwrap();
        mesh.join(&to.mesh().ticket()).await.unwrap();
        mesh
    }
}

#[derive(Debug)]
struct Answer {
    status: u16,
    /// The leader gave it, whole.
    forwarded: bool,
    retry_after: Option<String>,
    set_cookie: Vec<String>,
    /// Where it sends the browser.
    location: Option<String>,
    text: String,
}

impl Answer {
    fn json(&self) -> Value {
        serde_json::from_str(&self.text).unwrap_or(Value::Null)
    }
}

/// One request, with exactly these headers.
struct Ask<'a> {
    http: &'a reqwest::Client,
    base: String,
}

impl Ask<'_> {
    async fn send(
        &self,
        method: &str,
        path: &str,
        headers: &[(&str, &str)],
        body: impl Into<reqwest::Body>,
    ) -> Answer {
        let url = format!("{}/api/v1{path}", self.base);
        let mut req = self.http.request(method.parse().unwrap(), url).body(body);
        for (n, v) in headers {
            req = req.header(*n, *v);
        }
        let r = req
            .send()
            .await
            .unwrap_or_else(|e| panic!("{method} {path}: {e}"));
        let one = |n: &str| r.headers().get(n).map(|v| v.to_str().unwrap().to_string());
        Answer {
            status: r.status().as_u16(),
            forwarded: one("ether-forwarded").is_some(),
            retry_after: one("retry-after"),
            set_cookie: r
                .headers()
                .get_all("set-cookie")
                .iter()
                .map(|v| v.to_str().unwrap().to_string())
                .collect(),
            location: one("location"),
            text: r.text().await.unwrap(),
        }
    }
}

/// `method path` with the session `token` and no body.
async fn signed(ask: &Ask<'_>, method: &str, path: &str, token: &str) -> Answer {
    ask.send(method, path, &[("cookie", &cookie(token))], "")
        .await
}

fn http() -> reqwest::Client {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap()
}

fn at<'a>(http: &'a reqwest::Client, node: &Node) -> Ask<'a> {
    Ask {
        http,
        base: format!("http://{}", node.http()),
    }
}

fn cookie(token: &str) -> String {
    format!("{SESSION_COOKIE}={token}")
}

const JSON: (&str, &str) = ("content-type", "application/json");

/// A person who signs in with a code: their token and their ID.
async fn claim(ask: &Ask<'_>, code: &str, name: &str) -> (String, String) {
    let body = json!({"code": code, "name": name}).to_string();
    let r = ask.send("POST", "/claim", &[JSON], body).await;
    assert_eq!(r.status, 200, "{r:?}");
    let token = r.set_cookie[0].split(['=', ';']).nth(1).unwrap().into();
    (token, r.json()["id"].as_str().unwrap().into())
}

/// The first owner.
async fn owner(ask: &Ask<'_>, node: &Node, name: &str) -> (String, String) {
    let (code, _) = node.app().new_claim(true).await.unwrap();
    claim(ask, &code, name).await
}

/// A member, with an invite of the owner.
async fn member(ask: &Ask<'_>, owner: &str, name: &str) -> (String, String) {
    let r = signed(ask, "POST", "/invites", owner).await;
    claim(ask, r.json()["code"].as_str().unwrap(), name).await
}

/// Puts a session into the store, as a sign-in at `used` makes it.
async fn session(node: &Node, token: &str, person: &str, used: u64) {
    let s = Session {
        id: sha256_hex(token),
        person: person.into(),
        created: used,
        expires: used + 30 * DAY,
        last_used: used,
        label: String::new(),
        name: None,
        push: None,
    };
    node.app().spaces.put(DEPLOYMENT, &s).await.unwrap();
}

/// `last_used` and `expires` of the session, if it is in the store.
async fn stored(node: &Node, token: &str) -> Option<(u64, u64)> {
    let spaces = &node.app().spaces;
    let s = spaces.get::<Session>(DEPLOYMENT, &sha256_hex(token)).await;
    s.unwrap().map(|s| (s.last_used, s.expires))
}

/// A clock of the node that stands until the test moves it.
fn clock(nodes: &[&Node]) -> Arc<AtomicU64> {
    let now = Arc::new(AtomicU64::new(ether_data::util::now_ms()));
    for n in nodes {
        let now = now.clone();
        n.app().set_clock(move || now.load(Ordering::SeqCst));
    }
    now
}

/// A whole request as a follower sends it, straight on the mesh. The answer
/// is its head and its body.
async fn forward(from: &Mesh, to: &Node, env: Value) -> (Value, Value) {
    let raw = serde_json::to_vec(&env).unwrap();
    let (head, body) = from.http_call(to.mesh().id(), raw, false).await.unwrap();
    let body: Vec<u8> = body.map(|c| c.unwrap()).collect::<Vec<_>>().await.concat();
    (
        serde_json::from_slice(&head).unwrap(),
        serde_json::from_slice(&body).unwrap_or(Value::Null),
    )
}

/// `GET /me` for the leader of the deployment space.
fn get_me(proof: Value, headers: Value) -> Value {
    let mut env = json!({"space": DEPLOYMENT, "method": "GET", "uri": "/me",
        "headers": headers, "body": []});
    if !proof.is_null() {
        env["proof"] = proof;
    }
    env
}

/// The status of `GET /me` with the token as the proof.
async fn by_proof(from: &Mesh, to: &Node, token: &str) -> u64 {
    let (head, _) = forward(from, to, get_me(json!(token), json!([]))).await;
    assert_eq!(head["moved"], false, "{head}");
    head["status"].as_u64().unwrap()
}

async fn by_cookie(ask: &Ask<'_>, token: &str) -> u64 {
    signed(ask, "GET", "/me", token).await.status.into()
}

// ---- A company: the groups ----

const DOWN: (u16, &str, &str) = (503, "temporarily_unavailable", "AADSTS90033: try later");

fn oid(name: &str) -> String {
    format!("oid-{name}")
}

async fn entra_sign_in(
    f: &fake_entra::F,
    node: &Node,
    name: &str,
    group: &str,
) -> (String, String) {
    fake_entra::next_person(f, &format!("sub-{name}"), name, &oid(name), group);
    let mut b = Browser::new(&format!("http://{}", node.http()));
    b.sign_in().await.unwrap();
    let (_, me) = b.api("GET", "/me", None).await;
    let id = me["person"]["id"].as_str().unwrap().into();
    (b.session().unwrap(), id)
}

fn groups(f: &fake_entra::F, name: &str, groups: &[&str]) {
    let mut f = f.lock().unwrap();
    f.directory.get_mut(&oid(name)).unwrap().2 = groups.iter().map(|g| (*g).into()).collect();
}

/// How often the fake renewed an ID token, and how often it was down.
fn asked(f: &fake_entra::F) -> (u32, u32) {
    let f = f.lock().unwrap();
    assert_eq!(f.log.errors, Vec::<String>::new());
    (f.renewed, f.refresh_errors)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_proof_renews_only_with_a_group() {
    let f = fake_entra::start().await;
    let w = World::new();
    let company = |c: &mut NodeConfig| c.entra = Some(fake_entra::config(&f));
    let leader = w.start_with("gate-groups-leader", Spaces::All, company);
    let leader = leader.await;
    let (kim, _) = entra_sign_in(&f, &leader, "gate-kim", USERS).await;
    // In a company a node joins by its record only: a real follower.
    let follower = w.start_with("gate-groups-follower", Spaces::All, company);
    let follower = follower.await;
    let http = http();
    let r = signed(&at(&http, &follower), "GET", "/me", &kim).await;
    assert!(r.forwarded, "{r:?}");
    let now = clock(&[&leader, &follower]);
    let pass = |ms: u64| now.fetch_add(ms, Ordering::SeqCst) + ms;
    let get = async |token: &str| by_proof(follower.mesh(), &leader, token).await;

    // In the group.
    let t = pass(DAY);
    assert_eq!(get(&kim).await, 200);
    assert_eq!(stored(&leader, &kim).await, Some((t, t + 30 * DAY)));
    assert_eq!(asked(&f), (1, 0));

    // Entra is down: the session goes on, does not renew, and asks again
    // after 15 minutes.
    f.lock().unwrap().refresh_error = Some(DOWN);
    let ends = t + 30 * DAY;
    let t = pass(DAY);
    assert_eq!(get(&kim).await, 200);
    let quarter = 15 * 60 * 1000;
    let later = Some((t - DAY + quarter, ends));
    assert_eq!(stored(&leader, &kim).await, later);
    assert_eq!(asked(&f), (1, 1));
    pass(quarter - 1);
    assert_eq!(get(&kim).await, 200);
    assert_eq!(asked(&f), (1, 1));
    pass(1);
    assert_eq!(get(&kim).await, 200);
    assert_eq!(asked(&f), (1, 2));

    // Down for longer than the last answer counts.
    pass(GRACE_MS);
    assert_eq!(get(&kim).await, 401);
    assert_eq!(stored(&leader, &kim).await, None);

    // In no group any more.
    f.lock().unwrap().refresh_error = None;
    let (kim, _) = entra_sign_in(&f, &leader, "gate-kim", USERS).await;
    groups(&f, "gate-kim", &[]);
    pass(DAY);
    assert_eq!(get(&kim).await, 401);
    assert_eq!(stored(&leader, &kim).await, None);
    assert_eq!(asked(&f).0, 2);
    follower.stop().await;
    leader.stop().await;
}

// ---- No leader ----

/// A 401 signs a person out in the web app, so an Ether that cannot look the
/// session up says 503.
#[tokio::test(flavor = "multi_thread")]
async fn with_no_leader_nobody_is_signed_out() {
    let w = World::new();
    let http = http();
    let keyed = |c: &mut NodeConfig| {
        c.make_checkpoint_key = false;
        c.checkpoint_key = Some(CheckpointKey::try_from(BASE64.encode(&[9; 32])).unwrap());
    };
    let leader = w.start_with("gate-gone", Spaces::All, keyed).await;
    let (sam, _) = owner(&at(&http, &leader), &leader, "Sam").await;
    leader.stop().await;
    // The node that is left has no key of the store, so it leads nothing.
    let bare = |c: &mut NodeConfig| c.make_checkpoint_key = false;
    let node = w.start_with("gate-left", Spaces::All, bare).await;
    let ask = at(&http, &node);
    for (method, path) in [
        ("GET", "/me"),
        ("GET", "/me/devices"),
        ("POST", "/sign-out"),
    ] {
        let r = signed(&ask, method, path, &sam).await;
        assert_eq!(r.status, 503, "{path}: {r:?}");
        assert_eq!(r.json()["code"], "unavailable", "{path}: {r:?}");
        assert_eq!(r.retry_after.as_deref(), Some("2"), "{path}");
        assert_eq!(r.set_cookie, Vec::<String>::new(), "{path}");
    }
    // A forwarded request that is for this node, whoever leads.
    let peer = w.caller("gate-no-leader-peer", &node).await;
    let mut env = get_me(json!(sam), json!([]));
    env["uri"] = json!("/speech");
    let (head, body) = forward(&peer, &node, env).await;
    assert_eq!(head["status"], 503, "{head}");
    assert_eq!(body["code"], "unavailable", "{body}");
    let headers = head["headers"].as_array().unwrap();
    assert!(headers.contains(&json!(["retry-after", "2"])), "{head}");
    peer.shutdown().await;
    node.stop().await;
    // The session is as it was, also after the sign-out that got a 503.
    let leader = w.start_with("gate-gone", Spaces::All, keyed).await;
    assert_eq!(by_cookie(&at(&http, &leader), &sam).await, 200);
    leader.stop().await;
}

// ---- The streams that stay open ----

/// The two streams of a person's computer: the orders for a terminal, and the
/// starts for a computer. Both are open when this returns.
async fn streams(ask: &Ask<'_>, token: &str, who: &str) -> Vec<reqwest::Response> {
    let me = signed(ask, "GET", "/me", token).await.json();
    let space = me["person"]["space"].as_str().unwrap().to_string();
    let c = cookie(token);
    let head = [("cookie", c.as_str()), JSON];
    let model = json!({"name": "Own", "kind": "openai", "personal": true, "secret": "k-1",
        "models": ["small"], "default_model": "small"});
    let r = ask.send("POST", "/backends", &head, model.to_string());
    assert_eq!(r.await.status, 200);
    let start = json!({"key": format!("gate-{who}"), "text": "Hello", "computer": "studio",
        "folder": "/work/shop", "control": true});
    let local = format!("/s/{space}/local");
    let r = ask.send("POST", &local, &head, start.to_string()).await;
    assert_eq!(r.status, 200, "{r:?}");
    let v = r.json();
    let (thread, conn) = (v["thread"].as_str().unwrap(), &v["conn"]);
    let here = json!({"name": "STUDIO", "folders": ["/work/shop"]}).to_string();
    let mut open = Vec::new();
    for (method, path, body) in [
        ("GET", format!("{local}/{thread}/orders/{conn}"), ""),
        (
            "POST",
            format!("/s/{space}/computers/gate-{who}/orders"),
            here.as_str(),
        ),
    ] {
        let url = format!("{}/api/v1{path}", ask.base);
        let req = ask.http.request(method.parse().unwrap(), url);
        let req = req.header("cookie", &c).header(JSON.0, JSON.1);
        let mut r = req.body(body.to_string()).send().await.unwrap();
        assert_eq!(r.status().as_u16(), 200, "{path}");
        assert_eq!(r.chunk().await.unwrap().unwrap(), "\n", "{path}");
        open.push(r);
    }
    open
}

/// Reads all the streams to their end.
async fn end(streams: Vec<reqwest::Response>) {
    let read = streams.into_iter().map(|r| async {
        let path = r.url().path().to_string();
        let end = tokio::time::timeout(GUARD, r.bytes()).await;
        end.is_err().then_some(path)
    });
    let left = futures_util::future::join_all(read).await;
    let left: Vec<_> = left.into_iter().flatten().collect();
    assert!(left.is_empty(), "these stay open: {left:#?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_open_stream_ends_with_the_session() {
    let w = World::new();
    let leader = w.start("gate-streams-leader").await;
    let http = http();
    let direct = at(&http, &leader);
    let (sam, sam_id) = owner(&direct, &leader, "Sam").await;
    let (kim, kim_id) = member(&direct, &sam, "Kim").await;
    let node = &leader.app().node_id;
    let path = format!("/me/space-nodes/{node}");
    let r = signed(&direct, "PUT", &path, &kim).await;
    assert_eq!(r.status, 200, "{r:?}");
    leader.sync_people().await.unwrap();
    let follower = w.start("gate-streams-follower").await;
    follower.sync_people().await.unwrap();
    let through = at(&http, &follower);
    for t in ["gate-stream-1", "gate-stream-2"] {
        session(&leader, t, &sam_id, leader.app().now()).await;
    }

    // A sign-out, on this node and through another one. The person's other
    // device stays signed in.
    let one = streams(&direct, "gate-stream-1", "one").await;
    let two = streams(&through, "gate-stream-2", "two").await;
    let r = signed(&direct, "POST", "/sign-out", "gate-stream-1").await;
    assert_eq!(r.status, 204);
    end(one).await;
    let device = format!("/me/devices/{}", sha256_hex("gate-stream-2"));
    let r = signed(&direct, "DELETE", &device, &sam).await;
    assert_eq!(r.status, 204);
    end(two).await;
    assert_eq!(by_cookie(&direct, &sam).await, 200);

    // An owner removes the person.
    let mut all = streams(&direct, &kim, "three").await;
    all.extend(streams(&through, &kim, "four").await);
    let path = format!("/people/{kim_id}/access");
    let r = signed(&direct, "DELETE", &path, &sam).await;
    assert_eq!(r.status, 200, "{r:?}");
    end(all).await;
    follower.stop().await;
    leader.stop().await;
}

/// A step that one session started does not go on in the next session of the
/// same person: the owner signs in again with a code, as a browser with an old
/// link of GitHub does.
#[tokio::test(flavor = "multi_thread")]
async fn a_new_sign_in_does_not_take_over_a_step_of_the_old_session() {
    let w = World::new();
    // A GitHub that knows no code.
    let hub = ether_testkit::serve(axum::Router::new()).await;
    let node = w
        .start_with("sessions-step", Spaces::All, |cfg| {
            cfg.git_hosts.github_api = Some(hub);
        })
        .await;
    let http = http();
    let ask = at(&http, &node);
    let (old, ana) = owner(&ask, &node, "Ana").await;
    let headers = [("cookie", &*cookie(&old)), JSON];
    let r = ask.send("POST", "/git/github-app", &headers, "{}").await;
    assert_eq!(r.status, 200, "{r:?}");
    let form = r.json();
    let (_, state) = form["action"]
        .as_str()
        .unwrap()
        .split_once("state=")
        .unwrap();
    let path = format!("/git/github-app/created?code=code-1&state={state}");

    let (new, again) = owner(&ask, &node, "").await;
    assert_eq!(again, ana, "the same person");
    assert_ne!(new, old);
    for (token, note) in [(&new, "other_session"), (&old, "github")] {
        let r = signed(&ask, "GET", &path, token).await;
        assert_eq!(r.status, 303, "{r:?}");
        let to = r.location.unwrap();
        assert!(to.ends_with(&format!("?github_app={note}")), "{to}");
    }
    node.stop().await;
}
