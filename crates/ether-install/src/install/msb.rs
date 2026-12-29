//! The pinned microsandbox release for a system-scope install.
//!
//! The hashes are the SHA-256 lines of `checksums.sha256` in the official
//! release v0.8.7 (<https://github.com/superradcompany/microsandbox/releases/tag/v0.8.7>).
//! The installer downloads the bundle for this computer, checks it against
//! the pinned hash (not against a checksums file it downloads), unpacks it
//! with `tar` and puts the files where microsandbox's own installer does:
//! `bin/msb` and `lib/libkrunfw*` in the microsandbox home.

use std::path::Path;

use ether_os::Os;

/// The microsandbox release that Ether installs.
pub const VERSION: &str = "0.8.7";

/// `(bundle, SHA-256)` of the release, from its `checksums.sha256`.
const BUNDLES: &[(&str, &str)] = &[
    (
        "microsandbox-darwin-aarch64.tar.gz",
        "1956b5435c507b37953a03042d4ef9b82a9874a7016432a893552cd927f8a37f",
    ),
    (
        "microsandbox-linux-aarch64.tar.gz",
        "32df073f60645ba4be28b10beac30b47b6ea2d1511d42064efc9a49cdf7ead6d",
    ),
    (
        "microsandbox-linux-x86_64.tar.gz",
        "7a7b6914f58bc0806585b128ce99b26088b2572a42be87531ef4424281b42572",
    ),
    (
        "microsandbox-windows-aarch64.tar.gz",
        "27e16fb0a6f434d9bd0276e36664c506d5d783709b307105caafd75a065dd4ed",
    ),
    (
        "microsandbox-windows-x86_64.tar.gz",
        "a8504e2559896920c86908d69eb03c5ebb853cd7ea66cee9dbbec083b595752e",
    ),
];

/// The URL and the SHA-256 of the bundle for an OS and a CPU, if the
/// release has one (macOS runs on Apple silicon only).
pub fn pinned(os: Os, arch: &str) -> Option<(String, String)> {
    let os = match os {
        Os::Windows => "windows",
        Os::Macos => "darwin",
        Os::Linux => "linux",
    };
    let arch = match arch {
        "x86_64" | "amd64" => "x86_64",
        "aarch64" | "arm64" => "aarch64",
        _ => return None,
    };
    let name = format!("microsandbox-{os}-{arch}.tar.gz");
    let (_, sha) = BUNDLES.iter().find(|(n, _)| *n == name)?;
    Some((
        format!(
            "https://github.com/superradcompany/microsandbox/releases/download/v{VERSION}/{name}"
        ),
        sha.to_string(),
    ))
}

/// The files of an unpacked bundle (or of the `bin` and `lib` of a
/// microsandbox home) and where they go in the microsandbox home, relative
/// to it. On Linux and macOS the library also gets its short names as
/// links, as microsandbox's installer makes them: `(link, target)`.
#[derive(Debug, PartialEq, Eq)]
pub struct BundleFiles {
    pub copy: Vec<(String, String)>,
    pub links: Vec<(String, String)>,
}

/// Which files of a bundle go where. `names` are the file names in the
/// unpacked bundle.
pub fn bundle_files(os: Os, names: &[String]) -> Result<BundleFiles, String> {
    let msb = os.msb_exe();
    if !names.iter().any(|n| n == msb) {
        return Err(format!("the bundle has no {msb}"));
    }
    let mut copy = vec![(msb.to_string(), format!("bin/{msb}"))];
    let mut links = vec![];
    match os {
        Os::Windows => {
            if !names.iter().any(|n| n == "libkrunfw.dll") {
                return Err("the bundle has no libkrunfw.dll".into());
            }
            copy.push(("libkrunfw.dll".into(), "lib/libkrunfw.dll".into()));
        }
        Os::Linux => {
            // libkrunfw.so.<major>.<minor>.<patch>
            let lib = names
                .iter()
                .find(|n| {
                    n.strip_prefix("libkrunfw.so.")
                        .is_some_and(|v| v.split('.').count() == 3)
                })
                .ok_or("the bundle has no versioned libkrunfw.so")?;
            let abi = lib["libkrunfw.so.".len()..]
                .split('.')
                .next()
                .unwrap_or_default();
            copy.push((lib.clone(), format!("lib/{lib}")));
            links.push((format!("lib/libkrunfw.so.{abi}"), lib.clone()));
            links.push(("lib/libkrunfw.so".into(), format!("libkrunfw.so.{abi}")));
        }
        Os::Macos => {
            // libkrunfw.<abi>.dylib
            let lib = names
                .iter()
                .find(|n| {
                    n.starts_with("libkrunfw.") && n.ends_with(".dylib") && *n != "libkrunfw.dylib"
                })
                .ok_or("the bundle has no versioned libkrunfw dylib")?;
            copy.push((lib.clone(), format!("lib/{lib}")));
            links.push(("lib/libkrunfw.dylib".into(), lib.clone()));
        }
    }
    Ok(BundleFiles { copy, links })
}

/// The SHA-256 of a file, as lowercase hex.
pub fn sha256_file(path: &Path) -> std::io::Result<String> {
    use sha2::{Digest, Sha256};
    use std::io::Read;
    let mut f = std::fs::File::open(path)?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 16];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(n: &[&str]) -> Vec<String> {
        n.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn every_supported_computer_has_a_pinned_bundle() {
        let (url, sha) = pinned(Os::Windows, "x86_64").unwrap();
        assert_eq!(
            url,
            "https://github.com/superradcompany/microsandbox/releases/download/v0.8.7/microsandbox-windows-x86_64.tar.gz"
        );
        assert_eq!(
            sha,
            "a8504e2559896920c86908d69eb03c5ebb853cd7ea66cee9dbbec083b595752e"
        );
        assert!(pinned(Os::Linux, "x86_64").is_some());
        assert!(pinned(Os::Linux, "aarch64").is_some());
        assert!(pinned(Os::Macos, "aarch64").is_some());
        assert!(pinned(Os::Windows, "aarch64").is_some());
        // microsandbox does not run on Intel Macs.
        assert!(pinned(Os::Macos, "x86_64").is_none());
        for (_, sha) in BUNDLES {
            assert_eq!(sha.len(), 64);
            assert!(sha.chars().all(|c| c.is_ascii_hexdigit()));
        }
    }

    #[test]
    fn the_bundle_files_go_where_microsandbox_puts_them() {
        let w = bundle_files(Os::Windows, &names(&["msb.exe", "libkrunfw.dll"])).unwrap();
        assert_eq!(
            w.copy,
            vec![
                ("msb.exe".into(), "bin/msb.exe".into()),
                ("libkrunfw.dll".into(), "lib/libkrunfw.dll".into())
            ]
        );
        assert!(w.links.is_empty());

        let l = bundle_files(Os::Linux, &names(&["msb", "libkrunfw.so.5.6.1"])).unwrap();
        assert_eq!(
            l.copy[1],
            ("libkrunfw.so.5.6.1".into(), "lib/libkrunfw.so.5.6.1".into())
        );
        assert_eq!(
            l.links,
            vec![
                ("lib/libkrunfw.so.5".into(), "libkrunfw.so.5.6.1".into()),
                ("lib/libkrunfw.so".into(), "libkrunfw.so.5".into())
            ]
        );

        let m = bundle_files(Os::Macos, &names(&["msb", "libkrunfw.5.dylib"])).unwrap();
        assert_eq!(
            m.links,
            vec![("lib/libkrunfw.dylib".into(), "libkrunfw.5.dylib".into())]
        );

        assert!(bundle_files(Os::Linux, &names(&["libkrunfw.so.5.6.1"])).is_err());
        assert!(bundle_files(Os::Windows, &names(&["msb.exe"])).is_err());
    }

    #[test]
    fn the_hash_of_a_file_is_its_sha256() {
        let tmp = tempfile::TempDir::new().unwrap();
        let f = tmp.path().join("x");
        std::fs::write(&f, "abc").unwrap();
        assert_eq!(
            sha256_file(&f).unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }
}
