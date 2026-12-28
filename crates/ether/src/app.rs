//! The app state that the HTTP API and the runner share, and small helpers.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::json;
use sha2::{Digest, Sha256};

use crate::model::DEPLOYMENT;
use crate::spaces::{Res, SpaceError, Spaces};
use crate::types::*;

pub struct App {
    pub spaces: Arc<Spaces>,
    pub node_id: String,
    pub node_name: String,
    pub data_dir: PathBuf,
    /// The address that people open, for links (for example
    /// `http://127.0.0.1:4747`).
    pub base_url: String,
    /// The base URL came from the config (`--base-url`). Without it the
    /// links use this node's own address, which a port forward, a tunnel or
    /// a proxy does not show.
    pub base_url_set: bool,
    /// See [`crate::NodeConfig::audit_days`].
    pub audit_days: u32,
    /// Sandbox slots on this node.
    pub slots: usize,
    /// The sandbox image is not on this computer yet: no runs until it is
    /// (see [`crate::sandbox_image`]).
    pub image_missing: std::sync::atomic::AtomicBool,
    /// The runs that run on this node now.
    pub running: std::sync::atomic::AtomicUsize,
    /// The folder of the built web client, if any.
    pub web_dir: Option<PathBuf>,
    pub version: &'static str,
    /// Where the Git hosts are.
    pub git_hosts: crate::config::GitHosts,
    /// GitHub Copilot logins: sign-ins in progress and Copilot tokens.
    pub copilot: crate::copilot::Copilot,
    /// The sign-in to GitHub with the deployment's GitHub App.
    pub github_device: Arc<crate::device_flow::DeviceFlow>,
    /// Azure OpenAI with the node's managed identity.
    pub azure_models: crate::azure_models::AzureModels,
    /// The model services that limit their calls now.
    pub throttle: crate::throttle::Throttle,
    /// The limits of the model calls of one run.
    pub gateway_limits: crate::gateway::GatewayLimits,
    /// The clock of sessions, pairing requests and run leases (ms since
    /// 1970). Tests set it with [`App::set_clock`].
    pub clock: std::sync::Mutex<Clock>,
    /// True once the node stops. Long-lived answers (the event stream) end
    /// on it, so the HTTP server can drain.
    pub stopped: tokio::sync::watch::Receiver<bool>,
    /// Self-update of this node.
    pub updater: crate::update::Updater,
    /// The release that this node gives to computers (see [`crate::get`]).
    pub shelf: crate::get::Shelf,
    /// Where the store is, and a move of it.
    pub storage: crate::storage::Ctl,
    /// The certificates of the nodes (see [`crate::certs`]).
    pub certs: crate::certs::Ctl,
    /// The outbox drain of this node (see [`crate::outbox`]).
    pub outbox: crate::outbox::Ctl,
    /// What the Git hosts said about authors (see [`crate::authors`]).
    pub authors: crate::authors::Cache,
    /// The problems that a person must correct (see [`crate::problems`]).
    pub problems: Arc<crate::problems::Ctl>,
    /// The private package feeds (see [`crate::private_feeds`]).
    pub private_feeds: crate::private_feeds::PrivateFeeds,
    /// Voice to text (see [`crate::speech`]).
    pub speech: Arc<crate::speech::Speech>,
    /// Wakes the PR loop at once, for example after a PR event.
    pub wake_prs: tokio::sync::Notify,
    /// The sandbox capacities of this node and the others, for dispatch.
    pub board: crate::dispatch::Board,
    /// Enterprise sign-in with Microsoft Entra ID, if the deployment sets it:
    /// then claim codes and invites are off.
    pub entra: Option<Arc<crate::entra_sign_in::Entra>>,
    /// The keys that seal the secret files of checkpoints.
    pub checkpoint_keys: Arc<crate::checkpoint_key::Keys>,
    /// The deployment's ID (from the node's membership).
    pub deployment_id: String,
    /// What this node does: control (web app, API), gateway (runs and the
    /// sandbox routes), or both.
    pub roles: crate::config::Roles,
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
    /// The notifications to phones and computers (see [`crate::push`]).
    pub push: crate::push::Push,
}

pub type Clock = Arc<dyn Fn() -> u64 + Send + Sync>;

/// The wall clock, for [`App::clock`].
pub fn wall_clock() -> std::sync::Mutex<Clock> {
    std::sync::Mutex::new(Arc::new(now_ms))
}

/// Milliseconds since 1970. App objects use it for times.
pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub fn random_hex(bytes: usize) -> String {
    let mut b = vec![0u8; bytes];
    getrandom::fill(&mut b).expect("the OS random source works");
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// A new object ID: a prefix, the time and a random part, so IDs sort by
/// time.
pub fn new_id(prefix: &str) -> String {
    format!("{prefix}_{:011x}{}", now_ms(), random_hex(5))
}

/// The ID of an object that one step makes once: the same `parts` give the
/// same ID, so a step that runs again (after a restart, a retry or a new
/// leader) finds the object of its first run instead of making a second.
pub fn key_id(prefix: &str, parts: &[&str]) -> String {
    format!("{prefix}_k{}", &sha256_hex(&parts.join("\u{1f}"))[..20])
}

pub fn sha256_hex(s: &str) -> String {
    let d = Sha256::digest(s.as_bytes());
    d.iter().map(|x| format!("{x:02x}")).collect()
}

/// A one-time code that is easy to type: 8 characters from an alphabet
/// without 0, O, 1 and I.
pub fn new_code() -> String {
    const A: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
    let mut b = [0u8; 8];
    getrandom::fill(&mut b).expect("the OS random source works");
    let s: String = b
        .iter()
        .map(|x| A[(*x as usize) % A.len()] as char)
        .collect();
    format!("{}-{}", &s[..4], &s[4..])
}

/// A short code to compare on two screens: 6 characters from the same
/// alphabet, `K7F-29Q`. It is not a secret.
pub fn new_pair_code() -> String {
    const A: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
    let mut b = [0u8; 6];
    getrandom::fill(&mut b).expect("the OS random source works");
    let s: String = b
        .iter()
        .map(|x| A[(*x as usize) % A.len()] as char)
        .collect();
    format!("{}-{}", &s[..3], &s[3..])
}

pub const CLAIM_LIFE_MS: u64 = 10 * 60 * 1000;
/// A session expires this long after its last use.
pub const SESSION_LIFE_MS: u64 = 30 * 24 * 3600 * 1000;
/// A session in use is renewed at most once in this time.
pub const SESSION_RENEW_MS: u64 = 24 * 3600 * 1000;
/// A pairing request waits this long for an approval.
pub const PAIR_LIFE_MS: u64 = 10 * 60 * 1000;
/// At most this many pairing requests wait at one time in a deployment.
pub const PAIR_OPEN_MAX: usize = 20;

impl App {
    /// Now, in ms, on the app clock.
    pub fn now(&self) -> u64 {
        let f = self.clock.lock().expect("the clock lock").clone();
        f()
    }

    /// Sets the clock of sessions, pairing requests and run leases. For
    /// tests.
    pub fn set_clock(&self, f: impl Fn() -> u64 + Send + Sync + 'static) {
        *self.clock.lock().expect("the clock lock") = Arc::new(f);
    }

    /// Whether this is a company's deployment: people sign in with Microsoft
    /// Entra ID. Such a deployment shows its services to owners, and no
    /// nodes and no join ticket to anyone.
    pub fn company(&self) -> bool {
        self.entra.is_some()
    }

    /// The words for a personal deployment, or for a company's.
    pub fn words(&self, personal: &'static str, company: &'static str) -> &'static str {
        if self.company() { company } else { personal }
    }

    /// The settings of the deployment. With Entra sign-in it is a company's
    /// deployment: it is for a team until an owner chooses otherwise, so the
    /// first person is not asked who it is for.
    pub async fn deployment(&self) -> Res<Option<Deployment>> {
        let mut d = self
            .spaces
            .get::<Deployment>(DEPLOYMENT, "deployment")
            .await?;
        if self.entra.is_some()
            && let Some(d) = &mut d
        {
            d.mode.get_or_insert(crate::types::Mode::Team);
        }
        Ok(d)
    }

    /// Makes a one-time code: an owner code (from the machine) or an invite.
    /// Before anyone claimed the deployment the link opens the claim page;
    /// after, the sign-in page.
    /// With Entra sign-in there are no codes: refused.
    pub async fn new_claim(&self, owner: bool) -> Res<(String, String)> {
        if self.entra.is_some() {
            return Err(SpaceError::Refused(crate::entra_sign_in::CLAIM_OFF.into()));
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

    pub async fn secret(&self, id: &str) -> Res<Option<String>> {
        Ok(self
            .spaces
            .get::<Secret>(DEPLOYMENT, id)
            .await?
            .map(|s| s.value))
    }

    pub async fn set_secret(&self, id: &str, value: &str) -> Res<()> {
        let s = Secret {
            id: id.into(),
            value: value.into(),
            created: now_ms(),
        };
        self.spaces.put(DEPLOYMENT, &s).await
    }

    /// The spaces that a person sees: the team space and their own space.
    pub async fn spaces_of(&self, person: &Person) -> Res<Vec<String>> {
        let mut out = vec![person.space.clone()];
        if let Some(d) = self.deployment().await? {
            out.insert(0, d.team_space);
        }
        Ok(out)
    }

    pub fn can_see(&self, person: &Person, space: &str, team: &str) -> bool {
        space == team || space == person.space
    }

    /// Adds an Inbox item and returns its ID. An item whose ID exists (see
    /// [`key_id`]) is there from an earlier run of the same step: it stays
    /// as it is.
    pub async fn inbox(&self, item: InboxItem) -> Res<String> {
        let id = item.id.clone();
        match self.spaces.insert(&item.space.clone(), &item).await {
            Ok(()) => Ok(id),
            Err(SpaceError::Refused(why)) => {
                if self
                    .spaces
                    .get::<InboxItem>(&item.space, &id)
                    .await?
                    .is_some()
                {
                    Ok(id)
                } else {
                    Err(SpaceError::Refused(why))
                }
            }
            Err(e) => Err(e),
        }
    }

    /// Adds a message from Ether with the ID `id` (see [`key_id`]), once: if
    /// it exists, nothing changes.
    pub async fn system_message_once(
        &self,
        space: &str,
        thread: &str,
        id: &str,
        body: &str,
    ) -> Res<()> {
        if self.spaces.get::<Message>(space, id).await?.is_some() {
            return Ok(());
        }
        let m = Message {
            id: id.into(),
            thread: thread.into(),
            author: AuthorKind::System,
            author_id: "ether".into(),
            author_name: "Ether".into(),
            body: body.into(),
            from: None,
            client_id: None,
            created: now_ms(),
            tools: Vec::new(),
        };
        match self.spaces.insert(space, &m).await {
            Ok(()) => {}
            // Made by a run of the same step on another node just now.
            Err(SpaceError::Refused(_))
                if self.spaces.get::<Message>(space, id).await?.is_some() =>
            {
                return Ok(());
            }
            Err(e) => return Err(e),
        }
        self.spaces
            .patch::<Thread>(space, thread, json!({"updated": m.created}))
            .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn add_message(
        &self,
        space: &str,
        thread: &str,
        author: AuthorKind,
        author_id: &str,
        author_name: &str,
        body: &str,
        from: Option<String>,
    ) -> Res<Message> {
        let m = Message {
            id: new_id("msg"),
            thread: thread.into(),
            author,
            author_id: author_id.into(),
            author_name: author_name.into(),
            body: body.into(),
            from,
            client_id: None,
            created: now_ms(),
            tools: Vec::new(),
        };
        self.put_message(space, &m).await?;
        Ok(m)
    }

    /// Saves a message and marks its thread as updated. A quick chat closes
    /// 24 h after its last message (see [`crate::quick`]).
    pub async fn put_message(&self, space: &str, m: &Message) -> Res<()> {
        self.spaces.put(space, m).await?;
        self.spaces
            .patch::<Thread>(space, &m.thread, json!({"updated": m.created}))
            .await?;
        if let Some(t) = self.spaces.get::<Thread>(space, &m.thread).await?
            && t.quick
        {
            let expires = crate::quick::expires_after(self.now());
            self.spaces
                .patch::<Thread>(space, &m.thread, json!({"expires": expires}))
                .await?;
        }
        Ok(())
    }
}

pub fn refused(why: impl Into<String>) -> SpaceError {
    SpaceError::Refused(why.into())
}

/// A short name of a device from its user agent: "Chrome on Windows",
/// "Safari on iPhone". Unknown parts fall back to "A browser" and "a
/// device"; a client that is not a browser keeps its first word.
pub fn device_label(ua: &str) -> String {
    // The Ether CLI says `ether-cli/<version> (<host>)`: "CLI on <host>".
    if let Some(rest) = ua.strip_prefix(crate::client::CLI_AGENT) {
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
