//! Node certificates that end soon (see `ether_operations::certs`): the Inbox warns the
//! owners, a certificate that the owner signs again goes to its node with no
//! restart, and a node that was off past the end starts with the new one.

use std::path::PathBuf;

use ether::Node;
use ether_api::certs::NodeCert;
use ether_mesh::{Cert, node_id};
use ether_operations::certs;
use ether_testkit::until;
use ether_trust::{CertBody, DAY, ManualWall, Membership, OwnerKey, Spaces, TrustRoot};
use reqwest::StatusCode;
use serde_json::{Value, json};
use tempfile::TempDir;

use crate::test_node;

const T0: u64 = 1_800_000_000;

struct Client {
    http: reqwest::Client,
    base: String,
    cookie: Option<String>,
}

impl Client {
    fn new(node: &Node) -> Client {
        Client {
            http: reqwest::Client::new(),
            base: format!("http://{}", node.http()),
            cookie: None,
        }
    }

    async fn send(&mut self, method: &str, path: &str, body: Value) -> (StatusCode, Value) {
        let mut req = self.http.request(
            method.parse().unwrap(),
            format!("{}/api/v1{path}", self.base),
        );
        if let Some(c) = &self.cookie {
            req = req.header("cookie", c);
        }
        if !body.is_null() {
            req = req.json(&body);
        }
        let resp = req.send().await.unwrap();
        if let Some(c) = resp.headers().get("set-cookie") {
            let c = c.to_str().unwrap().split(';').next().unwrap();
            self.cookie = Some(c.to_string());
        }
        let status = resp.status();
        (status, resp.json().await.unwrap_or(Value::Null))
    }

    /// The certificate items of the person's Inbox: the text, and whether
    /// each is closed.
    async fn warnings(&mut self) -> Vec<(String, bool)> {
        let (s, v) = self.send("GET", "/inbox", Value::Null).await;
        assert_eq!(s, 200, "{v}");
        v.as_array()
            .unwrap()
            .iter()
            .filter(|i| i["kind"] == "certificate")
            .map(|i| {
                assert_eq!(i["about"], Value::Null, "an earlier version reads it");
                (i["body"].as_str().unwrap().into(), !i["resolved"].is_null())
            })
            .collect()
    }
}

/// A deployment with one owner key and one clock.
struct World {
    tmp: TempDir,
    owner: OwnerKey,
    trust: TrustRoot,
    wall: ManualWall,
}

impl World {
    fn new() -> World {
        let owner = OwnerKey::generate();
        World {
            tmp: TempDir::new().unwrap(),
            trust: TrustRoot {
                deployment: "dep-1".into(),
                owners: vec![owner.id()],
            },
            owner,
            wall: ManualWall::new(T0),
        }
    }

    fn dir(&self, name: &str) -> PathBuf {
        self.tmp.path().join(name)
    }

    /// The membership of `name`, signed at the start of the test.
    fn member(&self, name: &str) -> Membership {
        let id = node_id(&self.dir(name)).unwrap().to_string();
        let body = CertBody::new("dep-1", &id, name, Spaces::All, T0);
        Membership {
            trust: self.trust.clone(),
            cert: self.owner.certify(&body),
        }
    }

    /// Starts `name` with its first membership, as a container does it each
    /// time from its secret.
    async fn start(&self, name: &str) -> Result<Node, String> {
        let mut cfg = test_node::config(self.tmp.path().join("referee"), vec!["default".into()]);
        cfg.slots = 0;
        Node::start(
            &self.dir(name),
            &cfg,
            Some(self.member(name)),
            self.wall.clone(),
        )
        .await
        .map_err(|e| e.to_string())
    }

    /// What `ether owner renew` signs for `c` on day `day`.
    fn renewed(&self, c: &NodeCert, day: u64) -> Cert {
        self.owner
            .renew(&self.trust, &c.cert, T0 + day * DAY)
            .unwrap()
    }
}

/// The day on which the certificate that `node` uses ends.
fn end_day(node: &Node) -> u64 {
    (node.mesh().cert().expires - T0) / DAY
}

async fn cert_of(node: &Node, name: &str) -> NodeCert {
    let all = certs::list(&node.app().operations).await.unwrap();
    all.into_iter().find(|c| c.name == name).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn the_inbox_warns_the_owners_and_a_renewal_needs_no_restart() {
    let w = World::new();
    let a = w.start("a").await.unwrap();
    let (mut ana, mut ben) = (Client::new(&a), Client::new(&a));
    let (code, _) = a.app().new_claim(true).await.unwrap();
    let body = json!({"code": code, "name": "Ana"});
    assert_eq!(ana.send("POST", "/claim", body).await.0, 200);
    let (_, inv) = ana.send("POST", "/invites", json!({})).await;
    let body = json!({"code": inv["code"], "name": "Ben"});
    assert_eq!(ben.send("POST", "/claim", body).await.0, 200);

    // 31 days before the end: nothing to say.
    w.wall.advance(334 * DAY);
    a.app().problems.reconcile().await.unwrap();
    assert_eq!(ana.warnings().await, []);
    w.wall.advance(2 * DAY);
    a.app().problems.reconcile().await.unwrap();
    let open = ana.warnings().await;
    assert_eq!(open.len(), 1, "{open:?}");
    let command = format!("renew --node {}", a.mesh().id());
    assert!(open[0].0.ends_with(&command), "{open:?}");
    assert!(!open[0].1);
    assert_eq!(ben.warnings().await, []);

    let (s, v) = ana.send("GET", "/certificates", Value::Null).await;
    assert_eq!(s, 200);
    let old: NodeCert = serde_json::from_value(v["nodes"][0].clone()).unwrap();
    let new = w.renewed(&old, 336);
    let send = |c: &Cert| json!({ "cert": c });

    // A member sees and renews nothing.
    let (s, _) = ben.send("GET", "/certificates", Value::Null).await;
    assert_eq!(s, 403);
    assert_eq!(ben.send("POST", "/certificates", send(&new)).await.0, 403);
    // Another key, another name, and a node that is not in the deployment.
    let now = T0 + 336 * DAY;
    let mut body = new.body_unchecked().unwrap();
    let forged = OwnerKey::generate().certify(&body);
    assert_eq!(
        ana.send("POST", "/certificates", send(&forged)).await.0,
        400
    );
    body.name = "b".into();
    let named = w.owner.certify(&body);
    assert_eq!(ana.send("POST", "/certificates", send(&named)).await.0, 400);
    let id = node_id(&w.dir("c")).unwrap().to_string();
    let other = w
        .owner
        .certify(&CertBody::new("dep-1", &id, "c", Spaces::All, now));
    assert_eq!(ana.send("POST", "/certificates", send(&other)).await.0, 404);
    assert_eq!(end_day(&a), 365, "nothing changed");

    let (s, v) = ana.send("POST", "/certificates", send(&new)).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(end_day(&a), 336 + 365);
    // The older one does not come back.
    let (s, _) = ana.send("POST", "/certificates", send(&old.cert)).await;
    assert_eq!(s, 200);
    assert_eq!(end_day(&a), 336 + 365);
    a.app().problems.reconcile().await.unwrap();
    let closed = ana.warnings().await;
    assert_eq!(closed.len(), 1);
    assert!(closed[0].1, "{closed:?}");
    a.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn another_node_takes_its_renewed_certificate_also_after_the_end() {
    let w = World::new();
    let a = w.start("a").await.unwrap();
    let b = w.start("b").await.unwrap();
    b.mesh().join(&a.mesh().ticket()).await.unwrap();

    // Both are renewed at node a; node b finds its own in the referee.
    w.wall.advance(350 * DAY);
    for name in ["a", "b"] {
        let c = cert_of(&a, name).await;
        let new = w.renewed(&c, 350);
        assert!(
            certs::store(&a.app().operations, &new)
                .await
                .is_ok_and(|new| new)
        );
    }
    certs::turn(&b.app().operations).await;
    assert_eq!(end_day(&b), 350 + 365);
    // Past the first end, the two still work together, with no restart.
    w.wall.advance(20 * DAY);
    b.mesh().ping(a.mesh().id()).await.unwrap();
    a.mesh().ping(b.mesh().id()).await.unwrap();

    // The secret of the container still holds the first membership.
    b.stop().await;
    let b = w.start("b").await.unwrap();
    assert_eq!(end_day(&b), 350 + 365);
    b.stop().await;
    a.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_ended_certificate_stops_the_start_until_the_owner_renews_it() {
    let w = World::new();
    let a = w.start("a").await.unwrap();
    let b = w.start("b").await.unwrap();
    b.stop().await;
    w.wall.advance(366 * DAY);
    let e = w.start("b").await.err().expect("no start");
    assert!(e.contains("the certificate expired"), "{e}");

    let new = w.renewed(&cert_of(&a, "b").await, 366);
    assert!(
        certs::store(&a.app().operations, &new)
            .await
            .is_ok_and(|new| new)
    );
    let b = w.start("b").await.unwrap();
    assert_eq!(end_day(&b), 366 + 365);
    b.stop().await;
    a.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_removed_node_gets_no_new_certificate() {
    let w = World::new();
    let a = w.start("a").await.unwrap();
    let b = w.start("b").await.unwrap();
    let id = b.mesh().id().to_string();
    b.stop().await;
    let new = w.renewed(&cert_of(&a, "b").await, 340);
    w.wall.advance(340 * DAY);
    let gone = w.owner.remove("dep-1", &id, T0 + 340 * DAY);
    a.mesh().apply_removals(&[gone]).unwrap();

    let all = certs::list(&a.app().operations).await.unwrap();
    assert!(all.iter().all(|c| c.name != "b"), "{all:?}");
    assert!(certs::store(&a.app().operations, &new).await.is_err());
    a.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_node_with_the_owner_key_renews_by_itself() {
    let w = World::new();
    let dir = w.dir("a").join("owner");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("owner.key"), w.owner.to_bytes()).unwrap();
    let a = w.start("a").await.unwrap();
    let b = w.start("b").await.unwrap();
    let c = w.start("c").await.unwrap();
    for n in [&b, &c] {
        n.mesh().join(&a.mesh().ticket()).await.unwrap();
    }
    c.stop().await;

    // Before the Inbox warns, for each node that answers.
    w.wall.advance(325 * DAY);
    certs::renew_by_key(&a.app().operations).await.unwrap();
    // The loop of the node renews too. If it was first, it can still be about
    // to use the certificate that it stored.
    until("node a uses its renewed certificate", async || {
        end_day(&a) == 325 + 365
    })
    .await;
    let end = |c: NodeCert| (c.expires / 1000 - T0) / DAY;
    assert_eq!(end(cert_of(&a, "b").await), 325 + 365);
    assert_eq!(end(cert_of(&a, "c").await), 365, "it is off");
    b.stop().await;
    a.stop().await;

    // The computer was off past the end.
    w.wall.advance(400 * DAY);
    let a = w.start("a").await.unwrap();
    assert_eq!(end_day(&a), 725 + 365);
    a.stop().await;
}
