//! Cloud storage: the owner tests a location and moves the store there.
//!
//! - A folder to folder move always runs.
//! - A move to Azure Blob runs when `ETHER_TEST_AZURITE`
//!   (`azure+http://127.0.0.1:10000/<account>/<container>`, with
//!   `ETHER_AZURE_ACCOUNT_KEY`) is set, else it passes with a "skipped" line
//!   (a failure when `ETHER_TEST_BUCKETS_REQUIRED` is set).
//! - A move to a real Azure container runs when `ETHER_TEST_AZURE_REAL`
//!   (`azure+https://<account>.blob.core.windows.net/<container>/<new prefix>`)
//!   and `ETHER_TEST_AZURE_REAL_SAS` (a container SAS) are set.
//!
//! Data written before a move is read after it, from the new store, also
//! after a restart; a failed move leaves the old store in use; the API never
//! answers with a secret; only an owner sees or changes the storage. No test
//! sleeps or retries: the test waits for the move's own state.

use ether::Node;
use ether_bucket::{Bucket, Location};
use ether_config::config::{NetworkKind, NodeConfig};
use ether_lease::{LeaseRecord, ObjectStore};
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
    fn new(base: &str) -> Self {
        Client {
            http: reqwest::Client::new(),
            base: base.into(),
            cookie: None,
        }
    }

    async fn send(
        &mut self,
        method: &str,
        path: &str,
        body: Option<Value>,
    ) -> (StatusCode, String) {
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
        (resp.status(), resp.text().await.unwrap())
    }

    async fn ok(&mut self, method: &str, path: &str, body: Option<Value>) -> Value {
        let (s, text) = self.send(method, path, body).await;
        assert!(s.is_success(), "{method} {path}: {s} {text}");
        serde_json::from_str(&text).unwrap_or(Value::Null)
    }
}

struct Setup {
    dir: std::path::PathBuf,
    member: Membership,
    owner: OwnerKey,
}

fn setup(tmp: &TempDir) -> Setup {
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
    // The node starts from a config on disk, as `ether run` does, so the
    // move switches that file.
    let mut cfg = NodeConfig::new(
        tmp.path().join("referee"),
        vec!["default".into()],
        NetworkKind::Direct,
    );
    cfg.http = "127.0.0.1:0".into();
    cfg.slots = 0;
    cfg.save(&dir).unwrap();
    Setup { dir, member, owner }
}

/// A second computer of the deployment that starts on `referee`, with the
/// `storage.key` that `ether setup --referee <location>` keeps from the
/// credential in its environment (copied here from the first node).
async fn second_node(tmp: &TempDir, s: &Setup, referee: Location) -> Node {
    let dir = tmp.path().join("node-2");
    let id = node_id(&dir).unwrap().to_string();
    let body = CertBody::new("dep-1", &id, "node-2", Spaces::All, T0);
    let member = Membership {
        trust: s.member.trust.clone(),
        cert: s.owner.certify(&body),
    };
    let mut cfg = NodeConfig::new(referee, vec!["default".into()], NetworkKind::Direct);
    cfg.http = "127.0.0.1:0".into();
    cfg.slots = 0;
    cfg.save(&dir).unwrap();
    let key = s.dir.join("storage.key");
    if key.exists() {
        std::fs::copy(&key, dir.join("storage.key")).unwrap();
    }
    Node::start(&dir, &cfg, Some(member), ManualWall::new(T0))
        .await
        .expect("the second node starts")
}

async fn start(s: &Setup) -> Node {
    let cfg = NodeConfig::load(&s.dir).unwrap();
    Node::start(&s.dir, &cfg, Some(s.member.clone()), ManualWall::new(T0))
        .await
        .expect("node starts")
}

/// Ana claims the deployment (owner); Ben comes in with an invite.
async fn ana_and_ben(node: &Node) -> (Client, Client) {
    let base = format!("http://{}", node.http());
    let mut ana = Client::new(&base);
    let (code, _) = node.app().new_claim(true).await.unwrap();
    ana.ok("POST", "/claim", Some(json!({"code": code, "name": "Ana"})))
        .await;
    let inv = ana.ok("POST", "/invites", None).await;
    let mut ben = Client::new(&base);
    ben.ok(
        "POST",
        "/claim",
        Some(json!({"code": inv["code"], "name": "Ben"})),
    )
    .await;
    (ana, ben)
}

/// The text holds no secret. An empty secret (a folder) is never in it.
fn no_secret(text: &str, secret: &str) {
    assert!(
        secret.is_empty() || !text.contains(secret),
        "an answer holds the secret"
    );
}

async fn name_of(c: &mut Client) -> String {
    let me = c.ok("GET", "/me", None).await;
    me["deployment"]["name"].as_str().unwrap().to_string()
}

/// Moves the store of a new node to `to` and checks everything around it.
/// `secret` is the credential's secret text, which no answer may hold.
async fn moves_to(to: &str, credential: Value, secret: &str, check_new: Option<Bucket>) {
    let tmp = TempDir::new().unwrap();
    let s = setup(&tmp);
    let node = start(&s).await;
    let (mut ana, mut ben) = ana_and_ben(&node).await;

    let info = ana.ok("GET", "/deployment/storage", None).await;
    assert_eq!(info["kind"], "folder");
    assert_eq!(info["only_here"], true);
    assert_eq!(info["nodes"], 1);
    assert_eq!(info["move"]["state"], "idle");

    // Data before the move.
    ana.ok(
        "PATCH",
        "/deployment",
        Some(json!({"name": "Before the move"})),
    )
    .await;
    ana.ok(
        "PATCH",
        "/me",
        Some(json!({"storage_nudge_dismissed": true})),
    )
    .await;

    let candidate = json!({"location": to, "credential": credential});
    let (code, text) = ana
        .send("POST", "/deployment/storage/test", Some(candidate.clone()))
        .await;
    assert_eq!(code, StatusCode::OK, "{text}");
    no_secret(&text, secret);
    let report: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(report["ok"], true, "{report}");

    let (code, text) = ana
        .send("POST", "/deployment/storage/move", Some(candidate))
        .await;
    assert_eq!(code, StatusCode::OK, "{text}");
    no_secret(&text, secret);
    let done = node.app().storage.wait().await;
    assert_eq!(done.state, "done", "{done:?}");

    // The store is in its new place; nothing that the API says holds the
    // secret, nor does the config.
    let (_, text) = ana.send("GET", "/deployment/storage", None).await;
    no_secret(&text, secret);
    let info: Value = serde_json::from_str(&text).unwrap();
    let bare = to.split('?').next().unwrap();
    assert_eq!(info["location"], bare);
    assert_eq!(info["referee"], bare);
    assert_eq!(info["move"]["state"], "done");
    let config = std::fs::read_to_string(s.dir.join("config.json")).unwrap();
    no_secret(&config, secret);
    let cfg = NodeConfig::load(&s.dir).unwrap();
    assert_eq!(cfg.referee.public(), bare);
    assert_eq!(cfg.bucket, None);
    if !secret.is_empty() {
        let keys = std::fs::read_to_string(s.dir.join("storage.key")).unwrap();
        assert!(keys.contains(secret), "storage.key keeps the credential");
    }

    // Data written before the move reads after it; writes go on.
    assert_eq!(name_of(&mut ana).await, "Before the move");
    let me = ana.ok("GET", "/me", None).await;
    assert_eq!(me["person"]["storage_nudge_dismissed"], true);
    ana.ok(
        "PATCH",
        "/deployment",
        Some(json!({"name": "After the move"})),
    )
    .await;
    assert_eq!(name_of(&mut ben).await, "After the move");

    // The old leases are retired: no node leads the old store again.
    let old = Location::Folder(tmp.path().join("referee")).open().unwrap();
    let (raw, _) = old.get("spaces/deployment/lease").await.unwrap().unwrap();
    let rec: LeaseRecord = serde_json::from_slice(&raw).unwrap();
    assert_eq!(rec.moved.as_deref(), Some(bare));

    // After a restart the node finds the new store from its config and the
    // stored credential.
    node.stop().await;
    let node = start(&s).await;
    let mut ana2 = Client::new(&format!("http://{}", node.http()));
    ana2.cookie = ana.cookie.clone();
    assert_eq!(name_of(&mut ana2).await, "After the move");
    let info = ana2.ok("GET", "/deployment/storage", None).await;
    assert_eq!(info["location"], bare);
    node.stop().await;

    // A second computer that joins on the new location (no secret in its
    // config) leads the moved store and reads the data.
    let node2 = second_node(&tmp, &s, cfg.referee.clone()).await;
    let config2 = std::fs::read_to_string(tmp.path().join("node-2").join("config.json")).unwrap();
    no_secret(&config2, secret);
    let mut ana3 = Client::new(&format!("http://{}", node2.http()));
    ana3.cookie = ana.cookie.clone();
    assert_eq!(name_of(&mut ana3).await, "After the move");
    node2.stop().await;

    if let Some(b) = check_new {
        let keys = b.list("spaces/deployment/").await.unwrap();
        assert!(keys.iter().any(|k| k.ends_with("/lease")), "{keys:?}");
        assert!(keys.iter().any(|k| k.contains("/store/")), "{keys:?}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_move_from_folder_to_folder_keeps_the_data() {
    let tmp = TempDir::new().unwrap();
    let to = tmp.path().join("new-store");
    let loc = Location::Folder(to.clone());
    moves_to(
        &to.display().to_string(),
        Value::Null,
        "",
        Some(loc.open().unwrap()),
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn only_an_owner_sees_or_changes_the_storage() {
    let tmp = TempDir::new().unwrap();
    let s = setup(&tmp);
    let node = start(&s).await;
    let (_ana, mut ben) = ana_and_ben(&node).await;
    let body = json!({"location": tmp.path().join("x").display().to_string()});
    for (m, p, b) in [
        ("GET", "/deployment/storage", None),
        ("POST", "/deployment/storage/test", Some(body.clone())),
        ("POST", "/deployment/storage/move", Some(body)),
    ] {
        let (code, _) = ben.send(m, p, b).await;
        assert_eq!(code, StatusCode::FORBIDDEN, "{m} {p}");
    }
    assert_eq!(node.app().storage.state().state, "idle");
    assert!(!tmp.path().join("x").exists());
    node.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_move_leaves_the_old_store_and_no_secret() {
    let tmp = TempDir::new().unwrap();
    let s = setup(&tmp);
    let node = start(&s).await;
    let (mut ana, _ben) = ana_and_ben(&node).await;
    ana.ok("PATCH", "/deployment", Some(json!({"name": "Kept"})))
        .await;

    // Nothing listens on port 9; the SAS is in the URL.
    let secret = "sig=topsecretvalue";
    let to = format!("azure+http://127.0.0.1:9/acct/c?sv=2024&{secret}");
    let candidate = json!({"location": to});
    let (code, text) = ana
        .send("POST", "/deployment/storage/test", Some(candidate.clone()))
        .await;
    assert_eq!(code, StatusCode::OK);
    assert!(!text.contains("topsecret"), "{text}");
    let report: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(report["ok"], false);
    assert_eq!(report["location"], "azure+http://127.0.0.1:9/acct/c");
    assert!(
        report["error"].as_str().unwrap().contains("cannot reach"),
        "{report}"
    );

    let (code, text) = ana
        .send("POST", "/deployment/storage/move", Some(candidate))
        .await;
    assert_eq!(code, StatusCode::OK, "{text}");
    let failed = node.app().storage.wait().await;
    assert_eq!(failed.state, "failed");
    assert!(failed.error.unwrap().contains("cannot reach"));

    let (_, text) = ana.send("GET", "/deployment/storage", None).await;
    assert!(!text.contains("topsecret"), "{text}");
    let info: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(info["kind"], "folder");
    assert_eq!(
        info["location"],
        tmp.path().join("referee").display().to_string()
    );
    // The old store serves reads and writes as before.
    assert_eq!(name_of(&mut ana).await, "Kept");
    ana.ok("PATCH", "/deployment", Some(json!({"name": "Still here"})))
        .await;
    assert_eq!(name_of(&mut ana).await, "Still here");
    let config = std::fs::read_to_string(s.dir.join("config.json")).unwrap();
    assert!(!config.contains("127.0.0.1:9"));
    assert!(!s.dir.join("storage.key").exists());

    // A bad candidate is refused at once.
    let (code, _) = ana
        .send(
            "POST",
            "/deployment/storage/move",
            Some(json!({"location": "s3+https://x.example/b"})),
        )
        .await;
    assert_eq!(code, StatusCode::BAD_REQUEST);
    node.stop().await;
}

fn env(var: &str) -> Option<String> {
    let v = std::env::var(var).ok().filter(|v| !v.is_empty());
    if v.is_none() {
        assert!(
            std::env::var_os("ETHER_TEST_BUCKETS_REQUIRED").is_none() || var.contains("REAL"),
            "{var} is not set"
        );
        eprintln!("skipped: {var} is not set");
    }
    v
}

fn random() -> String {
    let mut b = [0u8; 6];
    getrandom::fill(&mut b).unwrap();
    b.iter().map(|x| format!("{x:02x}")).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_move_to_azurite_keeps_the_data() {
    let (Some(base), Some(key)) = (env("ETHER_TEST_AZURITE"), env("ETHER_AZURE_ACCOUNT_KEY"))
    else {
        return;
    };
    let base: Location = base.parse().unwrap();
    let with_key = |k: &str| {
        let k = k.to_string();
        move |name: &str| (name == "ETHER_AZURE_ACCOUNT_KEY").then(|| k.clone())
    };
    base.open_with(with_key(&key))
        .unwrap()
        .create_if_missing()
        .await
        .unwrap();
    let to = base.join(&format!("move-{}", random()));
    let check = to.open_with(with_key(&key)).unwrap();

    // A wrong key fails the test and the move, and names the reason.
    let tmp = TempDir::new().unwrap();
    let s = setup(&tmp);
    let node = start(&s).await;
    let (mut ana, _) = ana_and_ben(&node).await;
    let wrong = json!({"location": to.to_string(),
        "credential": {"kind": "azure_key", "account_key": "d3Jvbmcga2V5"}});
    let report = ana
        .ok("POST", "/deployment/storage/test", Some(wrong.clone()))
        .await;
    assert_eq!(report["ok"], false);
    assert!(
        report["error"]
            .as_str()
            .unwrap()
            .contains("the credential was refused"),
        "{report}"
    );
    ana.ok("POST", "/deployment/storage/move", Some(wrong))
        .await;
    assert_eq!(node.app().storage.wait().await.state, "failed");
    assert!(check.list("").await.unwrap().is_empty());
    node.stop().await;

    moves_to(
        &to.to_string(),
        json!({"kind": "azure_key", "account_key": key}),
        &key,
        Some(check),
    )
    .await;
}

/// A real Azure Blob container, with a container SAS. Not in CI.
#[tokio::test(flavor = "multi_thread")]
async fn a_move_to_real_azure_keeps_the_data() {
    let (Some(to), Some(sas)) = (
        env("ETHER_TEST_AZURE_REAL"),
        env("ETHER_TEST_AZURE_REAL_SAS"),
    ) else {
        return;
    };
    let loc: Location = to.parse().unwrap();
    let sas2 = sas.clone();
    let check = loc
        .open_with(move |k| (k == "ETHER_AZURE_SAS").then(|| sas2.clone()))
        .unwrap();
    let sig = sas
        .split('&')
        .find(|p| p.starts_with("sig="))
        .unwrap_or(&sas)
        .to_string();
    moves_to(
        &to,
        json!({"kind": "azure_sas", "sas": sas}),
        &sig,
        Some(check),
    )
    .await;
}
