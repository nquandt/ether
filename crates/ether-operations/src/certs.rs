//! Node certificates that end soon, and their renewal with no manual step on
//! the node.
//!
//! - **A renewed certificate goes through the referee**, at
//!   `certs/<node id>.json`. It holds no secret, so it can lie there in the
//!   clear. Each node looks for its own ([`turn`]), checks the signature of
//!   the owner, keeps it in `member.json` and uses it at once. A node whose
//!   certificate ends soon, or ended while it was off, looks before it joins
//!   the mesh ([`at_start`]).
//! - **Only the owner key signs.** `ether owner renew` runs on the computer
//!   with that key. It gets the current certificates ([`list`]) and signs
//!   only those that the owner signed before, so no node can add a member
//!   with it.
//! - **A node that has the owner key** in its data folder (`ether up` and a
//!   personal install make it there) renews by itself: its own certificate,
//!   and those of the nodes that answer ([`renew_by_key`]).
//! - **The Inbox** warns the owners from 30 days before an end (see
//!   `ether-problems`).

use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Json;
use axum::extract::State;
use ether_api::certs::*;
use ether_bucket::{Bucket, Location};
use ether_lease::{Cond, ObjectStore, StoreError};
use ether_mesh::{Cert, CertBody};
use ether_trust::{DAY, Membership, OwnerKey, RENEW_WITHIN, TrustRoot, Wall};
use serde::{Deserialize, Serialize};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use crate::Operations;
use crate::api::S;
use ether_api::setup::ApiError;
use ether_http::{Fail, Me, R, bad, forbidden, not_found};

/// A node with the owner key renews this long before the end, so the Inbox
/// has nothing to warn about.
const BY_KEY_WITHIN: u64 = RENEW_WITHIN + 15 * DAY;
/// The Inbox speaks of a certificate that ended for this long. After that
/// the node is gone.
const GONE_AFTER: u64 = 30 * DAY;
/// How long a list of the certificates is good for the Inbox (seconds).
const LIST_FOR: u64 = 120;
/// How often a node looks for a renewed certificate when its own does not
/// end soon, and how often a node with the owner key looks at all of them
/// (seconds).
const LOOK_EVERY: u64 = 600;
const BY_KEY_EVERY: u64 = 3600;
/// A node that does not answer in this time is not renewed now.
const PING_LIMIT: Duration = Duration::from_secs(5);
/// How often a write of a certificate starts again after another writer was
/// first.
const TRIES: usize = 10;

/// The certificates of a node, as this module keeps them.
pub struct Ctl {
    referee: Arc<Mutex<Bucket>>,
    /// The last list, and when it was read.
    last: Mutex<Option<(u64, Vec<NodeCert>)>>,
    next_look: AtomicU64,
    next_by_key: AtomicU64,
}

impl Ctl {
    pub fn new(referee: Arc<Mutex<Bucket>>) -> Self {
        Ctl {
            referee,
            last: Mutex::new(None),
            next_look: AtomicU64::new(0),
            next_by_key: AtomicU64::new(0),
        }
    }

    fn referee(&self) -> Bucket {
        self.referee.lock().expect("lock").clone()
    }
}

fn key(node: &str) -> String {
    format!("certs/{node}.json")
}

/// The certificate in a node record or in a renewal: both hold it as `cert`.
#[derive(Serialize, Deserialize)]
struct Held {
    cert: Cert,
}

async fn held(referee: &Bucket, key: &str) -> Result<Option<Cert>, String> {
    let raw = referee.get(key).await.map_err(|e| e.to_string())?;
    Ok(raw
        .and_then(|(raw, _)| serde_json::from_slice::<Held>(&raw).ok())
        .map(|h| h.cert))
}

fn view(b: &CertBody, cert: Cert) -> NodeCert {
    NodeCert {
        node: b.node.clone(),
        name: b.name.clone(),
        expires: b.expires * 1000,
        cert,
    }
}

/// The newest certificate of each node that is not removed, by name.
pub async fn list(app: &Operations) -> Result<Vec<NodeCert>, String> {
    let referee = app.certs.referee();
    let mesh = app.spaces.mesh();
    let removed = mesh.removals();
    let mut out = Vec::new();
    let keys = referee.list("nodes/").await.map_err(|e| e.to_string())?;
    for k in keys {
        let Some(id) = k
            .strip_prefix("nodes/")
            .and_then(|k| k.strip_suffix(".json"))
        else {
            continue;
        };
        if removed.contains(id) {
            continue;
        }
        let mut best: Option<NodeCert> = None;
        for k in [k.clone(), key(id)] {
            let Some(cert) = held(&referee, &k).await? else {
                continue;
            };
            // One that no owner signed counts for nothing.
            if let Ok(b) = cert.signed(mesh.trust())
                && b.node == id
                && best.as_ref().is_none_or(|x| x.expires < b.expires * 1000)
            {
                best = Some(view(&b, cert));
            }
        }
        out.extend(best);
    }
    out.sort_by(|a, b| (&a.name, &a.node).cmp(&(&b.name, &b.node)));
    Ok(out)
}

/// The certificates that end soon, or that ended not long ago, for the
/// Inbox.
pub async fn ending(app: &Operations) -> Result<Vec<NodeCert>, String> {
    let now = app.storage.wall();
    let known = app.certs.last.lock().expect("lock").clone();
    let all = match known {
        Some((at, l)) if now < at + LIST_FOR => l,
        _ => {
            let l = list(app).await?;
            *app.certs.last.lock().expect("lock") = Some((now, l.clone()));
            l
        }
    };
    Ok(all
        .into_iter()
        .filter(|c| {
            let end = c.expires / 1000;
            end <= now + RENEW_WITHIN && now < end + GONE_AFTER
        })
        .collect())
}

/// Keeps a renewed certificate for its node. False: the node has one that
/// lasts as long.
pub async fn store(app: &Operations, cert: &Cert) -> Result<bool, Fail> {
    let mesh = app.spaces.mesh();
    let claimed = cert.body_unchecked().map_err(|e| bad(e.to_string()))?;
    let b = cert
        .check(
            mesh.trust(),
            &claimed.node,
            app.storage.wall(),
            &mesh.removals(),
        )
        .map_err(|e| bad(e.to_string()))?;
    let all = list(app).await.map_err(unavailable)?;
    let Some(old) = all.iter().find(|c| c.node == b.node) else {
        return Err(not_found("node"));
    };
    let o = old.cert.body_unchecked().map_err(|e| bad(e.to_string()))?;
    if (&o.name, &o.spaces) != (&b.name, &b.spaces) {
        return Err(bad(
            "the new certificate has another name or other spaces: give it to the node as a new membership",
        ));
    }
    if b.expires <= o.expires {
        return Ok(false);
    }
    let stored = put(&app.certs.referee(), mesh.trust(), &b, cert)
        .await
        .map_err(unavailable)?;
    if !stored {
        return Ok(false);
    }
    // The Inbox item closes at the next look, which is now.
    *app.certs.last.lock().expect("lock") = None;
    if b.node == app.node_id {
        mesh.renew(cert).map_err(|e| bad(e.to_string()))?;
        app.updater.wake.notify_one();
    }
    app.refusals.wake();
    Ok(true)
}

/// Writes the certificate, whose body is `b`. False: there is one that lasts
/// as long. The node's loop and an owner can renew at the same moment, so the
/// second one reads again and does not fail.
async fn put<S: ObjectStore>(
    referee: &S,
    trust: &TrustRoot,
    b: &CertBody,
    cert: &Cert,
) -> Result<bool, String> {
    let raw = serde_json::to_vec(&Held { cert: cert.clone() }).map_err(|e| e.to_string())?;
    let key = key(&b.node);
    for _ in 0..TRIES {
        let cond = match referee.get(&key).await.map_err(|e| e.to_string())? {
            Some((old, v)) => {
                let old = serde_json::from_slice::<Held>(&old).ok();
                // One that no owner signed counts for nothing.
                if let Some(Ok(old)) = old.map(|h| h.cert.signed(trust))
                    && old.node == b.node
                    && old.expires >= b.expires
                {
                    return Ok(false);
                }
                Cond::IfMatch(v)
            }
            None => Cond::IfAbsent,
        };
        match referee.put(&key, &raw, cond).await {
            Ok(_) => return Ok(true),
            Err(StoreError::Conflict) => continue,
            Err(e) => return Err(e.to_string()),
        }
    }
    Err("other nodes keep changing the certificate".into())
}

fn unavailable(e: String) -> Fail {
    ether_core::spaces::SpaceError::Unavailable(e).into()
}

/// The owner key in the data folder of a node, if there is one for `trust`.
fn owner_key(dir: &Path, trust: &TrustRoot) -> Option<OwnerKey> {
    let raw = std::fs::read(dir.join("owner").join("owner.key")).ok()?;
    let key = OwnerKey::from_bytes(&raw).ok()?;
    trust.owners.contains(&key.id()).then_some(key)
}

/// Before the node joins the mesh: the membership to start with. If the
/// current one ends soon or ended, this is a renewed one, signed with the
/// owner key of the data folder or found in the referee at `at`. Trouble is only
/// logged: the node then starts, or not, with what it has.
pub async fn at_start(
    dir: &Path,
    base_url: Option<&str>,
    at: &Location,
    given: Option<Membership>,
    wall: &impl Wall,
) -> Option<Membership> {
    let current = match &given {
        Some(m) => m.clone(),
        None => {
            let raw = std::fs::read(dir.join(ether_mesh::MEMBER_FILE)).ok()?;
            serde_json::from_slice::<Membership>(&raw).ok()?
        }
    };
    let now = wall.unix();
    let Ok(body) = current.cert.signed(&current.trust) else {
        return given;
    };
    if body.expires > now + BY_KEY_WITHIN {
        return given;
    }
    let renewed = match owner_key(dir, &current.trust) {
        Some(k) => k
            .renew(&current.trust, &current.cert, now)
            .map(Some)
            .map_err(|e| e.to_string()),
        None => find(dir, base_url, at, &body).await,
    };
    let cert = match renewed {
        Ok(Some(c)) => c,
        Ok(None) => return given,
        Err(e) => {
            eprintln!("the certificate of this node ends soon, and no new one was found: {e}");
            return given;
        }
    };
    match cert.signed(&current.trust) {
        Ok(b)
            if (&b.node, &b.name, &b.spaces) == (&body.node, &body.name, &body.spaces)
                && b.expires > body.expires =>
        {
            ether_data::log::log_line(&format!("the certificate of {} is renewed", b.name));
            Some(Membership {
                trust: current.trust,
                cert,
            })
        }
        _ => given,
    }
}

/// Reads the renewed certificate from the referee before the node runs.
async fn find(
    dir: &Path,
    base_url: Option<&str>,
    at: &Location,
    body: &CertBody,
) -> Result<Option<Cert>, String> {
    let url = base_url.unwrap_or_default();
    let issuer = crate::issuer::Issuer::load(dir, url, &body.deployment, &body.node)
        .map_err(|e| e.to_string())?;
    let ctx = ether_bucket::OpenCtx {
        signer: Some(Arc::new(issuer) as Arc<dyn ether_bucket::AssertionSigner>),
        clock: None,
    };
    let referee = crate::storage::open(dir, at, &ctx).map_err(|e| e.to_string())?;
    held(&referee, &key(&body.node)).await
}

/// One turn of a running node: takes its renewed certificate, and with the
/// owner key renews what ends soon.
pub async fn turn(app: &Operations) {
    let now = app.storage.wall();
    let mesh = app.spaces.mesh();
    let soon = mesh.cert().expires <= now + RENEW_WITHIN;
    if soon || now >= app.certs.next_look.load(Ordering::Relaxed) {
        app.certs
            .next_look
            .store(now + LOOK_EVERY, Ordering::Relaxed);
        if let Err(e) = take(app).await {
            eprintln!("the renewed certificate of this node: {e}");
        }
    }
    if now >= app.certs.next_by_key.load(Ordering::Relaxed) {
        app.certs
            .next_by_key
            .store(now + BY_KEY_EVERY, Ordering::Relaxed);
        if let Err(e) = renew_by_key(app).await {
            eprintln!("the renewal of the certificates: {e}");
        }
    }
}

/// Uses the renewed certificate of this node, if there is one.
pub async fn take(app: &Operations) -> Result<bool, String> {
    let Some(cert) = held(&app.certs.referee(), &key(&app.node_id)).await? else {
        return Ok(false);
    };
    let new = app.spaces.mesh().renew(&cert).map_err(|e| e.to_string())?;
    if new {
        ether_data::log::log_line("this node uses its renewed certificate");
        app.updater.wake.notify_one();
    }
    Ok(new)
}

/// Renews what ends soon, if this node's data folder has the owner key: its
/// own certificate, and that of each other node that answers. A node that is
/// gone is not renewed, so its certificate ends.
pub async fn renew_by_key(app: &Operations) -> Result<usize, String> {
    let mesh = app.spaces.mesh();
    let Some(key) = owner_key(&app.data_dir, mesh.trust()) else {
        return Ok(0);
    };
    let now = app.storage.wall();
    let mut done = 0;
    for c in list(app).await? {
        let own = c.node == app.node_id;
        let end = c.expires / 1000;
        if end > now + BY_KEY_WITHIN || (!own && end <= now) {
            continue;
        }
        if !own {
            let Ok(id) = c.node.parse() else { continue };
            let up = tokio::time::timeout(PING_LIMIT, mesh.ping(id)).await;
            if !matches!(up, Ok(Ok(_))) {
                continue;
            }
        }
        let cert = key
            .renew(mesh.trust(), &c.cert, now)
            .map_err(|e| e.to_string())?;
        if store(app, &cert).await.map_err(|e| e.parts().1)? {
            ether_data::log::log_line(&format!("the certificate of {} is renewed", c.name));
            done += 1;
        }
    }
    Ok(done)
}

/// What `ether owner renew` does with the certificates of a deployment.
#[derive(Debug, Default, PartialEq)]
pub struct Picked<'a> {
    pub renew: Vec<&'a NodeCert>,
    /// They ended before: the owner names one to renew it.
    pub ended: Vec<&'a NodeCert>,
}

/// The certificates to renew at `now` (seconds): that of `node` (an ID or a
/// name), else each one that ends soon.
pub fn pick<'a>(all: &'a [NodeCert], node: Option<&str>, now: u64) -> Result<Picked<'a>, String> {
    if let Some(n) = node {
        let hits: Vec<&NodeCert> = all.iter().filter(|c| c.node == n || c.name == n).collect();
        return match hits.len() {
            0 => Err(format!("no node {n} in this deployment")),
            1 => Ok(Picked {
                renew: hits,
                ended: Vec::new(),
            }),
            _ => Err(format!("more than one node is named {n}: give the node ID")),
        };
    }
    let soon = all
        .iter()
        .filter(|c| c.expires / 1000 <= now + RENEW_WITHIN);
    let (ended, renew) = soon.partition(|c| c.expires / 1000 <= now);
    Ok(Picked { renew, ended })
}

// ---- The API ----

pub fn routes() -> OpenApiRouter<Arc<Operations>> {
    OpenApiRouter::new().routes(routes!(certificates, renew_certificate))
}

/// The certificates of the nodes, for `ether owner renew` (owner).
#[utoipa::path(get, path = "/certificates", tag = "nodes",
    responses((status = 200, body = CertsView), (status = 403, body = ApiError)))]
async fn certificates(State(app): S, p: Me) -> R<CertsView> {
    if !p.owner {
        return Err(forbidden("only an owner can see the certificates"));
    }
    let nodes = list(&app).await.map_err(unavailable)?;
    Ok(Json(CertsView { nodes }))
}

/// Gives a node its renewed certificate, signed with the owner key (owner).
/// The node takes it by itself, with no restart.
#[utoipa::path(post, path = "/certificates", tag = "nodes", request_body = Renewal,
    responses((status = 200, body = CertsView), (status = 400, body = ApiError), (status = 403, body = ApiError), (status = 404, body = ApiError)))]
async fn renew_certificate(State(app): S, p: Me, Json(b): Json<Renewal>) -> R<CertsView> {
    if !p.owner {
        return Err(forbidden("only an owner can renew a certificate"));
    }
    store(&app, &b.cert).await?;
    let nodes = list(&app).await.map_err(unavailable)?;
    Ok(Json(CertsView { nodes }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ether_lease::{MemStore, Version};
    use ether_trust::Spaces;

    fn cert(node: &str, name: &str, days: u64) -> NodeCert {
        let issued = 1_000 * DAY + days * DAY - ether_trust::CERT_LIFE;
        let b = CertBody::new("dep-1", node, name, Spaces::All, issued);
        view(&b, OwnerKey::generate().certify(&b))
    }

    #[test]
    fn the_owner_renews_what_ends_soon_and_names_what_ended() {
        let now = 1_000 * DAY + 10 * DAY;
        let all = [
            cert("n1", "web", 9),
            cert("n2", "gateway", 40),
            cert("n3", "desk", 41),
            cert("n4", "desk", 200),
        ];
        let p = pick(&all, None, now).unwrap();
        assert_eq!(p.renew, [&all[1]]);
        assert_eq!(p.ended, [&all[0]]);
        assert_eq!(pick(&all, Some("web"), now).unwrap().renew, [&all[0]]);
        assert_eq!(pick(&all, Some("n4"), now).unwrap().renew, [&all[3]]);
        assert!(pick(&all, Some("desk"), now).is_err(), "two have the name");
        assert!(pick(&all, Some("n9"), now).is_err());
    }

    /// A store that lets the other writer go on after each read, so two
    /// writers always read the same version.
    struct Overlap(MemStore);

    impl ObjectStore for Overlap {
        async fn get(&self, key: &str) -> Result<Option<(Vec<u8>, Version)>, StoreError> {
            let got = self.0.get(key).await;
            tokio::task::yield_now().await;
            got
        }

        async fn put(&self, key: &str, data: &[u8], cond: Cond) -> Result<Version, StoreError> {
            self.0.put(key, data, cond).await
        }

        async fn list(&self, prefix: &str) -> Result<Vec<String>, StoreError> {
            self.0.list(prefix).await
        }
    }

    /// The node's loop and an owner renew the same certificate at the same
    /// moment: neither fails, and the one that lasts longer stays.
    #[tokio::test]
    async fn two_renewals_at_the_same_moment_keep_the_longer_one() {
        let owner = OwnerKey::generate();
        let trust = TrustRoot {
            deployment: "dep-1".into(),
            owners: vec![owner.id()],
        };
        let signed = |day| {
            let b = CertBody::new("dep-1", "n1", "web", Spaces::All, day * DAY);
            let c = owner.certify(&b);
            (b, c)
        };
        for (first, second, wrote) in [(20, 20, false), (20, 10, false), (10, 20, true)] {
            let referee = Overlap(MemStore::new());
            // With no renewal yet, and then with an old one to replace.
            for later in [0, 100] {
                let (a, b) = (signed(first + later), signed(second + later));
                let both = tokio::join!(
                    biased;
                    put(&referee, &trust, &a.0, &a.1),
                    put(&referee, &trust, &b.0, &b.1)
                );
                assert_eq!(both, (Ok(true), Ok(wrote)), "{first} and {second}");
                let (raw, _) = referee.0.get(&key("n1")).await.unwrap().unwrap();
                let kept: Held = serde_json::from_slice(&raw).unwrap();
                let end = kept.cert.signed(&trust).unwrap().expires;
                assert_eq!(end, a.0.expires.max(b.0.expires));
            }
        }
    }
}
