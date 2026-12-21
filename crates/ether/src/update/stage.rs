//! Download a release archive, check it against the manifest, and unpack
//! the program and the web app into `<program>/staged/<version>/`.

use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};

use futures_util::StreamExt;
use sha2::{Digest, Sha256};

use super::source::{Offer, is_http};
use crate::release::{self, Artifact};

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
    let sha = release::hex(&h.finalize());
    if sha != a.sha256.to_ascii_lowercase() {
        return Err(format!(
            "the SHA-256 of the archive is {sha}, the manifest says {}",
            a.sha256
        ));
    }
    file.flush().map_err(|e| e.to_string())?;
    Ok(())
}

/// The path inside the archive below its top folder `root`, if it is one
/// that a release has (`ether[.exe]` or under `web/`), and safe.
fn wanted(name: &str, root: &str, exe: &str) -> Option<PathBuf> {
    let name = name.replace('\\', "/");
    let rest = name.strip_prefix(root)?.strip_prefix('/')?;
    let rel = Path::new(rest);
    if !rel.components().all(|c| matches!(c, Component::Normal(_))) {
        return None;
    }
    let first = rel.components().next()?;
    match first.as_os_str().to_str()? {
        f if f == exe && rel.components().count() == 1 => Some(rel.to_path_buf()),
        "web" => Some(rel.to_path_buf()),
        _ => None,
    }
}

fn write_entry(into: &Path, rel: &Path, mut r: impl Read, exe: &str) -> Result<(), String> {
    let dest = into.join(rel);
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let mut f = std::fs::File::create(&dest).map_err(|e| format!("{}: {e}", dest.display()))?;
    std::io::copy(&mut r, &mut f).map_err(|e| format!("{}: {e}", dest.display()))?;
    #[cfg(unix)]
    if rel == Path::new(exe) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&dest, std::fs::Permissions::from_mode(0o755))
            .map_err(|e| e.to_string())?;
    }
    #[cfg(not(unix))]
    let _ = exe;
    Ok(())
}

/// Unpacks the program and the web app of an archive into `into`.
pub fn unpack(archive: &Path, root: &str, into: &Path, exe: &str) -> Result<(), String> {
    let name = archive.to_string_lossy();
    let file = std::fs::File::open(archive).map_err(|e| format!("{name}: {e}"))?;
    if name.ends_with(".zip") {
        let mut z = zip::ZipArchive::new(file).map_err(|e| format!("{name}: {e}"))?;
        for i in 0..z.len() {
            let entry = z.by_index(i).map_err(|e| format!("{name}: {e}"))?;
            if entry.is_dir() {
                continue;
            }
            let name = entry
                .name()
                .map_err(|e| format!("{name}: {e}"))?
                .to_string();
            if let Some(rel) = wanted(&name, root, exe) {
                write_entry(into, &rel, entry, exe)?;
            }
        }
    } else {
        let gz = flate2::read::GzDecoder::new(file);
        let mut t = tar::Archive::new(gz);
        for entry in t.entries().map_err(|e| format!("{name}: {e}"))? {
            let entry = entry.map_err(|e| format!("{name}: {e}"))?;
            if !entry.header().entry_type().is_file() {
                continue;
            }
            let path = entry.path().map_err(|e| e.to_string())?;
            if let Some(rel) = wanted(&path.to_string_lossy(), root, exe) {
                write_entry(into, &rel, entry, exe)?;
            }
        }
    }
    if !into.join(exe).is_file() {
        return Err(format!("{name} has no {root}/{exe}"));
    }
    if !into.join("web").join("dist").join("index.html").is_file() {
        return Err(format!("{name} has no {root}/web/dist/index.html"));
    }
    Ok(())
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
    let archive = root.join(release::archive_name(&m.version, target));
    if let Err(e) = download(client, &offer.locate(&a.url), &archive, a).await {
        let _ = std::fs::remove_dir_all(&dir);
        return Err(e);
    }
    let (arc, into, exe_name) = (archive.clone(), dir.clone(), exe.to_string());
    let root_name = release::archive_root(&m.version, target);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_program_and_the_web_app_come_out_of_an_archive() {
        let r = "ether-0.2.0-x86_64-unknown-linux-gnu";
        assert_eq!(
            wanted(&format!("{r}/ether"), r, "ether"),
            Some("ether".into())
        );
        assert_eq!(
            wanted(&format!("{r}\\web\\dist\\index.html"), r, "ether"),
            Some(Path::new("web").join("dist").join("index.html"))
        );
        assert_eq!(wanted(&format!("{r}/README"), r, "ether"), None);
        assert_eq!(wanted(&format!("{r}/../ether"), r, "ether"), None);
        assert_eq!(wanted(&format!("{r}/web/../../x"), r, "ether"), None);
        assert_eq!(wanted("other/ether", r, "ether"), None);
        assert_eq!(wanted(&format!("{r}/sub/ether"), r, "ether"), None);
    }

    #[test]
    fn a_zip_unpacks_the_program_and_the_web_app_and_nothing_else() {
        use std::io::Write as _;
        let tmp = tempfile::tempdir().unwrap();
        let root = "ether-0.2.0-x86_64-pc-windows-msvc";
        let zip_path = tmp.path().join(format!("{root}.zip"));
        let mut z = zip::ZipWriter::new(std::fs::File::create(&zip_path).unwrap());
        let opts = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        for (name, data) in [
            (format!("{root}/ether.exe"), "program"),
            (format!("{root}/web/dist/index.html"), "web"),
            (format!("{root}/../evil.txt"), "no"),
            ("evil.txt".to_string(), "no"),
        ] {
            z.start_file(name, opts).unwrap();
            z.write_all(data.as_bytes()).unwrap();
        }
        z.finish().unwrap();
        let into = tmp.path().join("staged");
        unpack(&zip_path, root, &into, "ether.exe").unwrap();
        assert_eq!(
            std::fs::read_to_string(into.join("ether.exe")).unwrap(),
            "program"
        );
        assert_eq!(
            std::fs::read_to_string(into.join("web/dist/index.html")).unwrap(),
            "web"
        );
        assert!(!tmp.path().join("evil.txt").exists());
        assert!(!into.join("evil.txt").exists());
        // An archive without the program is refused.
        assert!(unpack(&zip_path, root, &tmp.path().join("x"), "ether").is_err());
    }
}
