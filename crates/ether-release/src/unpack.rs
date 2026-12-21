//! Takes the programs and the web app out of a release archive, and checks
//! an archive file against its manifest entry.
//!
//! Only a file at the top of the archive's folder whose name is one of the
//! programs asked for, and files under `web/`, come out; every other entry
//! (and any path with `..`, a root or a drive) is skipped.

use std::io::Read;
use std::path::{Component, Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::{Artifact, hex};

/// The path inside the archive below its top folder `root`, if it is one of
/// `programs` (at the top) or under `web/`, and safe.
pub fn wanted(name: &str, root: &str, programs: &[&str]) -> Option<PathBuf> {
    let name = name.replace('\\', "/");
    let rest = name.strip_prefix(root)?.strip_prefix('/')?;
    let rel = Path::new(rest);
    if !rel.components().all(|c| matches!(c, Component::Normal(_))) {
        return None;
    }
    let first = rel.components().next()?;
    match first.as_os_str().to_str()? {
        f if programs.contains(&f) && rel.components().count() == 1 => Some(rel.to_path_buf()),
        "web" => Some(rel.to_path_buf()),
        _ => None,
    }
}

fn write_entry(into: &Path, rel: &Path, mut r: impl Read, programs: &[&str]) -> Result<(), String> {
    let dest = into.join(rel);
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let mut f = std::fs::File::create(&dest).map_err(|e| format!("{}: {e}", dest.display()))?;
    std::io::copy(&mut r, &mut f).map_err(|e| format!("{}: {e}", dest.display()))?;
    #[cfg(unix)]
    if programs.iter().any(|p| rel == Path::new(p)) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&dest, std::fs::Permissions::from_mode(0o755))
            .map_err(|e| e.to_string())?;
    }
    #[cfg(not(unix))]
    let _ = programs;
    Ok(())
}

/// Unpacks `programs` and the web app of an archive (a `.zip`, else a
/// `.tar.gz`) into `into`. The first program and `web/dist/index.html` must
/// be there; the other programs are taken if the archive has them.
pub fn unpack(archive: &Path, root: &str, into: &Path, programs: &[&str]) -> Result<(), String> {
    let name = archive.to_string_lossy();
    let file = std::fs::File::open(archive).map_err(|e| format!("{name}: {e}"))?;
    if name.ends_with(".zip") {
        let mut z = zip::ZipArchive::new(file).map_err(|e| format!("{name}: {e}"))?;
        for i in 0..z.len() {
            let entry = z.by_index(i).map_err(|e| format!("{name}: {e}"))?;
            if entry.is_dir() {
                continue;
            }
            let entry_name = entry
                .name()
                .map_err(|e| format!("{name}: {e}"))?
                .to_string();
            if let Some(rel) = wanted(&entry_name, root, programs) {
                write_entry(into, &rel, entry, programs)?;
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
            if let Some(rel) = wanted(&path.to_string_lossy(), root, programs) {
                write_entry(into, &rel, entry, programs)?;
            }
        }
    }
    let main = programs.first().copied().unwrap_or_default();
    if !into.join(main).is_file() {
        return Err(format!("{name} has no {root}/{main}"));
    }
    if !into.join("web").join("dist").join("index.html").is_file() {
        return Err(format!("{name} has no {root}/web/dist/index.html"));
    }
    Ok(())
}

/// Checks that the file at `path` has the size and the SHA-256 that the
/// manifest gives for it.
pub fn check_file(path: &Path, a: &Artifact) -> Result<(), String> {
    let mut f = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    let mut size = 0u64;
    loop {
        let n = f.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        size += n as u64;
        if size > a.size {
            return Err(format!(
                "the archive is larger than the {} bytes of the manifest",
                a.size
            ));
        }
        h.update(&buf[..n]);
    }
    if size != a.size {
        return Err(format!(
            "the archive has {size} bytes, the manifest says {}",
            a.size
        ));
    }
    let sha = hex(&h.finalize());
    if sha != a.sha256.to_ascii_lowercase() {
        return Err(format!(
            "the SHA-256 of the archive is {sha}, the manifest says {}",
            a.sha256
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_programs_and_the_web_app_come_out_of_an_archive() {
        let r = "ether-0.2.0-x86_64-unknown-linux-gnu";
        let p = &["ether"];
        assert_eq!(wanted(&format!("{r}/ether"), r, p), Some("ether".into()));
        assert_eq!(
            wanted(&format!("{r}\\web\\dist\\index.html"), r, p),
            Some(Path::new("web").join("dist").join("index.html"))
        );
        assert_eq!(wanted(&format!("{r}/README"), r, p), None);
        assert_eq!(wanted(&format!("{r}/../ether"), r, p), None);
        assert_eq!(wanted(&format!("{r}/web/../../x"), r, p), None);
        assert_eq!(wanted("other/ether", r, p), None);
        assert_eq!(wanted(&format!("{r}/sub/ether"), r, p), None);
        // The supervisor comes out only when asked for.
        assert_eq!(wanted(&format!("{r}/ether-supervisor"), r, p), None);
        assert_eq!(
            wanted(
                &format!("{r}/ether-supervisor"),
                r,
                &["ether", "ether-supervisor"]
            ),
            Some("ether-supervisor".into())
        );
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
            (format!("{root}/ether-supervisor.exe"), "supervisor"),
            (format!("{root}/web/dist/index.html"), "web"),
            (format!("{root}/../evil.txt"), "no"),
            ("evil.txt".to_string(), "no"),
        ] {
            z.start_file(name, opts).unwrap();
            z.write_all(data.as_bytes()).unwrap();
        }
        z.finish().unwrap();
        let into = tmp.path().join("staged");
        unpack(&zip_path, root, &into, &["ether.exe"]).unwrap();
        assert_eq!(
            std::fs::read_to_string(into.join("ether.exe")).unwrap(),
            "program"
        );
        assert_eq!(
            std::fs::read_to_string(into.join("web/dist/index.html")).unwrap(),
            "web"
        );
        assert!(!into.join("ether-supervisor.exe").exists());
        assert!(!tmp.path().join("evil.txt").exists());
        assert!(!into.join("evil.txt").exists());
        // An archive without the program is refused.
        assert!(unpack(&zip_path, root, &tmp.path().join("x"), &["ether"]).is_err());
    }

    #[test]
    fn a_file_is_checked_against_its_size_and_digest() {
        let tmp = tempfile::tempdir().unwrap();
        let p = tmp.path().join("a");
        std::fs::write(&p, b"abc").unwrap();
        let mut a = Artifact {
            target: "t".into(),
            url: "a".into(),
            sha256: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad".into(),
            size: 3,
        };
        check_file(&p, &a).unwrap();
        a.size = 2;
        assert!(check_file(&p, &a).unwrap_err().contains("larger"));
        a.size = 4;
        assert!(check_file(&p, &a).unwrap_err().contains("3 bytes"));
        a.size = 3;
        a.sha256 = "0".repeat(64);
        assert!(check_file(&p, &a).unwrap_err().contains("SHA-256"));
    }
}
