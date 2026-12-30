//! `/get`: a computer gets `ether` from its own Ether. The release is one of
//! this version with the real program, in a mirror folder with a test key.
//! The install script is the real one, in the shell of the OS.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use ether_client::client::Api;
use ether_install::client_update;
use ether_release::{PublicKey, SigningKey, pack};
use reqwest::StatusCode;
use serde_json::json;
use tempfile::TempDir;

use super::updates::{Client, serve, start};

const VERSION: &str = env!("CARGO_PKG_VERSION");
const EXE: &str = env!("CARGO_BIN_EXE_ether-e2e");

fn target() -> &'static str {
    ether_release::own_target().expect("the tests run on a computer that releases are for")
}

/// A signed release of `version` for this computer in `<mirror>/v<version>`.
fn publish(mirror: &Path, key: &SigningKey, version: &str, program: &[u8]) -> PathBuf {
    let dir = mirror.join(format!("v{version}"));
    std::fs::create_dir_all(&dir).unwrap();
    let exe = ether_install::update::exe_name();
    let files: [(&str, &[u8]); 2] = [(exe, program), ("web/dist/index.html", b"web")];
    pack::archive(&dir, version, target(), &files).unwrap();
    let m =
        ether_release::build_manifest(&dir, version, "2027-01-15T10:00:00Z", "https://e.test/n");
    let bytes = m.unwrap().to_bytes();
    std::fs::write(dir.join(ether_release::MANIFEST), &bytes).unwrap();
    std::fs::write(dir.join(ether_release::SIGNATURE), key.sign(&bytes)).unwrap();
    dir
}

/// A node that takes its releases from `mirror`; its address.
async fn node(tmp: &TempDir, mirror: &Path, key: PublicKey) -> (ether::Node, String) {
    let node = start(tmp).await;
    let base = format!("http://{}", node.http());
    let mut ana = Client::new(&base);
    let (code, _) = node.app().new_claim(true).await.unwrap();
    let claim = json!({"code": code, "name": "Ana"});
    let (s, v) = ana.send("POST", "/claim", Some(claim)).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let from = json!({
        "source": {"kind": "mirror", "url": mirror.to_str().unwrap()},
        "keys": [key.to_string()],
    });
    let (s, v) = ana.send("PATCH", "/deployment/updates", Some(from)).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    (node, base)
}

async fn text(url: &str) -> (StatusCode, String) {
    let r = reqwest::get(url).await.unwrap();
    (r.status(), r.text().await.unwrap())
}

/// Runs the install script of `base`, as the command in the web app does,
/// for a person whose folders are all below `home`.
async fn install(base: &str, home: &Path, dir: &Path) -> (bool, String) {
    let windows = target().contains("windows");
    let url = format!("{base}/get/install.{}", if windows { "ps1" } else { "sh" });
    let mut cmd = if windows {
        let mut c = Command::new("powershell");
        let line = format!("irm {url} | iex");
        c.args(["-NoProfile", "-NonInteractive", "-Command", &line]);
        c
    } else {
        let mut c = Command::new("sh");
        c.args(["-c", &format!("curl -fsSL {url} | sh")]);
        c
    };
    std::fs::create_dir_all(home.join("Library/Application Support")).unwrap();
    for k in [
        "LOCALAPPDATA",
        "APPDATA",
        "XDG_DATA_HOME",
        "XDG_CONFIG_HOME",
    ] {
        std::fs::create_dir_all(home.join(k)).unwrap();
        cmd.env(k, home.join(k));
    }
    cmd.env("HOME", home)
        .env("ETHER_DIR", dir)
        .env_remove("ETHER_URL")
        .stdin(Stdio::null());
    let out = tokio::task::spawn_blocking(move || cmd.output().unwrap());
    let out = out.await.unwrap();
    let all = [out.stdout, out.stderr].concat();
    (
        out.status.success(),
        String::from_utf8_lossy(&all).into_owned(),
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn a_computer_installs_ether_from_its_own_ether() {
    let tmp = TempDir::new().unwrap();
    let mirror = tmp.path().join("mirror");
    let (key, _) = SigningKey::generate();
    let release = publish(&mirror, &key, VERSION, &std::fs::read(EXE).unwrap());
    let (_node, base) = node(&tmp, &mirror, key.public()).await;

    let (home, dir) = (tmp.path().join("home"), tmp.path().join("my bin"));
    let (ok, said) = install(&base, &home, &dir).await;
    assert!(ok, "{said}");
    assert!(said.contains(&format!("ether login {base}")), "{said}");
    let exe = dir.join(ether_install::update::exe_name());
    let out = Command::new(&exe).arg("--version").output().unwrap();
    assert!(String::from_utf8_lossy(&out.stdout).contains(VERSION));

    // Again, over the program that is there; and from the copy of the node.
    std::fs::remove_dir_all(release).unwrap();
    let (ok, said) = install(&base, &home, &dir).await;
    assert!(ok, "{said}");
    let names = std::fs::read_dir(&dir).unwrap().flatten();
    let names: Vec<_> = names.map(|e| e.file_name()).collect();
    assert_eq!(names, [exe.file_name().unwrap()]);

    // Only the files of this version, and no page of the web app.
    let archive = ether_release::archive_name(VERSION, target());
    for path in [
        "get".to_string(),
        "get/what".into(),
        format!("get/v0.0.1/{}", ether_release::MANIFEST),
        format!("get/v{VERSION}/config.json"),
        format!("get/v{VERSION}/..%2F..%2Fconfig.json"),
        format!("get/{VERSION}/{archive}"),
    ] {
        let (s, _) = text(&format!("{base}/{path}")).await;
        assert_eq!(s, StatusCode::NOT_FOUND, "{path}");
    }

    // The program checks the signature itself.
    let api = Api::new(&base, "laptop", None).unwrap();
    let into = tmp.path().join("new");
    let got = client_update::get(&api, &[key.public()], VERSION, target(), &into).await;
    assert!(got.unwrap().join(exe.file_name().unwrap()).is_file());
    let (other, _) = SigningKey::generate();
    let into = tmp.path().join("other");
    let got = client_update::get(&api, &[other.public()], VERSION, target(), &into).await;
    assert!(got.unwrap_err().contains("signature"));
    assert!(!into.exists());

    // A computer that is a node keeps its program.
    let data = home.join(match ether_os::Os::current() {
        ether_os::Os::Windows => "LOCALAPPDATA/ether",
        ether_os::Os::Linux => "XDG_DATA_HOME/ether",
        ether_os::Os::Macos => "Library/Application Support/ether",
    });
    std::fs::create_dir_all(&data).unwrap();
    let referee = data.join("referee");
    ether_config::config::NodeConfig::new(
        referee,
        vec!["default".into()],
        ether_config::config::NetworkKind::Direct,
    )
    .save(&data)
    .unwrap();
    let (ok, said) = install(&base, &home, &dir).await;
    assert!(!ok && said.contains("is a node"), "{said}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_wrong_file_is_never_installed() {
    let tmp = TempDir::new().unwrap();
    let mirror = tmp.path().join("mirror");
    let (key, _) = SigningKey::generate();
    let release = publish(&mirror, &key, VERSION, b"one");
    let archive = release.join(ether_release::archive_name(VERSION, target()));
    std::fs::write(&archive, b"another").unwrap();
    let (node, base) = node(&tmp, &mirror, key.public()).await;
    let (home, dir) = (tmp.path().join("home"), tmp.path().join("bin"));

    // The node checks it, and says no reason to the outside.
    let url = format!(
        "{base}/get/v{VERSION}/{}",
        ether_release::archive_name(VERSION, target())
    );
    let (s, said) = text(&url).await;
    assert_eq!(s, StatusCode::BAD_GATEWAY);
    assert!(!said.contains("mirror"), "{said}");

    // A wrong file on the node's disk: the script checks it.
    let kept = node.app().data_dir.join(format!("get/v{VERSION}"));
    let kept = kept.join(archive.file_name().unwrap());
    std::fs::write(kept, b"another").unwrap();
    let (ok, said) = install(&base, &home, &dir).await;
    assert!(!ok && said.contains("SHA-256"), "{said}");
    assert!(!dir.exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn with_no_release_the_script_says_so() {
    let tmp = TempDir::new().unwrap();
    let (key, _) = SigningKey::generate();
    let (_node, base) = node(&tmp, &tmp.path().join("nothing"), key.public()).await;
    let (home, dir) = (tmp.path().join("home"), tmp.path().join("bin"));
    let (_, said) = install(&base, &home, &dir).await;
    assert!(said.contains("cannot get its own release"), "{said}");
    assert!(!dir.exists());

    // A name that a script must not have.
    let r = reqwest::Client::new()
        .get(format!("{base}/get/install.sh"))
        .header("host", "x';touch y;'")
        .send()
        .await
        .unwrap();
    assert!(!r.text().await.unwrap().contains("touch"));
}

#[tokio::test(flavor = "multi_thread")]
async fn another_version_than_the_server_says_is_refused() {
    let tmp = TempDir::new().unwrap();
    let (key, _) = SigningKey::generate();
    // An old release under the name of a new one.
    let old = publish(&tmp.path().join("get"), &key, "0.0.1", b"old");
    std::fs::rename(&old, old.with_file_name("v9.0.0")).unwrap();
    let base = serve(tmp.path()).await;
    let api = Api::new(&base, "laptop", None).unwrap();
    let into = tmp.path().join("new");
    let got = client_update::get(&api, &[key.public()], "9.0.0", target(), &into).await;
    assert!(got.unwrap_err().contains("is version 0.0.1"));
}
