//! A deployment comes back from a backup (docs/deploy-azure.md, "Restore a
//! deployment from a backup", and docs/install.md).
//!
//! The backup is what the documented steps copy: the store folder, the
//! recovery key, and the key that encrypts the store. The restored deployment
//! is a new node with a new key, a new data folder and a store at another
//! place. The old node and the old store are gone.
//!
//! The test plays the runner of each run, as in nodeloss.rs. Each wait is on
//! observable state; its time limit is only a guard.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use data_encoding::{BASE64, HEXLOWER};
use ether::Node;
use ether_checkpoints::Scope;
use ether_data::model::DEPLOYMENT;
use ether_data::types::Project;
use ether_keys::checkpoint_key::FILE;
use ether_lease::Role;
use ether_mesh::node_id;
use ether_runner_protocol::Down;
use ether_sandbox::harness::SandboxKind;
use ether_sandbox::sandbox::SandboxGroup;
use ether_sandbox::sandbox::fake::FakeGroup;
use ether_trust::{CertBody, ManualWall, Membership, OwnerKey, Recovery, Spaces, TrustRoot};
use reqwest::StatusCode;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::sync::mpsc;

use crate::nodeloss::{Created, Half, Log, S3, Spy, next_create, runner, shipped, until};
use crate::test_node;

/// Long enough that the bytes of a sealed object never hold it by chance.
const NAME: &str = "Ana of the backup";
const T0: u64 = 1_800_000_000;
const DEP: &str = "dep-1";
const SPACE: &str = "default";
const SECRET: &[u8] = b"TOKEN=s3cret";
const PLAIN: &[u8] = b"a file that no commit has";
const API_KEY: &str = "sk-restore-test";

struct World {
    tmp: TempDir,
    owner: OwnerKey,
    trust: TrustRoot,
    /// The recovery key as the owner keeps it: a line of text.
    recovery: String,
    /// The store is encrypted (with the key that the first node makes).
    seal: bool,
}

type Creates = mpsc::UnboundedReceiver<Created>;

impl World {
    fn new(seal: bool) -> World {
        let (owner, second) = (OwnerKey::generate(), OwnerKey::generate());
        let trust = TrustRoot {
            deployment: DEP.into(),
            owners: vec![owner.id(), second.id()],
        };
        World {
            tmp: TempDir::new().unwrap(),
            owner,
            recovery: Recovery::new(trust.clone(), &second).to_string(),
            trust,
            seal,
        }
    }

    fn dir(&self, name: &str) -> PathBuf {
        self.tmp.path().join(name)
    }

    /// Starts node `name` on the store folder `store`, with a certificate
    /// from `key` and a sandbox group of its own.
    async fn start(
        &self,
        name: &str,
        store: &str,
        trust: &TrustRoot,
        key: &OwnerKey,
    ) -> (Node, Creates) {
        let (node, creates) = self.start_only(name, store, trust, key).await;
        // The spaces open while the node starts; after a crash the old
        // leases run out first.
        until("the lead of the shared spaces", || async {
            node.app().spaces.leads(SPACE) && node.app().spaces.leads(DEPLOYMENT)
        })
        .await;
        (node, creates)
    }

    async fn start_only(
        &self,
        name: &str,
        store: &str,
        trust: &TrustRoot,
        key: &OwnerKey,
    ) -> (Node, Creates) {
        let dir = self.dir(name);
        std::fs::create_dir_all(&dir).unwrap();
        let id = node_id(&dir).unwrap().to_string();
        let member = Membership {
            trust: trust.clone(),
            cert: key.certify(&CertBody::new(DEP, &id, name, Spaces::All, T0)),
        };
        // Turns the runner path on; the test plays the runner.
        std::fs::write(dir.join("host-runner.json"), r#"["test-runner"]"#).unwrap();
        let mut cfg = test_node::config(self.dir(store), vec![SPACE.into()]);
        cfg.slots = 1;
        cfg.sandbox = SandboxKind::Host;
        cfg.space_lease_ms = 3_000;
        cfg.seal_store = self.seal.then_some(true);
        let (created, creates) = mpsc::unbounded_channel();
        let group: Arc<dyn SandboxGroup> = Arc::new(Spy {
            fake: FakeGroup::new(SandboxKind::Host, 4),
            created,
        });
        let node = Node::start_with_group(&dir, &cfg, Some(member), ManualWall::new(T0), group)
            .await
            .expect("node starts");
        (node, creates)
    }

    async fn first(&self, name: &str, store: &str) -> (Node, Creates) {
        self.start(name, store, &self.trust, &self.owner).await
    }
}

/// The names and the content of a store folder, without the records that a
/// node writes about itself.
fn content(dir: &Path) -> Vec<(String, Vec<u8>)> {
    let files = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap());
    let mut all: Vec<_> = files
        .map(|e| (e.file_name().into_string().unwrap(), e.path()))
        .filter(|(n, _)| n.ends_with(".obj"))
        .filter(|(n, _)| !n.starts_with("nodes~") && !n.starts_with("checkpoint-key"))
        .map(|(n, p)| (n, std::fs::read(p).unwrap()))
        .collect();
    all.sort();
    all
}

/// The copy of a store folder, as `cp -r` makes it. The last write of a node
/// that died can still end here, on a thread that no abort stops: its
/// temporary file is then gone, and only that file may be.
fn copy(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap() {
        let e = e.unwrap();
        assert!(e.file_type().unwrap().is_file(), "a store folder is flat");
        match std::fs::copy(e.path(), to.join(e.file_name())) {
            Ok(_) => {}
            Err(x) if x.kind() == std::io::ErrorKind::NotFound && !e.path().exists() => {}
            Err(x) => panic!("{}: {x}", e.path().display()),
        }
    }
}

struct Client {
    http: reqwest::Client,
    base: String,
    cookie: String,
}

impl Client {
    /// Signs in with a code from the node, as `ether claim` gives it.
    async fn claim(node: &Node, name: &str) -> Client {
        let (code, _) = node.app().new_claim(true).await.unwrap();
        let base = format!("http://{}/api/v1", node.http());
        let http = reqwest::Client::new();
        let resp = http
            .post(format!("{base}/claim"))
            .json(&json!({"code": code, "name": name}))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let cookie = resp.headers()["set-cookie"].to_str().unwrap();
        let cookie = cookie.split(';').next().unwrap().to_string();
        Client { http, base, cookie }
    }

    fn on(&self, node: &Node) -> Client {
        Client {
            http: self.http.clone(),
            base: format!("http://{}/api/v1", node.http()),
            cookie: self.cookie.clone(),
        }
    }

    async fn ok(&self, method: &str, path: &str, body: Option<Value>) -> Value {
        let url = format!("{}{path}", self.base);
        let mut req = self
            .http
            .request(method.parse().unwrap(), url)
            .header("cookie", &self.cookie);
        if let Some(b) = body {
            req = req.json(&b);
        }
        let resp = req.send().await.unwrap();
        let status = resp.status();
        let text = resp.text().await.unwrap();
        assert!(status.is_success(), "{method} {path}: {status} {text}");
        serde_json::from_str(&text).unwrap_or(Value::Null)
    }
}

/// The run that waits for a sandbox gets one, and its runner plays the turn
/// to the end. The answer: what the runner got.
async fn play(client: &Client, thread: &str, creates: &mut Creates) -> Log {
    let c = next_create(creates).await;
    let log = Log::default();
    let r = tokio::spawn(runner(c.spec, log.clone(), Half::Second));
    until("the end of the run", || async {
        let v = client.ok("GET", thread, None).await;
        assert_ne!(v["run"]["state"], "failed", "{v:#}");
        v["run"]["state"] == "done"
    })
    .await;
    r.abort();
    log
}

fn bodies(thread: &Value) -> Vec<&str> {
    let all = thread["messages"].as_array().unwrap();
    all.iter().map(|m| m["body"].as_str().unwrap()).collect()
}

fn project(id: &str, person: &str) -> Project {
    serde_json::from_value(json!({
        "id": id, "space": SPACE, "name": id, "key": "BIL", "host": "github",
        "repo": "acme/billing", "default_branch": "main",
        "acts_as": {"kind": "owner", "person": person}, "members": [person],
        "next_item": 1, "created": 1
    }))
    .unwrap()
}

fn scope() -> Scope {
    Scope {
        deployment: DEP.into(),
        space: SPACE.into(),
        thread: "th-1".into(),
        owner: "person:ana".into(),
        meter: Default::default(),
    }
}

async fn read_file(node: &Node, r: &str) -> Result<Vec<u8>, String> {
    match scope().on_get(&node.app().step_files, "c".into(), r).await {
        Down::FileData { data, error, .. } => data
            .map(|d| BASE64.decode(d.as_bytes()).unwrap())
            .ok_or_else(|| error.unwrap()),
        other => panic!("{other:?}"),
    }
}

fn epoch(node: &Node, space: &str) -> u64 {
    match node.app().spaces.roles.lock().unwrap().get(space) {
        Some(Role::Leader { epoch }) => *epoch,
        other => panic!("{space}: {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_backup_starts_an_empty_deployment_on_a_new_node() {
    let w = World::new(true);
    let (a, mut creates) = w.first("node-a", "store").await;
    let ana = Client::claim(&a, NAME).await;
    let me = ana.ok("GET", "/me", None).await["person"].clone();
    let (person, space) = (me["id"].as_str().unwrap(), me["space"].as_str().unwrap());

    // The data: models (one with a key), a project in the team space, a
    // thread with a finished run in the personal space, a secret file.
    ana.ok(
        "POST",
        "/backends",
        Some(json!({"name": "Echo", "kind": "echo", "models": ["echo"], "default_model": "echo"})),
    )
    .await;
    let keyed = ana
        .ok(
            "POST",
            "/backends",
            Some(
                json!({"name": "Keyed", "kind": "openai", "models": ["m"], "default_model": "m",
                "secret": API_KEY}),
            ),
        )
        .await;
    let keyed = keyed["id"].as_str().unwrap();
    let p = project("pr-1", person);
    a.app().spaces.put(SPACE, &p).await.unwrap();
    let t = ana
        .ok("POST", "/threads", Some(json!({"text": "Write the notes"})))
        .await;
    let thread = format!("/s/{space}/threads/{}", t["thread"]["id"].as_str().unwrap());
    play(&ana, &thread, &mut creates).await;
    let before = ana.ok("GET", &thread, None).await;
    let data = BASE64.encode(SECRET);
    let put = scope()
        .on_put(&a.app().step_files, "c".into(), true, &data)
        .await;
    let Down::FileRef {
        r#ref: Some(file), ..
    } = put
    else {
        panic!("{put:?}")
    };
    let put = scope()
        .on_put(
            &a.app().step_files,
            "c".into(),
            false,
            &BASE64.encode(PLAIN),
        )
        .await;
    let Down::FileRef {
        r#ref: Some(plain), ..
    } = put
    else {
        panic!("{put:?}")
    };
    let epochs = [DEPLOYMENT, SPACE, space].map(|s| (s, epoch(&a, s)));

    // The backup: the node stops, then a copy of the store and of the key
    // for secret files. The old node is off and the old store is gone.
    let old_id = a.app().node_id.clone();
    a.stop().await;
    copy(&w.dir("store"), &w.dir("backup"));
    // The store shows none of it: not the chat, the names, the model's key
    // or the files.
    let backup = content(&w.dir("backup"));
    assert!(backup.iter().any(|(n, _)| n.contains("~log~")));
    let needles = [API_KEY, "Write the notes", "I wrote", NAME, "acme/billing"];
    for n in needles
        .into_iter()
        .chain([SECRET, PLAIN].map(|b| std::str::from_utf8(b).unwrap()))
    {
        // The fence object holds its data in hex.
        let forms = [
            n.to_string(),
            HEXLOWER.encode(n.as_bytes()),
            BASE64.encode(n.as_bytes()),
        ];
        for (name, data) in &backup {
            for f in &forms {
                let shows = data.windows(f.len()).any(|w| w == f.as_bytes());
                assert!(!shows, "{name} shows {n}");
            }
        }
    }
    std::fs::create_dir_all(w.dir("node-b")).unwrap();
    std::fs::copy(w.dir("node-a").join(FILE), w.dir("node-b").join(FILE)).unwrap();
    std::fs::remove_dir_all(w.dir("store")).unwrap();

    // The restore: an empty place gets the copy, and the recovery key signs
    // a new node.
    copy(&w.dir("backup"), &w.dir("new-store"));
    let recovery: Recovery = w.recovery.parse().unwrap();
    let key = recovery.key().unwrap();

    // Without the key: the node runs and says why it serves nothing. It
    // changes nothing in the store.
    copy(&w.dir("backup"), &w.dir("no-key-store"));
    let (x, _creates) = w
        .start_only("node-x", "no-key-store", &recovery.trust, &key)
        .await;
    let Err(e) = x.app().deployment().await else {
        panic!("a store without the key")
    };
    assert!(e.to_string().contains("the store is encrypted"), "{e}");
    assert!(x.app().spaces.roles.lock().unwrap().is_empty());
    x.stop().await;
    assert_eq!(content(&w.dir("no-key-store")), backup);

    let (b, mut creates) = w.start("node-b", "new-store", &recovery.trust, &key).await;
    assert_ne!(b.app().node_id, old_id);
    // The old node released its leases, so the new one leads at the next
    // epoch.
    for (s, e) in &epochs[..2] {
        assert_eq!(epoch(&b, s), e + 1, "{s}");
    }

    // The owner: the session from before, and a new sign-in as the same
    // person.
    let ana = ana.on(&b);
    assert_eq!(ana.ok("GET", "/me", None).await["person"]["id"], person);
    let again = Client::claim(&b, NAME).await;
    let me = again.ok("GET", "/me", None).await["person"].clone();
    assert_eq!(me["id"], person);
    assert_eq!(me["owner"], true);

    // The shared data and the secrets.
    let projects = ana.ok("GET", "/projects", None).await;
    assert!(projects.to_string().contains("acme/billing"), "{projects}");
    let secret = b.app().secret(keyed).await.unwrap();
    assert_eq!(secret.as_deref(), Some(API_KEY));
    assert_eq!(read_file(&b, &file).await.unwrap(), SECRET);
    assert_eq!(read_file(&b, &plain).await.unwrap(), PLAIN);

    // The personal space stays closed on a node that its person did not
    // choose. Ana chooses the new node.
    b.sync_people().await.unwrap();
    assert!(!b.app().spaces.leads(space));
    let new_id = b.app().node_id.clone();
    ana.ok("PUT", &format!("/me/space-nodes/{new_id}"), None)
        .await;
    b.sync_people().await.unwrap();
    assert_eq!(epoch(&b, space), epochs[2].1 + 1);
    let v = ana.ok("GET", &thread, None).await;
    assert_eq!(v["messages"], before["messages"]);
    assert_eq!(v["steps"], before["steps"]);
    assert_eq!(v["run"]["state"], "done");

    // A new message in the old thread runs, from the saved session.
    ana.ok(
        "POST",
        &format!("{thread}/messages"),
        Some(json!({"text": "And now?"})),
    )
    .await;
    let log = play(&ana, &thread, &mut creates).await;
    assert_eq!(log.of("stage")[0]["session"]["data"], S3);
    let v = ana.ok("GET", &thread, None).await;
    let done = "I wrote `notes.md`.";
    assert_eq!(bodies(&v), ["Write the notes", done, "And now?", done]);
    assert_eq!(v["run"]["holder"], new_id);
    b.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_older_copy_and_a_copy_after_a_crash_both_start() {
    let w = World::new(false);
    let (a, _creates) = w.first("node-a", "store").await;
    Client::claim(&a, "Ana").await;
    let put = async |n: &Node, id: &str| {
        n.app()
            .spaces
            .put(SPACE, &project(id, "p-1"))
            .await
            .unwrap()
    };
    let ids = async |n: &Node| {
        let all = n.app().spaces.every::<Project>(SPACE, None).await.unwrap();
        let mut ids: Vec<String> = all.into_iter().map(|p| p.id).collect();
        ids.sort();
        ids
    };
    put(&a, "pr-1").await;
    a.stop().await;
    copy(&w.dir("store"), &w.dir("older"));

    // Work after the older copy; then the node dies with its leases held.
    let (a, _creates) = w.first("node-a", "store").await;
    put(&a, "pr-2").await;
    shipped(&a, SPACE).await;
    shipped(&a, DEPLOYMENT).await;
    a.abort().await;
    copy(&w.dir("store"), &w.dir("crashed"));

    // The older copy: the state of its time, and it takes new writes, also
    // after a restart. No key for secret files came with it, so it saves
    // none and starts all the same.
    let (b, _creates) = w.first("node-b", "older").await;
    assert_eq!(ids(&b).await, ["pr-1"]);
    let data = BASE64.encode(SECRET);
    match scope()
        .on_put(&b.app().step_files, "c".into(), true, &data)
        .await
    {
        Down::FileRef { r#ref, error, .. } => {
            assert_eq!((r#ref, error.as_deref()), (None, Some("no_key")));
        }
        other => panic!("{other:?}"),
    }
    put(&b, "pr-3").await;
    b.stop().await;
    let (b, _creates) = w.first("node-b", "older").await;
    assert_eq!(ids(&b).await, ["pr-1", "pr-3"]);
    b.stop().await;

    // The copy after the crash: the new node leads once the old leases ran
    // out, with every shipped write.
    let (c, _creates) = w.first("node-c", "crashed").await;
    assert_eq!(ids(&c).await, ["pr-1", "pr-2"]);
    c.stop().await;
}
