//! Build step 1 proof, local socket: two running nodes, driven only through
//! their local sockets as the CLI does. The CLI sees the roles, joins, gets a
//! ticket and gives a removal. A wrong token is refused, and a stopped node
//! releases its lease.
//!
//! Local only: direct addresses, a folder referee in a temp folder, and a
//! manual wall clock for certificates.

use std::path::{Path, PathBuf};

use ether::local::call;
use ether::{LocalRequest, LocalResponse, Node, Status};
use ether_config::config::{NetworkKind, NodeConfig};
use ether_mesh::node_id;
use ether_trust::{CertBody, ManualWall, Membership, OwnerKey, Spaces, TrustRoot};
use tempfile::TempDir;

const T0: u64 = 1_800_000_000;

struct World {
    tmp: TempDir,
    owner: OwnerKey,
    trust: TrustRoot,
    wall: ManualWall,
}

impl World {
    fn new() -> Self {
        let owner = OwnerKey::generate();
        let trust = TrustRoot {
            deployment: "dep-1".into(),
            owners: vec![owner.id()],
        };
        World {
            tmp: TempDir::new().unwrap(),
            owner,
            trust,
            wall: ManualWall::new(T0),
        }
    }

    fn dir(&self, name: &str) -> PathBuf {
        self.tmp.path().join(name)
    }

    fn config(&self, spaces: &[&str]) -> NodeConfig {
        let mut c = NodeConfig::new(
            self.tmp.path().join("referee"),
            spaces.iter().map(|s| s.to_string()).collect(),
            NetworkKind::Direct,
        );
        c.http = "127.0.0.1:0".into();
        c
    }

    fn member(&self, name: &str, spaces: Spaces) -> Membership {
        let id = node_id(&self.dir(name)).unwrap().to_string();
        let body = CertBody::new("dep-1", &id, name, spaces, T0);
        Membership {
            trust: self.trust.clone(),
            cert: self.owner.certify(&body),
        }
    }

    async fn start(&self, name: &str) -> Node {
        let m = self.member(name, Spaces::All);
        Node::start(
            &self.dir(name),
            &self.config(&["default"]),
            Some(m),
            self.wall.clone(),
        )
        .await
        .expect("node starts")
    }
}

async fn status(dir: &Path) -> Status {
    match call(dir, LocalRequest::Status).await.unwrap() {
        LocalResponse::Status(s) => s,
        other => panic!("{other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn proof_the_cli_drives_two_nodes_through_their_sockets() {
    let w = World::new();
    let a = w.start("mini-1").await;
    let b = w.start("ci-west-2").await;
    let a_id = a.mesh().id().to_string();

    let sa = status(&w.dir("mini-1")).await;
    assert_eq!(sa.name, "mini-1");
    assert_eq!(sa.allowed, "all");
    assert_eq!(sa.leases[0].role, "leader, epoch 1");
    let sb = status(&w.dir("ci-west-2")).await;
    assert_eq!(sb.leases[0].role, format!("follower of {a_id}"));
    // B may know A already from A's record in the referee (auto-join);
    // `ether join` still works and adds nothing twice.

    let LocalResponse::Ticket(ticket) = call(&w.dir("mini-1"), LocalRequest::Ticket).await.unwrap()
    else {
        panic!("no ticket")
    };
    let joined = call(&w.dir("ci-west-2"), LocalRequest::Join(ticket))
        .await
        .unwrap();
    assert!(
        matches!(joined, LocalResponse::Joined { ref through } if through == "mini-1"),
        "{joined:?}"
    );

    let sb = status(&w.dir("ci-west-2")).await;
    assert_eq!(sb.peers.len(), 1);
    assert_eq!(
        (sb.peers[0].name.as_str(), &sb.peers[0].problem),
        ("mini-1", &None)
    );
    let sa = status(&w.dir("mini-1")).await;
    assert_eq!(sa.peers[0].name, "ci-west-2");

    a.stop().await;
    b.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_removal_given_through_the_socket_takes_effect() {
    let w = World::new();
    let a = w.start("a").await;
    let lost = w.start("lost").await;
    lost.mesh().join(&a.mesh().ticket()).await.unwrap();

    let entry = w.owner.remove("dep-1", &lost.mesh().id().to_string(), T0);
    let r = call(&w.dir("a"), LocalRequest::Remove(entry.to_string()))
        .await
        .unwrap();
    assert!(matches!(r, LocalResponse::Removed { new: 1 }), "{r:?}");
    let sa = status(&w.dir("a")).await;
    assert_eq!(sa.removals, 1);
    assert!(sa.peers.is_empty());
    let sl = status(&w.dir("lost")).await;
    assert!(sl.peers[0].problem.is_some(), "a refuses the removed node");

    a.stop().await;
    lost.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_wrong_token_is_refused() {
    let w = World::new();
    let a = w.start("a").await;
    std::fs::write(w.dir("a").join("local.token"), "not-the-token").unwrap();
    let r = call(&w.dir("a"), LocalRequest::Status).await.unwrap();
    assert!(
        matches!(r, LocalResponse::Error(ref e) if e.contains("wrong token")),
        "{r:?}"
    );
    a.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stopped_node_releases_its_lease_and_its_socket() {
    let w = World::new();
    let a = w.start("a").await;
    a.stop().await;
    let err = call(&w.dir("a"), LocalRequest::Status).await.unwrap_err();
    assert!(err.to_string().contains("not running"), "{err}");

    // The lease was released, so a new node leads at once, with a higher epoch.
    let b = w.start("b").await;
    assert_eq!(status(&w.dir("b")).await.leases[0].role, "leader, epoch 2");
    b.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_node_does_not_start_for_a_space_that_its_certificate_does_not_allow() {
    let w = World::new();
    let m = w.member("shared", Spaces::Only(vec!["team-a".into()]));
    let err = Node::start(
        &w.dir("shared"),
        &w.config(&["team-a", "sam"]),
        Some(m),
        w.wall.clone(),
    )
    .await
    .err()
    .expect("refused");
    assert!(
        err.to_string().contains("does not allow space sam"),
        "{err}"
    );
}

#[test]
fn a_config_reads_back() {
    let w = World::new();
    let cfg = w.config(&["default", "team-a"]);
    cfg.save(&w.dir("n")).unwrap();
    assert_eq!(NodeConfig::load(&w.dir("n")).unwrap(), cfg);
    let err = NodeConfig::load(&w.dir("none")).unwrap_err();
    assert!(err.to_string().contains("ether setup"));
}
