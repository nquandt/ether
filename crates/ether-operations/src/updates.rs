//! The settings of the updates: the source, the policy, the channel and the
//! extra trusted keys, what people asked for, and what each node says of
//! itself. What a node does with them: `ether_install::update`.

use ether_core::Core;
use ether_core::spaces::SpaceError;
use ether_data::model::{DEPLOYMENT, Obj};
use ether_release::{self as release, Channel, PublicKey};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// The one object of the settings.
pub const SETTINGS_ID: &str = "updates";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum UpdateSource {
    /// The GitHub releases of nquandt/ether.
    Upstream,
    /// A folder of releases that a company keeps (docs/updates.md, "Mirror"):
    /// an `https://` URL or a folder path.
    Mirror { url: String },
}

/// A time window in UTC, `HH:MM` to `HH:MM`; it may cross midnight.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct Window {
    pub start: String,
    pub end: String,
}

fn minutes(hhmm: &str) -> Option<u64> {
    let (h, m) = hhmm.trim().split_once(':')?;
    let (h, m): (u64, u64) = (h.parse().ok()?, m.parse().ok()?);
    (h < 24 && m < 60).then_some(h * 60 + m)
}

impl Window {
    pub fn check(&self) -> Result<(), String> {
        match (minutes(&self.start), minutes(&self.end)) {
            (Some(_), Some(_)) => Ok(()),
            _ => Err("a window is HH:MM to HH:MM (UTC)".into()),
        }
    }

    /// Whether `now_ms` (Unix time in ms) is inside the window.
    pub fn contains(&self, now_ms: u64) -> bool {
        let (Some(s), Some(e)) = (minutes(&self.start), minutes(&self.end)) else {
            return false;
        };
        let m = (now_ms / 60_000) % 1440;
        if s == e {
            true
        } else if s < e {
            s <= m && m < e
        } else {
            m >= s || m < e
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum UpdatePolicy {
    /// Update by itself, inside the window if one is set.
    Auto {
        #[serde(default)]
        window: Option<Window>,
    },
    /// Show that a version is available; update on "Update now".
    Notify,
    /// Run exactly this version: up or down to it.
    Pinned { version: String },
}

/// The update settings of the deployment (one object, ID `updates`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct UpdateSettings {
    #[serde(default = "settings_id")]
    pub id: String,
    pub source: UpdateSource,
    pub policy: UpdatePolicy,
    pub channel: Channel,
    /// Extra trusted public keys (base64), next to the keys in the binary.
    #[serde(default)]
    pub keys: Vec<String>,
    #[serde(default)]
    pub updated: u64,
    /// Goes up by one with each save from an edit form. Send it back as
    /// `version` in the PATCH: if the object changed since, the answer is
    /// 409 `changed` with the current object.
    #[serde(default)]
    pub version: u64,
}

pub fn settings_id() -> String {
    SETTINGS_ID.into()
}

impl Default for UpdateSettings {
    fn default() -> Self {
        UpdateSettings {
            id: SETTINGS_ID.into(),
            source: UpdateSource::Upstream,
            policy: UpdatePolicy::Notify,
            channel: Channel::Stable,
            keys: vec![],
            updated: 0,
            version: 0,
        }
    }
}

impl Obj for UpdateSettings {
    const KIND: &'static str = "update_settings";
    fn id(&self) -> &str {
        &self.id
    }
    fn sort(&self) -> i64 {
        0
    }
}

impl UpdateSettings {
    /// Checks the fields that a person sets.
    pub fn check(&self) -> Result<(), String> {
        if let UpdateSource::Mirror { url } = &self.source
            && url.trim().is_empty()
        {
            return Err("a mirror needs the URL of its folder".into());
        }
        match &self.policy {
            UpdatePolicy::Pinned { version } => {
                semver::Version::parse(version)
                    .map_err(|e| format!("pinned version {version}: {e}"))?;
            }
            UpdatePolicy::Auto { window: Some(w) } => w.check()?,
            _ => {}
        }
        for k in &self.keys {
            k.parse::<PublicKey>().map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    /// The trusted keys: the ones in this build and the deployment's.
    pub fn trusted_keys(&self) -> Vec<PublicKey> {
        let mut keys = release::upstream_keys();
        keys.extend(self.keys.iter().filter_map(|k| k.parse::<PublicKey>().ok()));
        keys
    }
}

/// The settings of this deployment.
pub async fn settings(core: &Core) -> Result<UpdateSettings, SpaceError> {
    Ok(core
        .spaces
        .get::<UpdateSettings>(DEPLOYMENT, SETTINGS_ID)
        .await?
        .unwrap_or_default())
}

/// The seed of the settings from `ether install --update-source` and
/// `--update-policy` (in `config.json`). It is used only while the
/// deployment has no settings.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateSeed {
    #[serde(default)]
    pub source: Option<UpdateSource>,
    #[serde(default)]
    pub policy: Option<UpdatePolicy>,
}

impl UpdateSeed {
    pub fn settings(&self) -> UpdateSettings {
        let mut s = UpdateSettings::default();
        if let Some(src) = &self.source {
            s.source = src.clone();
        }
        if let Some(p) = &self.policy {
            s.policy = p.clone();
        }
        s
    }
}

/// Parses `upstream` or a mirror URL or folder (`mirror:` before it is
/// optional).
pub fn parse_source(s: &str) -> Result<UpdateSource, String> {
    let s = s.trim();
    match s.strip_prefix("mirror:").unwrap_or(s).trim() {
        "" => Err("an update source is `upstream` or the URL of a mirror".into()),
        "upstream" => Ok(UpdateSource::Upstream),
        url => Ok(UpdateSource::Mirror { url: url.into() }),
    }
}

/// Parses `auto`, `auto:HH:MM-HH:MM`, `notify` or `pinned:<version>`.
pub fn parse_policy(s: &str) -> Result<UpdatePolicy, String> {
    let s = s.trim();
    let p = if s == "auto" {
        UpdatePolicy::Auto { window: None }
    } else if s == "notify" {
        UpdatePolicy::Notify
    } else if let Some(w) = s.strip_prefix("auto:") {
        let (start, end) = w
            .split_once('-')
            .ok_or("a window is auto:HH:MM-HH:MM (UTC)")?;
        UpdatePolicy::Auto {
            window: Some(Window {
                start: start.into(),
                end: end.into(),
            }),
        }
    } else if let Some(v) = s.strip_prefix("pinned:") {
        UpdatePolicy::Pinned { version: v.into() }
    } else {
        return Err(
            "an update policy is auto, auto:HH:MM-HH:MM, notify or pinned:<version>".into(),
        );
    };
    let probe = UpdateSettings {
        policy: p.clone(),
        ..UpdateSettings::default()
    };
    probe.check()?;
    Ok(p)
}

/// What people asked for: "Check now" and "Update now".
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct UpdateAsk {
    #[serde(default = "settings_id")]
    pub id: String,
    /// When someone last asked to check (ms).
    #[serde(default)]
    pub check: u64,
    /// The version that an owner asked every node to update to.
    #[serde(default)]
    pub apply: Option<ApplyAsk>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ApplyAsk {
    pub version: String,
    pub at: u64,
}

/// The default has the one ID that the node reads: an ask made before any
/// existed (`unwrap_or_default`) must land there, not under an empty ID.
impl Default for UpdateAsk {
    fn default() -> UpdateAsk {
        UpdateAsk {
            id: settings_id(),
            check: 0,
            apply: None,
        }
    }
}

impl Obj for UpdateAsk {
    const KIND: &'static str = "update_ask";
    fn id(&self) -> &str {
        &self.id
    }
    fn sort(&self) -> i64 {
        0
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum UpdateState {
    #[default]
    Idle,
    Downloading,
    Staged,
    Applying,
    Failed,
}

/// The update state of one node, written by that node.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct NodeUpdate {
    /// The node ID.
    pub id: String,
    pub name: String,
    pub version: String,
    /// The release target of the node, if releases are built for it.
    pub target: Option<String>,
    /// A newer (or, when pinned, the pinned) version that the source offers.
    pub available: Option<String>,
    pub notes_url: Option<String>,
    pub state: UpdateState,
    /// What the node waits for, in words.
    pub detail: Option<String>,
    pub error: Option<String>,
    /// A version that did not start on this node and was put back.
    pub failed_version: Option<String>,
    /// Whether a service manager runs the node, so it can restart itself.
    pub supervised: bool,
    /// The node runs from a container image ("managed by the image"): it
    /// never updates itself; a redeploy with a newer image tag does.
    #[serde(default)]
    pub image: bool,
    /// When the node last asked the source (ms).
    pub checked: u64,
    /// Set when the service manager waits before it starts the node again
    /// after an update (the settings of an older install), with the fix.
    #[serde(default)]
    pub restart_settings: Option<String>,
    /// What the node does (none from an older node).
    #[serde(default)]
    pub service: Option<ServiceKind>,
    /// When the certificate of the node ends, in ms (none from an older
    /// node).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cert_expires: Option<u64>,
}

impl Obj for NodeUpdate {
    const KIND: &'static str = "node_update";
    fn id(&self) -> &str {
        &self.id
    }
    fn sort(&self) -> i64 {
        0
    }
}

/// What a service of the deployment does.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ServiceKind {
    /// Serves the web app and the API.
    Web,
    /// Runs the agents.
    Gateway,
    /// One service that does both.
    WebAndGateway,
}
