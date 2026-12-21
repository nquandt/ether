//! The supervisor's log and the app's log, rotated at 10 MB with 5 kept.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// Rotate a log at this size.
pub const MAX_SIZE: u64 = 10 * 1024 * 1024;
/// Keep this many old logs (`<name>.1` is the newest).
pub const KEEP: usize = 5;

/// Moves `log` to `log.1` (and `.1` to `.2`, ...; the oldest goes) if it is
/// at least `max` bytes.
pub fn rotate(log: &Path, max: u64, keep: usize) -> std::io::Result<()> {
    let size = match std::fs::metadata(log) {
        Ok(m) => m.len(),
        Err(_) => return Ok(()),
    };
    if size < max {
        return Ok(());
    }
    let nth = |n: usize| PathBuf::from(format!("{}.{n}", log.display()));
    let _ = std::fs::remove_file(nth(keep));
    for n in (1..keep).rev() {
        if nth(n).exists() {
            std::fs::rename(nth(n), nth(n + 1))?;
        }
    }
    std::fs::rename(log, nth(1))
}

/// Opens a log for appending, rotated first.
pub fn open(log: &Path) -> std::io::Result<File> {
    if let Some(p) = log.parent() {
        std::fs::create_dir_all(p)?;
    }
    rotate(log, MAX_SIZE, KEEP)?;
    OpenOptions::new().create(true).append(true).open(log)
}

/// The supervisor's own log: each line goes to the file (rotated as it
/// grows) and to standard output.
pub struct Log {
    path: Option<PathBuf>,
    file: Mutex<Option<File>>,
}

impl Log {
    pub fn new(path: Option<PathBuf>) -> Log {
        let file = path.as_deref().and_then(|p| open(p).ok());
        Log {
            path,
            file: Mutex::new(file),
        }
    }

    pub fn line(&self, msg: impl AsRef<str>) {
        let msg = msg.as_ref();
        let mut out = std::io::stdout().lock();
        let _ = writeln!(out, "{msg}");
        let _ = out.flush();
        let Some(path) = &self.path else { return };
        let mut f = self.file.lock().unwrap_or_else(|e| e.into_inner());
        if f.as_ref()
            .and_then(|f| f.metadata().ok())
            .is_some_and(|m| m.len() >= MAX_SIZE)
        {
            *f = open(path).ok();
        }
        if let Some(f) = f.as_mut() {
            let _ = writeln!(f, "{} {msg}", unix_time());
        }
    }
}

fn unix_time() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_full_log_moves_down_and_the_oldest_goes() {
        let t = tempfile::tempdir().unwrap();
        let log = t.path().join("s.log");
        for n in 1..=3 {
            std::fs::write(&log, format!("{n}{n}{n}")).unwrap();
            rotate(&log, 3, 2).unwrap();
        }
        assert!(!log.exists());
        assert_eq!(
            std::fs::read_to_string(t.path().join("s.log.1")).unwrap(),
            "333"
        );
        assert_eq!(
            std::fs::read_to_string(t.path().join("s.log.2")).unwrap(),
            "222"
        );
        assert!(!t.path().join("s.log.3").exists());
        // A small log stays.
        std::fs::write(&log, "x").unwrap();
        rotate(&log, 3, 2).unwrap();
        assert!(log.exists());
    }
}
