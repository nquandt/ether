//! Putting a staged version in place, and the node's self-protection when
//! the new version does not start.
//!
//! The program folder holds `ether` (`ether.exe` on Windows) and `web/`.
//! An update:
//!
//! 1. renames the running program to `ether.old` (`ether.old.exe`): Windows
//!    allows renaming a running executable, and on Unix a rename leaves the
//!    running file as it is;
//! 2. renames `web/` to `web.old/`;
//! 3. moves the staged program and `web/` in place;
//! 4. writes `pending-update.json` (from, to, attempts);
//! 5. the process exits and the service manager starts the new program.
//!
//! At each start with a marker for its own version, the program counts an
//! attempt. When it serves (HTTP and the store), it deletes the marker and
//! the old files. If it is started more than [`MAX_ATTEMPTS`] times without
//! getting there, it puts the old program and web app back, writes
//! `update-failed.json`, and exits so the service manager starts the old
//! version. This protects one node; it is not a rollback of a release.

use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};

pub const MARKER: &str = "pending-update.json";
pub const FAILED: &str = "update-failed.json";
/// Starts of a new version that may fail before it is put back.
pub const MAX_ATTEMPTS: u32 = 2;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pending {
    pub from: String,
    pub to: String,
    pub attempts: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Failed {
    /// The version that did not start.
    pub version: String,
    /// The version that was put back.
    pub back_to: String,
}

/// The supervisor next to a program: `ether-supervisor.exe` for
/// `ether.exe`, `ether-supervisor` for `ether`.
pub fn supervisor_exe(exe: &str) -> String {
    match exe.strip_suffix(".exe") {
        Some(stem) => format!("{stem}-supervisor.exe"),
        None => format!("{exe}-supervisor"),
    }
}

/// `ether.old.exe` for `ether.exe`, `ether.old` for `ether`.
pub fn with_suffix(exe: &str, suffix: &str) -> String {
    match exe.strip_suffix(".exe") {
        Some(stem) => format!("{stem}.{suffix}.exe"),
        None => format!("{exe}.{suffix}"),
    }
}

fn remove_any(p: &Path) -> io::Result<()> {
    match std::fs::symlink_metadata(p) {
        Ok(m) if m.is_dir() => std::fs::remove_dir_all(p),
        Ok(_) => std::fs::remove_file(p),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

fn rename_if(from: &Path, to: &Path) -> io::Result<bool> {
    if std::fs::symlink_metadata(from).is_err() {
        return Ok(false);
    }
    std::fs::rename(from, to)?;
    Ok(true)
}

fn write_json<T: Serialize>(p: &Path, v: &T) -> io::Result<()> {
    let tmp = p.with_extension("tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(v)?)?;
    std::fs::rename(&tmp, p)
}

fn read_json<T: for<'a> Deserialize<'a>>(p: &Path) -> io::Result<Option<T>> {
    match std::fs::read(p) {
        Ok(b) => Ok(serde_json::from_slice(&b).ok()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// Puts the staged version in place and writes the marker. On an error the
/// program folder is as it was.
pub fn apply(program: &Path, staged: &Path, exe: &str, from: &str, to: &str) -> io::Result<()> {
    match std::fs::symlink_metadata(program.join(MARKER)) {
        Ok(_) => {
            return Err(io::Error::other(
                "an update is already in flight (pending-update.json)",
            ));
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    let cur = program.join(exe);
    let old = program.join(with_suffix(exe, "old"));
    let web = program.join("web");
    let web_old = program.join("web.old");
    let new_exe = staged.join(exe);
    let new_web = staged.join("web");
    if !new_exe.is_file() {
        return Err(io::Error::other(format!(
            "{} is missing",
            new_exe.display()
        )));
    }
    remove_any(&old)?;
    remove_any(&web_old)?;
    let had_exe = rename_if(&cur, &old)?;
    let undo = |had_web: bool| {
        if had_web {
            let _ = remove_any(&web);
            let _ = std::fs::rename(&web_old, &web);
        }
        let _ = remove_any(&cur);
        if had_exe {
            let _ = std::fs::rename(&old, &cur);
        }
    };
    let had_web = match rename_if(&web, &web_old) {
        Ok(h) => h,
        Err(e) => {
            undo(false);
            return Err(e);
        }
    };
    if let Err(e) = std::fs::rename(&new_exe, &cur) {
        undo(had_web);
        return Err(e);
    }
    if new_web.exists()
        && let Err(e) = std::fs::rename(&new_web, &web)
    {
        undo(had_web);
        return Err(e);
    }
    // The supervisor of the release, if it has one: it is not run in this
    // layout, but an admin moves the install to the supervisor layout from
    // the program folder (`ether install` again).
    let sup = supervisor_exe(exe);
    let new_sup = staged.join(&sup);
    if new_sup.is_file() {
        let _ = remove_any(&program.join(&sup));
        if let Err(e) = std::fs::rename(&new_sup, program.join(&sup)) {
            undo(had_web);
            return Err(e);
        }
    }
    let marker = Pending {
        from: from.into(),
        to: to.into(),
        attempts: 0,
    };
    if let Err(e) = write_json(&program.join(MARKER), &marker) {
        undo(had_web);
        return Err(e);
    }
    Ok(())
}

/// What the start of the program should do.
#[derive(Debug, PartialEq, Eq)]
pub enum Start {
    /// No update in flight, or this start is one more attempt of it.
    Go,
    /// The new version failed to start too often: the old program is back
    /// in place. Exit so the service manager starts it.
    RolledBack(Failed),
}

/// Runs at each start, before the node starts.
pub fn on_start(program: &Path, version: &str, exe: &str) -> io::Result<Start> {
    let path = program.join(MARKER);
    let Some(mut p) = read_json::<Pending>(&path)? else {
        // No marker, or one that cannot be read: that one would block each
        // later update.
        remove_any(&path)?;
        return Ok(Start::Go);
    };
    if p.to != version {
        // An older program runs (put back by hand, or the swap did not
        // finish): the marker is stale.
        remove_any(&path)?;
        return Ok(Start::Go);
    }
    p.attempts += 1;
    if p.attempts <= MAX_ATTEMPTS {
        write_json(&path, &p)?;
        return Ok(Start::Go);
    }
    rollback(program, exe)?;
    let f = Failed {
        version: p.to.clone(),
        back_to: p.from.clone(),
    };
    write_json(&program.join(FAILED), &f)?;
    remove_any(&path)?;
    Ok(Start::RolledBack(f))
}

/// Puts `ether.old` and `web.old` back. The failed files are kept as
/// `ether.failed` and `web.failed` until the next good start.
fn rollback(program: &Path, exe: &str) -> io::Result<()> {
    let cur = program.join(exe);
    let old = program.join(with_suffix(exe, "old"));
    let failed = program.join(with_suffix(exe, "failed"));
    if !old.is_file() {
        return Err(io::Error::other(format!(
            "{} is missing: the earlier version cannot be put back",
            old.display()
        )));
    }
    remove_any(&failed)?;
    rename_if(&cur, &failed)?;
    std::fs::rename(&old, &cur)?;
    let web = program.join("web");
    let web_old = program.join("web.old");
    if web_old.exists() {
        let web_failed = program.join("web.failed");
        remove_any(&web_failed)?;
        rename_if(&web, &web_failed)?;
        std::fs::rename(&web_old, &web)?;
    }
    Ok(())
}

/// Runs when the node serves. Deletes the marker and the old and failed
/// files; returns the finished update, if any.
pub fn on_healthy(program: &Path, version: &str, exe: &str) -> io::Result<Option<Pending>> {
    let path = program.join(MARKER);
    let done = read_json::<Pending>(&path)?.filter(|p| p.to == version);
    if done.is_some() {
        remove_any(&path)?;
        remove_any(&program.join(with_suffix(exe, "old")))?;
        remove_any(&program.join("web.old"))?;
        remove_any(&program.join(FAILED))?;
        remove_any(&super::stage::staged_root(program).join(version))?;
    }
    // After a put-back, the old program serves: the failed files can go.
    let _ = remove_any(&program.join(with_suffix(exe, "failed")));
    let _ = remove_any(&program.join("web.failed"));
    Ok(done)
}

/// The version that did not start on this node, if any.
pub fn failed(program: &Path) -> io::Result<Option<Failed>> {
    read_json(&program.join(FAILED))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    const EXE: &str = "ether.exe";

    fn read(p: &Path) -> String {
        std::fs::read_to_string(p).unwrap()
    }

    /// A program folder with version 1 and a staged version 2.
    fn setup() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let program = tmp.path().join("program");
        std::fs::create_dir_all(program.join("web/dist")).unwrap();
        std::fs::write(program.join(EXE), "v1").unwrap();
        std::fs::write(program.join("web/dist/index.html"), "web1").unwrap();
        let staged = program.join("staged/2.0.0");
        std::fs::create_dir_all(staged.join("web/dist")).unwrap();
        std::fs::write(staged.join(EXE), "v2").unwrap();
        std::fs::write(staged.join("web/dist/index.html"), "web2").unwrap();
        (tmp, program, staged)
    }

    fn snapshot(root: &Path) -> std::collections::BTreeMap<PathBuf, Vec<u8>> {
        fn visit(
            root: &Path,
            dir: &Path,
            files: &mut std::collections::BTreeMap<PathBuf, Vec<u8>>,
        ) {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    visit(root, &path, files);
                } else {
                    files.insert(
                        path.strip_prefix(root).unwrap().into(),
                        std::fs::read(path).unwrap(),
                    );
                }
            }
        }
        let mut files = std::collections::BTreeMap::new();
        visit(root, root, &mut files);
        files
    }

    #[test]
    fn suffixes_keep_the_exe_extension() {
        assert_eq!(with_suffix("ether.exe", "old"), "ether.old.exe");
        assert_eq!(with_suffix("ether", "old"), "ether.old");
        assert_eq!(supervisor_exe("ether.exe"), "ether-supervisor.exe");
        assert_eq!(supervisor_exe("ether"), "ether-supervisor");
    }

    #[test]
    fn the_supervisor_of_a_release_goes_in_place_with_the_program() {
        let (_t, program, staged) = setup();
        std::fs::write(staged.join("ether-supervisor.exe"), "sup2").unwrap();
        apply(&program, &staged, EXE, "1.0.0", "2.0.0").unwrap();
        assert_eq!(read(&program.join("ether-supervisor.exe")), "sup2");
    }

    #[test]
    fn an_update_that_starts_cleans_up() {
        let (_t, program, staged) = setup();
        apply(&program, &staged, EXE, "1.0.0", "2.0.0").unwrap();
        assert_eq!(read(&program.join(EXE)), "v2");
        assert_eq!(read(&program.join("ether.old.exe")), "v1");
        assert_eq!(read(&program.join("web/dist/index.html")), "web2");
        assert_eq!(read(&program.join("web.old/dist/index.html")), "web1");
        let m: Pending = serde_json::from_str(&read(&program.join(MARKER))).unwrap();
        assert_eq!(m.attempts, 0);

        // The new version starts, and serves.
        assert_eq!(on_start(&program, "2.0.0", EXE).unwrap(), Start::Go);
        let done = on_healthy(&program, "2.0.0", EXE).unwrap().unwrap();
        assert_eq!((done.from.as_str(), done.to.as_str()), ("1.0.0", "2.0.0"));
        assert!(!program.join(MARKER).exists());
        assert!(!program.join("ether.old.exe").exists());
        assert!(!program.join("web.old").exists());
        assert!(!staged.exists());
        // Nothing more to do at the next start.
        assert_eq!(on_start(&program, "2.0.0", EXE).unwrap(), Start::Go);
        assert_eq!(on_healthy(&program, "2.0.0", EXE).unwrap(), None);
    }

    #[test]
    fn a_new_version_that_does_not_start_is_put_back_after_two_attempts() {
        let (_t, program, staged) = setup();
        apply(&program, &staged, EXE, "1.0.0", "2.0.0").unwrap();
        // Two starts that crash before they serve.
        assert_eq!(on_start(&program, "2.0.0", EXE).unwrap(), Start::Go);
        assert_eq!(on_start(&program, "2.0.0", EXE).unwrap(), Start::Go);
        let m: Pending = serde_json::from_str(&read(&program.join(MARKER))).unwrap();
        assert_eq!(m.attempts, 2);
        // The third start puts version 1 back.
        let f = Failed {
            version: "2.0.0".into(),
            back_to: "1.0.0".into(),
        };
        assert_eq!(
            on_start(&program, "2.0.0", EXE).unwrap(),
            Start::RolledBack(f.clone())
        );
        assert_eq!(read(&program.join(EXE)), "v1");
        assert_eq!(read(&program.join("web/dist/index.html")), "web1");
        assert_eq!(read(&program.join("ether.failed.exe")), "v2");
        assert!(!program.join(MARKER).exists());
        assert_eq!(failed(&program).unwrap(), Some(f.clone()));

        // Version 1 starts: no marker for it; it serves and clears the
        // failed files, and remembers the failed version.
        assert_eq!(on_start(&program, "1.0.0", EXE).unwrap(), Start::Go);
        assert_eq!(on_healthy(&program, "1.0.0", EXE).unwrap(), None);
        assert!(!program.join("ether.failed.exe").exists());
        assert!(!program.join("web.failed").exists());
        assert_eq!(failed(&program).unwrap(), Some(f));
    }

    #[test]
    fn a_stale_marker_of_another_version_goes() {
        let (_t, program, staged) = setup();
        apply(&program, &staged, EXE, "1.0.0", "2.0.0").unwrap();
        // Someone put version 1 back by hand.
        assert_eq!(on_start(&program, "1.0.0", EXE).unwrap(), Start::Go);
        assert!(!program.join(MARKER).exists());
    }

    #[test]
    fn applying_while_an_update_is_in_flight_preserves_every_file() {
        let (_t, program, staged) = setup();
        apply(&program, &staged, EXE, "1.0.0", "2.0.0").unwrap();
        let before = snapshot(&program);

        let error = apply(&program, &staged, EXE, "2.0.0", "3.0.0").unwrap_err();

        assert!(error.to_string().contains("update is already in flight"));
        assert_eq!(snapshot(&program), before);
        assert_eq!(read(&program.join("ether.old.exe")), "v1");
        assert_eq!(read(&program.join(EXE)), "v2");
    }

    #[test]
    fn a_finished_update_allows_the_next_update() {
        let (_t, program, staged) = setup();
        apply(&program, &staged, EXE, "1.0.0", "2.0.0").unwrap();
        assert_eq!(on_start(&program, "2.0.0", EXE).unwrap(), Start::Go);
        on_healthy(&program, "2.0.0", EXE).unwrap();

        let next = program.join("staged/3.0.0");
        std::fs::create_dir_all(next.join("web/dist")).unwrap();
        std::fs::write(next.join(EXE), "v3").unwrap();
        std::fs::write(next.join("web/dist/index.html"), "web3").unwrap();
        apply(&program, &next, EXE, "2.0.0", "3.0.0").unwrap();
        assert_eq!(read(&program.join("ether.old.exe")), "v2");
    }

    #[test]
    fn a_rolled_back_update_allows_the_next_update() {
        let (_t, program, staged) = setup();
        apply(&program, &staged, EXE, "1.0.0", "2.0.0").unwrap();
        on_start(&program, "2.0.0", EXE).unwrap();
        on_start(&program, "2.0.0", EXE).unwrap();
        assert!(matches!(
            on_start(&program, "2.0.0", EXE).unwrap(),
            Start::RolledBack(_)
        ));

        let next = program.join("staged/3.0.0");
        std::fs::create_dir_all(next.join("web/dist")).unwrap();
        std::fs::write(next.join(EXE), "v3").unwrap();
        std::fs::write(next.join("web/dist/index.html"), "web3").unwrap();
        apply(&program, &next, EXE, "1.0.0", "3.0.0").unwrap();
        assert_eq!(read(&program.join("ether.old.exe")), "v1");
    }

    #[test]
    fn clearing_a_stale_marker_allows_the_next_update() {
        let (_t, program, staged) = setup();
        write_json(
            &program.join(MARKER),
            &Pending {
                from: "0.9.0".into(),
                to: "0.9.1".into(),
                attempts: 1,
            },
        )
        .unwrap();
        assert_eq!(on_start(&program, "1.0.0", EXE).unwrap(), Start::Go);
        assert!(!program.join(MARKER).exists());

        apply(&program, &staged, EXE, "1.0.0", "2.0.0").unwrap();
        assert_eq!(read(&program.join("ether.old.exe")), "v1");
    }

    #[test]
    fn a_damaged_marker_does_not_block_the_next_update() {
        let (_t, program, staged) = setup();
        std::fs::write(program.join(MARKER), "").unwrap();
        assert_eq!(on_start(&program, "1.0.0", EXE).unwrap(), Start::Go);

        apply(&program, &staged, EXE, "1.0.0", "2.0.0").unwrap();
        assert_eq!(read(&program.join("ether.old.exe")), "v1");
    }

    #[test]
    fn a_staged_folder_without_a_program_changes_nothing() {
        let (_t, program, staged) = setup();
        std::fs::remove_file(staged.join(EXE)).unwrap();
        assert!(apply(&program, &staged, EXE, "1.0.0", "2.0.0").is_err());
        assert_eq!(read(&program.join(EXE)), "v1");
        assert_eq!(read(&program.join("web/dist/index.html")), "web1");
        assert!(!program.join(MARKER).exists());
    }
}
