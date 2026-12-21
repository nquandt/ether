//! Writes a release archive: a zip for a Windows target, else a tar.gz,
//! with the files under the archive's top folder. Used by tests and by
//! tools that build a release folder; the release workflow packs the same
//! layout.

use std::io::Write;
use std::path::{Path, PathBuf};

use crate::{archive_name, archive_root};

/// Writes `ether-<version>-<target>.<ext>` into `dir` with these files
/// (path below the top folder, contents). Returns its path.
pub fn archive(
    dir: &Path,
    version: &str,
    target: &str,
    files: &[(&str, &[u8])],
) -> std::io::Result<PathBuf> {
    let root = archive_root(version, target);
    let path = dir.join(archive_name(version, target));
    let file = std::fs::File::create(&path)?;
    if target.contains("windows") {
        let mut z = zip::ZipWriter::new(file);
        let opts = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated)
            .unix_permissions(0o755);
        for (name, data) in files {
            z.start_file(format!("{root}/{name}"), opts)
                .map_err(std::io::Error::other)?;
            z.write_all(data)?;
        }
        z.finish().map_err(std::io::Error::other)?;
    } else {
        let gz = flate2::write::GzEncoder::new(file, flate2::Compression::fast());
        let mut t = tar::Builder::new(gz);
        for (name, data) in files {
            let mut h = tar::Header::new_gnu();
            h.set_size(data.len() as u64);
            h.set_mode(0o755);
            h.set_cksum();
            t.append_data(&mut h, format!("{root}/{name}"), *data)?;
        }
        t.into_inner()?.finish()?;
    }
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_packed_archive_unpacks_on_every_target_kind() {
        for target in ["x86_64-pc-windows-msvc", "x86_64-unknown-linux-gnu"] {
            let t = tempfile::tempdir().unwrap();
            let a = archive(
                t.path(),
                "0.2.0",
                target,
                &[("ether", b"p"), ("web/dist/index.html", b"w")],
            )
            .unwrap();
            let into = t.path().join("out");
            crate::unpack::unpack(&a, &archive_root("0.2.0", target), &into, &["ether"]).unwrap();
            assert_eq!(std::fs::read(into.join("ether")).unwrap(), b"p");
        }
    }
}
