//! The bucket and the referee of a deployment, behind
//! [`ether_lease::ObjectStore`]: a local folder (the default), Azure Blob, or
//! an S3-compatible store (S3, R2, B2, MinIO).
//!
//! A [`Location`] is the config form, one string:
//!
//! - a folder path: `C:\ether\referee` or `/srv/ether/referee`
//! - `azure+https://<account>.blob.core.windows.net/<container>[/<prefix>][?<SAS>]`,
//!   or with Microsoft Entra and no secret: `?auth=managed[&client=<client-id>]`
//!   or `?auth=federated&tenant=<tenant-id>&client=<client-id>`
//! - `s3+https://<endpoint>/<bucket>[/<prefix>][?region=<region>]`
//!
//! Credentials come from the environment of the node (see [`Location::open`]),
//! or for Azure from a SAS in the URL, or from Entra (no secret). They are
//! never logged: the `Debug` form of a location hides its query.

mod azure;
pub mod entra;
mod s3;
mod sign;
pub mod token;

use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::Arc;
use std::time::Duration;

use ether_lease::{Cond, FolderStore, MemStore, ObjectStore, StoreError, Version};
use reqwest::Url;
use tokio::time::Instant;

pub use azure::{AzureAuth, AzureBlob};
pub use entra::EntraMode;
pub use s3::{S3, S3Credentials};
pub use token::{AssertionSigner, CachedToken, Clock, Token, TokenSource};

/// The query parameters of an Azure location that are not secret: how the
/// node signs in with Entra. Every other parameter (a SAS) is a secret.
const AZURE_PUBLIC_PARAMS: &[&str] = &[
    "auth",
    "tenant",
    "client",
    "subject",
    "audience",
    "authority",
];

/// The Entra settings of an Azure location, for display. No secret.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EntraInfo {
    pub mode: EntraMode,
    pub tenant: Option<String>,
    pub client: Option<String>,
    pub subject: Option<String>,
    pub audience: Option<String>,
}

/// What [`Location::open_ctx`] needs besides the environment.
#[derive(Clone, Default)]
pub struct OpenCtx {
    /// The node's issuer, for Entra workload identity federation.
    pub signer: Option<Arc<dyn AssertionSigner>>,
    /// Unix seconds. Default: the system clock.
    pub clock: Option<Clock>,
}

/// The query of an Azure URL in two parts: the Entra settings (not secret)
/// and the rest (a SAS), each as raw `k=v` pairs.
fn split_azure_query(q: &str) -> (Vec<&str>, Vec<&str>) {
    q.split('&')
        .filter(|p| !p.is_empty())
        .partition(|p| AZURE_PUBLIC_PARAMS.contains(&p.split('=').next().unwrap_or_default()))
}

/// Where a bucket or a referee is, as `config.json` and the CLI give it.
#[derive(Clone, PartialEq, Eq)]
pub enum Location {
    Folder(PathBuf),
    /// The URL after `azure+`.
    Azure(String),
    /// The URL after `s3+`.
    S3(String),
}

impl Location {
    pub fn is_folder(&self) -> bool {
        matches!(self, Location::Folder(_))
    }

    /// `folder`, `azure` or `s3`.
    pub fn kind(&self) -> &'static str {
        match self {
            Location::Folder(_) => "folder",
            Location::Azure(_) => "azure",
            Location::S3(_) => "s3",
        }
    }

    /// The location to show: a folder's path, or the URL with no secret.
    /// An Azure URL loses its query (a SAS); an S3 URL keeps only
    /// `region=`, which is not a secret.
    pub fn public(&self) -> String {
        match self {
            Location::Folder(p) => p.display().to_string(),
            Location::Azure(u) => {
                let (base, q) = u.split_once('?').unwrap_or((u, ""));
                let (public, _) = split_azure_query(q);
                if public.is_empty() {
                    format!("azure+{base}")
                } else {
                    format!("azure+{base}?{}", public.join("&"))
                }
            }
            Location::S3(u) => {
                let (base, q) = u.split_once('?').unwrap_or((u, ""));
                let region: Vec<&str> = q.split('&').filter(|p| p.starts_with("region=")).collect();
                if region.is_empty() {
                    format!("s3+{base}")
                } else {
                    format!("s3+{base}?{}", region.join("&"))
                }
            }
        }
    }

    /// The location without a secret, and the secret that was in it: a SAS
    /// in an Azure URL. The config keeps the first (with the Entra settings,
    /// which are not secret); the second goes with the node's other secrets.
    pub fn split_secret(&self) -> (Location, Option<String>) {
        match self {
            Location::Azure(u) => match u.split_once('?') {
                Some((base, q)) if q.contains("sig=") => {
                    let (public, secret) = split_azure_query(q);
                    let bare = if public.is_empty() {
                        base.to_string()
                    } else {
                        format!("{base}?{}", public.join("&"))
                    };
                    (Location::Azure(bare), Some(secret.join("&")))
                }
                _ => (self.clone(), None),
            },
            _ => (self.clone(), None),
        }
    }

    /// The Entra settings in an Azure URL (`auth=managed|federated`), if any.
    pub fn azure_entra(&self) -> Option<EntraInfo> {
        let Location::Azure(u) = self else {
            return None;
        };
        let url = Url::parse(u).ok()?;
        let get = |k: &str| {
            url.query_pairs()
                .find(|(n, _)| n == k)
                .map(|(_, v)| v.to_string())
                .filter(|v| !v.is_empty())
        };
        Some(EntraInfo {
            mode: EntraMode::parse(&get("auth")?)?,
            tenant: get("tenant"),
            client: get("client"),
            subject: get("subject"),
            audience: get("audience"),
        })
    }

    /// The same store with `sub` added to the key prefix (a subfolder for a
    /// folder).
    pub fn join(&self, sub: &str) -> Location {
        let sub = sub.trim_matches('/');
        let add = |url: &str| match url.split_once('?') {
            Some((u, q)) => format!("{}/{sub}?{q}", u.trim_end_matches('/')),
            None => format!("{}/{sub}", url.trim_end_matches('/')),
        };
        match self {
            Location::Folder(p) => Location::Folder(p.join(sub)),
            Location::Azure(u) => Location::Azure(add(u)),
            Location::S3(u) => Location::S3(add(u)),
        }
    }

    /// Opens the store. Credentials come from the environment:
    ///
    /// - Azure: a SAS in the URL; else Entra when the URL has `auth=`; else
    ///   `ETHER_AZURE_SAS`; else the account key in `ETHER_AZURE_ACCOUNT_KEY`
    ///   (the account name comes from the host, or from the first path
    ///   segment for Azurite); else Entra when `ETHER_AZURE_AUTH` is
    ///   `managed` or `federated`. Entra takes `tenant=` and `client=` from
    ///   the URL, else `ETHER_AZURE_TENANT_ID` and `ETHER_AZURE_CLIENT_ID`.
    ///   Federation needs the node's issuer ([`Location::open_ctx`]).
    /// - S3: `ETHER_S3_ACCESS_KEY_ID` and `ETHER_S3_SECRET_ACCESS_KEY` (or the
    ///   `AWS_` names). The region is `?region=` in the URL, else
    ///   `ETHER_S3_REGION` or `AWS_REGION`, else `us-east-1` (R2 takes `auto`).
    pub fn open(&self) -> io::Result<Bucket> {
        self.open_with(|k| std::env::var(k).ok().filter(|v| !v.is_empty()))
    }

    /// [`Location::open`] with another source of the environment.
    pub fn open_with(&self, env: impl Fn(&str) -> Option<String>) -> io::Result<Bucket> {
        self.open_ctx(env, &OpenCtx::default())
    }

    /// [`Location::open_with`], with the node's issuer for Entra federation.
    pub fn open_ctx(
        &self,
        env: impl Fn(&str) -> Option<String>,
        ctx: &OpenCtx,
    ) -> io::Result<Bucket> {
        match self {
            Location::Folder(p) => Ok(Bucket::Folder(FolderStore::new(p)?)),
            Location::Azure(u) => {
                let p = parse_url(u, "azure")?;
                // Account in the host (Azure), or the first path segment
                // (Azurite and other emulators).
                let host = p.url.host_str().unwrap_or_default();
                let mut segs = p.segs.clone();
                let mut base = vec![];
                let account = if host.contains(".blob.") {
                    host.split('.').next().unwrap_or_default().to_string()
                } else {
                    if segs.len() < 2 {
                        return Err(bad("azure: give /<account>/<container> for an emulator"));
                    }
                    let a = segs.remove(0);
                    base.push(a.clone());
                    a
                };
                if segs.is_empty() {
                    return Err(bad("azure: the URL has no container"));
                }
                base.push(segs.remove(0));
                let container_url = format!("{}/{}", p.origin, base.join("/"));
                let url_sas = p
                    .query
                    .as_deref()
                    .filter(|q| q.contains("sig="))
                    .map(|q| split_azure_query(q).1.join("&"));
                let param = |k: &str| {
                    p.url
                        .query_pairs()
                        .find(|(n, _)| n == k)
                        .map(|(_, v)| v.trim().to_string())
                        .filter(|v| !v.is_empty())
                };
                let url_auth = param("auth");
                let auth = if let Some(s) = url_sas {
                    AzureAuth::Sas(s)
                } else if let Some(mode) = url_auth {
                    entra_auth(&mode, &param, &env, ctx)?
                } else if let Some(s) = env("ETHER_AZURE_SAS") {
                    AzureAuth::Sas(s.trim_start_matches('?').to_string())
                } else if let Some(k) = env("ETHER_AZURE_ACCOUNT_KEY") {
                    AzureAuth::SharedKey {
                        account,
                        key: data_encoding::BASE64
                            .decode(k.trim().as_bytes())
                            .map_err(|_| bad("ETHER_AZURE_ACCOUNT_KEY is not base64"))?,
                    }
                } else if let Some(mode) = env("ETHER_AZURE_AUTH") {
                    entra_auth(&mode, &param, &env, ctx)?
                } else {
                    return Err(bad(
                        "azure: no credential (auth=managed or auth=federated in the URL, a SAS in the URL, ETHER_AZURE_SAS, ETHER_AZURE_ACCOUNT_KEY or ETHER_AZURE_AUTH)",
                    ));
                };
                Ok(Bucket::Azure(AzureBlob::new(
                    &container_url,
                    &segs.join("/"),
                    auth,
                )))
            }
            Location::S3(u) => {
                let p = parse_url(u, "s3")?;
                let mut segs = p.segs.clone();
                if segs.is_empty() {
                    return Err(bad("s3: the URL has no bucket"));
                }
                let bucket = segs.remove(0);
                let region = p
                    .url
                    .query_pairs()
                    .find(|(k, _)| k == "region")
                    .map(|(_, v)| v.to_string())
                    .or_else(|| env("ETHER_S3_REGION"))
                    .or_else(|| env("AWS_REGION"))
                    .unwrap_or_else(|| "us-east-1".into());
                let key = |a: &str, b: &str| {
                    env(a)
                        .or_else(|| env(b))
                        .ok_or_else(|| bad(&format!("s3: no credential ({a})")))
                };
                let creds = S3Credentials {
                    access_key_id: key("ETHER_S3_ACCESS_KEY_ID", "AWS_ACCESS_KEY_ID")?,
                    secret_access_key: key("ETHER_S3_SECRET_ACCESS_KEY", "AWS_SECRET_ACCESS_KEY")?,
                    region,
                };
                S3::new(&p.origin, &bucket, &segs.join("/"), creds)
                    .map(Bucket::S3)
                    .map_err(|e| bad(&e.to_string()))
            }
        }
    }
}

/// The Entra sign-in of an Azure location: a managed identity, or
/// federation with the node's issuer. Settings come from the URL, else from
/// the environment.
fn entra_auth(
    mode: &str,
    param: &impl Fn(&str) -> Option<String>,
    env: &impl Fn(&str) -> Option<String>,
    ctx: &OpenCtx,
) -> io::Result<AzureAuth> {
    let mode =
        EntraMode::parse(mode).ok_or_else(|| bad("azure: auth must be managed or federated"))?;
    let get = |k: &str, var: &str| param(k).or_else(|| env(var).map(|v| v.trim().to_string()));
    let clock = ctx.clock.clone().unwrap_or_else(token::system_clock);
    let client = get("client", "ETHER_AZURE_CLIENT_ID").filter(|c| !c.is_empty());
    let source: CachedToken = match mode {
        EntraMode::Managed => {
            let endpoint = entra::ManagedEndpoint::from_env(env);
            CachedToken::new(
                entra::Managed {
                    http: http_client(),
                    endpoint,
                    client_id: client,
                    resource: None,
                    clock: clock.clone(),
                },
                clock,
            )
        }
        EntraMode::Federated => {
            let tenant = get("tenant", "ETHER_AZURE_TENANT_ID")
                .filter(|t| !t.is_empty())
                .ok_or_else(|| bad("azure: federated sign-in needs the tenant ID (tenant= or ETHER_AZURE_TENANT_ID)"))?;
            let client_id = client.ok_or_else(|| {
                bad("azure: federated sign-in needs the client ID of the app registration (client= or ETHER_AZURE_CLIENT_ID)")
            })?;
            let signer = ctx.signer.clone().ok_or_else(|| {
                bad("azure: federated sign-in needs the node's issuer; test or move the store through a running node")
            })?;
            let authority = get("authority", "ETHER_AZURE_AUTHORITY")
                .unwrap_or_else(|| entra::DEFAULT_AUTHORITY.to_string());
            check_authority(&authority)?;
            CachedToken::new(
                entra::Federated {
                    http: http_client(),
                    authority,
                    tenant,
                    client_id,
                    subject: param("subject"),
                    audience: param("audience"),
                    scope: None,
                    signer,
                    clock: clock.clone(),
                },
                clock,
            )
        }
    };
    Ok(AzureAuth::Bearer(Arc::new(source)))
}

/// The sign-in host gets the node's assertions: HTTPS only, except a
/// loopback address (a test).
fn check_authority(a: &str) -> io::Result<()> {
    let u = Url::parse(a).map_err(|_| bad("azure: the authority is not a URL"))?;
    let local = matches!(u.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"));
    if u.scheme() == "https" || (u.scheme() == "http" && local) {
        Ok(())
    } else {
        Err(bad("azure: the authority must be an https URL"))
    }
}

struct Parsed {
    url: Url,
    origin: String,
    segs: Vec<String>,
    query: Option<String>,
}

fn parse_url(u: &str, kind: &str) -> io::Result<Parsed> {
    let url = Url::parse(u).map_err(|e| bad(&format!("{kind}: bad URL: {e}")))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(bad(&format!("{kind}: the URL must be http or https")));
    }
    let host = url
        .host_str()
        .ok_or_else(|| bad(&format!("{kind}: the URL has no host")))?;
    let origin = match url.port() {
        Some(p) => format!("{}://{host}:{p}", url.scheme()),
        None => format!("{}://{host}", url.scheme()),
    };
    let segs = url
        .path()
        .split('/')
        .filter(|s| !s.is_empty())
        .map(String::from)
        .collect();
    let query = url.query().map(String::from);
    Ok(Parsed {
        origin,
        segs,
        query,
        url,
    })
}

impl FromStr for Location {
    type Err = io::Error;

    fn from_str(s: &str) -> io::Result<Self> {
        let loc = if let Some(u) = s.strip_prefix("azure+") {
            parse_url(u, "azure")?;
            Location::Azure(u.to_string())
        } else if let Some(u) = s.strip_prefix("s3+") {
            parse_url(u, "s3")?;
            Location::S3(u.to_string())
        } else if s.contains("://") {
            return Err(bad(
                "a bucket URL starts with azure+https:// or s3+https://",
            ));
        } else {
            Location::Folder(PathBuf::from(s))
        };
        Ok(loc)
    }
}

impl fmt::Display for Location {
    /// The full form, with a SAS if the URL has one. Do not log it.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Location::Folder(p) => write!(f, "{}", p.display()),
            Location::Azure(u) => write!(f, "azure+{u}"),
            Location::S3(u) => write!(f, "s3+{u}"),
        }
    }
}

impl fmt::Debug for Location {
    /// Without the query, so a SAS does not reach a log.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = self.to_string();
        match s.split_once('?') {
            Some((u, _)) if !self.is_folder() => write!(f, "{u}?…"),
            _ => write!(f, "{s}"),
        }
    }
}

impl From<PathBuf> for Location {
    fn from(p: PathBuf) -> Self {
        Location::Folder(p)
    }
}

impl From<&Path> for Location {
    fn from(p: &Path) -> Self {
        Location::Folder(p.to_path_buf())
    }
}

impl serde::Serialize for Location {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.to_string())
    }
}

impl<'de> serde::Deserialize<'de> for Location {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        s.parse().map_err(serde::de::Error::custom)
    }
}

/// What [`Bucket::ensure_container`] found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Container {
    /// It was there.
    There,
    /// It was missing (or could not be listed) and is made now.
    Made,
}

/// An open bucket or referee.
#[derive(Clone)]
pub enum Bucket {
    Folder(FolderStore),
    Azure(AzureBlob),
    S3(S3),
    /// For tests, with no disk. No [`Location`] names it, so no config can.
    #[doc(hidden)]
    Memory(MemStore),
}

impl Bucket {
    /// Makes the container or the bucket only if it is not there: it looks
    /// first, so a credential for one container (which may list it, not
    /// make it) gives no error when the container is there. A credential
    /// that cannot list tries to make it, as [`Bucket::create_if_missing`].
    pub async fn ensure_container(&self) -> Result<Container, StoreError> {
        let there = match self {
            Bucket::Folder(_) | Bucket::Memory(_) => return Ok(Container::There),
            Bucket::Azure(a) => a.container_exists().await,
            Bucket::S3(s) => s.bucket_exists().await,
        };
        if let Ok(true) = there {
            return Ok(Container::There);
        }
        self.create_if_missing().await.map(|()| Container::Made)
    }

    /// Makes the container or the bucket if it does not exist. For tests and
    /// try-outs; a deployment's owner usually makes it.
    pub async fn create_if_missing(&self) -> Result<(), StoreError> {
        match self {
            Bucket::Folder(_) | Bucket::Memory(_) => Ok(()),
            Bucket::Azure(a) => a.create_container().await,
            Bucket::S3(s) => s.create_bucket().await,
        }
    }

    /// Deletes an object, if it is there. The store itself never deletes;
    /// the connection check cleans up after itself with this.
    pub async fn delete(&self, key: &str) -> Result<(), StoreError> {
        match self {
            Bucket::Folder(f) => f.delete(key).map_err(StoreError::Io),
            Bucket::Azure(a) => a.delete(key).await,
            Bucket::S3(s) => s.delete(key).await,
            Bucket::Memory(m) => {
                m.delete(key);
                Ok(())
            }
        }
    }

    /// The store's clock, in Unix seconds, from the `Date` of an answer.
    /// `None` for a folder, or when the answer has no date.
    pub async fn server_time(&self) -> Result<Option<i64>, StoreError> {
        let date = match self {
            Bucket::Folder(_) | Bucket::Memory(_) => return Ok(None),
            Bucket::Azure(a) => a.server_date().await?,
            Bucket::S3(s) => s.server_date().await?,
        };
        Ok(date.as_deref().and_then(parse_http_date))
    }

    /// Lists in pages of `n` keys, so a test can cover paging.
    pub fn with_page_size(self, n: usize) -> Self {
        match self {
            Bucket::Folder(_) | Bucket::Memory(_) => self,
            Bucket::Azure(a) => Bucket::Azure(a.with_page_size(n)),
            Bucket::S3(s) => Bucket::S3(s.with_page_size(n)),
        }
    }
}

impl ObjectStore for Bucket {
    async fn get(&self, key: &str) -> Result<Option<(Vec<u8>, Version)>, StoreError> {
        match self {
            Bucket::Folder(f) => {
                let (f, key) = (f.clone(), key.to_string());
                off_worker(move || f.get_blocking(&key)).await
            }
            Bucket::Azure(a) => a.get(key).await,
            Bucket::S3(s) => s.get(key).await,
            Bucket::Memory(m) => m.get(key).await,
        }
    }

    async fn put(&self, key: &str, data: &[u8], cond: Cond) -> Result<Version, StoreError> {
        match self {
            Bucket::Folder(f) => {
                let (f, key, data) = (f.clone(), key.to_string(), data.to_vec());
                off_worker(move || f.put_blocking(&key, &data, cond)).await
            }
            Bucket::Azure(a) => a.put(key, data, cond).await,
            Bucket::S3(s) => s.put(key, data, cond).await,
            Bucket::Memory(m) => m.put(key, data, cond).await,
        }
    }

    async fn list(&self, prefix: &str) -> Result<Vec<String>, StoreError> {
        match self {
            Bucket::Folder(f) => {
                let (f, prefix) = (f.clone(), prefix.to_string());
                off_worker(move || f.list_blocking(&prefix)).await
            }
            Bucket::Azure(a) => a.list(prefix).await,
            Bucket::S3(s) => s.list(prefix).await,
            Bucket::Memory(m) => m.list(prefix).await,
        }
    }
}

/// Runs a call of a folder store on a thread of the blocking pool: it locks,
/// writes and syncs files, which on a slow disk blocks for a second or more,
/// and on a runtime worker it would hold up the other tasks of the worker
/// (the renewals of the leases among them).
async fn off_worker<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, StoreError> + Send + 'static,
) -> Result<T, StoreError> {
    match tokio::task::spawn_blocking(f).await {
        Ok(res) => res,
        Err(e) if e.is_panic() => std::panic::resume_unwind(e.into_panic()),
        Err(e) => Err(StoreError::Io(io::Error::other(e))),
    }
}

/// The limit of a request with little data. A request that hangs ends after
/// it, so a leader's renewal never outlives its lease by much.
const HANG: Duration = Duration::from_secs(10);

/// The slowest connection that a store must work on, in bytes per second.
const SLOWEST: u64 = 100 * 1024;

/// The limit of the request for an object, before its size is known. The
/// caller sets the real one with [`headers`] and [`body`].
const LONGEST: Duration = Duration::from_secs(24 * 3600);

/// How long a request may take that carries `bytes`: with one limit for all,
/// a slow connection could never upload the snapshot of a large space, or
/// restore it. Less than [`SLOWEST`] bytes, as a lease record, gets no more
/// than [`HANG`].
fn limit(bytes: u64) -> Duration {
    HANG + Duration::from_secs(bytes / SLOWEST)
}

/// The answer to a request for an object that started at `start`, before
/// its data.
async fn headers(
    start: Instant,
    answer: impl Future<Output = Result<reqwest::Response, StoreError>>,
) -> Result<reqwest::Response, StoreError> {
    tokio::time::timeout_at(start + HANG, answer)
        .await
        .map_err(|_| err("the store gave no answer in time"))?
}

/// The data of that answer, within the [`limit`] for its size.
async fn body(start: Instant, r: reqwest::Response) -> Result<Vec<u8>, StoreError> {
    let limit = limit(r.content_length().unwrap_or(0));
    let data = tokio::time::timeout_at(start + limit, r.bytes())
        .await
        .map_err(|_| err("the store did not send all the data in time"))?;
    Ok(data.map_err(http_err)?.to_vec())
}

/// One HTTP client per store, with the limit [`HANG`] for a request that
/// sets no other.
fn http_client() -> reqwest::Client {
    reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(5))
        .timeout(HANG)
        .build()
        .expect("the HTTP client builds")
}

fn norm_prefix(p: &str) -> String {
    let p = p.trim_matches('/');
    if p.is_empty() {
        String::new()
    } else {
        format!("{p}/")
    }
}

/// Keys use only ASCII letters, digits and `-`, `_`, `.`, `/`, the same set
/// on every store. No part is `.` or `..`: a URL would collapse it to the
/// key of another object.
fn check_key(key: &str) -> Result<(), StoreError> {
    let ok = !key.is_empty()
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_./".contains(&b))
        && !key.split('/').any(|p| p == "." || p == "..");
    if ok {
        Ok(())
    } else {
        Err(StoreError::Io(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("bad key {key:?}"),
        )))
    }
}

fn err(e: impl fmt::Display) -> StoreError {
    StoreError::Io(io::Error::other(e.to_string()))
}

/// An HTTP error with its causes, so a log says why a request failed (a
/// reset, a closed connection, a timeout). Never with the URL: an Azure URL
/// can hold a SAS.
fn http_err(e: reqwest::Error) -> StoreError {
    let e = e.without_url();
    let mut msg = e.to_string();
    let mut cause = std::error::Error::source(&e);
    while let Some(c) = cause {
        msg.push_str(": ");
        msg.push_str(&c.to_string());
        cause = c.source();
    }
    err(msg)
}

fn bad(msg: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, msg.to_string())
}

/// An HTTP date (`Sun, 20 Dec 2026 12:00:00 GMT`) in Unix seconds.
pub fn parse_http_date(s: &str) -> Option<i64> {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let parts: Vec<&str> = s.split_whitespace().collect();
    let [_, day, mon, year, hms, "GMT"] = parts.as_slice() else {
        return None;
    };
    let month = MONTHS.iter().position(|m| m == mon)? as u8 + 1;
    let date = time::Date::from_calendar_date(
        year.parse().ok()?,
        time::Month::try_from(month).ok()?,
        day.parse().ok()?,
    )
    .ok()?;
    let mut t = hms.split(':').map(|x| x.parse::<u8>().ok());
    let time = time::Time::from_hms(t.next()??, t.next()??, t.next()??).ok()?;
    Some(
        time::PrimitiveDateTime::new(date, time)
            .assume_utc()
            .unix_timestamp(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_large_object_gets_more_time_and_a_lease_record_does_not() {
        assert_eq!(limit(0), HANG);
        assert_eq!(limit(4096), HANG);
        assert_eq!(limit(60 * SLOWEST), HANG + Duration::from_secs(60));
    }

    #[test]
    fn a_key_has_no_dot_parts() {
        for ok in [
            "spaces/s1/store/manifest",
            "files/s/t/p1",
            "a.b/c..d",
            "nodes/n.json",
        ] {
            assert!(check_key(ok).is_ok(), "{ok}");
        }
        for no in [
            "",
            "..",
            "a/../b",
            "files/s/t/../../../x",
            "./a",
            "a/.",
            "a b",
            "a%2e",
        ] {
            assert!(check_key(no).is_err(), "{no}");
        }
    }

    #[test]
    fn locations_parse_and_print() {
        let l: Location = "/srv/ether/referee".parse().unwrap();
        assert!(l.is_folder());
        let a: Location = "azure+https://acct.blob.core.windows.net/c/p?sv=1&sig=secret"
            .parse()
            .unwrap();
        assert_eq!(
            a.to_string(),
            "azure+https://acct.blob.core.windows.net/c/p?sv=1&sig=secret"
        );
        assert!(!format!("{a:?}").contains("secret"));
        assert_eq!(
            a.join("x").to_string(),
            "azure+https://acct.blob.core.windows.net/c/p/x?sv=1&sig=secret"
        );
        assert!("https://example.com/b".parse::<Location>().is_err());
        let s: Location = "s3+http://127.0.0.1:9000/b".parse().unwrap();
        let j = serde_json::to_string(&s).unwrap();
        assert_eq!(serde_json::from_str::<Location>(&j).unwrap(), s);
    }

    #[test]
    fn public_forms_have_no_secret() {
        let a: Location = "azure+https://acct.blob.core.windows.net/c/p?sv=1&sig=secret"
            .parse()
            .unwrap();
        assert_eq!(a.kind(), "azure");
        assert_eq!(a.public(), "azure+https://acct.blob.core.windows.net/c/p");
        let (bare, sas) = a.split_secret();
        assert_eq!(
            bare.to_string(),
            "azure+https://acct.blob.core.windows.net/c/p"
        );
        assert_eq!(sas.as_deref(), Some("sv=1&sig=secret"));
        let s: Location = "s3+https://x.r2.cloudflarestorage.com/b?region=auto"
            .parse()
            .unwrap();
        assert_eq!(
            s.public(),
            "s3+https://x.r2.cloudflarestorage.com/b?region=auto"
        );
        assert_eq!(s.split_secret().1, None);
        assert_eq!(
            parse_http_date("Sun, 20 Dec 2026 12:00:00 GMT"),
            Some(1_797_768_000)
        );
        assert_eq!(parse_http_date("yesterday"), None);
    }

    #[test]
    fn open_needs_credentials() {
        let none = |_: &str| None;
        let s3: Location = "s3+http://127.0.0.1:9000/b".parse().unwrap();
        assert!(s3.open_with(none).is_err());
        let az: Location = "azure+http://127.0.0.1:10000/acct/c".parse().unwrap();
        assert!(az.open_with(none).is_err());
        let env = |k: &str| (k == "ETHER_AZURE_ACCOUNT_KEY").then(|| "a2V5".to_string());
        assert!(matches!(az.open_with(env), Ok(Bucket::Azure(_))));
        let sas: Location = "azure+https://acct.blob.core.windows.net/c?sv=1&sig=x"
            .parse()
            .unwrap();
        assert!(matches!(sas.open_with(none), Ok(Bucket::Azure(_))));
    }

    #[test]
    fn entra_settings_are_public_and_need_no_secret() {
        let f: Location =
            "azure+https://acct.blob.core.windows.net/c/p?auth=federated&tenant=t-1&client=c-1"
                .parse()
                .unwrap();
        assert_eq!(
            f.public(),
            "azure+https://acct.blob.core.windows.net/c/p?auth=federated&tenant=t-1&client=c-1"
        );
        assert_eq!(f.split_secret(), (f.clone(), None));
        let e = f.azure_entra().unwrap();
        assert_eq!(e.mode, EntraMode::Federated);
        assert_eq!(e.tenant.as_deref(), Some("t-1"));
        assert_eq!(e.client.as_deref(), Some("c-1"));
        // Federation needs the node's issuer.
        let none = |_: &str| None;
        let err = f.open_with(none).err().unwrap().to_string();
        assert!(err.contains("issuer"), "{err}");
        // A managed identity needs nothing more.
        let m: Location = "azure+https://acct.blob.core.windows.net/c?auth=managed"
            .parse()
            .unwrap();
        assert!(matches!(m.open_with(none), Ok(Bucket::Azure(_))));
        assert_eq!(m.azure_entra().unwrap().mode, EntraMode::Managed);
        // Or from the environment.
        let plain: Location = "azure+https://acct.blob.core.windows.net/c"
            .parse()
            .unwrap();
        assert!(plain.azure_entra().is_none());
        let env = |k: &str| (k == "ETHER_AZURE_AUTH").then(|| "managed".to_string());
        assert!(matches!(plain.open_with(env), Ok(Bucket::Azure(_))));
        let env = |k: &str| (k == "ETHER_AZURE_AUTH").then(|| "other".to_string());
        assert!(plain.open_with(env).is_err());
        // A federated location with no tenant says so.
        let nt: Location = "azure+https://acct.blob.core.windows.net/c?auth=federated&client=c"
            .parse()
            .unwrap();
        let err = nt.open_with(none).err().unwrap().to_string();
        assert!(err.contains("tenant"), "{err}");
        // A SAS next to Entra settings: the SAS is the secret.
        let mixed: Location =
            "azure+https://acct.blob.core.windows.net/c?auth=managed&sv=1&sig=secret"
                .parse()
                .unwrap();
        let (bare, sas) = mixed.split_secret();
        assert_eq!(
            bare.to_string(),
            "azure+https://acct.blob.core.windows.net/c?auth=managed"
        );
        assert_eq!(sas.as_deref(), Some("sv=1&sig=secret"));
        assert!(!mixed.public().contains("secret"));
        assert!(check_authority("http://login.example.com").is_err());
        assert!(check_authority("http://127.0.0.1:9").is_ok());
    }
}
