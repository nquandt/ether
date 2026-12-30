//! Download a release archive, check it against the manifest, and unpack
//! the program and the web app into `<program>/staged/<version>/`.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use futures_util::StreamExt;
use sha2::{Digest, Sha256};

use super::source::{Offer, is_http};
use ether_release::Artifact;

/// The file in a staged folder that says it is complete.
pub const READY: &str = ".ready";

/// The folder of the staged versions.
pub fn staged_root(program: &Path) -> PathBuf {
    program.join("staged")
}

/// Picks the archive of `target` from the manifest.
pub fn select<'a>(offer: &'a Offer, target: &str) -> Result<&'a Artifact, String> {
    offer.manifest.artifact(target).ok_or_else(|| {
        format!(
            "release {} has no archive for {target}",
            offer.manifest.version
        )
    })
}

/// Downloads `loc` into `dest`, and keeps it only if its size and SHA-256
/// match the manifest.
pub async fn download(
    client: &reqwest::Client,
    loc: &str,
    dest: &Path,
    a: &Artifact,
) -> Result<(), String> {
    let part = dest.with_extension("part");
    let res = download_to(client, loc, &part, a).await;
    match res {
        Ok(()) => std::fs::rename(&part, dest).map_err(|e| format!("{}: {e}", dest.display())),
        Err(e) => {
            let _ = std::fs::remove_file(&part);
            Err(e)
        }
    }
}

async fn download_to(
    client: &reqwest::Client,
    loc: &str,
    part: &Path,
    a: &Artifact,
) -> Result<(), String> {
    let mut file = std::fs::File::create(part).map_err(|e| format!("{}: {e}", part.display()))?;
    let mut h = Sha256::new();
    let mut size = 0u64;
    let mut add = |chunk: &[u8]| -> Result<(), String> {
        size += chunk.len() as u64;
        if size > a.size {
            return Err(format!(
                "the archive is larger than the {} bytes of the manifest",
                a.size
            ));
        }
        h.update(chunk);
        file.write_all(chunk).map_err(|e| e.to_string())
    };
    if is_http(loc) {
        let resp = client
            .get(loc)
            .send()
            .await
            .map_err(|e| format!("{loc}: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!("{loc}: HTTP {}", resp.status().as_u16()));
        }
        let mut body = resp.bytes_stream();
        while let Some(chunk) = body.next().await {
            add(&chunk.map_err(|e| format!("{loc}: {e}"))?)?;
        }
    } else {
        let path = loc.strip_prefix("file://").unwrap_or(loc);
        let mut f = std::fs::File::open(path).map_err(|e| format!("{loc}: {e}"))?;
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            let n = f.read(&mut buf).map_err(|e| format!("{loc}: {e}"))?;
            if n == 0 {
                break;
            }
            add(&buf[..n])?;
        }
    }
    if size != a.size {
        return Err(format!(
            "the archive has {size} bytes, the manifest says {}",
            a.size
        ));
    }
    let sha = ether_release::hex(&h.finalize());
    if sha != a.sha256.to_ascii_lowercase() {
        return Err(format!(
            "the SHA-256 of the archive is {sha}, the manifest says {}",
            a.sha256
        ));
    }
    file.flush().map_err(|e| e.to_string())?;
    Ok(())
}

/// Unpacks the program and the web app of an archive into `into`, and
/// the supervisor too if the archive has it (it goes in place with the
/// program, so an admin can move the install to the supervisor layout from
/// the program folder; see docs/updates.md).
pub fn unpack(archive: &Path, root: &str, into: &Path, exe: &str) -> Result<(), String> {
    let sup = super::swap::supervisor_exe(exe);
    ether_release::unpack::unpack(archive, root, into, &[exe, &sup])
}

/// Downloads, checks and unpacks the release of `target`, once. Returns
/// the staged folder.
pub async fn stage(
    client: &reqwest::Client,
    offer: &Offer,
    target: &str,
    program: &Path,
    exe: &str,
) -> Result<PathBuf, String> {
    let m = &offer.manifest;
    let dir = staged_root(program).join(&m.version);
    if dir.join(READY).exists() {
        return Ok(dir);
    }
    let a = select(offer, target)?;
    let root = staged_root(program);
    // Older staged versions go: only one waits at a time.
    if root.exists() {
        for e in std::fs::read_dir(&root)
            .map_err(|e| e.to_string())?
            .flatten()
        {
            let _ = if e.path().is_dir() {
                std::fs::remove_dir_all(e.path())
            } else {
                std::fs::remove_file(e.path())
            };
        }
    }
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let archive = root.join(ether_release::archive_name(&m.version, target));
    if let Err(e) = download(client, &offer.locate(&a.url), &archive, a).await {
        let _ = std::fs::remove_dir_all(&dir);
        return Err(e);
    }
    let (arc, into, exe_name) = (archive.clone(), dir.clone(), exe.to_string());
    let root_name = ether_release::archive_root(&m.version, target);
    let res = tokio::task::spawn_blocking(move || unpack(&arc, &root_name, &into, &exe_name)).await;
    let _ = std::fs::remove_file(&archive);
    match res {
        Ok(Ok(())) => {}
        Ok(Err(e)) => {
            let _ = std::fs::remove_dir_all(&dir);
            return Err(e);
        }
        Err(e) => return Err(e.to_string()),
    }
    std::fs::write(dir.join(READY), m.version.as_bytes()).map_err(|e| e.to_string())?;
    Ok(dir)
}
