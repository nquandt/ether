//! Who may ask the API: what the check of the signed-in person does, as a
//! client and as another node see it. These tests hold the present behavior,
//! also where it is not nice, so that a move of the check changes nothing.
//!
//! Local only: direct addresses, a folder referee in a temp folder, a manual
//! wall clock for certificates, no run slots, and a clock of the node that
//! only the test moves where a time counts.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use data_encoding::BASE64;
use ether::Node;
use ether_config::checkpoint::CheckpointKey;
use ether_config::config::{NetworkKind, NodeConfig, Roles};
use ether_core::people::SESSION_COOKIE;
use ether_data::model::DEPLOYMENT;
use ether_data::types::{Person, Session};
use ether_data::util::sha256_hex;
use ether_mesh::{Mesh, MeshConfig, Network, node_id};
use ether_sign_in::entra_sign_in::GRACE_MS;
use ether_trust::{CertBody, ManualWall, Membership, OwnerKey, Spaces, TrustRoot};
use futures_util::StreamExt;
use serde_json::{Value, json};
use tempfile::TempDir;

use crate::fake_entra::{self, ADMIN, Browser, Hold, USERS};

const T0: u64 = 1_800_000_000;
const HOUR: u64 = 3600 * 1000;
const DAY: u64 = 24 * HOUR;
/// Turns a hang into a failure. No wait comes near it.
const GUARD: Duration = Duration::from_secs(60);
const SIGN_IN_FIRST: &str = r#"{"code":"unauthorized","message":"sign in first"}"#;
const OTHER_SITE: &str = r#"{"code":"forbidden","message":"this request comes from another site"}"#;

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
    /// The `Content-Type`, or nothing.
    kind: String,
    retry_after: Option<String>,
    set_cookie: Vec<String>,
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
            kind: one("content-type").unwrap_or_default(),
            retry_after: one("retry-after"),
            set_cookie: r
                .headers()
                .get_all("set-cookie")
                .iter()
                .map(|v| v.to_str().unwrap().to_string())
                .collect(),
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

// ---- All operations ----

struct Op {
    method: String,
    /// As in the document.
    path: String,
    /// With a neutral value for each parameter.
    uri: String,
}

impl Op {
    fn name(&self) -> String {
        format!("{} {}", self.method, self.path)
    }

    /// A follower sends it to the leader.
    fn goes(&self) -> bool {
        let path = self.uri.split('?').next().unwrap();
        ether::forward::target(&self.method.parse().unwrap(), path).is_some()
    }
}

/// Each operation of the document of the API.
fn operations() -> Vec<Op> {
    let doc: Value = serde_json::from_str(&ether::api::openapi_json()).unwrap();
    let mut out = Vec::new();
    for (path, item) in doc["paths"].as_object().unwrap() {
        for (method, op) in item.as_object().unwrap() {
            if !["get", "post", "put", "patch", "delete"].contains(&method.as_str()) {
                continue;
            }
            let seg = path.split('/').map(|s| match s {
                // The team space, which has a leader.
                "{space}" => "default",
                s if s.starts_with('{') => "1",
                s => s,
            });
            let mut uri = seg.collect::<Vec<_>>().join("/");
            let params = op["parameters"].as_array().into_iter().flatten();
            let need = params.filter(|p| p["in"] == "query" && p["required"] == true);
            for (i, p) in need.enumerate() {
                let sep = if i == 0 { '?' } else { '&' };
                uri += &format!("{sep}{}=1", p["name"].as_str().unwrap());
            }
            out.push(Op {
                method: method.to_uppercase(),
                path: path.clone(),
                uri,
            });
        }
    }
    assert!(out.len() > 150, "{} operations", out.len());
    out
}

/// The operations that answer with no session, and how: with no body, and
/// with a body that is not JSON. All others give 401. A new line here opens
/// an operation to everyone.
const OPEN: &[(&str, u16, u16)] = &[
    ("GET /version", 200, 200),
    ("GET /setup", 200, 200),
    ("POST /claim", 415, 400),
    ("POST /claim/check", 415, 400),
    ("POST /sign-out", 204, 204),
    ("POST /pair", 200, 200),
    ("DELETE /pair", 204, 204),
    ("POST /pair/status", 200, 200),
    ("GET /oidc", 200, 200),
    ("GET /oidc/start", 303, 303),
    ("GET /oidc/callback", 303, 303),
    ("GET /reach", 400, 400),
    // The way back from GitHub: to the web app, with a note.
    ("GET /git/github-app/created", 303, 303),
    ("GET /git/github-app/installed", 303, 303),
    // These read the body before the session: 401 comes with a good body.
    ("PUT /me/push", 415, 400),
    ("PATCH /me/push", 415, 400),
];

/// Asks each operation with no session. Each one gives 401, but for the
/// written exceptions, and each exception is still one.
async fn no_session_no_answer(ask: &Ask<'_>, follower: bool) {
    let mut open: BTreeMap<&str, (u16, u16)> =
        OPEN.iter().map(|(n, a, b)| (*n, (*a, *b))).collect();
    let mut wrong = Vec::new();
    for op in operations() {
        let name = op.name();
        let want = open.remove(name.as_str());
        let bare = ask.send(&op.method, &op.uri, &[], "").await;
        let bad = ask.send(&op.method, &op.uri, &[JSON], "not json").await;
        for (r, want) in [(bare, want.map(|w| w.0)), (bad, want.map(|w| w.1))] {
            let ok = match want {
                Some(status) => r.status == status,
                None => r.status == 401 && r.text == SIGN_IN_FIRST,
            };
            if !ok || r.forwarded != (follower && op.goes()) {
                wrong.push(format!("{name}, want {want:?}: {r:?}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
    assert!(open.is_empty(), "no such operation: {:?}", open.keys());

    // With a good body the exceptions for `/me/push` give 401 too.
    let on = json!({"endpoint": "https://push.example.com/1", "p256dh": "k", "auth": "a",
        "origin": "https://ether.example.com"});
    for (method, body) in [("PUT", on), ("PATCH", json!({"finished": true}))] {
        let r = ask
            .send(method, "/me/push", &[JSON], body.to_string())
            .await;
        assert_eq!((r.status, r.text.as_str()), (401, SIGN_IN_FIRST));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn each_operation_needs_a_session_but_for_the_written_ones() {
    let w = World::new();
    let node = w.start("gate-all").await;
    let http = http();
    let ask = at(&http, &node);
    owner(&ask, &node, "Sam").await;
    no_session_no_answer(&ask, false).await;
    node.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn each_operation_needs_a_session_through_a_follower() {
    let w = World::new();
    let leader = w.start("gate-all-leader").await;
    let http = http();
    let ask = at(&http, &leader);
    let (sam, _) = owner(&ask, &leader, "Sam").await;
    let follower = w.start("gate-all-follower").await;
    let ask = at(&http, &follower);
    let r = signed(&ask, "GET", "/me", &sam).await;
    assert_eq!((r.status, r.forwarded), (200, true), "{r:?}");
    no_session_no_answer(&ask, true).await;
    follower.stop().await;
    leader.stop().await;
}

/// The refusal comes before the session: with none it is 403 too, not 401.
#[tokio::test(flavor = "multi_thread")]
async fn no_operation_changes_a_thing_for_a_page_of_another_site() {
    let w = World::new();
    let node = w.start("gate-site").await;
    let http = http();
    let ask = at(&http, &node);
    let (sam, _) = owner(&ask, &node, "Sam").await;
    let sam = cookie(&sam);
    let mut wrong = Vec::new();
    for op in operations().iter().filter(|o| o.method != "GET") {
        for site in ["cross-site", "same-site"] {
            for who in [Some(("cookie", sam.as_str())), None] {
                let mut h = vec![("sec-fetch-site", site)];
                h.extend(who);
                let r = ask.send(&op.method, &op.uri, &h, "").await;
                if (r.status, r.text.as_str()) != (403, OTHER_SITE) {
                    wrong.push(format!("{} {site}: {r:?}", op.name()));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
    // Not signed out either.
    let r = ask.send("GET", "/me", &[("cookie", &sam)], "").await;
    assert_eq!(r.status, 200, "{r:?}");
    node.stop().await;
}

// ---- The proof of a forwarded request ----

#[tokio::test(flavor = "multi_thread")]
async fn a_proof_counts_as_the_cookie_does() {
    let w = World::new();
    let node = w.start("gate-proof").await;
    let http = http();
    let ask = at(&http, &node);
    let (sam, sam_id) = owner(&ask, &node, "Sam").await;
    let (kim, kim_id) = member(&ask, &sam, "Kim").await;
    let peer = w.caller("gate-proof-peer", &node).await;

    // No proof at all: nothing runs here.
    let (head, _) = forward(&peer, &node, get_me(Value::Null, json!([]))).await;
    assert_eq!(
        (&head["moved"], &head["status"]),
        (&json!(true), &json!(503))
    );

    let old = node.app().now() - 30 * DAY;
    session(&node, "gate-old", &sam_id, old).await;
    let now = node.app().now();
    session(&node, "gate-left", &sam_id, now).await;
    let r = signed(&ask, "POST", "/sign-out", "gate-left").await;
    assert_eq!(r.status, 204);
    assert_eq!(by_proof(&peer, &node, &kim).await, 200);
    let path = format!("/people/{kim_id}/access");
    let r = signed(&ask, "DELETE", &path, &sam).await;
    assert_eq!(r.status, 200, "{r:?}");
    // One that the removal did not reach.
    session(&node, "gate-removed", &kim_id, now).await;

    let bad = [
        ("empty", ""),
        ("unknown", "nobody"),
        ("expired", "gate-old"),
        ("signed out", "gate-left"),
        ("ended by the removal", &kim),
        ("of a removed person", "gate-removed"),
        ("the ID of a session", &sha256_hex(&sam)),
    ];
    for (what, proof) in bad {
        let (head, body) = forward(&peer, &node, get_me(json!(proof), json!([]))).await;
        assert_eq!(head["moved"], false, "{what}: {head}");
        assert_eq!(head["status"], 401, "{what}: {head}");
        assert_eq!(body.to_string(), SIGN_IN_FIRST, "{what}");
        assert_eq!(by_cookie(&ask, proof).await, 401, "{what}");
        // The headers do not count, whatever is in them.
        for name in ["cookie", "Cookie", "authorization", "proof"] {
            for value in [cookie(&sam), format!("Bearer {sam}"), sam.clone()] {
                let env = get_me(json!(proof), json!([[name, value]]));
                let (head, _) = forward(&peer, &node, env).await;
                assert_eq!(head["status"], 401, "{what}, {name}: {head}");
            }
        }
    }
    let (head, body) = forward(&peer, &node, get_me(json!(sam), json!([]))).await;
    assert_eq!(head["status"], 200, "{head}");
    assert_eq!(body["person"]["id"], json!(sam_id));
    peer.shutdown().await;
    node.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_forwarded_request_runs_only_for_the_space_that_it_names() {
    let w = World::new();
    let node = w.start("gate-space").await;
    let http = http();
    let (sam, _) = owner(&at(&http, &node), &node, "Sam").await;
    for space in [DEPLOYMENT, "default"] {
        assert!(node.app().spaces.leads(space), "{space}");
    }
    let all = w.caller("gate-space-all", &node).await;
    let only = Spaces::Only(vec!["other".into()]);
    let some = w.caller_with("gate-space-some", only, &node).await;

    let files = "/s/default/threads/none/files";
    let table = [
        // As a node sends them.
        (&all, "default", files, false),
        (
            &all,
            "default",
            "/s/default/threads/none/files?a=/me",
            false,
        ),
        (&all, DEPLOYMENT, "/me", false),
        (&some, DEPLOYMENT, "/me", false),
        (&some, DEPLOYMENT, "/me?a=1", false),
        (&some, DEPLOYMENT, "/speech", false),
        (&some, DEPLOYMENT, "/speech/dictations/none?a=1", false),
        (&some, DEPLOYMENT, "/typing", false),
        // Another space, or none.
        (&all, DEPLOYMENT, files, true),
        (&all, "default", "/me", true),
        (&some, DEPLOYMENT, files, true),
        (&some, DEPLOYMENT, "/s/default/local", true),
        (&some, DEPLOYMENT, "/me/devices", true),
        (&some, DEPLOYMENT, "/version", true),
    ];
    let mut wrong = Vec::new();
    for (from, space, uri, moved) in table {
        let mut env = get_me(json!(sam), json!([]));
        env["space"] = json!(space);
        env["uri"] = json!(uri);
        let (head, _) = forward(from, &node, env).await;
        if head["moved"] != moved {
            wrong.push(format!("{} {space} {uri}: {head}", from.name()));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
    all.shutdown().await;
    some.shutdown().await;
    node.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn no_header_of_a_client_names_another_person() {
    let w = World::new();
    let node = w.start("gate-headers").await;
    let http = http();
    let ask = at(&http, &node);
    let (sam, _) = owner(&ask, &node, "Sam").await;
    let (kim, kim_id) = member(&ask, &sam, "Kim").await;
    let (cookie, bearer) = (cookie(&kim), format!("Bearer {sam}"));
    let more = [
        ("proof", sam.as_str()),
        ("x-forwarded-for", &sam),
        ("ether-forwarded", "1"),
        ("authorization", &bearer),
    ];
    let mut h = vec![("cookie", cookie.as_str())];
    h.extend(more);
    let r = ask.send("GET", "/me", &h, "").await;
    assert_eq!(r.status, 200, "{r:?}");
    assert_eq!(r.json()["person"]["id"], json!(kim_id));
    assert!(!r.forwarded);
    // And they are no session by themselves.
    let r = ask.send("GET", "/me", &more, "").await;
    assert_eq!((r.status, r.text.as_str()), (401, SIGN_IN_FIRST));
    node.stop().await;
}

// ---- The times ----

#[tokio::test(flavor = "multi_thread")]
async fn a_session_ends_and_renews_at_the_exact_time() {
    let w = World::new();
    let node = w.start("gate-times").await;
    let http = http();
    let ask = at(&http, &node);
    let (_, sam) = owner(&ask, &node, "Sam").await;
    let peer = w.caller("gate-times-peer", &node).await;
    let now = clock(&[&node]);

    for proof in [false, true] {
        let get = async |token: &str| match proof {
            true => by_proof(&peer, &node, token).await,
            false => by_cookie(&ask, token).await,
        };
        let name = |what: &str| format!("gate-{what}-{proof}");
        let t = now.load(Ordering::SeqCst);
        let day = name("day");
        session(&node, &day, &sam, t).await;
        now.store(t + DAY - 1, Ordering::SeqCst);
        assert_eq!(get(&day).await, 200);
        assert_eq!(stored(&node, &day).await, Some((t, t + 30 * DAY)));
        now.store(t + DAY, Ordering::SeqCst);
        assert_eq!(get(&day).await, 200);
        let renewed = Some((t + DAY, t + 31 * DAY));
        assert_eq!(stored(&node, &day).await, renewed);

        let (last, over) = (name("last"), name("over"));
        session(&node, &last, &sam, t).await;
        session(&node, &over, &sam, t).await;
        now.store(t + 30 * DAY - 1, Ordering::SeqCst);
        assert_eq!(get(&last).await, 200);
        let renewed = Some((t + 30 * DAY - 1, t + 60 * DAY - 1));
        assert_eq!(stored(&node, &last).await, renewed);
        now.store(t + 30 * DAY, Ordering::SeqCst);
        assert_eq!(get(&over).await, 401);
        assert_eq!(stored(&node, &over).await, Some((t, t + 30 * DAY)));
    }
    peer.shutdown().await;
    node.stop().await;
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

/// The person signs out, or an owner removes them, while Entra is asked
/// about them. Whatever it says then, the request and the session are over.
#[tokio::test(flavor = "multi_thread")]
async fn a_session_that_ends_while_the_groups_are_read_stays_ended() {
    let f = fake_entra::start().await;
    let w = World::new();
    let node = w
        .start_with("gate-race", Spaces::All, |c| {
            c.entra = Some(fake_entra::config(&f));
        })
        .await;
    let http = http();
    let ask = at(&http, &node);
    let now = clock(&[&node]);
    for (name, removed, outage) in [
        ("gate-out-in", false, false),
        ("gate-out-down", false, true),
        ("gate-gone-in", true, false),
        ("gate-gone-down", true, true),
    ] {
        let (token, id) = entra_sign_in(&f, &node, name, USERS).await;
        now.fetch_add(DAY, Ordering::SeqCst);
        // The owner's session is new, so it asks Entra nothing.
        let (boss, _) = entra_sign_in(&f, &node, "gate-boss", ADMIN).await;
        let hold = Hold::new();
        {
            let mut f = f.lock().unwrap();
            f.hold = Some(hold.clone());
            f.refresh_error = outage.then_some(DOWN);
        }
        let end = async {
            let came = tokio::time::timeout(GUARD, hold.came.acquire()).await;
            came.expect("the gate asks Entra").unwrap().forget();
            if !removed {
                let r = signed(&ask, "POST", "/sign-out", &token).await;
                assert_eq!(r.status, 204, "{name}: {r:?}");
                hold.go.add_permits(1);
                return;
            }
            // The removal waits for the same check with its last part. Its
            // first write says that the person is removed.
            let path = format!("/people/{id}/access");
            let marked = async {
                let spaces = &node.app().spaces;
                let mut changes = spaces.subscribe();
                while !spaces
                    .get::<Person>(DEPLOYMENT, &id)
                    .await
                    .unwrap()
                    .unwrap()
                    .removed
                {
                    changes.recv().await.unwrap();
                }
                hold.go.add_permits(1);
            };
            let (r, ()) = tokio::join!(signed(&ask, "DELETE", &path, &boss), marked);
            assert_eq!(r.status, 200, "{name}: {r:?}");
        };
        let (status, ()) = tokio::join!(by_cookie(&ask, &token), end);
        assert_eq!(status, 401, "{name}");
        assert_eq!(stored(&node, &token).await, None, "{name}");
        assert_eq!(by_cookie(&ask, &token).await, 401, "{name}");
        let mut f = f.lock().unwrap();
        f.hold = None;
        f.refresh_error = None;
    }
    // Each case did ask: two answers and two outages.
    assert_eq!(asked(&f), (2, 2));
    node.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_role_counts_for_the_request_that_reads_it() {
    let f = fake_entra::start().await;
    let w = World::new();
    let node = w
        .start_with("gate-role", Spaces::All, |c| {
            c.entra = Some(fake_entra::config(&f));
        })
        .await;
    let http = http();
    let ask = at(&http, &node);
    let now = clock(&[&node]);
    let (sam, _) = entra_sign_in(&f, &node, "gate-sam", ADMIN).await;
    let system = async || signed(&ask, "GET", "/system", &sam).await;
    assert_eq!(system().await.status, 200);
    groups(&f, "gate-sam", &[USERS]);
    now.fetch_add(DAY, Ordering::SeqCst);
    let r = system().await;
    assert_eq!((r.status, &r.json()["code"]), (403, &json!("forbidden")));
    // And back.
    groups(&f, "gate-sam", &[ADMIN]);
    now.fetch_add(DAY, Ordering::SeqCst);
    assert_eq!(system().await.status, 200);
    assert_eq!(asked(&f), (2, 0));
    node.stop().await;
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

// ---- The cookie ----

/// A `Set-Cookie` line without what is new each time: the token and the date.
fn line(set_cookie: &str) -> String {
    let parts = set_cookie.split("; ").map(|p| match p.split_once('=') {
        Some(("ether_session", t)) if !t.is_empty() => {
            assert_eq!(t.len(), 64, "{set_cookie}");
            "ether_session=<token>".to_string()
        }
        Some(("Expires", d)) => {
            assert!(d.ends_with(" GMT"), "{set_cookie}");
            "Expires=<past>".to_string()
        }
        _ => p.to_string(),
    });
    parts.collect::<Vec<_>>().join("; ")
}

#[tokio::test(flavor = "multi_thread")]
async fn the_cookie_lines_are_exactly_these() {
    for (name, url, secure) in [
        ("gate-cookie-http", None, ""),
        (
            "gate-cookie-https",
            Some("https://ether.example.com"),
            "Secure; ",
        ),
    ] {
        let w = World::new();
        let node = w
            .start_with(name, Spaces::All, |c| c.base_url = url.map(String::from))
            .await;
        let http = http();
        let ask = at(&http, &node);
        let (code, _) = node.app().new_claim(true).await.unwrap();
        let body = json!({"code": code, "name": "Sam"}).to_string();
        let r = ask.send("POST", "/claim", &[JSON], body).await;
        let lines = |r: &Answer| r.set_cookie.iter().map(|c| line(c)).collect::<Vec<_>>();
        let set = format!(
            "ether_session=<token>; HttpOnly; SameSite=Lax; {secure}Path=/; Max-Age=34560000"
        );
        assert_eq!(lines(&r), [set]);
        let token = r.set_cookie[0].split(['=', ';']).nth(1).unwrap();
        let sam = r.json()["id"].as_str().unwrap().to_string();
        for t in ["gate-this", "gate-other"] {
            session(&node, t, &sam, node.app().now()).await;
        }

        // Another device: this one keeps its cookie.
        let device = |t: &str| format!("/me/devices/{}", sha256_hex(t));
        let r = signed(&ask, "DELETE", &device("gate-other"), "gate-this").await;
        assert_eq!((r.status, lines(&r)), (204, vec![]));
        // This device: the removal names the path of the cookie, or the browser
        // keeps it.
        let removal = "ether_session=; Path=/; Max-Age=0; Expires=<past>".to_string();
        let r = signed(&ask, "DELETE", &device("gate-this"), "gate-this").await;
        assert_eq!((r.status, lines(&r)), (204, vec![removal.clone()]));

        // A sign-out does the same, also when the session was gone before.
        for _ in 0..2 {
            let r = signed(&ask, "POST", "/sign-out", token).await;
            assert_eq!((r.status, lines(&r)), (204, vec![removal.clone()]));
            assert_eq!(by_cookie(&ask, token).await, 401);
        }
        let r = ask.send("POST", "/sign-out", &[], "").await;
        assert_eq!((r.status, lines(&r)), (204, vec![]));
        node.stop().await;
    }
}

// ---- The routers of the features ----

/// A route that is missing at the leader answers with the page of the web
/// app, and status 200. So one route of each router goes through a node with
/// the web app to a leader with the gateway role only.
#[tokio::test(flavor = "multi_thread")]
async fn a_gateway_that_leads_has_the_routes_of_each_feature() {
    let w = World::new();
    let web = w.tmp.path().join("web");
    std::fs::create_dir_all(&web).unwrap();
    std::fs::write(web.join("index.html"), "<!doctype html>").unwrap();
    let start = async |name: &str, roles: Roles| {
        w.start_with(name, Spaces::All, |c| {
            c.roles = roles;
            c.web = Some(web.clone());
        })
        .await
    };
    let gateway = start("gate-routes-gateway", Roles::GATEWAY).await;
    let control = start("gate-routes-control", Roles::CONTROL).await;
    assert!(gateway.app().spaces.leads(DEPLOYMENT));
    let http = http();
    let ask = at(&http, &control);
    let (sam, _) = owner(&ask, &control, "Sam").await;
    // The leader knows that it does not hold the space of the new person.
    gateway.sync_people().await.unwrap();
    let sam = cookie(&sam);
    let typing = json!({"text": ""}).to_string();
    // The feature, one request, the status, and whether the leader gave it.
    let routes = [
        (
            "github_manifest",
            "GET",
            "/git/github-app/installed",
            "",
            303,
            false,
        ),
        ("audit", "GET", "/audit", "", 200, false),
        ("private_feeds", "GET", "/private-feeds", "", 200, true),
        ("directory", "GET", "/projects/directory", "", 200, true),
        (
            "work_source",
            "GET",
            "/projects/none/work-source",
            "",
            404,
            true,
        ),
        ("local_session", "GET", "/s/default/local", "", 403, true),
        ("computers", "GET", "/s/default/computers", "", 403, true),
        ("push", "GET", "/me/push", "", 200, false),
        ("speech", "GET", "/speech", "", 200, false),
        ("models", "GET", "/backends", "", 200, true),
        // It also forgets the Copilot token of the node that gets it.
        ("models", "DELETE", "/backends/none", "", 204, false),
        ("models", "GET", "/azure-models", "", 200, false),
        ("reach", "GET", "/reach?nonce=short", "", 400, false),
        ("operations", "GET", "/nodes", "", 200, false),
        ("tools", "GET", "/cards", "", 200, false),
        ("tools", "POST", "/quick/none/keep", "", 404, true),
        (
            "files",
            "GET",
            "/s/default/threads/none/files",
            "",
            404,
            true,
        ),
        ("typing", "POST", "/typing", &typing, 204, false),
        ("certs", "GET", "/certificates", "", 200, false),
        (
            "import",
            "POST",
            "/projects/none/import/work",
            "{}",
            422,
            true,
        ),
    ];
    let mut wrong = Vec::new();
    for (what, method, path, body, status, forwarded) in routes {
        let head = [("cookie", sam.as_str()), JSON];
        let r = ask.send(method, path, &head, body.to_string()).await;
        let page = r.kind.starts_with("text/html");
        if page || (r.status, r.forwarded) != (status, forwarded) {
            wrong.push(format!("{what}, want {status} {forwarded}: {r:?}"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
    // The documents of the issuer are at the root, of each kind of node.
    for node in [&control, &gateway] {
        let base = format!("http://{}", node.http());
        for path in ["openid-configuration", "jwks.json"] {
            let url = format!("{base}/.well-known/{path}");
            let r = http.get(url).send().await.unwrap();
            assert_eq!(r.headers()["content-type"], "application/json", "{path}");
        }
    }
    // A path that is no route is the page: the check above sees it.
    let r = http.get(format!("{}/none", ask.base)).send().await.unwrap();
    assert_eq!(r.text().await.unwrap(), "<!doctype html>");
    control.stop().await;
    gateway.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn each_router_keeps_its_limit_of_a_body() {
    const MB: usize = 1 << 20;
    let w = World::new();
    let node = w.start("gate-limits").await;
    let http = http();
    let ask = at(&http, &node);
    let (sam, _) = owner(&ask, &node, "Sam").await;
    let sam = cookie(&sam);
    let speech = ether_dictation::MAX_PART;
    let routes = [
        ("api", "POST", "/projects", 2 * MB),
        ("github_manifest", "POST", "/git/github-app", 2 * MB),
        ("private_feeds", "POST", "/private-feeds", 2 * MB),
        ("directory", "POST", "/projects/none/join", 2 * MB),
        ("work_source", "PUT", "/projects/none/work-source", 2 * MB),
        ("local_session", "POST", "/s/default/local", 8 * MB),
        (
            "computers",
            "POST",
            "/s/default/computers/none/orders",
            2 * MB,
        ),
        ("push", "PUT", "/me/push", 2 * MB),
        ("models", "POST", "/backends", 2 * MB),
        ("speech", "PUT", "/speech", speech),
        (
            "speech",
            "POST",
            "/speech/dictations/none/audio?seq=1",
            speech,
        ),
        ("tools", "POST", "/cards/none", 2 * MB),
        ("typing", "POST", "/typing", 2 * MB),
        ("certs", "POST", "/certificates", 2 * MB),
        ("operations", "POST", "/deployment/storage/test", 2 * MB),
        ("import", "POST", "/projects/none/import/work", 8 * MB),
    ];
    assert_eq!(speech, 64_000);
    let mut wrong = BTreeSet::new();
    for (what, method, path, limit) in routes {
        for (len, over) in [(limit, false), (limit + 1, true)] {
            let head = [("cookie", sam.as_str()), JSON];
            let r = ask.send(method, path, &head, vec![b' '; len]).await;
            if (r.status == 413) != over || r.status == 401 {
                wrong.insert(format!("{what} {method} {path}, {len}: {r:?}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");

    // A follower reads the body before anyone looks at the session.
    let follower = w.start("gate-limits-follower").await;
    let ask = at(&http, &follower);
    for (len, status) in [(1, 401), (8 * MB + 1, 413)] {
        let r = ask
            .send("POST", "/projects", &[JSON], vec![b' '; len])
            .await;
        assert_eq!(r.status, status, "{len}: {r:?}");
    }
    follower.stop().await;
    node.stop().await;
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
