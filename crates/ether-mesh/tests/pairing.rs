//! Build step 1 proof, node trust: nodes with owner-signed certificates join
//! and call each other over iroh. Both sides check certificates. A node from
//! another owner, a stolen certificate, an expired certificate and a removed
//! node are refused, and a removal spreads from node to node.
//!
//! The nodes use direct addresses on this computer: no relay, no address
//! lookup and no outside network. Certificate times use a manual wall clock.

use ether_mesh::{Mesh, MeshConfig, MeshError, Network, node_id};
use ether_trust::{CertBody, MAX_CERT_LIFE, ManualWall, Membership, OwnerKey, Spaces, TrustRoot};
use std::time::Duration;
use tempfile::TempDir;

const T0: u64 = 1_800_000_000;
const DEP: &str = "dep-1";

struct Owner {
    key: OwnerKey,
    trust: TrustRoot,
}

impl Owner {
    fn new() -> Self {
        let key = OwnerKey::generate();
        let trust = TrustRoot {
            deployment: DEP.into(),
            owners: vec![key.id()],
        };
        Owner { key, trust }
    }

    /// What the owner's device does: sign a certificate for a node ID.
    fn member(&self, dir: &TempDir, name: &str, spaces: Spaces, now: u64) -> Membership {
        let id = node_id(&dir.path().join(name)).unwrap().to_string();
        let cert = self
            .key
            .certify(&CertBody::new(DEP, &id, name, spaces, now));
        Membership {
            trust: self.trust.clone(),
            cert,
        }
    }
}

fn cfg(dir: &TempDir, name: &str) -> MeshConfig {
    MeshConfig {
        data_dir: dir.path().join(name),
        network: Network::Direct,
    }
}

async fn node(dir: &TempDir, owner: &Owner, name: &str, wall: &ManualWall) -> Mesh {
    let m = owner.member(dir, name, Spaces::All, wall_now(wall));
    Mesh::start(cfg(dir, name), Some(m), wall.clone())
        .await
        .expect("node starts")
}

fn wall_now(w: &ManualWall) -> u64 {
    use ether_trust::Wall;
    w.unix()
}

fn refused<T: std::fmt::Debug>(r: Result<T, MeshError>) {
    assert!(
        matches!(r, Err(MeshError::Refused(_) | MeshError::UnknownPeer)),
        "{r:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn proof_member_nodes_join_and_call_each_other() {
    let dir = TempDir::new().unwrap();
    let wall = ManualWall::new(T0);
    let owner = Owner::new();
    let a = node(&dir, &owner, "mini-1", &wall).await;
    let b = node(&dir, &owner, "ci-west-2", &wall).await;
    let c = node(&dir, &owner, "laptop", &wall).await;

    let host = b.join(&a.ticket()).await.unwrap();
    assert_eq!((host.id, host.name.as_str()), (a.id(), "mini-1"));
    // c joins through a and learns about b from a's address book.
    c.join(&a.ticket()).await.unwrap();
    assert_eq!(c.peers().len(), 2);

    assert_eq!(b.ping(a.id()).await.unwrap(), "mini-1");
    assert_eq!(a.ping(b.id()).await.unwrap(), "ci-west-2");
    assert_eq!(c.ping(b.id()).await.unwrap(), "ci-west-2");
    assert_eq!(b.ping(c.id()).await.unwrap(), "laptop");

    for n in [a, b, c] {
        n.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_node_of_another_owner_is_refused_both_ways() {
    let dir = TempDir::new().unwrap();
    let wall = ManualWall::new(T0);
    let owner = Owner::new();
    let a = node(&dir, &owner, "a", &wall).await;
    // Same deployment name, other owner key: a look-alike deployment.
    let stranger = node(&dir, &Owner::new(), "stranger", &wall).await;

    refused(stranger.join(&a.ticket()).await);
    refused(a.join(&stranger.ticket()).await);
    assert!(a.peers().is_empty());
    assert!(stranger.peers().is_empty());

    a.shutdown().await;
    stranger.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stolen_certificate_does_not_work_with_another_key() {
    let dir = TempDir::new().unwrap();
    let wall = ManualWall::new(T0);
    let owner = Owner::new();
    let a = node(&dir, &owner, "a", &wall).await;
    let b_member = owner.member(&dir, "b", Spaces::All, T0);

    // The thief has b's certificate but its own node key.
    let err = Mesh::start(cfg(&dir, "thief"), Some(b_member), wall.clone()).await;
    assert!(
        matches!(err, Err(MeshError::BadMembership(_))),
        "a node refuses a cert for another key"
    );

    a.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_expired_certificate_is_refused() {
    let dir = TempDir::new().unwrap();
    let wall = ManualWall::new(T0);
    let owner = Owner::new();
    let a = node(&dir, &owner, "a", &wall).await;
    let old = owner.member(&dir, "old", Spaces::All, T0 - MAX_CERT_LIFE + 60);
    let old = Mesh::start(cfg(&dir, "old"), Some(old), wall.clone())
        .await
        .unwrap();
    old.join(&a.ticket()).await.unwrap();

    wall.advance(60);
    refused(old.ping(a.id()).await);
    refused(a.ping(old.id()).await);

    a.shutdown().await;
    old.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_running_node_takes_a_renewed_certificate() {
    let dir = TempDir::new().unwrap();
    let wall = ManualWall::new(T0);
    let owner = Owner::new();
    let old = owner.member(&dir, "old", Spaces::All, T0 - MAX_CERT_LIFE + 60);
    let old = Mesh::start(cfg(&dir, "old"), Some(old), wall.clone())
        .await
        .unwrap();
    let a = node(&dir, &owner, "a", &wall).await;
    old.join(&a.ticket()).await.unwrap();

    let new = owner.member(&dir, "old", Spaces::All, T0).cert;
    // Of another node, of another owner, and with less rights.
    refused(old.renew(&a.signed_cert()));
    refused(old.renew(&Owner::new().member(&dir, "old", Spaces::All, T0).cert));
    let less = Spaces::Only(vec!["default".into()]);
    refused(old.renew(&owner.member(&dir, "old", less, T0).cert));
    assert!(old.renew(&new).unwrap());
    assert!(!old.renew(&new).unwrap(), "the same one again");

    wall.advance(60);
    old.ping(a.id()).await.unwrap();
    a.ping(old.id()).await.unwrap();
    old.shutdown().await;
    // It is saved: the next start needs no membership.
    let old = Mesh::start(cfg(&dir, "old"), None, wall.clone())
        .await
        .unwrap();
    assert_eq!(old.signed_cert(), new);
    a.shutdown().await;
    old.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_removal_spreads_and_the_removed_node_is_refused() {
    let dir = TempDir::new().unwrap();
    let wall = ManualWall::new(T0);
    let owner = Owner::new();
    let a = node(&dir, &owner, "a", &wall).await;
    let b = node(&dir, &owner, "b", &wall).await;
    let lost = node(&dir, &owner, "lost-laptop", &wall).await;
    b.join(&a.ticket()).await.unwrap();
    lost.join(&a.ticket()).await.unwrap();

    // The owner removes the laptop and gives the entry to a only.
    let entry = owner.key.remove(DEP, &lost.id().to_string(), T0);
    assert_eq!(a.apply_removals(&[entry]).unwrap(), 1);
    assert!(a.peers().iter().all(|p| p.id != lost.id()));
    refused(lost.ping(a.id()).await);

    // b still knows the laptop, until a call with a carries the removal.
    assert_eq!(b.ping(a.id()).await.unwrap(), "a");
    assert!(b.removals().contains(&lost.id().to_string()));
    refused(lost.ping(b.id()).await);
    refused(b.ping(lost.id()).await);

    for n in [a, b, lost] {
        n.shutdown().await;
    }
}

/// `ether status` and the Nodes page call every peer: a peer that is off
/// gives a problem within the limit, and does not hold the others.
#[tokio::test(flavor = "multi_thread")]
async fn ping_peers_calls_each_peer_within_a_limit() {
    let dir = TempDir::new().unwrap();
    let wall = ManualWall::new(T0);
    let owner = Owner::new();
    let a = node(&dir, &owner, "a", &wall).await;
    let b = node(&dir, &owner, "b", &wall).await;
    let c = node(&dir, &owner, "c", &wall).await;
    b.join(&a.ticket()).await.unwrap();
    c.join(&a.ticket()).await.unwrap();

    let mut answers: Vec<(String, String)> = a
        .ping_peers(Duration::from_secs(30))
        .await
        .into_iter()
        .map(|(p, r)| (p.name, r.unwrap()))
        .collect();
    answers.sort();
    assert_eq!(
        answers,
        vec![("b".into(), "b".into()), ("c".into(), "c".into())]
    );

    // No time at all: no call can answer, and each peer says so.
    for (_, r) in a.ping_peers(Duration::ZERO).await {
        assert!(
            matches!(&r, Err(MeshError::Net(m)) if m == "no answer within 0 ms"),
            "{r:?}"
        );
    }

    // c is off: it has a problem, b still answers.
    c.shutdown().await;
    for (p, r) in a.ping_peers(Duration::from_secs(5)).await {
        match p.name.as_str() {
            "b" => assert_eq!(r.unwrap(), "b"),
            _ => assert!(r.is_err(), "{r:?}"),
        }
    }

    a.shutdown().await;
    b.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_membership_and_the_peers_survive_a_restart() {
    let dir = TempDir::new().unwrap();
    let wall = ManualWall::new(T0);
    let owner = Owner::new();
    let a = node(&dir, &owner, "a", &wall).await;
    let b = node(&dir, &owner, "b", &wall).await;
    b.join(&a.ticket()).await.unwrap();
    let (a_id, b_id) = (a.id(), b.id());
    a.shutdown().await;

    let a = Mesh::start(cfg(&dir, "a"), None, wall.clone())
        .await
        .unwrap();
    assert_eq!(a.id(), a_id);
    assert_eq!(
        a.peers().iter().map(|p| p.id).collect::<Vec<_>>(),
        vec![b_id]
    );
    assert_eq!(a.ping(b_id).await.unwrap(), "b");

    a.shutdown().await;
    b.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_node_without_membership_shows_its_id() {
    let dir = TempDir::new().unwrap();
    let id = node_id(&dir.path().join("new")).unwrap();
    let err = Mesh::start(cfg(&dir, "new"), None, ManualWall::new(T0)).await;
    assert!(matches!(err, Err(MeshError::NotMember(x)) if x == id));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_certificate_limits_the_spaces() {
    let dir = TempDir::new().unwrap();
    let wall = ManualWall::new(T0);
    let owner = Owner::new();
    let m = owner.member(&dir, "shared", Spaces::Only(vec!["team-a".into()]), T0);
    let n = Mesh::start(cfg(&dir, "shared"), Some(m), wall)
        .await
        .unwrap();
    assert!(n.allows("team-a"));
    assert!(!n.allows("sam"));
    n.shutdown().await;
}

#[test]
fn a_ticket_reads_back_from_text() {
    let addr = iroh::EndpointAddr::new(iroh::SecretKey::generate().public());
    let t = ether_mesh::Ticket { addr };
    let text = t.to_string();
    assert!(text.starts_with("ether1"));
    assert_eq!(text.parse::<ether_mesh::Ticket>().unwrap(), t);
    assert!("ether1notbase32!".parse::<ether_mesh::Ticket>().is_err());
}

#[test]
fn only_the_node_user_can_read_the_node_key() {
    let dir = TempDir::new().unwrap();
    node_id(dir.path()).unwrap();
    let mode = ether_os::files::mode(&dir.path().join("node.key")).unwrap();
    // Windows has no mode: `None`.
    assert_eq!(mode.unwrap_or(0o600), 0o600);
}

/// The leader's side: echoes the caller's name, the space and the body.
struct Echo;

impl ether_mesh::AppHandler for Echo {
    fn handle(
        &self,
        caller: CertBody,
        space: String,
        body: Vec<u8>,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Vec<u8>, String>> + Send + '_>>
    {
        Box::pin(async move {
            let text = format!("{}/{space}/{}", caller.name, String::from_utf8_lossy(&body));
            Ok(text.into_bytes())
        })
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn proof_the_leader_checks_the_space_of_a_forwarded_request() {
    let dir = TempDir::new().unwrap();
    let wall = ManualWall::new(T0);
    let owner = Owner::new();
    let leader = node(&dir, &owner, "leader", &wall).await;
    leader.set_app(std::sync::Arc::new(Echo));
    let all = node(&dir, &owner, "all", &wall).await;
    let only = owner.member(&dir, "only-sam", Spaces::Only(vec!["sam".into()]), T0);
    let only = Mesh::start(cfg(&dir, "only-sam"), Some(only), wall.clone())
        .await
        .unwrap();
    all.join(&leader.ticket()).await.unwrap();
    only.join(&leader.ticket()).await.unwrap();

    let out = all
        .app_call(leader.id(), "team", b"hi".to_vec())
        .await
        .unwrap();
    assert_eq!(out, b"all/team/hi");
    let out = only
        .app_call(leader.id(), "sam", b"x".to_vec())
        .await
        .unwrap();
    assert_eq!(out, b"only-sam/sam/x");
    refused(only.app_call(leader.id(), "team", b"x".to_vec()).await);
    // A node with no handler refuses space requests.
    refused(leader.app_call(all.id(), "team", b"x".to_vec()).await);

    for n in [leader, all, only] {
        n.shutdown().await;
    }
}

/// A node keeps one connection per peer: calls, also at the same time, use
/// new streams on it. After the peer restarts, the next call connects again.
#[tokio::test(flavor = "multi_thread")]
async fn calls_to_a_peer_share_one_connection() {
    let dir = TempDir::new().unwrap();
    let wall = ManualWall::new(T0);
    let owner = Owner::new();
    let leader = node(&dir, &owner, "leader", &wall).await;
    leader.set_app(std::sync::Arc::new(Echo));
    let b = node(&dir, &owner, "b", &wall).await;
    b.join(&leader.ticket()).await.unwrap();

    for i in 0..5 {
        let out = b
            .app_call(leader.id(), "team", format!("{i}").into_bytes())
            .await
            .unwrap();
        assert_eq!(out, format!("b/team/{i}").into_bytes());
    }
    let calls = (0..10).map(|i| b.app_call(leader.id(), "team", vec![b'a' + i]));
    for (i, out) in futures_util::future::join_all(calls)
        .await
        .into_iter()
        .enumerate()
    {
        assert_eq!(
            out.unwrap(),
            [b"b/team/".as_slice(), &[b'a' + i as u8]].concat()
        );
    }
    assert_eq!(b.connects(), 1, "the join's connection serves every call");

    // The leader restarts (same key, new process): its connections closed.
    let id = leader.id();
    leader.shutdown().await;
    let leader = Mesh::start(cfg(&dir, "leader"), None, wall.clone())
        .await
        .unwrap();
    leader.set_app(std::sync::Arc::new(Echo));
    assert_eq!(leader.id(), id);
    // Its first call tells b its new address.
    assert_eq!(leader.ping(b.id()).await.unwrap(), "b");
    assert_eq!(b.ping(id).await.unwrap(), "leader");
    assert_eq!(
        b.app_call(id, "team", b"x".to_vec()).await.unwrap(),
        b"b/team/x"
    );
    assert_eq!(b.connects(), 2, "one new connection after the restart");

    leader.shutdown().await;
    b.shutdown().await;
}

/// Answers like [`Echo`], but holds each call for the space "hang" until
/// `release` fires, and says so on `held`.
struct Hang {
    held: tokio::sync::mpsc::UnboundedSender<()>,
    release: tokio::sync::watch::Receiver<bool>,
}

impl ether_mesh::AppHandler for Hang {
    fn handle(
        &self,
        caller: CertBody,
        space: String,
        body: Vec<u8>,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Vec<u8>, String>> + Send + '_>>
    {
        Box::pin(async move {
            if space == "hang" {
                let _ = self.held.send(());
                let mut release = self.release.clone();
                let _ = release.wait_for(|r| *r).await;
            }
            let text = format!("{}/{space}/{}", caller.name, String::from_utf8_lossy(&body));
            Ok(text.into_bytes())
        })
    }
}

/// A call that its caller gives up on (here: dropped while the leader
/// holds it) takes the connection out of the pool, so the next call does
/// not wait on a connection to a peer that may be gone.
#[tokio::test(flavor = "multi_thread")]
async fn a_call_given_up_on_does_not_keep_its_connection() {
    let dir = TempDir::new().unwrap();
    let wall = ManualWall::new(T0);
    let owner = Owner::new();
    let leader = node(&dir, &owner, "leader", &wall).await;
    let (held_tx, mut held) = tokio::sync::mpsc::unbounded_channel();
    let (release, release_rx) = tokio::sync::watch::channel(false);
    leader.set_app(std::sync::Arc::new(Hang {
        held: held_tx,
        release: release_rx,
    }));
    let b = node(&dir, &owner, "b", &wall).await;
    b.join(&leader.ticket()).await.unwrap();
    assert_eq!(
        b.app_call(leader.id(), "team", b"1".to_vec())
            .await
            .unwrap(),
        b"b/team/1"
    );
    assert_eq!(b.connects(), 1);

    tokio::select! {
        _ = b.app_call(leader.id(), "hang", b"x".to_vec()) => panic!("the leader holds this call"),
        _ = held.recv() => {}
    }
    assert_eq!(
        b.app_call(leader.id(), "team", b"2".to_vec())
            .await
            .unwrap(),
        b"b/team/2"
    );
    assert_eq!(b.connects(), 2, "a new connection after the dropped call");
    assert_eq!(
        b.app_call(leader.id(), "team", b"3".to_vec())
            .await
            .unwrap(),
        b"b/team/3"
    );
    assert_eq!(b.connects(), 2, "and that one is kept");

    release.send(true).unwrap();
    leader.shutdown().await;
    b.shutdown().await;
}

/// Auto-join: a node that shows a certificate that the owner signed becomes
/// a peer with no `ether join`. The other node takes in its address and
/// certificate (as a node record in the referee gives them), and the first
/// call makes the caller a peer of the callee too. A removed node stays out.
#[tokio::test(flavor = "multi_thread")]
async fn a_node_with_a_signed_certificate_joins_with_no_ticket() {
    let dir = TempDir::new().unwrap();
    let wall = ManualWall::new(T0);
    let owner = Owner::new();
    let leader = node(&dir, &owner, "leader", &wall).await;
    leader.set_app(std::sync::Arc::new(Echo));
    let new = node(&dir, &owner, "new", &wall).await;

    refused(new.app_call(leader.id(), "team", b"hi".to_vec()).await);
    new.learn(leader.id(), &leader.signed_cert(), &leader.addr())
        .unwrap();
    let out = new
        .app_call(leader.id(), "team", b"hi".to_vec())
        .await
        .unwrap();
    assert_eq!(out, b"new/team/hi");
    assert!(
        leader.peers().iter().any(|p| p.id == new.id()),
        "the leader lists the caller"
    );
    assert_eq!(leader.ping(new.id()).await.unwrap(), "new");

    // A certificate of another node, or a removed node: refused.
    refused(new.learn(leader.id(), &new.signed_cert(), &leader.addr()));
    let lost = node(&dir, &owner, "lost", &wall).await;
    let entry = owner.key.remove(DEP, &lost.id().to_string(), T0);
    leader.apply_removals(&[entry]).unwrap();
    refused(leader.learn(lost.id(), &lost.signed_cert(), &lost.addr()));
    assert!(leader.peers().iter().all(|p| p.id != lost.id()));
    // It cannot call in either.
    lost.learn(leader.id(), &leader.signed_cert(), &leader.addr())
        .unwrap();
    refused(lost.ping(leader.id()).await);
    assert!(leader.peers().iter().all(|p| p.id != lost.id()));

    for n in [leader, new, lost] {
        n.shutdown().await;
    }
}

/// The leader's side of a forwarded HTTP request: the head names the caller
/// and the request; the body comes in three pieces.
struct Pages;

impl ether_mesh::HttpHandler for Pages {
    fn handle(&self, caller: CertBody, req: Vec<u8>) -> ether_mesh::HttpAnswer<'_> {
        Box::pin(async move {
            let head = format!("{} asked {}", caller.name, String::from_utf8_lossy(&req));
            let parts: Vec<Result<Vec<u8>, String>> = vec![
                Ok(b"one ".to_vec()),
                Ok(b"two ".to_vec()),
                Ok(b"three".to_vec()),
            ];
            let body: ether_mesh::BodyStream = Box::pin(futures_util::stream::iter(parts));
            Ok((head.into_bytes(), body))
        })
    }
}

/// A whole request goes to the leader in one call, and its answer streams
/// back. Each side says what it can do, so a caller knows the leader takes
/// HTTP requests before it sends one.
#[tokio::test(flavor = "multi_thread")]
async fn a_whole_request_goes_to_the_leader_and_its_answer_streams_back() {
    use futures_util::StreamExt;
    let dir = TempDir::new().unwrap();
    let wall = ManualWall::new(T0);
    let owner = Owner::new();
    let leader = node(&dir, &owner, "leader", &wall).await;
    leader.set_http(std::sync::Arc::new(Pages));
    let follower = node(&dir, &owner, "follower", &wall).await;
    follower.set_caps(vec!["req/1".into()]);
    follower.join(&leader.ticket()).await.unwrap();

    assert!(
        leader
            .caps(&follower.id())
            .unwrap()
            .contains(&"req/1".to_string()),
        "the callee knows what the caller can do"
    );
    assert!(
        follower
            .caps(&leader.id())
            .unwrap()
            .contains(&ether_mesh::CAP_HTTP.to_string())
    );
    let (head, mut body) = follower
        .http_call(leader.id(), b"GET /threads".to_vec(), true)
        .await
        .unwrap();
    assert_eq!(head, b"follower asked GET /threads");
    let mut all = Vec::new();
    while let Some(part) = body.next().await {
        all.extend(part.unwrap());
    }
    assert_eq!(all, b"one two three");
    // The connection is kept for the next call.
    let (head, _) = follower
        .http_call(leader.id(), b"GET /me".to_vec(), true)
        .await
        .unwrap();
    assert_eq!(head, b"follower asked GET /me");
    assert_eq!(follower.connects(), 1);

    for n in [leader, follower] {
        n.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_node_with_closed_joins_refuses_its_own_ticket() {
    let dir = TempDir::new().unwrap();
    let wall = ManualWall::new(T0);
    let owner = Owner::new();
    let a = node(&dir, &owner, "web", &wall).await;
    let b = node(&dir, &owner, "laptop", &wall).await;
    a.close_joins();
    refused(b.join(&a.ticket()).await);
    // The refused caller is not in the address book.
    assert!(a.peers().is_empty());
    for n in [a, b] {
        n.shutdown().await;
    }
}
