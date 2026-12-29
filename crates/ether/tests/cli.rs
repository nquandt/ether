//! The CLI as a signed-in client (`ether login`, `ether storage`, ...):
//!
//! - login by device pairing: the CLI asks for a request, a signed-in
//!   browser approves it through the API (as the web does), and the CLI
//!   picks up a session of that person, labeled "CLI on <host>";
//! - client commands keep the person's rights: an owner sees and tests the
//!   storage, a member is refused;
//! - logout ends the session on the node (the device leaves Your devices);
//! - the login file is the OS user's own (0600 in a 0700 folder on Unix);
//! - without a login, a client command uses the local socket when the
//!   node's token is readable.
//!
//! No test sleeps or retries: the approval wakes the CLI's wait.

use std::collections::BTreeMap;

use ether::local::call;
use ether::{LocalRequest, LocalResponse, Node};
use ether_client::client::{self, Api, ClientError, ClientFile, Login, Target};
use ether_config::config::{NetworkKind, NodeConfig};
use ether_mesh::node_id;
use ether_trust::{CertBody, ManualWall, Membership, OwnerKey, Spaces, TrustRoot};
use reqwest::StatusCode;
use serde_json::{Value, json};
use tempfile::TempDir;

const T0: u64 = 1_800_000_000;
const HOST: &str = "test-box";

/// A browser with its cookies.
struct Browser {
    http: reqwest::Client,
    base: String,
    cookies: BTreeMap<String, String>,
}

impl Browser {
    fn new(base: &str) -> Self {
        Browser {
            http: reqwest::Client::new(),
            base: base.into(),
            cookies: BTreeMap::new(),
        }
    }

    async fn send(&mut self, method: &str, path: &str, body: Option<Value>) -> (StatusCode, Value) {
        let mut req = self
            .http
            .request(
                method.parse().unwrap(),
                format!("{}/api/v1{path}", self.base),
            )
            .header("user-agent", "Mozilla/5.0 (Windows NT 10.0) Chrome/140.0");
        if !self.cookies.is_empty() {
            let c: Vec<String> = self
                .cookies
                .iter()
                .map(|(k, v)| format!("{k}={v}"))
                .collect();
            req = req.header("cookie", c.join("; "));
        }
        if let Some(b) = body {
            req = req.json(&b);
        }
        let resp = req.send().await.unwrap();
        for h in resp.headers().get_all("set-cookie") {
            let h = h.to_str().unwrap();
            let pair = h.split(';').next().unwrap();
            let (k, v) = pair.split_once('=').unwrap();
            if v.is_empty() {
                self.cookies.remove(k);
            } else {
                self.cookies.insert(k.into(), v.into());
            }
        }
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
    dir: std::path::PathBuf,
    node: Node,
    base: String,
}

async fn start() -> World {
    start_with(None).await
}

/// A node with `base_url` as its public base URL (`--base-url`).
async fn start_with(base_url: Option<&str>) -> World {
    let tmp = TempDir::new().unwrap();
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
    cfg.base_url = base_url.map(String::from);
    cfg.save(&dir).unwrap();
    let node = Node::start(&dir, &cfg, Some(member), ManualWall::new(T0))
        .await
        .expect("node starts");
    let base = format!("http://{}", node.http());
    World {
        tmp,
        dir,
        node,
        base,
    }
}

/// Ana claims the deployment (owner) in her browser; Ben joins with an
/// invite in his.
async fn ana_and_ben(w: &World) -> (Browser, Browser) {
    let mut ana = Browser::new(&w.base);
    let (code, _) = w.node.app().new_claim(true).await.unwrap();
    ana.ok("POST", "/claim", Some(json!({"code": code, "name": "Ana"})))
        .await;
    let inv = ana.ok("POST", "/invites", None).await;
    let mut ben = Browser::new(&w.base);
    ben.ok(
        "POST",
        "/claim",
        Some(json!({"code": inv["code"], "name": "Ben"})),
    )
    .await;
    (ana, ben)
}

/// `ether login`: the CLI asks, `browser` approves the code it shows, the
/// CLI picks up the session.
async fn cli_login(w: &World, browser: &mut Browser) -> Login {
    let api = Api::new(&w.base, HOST, None).unwrap();
    let p = api.start_pairing().await.unwrap();
    assert_eq!(p.start.label, format!("CLI on {HOST}"));
    assert_eq!(p.link(&w.base), format!("{}/pair/{}", w.base, p.start.id));
    // The browser sees the request with the CLI's label and code, as in the
    // prompt "A new device wants to sign in as you".
    let list = browser.ok("GET", "/pairings", None).await;
    assert_eq!(list[0]["label"], format!("CLI on {HOST}"));
    assert_eq!(list[0]["code"], p.start.code.as_str());
    // The CLI waits; the approval ends the wait.
    let id = p.start.id.clone();
    let code = p.start.code.clone();
    let wait = async { p.wait(&api).await };
    let approve = async {
        browser
            .ok(
                "POST",
                &format!("/pairings/{id}"),
                Some(json!({"approve": true, "code": code})),
            )
            .await
    };
    let (login, answer) = tokio::join!(wait, approve);
    assert_eq!(answer["state"], "approved");
    let login = login.expect("the CLI is signed in");
    assert_eq!(login.url, w.base);
    assert_eq!(login.label, format!("CLI on {HOST}"));
    login
}

fn folder_candidate(w: &World) -> ether_api::storage::Candidate {
    ether_api::storage::Candidate {
        location: w.tmp.path().join("elsewhere").display().to_string(),
        credential: None,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn login_by_pairing_keeps_the_rights_of_the_person() {
    let w = start().await;
    let (mut ana_web, mut ben_web) = ana_and_ben(&w).await;

    let ana = cli_login(&w, &mut ana_web).await;
    assert_eq!(ana.person, "Ana");
    assert!(ana.owner);
    let ben = cli_login(&w, &mut ben_web).await;
    assert_eq!(ben.person, "Ben");
    assert!(!ben.owner);
    assert_ne!(ana.token, ben.token);

    // The CLI is a device of Ana's, labeled for this computer.
    let devs = ana_web.ok("GET", "/me/devices", None).await;
    let labels: Vec<&str> = devs
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["label"].as_str().unwrap())
        .collect();
    assert!(labels.contains(&"CLI on test-box"), "{labels:?}");

    // The owner sees and tests the storage over the API.
    let ana_api = Api::of(&ana, HOST).unwrap();
    assert_eq!(ana_api.me().await.unwrap().person.name, "Ana");
    let info = ana_api.storage_show().await.unwrap();
    assert_eq!(info.kind, "folder");
    let report = ana_api.storage_test(&folder_candidate(&w)).await.unwrap();
    assert!(report.error.is_none(), "{:?}", report.error);
    let v = ana_api.version().await.unwrap();
    assert_eq!(v.node_name, "node-1");
    let nodes = ana_api.nodes().await.unwrap();
    assert_eq!(nodes.deployment_id, "dep-1");
    assert!(!nodes.ticket.is_empty());

    // A member is refused, as in the web.
    let ben_api = Api::of(&ben, HOST).unwrap();
    for e in [
        ben_api.storage_show().await.unwrap_err(),
        ben_api
            .storage_test(&folder_candidate(&w))
            .await
            .unwrap_err(),
        ben_api
            .storage_move(&folder_candidate(&w))
            .await
            .unwrap_err(),
    ] {
        match e {
            ClientError::Api { status, code, .. } => {
                assert_eq!(status, 403);
                assert_eq!(code, "forbidden");
            }
            other => panic!("{other:?}"),
        }
    }
    // Ben sees the nodes (any signed-in person does).
    assert_eq!(ben_api.nodes().await.unwrap().deployment_id, "dep-1");
}

/// `ether login` against the node's local address, on a deployment with a
/// public base URL: the approval link uses the base URL, where the browser
/// is signed in, not the local address.
#[tokio::test(flavor = "multi_thread")]
async fn the_approval_link_uses_the_public_base_url() {
    let w = start_with(Some("https://ether.example.test/")).await;
    let (mut ana_web, _) = ana_and_ben(&w).await;
    let api = Api::new(&w.base, HOST, None).unwrap();
    let p = api.start_pairing().await.unwrap();
    assert_eq!(
        p.link(&w.base),
        format!("https://ether.example.test/pair/{}", p.start.id)
    );
    // The request is the same one: the browser approves it and the CLI,
    // still on the local address, is signed in.
    let id = p.start.id.clone();
    let code = p.start.code.clone();
    let wait = async { p.wait(&api).await };
    let approve = async {
        ana_web
            .ok(
                "POST",
                &format!("/pairings/{id}"),
                Some(json!({"approve": true, "code": code})),
            )
            .await
    };
    let (login, _) = tokio::join!(wait, approve);
    assert_eq!(login.expect("the CLI is signed in").person, "Ana");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_denied_login_signs_nobody_in() {
    let w = start().await;
    let (mut ana_web, _) = ana_and_ben(&w).await;
    let api = Api::new(&w.base, HOST, None).unwrap();
    let p = api.start_pairing().await.unwrap();
    ana_web
        .ok(
            "POST",
            &format!("/pairings/{}", p.start.id),
            Some(json!({"approve": false, "code": p.start.code})),
        )
        .await;
    let e = p.wait(&api).await.unwrap_err();
    assert!(e.to_string().contains("denied"), "{e}");
    // A cancelled request is gone from the browser's list.
    let p = api.start_pairing().await.unwrap();
    p.cancel(&api).await.unwrap();
    let list = ana_web.ok("GET", "/pairings", None).await;
    assert!(list.as_array().unwrap().is_empty(), "{list}");
}

#[tokio::test(flavor = "multi_thread")]
async fn logout_ends_the_session_on_the_node() {
    let w = start().await;
    let (mut ana_web, _) = ana_and_ben(&w).await;
    let ana = cli_login(&w, &mut ana_web).await;

    let path = w.tmp.path().join("home").join("ether").join("client.json");
    let mut file = ClientFile::load(&path).unwrap();
    file.put(ana.clone());
    file.save(&path).unwrap();
    let file = ClientFile::load(&path).unwrap();
    assert!(matches!(
        client::choose(&file, None, &w.dir, false).unwrap(),
        Target::Http(l) if l == ana
    ));

    // `ether logout`: the login leaves the file, the node ends the session.
    let mut file = ClientFile::load(&path).unwrap();
    let gone = file.remove(None).unwrap();
    file.save(&path).unwrap();
    Api::of(&gone, HOST).unwrap().sign_out().await.unwrap();

    let api = Api::of(&ana, HOST).unwrap();
    assert!(matches!(
        api.me().await.err().expect("signed out"),
        ClientError::SignedOut(u) if u == w.base
    ));
    assert!(matches!(
        api.storage_show().await.unwrap_err(),
        ClientError::SignedOut(_)
    ));
    let devs = ana_web.ok("GET", "/me/devices", None).await;
    assert!(
        devs.as_array()
            .unwrap()
            .iter()
            .all(|d| d["label"] != "CLI on test-box"),
        "{devs}"
    );
    let file = ClientFile::load(&path).unwrap();
    assert!(file.logins.is_empty());
    assert!(file.current.is_none());
}

#[test]
fn the_login_file_is_the_users_own() {
    let tmp = TempDir::new().unwrap();
    let path = tmp.path().join("config").join("ether").join("client.json");
    let mut f = ClientFile::default();
    f.put(Login {
        url: "http://127.0.0.1:4747".into(),
        token: "secret".into(),
        person_id: "p".into(),
        person: "Ana".into(),
        owner: true,
        label: "CLI on box".into(),
    });
    f.save(&path).unwrap();
    // Windows has no mode: `None`.
    let is = |p: &std::path::Path, want: u32| {
        let mode = ether_os::files::mode(p).unwrap();
        assert_eq!(mode.unwrap_or(want), want);
    };
    is(&path, 0o600);
    is(path.parent().unwrap(), 0o700);
    // Saving again keeps it so.
    f.save(&path).unwrap();
    is(&path, 0o600);
    assert_eq!(ClientFile::load(&path).unwrap().logins, f.logins);
}

#[tokio::test(flavor = "multi_thread")]
async fn without_a_login_client_commands_use_the_local_socket() {
    let w = start().await;
    let empty = ClientFile::default();
    // The node's token is readable: the local socket, as before.
    let Target::Local(dir) = client::choose(&empty, None, &w.dir, false).unwrap() else {
        panic!("expected the local socket");
    };
    match call(&dir, LocalRequest::StorageShow).await.unwrap() {
        LocalResponse::Storage(s) => assert_eq!(s.kind, "folder"),
        other => panic!("{other:?}"),
    }
    match call(&dir, LocalRequest::Status).await.unwrap() {
        LocalResponse::Status(s) => assert_eq!(s.name, "node-1"),
        other => panic!("{other:?}"),
    }
    // A data folder this user cannot read (here: another folder with no
    // token): sign in first.
    let other = w.tmp.path().join("not-mine");
    std::fs::create_dir_all(&other).unwrap();
    let e = client::choose(&empty, None, &other, false).unwrap_err();
    assert!(e.to_string().contains("ether login"), "{e}");
}
