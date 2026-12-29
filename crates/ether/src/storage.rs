//! Where the data of the deployment lives: the bucket of the space stores and
//! the referee of the leases. A new deployment keeps both in a folder on its
//! first computer; the owner can test a cloud location (Azure Blob,
//! Cloudflare R2, any S3-compatible store) and move the store there.
//!
//! The credential of a cloud location is a secret. It is kept in
//! `storage.key` in the data folder (only the node's user can read it), never
//! in `config.json`, never in an API answer and never in a log: the types
//! that hold it print `<redacted>`. Azure Blob with Microsoft Entra needs no
//! secret: the location URL holds the tenant and client IDs, and the node
//! gets its token from a managed identity or with its own issuer key
//! ([`crate::issuer`]).

use std::fs;
use std::io;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use ether_bucket::{Bucket, EntraMode, Location, OpenCtx};
use ether_lease::{Cond, Elector, ElectorConfig, ManualClock, ObjectStore, Role, StoreError};
use tokio::sync::{mpsc, watch};

use crate::app::App;
use ether_data::util::{now_ms, random_hex};

use ether_api::storage::*;

/// The file of the storage credential in the data folder.
pub const KEY_FILE: &str = "storage.key";

/// A storage service may be this far off this computer's clock. Azure and S3
/// refuse signed requests at 15 minutes; leases need far less.
const MAX_SKEW_S: i64 = 120;

// ---- The credential ----

/// The stored keys, if any.
pub fn load_keys(dir: &Path) -> Option<Keys> {
    let raw = fs::read(dir.join(KEY_FILE)).ok()?;
    serde_json::from_slice(&raw).ok()
}

/// Stores the keys, readable by the node's user only. Keys with no secret
/// (a folder) remove the file.
pub fn save_keys(dir: &Path, keys: &Keys) -> io::Result<()> {
    if keys.env.is_empty() {
        return match fs::remove_file(dir.join(KEY_FILE)) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        };
    }
    let raw = serde_json::to_vec(keys).map_err(io::Error::other)?;
    ether_os::files::write_private(&dir.join(KEY_FILE), &raw)
}

/// Opens a location of the node config: with the stored keys when they are
/// for this location, else with the environment ([`Location::open`]).
pub fn open(dir: &Path, loc: &Location, ctx: &OpenCtx) -> io::Result<Bucket> {
    match load_keys(dir).filter(|k| k.location == loc.to_string()) {
        Some(k) => k.open(loc, ctx),
        None => loc.open_ctx(|k| std::env::var(k).ok().filter(|v| !v.is_empty()), ctx),
    }
}

/// The kind of credential, for the words of an error.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CredKind {
    Sas,
    Entra,
    Other,
}

impl CredKind {
    pub fn of(loc: &Location, keys: &Keys) -> CredKind {
        if keys.env.contains_key("ETHER_AZURE_SAS") {
            CredKind::Sas
        } else if loc.azure_entra().is_some()
            || (matches!(loc, Location::Azure(_))
                && keys.env.is_empty()
                && std::env::var("ETHER_AZURE_AUTH").is_ok_and(|v| !v.is_empty()))
        {
            CredKind::Entra
        } else {
            CredKind::Other
        }
    }
}

// ---- The connection test ----

/// Tests a candidate location. `Err` only for a candidate that is not a
/// location at all; a failed test is a report with `ok: false`. `ctx` holds
/// the node's issuer, for Entra federation.
pub async fn test(c: &Candidate, ctx: &OpenCtx) -> Result<CheckReport, String> {
    let (loc, keys) = c.resolve()?;
    let mut report = CheckReport {
        ok: false,
        location: loc.public(),
        kind: loc.kind().into(),
        error: None,
        passed: Vec::new(),
        notes: Vec::new(),
    };
    if let Some(e) = loc.azure_entra()
        && e.mode == EntraMode::Federated
        && let Some(s) = &ctx.signer
    {
        let iss = s.issuer();
        if !iss.starts_with("https://") {
            report.notes.push(format!(
                "the issuer is {iss}: Entra reads it from the internet, over HTTPS; set the base URL (base_url) to the public https address of the deployment"
            ));
        }
        report.notes.push(format!(
            "federated credential: issuer {iss}, subject {}, audience {}",
            e.subject.clone().unwrap_or_else(|| s.subject()),
            e.audience
                .clone()
                .unwrap_or_else(|| ether_bucket::entra::AZURE_AUDIENCE.into())
        ));
    }
    let bucket = match keys.open(&loc, ctx) {
        Ok(b) => b,
        Err(e) => {
            report.error = Some(e.to_string());
            return Ok(report);
        }
    };
    let cred = CredKind::of(&loc, &keys);
    match check(&bucket, cred, &mut report.passed, &mut report.notes).await {
        Ok(()) => report.ok = true,
        Err(e) => report.error = Some(e),
    }
    Ok(report)
}

#[derive(Clone, Copy)]
enum Step {
    Reach,
    Write,
    Read,
    List,
    Delete,
}

/// The real check: everything that the store and the leases need, under a
/// new prefix `ether-check-<random>/`, which it deletes again.
pub async fn check(
    b: &Bucket,
    cred: CredKind,
    passed: &mut Vec<String>,
    notes: &mut Vec<String>,
) -> Result<(), String> {
    let why = |s: Step, e: StoreError| explain(s, &e, cred);
    if let Some(t) = b.server_time().await.map_err(|e| why(Step::Reach, e))? {
        let skew = t - (now_ms() / 1000) as i64;
        if skew.abs() > MAX_SKEW_S {
            return Err(format!(
                "clock skew: this computer's clock is {} s {} the storage service; set the clock right and test again",
                skew.abs(),
                if skew > 0 { "behind" } else { "ahead of" }
            ));
        }
        passed.push("reach the service, clocks agree".into());
    }
    let p = format!("ether-check-{}", random_hex(6));
    let a = format!("{p}/a");
    let v1 = b
        .put(&a, b"one", Cond::IfAbsent)
        .await
        .map_err(|e| why(Step::Write, e))?;
    passed.push("write".into());
    match b.put(&a, b"again", Cond::IfAbsent).await {
        Err(StoreError::Conflict) => {}
        Ok(_) => {
            return Err(
                "the store does not refuse a second create (If-None-Match); it cannot hold leases"
                    .into(),
            );
        }
        Err(e) => return Err(why(Step::Write, e)),
    }
    match b.get(&a).await.map_err(|e| why(Step::Read, e))? {
        Some((data, _)) if data == b"one" => {}
        _ => return Err("read: the object read back is not the one written".into()),
    }
    passed.push("read".into());
    b.put(&a, b"two", Cond::IfMatch(v1.clone()))
        .await
        .map_err(|e| why(Step::Write, e))?;
    match b.put(&a, b"three", Cond::IfMatch(v1)).await {
        Err(StoreError::Conflict) => {}
        Ok(_) => {
            return Err(
                "the store does not refuse a stale conditional write (If-Match); it cannot hold leases"
                    .into(),
            );
        }
        Err(e) => return Err(why(Step::Write, e)),
    }
    passed.push("conditional write".into());
    let keys = b
        .list(&format!("{p}/"))
        .await
        .map_err(|e| why(Step::List, e))?;
    if !keys.contains(&a) {
        return Err("list: the object written is not in the list".into());
    }
    passed.push("list".into());
    if b.get(&format!("{p}/none"))
        .await
        .map_err(|e| why(Step::Read, e))?
        .is_some()
    {
        return Err("read: an object that was never written is there".into());
    }
    lease_check(b, &format!("{p}/lease")).await?;
    passed.push("lease".into());
    let mut left = 0;
    for k in [a, format!("{p}/lease")] {
        if let Err(e) = b.delete(&k).await {
            if left == 0 {
                notes.push(format!(
                    "{}: the test left small objects under {p}/; Ether does not need to delete",
                    explain(Step::Delete, &e, cred)
                ));
            }
            left += 1;
        }
    }
    if left == 0 {
        passed.push("delete".into());
    }
    Ok(())
}

/// The lease contract on this store: a first node leads, a second follows,
/// and after a release the second leads with a higher epoch.
async fn lease_check(b: &Bucket, key: &str) -> Result<(), String> {
    let clock = ManualClock::new();
    let cfg = ElectorConfig {
        ttl: Duration::from_secs(15),
        grace: Duration::from_secs(3),
    };
    let mut one = Elector::new(b.clone(), clock.clone(), key, "check-one", cfg.clone());
    let mut two = Elector::new(b.clone(), clock, key, "check-two", cfg);
    let bad = |what: &str| format!("lease: {what}");
    let e = |x: StoreError| bad(&x.to_string());
    if one.tick().await.map_err(e)? != (Role::Leader { epoch: 1 }) {
        return Err(bad("the first node did not lead"));
    }
    if !matches!(
        two.tick().await.map_err(e)?,
        Role::Follower { leader: Some(_) }
    ) {
        return Err(bad("a second node did not follow"));
    }
    one.release().await.map_err(e)?;
    if two.tick().await.map_err(e)? != (Role::Leader { epoch: 2 }) {
        return Err(bad("the lease did not hand over after a release"));
    }
    Ok(())
}

/// An error of the storage service in words. The raw error (a status and an
/// error code, never a URL) follows in brackets.
fn explain(step: Step, e: &StoreError, cred: CredKind) -> String {
    let raw = e.to_string();
    let has = |c: &str| raw.contains(c);
    let (perm, verb) = match step {
        Step::Reach => ("read", "reach the container"),
        Step::Write => ("write or create", "write"),
        Step::Read => ("read", "read"),
        Step::List => ("list", "list"),
        Step::Delete => ("delete", "delete"),
    };
    let words = if has("entra token:") {
        if has("AADSTS700211") || has("AADSTS700213") || has("AADSTS70021") {
            "Entra found no federated credential that matches: check its issuer (the base URL), subject and audience".to_string()
        } else if has("AADSTS50027")
            || has("AADSTS5002738")
            || has("AADSTS700024")
            || has("AADSTS700027")
        {
            "Entra could not check the assertion: the issuer documents must be reachable from the internet at the base URL, and the node's clock must be right".to_string()
        } else if has("AADSTS700016") || has("AADSTS90002") || has("AADSTS900023") {
            "Entra does not know the tenant ID or the client ID: check both".to_string()
        } else {
            "Entra did not give a token: check the tenant ID, the client ID and the federated credential".to_string()
        }
    } else if has("managed identity:") {
        "no managed identity token: the node must run on Azure with a managed identity (for a user-assigned one, give its client ID)".to_string()
    } else if has("ContainerNotFound") {
        "container not found: create the container first, or check its name".to_string()
    } else if has("NoSuchBucket") {
        "bucket not found: create the bucket first, or check its name".to_string()
    } else if has("RequestTimeTooSkewed") {
        "clock skew: set this computer's clock right and test again".to_string()
    } else if has("AuthorizationFailure") {
        "the credential was refused, or the account does not let this network in: check the key or SAS, and the account's firewall".to_string()
    } else if has("AuthorizationPermissionMismatch") || has("AccessDenied") || has(" 403 ") {
        if cred == CredKind::Entra {
            "the identity has no role on the container: assign Storage Blob Data Contributor on the container (a new role can take some minutes)".to_string()
        } else if cred == CredKind::Sas {
            format!("the SAS has no {perm} permission")
        } else {
            format!("the credential may not {verb}")
        }
    } else if has("AuthenticationFailed")
        || has("SignatureDoesNotMatch")
        || has("InvalidAccessKeyId")
    {
        "the credential was refused: check the key or SAS, that it has not expired, and that it is for this account".to_string()
    } else if has("error sending request") || has("dns") || has("connect") || has("timed out") {
        "cannot reach the storage service: check the address and the network".to_string()
    } else {
        return raw;
    };
    format!("{words} ({raw})")
}

// ---- The move ----

/// A move for the node to run.
#[derive(Debug)]
pub struct Job {
    pub to: Location,
    pub keys: Keys,
}

/// The storage of the node: where the store is, and the move in progress.
pub struct Ctl {
    /// The referee and the bucket, as in the config.
    at: Mutex<(Location, Location)>,
    state: watch::Sender<MoveState>,
    jobs: OnceLock<mpsc::UnboundedSender<Job>>,
    issuer: OnceLock<(Arc<crate::issuer::Issuer>, Arc<dyn ether_trust::Wall>)>,
}

impl Ctl {
    pub fn new(referee: Location, bucket: Location) -> Self {
        Ctl {
            at: Mutex::new((referee, bucket)),
            state: watch::Sender::new(MoveState::default()),
            jobs: OnceLock::new(),
            issuer: OnceLock::new(),
        }
    }

    /// The node's issuer, for Entra federation.
    pub fn issuer(&self) -> Option<Arc<crate::issuer::Issuer>> {
        self.issuer.get().map(|(i, _)| i.clone())
    }

    /// Wall time in unix seconds, as the certificates of the mesh use it.
    pub fn wall(&self) -> u64 {
        match self.issuer.get() {
            Some((_, w)) => w.unix(),
            None => ether_data::util::now_ms() / 1000,
        }
    }

    pub(crate) fn set_issuer(
        &self,
        i: Arc<crate::issuer::Issuer>,
        wall: Arc<dyn ether_trust::Wall>,
    ) {
        let _ = self.issuer.set((i, wall));
    }

    /// What opening a location needs besides its credential.
    pub fn ctx(&self) -> OpenCtx {
        OpenCtx {
            signer: self
                .issuer()
                .map(|i| i as Arc<dyn ether_bucket::AssertionSigner>),
            clock: None,
        }
    }

    /// The referee and the bucket.
    pub fn locations(&self) -> (Location, Location) {
        self.at.lock().expect("lock").clone()
    }

    pub(crate) fn set_locations(&self, referee: Location, bucket: Location) {
        *self.at.lock().expect("lock") = (referee, bucket);
    }

    pub fn state(&self) -> MoveState {
        self.state.borrow().clone()
    }

    /// Waits until no move runs, and returns the state.
    pub async fn wait(&self) -> MoveState {
        let mut rx = self.state.subscribe();
        let s = rx
            .wait_for(|s| s.state != "running")
            .await
            .expect("the sender lives in self");
        s.clone()
    }

    pub(crate) fn update(&self, f: impl FnOnce(&mut MoveState)) {
        self.state.send_modify(f);
    }

    pub(crate) fn on_job(&self, tx: mpsc::UnboundedSender<Job>) {
        let _ = self.jobs.set(tx);
    }

    /// Starts a move to the candidate location. The node checks it first;
    /// poll [`Ctl::state`].
    pub fn start(&self, c: &Candidate) -> Result<MoveState, String> {
        let (to, keys) = c.resolve()?;
        let jobs = self
            .jobs
            .get()
            .ok_or_else(|| "this node cannot move its store".to_string())?;
        let mut started = false;
        self.state.send_if_modified(|s| {
            if s.state == "running" {
                return false;
            }
            *s = MoveState {
                state: "running".into(),
                step: "testing the new location".into(),
                to: Some(to.public()),
                started: Some(now_ms()),
                ..MoveState::default()
            };
            started = true;
            true
        });
        if !started {
            return Err("a move is running already".into());
        }
        if jobs.send(Job { to, keys }).is_err() {
            self.update(|s| {
                s.state = "failed".into();
                s.error = Some("the node is stopping".into());
            });
            return Err("the node is stopping".into());
        }
        Ok(self.state())
    }
}

/// Copies every key from `from` to `to` that is not there yet, then reads
/// each one back. A key that is there with other data is an error.
pub(crate) async fn copy(
    from: &Bucket,
    to: &Bucket,
    keys: &[String],
    done: impl Fn(u64),
) -> Result<(), String> {
    let mut n = 0;
    for k in keys {
        let Some((data, _)) = from.get(k).await.map_err(|e| format!("read {k}: {e}"))? else {
            // Gone since the list (a temporary object): nothing to copy.
            continue;
        };
        match to.put(k, &data, Cond::IfAbsent).await {
            Ok(_) => {}
            Err(StoreError::Conflict) => {}
            Err(e) => return Err(format!("write {k}: {e}")),
        }
        match to.get(k).await.map_err(|e| format!("read back {k}: {e}"))? {
            Some((back, _)) if back == data => {}
            _ => {
                return Err(format!(
                    "{k} in the new location is not the same as in the old one"
                ));
            }
        }
        n += 1;
        done(n);
    }
    Ok(())
}

// ---- The view ----

/// How the node signs in to `loc`, and the Entra settings.
pub fn credential_view(
    dir: &Path,
    loc: &Location,
    ctl: &Ctl,
) -> (Option<String>, Option<EntraView>) {
    if loc.is_folder() {
        return (None, None);
    }
    let env_auth = || {
        std::env::var("ETHER_AZURE_AUTH")
            .ok()
            .filter(|v| !v.is_empty())
    };
    let keys = load_keys(dir).filter(|k| k.location == loc.to_string());
    let has = |k: &str| keys.as_ref().is_some_and(|x| x.env.contains_key(k));
    let entra = loc.azure_entra().or_else(|| {
        let mode = EntraMode::parse(&env_auth()?)?;
        (matches!(loc, Location::Azure(_)) && keys.is_none()).then(|| ether_bucket::EntraInfo {
            mode,
            tenant: std::env::var("ETHER_AZURE_TENANT_ID").ok(),
            client: std::env::var("ETHER_AZURE_CLIENT_ID").ok(),
            subject: None,
            audience: None,
        })
    });
    if let Some(e) = entra {
        let signer = ctl.issuer();
        let federated = e.mode == EntraMode::Federated;
        let view = EntraView {
            mode: e.mode.as_str().into(),
            tenant_id: e.tenant,
            client_id: e.client,
            issuer: signer
                .as_ref()
                .filter(|_| federated)
                .map(|s| s.url().to_string()),
            subject: federated
                .then(|| {
                    e.subject.or_else(|| {
                        signer
                            .as_ref()
                            .map(|s| ether_bucket::AssertionSigner::subject(&**s))
                    })
                })
                .flatten(),
            audience: federated.then(|| {
                e.audience
                    .unwrap_or_else(|| ether_bucket::entra::AZURE_AUDIENCE.into())
            }),
        };
        return (Some("entra".into()), Some(view));
    }
    let kind = if has("ETHER_AZURE_SAS") {
        "sas"
    } else if has("ETHER_AZURE_ACCOUNT_KEY") {
        "account_key"
    } else if has("ETHER_S3_ACCESS_KEY_ID") {
        "access_key"
    } else {
        "environment"
    };
    (Some(kind.into()), None)
}

pub async fn info(app: &App) -> StorageInfo {
    let (referee, bucket) = app.storage.locations();
    let health = app.spaces.health();
    let (credential, entra) = credential_view(&app.data_dir, &bucket, &app.storage);
    StorageInfo {
        credential,
        entra,
        kind: bucket.kind().into(),
        location: bucket.public(),
        referee_kind: referee.kind().into(),
        referee: referee.public(),
        only_here: bucket.is_folder(),
        nodes: 1 + app.spaces.mesh().peers().len(),
        last_ship: health.last_ok,
        ship_error: health.error,
        in_sync: app.spaces.unshipped().await == 0,
        moving: app.storage.state(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_say_what_is_missing() {
        let e = StoreError::Io(io::Error::other(
            "azure list: 403 Forbidden AuthorizationPermissionMismatch",
        ));
        assert!(
            explain(Step::List, &e, CredKind::Sas).starts_with("the SAS has no list permission")
        );
        assert!(explain(Step::List, &e, CredKind::Entra).contains("Storage Blob Data Contributor"));
        let e = StoreError::Io(io::Error::other(
            "entra token: 400 Bad Request invalid_client: AADSTS700211: No matching federated identity record found",
        ));
        assert!(
            explain(Step::Reach, &e, CredKind::Entra)
                .contains("issuer (the base URL), subject and audience")
        );
        let e = StoreError::Io(io::Error::other(
            "azure put: 404 Not Found ContainerNotFound",
        ));
        assert!(explain(Step::Write, &e, CredKind::Other).starts_with("container not found"));
        let e = StoreError::Io(io::Error::other(
            "s3 put: 403 Forbidden RequestTimeTooSkewed",
        ));
        assert!(explain(Step::Write, &e, CredKind::Other).starts_with("clock skew"));
    }
}
