//! An update of a container starts a new process with the node ID of the old
//! one. The lease of the deployment space then still names this node, with
//! another process: the "leader" is nobody that this node can call, and the
//! space has no leader until that lease ends. A request in that time waits,
//! or hears that Ether starts just now. Before (#213) it heard "refused: not
//! a known peer of this node".
//!
//! How long the takeover and its open take on a slow runner does not change
//! the outcome: until the space opens each answer is that one text, and then
//! the request goes through. (The wait itself is tested with a stopped clock
//! in `spaces::tests`.)

use ether::Node;
use ether_config::config::{NetworkKind, NodeConfig};
use ether_lease::{Cond, FolderStore, LeaseRecord, ObjectStore};
use ether_mesh::node_id;
use ether_trust::{CertBody, ManualWall, Membership, OwnerKey, Spaces, TrustRoot};
use reqwest::StatusCode;
use serde_json::Value;
use tempfile::TempDir;

const T0: u64 = 1_800_000_000;

#[tokio::test(flavor = "multi_thread")]
async fn a_request_during_the_takeover_waits_and_is_never_refused() {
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
    cfg.space_lease_ms = 1000;

    // An update before this one: its request does nothing to this process.
    let referee = FolderStore::new(tmp.path().join("referee")).unwrap();
    let ask = format!("handover/{id}.json");
    let earlier = serde_json::json!({"instance": "the-update-before", "started": 1});
    let raw = serde_json::to_vec(&earlier).unwrap();
    referee.put(&ask, &raw, Cond::IfAbsent).await.unwrap();

    // The lease of the process before the update, which was killed.
    let old = LeaseRecord {
        holder: id,
        instance: Some("the-process-before".into()),
        epoch: 3,
        beat: 40,
        released: false,
        moved: None,
        ttl_ms: Some(1000),
    };
    let raw = serde_json::to_vec(&old).unwrap();
    referee
        .put("spaces/deployment/lease", &raw, Cond::IfAbsent)
        .await
        .unwrap();

    let node = Node::start(&dir, &cfg, Some(member), ManualWall::new(T0))
        .await
        .expect("node starts");
    let read = async || {
        let (raw, v) = referee.get(&ask).await.unwrap().unwrap();
        (serde_json::from_slice::<Value>(&raw).unwrap(), v)
    };
    // As in a container. The health probe is no traffic: no request yet.
    let mut asked = Box::pin(node.handover_asked());
    let probe = format!("http://{}/api/v1/version", node.http());
    tokio::select! {
        _ = asked.as_mut() => panic!("an older process asks nothing of a newer one"),
        r = reqwest::get(&probe) => assert_eq!(r.unwrap().status(), StatusCode::OK),
    }
    assert_eq!(read().await.0, earlier);

    let url = format!("http://{}/api/v1/setup", node.http());
    loop {
        let r = reqwest::get(&url).await.unwrap();
        if r.status() == StatusCode::OK {
            break;
        }
        assert_eq!(r.status(), StatusCode::SERVICE_UNAVAILABLE);
        let v: Value = r.json().await.unwrap();
        assert_eq!(v["message"], ether_core::spaces::STARTING, "{v}");
        tokio::task::yield_now().await;
    }
    let (raw, _) = referee
        .get("spaces/deployment/lease")
        .await
        .unwrap()
        .unwrap();
    let now: LeaseRecord = serde_json::from_slice(&raw).unwrap();
    assert_eq!(now.epoch, 4, "this process took the lease over: {now:?}");

    // The traffic is here: this process asks the older ones to hand over.
    let mine = async {
        loop {
            let (now, v) = read().await;
            if now != earlier {
                break (now, v);
            }
            tokio::task::yield_now().await;
        }
    };
    let (mine, v) = tokio::select! {
        _ = asked.as_mut() => panic!("nobody newer is there"),
        m = mine => m,
    };
    assert_eq!(mine["instance"], ether_lease::process_instance());

    // The next update: the new process asks, and this one hands over with a
    // release, so the new one waits for no lease to run out.
    let started = mine["started"].as_u64().unwrap() + 1;
    let next = serde_json::json!({"instance": "the-update-after", "started": started});
    let raw = serde_json::to_vec(&next).unwrap();
    referee.put(&ask, &raw, Cond::IfMatch(v)).await.unwrap();
    asked.as_mut().await;
    drop(asked);
    node.stop().await;
    let (raw, _) = referee
        .get("spaces/deployment/lease")
        .await
        .unwrap()
        .unwrap();
    let now: LeaseRecord = serde_json::from_slice(&raw).unwrap();
    assert!(now.released, "{now:?}");
}
