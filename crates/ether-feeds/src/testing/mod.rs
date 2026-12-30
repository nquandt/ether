//! For tests only (the feature `testing`): the fake feeds. The tests of
//! `ether-e2e` use them with a real node, so they are here and not in `tests/`.

mod azure;
mod company;

pub use azure::{FEED_ID, FakeAzure, OLD, PROJECT_ID, SECRET_ID, STORE};
pub use company::{BASIC, FEED, FILES, FakeCompany, INNER, PUBLIC, TOKEN};

use std::io::Write;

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
