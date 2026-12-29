//! The log of the node.

static LOG_FILE: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();

/// Sends the timing lines of a start, a stop and an update also to `path`:
/// the Windows service has no console, so its lines go to `ether.log`.
pub fn log_to_file(path: std::path::PathBuf) {
    let _ = LOG_FILE.set(path);
}

/// A line for the log: to stderr, and to the log file if one is set.
pub fn log_line(line: &str) {
    eprintln!("{line}");
    if let Some(path) = LOG_FILE.get() {
        use std::io::Write;
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
        {
            let _ = writeln!(f, "ether service: {line}");
        }
    }
}
