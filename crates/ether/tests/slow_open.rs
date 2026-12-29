//! An open of a space that takes longer than the lease (a restore on a slow
//! disk) costs no lease: the node keeps the lead of the space that opens
//! and of every other space, and the claim and the writes to the
//! deployment space go through.
//!
//! On a slow CI runner, opens of empty spaces took 6 to 22 s, longer than
//! the 2 s lease here and the 10 s default. The lease task waited for the
//! open inside its turn, on a runtime worker: the space that opened lost
//! its lease, and so did others, and `POST /claim` failed with "no node
//! leads space deployment now" or "this node lost the lead of space
//! deployment before the write was in the store".
//!
//! The test holds an open with a hook that blocks the thread of the open,
//! as a slow disk does. The hold is the input of the test: it lasts at
//! least two and a half leases, and until each lease has renewed three
//! times since the hold started (a renewal comes every third of a lease;
//! the test waits for the renewals instead of counting on a slow runner to
//! fit them in the time). The checks read the lease records on the
//! referee: each lease is still the first one (epoch 1). A renewal that
//! comes late keeps the lease at its epoch (see `Elector::tick`), so a
//! slow runner does not change the outcome.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use ether::Node;
use ether_config::config::{NetworkKind, NodeConfig};
use ether_lease::{FolderStore, LeaseRecord, ObjectStore};
use ether_mesh::node_id;
use ether_trust::{CertBody, ManualWall, Membership, OwnerKey, Spaces, TrustRoot};
use reqwest::StatusCode;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::sync::mpsc;

const T0: u64 = 1_800_000_000;
const LEASE: Duration = Duration::from_secs(2);

/// Holds the first open of each space for which the test gives a release:
/// it says that the open started, then blocks its thread until the release.
struct Holds {
    waiting: Mutex<Vec<(String, std::sync::mpsc::Receiver<()>)>>,
    started: mpsc::UnboundedSender<String>,
}

impl Holds {
    fn hook(self: &Arc<Self>) -> ether_core::spaces::OpenHook {
        let me = self.clone();
        Arc::new(move |space: &str| {
            let held = {
                let mut w = me.waiting.lock().unwrap();
                let i = w.iter().position(|(p, _)| space.starts_with(p.as_str()));
                i.map(|i| w.remove(i))
            };
            if let Some((_, release)) = held {
                let _ = me.started.send(space.to_string());
                let _ = release.recv();
            }
        })
    }

    /// Holds the next open of a space whose name starts with `prefix`.
    fn hold(&self, prefix: &str) -> std::sync::mpsc::Sender<()> {
        let (tx, rx) = std::sync::mpsc::channel();
        self.waiting.lock().unwrap().push((prefix.to_string(), rx));
        tx
    }
}

/// The epoch and holder of the lease of `space` on the referee.
async fn lease(referee: &FolderStore, space: &str) -> LeaseRecord {
    let (raw, _) = referee
        .get(&format!("spaces/{space}/lease"))
        .await
        .unwrap()
        .expect("a lease record");
    serde_json::from_slice(&raw).unwrap()
}

/// Waits until the lease of `space` has renewed `n` times after beat
/// `from`. A lease that stops renewing fails the test, after a minute
/// (thirty leases), so a broken build does not hang.
async fn renewed(referee: &FolderStore, space: &str, from: u64, n: u64) -> LeaseRecord {
    let start = tokio::time::Instant::now();
    loop {
        let rec = lease(referee, space).await;
        if rec.beat >= from + n {
            return rec;
        }
        assert!(
            start.elapsed() < LEASE * 30,
            "{space}: no {n} renewals while the open was held: {rec:?}"
        );
        tokio::time::sleep(LEASE / 10).await;
    }
}

async fn send(
    http: &reqwest::Client,
    base: &str,
    method: &str,
    path: &str,
    cookie: Option<&str>,
    body: Value,
) -> (StatusCode, Value, Option<String>) {
    let mut req = http.request(method.parse().unwrap(), format!("{base}/api/v1{path}"));
    if let Some(c) = cookie {
        req = req.header("cookie", c);
    }
    let resp = req.json(&body).send().await.unwrap();
    let cookie = resp
        .headers()
        .get("set-cookie")
        .map(|c| c.to_str().unwrap().split(';').next().unwrap().to_string());
    let status = resp.status();
    let text = resp.text().await.unwrap();
    (
        status,
        serde_json::from_str(&text).unwrap_or(Value::Null),
        cookie,
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn an_open_longer_than_the_lease_costs_no_lease() {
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
    cfg.space_lease_ms = LEASE.as_millis() as u64;
    let referee = FolderStore::new(tmp.path().join("referee")).unwrap();

    let (started_tx, mut started) = mpsc::unbounded_channel();
    let holds = Arc::new(Holds {
        waiting: Mutex::new(Vec::new()),
        started: started_tx,
    });
    let release_deployment = holds.hold("deployment");
    let release_me = holds.hold("me-");
    let hook = holds.hook();

    // 1. The first open of the deployment space, at the start, is held.
    let start = tokio::spawn(async move {
        Node::start_with_open_hook(&dir, &cfg, Some(member), ManualWall::new(T0), hook).await
    });
    assert_eq!(started.recv().await.unwrap(), "deployment");
    tokio::time::sleep(LEASE * 5 / 2).await;
    // The lease renewed while the open was held, and is still the first.
    let rec = renewed(&referee, "deployment", 0, 3).await;
    assert_eq!(
        (rec.holder.as_str(), rec.epoch),
        (id.as_str(), 1),
        "{rec:?}"
    );
    release_deployment.send(()).unwrap();
    let node = start.await.unwrap().expect("the node starts");
    let base = format!("http://{}", node.http());
    let http = reqwest::Client::new();

    // The claim writes to the deployment space: the node still leads it.
    let (code, _) = node.app().new_claim(true).await.unwrap();
    let (status, ana, cookie) = send(
        &http,
        &base,
        "POST",
        "/claim",
        None,
        json!({"code": code, "name": "Ana"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{ana}");
    let cookie = cookie.expect("a session");
    let rec = lease(&referee, "deployment").await;
    assert_eq!(
        (rec.holder.as_str(), rec.epoch),
        (id.as_str(), 1),
        "{rec:?}"
    );

    // 2. The open of Ana's own space is held; the other leases renew and
    // the deployment space takes writes all along.
    let me = ana["space"].as_str().unwrap().to_string();
    node.app().spaces.want(&me);
    assert_eq!(started.recv().await.unwrap(), me);
    let before: Vec<u64> = {
        let mut b = Vec::new();
        for space in ["deployment", "default", me.as_str()] {
            b.push(lease(&referee, space).await.beat);
        }
        b
    };
    tokio::time::sleep(LEASE * 5 / 2).await;
    let (status, inv, _) = send(&http, &base, "POST", "/invites", Some(&cookie), json!({})).await;
    assert_eq!(status, StatusCode::OK, "{inv}");
    // No lease changed hands, and each renewed while the open was held.
    for (space, from) in ["deployment", "default", me.as_str()]
        .into_iter()
        .zip(before)
    {
        let rec = renewed(&referee, space, from, 3).await;
        assert_eq!(
            (rec.holder.as_str(), rec.epoch),
            (id.as_str(), 1),
            "{space}: {rec:?}"
        );
    }
    release_me.send(()).unwrap();
    let (status, v, _) = send(
        &http,
        &base,
        "PATCH",
        "/deployment",
        Some(&cookie),
        json!({"name": "After the slow opens"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{v}");
    node.stop().await;
}
