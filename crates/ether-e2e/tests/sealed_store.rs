//! The encryption of the stores in the bucket (`crates/ether-keys/src/store_key.rs`): the
//! upgrade of a clear store, a second node, and nodes without the key.
//!
//! Real nodes of one deployment run in this process, on one shared folder
//! and a loopback mesh. A restore from a backup is in restore.rs. Each wait
//! is on observable state; its time limit is only a guard.

use std::path::PathBuf;
use std::time::Duration;

use data_encoding::{BASE64, HEXLOWER};
use ether::Node;
use ether_checkpoints::Scope;
use ether_core::checkpoint::CheckpointKey;
use ether_data::model::DEPLOYMENT;
use ether_data::types::Project;
use ether_keys::store_key::PIN;
use ether_mesh::node_id;
use ether_runner_protocol::Down;
use ether_trust::{CertBody, ManualWall, Membership, OwnerKey, Spaces, TrustRoot};
use serde_json::json;
use tempfile::TempDir;

use crate::nodeloss::until;
use crate::test_node;

const T0: u64 = 1_800_000_000;
const DEP: &str = "dep-1";
const SPACE: &str = "default";
const MARK: &str = "PLAIN-TEXT-MARK";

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

    async fn start(&self, name: &str, key: Option<u8>, seal: Option<bool>) -> Node {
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
                .certify(&CertBody::new(DEP, &id, name, Spaces::All, T0)),
        };
        let mut cfg = test_node::config(self.dir("store"), vec![SPACE.into()]);
        cfg.slots = 0;
        cfg.space_lease_ms = 3_000;
        // As a container: the key comes from the settings or from a node.
        cfg.make_checkpoint_key = false;
        cfg.checkpoint_key = key.map(|b| CheckpointKey::try_from(BASE64.encode(&[b; 32])).unwrap());
        cfg.seal_store = seal;
        Node::start(&dir, &cfg, Some(member), ManualWall::new(T0))
            .await
            .expect("node starts")
    }

    fn has_pin(&self) -> bool {
        self.dir("store").join(format!("{PIN}.obj")).exists()
    }

    /// The objects of the store that show [`MARK`].
    fn showing(&self) -> Vec<String> {
        let forms = [MARK.to_string(), HEXLOWER.encode(MARK.as_bytes())];
        let mut out = Vec::new();
        for f in std::fs::read_dir(self.dir("store")).unwrap() {
            let p = f.unwrap().path();
            // A node that runs replaces and deletes files meanwhile.
            let Ok(data) = std::fs::read(&p) else {
                continue;
            };
            let shows = |f: &String| data.windows(f.len()).any(|w| w == f.as_bytes());
            if forms.iter().any(shows) {
                out.push(p.file_name().unwrap().to_string_lossy().into_owned());
            }
        }
        out
    }
}

fn project(id: &str) -> Project {
    serde_json::from_value(json!({
        "id": id, "space": SPACE, "name": MARK, "key": "BIL", "host": "github",
        "repo": "acme/billing", "default_branch": "main",
        "acts_as": {"kind": "owner", "person": "p-1"}, "members": ["p-1"],
        "next_item": 1, "created": 1
    }))
    .unwrap()
}

async fn ids(n: &Node) -> Vec<String> {
    let all = n.app().spaces.every::<Project>(SPACE, None).await.unwrap();
    let mut ids: Vec<String> = all.into_iter().map(|p| p.id).collect();
    ids.sort();
    ids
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

async fn save_file(n: &Node) -> String {
    let data = BASE64.encode(MARK.as_bytes());
    match scope()
        .on_put(&n.app().step_files, "c".into(), false, &data)
        .await
    {
        Down::FileRef { r#ref: Some(r), .. } => r,
        other => panic!("{other:?}"),
    }
}

async fn read_file(n: &Node, r: &str) -> Result<Vec<u8>, String> {
    match scope().on_get(&n.app().step_files, "c".into(), r).await {
        Down::FileData { data, error, .. } => data
            .map(|d| BASE64.decode(d.as_bytes()).unwrap())
            .ok_or_else(|| error.unwrap()),
        other => panic!("{other:?}"),
    }
}

async fn leads(n: &Node) {
    until("the lead of the spaces", || async {
        n.app().spaces.leads(SPACE) && n.app().spaces.leads(DEPLOYMENT)
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_clear_store_is_sealed_after_the_upgrade_and_loses_nothing() {
    let w = World::new();
    // The store as before the upgrade.
    let a = w.start("node-a", Some(7), Some(false)).await;
    leads(&a).await;
    a.app().spaces.put(SPACE, &project("pr-1")).await.unwrap();
    let file = save_file(&a).await;
    a.stop().await;
    assert!(!w.has_pin());
    assert!(w.showing().len() >= 2, "{:?}", w.showing());

    // Nothing to set, and no new write: the objects are replaced.
    let a = w.start("node-a", Some(7), None).await;
    leads(&a).await;
    assert!(w.has_pin());
    until("the end of the clear objects", || async {
        w.showing().is_empty()
    })
    .await;
    assert_eq!(ids(&a).await, ["pr-1"]);
    assert_eq!(read_file(&a, &file).await.unwrap(), MARK.as_bytes());
    a.app().spaces.put(SPACE, &project("pr-2")).await.unwrap();
    let file2 = save_file(&a).await;
    a.stop().await;
    assert_eq!(w.showing(), [""; 0]);

    // The switch does not open it again, and a restart reads all of it.
    let a = w.start("node-a", Some(7), Some(false)).await;
    leads(&a).await;
    assert_eq!(ids(&a).await, ["pr-1", "pr-2"]);
    assert_eq!(read_file(&a, &file2).await.unwrap(), MARK.as_bytes());
    a.app().spaces.put(SPACE, &project("pr-3")).await.unwrap();
    a.stop().await;
    assert_eq!(w.showing(), [""; 0]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_second_node_goes_on_with_the_sealed_store() {
    let w = World::new();
    let a = w.start("node-a", Some(7), None).await;
    leads(&a).await;
    a.app().spaces.put(SPACE, &project("pr-1")).await.unwrap();
    let file = save_file(&a).await;
    // It has no key of its own: it gets the one of the other node.
    let b = w.start("node-b", None, None).await;
    assert_eq!(ids(&b).await, ["pr-1"]);
    a.stop().await;
    leads(&b).await;
    assert_eq!(ids(&b).await, ["pr-1"]);
    assert_eq!(read_file(&b, &file).await.unwrap(), MARK.as_bytes());
    b.app().spaces.put(SPACE, &project("pr-2")).await.unwrap();
    b.stop().await;
    assert_eq!(w.showing(), [""; 0]);
    let a = w.start("node-a", Some(7), None).await;
    leads(&a).await;
    assert_eq!(ids(&a).await, ["pr-1", "pr-2"]);
    a.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_node_without_the_key_leads_nothing_until_it_has_it() {
    let w = World::new();
    let a = w.start("node-a", Some(7), None).await;
    leads(&a).await;
    a.app().spaces.put(SPACE, &project("pr-1")).await.unwrap();
    a.stop().await;

    // Alone, with no key: no lead, a clear reason, and no write.
    let b = w.start("node-b", None, None).await;
    let e = b.app().spaces.every::<Project>(SPACE, None).await;
    let e = e.unwrap_err().to_string();
    assert!(e.contains("the store is encrypted"), "{e}");
    let e = b.app().spaces.put(SPACE, &project("pr-x")).await;
    assert!(e.is_err());
    let data = BASE64.encode(MARK.as_bytes());
    let put = scope()
        .on_put(&b.app().step_files, "c".into(), false, &data)
        .await;
    assert!(matches!(put, Down::FileRef { r#ref: None, .. }), "{put:?}");
    assert!(!b.app().spaces.leads(SPACE));

    // The node with the key comes back and leads at once: the other one
    // holds no lease. It answers through it, then gets the key from it, and
    // leads when it is alone again.
    let a = w.start("node-a", Some(7), None).await;
    leads(&a).await;
    until("an answer through the leader", || async {
        b.app().spaces.every::<Project>(SPACE, None).await.is_ok()
    })
    .await;
    until("the key of the other node", || async {
        b.app().spaces.roles.lock().unwrap().contains_key(SPACE)
    })
    .await;
    a.stop().await;
    tokio::time::timeout(Duration::from_secs(60), leads(&b))
        .await
        .expect("the lead in time");
    assert_eq!(ids(&b).await, ["pr-1"]);
    b.stop().await;
    assert_eq!(w.showing(), [""; 0]);
}
