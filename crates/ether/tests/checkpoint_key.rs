//! The key that seals saved secret files (docs/design/step-files.md, "The
//! key"): each node of a deployment gets it with no hand work.
//!
//! Real nodes of one deployment run in this process, on one shared referee
//! and bucket folder and a loopback mesh. The races of the record itself are
//! unit tests in `src/checkpoint_key.rs`.
//!
//! Each wait is on observable state; its time limit is only a guard.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use data_encoding::{BASE64, HEXLOWER};
use ether::Node;
use ether::checkpoint_key::{FILE, RECORD};
use ether::runner_protocol::Down;
use ether::step_files::Scope;
use ether_config::checkpoint::CheckpointKey;
use ether_config::config::{NetworkKind, NodeConfig};
use ether_core::seal::{Key, id_of};
use ether_data::model::DEPLOYMENT;
use ether_mesh::node_id;
use ether_trust::{CertBody, ManualWall, Membership, OwnerKey, Spaces, TrustRoot};
use serde_json::{Value, json};
use tempfile::TempDir;

const T0: u64 = 1_800_000_000;
const DEP: &str = "dep-1";
const GUARD: Duration = Duration::from_secs(60);
const SECRET: &[u8] = b"TOKEN=s3cret";

struct World {
    tmp: TempDir,
    owner: OwnerKey,
}

impl World {
    fn new() -> World {
        World {
            tmp: TempDir::new().unwrap(),
            owner: OwnerKey::generate(),
        }
    }

    fn dir(&self, name: &str) -> PathBuf {
        self.tmp.path().join(name)
    }

    async fn start(&self, name: &str) -> Node {
        self.start_with(name, Spaces::All, |_| {}).await
    }

    async fn start_with(
        &self,
        name: &str,
        spaces: Spaces,
        edit: impl FnOnce(&mut NodeConfig),
    ) -> Node {
        let dir = self.dir(name);
        std::fs::create_dir_all(&dir).unwrap();
        let id = node_id(&dir).unwrap().to_string();
        let member = Membership {
            trust: TrustRoot {
                deployment: DEP.into(),
                owners: vec![self.owner.id()],
            },
            cert: self
                .owner
                .certify(&CertBody::new(DEP, &id, name, spaces, T0)),
        };
        let mut cfg = NodeConfig::new(
            self.dir("referee"),
            vec!["default".into()],
            NetworkKind::Direct,
        );
        cfg.http = "127.0.0.1:0".into();
        cfg.slots = 0;
        cfg.space_lease_ms = 3_000;
        edit(&mut cfg);
        Node::start(&dir, &cfg, Some(member), ManualWall::new(T0))
            .await
            .expect("node starts")
    }

    fn record(&self) -> Value {
        let store = ether_lease::FolderStore::new(self.dir("referee")).unwrap();
        let (data, _) = store.get_blocking(RECORD).unwrap().expect("a record");
        serde_json::from_slice(&data).unwrap()
    }
}

async fn key(node: &Node) -> Option<Key> {
    node.app().checkpoint_keys.seal_key().await.unwrap()
}

/// Waits until `node` can seal, and gives its key.
async fn has_key(node: &Node) -> Key {
    let end = Instant::now() + GUARD;
    loop {
        if let Some(k) = key(node).await {
            return k;
        }
        assert!(Instant::now() < end, "no key came");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

fn scope() -> Scope {
    Scope {
        deployment: DEP.into(),
        space: "default".into(),
        thread: "t-1".into(),
        owner: "person:ana".into(),
        meter: Default::default(),
    }
}

async fn save(node: &Node, data: &[u8]) -> Result<String, String> {
    let data = BASE64.encode(data);
    match scope().on_put(node.app(), "c".into(), true, &data).await {
        Down::FileRef { r#ref, error, .. } => r#ref.ok_or_else(|| error.unwrap()),
        other => panic!("{other:?}"),
    }
}

async fn read(node: &Node, r: &str) -> Result<Vec<u8>, String> {
    match scope().on_get(node.app(), "c".into(), r).await {
        Down::FileData { data, error, .. } => match data {
            Some(d) => Ok(BASE64.decode(d.as_bytes()).unwrap()),
            None => Err(error.unwrap()),
        },
        other => panic!("{other:?}"),
    }
}

/// Every file under `dir`.
fn files(dir: &Path, out: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(dir).unwrap() {
        let p = e.unwrap().path();
        match p.is_dir() {
            true => files(&p, out),
            false => out.push(p),
        }
    }
}

/// No file of the bucket and the referee has the key in it. Only after the
/// nodes stopped: a node that runs replaces files while this reads them.
fn not_in_the_bucket(w: &World, key: &Key) {
    let mut all = Vec::new();
    files(&w.dir("referee"), &mut all);
    assert!(!all.is_empty());
    let forms = [
        key.to_vec(),
        BASE64.encode(key).into_bytes(),
        HEXLOWER.encode(key).into_bytes(),
    ];
    for p in all {
        let data = std::fs::read(&p).unwrap();
        for f in &forms {
            assert!(!data.windows(f.len()).any(|w| w == f), "{}", p.display());
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn two_new_nodes_that_start_together_share_one_key() {
    let w = World::new();
    let (a, b) = tokio::join!(w.start("node-a"), w.start("node-b"));
    let k = has_key(&a).await;
    assert_eq!(has_key(&b).await, k);
    let keys = w.record()["keys"].as_array().unwrap().clone();
    assert_eq!(keys.len(), 1, "{keys:?}");
    assert_eq!(keys[0]["id"], id_of(&k));
    // What one saves the other opens.
    let r = save(&a, SECRET).await.unwrap();
    assert_eq!(read(&b, &r).await.unwrap(), SECRET);
    a.stop().await;
    b.stop().await;
    not_in_the_bucket(&w, &k);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_node_gets_the_key_and_keeps_it_over_a_restart() {
    let w = World::new();
    let a = w.start("node-a").await;
    let k = key(&a).await.expect("made at the first start");
    let r = save(&a, SECRET).await.unwrap();

    let b = w.start("node-b").await;
    assert_eq!(has_key(&b).await, k);
    assert_eq!(read(&b, &r).await.unwrap(), SECRET);
    a.stop().await;
    b.stop().await;

    // Alone, after a restart, with no node to ask.
    let b = w.start("node-b").await;
    assert_eq!(key(&b).await, Some(k));
    assert_eq!(read(&b, &r).await.unwrap(), SECRET);
    b.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_node_waits_for_the_key_while_the_nodes_that_have_it_are_away() {
    let w = World::new();
    let a = w.start("node-a").await;
    let k = key(&a).await.unwrap();
    a.stop().await;

    // It works as a node with no key: it saves no secret file, and it makes
    // no second key.
    let b = w.start("node-b").await;
    assert_eq!(key(&b).await, None);
    assert_eq!(save(&b, SECRET).await, Err("no_key".into()));
    assert_eq!(w.record()["keys"].as_array().unwrap().len(), 1);

    let a = w.start("node-a").await;
    assert_eq!(has_key(&b).await, k);
    a.stop().await;
    b.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_deployment_with_a_key_of_its_own_keeps_it() {
    // The key as every version derived it from ETHER_CHECKPOINT_KEY: files
    // of an older version open with it.
    let old = "31058ffc05d1830ced6cb1b290ba1ccd92557444840ef999bacaf8fe45f72c1a";
    let w = World::new();
    let a = w
        .start_with("node-a", Spaces::All, |c| {
            let text = BASE64.encode(&[7; 32]);
            c.checkpoint_key = Some(CheckpointKey::try_from(text).unwrap());
        })
        .await;
    let k = key(&a).await.unwrap();
    assert_eq!(HEXLOWER.encode(&k), old);
    // It makes none, and does not write the setting to a second place.
    assert!(!w.dir("node-a").join(FILE).exists());
    // A node with no setting gets the same key.
    let b = w.start("node-b").await;
    assert_eq!(has_key(&b).await, k);
    a.stop().await;
    b.stop().await;
    not_in_the_bucket(&w, &k);
}

/// Asks `to` for the key with `id` as `from`, over the mesh.
async fn ask(from: &Node, to: &Node, id: &str) -> Result<Vec<u8>, String> {
    from.mesh()
        .learn(to.mesh().id(), &to.mesh().signed_cert(), &to.mesh().addr())
        .map_err(|e| e.to_string())?;
    let body = serde_json::to_vec(&json!({"checkpoint_key": id})).unwrap();
    let call = from.mesh().app_call(to.mesh().id(), DEPLOYMENT, body);
    call.await.map_err(|e| e.to_string())
}

#[tokio::test(flavor = "multi_thread")]
async fn only_a_full_member_of_the_deployment_gets_the_key() {
    let w = World::new();
    let a = w.start("node-a").await;
    let k = key(&a).await.unwrap();
    let id = id_of(&k);

    // A member gets it.
    let b = w.start("node-b").await;
    assert_eq!(ask(&b, &a, &id).await.unwrap(), k.to_vec());

    // A member that is limited to a space does not, and it still runs.
    let some = Spaces::Only(vec!["default".into()]);
    let c = w.start_with("node-c", some, |_| {}).await;
    let err = ask(&c, &a, &id).await.unwrap_err();
    assert!(err.contains("limited to some spaces"), "{err}");
    assert_eq!(key(&c).await, None);

    // A node that the owner removed does not: the mesh refuses the call.
    let gone = w.owner.remove(DEP, &b.mesh().id().to_string(), T0);
    assert_eq!(a.mesh().apply_removals(&[gone]).unwrap(), 1);
    ask(&b, &a, &id).await.unwrap_err();

    // Neither does a node of another deployment, with the same store.
    let other = World {
        tmp: TempDir::new().unwrap(),
        owner: OwnerKey::generate(),
    };
    let x = other.start("node-x").await;
    ask(&x, &a, &id).await.unwrap_err();
    for n in [a, b, c, x] {
        n.stop().await;
    }
}
