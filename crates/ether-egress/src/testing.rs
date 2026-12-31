//! For tests, also those of the crates above: the fakes of what this crate asks
//! of the rest of the node, and the check of what each implementation promises.

use std::collections::HashMap;
use std::sync::Mutex;

use axum::extract::Request;
use axum::http::{Method, StatusCode};
use axum::response::{IntoResponse, Response};

pub use crate::git_route::serve_bare;
use crate::{AdoIdentity, Feed, Found, PrivatePackages, Reader, refuse};

// ---- The identity of a sandbox ----

/// Sandboxes with a fixed `Authorization` value each. Any other one has no
/// identity, and the error says `set up the agent`.
pub struct FakeIdentity(HashMap<String, String>);

impl FakeIdentity {
    pub fn new<const N: usize>(of: [(&str, &str); N]) -> FakeIdentity {
        FakeIdentity(of.map(|(s, a)| (s.into(), a.into())).into())
    }
}

#[async_trait::async_trait]
impl AdoIdentity for FakeIdentity {
    async fn authorization(&self, sandbox: &str, _: &str) -> Result<String, String> {
        let known = self.0.get(sandbox).cloned();
        known.ok_or_else(|| "set up the agent".into())
    }
}

/// Checks the promises of [`AdoIdentity`]. The sandbox `with` has an identity
/// for the organization `org`, and `without` has none.
pub async fn identity_contract(ids: &dyn AdoIdentity, with: &str, without: &str, org: &str) {
    let value = ids.authorization(with, org).await.expect("an identity");
    let (scheme, token) = value.split_once(' ').expect("a scheme and a token");
    assert!(["Basic", "Bearer"].contains(&scheme), "{scheme}");
    assert!(!token.is_empty() && axum::http::HeaderValue::from_str(&value).is_ok());
    for sandbox in [without, "sb-that-nobody-made"] {
        let why = ids.authorization(sandbox, org).await.expect_err(sandbox);
        assert!(!why.trim().is_empty() && !why.contains(token), "{why}");
    }
}

// ---- The private feeds ----

/// The feed of one run on `packages.example.com`, under `/npm/`, and the feed
/// `/acme/open/` of Azure Artifacts on `azure.example.com`.
pub struct FakePackages {
    may: Reader,
    sent: std::sync::Arc<Mutex<Vec<String>>>,
}

impl FakePackages {
    pub const HOST: &str = "packages.example.com";
    pub const AZURE: &str = "azure.example.com";

    /// `may` is the run that reads the connected feed.
    pub fn new(may: Reader) -> FakePackages {
        FakePackages {
            may,
            sent: Default::default(),
        }
    }

    /// The reads that went out: `<host> <path>`.
    pub fn sent(&self) -> Vec<String> {
        self.sent.lock().expect("lock").clone()
    }
}

struct FakeFeed(std::sync::Arc<Mutex<Vec<String>>>);

fn read_only(method: &Method) -> Result<(), (StatusCode, String)> {
    match *method {
        Method::GET | Method::HEAD => Ok(()),
        _ => Err((StatusCode::METHOD_NOT_ALLOWED, "it is read only".into())),
    }
}

#[async_trait::async_trait]
impl Feed for FakeFeed {
    async fn read(&self, _: Option<&Reader>, _: &crate::PublicHostCheck, req: Request) -> Response {
        let host = FakePackages::HOST;
        if let Err((status, why)) = read_only(req.method()) {
            return refuse(host, status, &why);
        }
        let what = format!("{host} {}", req.uri().path());
        self.0.lock().expect("lock").push(what);
        "a package".into_response()
    }
}

#[async_trait::async_trait]
impl PrivatePackages for FakePackages {
    async fn find(&self, reader: Option<&Reader>, host: &str, path: &str) -> Result<Found, String> {
        Ok(match host == FakePackages::HOST {
            false => Found::None,
            true if reader == Some(&self.may) && path.starts_with("/npm/") => {
                Found::Feed(Box::new(FakeFeed(self.sent.clone())))
            }
            true => Found::Closed,
        })
    }

    fn azure(&self, _: &str, method: &Method, path: &str) -> Result<bool, (StatusCode, String)> {
        read_only(method)?;
        match path.starts_with("/acme/open/") {
            true => Ok(true),
            false => Err((StatusCode::FORBIDDEN, "the feed is not open to runs".into())),
        }
    }

    async fn read_azure(
        &self,
        ids: &dyn AdoIdentity,
        sandbox: &str,
        host: &str,
        _: bool,
        req: Request,
    ) -> Response {
        if let Err(e) = ids.authorization(sandbox, "acme").await {
            return refuse(host, StatusCode::FORBIDDEN, &e);
        }
        let what = format!("{host} {}", req.uri().path());
        self.sent.lock().expect("lock").push(what);
        "a package".into_response()
    }
}

/// What the check of [`PrivatePackages`] needs to be there.
pub struct PackagesWorld<'a> {
    /// The only connected feed is on this host, under a path.
    pub host: &'a str,
    /// A package of it, and a path on the host that is not in the feed.
    pub path: &'a str,
    pub outside: &'a str,
    /// A run of the project that reads the feed, and a run of another project.
    pub may: Reader,
    pub other: Reader,
    /// A host of Azure Artifacts, a package of a feed that the settings open,
    /// and the same of a feed that they do not.
    pub azure: &'a str,
    pub open: &'a str,
    pub not_open: &'a str,
    /// The sandbox `with` has an identity, and `without` has none.
    pub ids: &'a dyn AdoIdentity,
    pub with: &'a str,
    pub without: &'a str,
}

/// Checks the promises of [`PrivatePackages`]. `sent` is the number of the calls
/// that the servers of the feeds got.
pub async fn private_packages_contract(
    p: &dyn PrivatePackages,
    w: &PackagesWorld<'_>,
    sent: impl Fn() -> usize,
) {
    let req = |method: &Method, path: &str| {
        let r = Request::builder().method(method).uri(path);
        r.body(axum::body::Body::empty()).expect("a request")
    };
    let find = async |who: Option<&Reader>, host: &str, path: &str| {
        p.find(who, host, path).await.expect("the feeds are known")
    };
    let (may, other) = (Some(&w.may), Some(&w.other));
    let none = find(may, "nobody.example.com", w.path).await;
    assert!(matches!(none, Found::None), "no feed is on that host");
    for (who, path, why) in [
        (other, w.path, "a run of another project"),
        (None, w.path, "a call of no known run"),
        (may, w.outside, "a path that is not in the feed"),
    ] {
        let found = find(who, w.host, path).await;
        assert!(matches!(found, Found::Closed), "{why}");
    }
    let Found::Feed(feed) = find(may, w.host, w.path).await else {
        panic!("the run of the project reads the feed");
    };
    let public = |_: &str| -> std::pin::Pin<Box<dyn std::future::Future<Output = bool> + Send>> {
        Box::pin(async { false })
    };
    let write = feed.read(may, &public, req(&Method::PUT, w.path)).await;
    assert_eq!(write.status(), StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(sent(), 0, "nothing went out until now");
    let read = feed.read(may, &public, req(&Method::GET, w.path)).await;
    assert_eq!(read.status(), StatusCode::OK);
    assert_eq!(sent(), 1);

    let refused = |method: Method, path: &str| {
        let refused = p.azure(w.azure, &method, path);
        refused.expect_err("it is not open").0
    };
    assert_eq!(refused(Method::GET, w.not_open), StatusCode::FORBIDDEN);
    assert_eq!(refused(Method::PUT, w.open), StatusCode::METHOD_NOT_ALLOWED);
    let names = p.azure(w.azure, &Method::GET, w.open).expect("it is open");
    let read = async |sandbox: &str| {
        let req = req(&Method::GET, w.open);
        let r = p.read_azure(w.ids, sandbox, w.azure, names, req).await;
        r.status()
    };
    assert_eq!(read(w.without).await, StatusCode::FORBIDDEN);
    assert_eq!(sent(), 1, "no identity, no call");
    assert_eq!(read(w.with).await, StatusCode::OK);
    assert_eq!(sent(), 2);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn the_fake_identity_keeps_the_promises() {
        let ids = FakeIdentity::new([("sb-1", "Bearer run-token-5e1f")]);
        identity_contract(&ids, "sb-1", "sb-2", "acme").await;
    }

    #[tokio::test]
    async fn the_fake_packages_keep_their_promises() {
        let run = |run: &str| Reader {
            space: "sp-packages".into(),
            run: run.into(),
        };
        let fake = FakePackages::new(run("run-may"));
        let w = PackagesWorld {
            host: FakePackages::HOST,
            path: "/npm/demo",
            outside: "/nuget/demo",
            may: run("run-may"),
            other: run("run-other"),
            azure: FakePackages::AZURE,
            open: "/acme/open/npm/demo",
            not_open: "/acme/secret/npm/demo",
            ids: &FakeIdentity::new([("sb-1", "Bearer run-token-5e1f")]),
            with: "sb-1",
            without: "sb-2",
        };
        private_packages_contract(&fake, &w, || fake.sent().len()).await;
    }
}
