//! `ether doctor` and the public address, with a real node. What goes wrong in
//! front of it is in the tests of `ether-install`.

use axum::http::StatusCode;
use ether::Node;
use ether_install::reach::{Reach, check};
use ether_mesh::node_id;
use ether_operations::reach::answer;
use ether_trust::{CertBody, ManualWall, Membership, OwnerKey, Spaces, TrustRoot};
use tempfile::TempDir;

use crate::test_node;

const T0: u64 = 1_800_000_000;

#[tokio::test(flavor = "multi_thread")]
async fn the_node_answers_for_its_deployment_only() {
    let tmp = TempDir::new().unwrap();
    let owner = OwnerKey::generate();
    let trust = TrustRoot {
        deployment: "dep-1".into(),
        owners: vec![owner.id()],
    };
    let dir = tmp.path().join("node-1");
    let id = node_id(&dir).unwrap().to_string();
    let member = Membership {
        trust,
        cert: owner.certify(&CertBody::new("dep-1", &id, "node-1", Spaces::All, T0)),
    };
    let mut cfg = test_node::config(tmp.path().join("referee"), vec!["default".into()]);
    cfg.slots = 0;
    let node = Node::start(&dir, &cfg, Some(member), ManualWall::new(T0))
        .await
        .expect("node starts");
    let base = format!("http://{}", node.http());
    // The first event comes while the stream is open.
    assert_eq!(check(&base, "dep-1").await, Reach::Good);
    assert_eq!(check(&format!("{base}/"), "dep-1").await, Reach::Good);
    assert_eq!(check(&base, "dep-2").await, Reach::Other);
    // The page itself needs no session, takes only a plain nonce, and does
    // not say the ID of the deployment.
    let url = |n: &str| format!("{base}/api/v1/reach?nonce={n}");
    for no in ["short", "0123456789abcde%0A", &"a".repeat(65)] {
        let s = reqwest::get(url(no)).await.unwrap().status();
        assert_eq!(s, StatusCode::BAD_REQUEST, "{no}");
    }
    let mut r = reqwest::get(url("0123456789abcdef")).await.unwrap();
    let first = r.chunk().await.unwrap().unwrap();
    let first = String::from_utf8(first.to_vec()).unwrap();
    assert!(
        first.contains(&answer("dep-1", "0123456789abcdef")),
        "{first}"
    );
    assert!(!first.contains("dep-1"));
}
