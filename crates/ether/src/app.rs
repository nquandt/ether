//! The app state that the HTTP API and the runner share, and small helpers.

use ether_core::facts::Core;
use ether_data::util::{new_code, now_ms, sha256_hex};
use std::path::PathBuf;
use std::sync::Arc;

use ether_core::spaces::{Res, SpaceError};
use ether_data::model::DEPLOYMENT;
use ether_data::types::*;

pub struct App {
    /// The facts of this node and its spaces; the features take this part.
    pub core: Arc<Core>,
    /// Who may ask: the check of each request (see [`ether_http::Me`]).
    pub gate: Arc<ether_http::Gate>,
    /// See [`ether_config::config::NodeConfig::audit_days`].
    pub audit_days: u32,
    /// Sandbox slots on this node.
    pub slots: usize,
    /// The sandbox image is not on this computer yet: no runs until it is
    /// (see [`crate::sandbox_image`]).
    pub image_missing: std::sync::atomic::AtomicBool,
    /// The runs that run on this node now.
    pub running: Arc<std::sync::atomic::AtomicUsize>,
    /// The folder of the built web client, if any.
    pub web_dir: Option<PathBuf>,
    /// Who acts on a Git host or a cloud, and with which credential.
    pub credentials: Arc<ether_identity::Credentials>,
    /// The ways to connect a Git host.
    pub connections: Arc<ether_connections::Connections>,
    /// The models: their routes, GitHub Copilot and Azure OpenAI.
    pub models: Arc<ether_models::Models>,
    /// The model services that limit their calls now.
    pub throttle: crate::throttle::Throttle,
    /// The limits of the model calls of one run.
    pub gateway_limits: ether_config::config::GatewayLimits,
    /// Self-update of this node.
    pub updater: ether_install::update::Updater,
    /// The release that this node gives to computers (see [`crate::get`]).
    pub shelf: crate::get::Shelf,
    /// Where the store is, and a move of it.
    pub storage: crate::storage::Ctl,
    /// The certificates of the nodes (see [`crate::certs`]).
    pub certs: crate::certs::Ctl,
    /// The outbox drain of this node (see [`crate::outbox`]).
    pub outbox: crate::outbox::Ctl,
    /// The credentials that a service refused. It also wakes the look for
    /// problems that a person must correct (see [`crate::problems`]).
    pub problems: Arc<ether_identity::refusals::Refusals>,
    /// One look for problems at a time.
    pub problems_look: tokio::sync::Mutex<()>,
    /// The private package feeds (see [`ether_feeds`]).
    pub private_feeds: Arc<ether_feeds::PrivateFeeds>,
    /// Voice to text (see [`ether_dictation`]).
    pub dictations: Arc<ether_dictation::Dictations>,
    /// The local sessions, and the computers where one can start.
    pub local_sessions: Arc<ether_local_sessions::LocalSessions>,
    /// Wakes the PR loop at once, for example after a PR event.
    pub wake_prs: tokio::sync::Notify,
    /// The sandbox capacities of this node and the others, for dispatch.
    pub board: crate::dispatch::Board,
    /// Enterprise sign-in with Microsoft Entra ID, if the deployment sets it:
    /// then claim codes and invites are off.
    pub entra: Option<Arc<ether_sign_in::entra_sign_in::Entra>>,
    /// The keys that seal the secret files of checkpoints.
    pub checkpoint_keys: Arc<crate::checkpoint_key::Keys>,
    /// What this node does: control (web app, API), gateway (runs and the
    /// sandbox routes), or both.
    pub roles: ether_config::config::Roles,
    /// Wakes the run placement at once, for example when a runner of a
    /// sandbox that outlived its gateway connects here.
    pub wake_runs: tokio::sync::Notify,
    /// Whether the traffic is here, for a new copy of a container.
    pub traffic: crate::handover::Traffic,
    /// The node's sandbox group is shared (every gateway node reaches the
    /// same sandboxes, as on ACA): a sandbox outlives its gateway, so a run
    /// moves by reattach. Set by the group's probe.
    pub group_shared: std::sync::atomic::AtomicBool,
    /// The deployment's runner key, once read (see [`crate::runner_token::key`]).
    pub runner_key: std::sync::OnceLock<Vec<u8>>,
    /// The sandboxes that stay between the turns of their threads.
    pub keeper: Arc<crate::kept::Keeper>,
    /// The notifications to phones and computers (see [`ether_notifications`]).
    pub notifications: Arc<ether_notifications::Notifications>,
}

pub const CLAIM_LIFE_MS: u64 = 10 * 60 * 1000;
/// A pairing request waits this long for an approval.
pub const PAIR_LIFE_MS: u64 = 10 * 60 * 1000;
/// At most this many pairing requests wait at one time in a deployment.
pub const PAIR_OPEN_MAX: usize = 20;

impl std::ops::Deref for App {
    type Target = Core;
    fn deref(&self) -> &Core {
        &self.core
    }
}

impl ether_http::HasGate for App {
    fn gate(&self) -> &ether_http::Gate {
        &self.gate
    }
}

impl App {
    /// Makes a one-time code: an owner code (from the machine) or an invite.
    /// Before anyone claimed the deployment the link opens the claim page;
    /// after, the sign-in page.
    /// With Entra sign-in there are no codes: refused.
    pub async fn new_claim(&self, owner: bool) -> Res<(String, String)> {
        if self.entra.is_some() {
            return Err(SpaceError::Refused(
                ether_sign_in::entra_sign_in::CLAIM_OFF.into(),
            ));
        }
        let code = new_code();
        let claim = Claim {
            id: sha256_hex(&code),
            expires: now_ms() + CLAIM_LIFE_MS,
            used: false,
            owner,
        };
        self.spaces.insert(DEPLOYMENT, &claim).await?;
        let page = if self.deployment().await?.is_some() {
            "sign-in"
        } else {
            "claim"
        };
        let link = format!("{}/{page}?code={code}", self.base_url);
        Ok((code, link))
    }
}

/// A short name of a device from its user agent: "Chrome on Windows",
/// "Safari on iPhone". Unknown parts fall back to "A browser" and "a
/// device"; a client that is not a browser keeps its first word.
pub fn device_label(ua: &str) -> String {
    // The Ether CLI says `ether-cli/<version> (<host>)`: "CLI on <host>".
    if let Some(rest) = ua.strip_prefix(ether_client::client::CLI_AGENT) {
        let host: String = rest
            .split_once('(')
            .and_then(|(_, h)| h.split_once(')'))
            .map(|(h, _)| h)
            .unwrap_or("")
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_'))
            .take(40)
            .collect();
        return if host.is_empty() {
            "CLI".into()
        } else {
            format!("CLI on {host}")
        };
    }
    let has = |s: &str| ua.contains(s);
    let os = if has("iPhone") {
        "iPhone"
    } else if has("iPad") {
        "iPad"
    } else if has("Android") {
        "Android"
    } else if has("Windows") {
        "Windows"
    } else if has("CrOS") {
        "ChromeOS"
    } else if has("Mac OS X") || has("Macintosh") {
        "Mac"
    } else if has("Linux") {
        "Linux"
    } else {
        ""
    };
    // The order matters: Edge and Opera also say Chrome, Chrome also says
    // Safari, and browsers on iOS say Safari with their own token.
    let browser = if has("Edg/") || has("EdgiOS") || has("EdgA/") {
        "Edge"
    } else if has("OPR/") || has("OPiOS") {
        "Opera"
    } else if has("Firefox/") || has("FxiOS") {
        "Firefox"
    } else if has("SamsungBrowser") {
        "Samsung Internet"
    } else if has("Chrome/") || has("CriOS") {
        "Chrome"
    } else if has("Safari/") {
        "Safari"
    } else {
        ""
    };
    match (browser, os) {
        ("", "") => {
            let first = ua.split(['/', ' ']).next().unwrap_or("").trim();
            if first.is_empty() || first == "Mozilla" {
                "A browser".into()
            } else {
                first.chars().take(40).collect()
            }
        }
        ("", os) => format!("A browser on {os}"),
        (b, "") => b.into(),
        (b, os) => format!("{b} on {os}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ether_data::util::new_pair_code;

    #[test]
    fn device_labels() {
        let cases = [
            (
                "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.0.0 Safari/537.36",
                "Chrome on Windows",
            ),
            (
                "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.0.0 Safari/537.36 Edg/140.0.0.0",
                "Edge on Windows",
            ),
            (
                "Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.0 Mobile/15E148 Safari/604.1",
                "Safari on iPhone",
            ),
            (
                "Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) CriOS/140.0 Mobile/15E148 Safari/604.1",
                "Chrome on iPhone",
            ),
            (
                "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.0 Safari/605.1.15",
                "Safari on Mac",
            ),
            (
                "Mozilla/5.0 (X11; Linux x86_64; rv:140.0) Gecko/20100101 Firefox/140.0",
                "Firefox on Linux",
            ),
            (
                "Mozilla/5.0 (Linux; Android 15; Pixel 9) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.0.0 Mobile Safari/537.36",
                "Chrome on Android",
            ),
            ("curl/8.9.1", "curl"),
            ("ether-cli/0.9.0 (build-box)", "CLI on build-box"),
            ("ether-cli/0.9.0 (Windows-PC <x>)", "CLI on Windows-PCx"),
            ("ether-cli/0.9.0", "CLI"),
            ("", "A browser"),
        ];
        for (ua, want) in cases {
            assert_eq!(device_label(ua), want, "{ua}");
        }
    }

    #[test]
    fn pair_codes_have_the_short_shape() {
        for _ in 0..50 {
            let c = new_pair_code();
            assert_eq!(c.len(), 7);
            assert_eq!(&c[3..4], "-");
            assert!(
                c.chars()
                    .filter(|x| *x != '-')
                    .all(|x| "ABCDEFGHJKLMNPQRSTUVWXYZ23456789".contains(x))
            );
        }
    }
}
