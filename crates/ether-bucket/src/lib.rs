//! The bucket and the referee of a deployment, behind
//! [`ether_lease::ObjectStore`]: a local folder (the default), Azure Blob, or
//! an S3-compatible store (S3, R2, B2, MinIO).
//!
//! A [`Location`] is the config form, one string:
//!
//! - a folder path: `C:\ether\referee` or `/srv/ether/referee`
//! - `azure+https://<account>.blob.core.windows.net/<container>[/<prefix>][?<SAS>]`
//! - `s3+https://<endpoint>/<bucket>[/<prefix>][?region=<region>]`
//!
//! Credentials come from the environment of the node (see [`Location::open`]),
//! or for Azure from a SAS in the URL. They are never logged: the `Debug`
//! form of a location hides its query.

mod azure;
mod s3;
mod sign;

use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::time::Duration;

use ether_lease::{Cond, FolderStore, ObjectStore, StoreError, Version};
use reqwest::Url;

pub use azure::{AzureAuth, AzureBlob};
pub use s3::{S3, S3Credentials};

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
    /// - Azure: a SAS in the URL, else `ETHER_AZURE_SAS`, else the account key
    ///   in `ETHER_AZURE_ACCOUNT_KEY` (the account name comes from the host, or
    ///   from the first path segment for Azurite).
    /// - S3: `ETHER_S3_ACCESS_KEY_ID` and `ETHER_S3_SECRET_ACCESS_KEY` (or the
    ///   `AWS_` names). The region is `?region=` in the URL, else
    ///   `ETHER_S3_REGION` or `AWS_REGION`, else `us-east-1` (R2 takes `auto`).
    pub fn open(&self) -> io::Result<Bucket> {
        self.open_with(|k| std::env::var(k).ok().filter(|v| !v.is_empty()))
    }

    /// [`Location::open`] with another source of the environment.
    pub fn open_with(&self, env: impl Fn(&str) -> Option<String>) -> io::Result<Bucket> {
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
                let sas = p
                    .query
                    .clone()
                    .filter(|q| q.contains("sig="))
                    .or_else(|| env("ETHER_AZURE_SAS"))
                    .map(|s| s.trim_start_matches('?').to_string());
                let auth = match (sas, env("ETHER_AZURE_ACCOUNT_KEY")) {
                    (Some(s), _) => AzureAuth::Sas(s),
                    (None, Some(k)) => AzureAuth::SharedKey {
                        account,
                        key: data_encoding::BASE64
                            .decode(k.trim().as_bytes())
                            .map_err(|_| bad("ETHER_AZURE_ACCOUNT_KEY is not base64"))?,
                    },
                    (None, None) => {
                        return Err(bad(
                            "azure: no credential (a SAS in the URL, ETHER_AZURE_SAS or ETHER_AZURE_ACCOUNT_KEY)",
                        ));
                    }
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

/// An open bucket or referee.
#[derive(Clone)]
pub enum Bucket {
    Folder(FolderStore),
    Azure(AzureBlob),
    S3(S3),
}

impl Bucket {
    /// Makes the container or the bucket if it does not exist. For tests and
    /// try-outs; a deployment's owner usually makes it.
    pub async fn create_if_missing(&self) -> Result<(), StoreError> {
        match self {
            Bucket::Folder(_) => Ok(()),
            Bucket::Azure(a) => a.create_container().await,
            Bucket::S3(s) => s.create_bucket().await,
        }
    }

    /// Lists in pages of `n` keys, so a test can cover paging.
    pub fn with_page_size(self, n: usize) -> Self {
        match self {
            Bucket::Folder(f) => Bucket::Folder(f),
            Bucket::Azure(a) => Bucket::Azure(a.with_page_size(n)),
            Bucket::S3(s) => Bucket::S3(s.with_page_size(n)),
        }
    }
}

impl ObjectStore for Bucket {
    async fn get(&self, key: &str) -> Result<Option<(Vec<u8>, Version)>, StoreError> {
        match self {
            Bucket::Folder(f) => f.get(key).await,
            Bucket::Azure(a) => a.get(key).await,
            Bucket::S3(s) => s.get(key).await,
        }
    }

    async fn put(&self, key: &str, data: &[u8], cond: Cond) -> Result<Version, StoreError> {
        match self {
            Bucket::Folder(f) => f.put(key, data, cond).await,
            Bucket::Azure(a) => a.put(key, data, cond).await,
            Bucket::S3(s) => s.put(key, data, cond).await,
        }
    }

    async fn list(&self, prefix: &str) -> Result<Vec<String>, StoreError> {
        match self {
            Bucket::Folder(f) => f.list(prefix).await,
            Bucket::Azure(a) => a.list(prefix).await,
            Bucket::S3(s) => s.list(prefix).await,
        }
    }
}

/// One HTTP client per store. A request that hangs ends after 10 s, so a
/// leader's renewal never outlives its lease by much.
fn http_client() -> reqwest::Client {
    reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(10))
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
/// on every store.
fn check_key(key: &str) -> Result<(), StoreError> {
    let ok = !key.is_empty()
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_./".contains(&b));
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
/// reset, a closed connection, a timeout) and not only which URL.
fn http_err(e: reqwest::Error) -> StoreError {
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

#[cfg(test)]
mod tests {
    use super::*;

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
}
