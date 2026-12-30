//! A release that the app downloaded and offers: the supervisor checks it
//! with the keys it trusts (never the app's word) and puts the version in
//! place under `versions/<v>/`.

use std::path::Path;

use ether_release::{Manifest, archive_name, archive_root, own_target, unpack};

use crate::layout::{Layout, app_exe, let_all_read};

/// Checks an offered release and puts it in place: the signature of the
/// manifest with the trusted keys, the archive of this target against the
/// manifest, then only the app and its web files out of the archive.
/// Returns the version. The archive file is removed in any case.
pub fn install(
    layout: &Layout,
    manifest: &[u8],
    sig: &str,
    archive: &Path,
) -> Result<Manifest, String> {
    let r = install_inner(layout, manifest, sig, archive);
    let _ = std::fs::remove_file(archive);
    r
}

fn install_inner(
    layout: &Layout,
    manifest: &[u8],
    sig: &str,
    archive: &Path,
) -> Result<Manifest, String> {
    let keys = layout.trusted_keys();
    let m = ether_release::verified(&keys, manifest, sig).map_err(|e| e.to_string())?;
    if layout.failed().contains(&m.version) {
        return Err(format!("version {} did not start before", m.version));
    }
    let target = own_target().ok_or("no releases are built for this system")?;
    let a = m
        .artifact(target)
        .ok_or_else(|| format!("release {} has no archive for {target}", m.version))?;
    unpack::check_file(archive, a)?;
    let dir = layout.version_dir(&m.version);
    if dir.join(app_exe()).is_file() {
        return Ok(m);
    }
    let part = layout.versions().join(format!("{}.part", m.version));
    let _ = std::fs::remove_dir_all(&part);
    std::fs::create_dir_all(&part).map_err(|e| e.to_string())?;
    // The archive's own name tells zip from tar.gz.
    let named = archive.with_file_name(archive_name(&m.version, target));
    if named != archive {
        std::fs::rename(archive, &named).map_err(|e| e.to_string())?;
    }
    let r = unpack::unpack(
        &named,
        &archive_root(&m.version, target),
        &part,
        &[app_exe()],
    );
    let _ = std::fs::remove_file(&named);
    r?;
    std::fs::write(part.join(ether_release::MANIFEST), manifest).map_err(|e| e.to_string())?;
    std::fs::write(part.join(ether_release::SIGNATURE), sig).map_err(|e| e.to_string())?;
    let_all_read(&part).map_err(|e| e.to_string())?;
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::rename(&part, &dir).map_err(|e| e.to_string())?;
    Ok(m)
}

/// Removes versions other than these (old ones after a switch).
pub fn prune(layout: &Layout, keep: &[&str]) {
    for v in layout.installed() {
        if !keep.contains(&v.as_str()) {
            let _ = std::fs::remove_dir_all(layout.version_dir(&v));
        }
    }
}
