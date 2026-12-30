//! Self-update under the Ether supervisor, against a fake release server.
//!
//! The supervisor runs in this process, with a launcher that starts no
//! program: it reports this process as the app, so the node in this test
//! is the app that the supervisor checks on its channel. The node downloads
//! the release, offers it to the supervisor, which checks it again with its
//! own keys and unpacks it, and asks for the switch; the supervisor stops
//! the app and starts the new version. A release key that the supervisor
//! does not trust stops the update and shows the install command.
//!
//! Its own test binary: the supervisor mode and the channel are set once
//! per process.

use std::path::Path;
use std::sync::mpsc;
use std::sync::{Arc, Mutex};

use ether::Node;
use ether_install::update::Supervisor as Mode;
use ether_mesh::node_id;
use ether_release::SigningKey;
use ether_supervisor::channel::{Access, Server};
use ether_supervisor::launch::{AppSpec, Launcher, OnExit};
use ether_supervisor::layout::{Current, Layout};
use ether_supervisor::logs::Log;
use ether_supervisor::supervise::{Settings, Supervisor};
use ether_trust::{CertBody, ManualWall, Membership, OwnerKey, Spaces, TrustRoot};
use reqwest::StatusCode;
use serde_json::{Value, json};
use tempfile::TempDir;

use ether_nodekit::test_node;

const T0: u64 = 1_800_000_000;
const NOW: &str = env!("CARGO_PKG_VERSION");
const NEXT: &str = "9.0.0";

/// What the launcher was asked to do.
#[derive(Debug, PartialEq)]
enum Did {
    Start(String),
    Stop,
}

/// Starts nothing: "the app" is this process. A stop ends it at once.
struct FakeLauncher {
    did: mpsc::Sender<Did>,
    exit: Arc<Mutex<Option<OnExit>>>,
}

impl Launcher for FakeLauncher {
    fn start(&mut self, app: &AppSpec, on_exit: OnExit) -> std::io::Result<u32> {
        *self.exit.lock().unwrap() = Some(on_exit);
        let _ = self.did.send(Did::Start(app.version.clone()));
        Ok(std::process::id())
    }
    fn ask_stop(&mut self, _pid: u32) {
        let _ = self.did.send(Did::Stop);
        if let Some(f) = self.exit.lock().unwrap().take() {
            f(Some(0));
        }
    }
    fn kill(&mut self, pid: u32) {
        self.ask_stop(pid);
    }
}

fn exe() -> &'static str {
    ether_os::Os::current().exe_name()
}

/// Writes a signed release of `version` for this computer into
/// `<mirror>/v<version>/` and points the channel at it.
fn publish(mirror: &Path, key: &SigningKey, version: &str) {
    let target = ether_release::own_target().expect("a release target for this computer");
    let dir = mirror.join(format!("v{version}"));
    std::fs::create_dir_all(&dir).unwrap();
    let program = format!("program {version}");
    let web = format!("web {version}");
    ether_release::pack::archive(
        &dir,
        version,
        target,
        &[
            (exe(), program.as_bytes()),
            ("web/dist/index.html", web.as_bytes()),
        ],
    )
    .unwrap();
    let m = ether_release::build_manifest(
        &dir,
        version,
        "2027-01-15T10:00:00Z",
        &format!("https://example.com/notes/{version}"),
    )
    .unwrap();
    let bytes = m.to_bytes();
    std::fs::write(dir.join(ether_release::MANIFEST), &bytes).unwrap();
    std::fs::write(dir.join(ether_release::SIGNATURE), key.sign(&bytes)).unwrap();
    std::fs::write(
        mirror.join(format!("{}.json", m.channel)),
        json!({ "version": version }).to_string(),
    )
    .unwrap();
}

async fn serve(dir: &Path) -> String {
    let app = axum::Router::new().fallback_service(tower_http::services::ServeDir::new(dir));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    format!("http://{addr}")
}

struct Client {
    http: reqwest::Client,
    base: String,
    cookie: Option<String>,
}

impl Client {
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

    /// This node's entry after a check.
    async fn check(&mut self) -> Value {
        let (s, v) = self.send("POST", "/updates/check", None).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        v.as_array()
            .unwrap()
            .iter()
            .find(|n| n["name"] == "node-1")
            .unwrap()
            .clone()
    }
}

fn channel_name(tmp: &TempDir) -> String {
    let pipe = format!("ether-supervised-update-test-{}", std::process::id());
    ether_os::socket::address(tmp.path(), "s.sock", &pipe)
}

#[tokio::test(flavor = "multi_thread")]
async fn the_supervisor_checks_installs_and_switches_to_the_release_the_app_offers() {
    let tmp = TempDir::new().unwrap();
    let mirror = tmp.path().join("mirror");
    let (key, _) = SigningKey::generate();
    publish(&mirror, &key, NEXT);
    let url = serve(&mirror).await;

    // The supervisor layout with this version in place.
    let program = tmp.path().join("program");
    let state = tmp.path().join("state");
    let layout = Layout::new(&program, &state);
    let here = layout.version_dir(NOW);
    std::fs::create_dir_all(here.join("web/dist")).unwrap();
    std::fs::write(here.join(exe()), "program now").unwrap();
    std::fs::write(here.join("web/dist/index.html"), "web now").unwrap();
    layout
        .set_current(&Current {
            version: NOW.into(),
            previous: None,
        })
        .unwrap();

    let data = tmp.path().join("node-1");
    let ch = channel_name(&tmp);
    let (did_tx, did) = mpsc::channel();
    let launcher = FakeLauncher {
        did: did_tx,
        exit: Arc::default(),
    };
    let server = Server::bind(&ch, &Access::Owner).unwrap();
    let sup = Supervisor::new(
        Settings::new(Layout::new(&program, &state), data.clone(), ch.clone()),
        launcher,
        Arc::new(Log::new(Some(state.join("supervisor.log")))),
    );
    sup.serve(server);
    std::thread::spawn(move || sup.run());
    let next = || tokio::task::block_in_place(|| did.recv().unwrap());
    assert_eq!(next(), Did::Start(NOW.into()));

    // The node is the app: it runs under the supervisor and gets its
    // listener from it.
    ether_install::update::set_supervisor(Mode::Ether);
    ether_install::supervised::set_channel(&ch);
    let owner = OwnerKey::generate();
    let trust = TrustRoot {
        deployment: "dep-1".into(),
        owners: vec![owner.id()],
    };
    let id = node_id(&data).unwrap().to_string();
    let body = CertBody::new("dep-1", &id, "node-1", Spaces::All, T0);
    let member = Membership {
        trust,
        cert: owner.certify(&body),
    };
    let mut cfg = test_node::config(tmp.path().join("referee"), vec!["default".into()]);
    cfg.slots = 0;
    cfg.update_program = Some(here.clone());
    let node = Node::start(&data, &cfg, Some(member), ManualWall::new(T0))
        .await
        .expect("node starts");
    let mut ana = Client {
        http: reqwest::Client::new(),
        base: format!("http://{}", node.http()),
        cookie: None,
    };
    let (code, _) = node.app().new_claim(true).await.unwrap();
    let (s, me) = ana
        .send("POST", "/claim", Some(json!({"code": code, "name": "Ana"})))
        .await;
    assert_eq!(s, StatusCode::OK, "{me}");
    let (s, v) = ana
        .send(
            "PATCH",
            "/deployment/updates",
            Some(json!({
                "source": {"kind": "mirror", "url": url},
                "keys": [key.public().to_string()],
            })),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let this = ana.check().await;
    assert_eq!(this["available"], NEXT, "{this}");
    let (s, v) = ana.send("POST", "/updates/apply", Some(json!({}))).await;
    assert_eq!(s, StatusCode::OK, "{v}");

    // The deployment trusts the key; the supervisor does not yet. It
    // refuses the release that the app downloaded, and the node says how
    // an admin adds the key.
    let this = ana.check().await;
    assert_eq!(this["supervised"], true, "{this}");
    assert_eq!(this["state"], "failed", "{this}");
    let err = this["error"].as_str().unwrap();
    assert!(err.contains("the supervisor did not take 9.0.0"), "{this}");
    let detail = this["detail"].as_str().unwrap();
    assert!(
        detail.contains(&format!("ether install --update-key {}", key.public())),
        "{this}"
    );
    assert!(!layout.version_dir(NEXT).exists());

    assert!(!node.app().sandboxes.draining());

    // An admin adds it: the next turn installs the version and switches. The
    // node takes no run from then on.
    assert!(layout.add_key(&key.public().to_string()).unwrap());
    let this = ana.check().await;
    assert_eq!(this["error"], Value::Null, "{this}");
    assert_eq!(this["state"], "applying", "{this}");
    assert!(node.app().sandboxes.draining());
    assert_eq!(next(), Did::Stop);
    assert_eq!(next(), Did::Start(NEXT.into()));
    let installed = layout.version_dir(NEXT);
    assert_eq!(
        std::fs::read_to_string(installed.join(exe())).unwrap(),
        "program 9.0.0"
    );
    assert_eq!(
        std::fs::read_to_string(installed.join("web/dist/index.html")).unwrap(),
        "web 9.0.0"
    );
    // The download left nothing in the data folder.
    assert!(
        !data
            .join("update")
            .join(ether_release::archive_name(
                NEXT,
                ether_release::own_target().unwrap()
            ))
            .exists()
    );
    // Until the new version is ready, the current one stays.
    assert_eq!(layout.current().unwrap().unwrap().version, NOW);
    let client = ether_supervisor::Client::new(&ch);
    client.ready().unwrap();
    assert_eq!(
        layout.current().unwrap().unwrap(),
        Current {
            version: NEXT.into(),
            previous: Some(NOW.into()),
        }
    );
    node.stop().await;
}
