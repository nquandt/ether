//! The sandbox image of this program: its name, and how a node gets it.
//!
//! The tag is made of the image's content ([`tag`]), so a new version of
//! Ether never runs with the runner of an older one: the image of another
//! content has another name. CI pushes the same tag
//! (`sandbox/image-tag.mjs`), and a node pulls it into microsandbox or
//! Docker. A node with Docker builds the image if the registry does not have
//! it, such as for a version that is not released.
//!
//! A node that lacks the image starts and serves at once, gets the image in
//! the background, and takes no runs until it is there ([`fetch`]). That is
//! also the first start after a self-update that changed the image.

use std::path::Path;
use std::process::Stdio;
use std::sync::OnceLock;
use std::sync::atomic::Ordering::SeqCst;
use std::time::Duration;

use sha2::{Digest, Sha256};
use tokio::process::Command;
use tokio::sync::watch;

use crate::app::App;
use crate::harness::{ASK_EXTENSION, DOCKERFILE, PI_VERSION, RUNNER_FILES, SandboxKind};

/// Where CI pushes the image.
pub const REPOSITORY: &str = "ghcr.io/nquandt/ether-sandbox";

/// The wait after a try that failed: 30 s, doubled each time, 10 minutes at
/// most.
fn wait_after(tries: u32) -> Duration {
    Duration::from_secs((30u64 << tries.min(5)).min(600))
}

/// The files that the image is made of, by their path in the repository.
fn files() -> Vec<(&'static str, &'static str)> {
    let mut all = vec![
        ("sandbox/Dockerfile", DOCKERFILE),
        ("sandbox/ask.ts", ASK_EXTENSION),
    ];
    all.extend_from_slice(RUNNER_FILES);
    all.sort_unstable();
    all
}

/// The tag for these files: the Pi version and 12 digits of the SHA-256 of
/// each path and text. Line ends count as LF, as a checkout may have CRLF.
fn tag_of(files: &[(&str, &str)]) -> String {
    let mut h = Sha256::new();
    for (path, text) in files {
        h.update(path.as_bytes());
        h.update([0]);
        h.update(text.replace("\r\n", "\n").as_bytes());
        h.update([0]);
    }
    let hex: String = h.finalize()[..6]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    format!("pi-{PI_VERSION}-r{hex}")
}

/// The tag of this program's image.
pub fn tag() -> &'static str {
    static TAG: OnceLock<String> = OnceLock::new();
    TAG.get_or_init(|| tag_of(&files()))
}

/// The full name of this program's image, the same in every engine.
pub fn reference() -> &'static str {
    static NAME: OnceLock<String> = OnceLock::new();
    NAME.get_or_init(|| format!("{REPOSITORY}:{}", tag()))
}

async fn works(cmd: &mut Command) -> Result<bool, String> {
    let st = cmd.stdin(Stdio::null()).status().await;
    Ok(st.map_err(|e| e.to_string())?.success())
}

/// Gets the image for `kind`: pulled from the registry, or, if that fails,
/// built with Docker (and loaded into microsandbox).
pub async fn get(kind: SandboxKind, tmp: &Path, msb_home: Option<&Path>) -> Result<(), String> {
    let name = reference();
    match kind {
        SandboxKind::Host | SandboxKind::Aca => Ok(()),
        SandboxKind::Docker => {
            if works(Command::new("docker").args(["pull", name])).await? {
                return Ok(());
            }
            eprintln!("Could not pull {name}. Building the image with Docker...");
            crate::harness::build_image(tmp).await
        }
        SandboxKind::Microsandbox => {
            if works(crate::harness::msb_command(msb_home).args(["pull", name])).await? {
                return Ok(());
            }
            eprintln!("Could not pull {name}. Building the image with Docker...");
            crate::harness::load_image_into_msb(tmp, msb_home).await
        }
    }
}

/// Gets the image that this node lacks, then lets the node take runs. It
/// tries again after a failure, until the node stops.
pub async fn fetch(
    app: std::sync::Arc<App>,
    kind: SandboxKind,
    msb_home: Option<std::path::PathBuf>,
    mut stopped: watch::Receiver<bool>,
) {
    let tmp = app.data_dir.join("sandbox-build");
    let mut tries = 0;
    loop {
        let got = tokio::select! {
            r = get(kind, &tmp, msb_home.as_deref()) => r,
            _ = stopped.changed() => return,
        };
        match got {
            Ok(()) => {
                app.image_missing.store(false, SeqCst);
                app.wake_runs.notify_one();
                crate::log_line("the sandbox image is here: this node takes runs");
                return;
            }
            Err(e) => {
                let wait = wait_after(tries);
                tries += 1;
                crate::log_line(&format!(
                    "the sandbox image {} is missing ({e}). This node takes no runs. It tries again in {} s",
                    reference(),
                    wait.as_secs()
                ));
                tokio::select! {
                    _ = tokio::time::sleep(wait) => {}
                    _ = stopped.changed() => return,
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tag_follows_the_content_and_not_the_line_ends() {
        let a = tag_of(&[("a.ts", "one\ntwo\n"), ("b.ts", "")]);
        assert_eq!(a, tag_of(&[("a.ts", "one\r\ntwo\r\n"), ("b.ts", "")]));
        assert_ne!(a, tag_of(&[("a.ts", "one\ntwo"), ("b.ts", "")]));
        assert_ne!(a, tag_of(&[("a.ts", "one\n"), ("b.ts", "two\n")]));
        assert_ne!(a, tag_of(&[("c.ts", "one\ntwo\n"), ("b.ts", "")]));
        let hex = a.strip_prefix(&format!("pi-{PI_VERSION}-r")).unwrap();
        assert_eq!(hex.len(), 12);
        assert!(reference().ends_with(tag()));
    }

    #[test]
    fn a_failed_try_waits_longer_each_time_up_to_10_minutes() {
        let secs: Vec<u64> = (0..7).map(|t| wait_after(t).as_secs()).collect();
        assert_eq!(secs, [30, 60, 120, 240, 480, 600, 600]);
    }
}
