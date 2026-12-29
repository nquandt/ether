//! Two copies of one node in a container, in an update: while the old one
//! works, the new one leaves a lease that another node released (#239). A
//! test of its own process, because `update::set_supervisor` is for the whole
//! process.

use ether::Node;
use ether_config::config::{NetworkKind, NodeConfig};
use ether_lease::{Cond, FolderStore, LeaseRecord, ObjectStore};
use ether_mesh::node_id;
use ether_trust::{CertBody, ManualWall, Membership, OwnerKey, Spaces, TrustRoot};
use serde_json::{Value, json};
use tempfile::TempDir;

const T0: u64 = 1_800_000_000;
const LEASE: &str = "spaces/default/lease";

#[tokio::test(flavor = "multi_thread")]
async fn a_new_copy_waits_for_the_old_one_with_a_released_lease() {
    ether_install::update::set_supervisor(ether_install::update::Supervisor::Image);
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path().join("node-1");
    let owner = OwnerKey::generate();
    let id = node_id(&dir).unwrap().to_string();
    let body = CertBody::new("dep-1", &id, "node-1", Spaces::All, T0);
    let member = Membership {
        trust: TrustRoot {
            deployment: "dep-1".into(),
            owners: vec![owner.id()],
        },
        cert: owner.certify(&body),
    };
    let store = tmp.path().join("referee");
    let mut cfg = NodeConfig::new(store.clone(), vec!["default".into()], NetworkKind::Direct);
    cfg.http = "127.0.0.1:0".into();
    cfg.slots = 0;
    // The lease does not run out in this test.
    cfg.space_lease_ms = 3_600_000;

    // The old copy runs, and another node just released its lease.
    let referee = FolderStore::new(store).unwrap();
    let copies = ether::handover::copies_key(&id);
    let old = json!({"instance": "the-old-copy", "started": 1});
    let raw = serde_json::to_vec(&json!([old])).unwrap();
    referee.put(&copies, &raw, Cond::IfAbsent).await.unwrap();
    let released = LeaseRecord {
        holder: "another-node".into(),
        instance: Some("its-process".into()),
        epoch: 3,
        beat: 40,
        released: true,
        moved: None,
        ttl_ms: Some(1000),
    };
    let raw = serde_json::to_vec(&released).unwrap();
    referee.put(LEASE, &raw, Cond::IfAbsent).await.unwrap();

    let lease = async || -> LeaseRecord {
        let (raw, _) = referee.get(LEASE).await.unwrap().unwrap();
        serde_json::from_slice(&raw).unwrap()
    };
    let list = async || {
        let (raw, v) = referee.get(&copies).await.unwrap().unwrap();
        (serde_json::from_slice::<Vec<Value>>(&raw).unwrap(), v)
    };

    let node = Node::start(&dir, &cfg, Some(member), ManualWall::new(T0))
        .await
        .expect("node starts");
    assert_eq!(lease().await, released, "left to the old copy");
    let (now, v) = list().await;
    assert_eq!(now.len(), 2, "{now:?}");
    assert_eq!(now[0], old);
    assert_eq!(now[1]["instance"], ether_lease::process_instance());

    // The old copy ends and took nothing: the new one takes it.
    let raw = serde_json::to_vec(&now[1..]).unwrap();
    referee.put(&copies, &raw, Cond::IfMatch(v)).await.unwrap();
    while lease().await == released {
        tokio::task::yield_now().await;
    }
    let taken = lease().await;
    assert_eq!((taken.holder, taken.epoch), (id, 4));

    // Its own stop releases the lease and takes it off the list.
    node.stop().await;
    assert!(lease().await.released);
    assert_eq!(list().await.0, Vec::<Value>::new());
}
