//! For tests only (the feature `testing`): the fake feeds, and the promises of
//! [`AdoIdentity`] and [`Problems`] with a fake of each. The tests of
//! `ether-e2e` use them with a real node, so they are here and not in `tests/`.

mod azure;
mod company;

pub use azure::{FEED_ID, FakeAzure, OLD, PROJECT_ID, SECRET_ID, STORE};
pub use company::{BASIC, FEED, FILES, FakeCompany, INNER, PUBLIC, TOKEN};

use std::collections::HashMap;
use std::io::Write;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};

use ether_core::Core;
use ether_data::model::DEPLOYMENT;
use ether_data::types::{FeedAuth, PrivateFeed, Secret};
use ether_data::util::now_ms;

use crate::{AdoIdentity, Problems};

/// The calls that a fake feed got: `<method> <host> <path>`, and every header
/// that could be a credential.
pub type Calls = Vec<(String, String)>;

/// The package `Demo.Lib` 1.0.0 for NuGet.
pub fn nupkg() -> Vec<u8> {
    let mut z = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let o = zip::write::SimpleFileOptions::default();
    z.start_file("Demo.Lib.nuspec", o).unwrap();
    z.write_all(
        br#"<?xml version="1.0" encoding="utf-8"?>
<package xmlns="http://schemas.microsoft.com/packaging/2013/05/nuspec.xsd"><metadata>
<id>Demo.Lib</id><version>1.0.0</version><authors>test</authors><description>A test.</description>
</metadata></package>"#,
    )
    .unwrap();
    z.start_file("content/readme.txt", o).unwrap();
    z.write_all(b"demo").unwrap();
    z.finish().unwrap().into_inner()
}

/// The package `@acme/ui` 1.0.0 for npm.
pub fn tgz() -> Vec<u8> {
    let gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    let mut t = tar::Builder::new(gz);
    for (name, text) in [
        (
            "package/package.json",
            r#"{"name":"@acme/ui","version":"1.0.0"}"#,
        ),
        ("package/index.js", "module.exports = 'the ui';\n"),
    ] {
        let mut h = tar::Header::new_gnu();
        h.set_size(text.len() as u64);
        h.set_mode(0o644);
        h.set_cksum();
        t.append_data(&mut h, name, text.as_bytes()).unwrap();
    }
    t.into_inner().unwrap().finish().unwrap()
}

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

// ---- The problems ----

/// Keeps the problems in memory.
#[derive(Default)]
pub struct FakeProblems {
    /// The feeds that refused their credential, and when.
    refused: Mutex<HashMap<String, u64>>,
    changes: AtomicUsize,
}

impl FakeProblems {
    /// The feeds with a problem now.
    pub async fn open(&self, core: &Core) -> Vec<String> {
        let refused = self.refused.lock().unwrap().clone();
        let mut out = Vec::new();
        for (id, at) in refused {
            let feed = core.spaces.get::<PrivateFeed>(DEPLOYMENT, &id).await;
            let secret = core.spaces.get::<Secret>(DEPLOYMENT, &id).await.unwrap();
            if feed.unwrap().is_some() && secret.is_none_or(|s| s.created <= at) {
                out.push(id);
            }
        }
        out
    }

    /// How often an owner changed or removed a feed.
    pub fn changes(&self) -> usize {
        self.changes.load(SeqCst)
    }
}

impl Problems for FakeProblems {
    fn answered(&self, feed: &str, status: u16) {
        let mut refused = self.refused.lock().unwrap();
        match status {
            401 => drop(refused.insert(feed.into(), now_ms())),
            200..300 => drop(refused.remove(feed)),
            _ => {}
        }
    }

    fn changed(&self) {
        self.changes.fetch_add(1, SeqCst);
    }
}

/// Checks the promises of [`Problems`] with a feed of its own, `id`. `open`
/// looks now, and gives the feeds with a problem that the owners see.
pub async fn problems_contract(
    problems: &dyn Problems,
    core: &Core,
    id: &str,
    open: impl AsyncFn() -> Vec<String>,
) {
    let feed = PrivateFeed {
        id: id.into(),
        name: "Contract".into(),
        host: "contract.example.com".into(),
        path: None,
        auth: FeedAuth::Bearer,
        user: None,
        ca: None,
        everywhere: true,
        projects: vec![],
        created: 1,
    };
    core.set_secret(id, "first").await.unwrap();
    core.spaces.put(DEPLOYMENT, &feed).await.unwrap();
    let has = async || open().await.iter().any(|f| f == id);
    // What a refusal and a good answer say, and what the others do not.
    for (status, want) in [
        (403, false),
        (404, false),
        (401, true),
        (403, true),
        (500, true),
        (200, false),
        (404, false),
        (401, true),
    ] {
        problems.answered(id, status);
        assert_eq!(has().await, want, "after {status}");
    }
    // The new credential is newer than the refusal.
    let refused = now_ms();
    while now_ms() == refused {
        tokio::task::yield_now().await;
    }
    core.set_secret(id, "second").await.unwrap();
    problems.changed();
    assert!(!has().await, "a new credential ends the problem");
    problems.answered(id, 200);
    assert!(!has().await);
    problems.answered(id, 401);
    assert!(has().await);
    core.spaces
        .delete::<PrivateFeed>(DEPLOYMENT, id)
        .await
        .unwrap();
    core.spaces.delete::<Secret>(DEPLOYMENT, id).await.unwrap();
    problems.changed();
    assert!(!has().await, "a feed that is gone has no problem");
}
