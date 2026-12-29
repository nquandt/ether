//! Where releases come from: the upstream GitHub releases or a mirror
//! folder, over HTTPS or as a folder path.
//!
//! - Upstream: the newest stable manifest is
//!   `<repo>/releases/latest/download/ether-release.json`; the newest of any
//!   channel comes from the release list of the GitHub API; a version is
//!   `<repo>/releases/download/v<version>/`.
//! - Mirror: `<url>/stable.json` and `<url>/preview.json` name the newest
//!   version of each channel (`{"version": "0.2.0"}`); a version is
//!   `<url>/v<version>/`. `ether release mirror` writes this layout.
//!
//! A pointer file is not signed; the manifest it leads to is, and it names
//! its version and channel, so a pointer can at most offer an older signed
//! release, which the policy does not apply unless pinned.

use std::path::Path;

use serde::Deserialize;

use ether_operations::updates::{UpdatePolicy, UpdateSettings, UpdateSource};
use ether_release::{Channel, Manifest, PublicKey};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Upstream {
    /// For example `https://github.com/nquandt/ether`.
    pub repo: String,
    /// For example `https://api.github.com/repos/nquandt/ether`.
    pub api: String,
}

impl Default for Upstream {
    fn default() -> Self {
        Upstream {
            repo: "https://github.com/nquandt/ether".into(),
            api: "https://api.github.com/repos/nquandt/ether".into(),
        }
    }
}

/// A verified manifest and the folder that its relative URLs start from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Offer {
    pub manifest: Manifest,
    pub base: String,
    /// The manifest as published, and its signature: the supervisor checks
    /// them again itself (see `crate::supervised`).
    pub raw: Vec<u8>,
    pub sig: String,
}

impl Offer {
    /// The full location of an artifact URL of the manifest.
    pub fn locate(&self, url: &str) -> String {
        join(&self.base, url)
    }
}

/// `rel` joined to the folder `base`; a full URL stays as it is.
pub fn join(base: &str, rel: &str) -> String {
    if rel.contains("://") {
        return rel.to_string();
    }
    let sep = if is_http(base) || (base.contains('/') && !base.contains('\\')) {
        '/'
    } else {
        std::path::MAIN_SEPARATOR
    };
    format!("{}{sep}{}", base.trim_end_matches(['/', '\\']), rel)
}

pub fn is_http(loc: &str) -> bool {
    loc.starts_with("https://") || loc.starts_with("http://")
}

/// Reads a whole file from a URL or a folder path.
pub async fn fetch(client: &reqwest::Client, loc: &str) -> Result<Vec<u8>, String> {
    if is_http(loc) {
        let resp = client
            .get(loc)
            .send()
            .await
            .map_err(|e| format!("{loc}: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!("{loc}: HTTP {}", resp.status().as_u16()));
        }
        Ok(resp
            .bytes()
            .await
            .map_err(|e| format!("{loc}: {e}"))?
            .to_vec())
    } else {
        let path = loc.strip_prefix("file://").unwrap_or(loc);
        tokio::fs::read(Path::new(path))
            .await
            .map_err(|e| format!("{loc}: {e}"))
    }
}

/// The folder of one version.
pub fn version_folder(source: &UpdateSource, upstream: &Upstream, version: &str) -> String {
    match source {
        UpdateSource::Upstream => format!("{}/releases/download/v{version}", upstream.repo),
        UpdateSource::Mirror { url } => join(url, &format!("v{version}")),
    }
}

/// Reads and verifies the manifest in `folder`.
pub async fn offer(
    client: &reqwest::Client,
    keys: &[PublicKey],
    folder: &str,
) -> Result<Offer, String> {
    let bytes = fetch(client, &join(folder, ether_release::MANIFEST)).await?;
    let sig = fetch(client, &join(folder, ether_release::SIGNATURE)).await?;
    let sig = String::from_utf8(sig).map_err(|_| "the signature is not text".to_string())?;
    let manifest = ether_release::verified(keys, &bytes, &sig)
        .map_err(|e| format!("the release in {folder}: {e}"))?;
    Ok(Offer {
        manifest,
        base: folder.to_string(),
        raw: bytes,
        sig,
    })
}

#[derive(Deserialize)]
struct Pointer {
    version: String,
}

#[derive(Deserialize)]
struct GhRelease {
    tag_name: String,
    #[serde(default)]
    draft: bool,
}

/// The newest version of any channel in a GitHub release list.
pub fn newest_tag(releases: &[u8]) -> Result<String, String> {
    let list: Vec<GhRelease> =
        serde_json::from_slice(releases).map_err(|e| format!("the release list: {e}"))?;
    list.iter()
        .filter(|r| !r.draft)
        .filter_map(|r| {
            let v = r.tag_name.strip_prefix('v')?;
            semver::Version::parse(v).ok().map(|s| (s, v.to_string()))
        })
        .max_by(|a, b| a.0.cmp(&b.0))
        .map(|(_, v)| v)
        .ok_or_else(|| "no release yet".to_string())
}

/// What the source offers under the settings: the pinned version, or the
/// newest release of the channel.
pub async fn check(
    client: &reqwest::Client,
    settings: &UpdateSettings,
    upstream: &Upstream,
) -> Result<Offer, String> {
    let keys = settings.trusted_keys();
    let src = &settings.source;
    let (offer, expect) = match (&settings.policy, src, settings.channel) {
        (UpdatePolicy::Pinned { version }, _, _) => (
            self::offer(client, &keys, &version_folder(src, upstream, version)).await?,
            Some(version.clone()),
        ),
        (_, UpdateSource::Upstream, Channel::Stable) => {
            let latest = format!("{}/releases/latest/download", upstream.repo);
            let mut o = self::offer(client, &keys, &latest).await?;
            // Relative URLs follow the version, not "latest", which may move.
            o.base = version_folder(src, upstream, &o.manifest.version);
            (o, None)
        }
        (_, UpdateSource::Upstream, Channel::Preview) => {
            let list = fetch(client, &format!("{}/releases?per_page=30", upstream.api)).await?;
            let v = newest_tag(&list)?;
            (
                self::offer(client, &keys, &version_folder(src, upstream, &v)).await?,
                Some(v),
            )
        }
        (_, UpdateSource::Mirror { url }, channel) => {
            let raw = fetch(client, &join(url, &format!("{channel}.json"))).await?;
            let p: Pointer = serde_json::from_slice(&raw)
                .map_err(|e| format!("{channel}.json of the mirror: {e}"))?;
            (
                self::offer(client, &keys, &version_folder(src, upstream, &p.version)).await?,
                Some(p.version),
            )
        }
    };
    if let Some(v) = expect
        && offer.manifest.version != v
    {
        return Err(format!(
            "the manifest in the folder of {v} is for version {}",
            offer.manifest.version
        ));
    }
    Ok(offer)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls_and_folders_join() {
        assert_eq!(
            join("https://h/x/", "ether-release.json"),
            "https://h/x/ether-release.json"
        );
        assert_eq!(join("https://h/x", "https://o/a.zip"), "https://o/a.zip");
        assert_eq!(join("/srv/mirror", "v1.0.0"), "/srv/mirror/v1.0.0");
        let up = Upstream::default();
        assert_eq!(
            version_folder(&UpdateSource::Upstream, &up, "0.2.0"),
            "https://github.com/nquandt/ether/releases/download/v0.2.0"
        );
        assert_eq!(
            version_folder(
                &UpdateSource::Mirror {
                    url: "https://m.example/ether/".into()
                },
                &up,
                "0.2.0"
            ),
            "https://m.example/ether/v0.2.0"
        );
    }

    #[test]
    fn the_newest_release_of_any_channel() {
        let list = br#"[
            {"tag_name": "v0.2.0", "draft": false},
            {"tag_name": "v0.3.0-rc.1", "draft": false},
            {"tag_name": "v0.4.0", "draft": true},
            {"tag_name": "nightly"}
        ]"#;
        assert_eq!(newest_tag(list).unwrap(), "0.3.0-rc.1");
        assert!(newest_tag(b"[]").is_err());
    }
}
