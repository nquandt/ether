//! For tests only (the feature `testing`): the fake feeds, and the promises of
//! [`AdoIdentity`] with a fake of it. The tests of
//! `ether-e2e` use them with a real node, so they are here and not in `tests/`.

mod azure;
mod company;

pub use azure::{FEED_ID, FakeAzure, OLD, PROJECT_ID, SECRET_ID, STORE};
pub use company::{BASIC, FEED, FILES, FakeCompany, INNER, PUBLIC, TOKEN};

use std::collections::HashMap;
use std::io::Write;

use crate::AdoIdentity;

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
