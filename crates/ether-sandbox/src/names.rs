//! Names and rules that a driver shares with the node.

use std::time::Duration;

/// The sandbox's egress key on a request that the ACA egress proxy rewrote
/// to the gateway's host name (the platform sets it; the sandbox never has it).
pub const KEY_HEADER: &str = "x-ether-egress";

/// The ruled host of such a request.
pub const HOST_HEADER: &str = "x-ether-host";

/// The deployment secret that seals secret files: 32 random bytes, base64.
pub const ENV_KEY: &str = "ETHER_CHECKPOINT_KEY";

/// A path of the node that joins a sandbox and its services VM.
pub fn is_own(path: &str) -> bool {
    path == "/docker" || path == "/services" || path.starts_with("/services/")
}

/// When the group itself deletes a suspended sandbox: an hour after the node
/// would. None: nothing is kept suspended.
pub fn delete_after(keep_ms: u64) -> Option<Duration> {
    (keep_ms > 0).then(|| Duration::from_millis(keep_ms) + Duration::from_secs(3600))
}
