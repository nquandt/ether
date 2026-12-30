//! `ether release mirror`: copy one signed release into a mirror folder,
//! after checking it, so that nodes can update from a place you control.
//!
//! The folder layout is what a mirror source reads:
//!
//! ```text
//! <dir>/stable.json            {"version": "0.2.0"}
//! <dir>/preview.json           {"version": "0.3.0-rc.1"}
//! <dir>/v0.2.0/ether-release.json
//! <dir>/v0.2.0/ether-release.json.sig
//! <dir>/v0.2.0/ether-0.2.0-<target>.zip|tar.gz
//! ```
//!
//! Serve the folder over HTTPS (a blob container, your own GitHub
//! releases, any static host) or give its path to the nodes.

use std::path::{Path, PathBuf};

use super::source::{self, Offer, Upstream};
use super::stage;
use ether_operations::updates::UpdateSource;
use ether_release::{Channel, PublicKey, SigningKey};

/// What `mirror` did.
#[derive(Debug)]
pub struct Mirrored {
    pub offer: Offer,
    pub folder: PathBuf,
    /// The pointer files moved to this version.
    pub pointers: Vec<String>,
    /// The key of a new signature, when it re-signed.
    pub signed_by: Option<PublicKey>,
}

fn file_name(url: &str) -> Result<&str, String> {
    let name = url.rsplit(['/', '\\']).next().unwrap_or(url);
    if name.is_empty() || name == ".." || name == "." {
        return Err(format!("{url} names no file"));
    }
    Ok(name)
}

/// The version in a pointer file, if there is one.
fn pointer(dir: &Path, channel: Channel) -> Option<semver::Version> {
    let raw = std::fs::read(dir.join(format!("{channel}.json"))).ok()?;
    let v: serde_json::Value = serde_json::from_slice(&raw).ok()?;
    semver::Version::parse(v.get("version")?.as_str()?).ok()
}

/// Copies release `version` from `from` (a mirror URL or folder; the
/// upstream releases if `None`) into `to`, checking the signature with
/// `keys` and each archive with the manifest. With `sign_key`, the copy is
/// signed again with your key, and the first signature is kept as
/// `ether-release.json.sig.upstream`.
pub async fn mirror(
    client: &reqwest::Client,
    from: Option<&str>,
    upstream: &Upstream,
    version: &str,
    to: &Path,
    keys: &[PublicKey],
    sign_key: Option<&SigningKey>,
) -> Result<Mirrored, String> {
    let src = match from {
        Some(url) => UpdateSource::Mirror { url: url.into() },
        None => UpdateSource::Upstream,
    };
    let folder_from = source::version_folder(&src, upstream, version);
    let offer = source::offer(client, keys, &folder_from).await?;
    let m = &offer.manifest;
    if m.version != version {
        return Err(format!(
            "the manifest in {folder_from} is for version {}",
            m.version
        ));
    }
    let folder = to.join(format!("v{version}"));
    std::fs::create_dir_all(&folder).map_err(|e| format!("{}: {e}", folder.display()))?;
    for a in &m.artifacts {
        let name = file_name(&a.url)?;
        if a.url != name && sign_key.is_none() {
            return Err(format!(
                "the manifest names {} by a full URL: a copy of it would still download from there; re-sign the copy with --sign-key",
                a.url
            ));
        }
        stage::download(client, &offer.locate(&a.url), &folder.join(name), a).await?;
    }
    let bytes = source::fetch(client, &source::join(&folder_from, ether_release::MANIFEST)).await?;
    let sig = source::fetch(
        client,
        &source::join(&folder_from, ether_release::SIGNATURE),
    )
    .await?;
    // Check the bytes fetched now: the folder may have changed since.
    let sig_text = String::from_utf8(sig.clone()).map_err(|_| "the signature is not text")?;
    let again = ether_release::verified(keys, &bytes, &sig_text).map_err(|e| e.to_string())?;
    if again != *m {
        return Err(format!(
            "the manifest in {folder_from} changed while it was copied"
        ));
    }
    let write = |name: &str, data: &[u8]| {
        std::fs::write(folder.join(name), data).map_err(|e| format!("{name}: {e}"))
    };
    let mut signed_by = None;
    let (raw, sig_out) = match sign_key {
        None => {
            write(ether_release::MANIFEST, &bytes)?;
            write(ether_release::SIGNATURE, &sig)?;
            (bytes.clone(), sig_text.clone())
        }
        Some(k) => {
            // Archive URLs become the file names in the copy.
            let mut own = m.clone();
            for a in &mut own.artifacts {
                a.url = file_name(&a.url)?.to_string();
            }
            let own_bytes = own.to_bytes();
            write(ether_release::MANIFEST, &own_bytes)?;
            write(
                ether_release::SIGNATURE,
                format!("{}\n", k.sign(&own_bytes)).as_bytes(),
            )?;
            write(&format!("{}.upstream", ether_release::SIGNATURE), &sig)?;
            write(&format!("{}.upstream", ether_release::MANIFEST), &bytes)?;
            signed_by = Some(k.public());
            let own_sig = k.sign(&own_bytes);
            (own_bytes, own_sig)
        }
    };
    // The preview channel takes stable releases too.
    let v = semver::Version::parse(version).map_err(|e| e.to_string())?;
    let mut pointers = vec![];
    let channels: &[Channel] = match m.channel {
        Channel::Stable => &[Channel::Stable, Channel::Preview],
        Channel::Preview => &[Channel::Preview],
    };
    for &c in channels {
        if pointer(to, c).is_none_or(|cur| cur < v) {
            let name = format!("{c}.json");
            let body = serde_json::to_vec_pretty(&serde_json::json!({ "version": version }))
                .expect("JSON");
            std::fs::write(to.join(&name), body).map_err(|e| format!("{name}: {e}"))?;
            pointers.push(name);
        }
    }
    Ok(Mirrored {
        offer: Offer {
            manifest: m.clone(),
            base: folder.to_string_lossy().into_owned(),
            raw,
            sig: sig_out,
        },
        folder,
        pointers,
        signed_by,
    })
}
