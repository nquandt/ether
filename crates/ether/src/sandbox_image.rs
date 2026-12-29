//! How a node gets the sandbox image that it lacks, while it serves. The
//! image and its name: [`ether_sandbox::sandbox_image`].

use std::sync::atomic::Ordering::SeqCst;
use std::time::Duration;

use ether_sandbox::sandbox_image::*;
use tokio::sync::watch;

use crate::app::App;
use ether_sandbox::harness::SandboxKind;

/// The wait after a try that failed: 30 s, doubled each time, 10 minutes at
/// most.
fn wait_after(tries: u32) -> Duration {
    Duration::from_secs((30u64 << tries.min(5)).min(600))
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
                ether_data::log::log_line("the sandbox image is here: this node takes runs");
                return;
            }
            Err(e) => {
                let wait = wait_after(tries);
                tries += 1;
                ether_data::log::log_line(&format!(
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
    fn a_failed_try_waits_longer_each_time_up_to_10_minutes() {
        let secs: Vec<u64> = (0..7).map(|t| wait_after(t).as_secs()).collect();
        assert_eq!(secs, [30, 60, 120, 240, 480, 600, 600]);
    }
}
