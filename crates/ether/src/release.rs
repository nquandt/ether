//! Releases: the signed release manifest, its keys, and the archive names
//! live in the shared crate `ether-release` (the supervisor uses it too);
//! this module adds what only the CLI needs.

use std::path::Path;

pub use ether_release::*;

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
