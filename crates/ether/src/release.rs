//! Releases: the signed release manifest, its keys, and the archive names.
//!
//! A release is a set of archives, one per target, and a manifest
//! (`ether-release.json`) that lists them with their SHA-256 and size. The
//! manifest is signed with Ed25519 over its exact bytes; the signature is
//! `ether-release.json.sig` (base64 of the 64 signature bytes). A node
//! trusts a manifest only if one of its trusted public keys signed it: the
//! keys pinned in the binary ([`UPSTREAM_KEYS`]) and any extra keys of the
//! deployment (a company that vets and re-signs releases).
//!
//! Key format: the private key is the 32-byte Ed25519 seed, in base64 on
//! one line (`ether release keygen` writes it). The public key is the
//! 32-byte Ed25519 public key in base64.
//!
//! Artifact URLs in the manifest are relative to the manifest (the archive's
//! file name), so a mirror can copy a release folder as it is and the
//! signature stays valid.

use std::fmt;
use std::path::Path;
use std::str::FromStr;

use aws_lc_rs::signature::{ED25519, Ed25519KeyPair, KeyPair, UnparsedPublicKey};
use data_encoding::BASE64;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// The public keys of the upstream releases (github.com/nquandt/ether),
/// base64. A build with no key here trusts only the keys of its deployment.
/// See docs/updates.md, "Release key", for how the key pair is made.
pub const UPSTREAM_KEYS: &[&str] = &["rFSZuQ/bzAnesU38ptQaUYMjzBf7yyCBLwhhwufS+u0="];

/// The file name of the manifest.
pub const MANIFEST: &str = "ether-release.json";
/// The file name of the manifest's signature.
pub const SIGNATURE: &str = "ether-release.json.sig";

/// The targets that releases are built for.
pub const TARGETS: &[&str] = &[
    "x86_64-pc-windows-msvc",
    "x86_64-unknown-linux-gnu",
    "aarch64-unknown-linux-gnu",
    "aarch64-apple-darwin",
];

/// The version of this build.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, thiserror::Error)]
pub enum ReleaseError {
    #[error("bad key: {0}")]
    Key(String),
    #[error("the signature does not match any trusted key")]
    Signature,
    #[error("no trusted key: this build pins no release key and the deployment adds none")]
    NoKeys,
    #[error("bad manifest: {0}")]
    Manifest(String),
    #[error("{0}")]
    Io(#[from] std::io::Error),
}

/// The target of this build, if releases are built for it.
pub fn own_target() -> Option<&'static str> {
    let t = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("windows", "x86_64") => "x86_64-pc-windows-msvc",
        ("linux", "x86_64") => "x86_64-unknown-linux-gnu",
        ("linux", "aarch64") => "aarch64-unknown-linux-gnu",
        ("macos", "aarch64") => "aarch64-apple-darwin",
        _ => return None,
    };
    Some(t)
}

/// The archive of a target: a zip on Windows, a tar.gz else.
pub fn archive_name(version: &str, target: &str) -> String {
    let ext = if target.contains("windows") {
        "zip"
    } else {
        "tar.gz"
    };
    format!("ether-{version}-{target}.{ext}")
}

/// The top folder inside an archive.
pub fn archive_root(version: &str, target: &str) -> String {
    format!("ether-{version}-{target}")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum Channel {
    Stable,
    Preview,
}

impl Channel {
    /// A version with a pre-release part (`0.2.0-rc.1`) is a preview.
    pub fn of(version: &str) -> Channel {
        if version.contains('-') {
            Channel::Preview
        } else {
            Channel::Stable
        }
    }
}

impl fmt::Display for Channel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Channel::Stable => "stable",
            Channel::Preview => "preview",
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Artifact {
    pub target: String,
    /// The archive, relative to the manifest (or a full URL).
    pub url: String,
    /// Lowercase hex.
    pub sha256: String,
    pub size: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    pub version: String,
    pub channel: Channel,
    /// RFC 3339.
    pub published: String,
    pub notes_url: String,
    pub artifacts: Vec<Artifact>,
}

impl Manifest {
    /// The archive of a target.
    pub fn artifact(&self, target: &str) -> Option<&Artifact> {
        self.artifacts.iter().find(|a| a.target == target)
    }

    /// The bytes that are signed and published.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut b = serde_json::to_vec_pretty(self).expect("a manifest serializes");
        b.push(b'\n');
        b
    }

    /// Parses manifest bytes and checks the fields.
    pub fn parse(bytes: &[u8]) -> Result<Manifest, ReleaseError> {
        let m: Manifest =
            serde_json::from_slice(bytes).map_err(|e| ReleaseError::Manifest(e.to_string()))?;
        semver::Version::parse(&m.version)
            .map_err(|e| ReleaseError::Manifest(format!("version {}: {e}", m.version)))?;
        if m.channel != Channel::of(&m.version) {
            return Err(ReleaseError::Manifest(format!(
                "version {} is not on the {} channel",
                m.version, m.channel
            )));
        }
        for a in &m.artifacts {
            if a.sha256.len() != 64 || !a.sha256.bytes().all(|c| c.is_ascii_hexdigit()) {
                return Err(ReleaseError::Manifest(format!(
                    "the SHA-256 of {} is not 64 hex digits",
                    a.target
                )));
            }
        }
        Ok(m)
    }
}

/// An Ed25519 public key.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct PublicKey([u8; 32]);

impl PublicKey {
    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

impl fmt::Display for PublicKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&BASE64.encode(&self.0))
    }
}

impl fmt::Debug for PublicKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "PublicKey({self})")
    }
}

impl FromStr for PublicKey {
    type Err = ReleaseError;
    fn from_str(s: &str) -> Result<Self, ReleaseError> {
        let raw = BASE64
            .decode(s.trim().as_bytes())
            .map_err(|e| ReleaseError::Key(format!("a public key is base64: {e}")))?;
        let raw: [u8; 32] = raw
            .try_into()
            .map_err(|_| ReleaseError::Key("a public key is 32 bytes".into()))?;
        Ok(PublicKey(raw))
    }
}

/// The keys pinned in this build.
pub fn upstream_keys() -> Vec<PublicKey> {
    UPSTREAM_KEYS
        .iter()
        .map(|k| k.parse().expect("the pinned keys are valid (tested)"))
        .collect()
}

/// An Ed25519 private key (the 32-byte seed).
pub struct SigningKey(Ed25519KeyPair);

impl SigningKey {
    /// A new random key; returns the key and its seed in base64.
    pub fn generate() -> (SigningKey, String) {
        let mut seed = [0u8; 32];
        getrandom::fill(&mut seed).expect("the OS random source works");
        let text = BASE64.encode(&seed);
        let key = SigningKey::from_seed(&seed).expect("32 bytes are a seed");
        seed.fill(0);
        (key, text)
    }

    fn from_seed(seed: &[u8]) -> Result<SigningKey, ReleaseError> {
        Ed25519KeyPair::from_seed_unchecked(seed)
            .map(SigningKey)
            .map_err(|e| ReleaseError::Key(e.to_string()))
    }

    /// Parses the seed in base64 (one line; spaces around it are fine).
    pub fn from_text(text: &str) -> Result<SigningKey, ReleaseError> {
        let mut raw = BASE64.decode(text.trim().as_bytes()).map_err(|_| {
            ReleaseError::Key("the private key is the 32-byte seed in base64".into())
        })?;
        if raw.len() != 32 {
            raw.fill(0);
            return Err(ReleaseError::Key(
                "the private key is the 32-byte seed in base64".into(),
            ));
        }
        let k = SigningKey::from_seed(&raw);
        raw.fill(0);
        k
    }

    pub fn public(&self) -> PublicKey {
        let b: [u8; 32] = self
            .0
            .public_key()
            .as_ref()
            .try_into()
            .expect("an Ed25519 public key is 32 bytes");
        PublicKey(b)
    }

    /// The signature of `bytes`, in base64.
    pub fn sign(&self, bytes: &[u8]) -> String {
        BASE64.encode(self.0.sign(bytes).as_ref())
    }
}

/// Checks the signature (base64) of `bytes` with the trusted keys, and
/// returns the key that signed.
pub fn verify(keys: &[PublicKey], bytes: &[u8], sig: &str) -> Result<PublicKey, ReleaseError> {
    if keys.is_empty() {
        return Err(ReleaseError::NoKeys);
    }
    let sig = BASE64
        .decode(sig.trim().as_bytes())
        .map_err(|_| ReleaseError::Signature)?;
    keys.iter()
        .find(|k| {
            UnparsedPublicKey::new(&ED25519, k.as_bytes())
                .verify(bytes, &sig)
                .is_ok()
        })
        .copied()
        .ok_or(ReleaseError::Signature)
}

/// Checks the signature, then parses the manifest.
pub fn verified(keys: &[PublicKey], bytes: &[u8], sig: &str) -> Result<Manifest, ReleaseError> {
    verify(keys, bytes, sig)?;
    Manifest::parse(bytes)
}

/// The SHA-256 (hex) and the size of a file.
pub fn file_digest(path: &Path) -> std::io::Result<(String, u64)> {
    use std::io::Read;
    let mut f = std::fs::File::open(path)?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    let mut size = 0u64;
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        size += n as u64;
        h.update(&buf[..n]);
    }
    Ok((hex(&h.finalize()), size))
}

pub fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// The manifest of the archives in `dir`: one per target found there, by
/// [`archive_name`]. Refuses a folder with no archive.
pub fn build_manifest(
    dir: &Path,
    version: &str,
    published: &str,
    notes_url: &str,
) -> Result<Manifest, ReleaseError> {
    semver::Version::parse(version)
        .map_err(|e| ReleaseError::Manifest(format!("version {version}: {e}")))?;
    let mut artifacts = vec![];
    for target in TARGETS {
        let name = archive_name(version, target);
        let path = dir.join(&name);
        if !path.exists() {
            continue;
        }
        let (sha256, size) = file_digest(&path)?;
        artifacts.push(Artifact {
            target: target.to_string(),
            url: name,
            sha256,
            size,
        });
    }
    if artifacts.is_empty() {
        return Err(ReleaseError::Manifest(format!(
            "no archive of version {version} in {}",
            dir.display()
        )));
    }
    Ok(Manifest {
        version: version.into(),
        channel: Channel::of(version),
        published: published.into(),
        notes_url: notes_url.into(),
        artifacts,
    })
}

/// The time now in RFC 3339 (UTC, seconds).
pub fn now_rfc3339() -> String {
    let t = time::OffsetDateTime::now_utc()
        .replace_nanosecond(0)
        .expect("0 is valid");
    t.format(&time::format_description::well_known::Rfc3339)
        .expect("RFC 3339 formats")
}

/// Writes a new file that only the current user can read: mode 0600 on
/// Unix; on Windows, an access list with the current user only.
pub fn write_private(path: &Path, data: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    #[cfg(windows)]
    {
        // Lock the empty file down before the key goes in.
        drop(opts.open(path)?);
        let user = match (std::env::var("USERDOMAIN"), std::env::var("USERNAME")) {
            (Ok(d), Ok(n)) if !d.is_empty() => format!("{d}\\{n}"),
            (_, Ok(n)) => n,
            _ => {
                let _ = std::fs::remove_file(path);
                return Err(std::io::Error::other("USERNAME is not set"));
            }
        };
        let ok = std::process::Command::new("icacls")
            .arg(path)
            .args(["/inheritance:r", "/grant:r", &format!("{user}:F")])
            .stdout(std::process::Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        if !ok {
            let _ = std::fs::remove_file(path);
            return Err(std::io::Error::other(
                "could not limit the key file to the current user (icacls)",
            ));
        }
        opts.create_new(false).truncate(true);
    }
    opts.open(path)?.write_all(data)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest() -> Manifest {
        Manifest {
            version: "0.2.0".into(),
            channel: Channel::Stable,
            published: "2026-12-20T10:00:00Z".into(),
            notes_url: "https://github.com/nquandt/ether/releases/tag/v0.2.0".into(),
            artifacts: TARGETS
                .iter()
                .map(|t| Artifact {
                    target: t.to_string(),
                    url: archive_name("0.2.0", t),
                    sha256: "ab".repeat(32),
                    size: 10,
                })
                .collect(),
        }
    }

    #[test]
    fn the_pinned_keys_are_valid() {
        for k in UPSTREAM_KEYS {
            k.parse::<PublicKey>()
                .unwrap_or_else(|e| panic!("pinned key {k}: {e}"));
        }
        assert_eq!(upstream_keys().len(), UPSTREAM_KEYS.len());
    }

    #[test]
    fn a_signed_manifest_verifies_with_its_key_only() {
        let (key, seed) = SigningKey::generate();
        let again = SigningKey::from_text(&format!("{seed}\n")).unwrap();
        assert_eq!(key.public(), again.public());
        let bytes = manifest().to_bytes();
        let sig = key.sign(&bytes);
        let m = verified(&[key.public()], &bytes, &sig).unwrap();
        assert_eq!(m, manifest());

        // A second trusted key (a company's) does not stop the first.
        let (other, _) = SigningKey::generate();
        assert_eq!(
            verify(&[other.public(), key.public()], &bytes, &sig).unwrap(),
            key.public()
        );
        // The wrong key.
        assert!(matches!(
            verify(&[other.public()], &bytes, &sig),
            Err(ReleaseError::Signature)
        ));
        // No key at all.
        assert!(matches!(
            verify(&[], &bytes, &sig),
            Err(ReleaseError::NoKeys)
        ));
    }

    #[test]
    fn a_tampered_manifest_is_refused() {
        let (key, _) = SigningKey::generate();
        let bytes = manifest().to_bytes();
        let sig = key.sign(&bytes);
        let mut m = manifest();
        m.artifacts[0].sha256 = "cd".repeat(32);
        assert!(matches!(
            verified(&[key.public()], &m.to_bytes(), &sig),
            Err(ReleaseError::Signature)
        ));
        // One byte of whitespace is a change too: the signature is over
        // the exact bytes.
        let mut spaced = bytes.clone();
        spaced.insert(1, b' ');
        assert!(verify(&[key.public()], &spaced, &sig).is_err());
        // A broken signature.
        assert!(verify(&[key.public()], &bytes, "not base64!").is_err());
    }

    #[test]
    fn keys_have_one_format() {
        assert!("AAAA".parse::<PublicKey>().is_err());
        assert!(SigningKey::from_text("AAAA").is_err());
        let (key, _) = SigningKey::generate();
        let text = key.public().to_string();
        assert_eq!(text.parse::<PublicKey>().unwrap(), key.public());
    }

    #[test]
    fn the_channel_follows_the_version() {
        assert_eq!(Channel::of("0.2.0"), Channel::Stable);
        assert_eq!(Channel::of("0.2.0-rc.1"), Channel::Preview);
        let mut m = manifest();
        m.channel = Channel::Preview;
        assert!(Manifest::parse(&m.to_bytes()).is_err());
        let mut m = manifest();
        m.version = "two".into();
        assert!(Manifest::parse(&m.to_bytes()).is_err());
    }

    #[test]
    fn archives_are_named_per_target() {
        assert_eq!(
            archive_name("0.2.0", "x86_64-pc-windows-msvc"),
            "ether-0.2.0-x86_64-pc-windows-msvc.zip"
        );
        assert_eq!(
            archive_name("0.2.0-rc.1", "aarch64-apple-darwin"),
            "ether-0.2.0-rc.1-aarch64-apple-darwin.tar.gz"
        );
        if let Some(t) = own_target() {
            assert!(TARGETS.contains(&t));
        }
        let m = manifest();
        assert_eq!(
            m.artifact("aarch64-unknown-linux-gnu").unwrap().url,
            "ether-0.2.0-aarch64-unknown-linux-gnu.tar.gz"
        );
        assert!(m.artifact("riscv64gc-unknown-linux-gnu").is_none());
    }

    #[test]
    fn the_manifest_lists_the_archives_in_a_folder() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(archive_name("0.3.0", TARGETS[0])), b"abc").unwrap();
        std::fs::write(dir.path().join(archive_name("0.3.0", TARGETS[2])), b"").unwrap();
        std::fs::write(dir.path().join("other.zip"), b"x").unwrap();
        let m = build_manifest(dir.path(), "0.3.0", "2026-12-20T10:00:00Z", "n").unwrap();
        assert_eq!(m.artifacts.len(), 2);
        assert_eq!(
            m.artifacts[0].sha256,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(m.artifacts[0].size, 3);
        assert_eq!(m.artifacts[1].target, TARGETS[2]);
        assert!(Manifest::parse(&m.to_bytes()).is_ok());
        assert!(build_manifest(dir.path(), "0.4.0", "t", "n").is_err());
    }

    #[test]
    fn a_private_key_file_is_new_and_private() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("k");
        write_private(&p, b"secret").unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), b"secret");
        assert!(write_private(&p, b"again").is_err());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&p).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }
}
