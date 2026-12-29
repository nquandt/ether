//! The settings of the updates: the source, the policy, the channel and the
//! extra trusted keys. What a node does with them: `ether_install::update`.

use ether_data::model::Obj;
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
