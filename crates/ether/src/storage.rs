//! Where the data of the deployment lives: the bucket of the space stores and
//! the referee of the leases. A new deployment keeps both in a folder on its
//! first computer; the owner can test a cloud location (Azure Blob,
//! Cloudflare R2, any S3-compatible store) and move the store there.
//!
//! The credential of a cloud location is a secret. It is kept in
//! `storage.key` in the data folder (only the node's user can read it), never
//! in `config.json`, never in an API answer and never in a log: the types
//! that hold it print `<redacted>`.

use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::io;
use std::path::Path;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use ether_bucket::{Bucket, Location};
use ether_lease::{Cond, Elector, ElectorConfig, ManualClock, ObjectStore, Role, StoreError};
use serde::{Deserialize, Serialize};
use tokio::sync::{mpsc, watch};
use utoipa::ToSchema;

use crate::app::{App, now_ms, random_hex};

/// The file of the storage credential in the data folder.
pub const KEY_FILE: &str = "storage.key";

/// A storage service may be this far off this computer's clock. Azure and S3
/// refuse signed requests at 15 minutes; leases need far less.
const MAX_SKEW_S: i64 = 120;

// ---- The credential ----

/// The secret part of a cloud location.
#[derive(Clone, Serialize, Deserialize, ToSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Credential {
    /// An Azure SAS for the container: the query of a SAS URL (`sv=…&sig=…`).
    /// It needs read, add, create, write and list (`racwl`); delete (`d`)
    /// lets the test clean up after itself.
    AzureSas { sas: String },
    /// An Azure storage account key.
    AzureKey { account_key: String },
    /// An S3 or R2 access key.
    S3 {
        access_key_id: String,
        secret_access_key: String,
    },
}

impl fmt::Debug for Credential {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let kind = match self {
            Credential::AzureSas { .. } => "azure_sas",
            Credential::AzureKey { .. } => "azure_key",
            Credential::S3 { .. } => "s3",
        };
        write!(f, "Credential({kind}, <redacted>)")
    }
}

impl Credential {
    fn env(&self) -> BTreeMap<String, String> {
        let pairs: Vec<(&str, &str)> = match self {
            Credential::AzureSas { sas } => vec![("ETHER_AZURE_SAS", sas.trim_start_matches('?'))],
            Credential::AzureKey { account_key } => {
                vec![("ETHER_AZURE_ACCOUNT_KEY", account_key.as_str())]
            }
            Credential::S3 {
                access_key_id,
                secret_access_key,
            } => vec![
                ("ETHER_S3_ACCESS_KEY_ID", access_key_id.as_str()),
                ("ETHER_S3_SECRET_ACCESS_KEY", secret_access_key.as_str()),
            ],
        };
        pairs
            .into_iter()
            .map(|(k, v)| (k.to_string(), v.trim().to_string()))
            .collect()
    }

    fn fits(&self, loc: &Location) -> bool {
        matches!(
            (self, loc),
            (
                Credential::AzureSas { .. } | Credential::AzureKey { .. },
                Location::Azure(_)
            ) | (Credential::S3 { .. }, Location::S3(_))
        )
    }
}

/// A location to test or move to, with its credential.
#[derive(Clone, Serialize, Deserialize, ToSchema)]
pub struct Candidate {
    /// A folder (a full path), `azure+https://<account>.blob.core.windows.net/<container>[/<prefix>]`
    /// or `s3+https://<endpoint>/<bucket>[/<prefix>][?region=<region>]`.
    pub location: String,
    #[serde(default)]
    pub credential: Option<Credential>,
}

impl fmt::Debug for Candidate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let loc = self
            .location
            .parse::<Location>()
            .map(|l| l.public())
            .unwrap_or_else(|_| "<bad location>".into());
        f.debug_struct("Candidate")
            .field("location", &loc)
            .field("credential", &self.credential)
            .finish()
    }
}

impl Candidate {
    /// The location without a secret, and the keys to open it. A SAS in an
    /// Azure URL moves to the keys.
    pub fn resolve(&self) -> Result<(Location, Keys), String> {
        let text = self.location.trim();
        if text.is_empty() {
            return Err("enter a location".into());
        }
        let loc: Location = text.parse().map_err(|e| format!("bad location: {e}"))?;
        if let Location::Folder(p) = &loc
            && !p.is_absolute()
        {
            return Err("a folder needs its full path".into());
        }
        let (bare, sas) = loc.split_secret();
        let mut env = BTreeMap::new();
        if let Some(s) = sas {
            env.insert("ETHER_AZURE_SAS".to_string(), s);
        }
        if let Some(c) = &self.credential {
            if !c.fits(&bare) {
                return Err(format!(
                    "this credential is not for a {} location",
                    bare.kind()
                ));
            }
            env.extend(c.env());
        }
        if env.values().any(|v| v.is_empty()) {
            return Err("fill in every part of the credential".into());
        }
        if !bare.is_folder() && env.is_empty() {
            return Err(match bare {
                Location::Azure(_) => "Azure Blob needs a SAS or an account key".into(),
                _ => "S3 needs an access key ID and a secret".into(),
            });
        }
        let keys = Keys {
            location: bare.to_string(),
            env,
        };
        Ok((bare, keys))
    }
}

/// The stored credential of the store's location (`storage.key`).
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Keys {
    /// The location that the credential is for, without a secret.
    pub location: String,
    /// The credential, by the names of [`Location::open`]
    /// (`ETHER_AZURE_SAS`, `ETHER_AZURE_ACCOUNT_KEY`, `ETHER_S3_ACCESS_KEY_ID`,
    /// `ETHER_S3_SECRET_ACCESS_KEY`).
    pub env: BTreeMap<String, String>,
}

impl fmt::Debug for Keys {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Keys")
            .field("location", &self.location)
            .field("env", &self.env.keys().collect::<Vec<_>>())
            .finish_non_exhaustive()
    }
}

impl Keys {
    /// Opens `loc` with these keys only.
    pub fn open(&self, loc: &Location) -> io::Result<Bucket> {
        loc.open_with(|k| self.env.get(k).cloned())
    }

    /// The keys of `loc` from environment variables, for `ether setup`.
    pub fn from_env(loc: &Location) -> Keys {
        let (bare, sas) = loc.split_secret();
        let names: &[&str] = match bare {
            Location::Folder(_) => &[],
            Location::Azure(_) => &["ETHER_AZURE_SAS", "ETHER_AZURE_ACCOUNT_KEY"],
            Location::S3(_) => &["ETHER_S3_ACCESS_KEY_ID", "ETHER_S3_SECRET_ACCESS_KEY"],
        };
        let mut env: BTreeMap<String, String> = names
            .iter()
            .filter_map(|k| {
                std::env::var(k)
                    .ok()
                    .filter(|v| !v.is_empty())
                    .map(|v| (k.to_string(), v))
            })
            .collect();
        if let Some(s) = sas {
            env.insert("ETHER_AZURE_SAS".into(), s);
        }
        Keys {
            location: bare.to_string(),
            env,
        }
    }
}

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
    crate::node::write_private(&dir.join(KEY_FILE), &raw)
}

/// Opens a location of the node config: with the stored keys when they are
/// for this location, else with the environment ([`Location::open`]).
pub fn open(dir: &Path, loc: &Location) -> io::Result<Bucket> {
    match load_keys(dir).filter(|k| k.location == loc.to_string()) {
        Some(k) => k.open(loc),
        None => loc.open(),
    }
}

// ---- The connection test ----

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct CheckReport {
    pub ok: bool,
    /// The location as tested, without a secret.
    pub location: String,
    /// `folder`, `azure` or `s3`.
    pub kind: String,
    /// What failed, in words.
    pub error: Option<String>,
    /// What passed, in order.
    pub passed: Vec<String>,
    /// Things to know that do not stop a move.
    pub notes: Vec<String>,
}

/// Tests a candidate location. `Err` only for a candidate that is not a
/// location at all; a failed test is a report with `ok: false`.
pub async fn test(c: &Candidate) -> Result<CheckReport, String> {
    let (loc, keys) = c.resolve()?;
    let mut report = CheckReport {
        ok: false,
        location: loc.public(),
        kind: loc.kind().into(),
        error: None,
        passed: Vec::new(),
        notes: Vec::new(),
    };
    let bucket = match keys.open(&loc) {
        Ok(b) => b,
        Err(e) => {
            report.error = Some(e.to_string());
            return Ok(report);
        }
    };
    let sas = keys.env.contains_key("ETHER_AZURE_SAS");
    match check(&bucket, sas, &mut report.passed, &mut report.notes).await {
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
    sas: bool,
    passed: &mut Vec<String>,
    notes: &mut Vec<String>,
) -> Result<(), String> {
    let why = |s: Step, e: StoreError| explain(s, &e, sas);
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
                    explain(Step::Delete, &e, sas)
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
fn explain(step: Step, e: &StoreError, sas: bool) -> String {
    let raw = e.to_string();
    let has = |c: &str| raw.contains(c);
    let (perm, verb) = match step {
        Step::Reach => ("read", "reach the container"),
        Step::Write => ("write or create", "write"),
        Step::Read => ("read", "read"),
        Step::List => ("list", "list"),
        Step::Delete => ("delete", "delete"),
    };
    let words = if has("ContainerNotFound") {
        "container not found: create the container first, or check its name".to_string()
    } else if has("NoSuchBucket") {
        "bucket not found: create the bucket first, or check its name".to_string()
    } else if has("RequestTimeTooSkewed") {
        "clock skew: set this computer's clock right and test again".to_string()
    } else if has("AuthorizationFailure") {
        "the credential was refused, or the account does not let this network in: check the key or SAS, and the account's firewall".to_string()
    } else if has("AuthorizationPermissionMismatch") || has("AccessDenied") || has(" 403 ") {
        if sas {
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

/// The state of a move of the store, for polling.
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct MoveState {
    /// `idle`, `running`, `done` or `failed`.
    pub state: String,
    /// What it does now, or did last.
    pub step: String,
    /// The new location, without a secret.
    pub to: Option<String>,
    /// Objects copied so far, of `total`.
    pub copied: u64,
    pub total: u64,
    /// Why it failed. The old store is still in use then.
    pub error: Option<String>,
    /// Things that went wrong after the switch, which did not undo it.
    pub warnings: Vec<String>,
    /// In ms.
    pub started: Option<u64>,
    pub finished: Option<u64>,
}

impl Default for MoveState {
    fn default() -> Self {
        MoveState {
            state: "idle".into(),
            step: String::new(),
            to: None,
            copied: 0,
            total: 0,
            error: None,
            warnings: Vec::new(),
            started: None,
            finished: None,
        }
    }
}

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
}

impl Ctl {
    pub fn new(referee: Location, bucket: Location) -> Self {
        Ctl {
            at: Mutex::new((referee, bucket)),
            state: watch::Sender::new(MoveState::default()),
            jobs: OnceLock::new(),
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

/// Where the data of the deployment lives. Never with a secret.
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct StorageInfo {
    /// `folder`, `azure` or `s3`: the bucket of the space stores.
    pub kind: String,
    /// The bucket, without a secret.
    pub location: String,
    pub referee_kind: String,
    /// The referee of the leases, without a secret.
    pub referee: String,
    /// The data is only on this computer: the bucket is a folder.
    pub only_here: bool,
    /// The nodes in the mesh, this one too.
    pub nodes: usize,
    /// When this node last shipped its spaces to the bucket with no error,
    /// in ms.
    pub last_ship: Option<u64>,
    /// The last ship error, if the last ship failed.
    pub ship_error: Option<String>,
    /// Every write of the spaces that this node leads is in the bucket.
    pub in_sync: bool,
    /// The move in progress, or the last one.
    #[serde(rename = "move")]
    pub moving: MoveState,
}

pub async fn info(app: &App) -> StorageInfo {
    let (referee, bucket) = app.storage.locations();
    let health = app.spaces.health();
    StorageInfo {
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
    fn debug_never_shows_a_secret() {
        let c = Candidate {
            location: "azure+https://acct.blob.core.windows.net/c?sv=1&sig=topsecret".into(),
            credential: Some(Credential::AzureKey {
                account_key: "alsosecret".into(),
            }),
        };
        let text = format!("{c:?}");
        assert!(
            !text.contains("topsecret") && !text.contains("alsosecret"),
            "{text}"
        );
        let (loc, keys) = c.resolve().unwrap();
        assert_eq!(
            loc.to_string(),
            "azure+https://acct.blob.core.windows.net/c"
        );
        let text = format!("{keys:?}");
        assert!(
            !text.contains("topsecret") && !text.contains("alsosecret"),
            "{text}"
        );
        assert_eq!(keys.env.len(), 2);
    }

    #[test]
    fn a_candidate_needs_a_fitting_credential() {
        let s3 = |cred| Candidate {
            location: "s3+https://x.r2.cloudflarestorage.com/b?region=auto".into(),
            credential: cred,
        };
        assert!(s3(None).resolve().unwrap_err().contains("access key"));
        let az = Credential::AzureKey {
            account_key: "k".into(),
        };
        assert!(s3(Some(az)).resolve().unwrap_err().contains("not for"));
        let ok = Credential::S3 {
            access_key_id: "id".into(),
            secret_access_key: "secret".into(),
        };
        assert!(s3(Some(ok)).resolve().is_ok());
        let rel = Candidate {
            location: "data/here".into(),
            credential: None,
        };
        assert!(rel.resolve().unwrap_err().contains("full path"));
    }

    #[test]
    fn errors_say_what_is_missing() {
        let e = StoreError::Io(io::Error::other(
            "azure list: 403 Forbidden AuthorizationPermissionMismatch",
        ));
        assert!(explain(Step::List, &e, true).starts_with("the SAS has no list permission"));
        let e = StoreError::Io(io::Error::other(
            "azure put: 404 Not Found ContainerNotFound",
        ));
        assert!(explain(Step::Write, &e, false).starts_with("container not found"));
        let e = StoreError::Io(io::Error::other(
            "s3 put: 403 Forbidden RequestTimeTooSkewed",
        ));
        assert!(explain(Step::Write, &e, false).starts_with("clock skew"));
    }
}
