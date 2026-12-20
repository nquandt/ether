//! Build step 1 proof, pairing: two nodes pair with a one-time ticket and call
//! each other over iroh. A ticket works one time and expires. A node that is
//! not paired is refused.
//!
//! The nodes use direct addresses on this computer: no relay, no address
//! lookup and no outside network. Ticket expiry uses a manual clock.

use std::time::Duration;

use ether_lease::ManualClock;
use ether_mesh::{Mesh, MeshConfig, MeshError, Network, Ticket};
use tempfile::TempDir;

async fn node(dir: &TempDir, name: &str, clock: &ManualClock) -> Mesh<ManualClock> {
    let cfg = MeshConfig {
        data_dir: dir.path().join(name),
        name: name.to_string(),
        network: Network::Direct,
    };
    Mesh::start(cfg, clock.clone()).await.expect("node starts")
}

const TEN_MIN: Duration = Duration::from_secs(600);

#[tokio::test(flavor = "multi_thread")]
async fn proof_two_nodes_pair_and_call_each_other() {
    let dir = TempDir::new().unwrap();
    let clock = ManualClock::new();
    let a = node(&dir, "mini-1", &clock).await;
    let b = node(&dir, "ci-west-2", &clock).await;

    let ticket = a.invite(TEN_MIN);
    let host = b.join(&ticket).await.unwrap();
    assert_eq!(host.name, "mini-1");
    assert_eq!(host.id, a.id());

    assert_eq!(
        a.peers().iter().map(|p| p.id).collect::<Vec<_>>(),
        vec![b.id()]
    );
    assert_eq!(
        b.peers().iter().map(|p| p.id).collect::<Vec<_>>(),
        vec![a.id()]
    );

    assert_eq!(b.ping(a.id()).await.unwrap(), "mini-1");
    assert_eq!(a.ping(b.id()).await.unwrap(), "ci-west-2");

    a.shutdown().await;
    b.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_ticket_works_one_time() {
    let dir = TempDir::new().unwrap();
    let clock = ManualClock::new();
    let a = node(&dir, "a", &clock).await;
    let b = node(&dir, "b", &clock).await;
    let c = node(&dir, "c", &clock).await;

    let ticket = a.invite(TEN_MIN);
    b.join(&ticket).await.unwrap();
    let err = c.join(&ticket).await.unwrap_err();
    assert!(matches!(err, MeshError::Refused(_)), "{err:?}");
    assert_eq!(a.peers().len(), 1);

    for n in [a, b, c] {
        n.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_expired_ticket_is_refused() {
    let dir = TempDir::new().unwrap();
    let clock = ManualClock::new();
    let a = node(&dir, "a", &clock).await;
    let b = node(&dir, "b", &clock).await;

    let ticket = a.invite(TEN_MIN);
    clock.advance(TEN_MIN);
    let err = b.join(&ticket).await.unwrap_err();
    assert!(matches!(err, MeshError::Refused(_)), "{err:?}");
    assert!(a.peers().is_empty());

    a.shutdown().await;
    b.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_node_that_is_not_paired_is_refused() {
    let dir = TempDir::new().unwrap();
    let clock = ManualClock::new();
    let a = node(&dir, "a", &clock).await;
    let b = node(&dir, "b", &clock).await;
    let stranger = node(&dir, "stranger", &clock).await;
    b.join(&a.invite(TEN_MIN)).await.unwrap();

    // The stranger knows a's address from an old ticket, but is not a peer.
    let old = a.invite(TEN_MIN);
    let forged = Ticket {
        addr: old.addr.clone(),
        secret: [7u8; 32],
    };
    assert!(matches!(
        stranger.join(&forged).await,
        Err(MeshError::Refused(_))
    ));
    // The stranger has no peers, so it cannot call a at all.
    assert!(matches!(
        stranger.ping(a.id()).await,
        Err(MeshError::Refused(_))
    ));

    for n in [a, b, stranger] {
        n.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_key_and_the_peers_survive_a_restart() {
    let dir = TempDir::new().unwrap();
    let clock = ManualClock::new();
    let a = node(&dir, "a", &clock).await;
    let b = node(&dir, "b", &clock).await;
    b.join(&a.invite(TEN_MIN)).await.unwrap();
    let a_id = a.id();
    let b_id = b.id();
    a.shutdown().await;

    let a = node(&dir, "a", &clock).await;
    assert_eq!(a.id(), a_id);
    assert_eq!(
        a.peers().iter().map(|p| p.id).collect::<Vec<_>>(),
        vec![b_id]
    );
    assert_eq!(a.ping(b_id).await.unwrap(), "b");

    a.shutdown().await;
    b.shutdown().await;
}

#[test]
fn a_ticket_reads_back_from_text() {
    let addr = iroh::EndpointAddr::new(iroh::SecretKey::generate().public());
    let t = Ticket {
        addr,
        secret: [9u8; 32],
    };
    let text = t.to_string();
    assert!(text.starts_with("ether1"));
    assert_eq!(text.parse::<Ticket>().unwrap(), t);
    assert!("ether1notbase32!".parse::<Ticket>().is_err());
}
