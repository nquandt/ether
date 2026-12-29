//! Self-update against a fake release server: a mirror folder with a test
//! key, served over HTTP on 127.0.0.1. The node in these tests has no
//! service manager, so it checks and reports but never replaces itself; the
//! swap and its rollback are unit-tested in `update::swap`.

use std::path::{Path, PathBuf};

use ether::Node;
use ether_config::config::{NetworkKind, NodeConfig};
use ether_config::updates::{UpdateSettings, UpdateSource};
use ether_install::update::source::{self, Upstream};
use ether_install::update::{mirror, stage};
use ether_mesh::node_id;
use ether_release::{Manifest, PublicKey, SigningKey};
use ether_trust::{CertBody, ManualWall, Membership, OwnerKey, Spaces, TrustRoot};
use reqwest::StatusCode;
use serde_json::{Value, json};
use tempfile::TempDir;

const T0: u64 = 1_800_000_000;
const TARGET: &str = "x86_64-unknown-linux-gnu";

pub struct Client {
    http: reqwest::Client,
    base: String,
    cookie: Option<String>,
}

impl Client {
    pub fn new(base: &str) -> Client {
        Client {
            http: reqwest::Client::new(),
            base: base.into(),
            cookie: None,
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
        let status = resp.status();
        let text = resp.text().await.unwrap();
        (status, serde_json::from_str(&text).unwrap_or(Value::Null))
    }
}

/// A `.tar.gz` release archive of `version` for [`TARGET`].
fn archive(dir: &Path, version: &str) {
    let root = ether_release::archive_root(version, TARGET);
    let file =
        std::fs::File::create(dir.join(ether_release::archive_name(version, TARGET))).unwrap();
    let gz = flate2::write::GzEncoder::new(file, flate2::Compression::fast());
    let mut t = tar::Builder::new(gz);
    let mut add = |path: &str, data: &[u8]| {
        let mut h = tar::Header::new_gnu();
        h.set_size(data.len() as u64);
        h.set_mode(0o755);
        h.set_cksum();
        t.append_data(&mut h, format!("{root}/{path}"), data)
            .unwrap();
    };
    add("ether", format!("program {version}").as_bytes());
    add("web/dist/index.html", format!("web {version}").as_bytes());
    add("README.txt", b"not unpacked");
    t.into_inner().unwrap().finish().unwrap();
}

/// Writes a signed release `version` into `<mirror>/v<version>/` and points
/// the channel at it. `edit` may change the manifest before it is signed.
fn publish(mirror: &Path, key: &SigningKey, version: &str, edit: impl FnOnce(&mut Manifest)) {
    let dir = mirror.join(format!("v{version}"));
    std::fs::create_dir_all(&dir).unwrap();
    archive(&dir, version);
    let mut m = ether_release::build_manifest(
        &dir,
        version,
        "2027-01-15T10:00:00Z",
        &format!("https://example.com/notes/{version}"),
    )
    .unwrap();
    edit(&mut m);
    let bytes = m.to_bytes();
    std::fs::write(dir.join(ether_release::MANIFEST), &bytes).unwrap();
    std::fs::write(dir.join(ether_release::SIGNATURE), key.sign(&bytes)).unwrap();
    std::fs::write(
        mirror.join(format!("{}.json", m.channel)),
        json!({ "version": version }).to_string(),
    )
    .unwrap();
}

/// Serves `dir` over HTTP; returns its URL.
pub async fn serve(dir: &Path) -> String {
    let app = axum::Router::new().fallback_service(tower_http::services::ServeDir::new(dir));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    format!("http://{addr}")
}

fn settings(url: &str, keys: &[PublicKey]) -> UpdateSettings {
    UpdateSettings {
        source: UpdateSource::Mirror { url: url.into() },
        keys: keys.iter().map(|k| k.to_string()).collect(),
        ..UpdateSettings::default()
    }
}

fn program(tmp: &TempDir) -> PathBuf {
    let p = tmp.path().join("program");
    std::fs::create_dir_all(p.join("web/dist")).unwrap();
    std::fs::write(p.join("ether"), "program now").unwrap();
    std::fs::write(p.join("web/dist/index.html"), "web now").unwrap();
    p
}

pub async fn start(tmp: &TempDir) -> Node {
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
    cfg.update_program = Some(program(tmp));
    Node::start(&dir, &cfg, Some(member), ManualWall::new(T0))
        .await
        .expect("node starts")
}

#[tokio::test(flavor = "multi_thread")]
async fn owners_set_the_source_and_every_member_sees_the_new_version() {
    let tmp = TempDir::new().unwrap();
    let mirror_dir = tmp.path().join("mirror");
    let (key, _) = SigningKey::generate();
    publish(&mirror_dir, &key, "9.0.0", |_| {});
    let url = serve(&mirror_dir).await;

    let node = start(&tmp).await;
    let base = format!("http://{}", node.http());
    let mut ana = Client::new(&base);
    let (code, _) = node.app().new_claim(true).await.unwrap();
    let (s, me) = ana
        .send("POST", "/claim", Some(json!({"code": code, "name": "Ana"})))
        .await;
    assert_eq!(s, StatusCode::OK, "{me}");
    let (_, inv) = ana.send("POST", "/invites", None).await;
    let mut ben = Client::new(&base);
    let (s, _) = ben
        .send(
            "POST",
            "/claim",
            Some(json!({"code": inv["code"], "name": "Ben"})),
        )
        .await;
    assert_eq!(s, StatusCode::OK);

    // The defaults: the GitHub releases, notify, stable.
    let (s, v) = ben.send("GET", "/deployment/updates", None).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["source"], json!({"kind": "upstream"}));
    assert_eq!(v["policy"], json!({"kind": "notify"}));
    assert_eq!(v["channel"], "stable");

    // Only an owner changes them.
    let patch = json!({
        "source": {"kind": "mirror", "url": url},
        "keys": [key.public().to_string()],
    });
    let (s, _) = ben
        .send("PATCH", "/deployment/updates", Some(patch.clone()))
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let (s, v) = ana
        .send(
            "PATCH",
            "/deployment/updates",
            Some(json!({"keys": ["not a key"]})),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    let (s, v) = ana
        .send(
            "PATCH",
            "/deployment/updates",
            Some(json!({"policy": {"kind": "pinned", "version": "nine"}})),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    let (s, v) = ana.send("PATCH", "/deployment/updates", Some(patch)).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["source"]["url"], url);

    // Any member may check; the node shows the version, and waits.
    let (s, v) = ben.send("POST", "/updates/check", None).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let this = v
        .as_array()
        .unwrap()
        .iter()
        .find(|n| n["name"] == "node-1")
        .unwrap()
        .clone();
    assert_eq!(this["available"], "9.0.0", "{this}");
    assert_eq!(this["notes_url"], "https://example.com/notes/9.0.0");
    assert_eq!(this["state"], "idle");
    assert_eq!(this["supervised"], false);
    assert_eq!(this["error"], Value::Null);
    let (_, list) = ben.send("GET", "/updates", None).await;
    assert_eq!(list[0]["available"], "9.0.0", "{list}");

    // Only an owner updates; with no version given, the newest available.
    let (s, _) = ben.send("POST", "/updates/apply", Some(json!({}))).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let (s, v) = ana.send("POST", "/updates/apply", Some(json!({}))).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["apply"]["version"], "9.0.0");

    // A release signed by a key the deployment does not trust is refused.
    let (other, _) = SigningKey::generate();
    let (s, _) = ana
        .send(
            "PATCH",
            "/deployment/updates",
            Some(json!({"keys": [other.public().to_string()]})),
        )
        .await;
    assert_eq!(s, StatusCode::OK);
    let (_, v) = ben.send("POST", "/updates/check", None).await;
    let this = &v[0];
    assert_eq!(this["state"], "failed", "{this}");
    assert!(
        this["error"].as_str().unwrap().contains("signature"),
        "{this}"
    );
    assert_eq!(this["available"], Value::Null);
    node.stop().await;
}

/// The update settings are in the deployment space. While no node leads it, as
/// in the first seconds of a start, a check is no failed update: the error of
/// the space would stay in Settings until the next check.
#[tokio::test(flavor = "multi_thread")]
async fn a_check_without_a_leader_is_not_a_failed_update() {
    let tmp = TempDir::new().unwrap();
    let node = start(&tmp).await;
    let app = node.app();
    let nobody = ether_lease::Role::Follower { leader: None };
    app.spaces.set_role("deployment", nobody).await;
    let report = app.updater.check_now(app, T0 * 1000).await;
    assert_eq!(report.error, None);
    assert_eq!(report.state, ether_install::update::UpdateState::Idle);
    assert_eq!(report.checked, 0, "it did not ask the source");
    node.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_release_is_staged_only_if_its_archive_matches_the_manifest() {
    let tmp = TempDir::new().unwrap();
    let mirror_dir = tmp.path().join("mirror");
    let (key, _) = SigningKey::generate();
    publish(&mirror_dir, &key, "9.0.0", |_| {});
    let url = serve(&mirror_dir).await;
    let client = reqwest::Client::new();
    let keys = [key.public()];
    let program = program(&tmp);

    let offer = source::check(&client, &settings(&url, &keys), &Upstream::default())
        .await
        .unwrap();
    assert_eq!(offer.manifest.version, "9.0.0");
    assert!(stage::select(&offer, "aarch64-apple-darwin").is_err());
    let staged = stage::stage(&client, &offer, TARGET, &program, "ether")
        .await
        .unwrap();
    assert_eq!(staged, program.join("staged").join("9.0.0"));
    assert_eq!(
        std::fs::read_to_string(staged.join("ether")).unwrap(),
        "program 9.0.0"
    );
    assert_eq!(
        std::fs::read_to_string(staged.join("web/dist/index.html")).unwrap(),
        "web 9.0.0"
    );
    assert!(!staged.join("README.txt").exists());
    assert!(staged.join(stage::READY).exists());

    // A signed manifest whose SHA-256 does not match the archive: nothing
    // is staged, and the download is gone.
    publish(&mirror_dir, &key, "9.0.1", |m| {
        m.artifacts[0].sha256 = "0".repeat(64);
    });
    let offer = source::check(&client, &settings(&url, &keys), &Upstream::default())
        .await
        .unwrap();
    assert_eq!(offer.manifest.version, "9.0.1");
    let err = stage::stage(&client, &offer, TARGET, &program, "ether")
        .await
        .unwrap_err();
    assert!(err.contains("SHA-256"), "{err}");
    let left: Vec<_> = std::fs::read_dir(program.join("staged"))
        .unwrap()
        .flatten()
        .map(|e| e.file_name())
        .collect();
    assert!(left.is_empty(), "{left:?}");

    // A manifest that says the archive is smaller than it is.
    publish(&mirror_dir, &key, "9.0.2", |m| {
        m.artifacts[0].size -= 1;
    });
    let offer = source::check(&client, &settings(&url, &keys), &Upstream::default())
        .await
        .unwrap();
    let err = stage::stage(&client, &offer, TARGET, &program, "ether")
        .await
        .unwrap_err();
    assert!(err.contains("larger"), "{err}");

    // A manifest changed after it was signed.
    let m = mirror_dir.join("v9.0.2").join(ether_release::MANIFEST);
    let text = std::fs::read_to_string(&m).unwrap();
    std::fs::write(&m, text.replace("9.0.2\"", "9.0.3\"")).unwrap();
    let err = source::check(&client, &settings(&url, &keys), &Upstream::default())
        .await
        .unwrap_err();
    assert!(err.contains("signature"), "{err}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_mirror_copies_a_checked_release_and_may_sign_it_again() {
    let tmp = TempDir::new().unwrap();
    let up_dir = tmp.path().join("upstream");
    let (up_key, _) = SigningKey::generate();
    publish(&up_dir, &up_key, "9.0.0", |_| {});
    publish(&up_dir, &up_key, "9.1.0-rc.1", |_| {});
    let url = serve(&up_dir).await;
    let client = reqwest::Client::new();
    let ours = tmp.path().join("ours");
    let (own_key, _) = SigningKey::generate();

    // The source key must be trusted.
    let err = mirror::mirror(
        &client,
        Some(&url),
        &Upstream::default(),
        "9.0.0",
        &ours,
        &[own_key.public()],
        None,
    )
    .await
    .unwrap_err();
    assert!(err.contains("signature"), "{err}");

    // A plain copy keeps the first signature.
    let plain = tmp.path().join("plain");
    let m = mirror::mirror(
        &client,
        Some(&url),
        &Upstream::default(),
        "9.0.0",
        &plain,
        &[up_key.public()],
        None,
    )
    .await
    .unwrap();
    assert_eq!(m.pointers, vec!["stable.json", "preview.json"]);
    let folder = plain.to_string_lossy().into_owned();
    let offer = source::check(
        &client,
        &settings(&folder, &[up_key.public()]),
        &Upstream::default(),
    )
    .await
    .unwrap();
    assert_eq!(offer.manifest.version, "9.0.0");

    // A re-signed copy needs only our key.
    mirror::mirror(
        &client,
        Some(&url),
        &Upstream::default(),
        "9.1.0-rc.1",
        &ours,
        &[up_key.public()],
        Some(&own_key),
    )
    .await
    .unwrap();
    let m = mirror::mirror(
        &client,
        Some(&url),
        &Upstream::default(),
        "9.0.0",
        &ours,
        &[up_key.public()],
        Some(&own_key),
    )
    .await
    .unwrap();
    // The preview pointer stays on the newer preview.
    assert_eq!(m.pointers, vec!["stable.json"]);
    assert!(
        ours.join("v9.0.0")
            .join(format!("{}.upstream", ether_release::SIGNATURE))
            .exists()
    );
    let folder = ours.to_string_lossy().into_owned();
    let mut s = settings(&folder, &[own_key.public()]);
    let offer = source::check(&client, &s, &Upstream::default())
        .await
        .unwrap();
    assert_eq!(offer.manifest.version, "9.0.0");
    s.channel = ether_release::Channel::Preview;
    let offer = source::check(&client, &s, &Upstream::default())
        .await
        .unwrap();
    assert_eq!(offer.manifest.version, "9.1.0-rc.1");
    // The copy stages from the folder.
    let program = program(&tmp);
    let staged = stage::stage(&client, &offer, TARGET, &program, "ether")
        .await
        .unwrap();
    assert_eq!(
        std::fs::read_to_string(staged.join("ether")).unwrap(),
        "program 9.1.0-rc.1"
    );
}
