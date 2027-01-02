//! The objects of the app. They are stored in the space files (see
//! [`crate::model`]) and they are the types of the HTTP API.
//!
//! Secrets are never in these objects: they are objects of kind `secret`,
//! which the API never returns.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use utoipa::ToSchema;

use crate::model::Obj;

#[macro_export]
macro_rules! obj {
    ($t:ty, $kind:literal, parent: $p:ident, sort: $s:ident) => {
        impl $crate::model::Obj for $t {
            const KIND: &'static str = $kind;
            fn id(&self) -> &str {
                &self.id
            }
            fn parent(&self) -> Option<&str> {
                Some(&self.$p)
            }
            fn sort(&self) -> i64 {
                self.$s as i64
            }
        }
    };
    ($t:ty, $kind:literal, opt_parent: $p:ident, sort: $s:ident) => {
        impl $crate::model::Obj for $t {
            const KIND: &'static str = $kind;
            fn id(&self) -> &str {
                &self.id
            }
            fn parent(&self) -> Option<&str> {
                self.$p.as_deref()
            }
            fn sort(&self) -> i64 {
                self.$s as i64
            }
        }
    };
    ($t:ty, $kind:literal, sort: $s:ident) => {
        impl $crate::model::Obj for $t {
            const KIND: &'static str = $kind;
            fn id(&self) -> &str {
                &self.id
            }
            fn sort(&self) -> i64 {
                self.$s as i64
            }
        }
    };
}
pub use crate::obj;

/// A type whose stored objects of an older version are brought to the new
/// form when they are read (see [`upgrade`]). It derives serde with
/// `remote = "Self"`: the derived functions are inherent ones.
macro_rules! upgraded {
    ($t:ty) => {
        impl Serialize for $t {
            fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
                <$t>::serialize(self, s)
            }
        }
        impl<'de> Deserialize<'de> for $t {
            fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                let mut v = Value::deserialize(d)?;
                upgrade(<$t as Obj>::KIND, &mut v);
                <$t>::deserialize(v).map_err(serde::de::Error::custom)
            }
        }
    };
}

// ---- Deployment space ----

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct Person {
    pub id: String,
    pub name: String,
    pub email: Option<String>,
    pub owner: bool,
    /// The person's own space.
    pub space: String,
    pub created: u64,
    /// The person hid the nudge to add cloud storage.
    #[serde(default)]
    pub storage_nudge_dismissed: bool,
    /// The person's theme for the web client: the system setting, light or dark.
    #[serde(default)]
    pub theme: Theme,
    /// The nodes that the person opted in to hold their personal space: only
    /// these nodes lead or follow it (and only if their certificate allows
    /// the space). None for a person from before the opt-in: the node that
    /// leads the space then records itself here, once.
    #[serde(default)]
    pub space_nodes: Option<Vec<String>>,
    /// The person is in neither Entra group any more: nothing starts for
    /// them, until a sign-in finds them in a group again.
    #[serde(default)]
    pub inactive: bool,
    /// An owner removed the person: they cannot sign in and nothing starts
    /// for them, whatever their groups say, until an owner lets them back in.
    #[serde(default)]
    pub removed: bool,
    /// When an owner removed the person. None also for a person whom an
    /// earlier version removed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub removed_at: Option<u64>,
    /// The owner who removed them (a person ID).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub removed_by: Option<String>,
    /// When the removal was complete: no session, no running work, no
    /// membership and no account is left. None while Ether still works on it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cleared: Option<u64>,
    /// Whether the Assistant may start subagents in the person's own space.
    /// This stored/API field keeps its historical name for compatibility.
    #[serde(default = "crate::parts::subagents_on")]
    pub helpers: bool,
    /// Whether this person wants subagent sessions shown in their thread lists.
    #[serde(default)]
    pub list_subagents: bool,
    /// Goes up by one with each save from an edit form. Send it back as
    /// `version` in the PATCH: if the object changed since, the answer is
    /// 409 `changed` with the current object.
    #[serde(default)]
    pub version: u64,
}
obj!(Person, "person", sort: created);

impl Person {
    /// Whether node `node` may hold this person's personal space (lead or
    /// follow it), by the person's opt-in. The certificate is checked apart.
    /// A person from before the opt-in (no list yet) allows every node until
    /// the leader records itself.
    pub fn opted_in(&self, node: &str) -> bool {
        match &self.space_nodes {
            None => true,
            Some(list) => list.iter().any(|n| n == node),
        }
    }
}

/// The theme of the web client, per person.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Theme {
    /// Follow the light or dark setting of the device.
    #[default]
    System,
    Light,
    Dark,
}

/// A sign-in session: one device of a person. The ID is the SHA-256 of the
/// cookie value. A session renews on use (at most one write a day): it
/// expires 30 days after its last use.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Session {
    pub id: String,
    pub person: String,
    pub created: u64,
    pub expires: u64,
    /// The last renewal (ms); 0 for a session from before renewal.
    #[serde(default)]
    pub last_used: u64,
    /// What signed in, from the user agent: "Chrome on Windows".
    #[serde(default)]
    pub label: String,
    /// A name that the person gave the device.
    #[serde(default)]
    pub name: Option<String>,
    /// Where this device takes notifications (see `ether-notifications`); none
    /// when they are off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub push: Option<PushTo>,
}

/// The address of a device at a push service, and the keys of its browser.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PushTo {
    pub endpoint: String,
    pub p256dh: String,
    pub auth: String,
    /// The address of the web app on the device.
    pub origin: String,
    /// The device gets nothing from before this time (ms).
    pub since: u64,
    /// It also tells the person when an agent finishes.
    #[serde(default)]
    pub finished: bool,
}
obj!(Session, "session", parent: person, sort: created);

/// The state of a device pairing request.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum PairState {
    Pending,
    Approved,
    Denied,
}

/// A new device asks to be signed in by a signed-in one. The ID is public
/// (it is in the QR link); the requester proves itself with a secret that
/// only it holds, stored here as `secret_hash`. Approval signs the device in
/// as the approver.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Pairing {
    pub id: String,
    pub secret_hash: String,
    /// The short code that both devices show, `K7F-29Q`.
    pub code: String,
    /// The requesting device, from its user agent.
    pub label: String,
    pub created: u64,
    pub expires: u64,
    pub state: PairState,
    /// The approver: the person the device signs in as.
    pub person: Option<String>,
    pub used: bool,
}
obj!(Pairing, "pairing", sort: created);

/// A one-time code: from `ether claim` (owner: it makes the first owner, or
/// later it is a sign-in code for the owner) or from an invite (a member).
/// The ID is the SHA-256 of the code.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Claim {
    pub id: String,
    pub expires: u64,
    pub used: bool,
    #[serde(default)]
    pub owner: bool,
}
obj!(Claim, "claim", sort: expires);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    /// Projects act as their owner.
    JustMe,
    /// Projects act as an agent.
    Team,
}

/// The colors of the logo, each as `#rrggbb`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct LogoColors {
    pub background: String,
    pub mark: String,
}

/// The settings of the deployment (one object, ID `deployment`).
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct Deployment {
    pub id: String,
    pub name: String,
    pub mode: Option<Mode>,
    /// The team space where new projects go.
    pub team_space: String,
    pub created: u64,
    /// The setup checklist on Threads home is hidden.
    #[serde(default)]
    pub checklist_done: bool,
    /// The one-time upgrade to access checks ran: each project with an agent
    /// is in that agent's `projects` list. New deployments start with it.
    #[serde(default)]
    pub agents_assigned: bool,
    /// The Azure DevOps organization of a repository name with no
    /// organization (`project/repo`), kept from the time when a second one
    /// came: by person ID, and "" for the shared connections.
    #[serde(default)]
    pub ado_short: BTreeMap<String, String>,
    /// The colors of the logo, the tab icon and the app icon. None: Ether's
    /// own.
    #[serde(default)]
    pub logo: Option<LogoColors>,
    /// The most that a project may set for its sandboxes.
    #[serde(default)]
    pub sandbox_limits: crate::sandbox_settings::SandboxLimits,
    /// The most subagents that one thread may have at work at the same time;
    /// 0: no agent starts one.
    #[serde(default = "crate::parts::most")]
    pub helpers_max: u32,
    /// The node that runs the speech engine (see `ether::speech`). None:
    /// voice to text is off.
    #[serde(default)]
    pub speech_node: Option<String>,
    /// Goes up by one with each save from an edit form. Send it back as
    /// `version` in the PATCH: if the object changed since, the answer is
    /// 409 `changed` with the current object.
    #[serde(default)]
    pub version: u64,
}
obj!(Deployment, "deployment", sort: created);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum BackendKind {
    /// An Anthropic API key.
    Anthropic,
    /// An OpenAI API key.
    Openai,
    /// Any endpoint with the OpenAI chat shape (Foundry, LiteLLM, OpenRouter).
    OpenaiCompatible,
    /// Azure OpenAI with the node's managed identity: no key. Direct to a
    /// Foundry resource or through an Azure AI Gateway ([`AzureMode`]). Only
    /// a shared model.
    AzureOpenai,
    /// A personal login that Pi holds on the node (`pi auth login`). Only for
    /// the person's own runs, never for agents.
    PiLogin,
    /// A person's GitHub Copilot subscription, signed in from the web with
    /// the GitHub device flow. Ether keeps the GitHub token as a secret.
    /// Only for the person's own runs, never for agents.
    GithubCopilot,
    /// A model that answers with fixed text. For tests and the demo.
    Echo,
}

impl BackendKind {
    /// A personal login: one person's own runs only, never an agent's.
    pub fn is_personal(self) -> bool {
        matches!(self, BackendKind::PiLogin | BackendKind::GithubCopilot)
    }
}

/// How an `azure_openai` backend reaches its models. The connection decides
/// the resource of the token and the hosts that the endpoint may have (see
/// `ether::azure_models`).
// The module is `ether_model_hosts::azure`. The text above is in the API document,
// which stays the same.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum AzureMode {
    /// A Foundry resource. A model is an Azure deployment name.
    Foundry,
    /// An Azure AI Gateway. A model is an alias that the gateway publishes.
    AiGateway,
}

/// A model backend of the inference layer.
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct Backend {
    pub id: String,
    pub name: String,
    pub kind: BackendKind,
    pub base_url: Option<String>,
    pub models: Vec<String>,
    pub default_model: String,
    /// For `pi_login`: the Pi provider name (for example `anthropic`).
    pub provider: Option<String>,
    /// For a personal login (`pi_login`, `github_copilot`): the person who
    /// owns it.
    pub person: Option<String>,
    /// For `github_copilot`: the GitHub login that signed in.
    #[serde(default)]
    pub account: Option<String>,
    /// For `azure_openai`: the connection.
    #[serde(default)]
    pub azure: Option<AzureMode>,
    /// For `azure_openai`: the model behind each of `models`, by its name in
    /// Pi's catalog. A deployment name or an alias can be any name, and Pi
    /// must know the model's thinking, tool and price settings.
    #[serde(default)]
    pub catalog: BTreeMap<String, String>,
    pub has_secret: bool,
    pub created: u64,
    /// Goes up by one with each save from an edit form. Send it back as
    /// `version` in the PATCH: if the object changed since, the answer is
    /// 409 `changed` with the current object.
    #[serde(default)]
    pub version: u64,
}
obj!(Backend, "backend", sort: created);

impl Backend {
    /// The name of `model` in Pi's catalog.
    pub fn catalog_name<'a>(&'a self, model: &'a str) -> &'a str {
        self.catalog.get(model).map_or(model, String::as_str)
    }

    /// One person's own model (a login, or their own API key): never an
    /// agent's.
    pub fn is_personal(&self) -> bool {
        self.kind.is_personal() || self.person.is_some()
    }

    /// May a run that acts as `person` use this model? Their own model:
    /// always. A shared model: only when the deployment is one person's
    /// (`team` false). In a team the shared models are the agents' spend, so
    /// a personal chat does not use them; the try-out model costs nothing.
    pub fn serves_person(&self, person: &str, team: bool) -> bool {
        if self.is_personal() {
            self.person.as_deref() == Some(person)
        } else {
            !team || self.kind == BackendKind::Echo
        }
    }

    /// The model of a run that acts as `person`, out of `all`: the one that they
    /// chose, else the first one of their own, else the first one that serves
    /// them. Or why there is none.
    pub fn of_person(
        all: &[Backend],
        person: &str,
        team: bool,
        chosen: Option<&str>,
    ) -> Result<Backend, &'static str> {
        let usable = |b: &&Backend| b.serves_person(person, team);
        let found = match chosen {
            Some(id) => match all.iter().find(|b| b.id == id) {
                Some(b) if !usable(&b) && b.is_personal() => {
                    return Err("that model is another person's: choose another model");
                }
                Some(b) if !usable(&b) => return Err(crate::parts::OWN_MODEL),
                found => found,
            },
            None => all
                .iter()
                .filter(usable)
                .find(|b| b.is_personal())
                .or_else(|| all.iter().find(usable)),
        };
        found.cloned().ok_or(match team {
            true => crate::parts::OWN_MODEL,
            false => "add a model first: Settings, My models or Shared models",
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum GitHost {
    Github,
    AzureDevops,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum GitAuth {
    /// A GitHub App connection.
    App,
    /// A personal access token.
    Pat,
    /// A person who signed in to GitHub with the deployment's GitHub App
    /// (`ether_identity::github_user`): always personal. It reaches what both the
    /// person and the app may reach.
    User,
    /// Azure DevOps with Microsoft Entra: no stored secret. Each call uses
    /// an Entra token of the run's acting identity: an agent's Agent ID
    /// agent user for a project run of the agent, the person (their
    /// delegated token) for a personal run. Never the deployment's own
    /// identity. `managed` is the old name (release 0.1.6 had none).
    #[serde(alias = "managed")]
    Entra,
}

/// An owner of repositories on a Git host: an account or an organization.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct GitOwner {
    pub name: String,
    /// For a GitHub App connection: the app's installation on this owner.
    #[serde(default)]
    pub installation: Option<u64>,
}

/// A Git host connection. The token is a separate secret.
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct GitConn {
    pub id: String,
    pub host: GitHost,
    pub auth: GitAuth,
    /// The account name on the host.
    pub login: String,
    /// For Azure DevOps: the organization URL.
    pub org: Option<String>,
    /// The person who owns a personal connection; none for an agent connection.
    pub person: Option<String>,
    /// For a GitHub App connection: the app ID (or client ID). The private
    /// key is the connection's secret. For a person's sign-in with the app:
    /// the client ID.
    #[serde(default)]
    pub app_id: Option<String>,
    /// For a GitHub App connection: its first installation. The one of a
    /// repository's owner is in `owners`.
    #[serde(default)]
    pub installation_id: Option<u64>,
    /// For an Azure DevOps token: the identity ID of its account. The login
    /// is only a display name, which proves nothing.
    #[serde(default)]
    pub account: Option<String>,
    /// The accounts and organizations whose repositories the connection
    /// reaches. None: Ether did not read them yet (a connection of an older
    /// version); it reads them at the first use, or at
    /// `POST /git/{id}/refresh`.
    #[serde(default)]
    pub owners: Option<Vec<GitOwner>>,
    /// For a person's sign-in: GitHub takes it no more (it expired, or the
    /// person revoked it), so the person signs in again.
    #[serde(default)]
    pub ended: bool,
    pub created: u64,
}
obj!(GitConn, "gitconn", sort: created);

/// How Ether signs in to a private feed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum FeedAuth {
    /// A feed that is open in the company's network.
    None,
    /// `Authorization: Bearer <token>`.
    Bearer,
    /// A user name with a password or a token.
    Basic,
}

/// A private package feed (see `ether::private_feeds`). The credential is
/// a separate secret.
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct PrivateFeed {
    pub id: String,
    pub name: String,
    /// One full host name. The feed is on HTTPS, on port 443.
    pub host: String,
    /// Only the paths under this one. None: every path.
    pub path: Option<String>,
    pub auth: FeedAuth,
    /// The user name, for `basic`.
    pub user: Option<String>,
    /// The certificate authority of the feed (PEM). None: the public ones.
    pub ca: Option<String>,
    /// Every run may read the feed, also a personal chat.
    #[serde(default)]
    pub everywhere: bool,
    /// The projects whose runs may read the feed.
    #[serde(default)]
    pub projects: Vec<String>,
    pub created: u64,
}
obj!(PrivateFeed, "privatefeed", sort: created);

/// The current owner-managed state for one public sandbox host.
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct PublicHost {
    pub id: String,
    /// A single full DNS name; no wildcard, scheme, port or path.
    pub host: String,
    /// Older nodes treat this as the all-projects switch. Project grants keep it false.
    pub active: bool,
    /// Projects allowed when `active` is false. Empty means closed.
    #[serde(default)]
    pub projects: Vec<String>,
    /// The person who first allowed the host.
    pub added_by: String,
    pub added_by_name: String,
    pub created: u64,
}
obj!(PublicHost, "publichost", sort: created);

/// One append-only audit record for an owner changing a public host.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum PublicHostAction {
    Allowed,
    Closed,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct PublicHostChange {
    pub id: String,
    pub host: String,
    pub action: PublicHostAction,
    /// `None` means all projects; otherwise the selected project ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    /// The selected project name at the time of the change.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_name: Option<String>,
    pub changed_by: String,
    pub changed_by_name: String,
    pub created: u64,
}
obj!(PublicHostChange, "publichostchange", sort: created);

/// The owner's current choice for one package preset.
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct PublicPreset {
    pub id: String,
    pub preset: String,
    /// Older nodes treat this as the all-projects switch. Project grants keep it false.
    pub enabled: bool,
    /// Projects allowed when `enabled` is false. Empty means closed.
    #[serde(default)]
    pub projects: Vec<String>,
    pub changed_by: String,
    pub changed_by_name: String,
    pub updated: u64,
}
obj!(PublicPreset, "publicpreset", sort: updated);

/// One append-only audit record for an owner changing a package preset.
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct PublicPresetChange {
    pub id: String,
    pub preset: String,
    pub enabled: bool,
    /// `None` means all projects; otherwise the selected project ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    /// The selected project name at the time of the change.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_name: Option<String>,
    pub changed_by: String,
    pub changed_by_name: String,
    pub created: u64,
}
obj!(PublicPresetChange, "publicpresetchange", sort: created);

/// A person's sign-in to GitHub with the deployment's GitHub App. One per
/// person, in the deployment space, so each node can show it. The device
/// code is not here: it stays on the node that polls GitHub.
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct GithubSignIn {
    /// The person.
    pub id: String,
    /// This try. A new one replaces it.
    pub attempt: String,
    pub state: crate::parts::SignInState,
    /// The code that the person enters on GitHub.
    pub user_code: String,
    /// Where the person enters the code.
    pub verification_uri: String,
    /// When the code expires (ms since 1970).
    pub expires_at: u64,
    /// The GitHub login, once signed in.
    pub login: Option<String>,
    /// The person's Git connection, once signed in.
    pub connection: Option<String>,
    pub error: Option<String>,
    pub created: u64,
}
obj!(GithubSignIn, "githubsignin", sort: created);

/// What a [`GithubAppStep`] waits for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GithubAppStepKind {
    /// An owner confirms the new app on GitHub.
    Create,
    /// An owner installs the app of `connection` on GitHub.
    Install,
}

/// An owner is on GitHub, to make or to install this Ether's GitHub App
/// (`ether_connections`). The ID is the SHA-256 of the `state` value.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GithubAppStep {
    pub id: String,
    pub person: String,
    /// The session that started it: only that one may finish it.
    pub session: String,
    pub kind: GithubAppStepKind,
    #[serde(default)]
    pub connection: Option<String>,
    /// Started from the setup list: the person comes back there.
    #[serde(default)]
    pub first_run: bool,
    pub expires: u64,
    pub used: bool,
}
obj!(GithubAppStep, "githubappstep", sort: expires);

/// The node that renews a person's GitHub tokens now. A refresh token works
/// one time, so only one node uses it. The ID is made from the refresh token.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TokenRenewal {
    pub id: String,
    pub created: u64,
}
obj!(TokenRenewal, "tokenrenewal", sort: created);

/// A secret value. The API never returns this kind.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Secret {
    pub id: String,
    pub value: String,
    pub created: u64,
}
obj!(Secret, "secret", sort: created);

// ---- Team and personal spaces ----

/// Who a project's runs act as.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ActsAs {
    Owner { person: String },
    Agent { agent: String },
}

/// What Ether does with the changes at the end of a message: push the branch
/// and open the PR (or update the open one), or keep them in the thread until
/// a person asks for the PR.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum WhenDone {
    #[default]
    OpenPr,
    Keep,
}

/// What the agent chose for the end of this message, with its tools
/// `keep_changes` and `open_pr`; the last call counts.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct EndChoice {
    pub what: WhenDone,
    /// Why the changes stay, in the agent's words.
    #[serde(default)]
    pub reason: Option<String>,
}

/// Changes of a thread that are not on its branch yet.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct KeptChanges {
    /// The agent's reason; none: the project keeps changes until a person
    /// asks.
    #[serde(default)]
    pub reason: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
#[serde(remote = "Self")]
pub struct Project {
    pub id: String,
    pub space: String,
    pub name: String,
    /// For example `BIL`; work item keys start with it.
    pub key: String,
    /// The project's repositories, at most [`MAX_REPOS`]. All are equal: a
    /// sandbox clones each of them, in its own folder.
    pub repos: Vec<ProjectRepo>,
    pub acts_as: ActsAs,
    pub members: Vec<String>,
    pub next_item: u64,
    pub created: u64,
    /// When the project was archived (ms): it is read-only until it is
    /// unarchived. Archived projects are never deleted.
    #[serde(default)]
    pub archived: Option<u64>,
    /// Goes up by one with each save from an edit form. Send it back as
    /// `version` in the PATCH: if the object changed since, the answer is
    /// 409 `changed` with the current object.
    #[serde(default)]
    pub version: u64,
    /// The project's Git route policy. It can only narrow the deployment's.
    #[serde(default)]
    pub git: Option<ProjectGit>,
    /// What the project's runs need of a node (kind, image, labels).
    #[serde(default)]
    pub needs: crate::parts::Needs,
    /// The preferred machine for the project's runs (a node ID).
    #[serde(default)]
    pub prefer_node: Option<String>,
    /// Accounts on the Git host that may start and steer agents, besides the
    /// people who can write to the repository and the people of the project:
    /// GitHub logins, or Azure DevOps sign-in names (see `ether::authors`).
    #[serde(default)]
    pub trusted_authors: Vec<String>,
    /// What happens with the changes at the end of a message.
    #[serde(default)]
    pub when_done: WhenDone,
    /// The setup command and the size of its sandboxes.
    #[serde(default)]
    pub sandbox: crate::sandbox_settings::ProjectSandbox,
    /// What it is for, in a line or two, for the directory of the projects.
    #[serde(default)]
    pub description: String,
    /// Only its members, and the owners of the deployment, find it in the
    /// directory (see `ether::directory`).
    #[serde(default)]
    pub hidden: bool,
    /// Where its work items come from, besides the ones that people add in
    /// Ether (see `ether::work_source`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work_source: Option<WorkSource>,
    /// Whether its agents may start subagents, and how many.
    #[serde(default)]
    pub helpers: ProjectHelpers,
}
obj!(Project, "project", sort: created);
upgraded!(Project);

/// The setting of a project for subagents. The stored/API field names keep
/// their historical helper spelling for compatibility.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ProjectHelpers {
    /// An agent may start subagents: second agents, each with one task and its
    /// own sandbox.
    #[serde(default = "crate::parts::subagents_on")]
    pub on: bool,
    /// How many of them may work at the same time for one thread, 1 to 3.
    /// The deployment's maximum can make it less.
    #[serde(default = "crate::parts::most")]
    pub at_once: u32,
}

impl Default for ProjectHelpers {
    fn default() -> Self {
        Self {
            on: true,
            at_once: crate::parts::MOST,
        }
    }
}

/// The outside tool that a project takes work items from. Ether only reads
/// the items there, and adds comments: the tool stays correct.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct WorkSource {
    /// Only Azure DevOps for now.
    pub host: GitHost,
    /// `project` or `organization/project` on Azure DevOps.
    pub project: String,
    /// Only the items under this area path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub area: Option<String>,
    /// Only the items with this tag.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tag: Option<String>,
}

/// How the last read of a project's [`WorkSource`] went.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct WorkSync {
    /// `ws_<project>`.
    pub id: String,
    /// The last try (ms).
    pub at: u64,
    /// The last good read (ms). None: none yet.
    pub ok: Option<u64>,
    /// Why the last try did not work. The items stay as they were.
    pub error: Option<String>,
    /// The open items of the last good read.
    pub items: u64,
    /// There are more open items than Ether takes.
    pub more: bool,
}
obj!(WorkSync, "worksync", sort: at);

/// The most repositories that a project or a thread can have.
pub const MAX_REPOS: usize = 20;

/// A repository of a project.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ProjectRepo {
    #[serde(default = "github")]
    #[schema(required = true)]
    pub host: GitHost,
    /// `owner/name` on GitHub; `project/repo` or `organization/project/repo`
    /// on Azure DevOps.
    pub name: String,
    pub default_branch: String,
}

/// A repository of a personal thread.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ThreadRepo {
    #[serde(default = "github")]
    #[schema(required = true)]
    pub host: GitHost,
    /// `owner/name` on GitHub; `project/repo` or `organization/project/repo`
    /// on Azure DevOps.
    pub name: String,
}

fn github() -> GitHost {
    GitHost::Github
}

/// The folder of a repository in the workspace: the last part of its name.
pub fn folder_of(name: &str) -> &str {
    name.rsplit('/').next().unwrap_or(name)
}

/// Checks a list of repositories, as a person gave it: at most
/// [`MAX_REPOS`], each a full name, and each with a folder of its own.
pub fn check_repos<'a>(names: impl IntoIterator<Item = &'a str>) -> Result<(), String> {
    let mut seen: Vec<&str> = Vec::new();
    for name in names {
        let folder = folder_of(name);
        if name.split('/').any(|p| p.trim().is_empty()) || !name.contains('/') {
            return Err(format!(
                "\"{name}\" is not a repository: give it as owner/name (on Azure DevOps project/repo, or organization/project/repo)"
            ));
        }
        if folder.starts_with('.') || folder.contains('\\') {
            return Err(format!(
                "{name}: Ether cannot use \"{folder}\" as a folder in the workspace"
            ));
        }
        if let Some(other) = seen
            .iter()
            .find(|o| folder_of(o).to_lowercase() == folder.to_lowercase())
        {
            return Err(match other.eq_ignore_ascii_case(name) {
                true => format!("{name} is in the list two times"),
                false => format!(
                    "{other} and {name} have the same folder name ({folder}): each repository \
                     needs its own folder in the workspace"
                ),
            });
        }
        seen.push(name);
    }
    if seen.len() > MAX_REPOS {
        return Err(format!(
            "{} repositories: the most is {MAX_REPOS}",
            seen.len()
        ));
    }
    Ok(())
}

/// What a project narrows on the Git route of its runs (see
/// `ether::git_route`). Nothing here can widen the deployment's policy.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ProjectGit {
    /// Lower caps than the node's `git_limits`; a higher value has no effect.
    #[serde(default)]
    pub limits: Option<crate::parts::GitLimits>,
    /// More branches that a run may never push, besides the default branch
    /// and the host's protected branches.
    #[serde(default)]
    pub protected: Vec<String>,
}

impl WorkItem {
    /// It is a copy that an outside tool keeps up to date.
    pub fn is_copy(&self) -> bool {
        self.source.as_ref().is_some_and(|s| s.live)
    }
}

impl Thread {
    /// The person who started it; none when its project did.
    pub fn person(&self) -> Option<String> {
        Some(self.created_by.clone()).filter(|p| !p.is_empty())
    }

    /// A run works in it, or waits for a person.
    pub fn works(&self) -> bool {
        matches!(self.state, ThreadState::Running | ThreadState::NeedsYou)
    }
}

impl Project {
    /// The person who made the project: its first member.
    pub fn admin(&self) -> Option<&str> {
        self.members.first().map(String::as_str)
    }

    /// Whether `p` may read and change the project: a member, or the owner of
    /// the deployment.
    pub fn readable_by(&self, p: &Person) -> bool {
        p.owner || self.members.contains(&p.id)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct Agent {
    pub id: String,
    pub space: String,
    pub name: String,
    /// The instructions that every run of the agent gets.
    pub persona: String,
    pub backend: String,
    pub model: String,
    /// The projects that the agent may work on.
    pub projects: Vec<String>,
    pub budget_cents: i64,
    pub spent_cents: i64,
    /// The month of `spent_cents`, as `YYYY-MM`.
    pub month: String,
    /// The kill switch.
    pub stopped: bool,
    /// The month in which the 80% warning went to the Inbox.
    #[serde(default)]
    pub warned: Option<String>,
    pub created: u64,
    /// Goes up by one with each save from an edit form. Send it back as
    /// `version` in the PATCH: if the object changed since, the answer is
    /// 409 `changed` with the current object.
    #[serde(default)]
    pub version: u64,
    /// The agent's Microsoft Entra Agent ID (preview), set by an owner: its
    /// project runs act as its agent user on Azure DevOps. None: such a run
    /// stops and says to set it up.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<AgentIdSetup>,
}

impl Agent {
    /// It used its budget of the month `month` (see
    /// [`crate::util::month_of`]).
    pub fn over_budget(&self, month: &str) -> bool {
        self.month == month && self.spent_cents >= self.budget_cents
    }
}
obj!(Agent, "agent", sort: created);

/// An agent's Microsoft Entra Agent ID: the agent identity of the
/// deployment's blueprint, and the agent user tied to it (one to one). No
/// secret: the deployment's identity proves the blueprint, the blueprint the
/// agent identity, and the agent identity the agent user.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct AgentIdSetup {
    /// The client (app) ID of the agent identity.
    pub identity_client_id: String,
    /// The agent user: its object ID (a GUID) or its user principal name.
    pub user: String,
}

/// Who a sandbox acts as: bound when a run makes its sandbox, kept by the
/// deployment (never in the sandbox), so that any node can look up the
/// identity of sandbox S and mint its token from the deployment's identity
/// (see `ether_identity::sandbox`). The ID is the sandbox name.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SandboxIdentity {
    pub id: String,
    pub run: String,
    pub space: String,
    pub acts_as: ActsAs,
    pub created: u64,
}
obj!(SandboxIdentity, "sandboxid", sort: created);

/// A person's Microsoft account for delegated calls (Azure DevOps): the
/// refresh token of their last Entra sign-in, sealed (AES-256-GCM with the
/// deployment's token key, bound to the person). Kept in the deployment
/// space under the person's ID, because every node holds that space (a
/// member's own space may be held by no node); the API never returns this
/// kind.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MsAccount {
    /// The person's ID.
    pub id: String,
    pub person: String,
    /// The sealed refresh token (base64 of nonce and ciphertext).
    pub sealed: String,
    /// The account's name, for Settings.
    pub account: Option<String>,
    pub updated: u64,
}
obj!(MsAccount, "msaccount", sort: updated);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ThreadState {
    Idle,
    Running,
    NeedsYou,
    Failed,
    Done,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
#[serde(remote = "Self")]
pub struct Thread {
    pub id: String,
    pub space: String,
    pub project: Option<String>,
    /// For a personal thread: the repositories to work on.
    pub repos: Vec<ThreadRepo>,
    pub title: String,
    /// The titles from before each edit, the oldest first. A pull request that
    /// Ether opened under one of them still has its title from Ether.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub past_titles: Vec<String>,
    /// A person's notes about this thread.
    #[serde(default)]
    pub note: String,
    /// Tags shared by readers of this thread.
    #[serde(default)]
    pub tags: Vec<String>,
    /// Current tags that an agent added, rather than a person.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub agent_tags: Vec<String>,
    /// Tags that a person removed after an agent added them. Agents cannot
    /// add these again until a person adds them back.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rejected_agent_tags: Vec<String>,
    /// Plain links saved with this thread.
    #[serde(default)]
    pub links: Vec<ThreadLink>,
    /// The person who started it. Empty when the project did: a schedule or a
    /// trigger of a project that acts as an agent.
    pub created_by: String,
    /// The name of who works in it: an agent, or "Assistant".
    pub worker: String,
    pub state: ThreadState,
    pub run: Option<String>,
    pub work_item: Option<String>,
    /// The newest PR of each repository that the thread changed.
    pub prs: Vec<PrRef>,
    pub created: u64,
    pub updated: u64,
    /// The issue, work item or PR on the Git host that started the thread
    /// (a trigger): Ether comments there, for example with the PR it opened.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<SourceRef>,
    /// A quick chat: a short chat with the Assistant from any page. It is
    /// not in the thread lists, and it closes at `expires` unless the person
    /// keeps it as a thread.
    #[serde(default)]
    pub quick: bool,
    /// For a quick chat: when it closes (ms), 24 h after its last message.
    #[serde(default)]
    pub expires: Option<u64>,
    /// For a quick chat: the page that the person asked from, in words
    /// ("Billing · Work board · 29 items").
    #[serde(default)]
    pub context: Option<String>,
    /// The agent that the person chose for the thread. None: the agent of
    /// its project.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    /// The thread came from another tool: it is history that nobody writes
    /// in (see `ether::import`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub imported: Option<Imported>,
    /// The agent works in a terminal on the person's own computer, not in a
    /// sandbox (see `ether::local_session`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local: Option<LocalSession>,
    /// An Assistant chat started this thread. The private link is stored only
    /// in the chat's space, never here.
    #[serde(default)]
    pub from_chat: bool,
    /// The thread of a subagent: another agent started it, with one task. It
    /// is not in the lists; the thread of that agent shows it (see
    /// `ether::helpers`). The stored/API field name stays `helper` for compatibility.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub helper: Option<HelperOf>,
}

/// A link saved with a thread. Ether does not open it on its own.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ThreadLink {
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

/// Trims and checks thread tags for both people and agents.
pub fn clean_thread_tags(tags: &[String]) -> Result<Vec<String>, String> {
    if tags.len() > 20 {
        return Err("a thread can have at most 20 tags".into());
    }
    let mut clean = Vec::with_capacity(tags.len());
    let mut folded = std::collections::HashSet::new();
    for tag in tags {
        let tag = tag.trim();
        let key = tag.to_lowercase();
        let count = tag.chars().count();
        if count == 0 || count > 40 || tag.contains(char::is_control) {
            return Err("each tag must have 1 to 40 characters".into());
        }
        if !folded.insert(key) {
            return Err("tags must not repeat, without regard to case".into());
        }
        clean.push(tag.to_string());
    }
    Ok(clean)
}

/// One change to a thread's editable details. Notes are never copied here.
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct ThreadEvent {
    pub id: String,
    pub thread: String,
    /// A person ID. Agent events leave this empty and name their worker below.
    pub who: String,
    pub at: u64,
    pub field: String,
    /// The run and worker that made an agent change. Older events have none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub added: Vec<Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub removed: Vec<Value>,
}
obj!(ThreadEvent, "threadevent", parent: thread, sort: at);

/// A subagent, as the thread of its parent shows it. The API type name stays
/// unchanged for compatibility.
#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct HelperInfo {
    /// Its thread.
    pub id: String,
    pub title: String,
    /// The state of its newest run.
    pub state: Option<RunState>,
    pub started: u64,
    /// None while it works.
    pub ended: Option<u64>,
    /// What all its runs cost.
    pub spent_cents: i64,
    /// What it asks its parent now.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub question: Option<String>,
    /// What it does now, or why it failed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub activity: Option<String>,
    /// The files that it changed itself, each with the folder of its
    /// repository. None when it changed no file, or that is not known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub changes: Option<Changes>,
}

/// A thread that another one belongs to.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, ToSchema)]
pub struct ParentThread {
    pub id: String,
    pub title: String,
}

/// For whom a subagent works. The API type name stays unchanged for compatibility.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct HelperOf {
    /// The thread of the agent that started it.
    pub parent: String,
    /// The run there that it works for now. The subagent stops when this run
    /// ends.
    pub parent_run: String,
    /// What its runs before the newest one cost.
    #[serde(default)]
    pub spent_before: i64,
}

/// Where the agent of a local session works.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct LocalSession {
    /// The name of the computer.
    pub computer: String,
    /// The folder where it started.
    pub folder: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    /// The number of the newest connection. An older one may write no more.
    pub conn: u64,
    /// The last sign of life of the terminal.
    pub seen: u64,
    /// The terminal did not end the session. With an old `seen`, it stopped
    /// without a word.
    pub open: bool,
    /// The agent does not run now, but its computer starts it with the next
    /// message.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub asleep: bool,
    /// The agent works now.
    #[serde(default)]
    pub working: bool,
    /// The person may write, answer and stop from the web app while the
    /// terminal is open.
    #[serde(default)]
    pub control: bool,
    /// What the agent asks the person now, in the terminal and in the thread.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub question: Option<LocalQuestion>,
    /// The last question and the last end of a turn that Ether made a
    /// `Notice` for: a request that comes again makes no
    /// second one. Internal: not in the API.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(ignore)]
    pub asked: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(ignore)]
    pub ended: Option<String>,
}

/// A question before an action on the person's computer.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct LocalQuestion {
    pub id: String,
    pub text: String,
    pub options: Vec<String>,
}

/// Where an imported thread came from.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct Imported {
    /// The kind of the source: "Claude Code".
    pub kind: String,
    /// When a person imported it first.
    pub at: u64,
    /// Its ID in the source.
    pub source: String,
    /// The thread that started this one. Such a thread is not in the thread
    /// lists: a tool line of its parent links to it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
}

impl Thread {
    /// Why nobody can continue the thread in Ether, if that is so.
    pub fn read_only(&self) -> Option<&'static str> {
        match &self.helper {
            Some(_) => Some(crate::parts::FOR_ITS_PARENT),
            None => self.imported.as_ref().map(|_| crate::parts::READ_ONLY),
        }
    }

    /// Lists of threads leave it out: a quick chat, the thread of a helper,
    /// or that of a helper in an imported thread.
    pub fn unlisted(&self) -> bool {
        self.quick
            || self.helper.is_some()
            || self.imported.as_ref().is_some_and(|i| i.parent.is_some())
    }
}

/// The parent of every quick chat, so that one list finds them (see
/// `ether_threads::quick`). The parent of a helper is the thread that it works for.
/// Other threads have no parent.
pub const QUICK_PARENT: &str = "quick";

upgraded!(Thread);
impl Obj for Thread {
    const KIND: &'static str = "thread";
    fn id(&self) -> &str {
        &self.id
    }
    fn parent(&self) -> Option<&str> {
        match &self.helper {
            Some(h) => Some(&h.parent),
            None => self.quick.then_some(QUICK_PARENT),
        }
    }
    fn sort(&self) -> i64 {
        self.updated as i64
    }
}

/// A link from an Assistant chat to a thread started from it. Its ID is the
/// destination thread ID, and the object lives only in the source chat's space.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ChatLink {
    pub id: String,
    pub parent: String,
    /// The space of the destination thread.
    pub space: String,
    pub created: u64,
    /// The destination is a copy of this private thread, not a thread started from it.
    #[serde(default)]
    pub copy: bool,
}
obj!(ChatLink, "chatlink", parent: parent, sort: created);

/// A thread that one person archived: it is in that person's own space, under
/// the ID of the thread, so nobody else loses the thread from their lists.
///
/// The mark holds until the thread changes: a new message or a new run makes
/// `updated` of the thread later than `seen`, and the thread is back.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ArchivedThread {
    /// The ID of the thread.
    pub id: String,
    /// The space of the thread.
    pub space: String,
    /// `updated` of the thread when the person archived it.
    pub seen: u64,
    pub at: u64,
}
obj!(ArchivedThread, "archived_thread", sort: at);

impl ArchivedThread {
    /// The mark still holds for `t`.
    pub fn holds(&self, t: &Thread) -> bool {
        self.space == t.space && self.seen >= t.updated && !t.works()
    }
}

/// An issue, work item or PR on a Git host.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct SourceRef {
    pub host: GitHost,
    /// The repository of the project (`owner/name`, or `project/repo` on
    /// Azure DevOps).
    pub repo: String,
    pub kind: EventKind,
    pub number: u64,
    pub url: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum AuthorKind {
    Person,
    Agent,
    System,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct Message {
    pub id: String,
    pub thread: String,
    pub author: AuthorKind,
    pub author_id: String,
    pub author_name: String,
    pub body: String,
    /// Where the person wrote it, for example `phone`.
    pub from: Option<String>,
    /// The ID that the client gave the message, so that a resend of the same
    /// message (after a lost answer) adds nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_id: Option<String>,
    pub created: u64,
    /// In an imported thread: what the agent did after this text.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<crate::parts::ToolLine>,
}
obj!(Message, "message", parent: thread, sort: created);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum RunState {
    Queued,
    Running,
    NeedsInput,
    Paused,
    Done,
    Failed,
    Stopped,
}

impl RunState {
    /// The run works, or waits for a node or an answer.
    pub fn active(self) -> bool {
        matches!(self, Self::Queued | Self::Running | Self::NeedsInput)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Checks {
    None,
    Pending,
    Passed,
    Failed,
}

/// The review decision on a PR, from the latest review of each reviewer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ReviewState {
    /// No approval and no request for changes.
    #[default]
    None,
    Approved,
    /// A reviewer asked for changes; this wins over approvals.
    ChangesRequested,
}

/// How many checks of a PR are in each state, when Ether last read them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct CheckCounts {
    pub passed: u64,
    pub failed: u64,
    /// Checks that wait or run.
    pub running: u64,
    pub total: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct PrRef {
    #[serde(default = "github")]
    pub host: GitHost,
    /// The repository (`owner/name`, or `project/repo` on Azure DevOps).
    /// Empty only for a PR of an older version whose URL does not say it.
    #[serde(default)]
    pub repo: String,
    pub number: u64,
    pub url: String,
    pub title: String,
    pub branch: String,
    /// `open`, `merged` or `closed`.
    pub state: String,
    pub checks: Checks,
    pub failed_checks: Vec<String>,
    pub review_comments: u64,
    /// Comments of people who are not trusted authors, or whom Ether could
    /// not check: they do not go to the agent.
    #[serde(default)]
    pub outside_comments: u64,
    #[serde(default)]
    pub review: ReviewState,
    /// Ether fixes failed checks and review comments by itself.
    pub auto_fix: bool,
    /// The head commit of the PR when Ether last read it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head: Option<String>,
    /// Someone else pushed to the branch (a force push or a new commit that
    /// Ether did not make): the next run starts from the new head.
    #[serde(default)]
    pub outside_push: bool,
    /// The branch is gone from the host: the next run makes a new branch.
    #[serde(default)]
    pub branch_deleted: bool,
    /// The repository is private; none: not known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub private: Option<bool>,
    /// The last time that its failed checks passed again after Ether worked
    /// on them.
    #[serde(default)]
    pub ci_fixed: Option<CiFixed>,
    /// The checks by state. None: Ether did not read them yet, or the PR has
    /// no checks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check_counts: Option<CheckCounts>,
    /// When the PR was merged (ms).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub merged_at: Option<u64>,
}

/// The title and description an agent chose for one repository in a thread,
/// plus the last values Ether successfully wrote to its PR.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PrDescription {
    pub id: String,
    pub thread: String,
    pub host: GitHost,
    pub repo: String,
    pub title: String,
    pub text: String,
    pub updated: u64,
    #[serde(default)]
    pub written_title: Option<String>,
    /// The complete host description, including Ether's footer and marker.
    #[serde(default)]
    pub written_text: Option<String>,
    #[serde(default)]
    pub footer: Option<String>,
    #[serde(default)]
    pub marker_key: Option<String>,
}
obj!(PrDescription, "prdescription", sort: updated);

/// Failed checks of a PR that pass again after fix runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct CiFixed {
    pub at: u64,
    /// How many fix runs it took.
    pub tries: u32,
}

impl PrRef {
    /// Whether it is the PR of this repository.
    pub fn is_of(&self, host: GitHost, name: &str) -> bool {
        self.repo.is_empty() || (self.host == host && self.repo.eq_ignore_ascii_case(name))
    }
}

/// The repository of a PR, from its URL: `…/<owner>/<name>/pull/<n>` or
/// `…/<project>/_git/<repo>/pullrequest/<n>`.
fn repo_of_pr(url: &str) -> Option<(GitHost, String)> {
    let parts: Vec<&str> = url.split('/').filter(|p| !p.is_empty()).collect();
    let [.., a, b, c, kind, _] = parts.as_slice() else {
        return None;
    };
    match *kind {
        "pull" => Some((GitHost::Github, format!("{b}/{c}"))),
        "pullrequest" if *b == "_git" => Some((
            GitHost::AzureDevops,
            format!("{}/{}", decoded(a), decoded(c)),
        )),
        _ => None,
    }
}

/// A part of a URL path with its `%XX` decoded.
fn decoded(s: &str) -> String {
    let mut out = Vec::new();
    let mut rest = s.as_bytes();
    while let [b, tail @ ..] = rest {
        let hex = (*b == b'%')
            .then(|| tail.get(..2))
            .flatten()
            .and_then(|h| std::str::from_utf8(h).ok())
            .and_then(|h| u8::from_str_radix(h, 16).ok());
        match hex {
            Some(x) => {
                out.push(x);
                rest = &tail[2..];
            }
            None => {
                out.push(*b);
                rest = tail;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct PlanItem {
    pub text: String,
    /// `todo`, `doing` or `done`.
    pub state: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, ToSchema)]
pub struct Changes {
    pub files: Vec<FileChange>,
    pub additions: u64,
    pub deletions: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct FileChange {
    pub path: String,
    pub additions: u64,
    pub deletions: u64,
}

/// A sandbox that outlives its run, for the next message of its thread (see
/// `ether::kept`). Its ID is the sandbox's name. Internal: no API has it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeptSandbox {
    pub id: String,
    pub space: String,
    /// Empty: it waits for a message that `person` writes now, and no run
    /// had it yet ([`KeptSandbox::waits`]).
    pub thread: String,
    pub project: Option<String>,
    /// The agent that it acts as; none for a person.
    pub agent: Option<String>,
    /// The person that its runs act for.
    pub person: String,
    /// The run and the lease epoch that made it: its labels and its runner
    /// token say the same.
    pub origin: String,
    pub since: u64,
    pub born: u64,
    /// What it was made with (`ether::kept::print`): a run reuses it only
    /// if its own is equal.
    pub print: String,
    /// The node that holds it while it is idle; empty: any gateway takes it.
    pub node: String,
    /// The run that uses it now; none: it is idle.
    pub run: Option<String>,
    /// The runner answered `ready` for `run`.
    pub ready: bool,
    /// The last runner sequence that the store holds.
    pub acked: u64,
    pub warm_until: u64,
    pub until: u64,
    /// Since when it is idle.
    pub idle: u64,
    #[serde(default)]
    pub version: u64,
}
obj!(KeptSandbox, "kept", parent: thread, sort: born);

impl KeptSandbox {
    /// Whether it was started because its person began to type: it belongs
    /// to no thread and has no rights.
    pub fn waits(&self) -> bool {
        self.thread.is_empty()
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
#[serde(remote = "Self")]
pub struct Run {
    pub id: String,
    pub space: String,
    pub thread: String,
    pub project: Option<String>,
    pub acts_as: ActsAs,
    pub worker: String,
    pub backend: String,
    pub model: String,
    pub state: RunState,
    /// The last committed step.
    pub step: u64,
    pub plan: Vec<PlanItem>,
    /// The node that runs it now, and the session lease.
    pub holder: String,
    pub holder_name: String,
    pub lease_epoch: u64,
    pub lease_until: u64,
    /// The repositories that the run works on: the list of its project (or
    /// of its personal thread) when it started.
    pub repos: Vec<RunRepo>,
    pub spent_cents: i64,
    pub tokens: u64,
    /// How much of the gateway's own count of its model calls is in `tokens`
    /// and `spent_cents` (see `ether::usage`). Internal: not in the API.
    #[serde(default)]
    #[schema(ignore)]
    pub counted: crate::parts::Counted,
    /// What the run waits for, in `needs_input`.
    pub question: Option<Question>,
    pub error: Option<String>,
    /// What the run does now, in a few words.
    pub activity: Option<String>,
    pub started: u64,
    pub updated: u64,
    /// Set by Stop; the node that runs it stops at its next check.
    #[serde(default)]
    pub stop_requested: bool,
    /// The answer to `question`, for the node that runs it.
    #[serde(default)]
    pub answer: Option<String>,
    /// The Pi dialog that waits for the answer.
    #[serde(default)]
    pub ui_request: Option<String>,
    /// The time of the last thread message that the run took in.
    #[serde(default)]
    pub seen_message: u64,
    /// Ether retries a failed run one time by itself.
    #[serde(default)]
    pub retries: u32,
    /// How many fix runs the PR loop made in a row, for all the PRs.
    #[serde(default)]
    pub fix_runs: u32,
    /// What the run needs of the node that takes it (from its project).
    #[serde(default)]
    pub needs: crate::parts::Needs,
    /// The preferred machine (a node ID, from its project): other nodes
    /// wait 5 s before they take the run while it has a free slot.
    #[serde(default)]
    pub prefer_node: Option<String>,
    /// Why no node takes the queued run, for example "Waiting for a node
    /// with: label gpu". The leader of the space writes it.
    #[serde(default)]
    pub waiting: Option<String>,
    /// The run waited on a question past the idle window: its sandbox is
    /// gone and it holds no slot. The answer (or Stop) resumes it on any
    /// node.
    #[serde(default)]
    pub parked: bool,
    /// The name of the run's current sandbox, when it runs through the
    /// runner. A gateway that takes the run while this sandbox still runs
    /// adopts it (design/remote-runner.md, section 14). Internal: not in the
    /// API.
    #[serde(default)]
    #[schema(ignore)]
    pub runner_sandbox: String,
    /// The last model call failed, and the harness tries it again. Kept, so
    /// that a new owner does not take the end of the run for a success.
    #[serde(default)]
    #[schema(ignore)]
    pub model_error: Option<String>,
    /// The highest runner sequence that the run's commits hold: the node
    /// acks the runner only up to it, and a new owner starts from it.
    #[serde(default)]
    #[schema(ignore)]
    pub runner_ack: u64,
    /// What happens with the changes at the end of this message, if not the
    /// project's default.
    #[serde(default)]
    pub end_choice: Option<EndChoice>,
    /// The thread has changes that no push had: a message kept them, in the
    /// repositories with [`RunRepo::kept`]. A
    /// person opens the PR with them later, or a later message ships them.
    #[serde(default)]
    pub kept: Option<KeptChanges>,
    /// The run pushes the kept changes and opens the PR, with no turn of the
    /// model.
    #[serde(default)]
    pub ship_only: bool,
    /// Its number in the project or the personal space: 1, 2, 3. None: a
    /// node of an older version started it (see `ether::progress`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub number: Option<u64>,
    /// What its newest sandbox did before the agent began.
    #[serde(default)]
    pub start: Option<crate::start_steps::Start>,
    /// Why it failed.
    #[serde(default)]
    pub failure: Option<crate::failure::Failure>,
    /// The tries that failed, since a person started or retried it.
    #[serde(default)]
    pub tries: Vec<crate::failure::FailedTry>,
    /// More memory or disk than the project sets, for this thread.
    #[serde(default)]
    pub more_room: Option<crate::sandbox_settings::MoreRoom>,
    /// A command of the agent that gives no output for a long time. It can be
    /// one that never ends. Only while the run is running.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quiet: Option<QuietCommand>,
    /// The run of a subagent: the thread that it works for. It pushes nothing
    /// and tells nobody but its parent (see `ether::helpers`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub helper: Option<String>,
    /// In `needs_input` with no question: the run waits for its subagents.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waits_on: Option<HelperWait>,
    /// A run of a helper that finished: the call that first told its parent.
    /// Internal: not in the API.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(ignore)]
    pub heard: Option<String>,
    /// A command with no output that the parent of this helper heard of.
    /// Internal: not in the API.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(ignore)]
    pub heard_quiet: Option<HeardQuiet>,
    /// The person whose own message started it: they can get a notification
    /// at its end (see [`crate::notice`]). None for a schedule, a trigger, a
    /// helper, and a run that Ether starts. Internal: not in the API.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(ignore)]
    pub starter: Option<String>,
}
obj!(Run, "run", opt_parent: project, sort: started);

/// A command that gives no output for a long time.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct QuietCommand {
    /// The tool call. Internal: not in the API.
    #[schema(ignore)]
    pub call: String,
    /// The first line of the command.
    pub command: String,
    /// When its last output came, or its start.
    pub since: u64,
}

/// The parent of a helper heard of a [`QuietCommand`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HeardQuiet {
    /// The tool call of the helper.
    pub command: String,
    /// The call of the parent that told it first.
    pub by: String,
}

/// A wait of a run for its subagents. The API type and field names stay unchanged for compatibility.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct HelperWait {
    /// The threads of the subagents.
    pub helpers: Vec<String>,
    /// Until all of them finished, not only one.
    #[serde(default)]
    pub all: bool,
}

impl Run {
    /// A new run of `thread` that waits for a node, with nothing behind it.
    pub fn queued(
        id: String,
        thread: &Thread,
        acts_as: ActsAs,
        worker: String,
        backend: String,
        model: String,
        now: u64,
    ) -> Run {
        Run {
            number: None,
            id,
            space: thread.space.clone(),
            thread: thread.id.clone(),
            project: thread.project.clone(),
            acts_as,
            worker,
            backend,
            model,
            state: RunState::Queued,
            step: 0,
            plan: Vec::new(),
            holder: String::new(),
            holder_name: String::new(),
            lease_epoch: 0,
            lease_until: 0,
            repos: Vec::new(),
            spent_cents: 0,
            counted: Default::default(),
            tokens: 0,
            question: None,
            heard: None,
            heard_quiet: None,
            error: None,
            activity: None,
            started: now,
            updated: now,
            stop_requested: false,
            answer: None,
            ui_request: None,
            seen_message: 0,
            retries: 0,
            fix_runs: 0,
            needs: Default::default(),
            prefer_node: None,
            waiting: None,
            parked: false,
            runner_sandbox: String::new(),
            model_error: None,
            runner_ack: 0,
            end_choice: None,
            kept: None,
            ship_only: false,
            start: None,
            failure: None,
            tries: Vec::new(),
            more_room: None,
            helper: thread.helper.as_ref().map(|h| h.parent.clone()),
            quiet: None,
            waits_on: None,
            starter: None,
        }
    }
}
upgraded!(Run);

/// A repository of a run. A patch of one of them does not write the others:
/// see [`one_repo`].
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct RunRepo {
    #[serde(default = "github")]
    #[schema(required = true)]
    pub host: GitHost,
    /// `owner/name` on GitHub; `project/repo` or `organization/project/repo`
    /// on Azure DevOps.
    pub name: String,
    /// Its folder in the workspace.
    pub folder: String,
    /// The base branch; none until the run read it from the host.
    #[serde(default)]
    pub base: Option<String>,
    /// The run branch: the same name in each repository.
    #[serde(default)]
    pub branch: Option<String>,
    #[serde(default)]
    pub pr: Option<PrRef>,
    /// The files that the run changed; none until it changed one.
    #[serde(default)]
    pub changes: Option<Changes>,
    /// Of a subagent: what it changed itself, without the change that it
    /// started with. None when that is not known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub own: Option<Changes>,
    /// It has changes that no push had: a message kept them (see
    /// [`Run::kept`]).
    #[serde(default)]
    pub kept: bool,
    /// The commits of the run branch on the host; none before the first push
    /// (or if an older version pushed it).
    #[serde(default)]
    pub commits: Option<u32>,
    /// The work folder has changes that the branch on the host does not have.
    #[serde(default)]
    pub unpushed: bool,
    /// What it kept (`kept_print` in the runner): a message that changes
    /// nothing of it does not ship it. Internal: not in the API.
    #[serde(default)]
    #[schema(ignore)]
    pub kept_print: Option<String>,
    /// For the PR loop: the head commit whose failed checks were sent back,
    /// and the last review comment sent back.
    #[serde(default)]
    pub fixed_sha: Option<String>,
    #[serde(default)]
    pub seen_comment: u64,
    /// For the PR loop: the fix runs for failed checks since they last
    /// passed.
    #[serde(default)]
    pub ci_tries: u32,
}

impl RunRepo {
    pub fn new(host: GitHost, name: &str, base: Option<String>) -> RunRepo {
        RunRepo {
            host,
            name: name.into(),
            folder: folder_of(name).into(),
            base,
            branch: None,
            pr: None,
            changes: None,
            own: None,
            kept: false,
            commits: None,
            unpushed: false,
            kept_print: None,
            fixed_sha: None,
            seen_comment: 0,
            ci_tries: 0,
        }
    }

    pub fn is(&self, host: GitHost, name: &str) -> bool {
        self.host == host && self.name.eq_ignore_ascii_case(name)
    }

    /// Names the repository in the state of a run, whatever its folder is.
    pub fn key(&self) -> String {
        let host = serde_json::to_value(self.host).unwrap_or_default();
        format!(
            "{}:{}",
            host.as_str().unwrap_or_default(),
            self.name.to_lowercase()
        )
    }

    /// The PR that is open.
    pub fn open_pr(&self) -> Option<&PrRef> {
        self.pr.as_ref().filter(|p| p.state == "open")
    }

    /// The run changed a file in it, or has a PR for it.
    pub fn changed(&self) -> bool {
        self.pr.is_some() || self.changes.as_ref().is_some_and(|c| !c.files.is_empty())
    }
}

/// A patch of a run that changes `fields` of one of its repositories only:
/// the store merges it into that entry of the stored list, so writers of
/// other fields and of other repositories lose nothing.
pub fn one_repo(host: GitHost, name: &str, mut fields: Value) -> Value {
    fields["host"] = json!(host);
    fields["name"] = json!(name);
    json!({"repos": {"set": [fields]}})
}

/// A patch of a thread or a work item that sets the PR of one repository.
pub fn one_pr(pr: &PrRef) -> Value {
    json!({"prs": {"set": [pr]}})
}

/// Merges `set` into the list `list`: each entry into the entry of the same
/// host and repository (its name in `key`), or as a new one.
pub fn merge_set(list: &mut Vec<Value>, key: &str, set: &[Value]) {
    let name = |v: &Value| v[key].as_str().unwrap_or_default().to_lowercase();
    for new in set {
        let there = list.iter_mut().find(|old| {
            // A PR of an older version that does not say its repository.
            (key == "repo" && name(old).is_empty())
                || (old["host"] == new["host"] && name(old) == name(new))
        });
        match (there, new.as_object()) {
            (Some(Value::Object(old)), Some(new)) => {
                old.extend(new.iter().map(|(k, v)| (k.clone(), v.clone())));
            }
            _ => list.push(new.clone()),
        }
    }
}

/// Brings a stored object of an older version to the form of this one: its
/// one repository and its one PR become lists of one. The old fields are
/// used while the new ones are not there; with both there, what a node of an
/// older version changed in the old ones goes into the new ones (see
/// [`both`]).
pub fn upgrade(kind: &str, v: &mut Value) {
    absorb(kind, v);
    let Some(o) = v.as_object_mut() else { return };
    let have = |o: &serde_json::Map<String, Value>, k: &str| o.get(k).is_some_and(Value::is_array);
    let take = |o: &mut serde_json::Map<String, Value>, k: &str| {
        o.remove(k).filter(|x| !x.is_null()).unwrap_or_default()
    };
    match kind {
        "project" if !have(o, "repos") => {
            let (host, name) = (take(o, "host"), take(o, "repo"));
            let base = take(o, "default_branch");
            let list = match name.is_string() {
                true => json!([{"host": host, "name": name, "default_branch": base}]),
                false => json!([]),
            };
            o.insert("repos".into(), list);
        }
        "thread" if !have(o, "repos") => {
            let name = take(o, "repo");
            let list = match name.is_string() {
                true => json!([{"host": GitHost::Github, "name": name}]),
                false => json!([]),
            };
            o.insert("repos".into(), list);
        }
        "run" if !have(o, "repos") => {
            let name = take(o, "repo");
            let mut pr = take(o, "pr");
            let mut list = json!([]);
            let kept = o.get("kept").is_some_and(Value::is_object);
            if let Some(n) = name.as_str() {
                pr_repo(&mut pr);
                // An older run does not say its host: its PR does, and the
                // run reads it from its project when it goes on.
                let host = pr["host"].clone();
                let host = match host.is_null() {
                    true => json!(GitHost::Github),
                    false => host,
                };
                if pr.is_object() {
                    pr["host"] = host.clone();
                    pr["repo"] = name.clone();
                }
                list = json!([{
                    "host": host, "name": n, "folder": folder_of(n),
                    "base": take(o, "base"), "branch": take(o, "branch"),
                    "changes": take(o, "changes"), "kept": kept, "fixed_sha": take(o, "fixed_sha"),
                    "seen_comment": o.remove("seen_comment").unwrap_or(json!(0)), "pr": pr,
                }]);
            }
            o.insert("repos".into(), list);
        }
        _ => {}
    }
    if matches!(kind, "thread" | "workitem") && !have(o, "prs") {
        let mut pr = take(o, "pr");
        pr_repo(&mut pr);
        let list = match pr.is_object() {
            true => json!([pr]),
            false => json!([]),
        };
        o.insert("prs".into(), list);
    }
}

/// The fields of a run in v0.1.7 that are now in the entry of its repository.
const RUN_REPO: [&str; 6] = [
    "base",
    "branch",
    "changes",
    "fixed_sha",
    "seen_comment",
    "pr",
];

/// The fields of v0.1.7 that the list `list` of an object replaced.
pub fn old_fields(kind: &str, list: &str) -> Vec<&'static str> {
    match (kind, list) {
        ("project", "repos") => vec!["host", "repo", "default_branch"],
        ("thread", "repos") => vec!["repo"],
        ("run", "repos") => [&["repo"], &RUN_REPO[..]].concat(),
        ("thread" | "workitem", "prs") => vec!["pr"],
        _ => Vec::new(),
    }
}

/// The lists that replaced fields of v0.1.7.
pub const LISTS: [&str; 2] = ["repos", "prs"];

/// Adds the fields of v0.1.7 to an object or a patch of the new form: its
/// first repository and its first PR. While the nodes are updated one by one,
/// the versions share one store, and each applies the commands with its own
/// code: a node of v0.1.7 finds here what it reads, and changes only these.
/// Remove it (with `absorb`) when no v0.1.7 can be there.
pub fn both(kind: &str, v: &mut Value) {
    for list in LISTS {
        let first = match &v[list] {
            Value::Array(a) => a.first().cloned(),
            Value::Object(o) => o.get("set").and_then(|s| s.get(0)).cloned(),
            _ => continue,
        };
        for f in old_fields(kind, list) {
            let of = match f {
                "repo" => "name",
                f => f,
            };
            match (&first, list) {
                (Some(pr), "prs") => v[f] = pr.clone(),
                (Some(r), _) if r.get(of).is_some() => v[f] = r[of].clone(),
                (None, _) if matches!(f, "repo" | "pr") && kind != "project" => v[f] = Value::Null,
                _ => {}
            }
        }
    }
}

/// Takes the fields of v0.1.7 out of an object that has the new form too. A
/// writer of this version keeps the two equal, so one that differs is the
/// change of an older node: it goes into the first entry.
fn absorb(kind: &str, v: &mut Value) {
    for list in LISTS {
        if !v[list].is_array() {
            continue;
        }
        let mut same = json!({ list: v[list] });
        both(kind, &mut same);
        for f in old_fields(kind, list) {
            let Some(mut old) = v.as_object_mut().and_then(|o| o.remove(f)) else {
                continue;
            };
            if old.is_null() || old == same[f] {
                continue;
            }
            if f == "pr" {
                pr_repo(&mut old);
            }
            let all = v[list].as_array_mut().expect("a list");
            match (list, f, all.first_mut()) {
                ("prs", ..) => merge_set(all, "repo", &[old]),
                (_, "pr", Some(r)) if r["pr"]["number"] == old["number"] => {
                    if let (Some(to), Value::Object(from)) = (r["pr"].as_object_mut(), old) {
                        to.extend(from);
                    }
                }
                (_, "repo", Some(r)) => r["name"] = old,
                (_, f, Some(r)) => r[f] = old,
                _ => {}
            }
        }
    }
}

/// Gives a PR of an older version its repository, from its URL.
fn pr_repo(pr: &mut Value) {
    if pr.is_object()
        && !pr["repo"].is_string()
        && let Some((host, name)) = repo_of_pr(pr["url"].as_str().unwrap_or_default())
    {
        pr["host"] = json!(host);
        pr["repo"] = json!(name);
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct Question {
    pub text: String,
    pub options: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum StepKind {
    Setup,
    Model,
    Tool,
    Question,
    Answer,
    Steer,
    Push,
    Pr,
    Checks,
    Review,
    Note,
    Error,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct Step {
    pub id: String,
    pub run: String,
    pub seq: u64,
    pub kind: StepKind,
    pub title: String,
    pub detail: Option<String>,
    /// The whole shell command of the step (the title has its start), cut at
    /// 4,000 characters. None for other steps, and for those of an older
    /// version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    pub node: String,
    pub created: u64,
}
obj!(Step, "step", parent: run, sort: seq);

/// The audit record of one call on the model gateway (see
/// `ether::gateway`). Never a header or a body: only what was called, how
/// big the request was, and how it ended.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct GatewayCall {
    pub id: String,
    pub run: String,
    /// The number of the call in its run, from 1.
    pub seq: u64,
    /// The backend kind of the run.
    pub kind: BackendKind,
    /// The path after the run token, for example `v1/messages`, as the
    /// sandbox sent it (cut at 200 characters).
    pub path: String,
    pub request_bytes: u64,
    /// The HTTP status of the answer: the upstream's, or the gateway's own
    /// (403 a path that is not allowed, 413 too big, 429 over the limit).
    pub status: u16,
    /// From the call to the answer's headers (a stream goes on after it).
    pub ms: u64,
    /// The part of `ms` in which the call waited for the model's rate limit.
    #[serde(default)]
    pub waited_ms: u64,
    /// The model that the call asked for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// The usage as the provider's answer told it, once the answer ended
    /// (see `ether::usage`). None: it told none, the call failed, or the
    /// record is of an older version. New input, without the cached part.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_tokens: Option<u64>,
    /// Input from the provider's cache.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_read_tokens: Option<u64>,
    /// Input that the provider put in its cache.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write_tokens: Option<u64>,
    /// The cost at list prices, in millionths of a US dollar.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_micros: Option<u64>,
    pub created: u64,
}
obj!(GatewayCall, "gwcall", parent: run, sort: seq);

impl GatewayCall {
    /// All tokens of the call, as far as the provider told them.
    pub fn tokens(&self) -> u64 {
        [
            self.input_tokens,
            self.output_tokens,
            self.cache_read_tokens,
            self.cache_write_tokens,
        ]
        .into_iter()
        .flatten()
        .fold(0, u64::saturating_add)
    }
}

/// The audit record of one call on the Git route (see
/// `ether::git_route`). Never a header or a body: the service, the ref
/// updates of a push, the bytes each way and how it ended.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct GitCall {
    pub id: String,
    pub run: String,
    /// The lease epoch of the run that opened the route.
    pub epoch: u64,
    /// The number of the Git call in its run, from 1.
    pub seq: u64,
    /// `refs` (the ref list, `info/refs`), `fetch` (`git-upload-pack`) or
    /// `push` (`git-receive-pack`).
    pub op: String,
    /// `upload-pack` or `receive-pack`.
    pub service: String,
    /// The repository as the sandbox names it: `<host>/<owner>/<repo>`.
    pub repo: String,
    /// For a push: each ref update as `<old> <new> <ref>`.
    #[serde(default)]
    pub refs: Vec<String>,
    /// The request body, as far as it was read.
    pub bytes_in: u64,
    /// The answer body, as far as it was sent.
    pub bytes_out: u64,
    /// The HTTP status of the answer.
    pub status: u16,
    /// How it ended: `ok`; for a push the report of the host (`ok <ref>`,
    /// `ng <ref> <why>`); `refused: <why>` when the route refused it; `cut:
    /// <why>` when a stream went over its cap or broke.
    pub result: String,
    /// From the call to the end of the answer's stream.
    pub ms: u64,
    pub created: u64,
}
obj!(GitCall, "gitcall", parent: run, sort: seq);

/// The audit record of one sandbox connection through the egress layer
/// (see `ether::egress_gw`): the target, how it went and the bytes each
/// way. Never a header or a body. A call on a ruled host's Git path also
/// leaves its [`GitCall`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct EgressCall {
    pub id: String,
    pub run: String,
    /// The number of the connection in its run, from 1.
    pub seq: u64,
    pub host: String,
    pub port: u16,
    /// `ruled` (TLS terminated, the gateway added the credential), `pass`
    /// (a tunnel, not decrypted) or `http` (plain HTTP).
    pub mode: String,
    /// `ok…`, `refused: <why>` or `cut: <why>`.
    pub result: String,
    pub bytes_up: u64,
    pub bytes_down: u64,
    pub created: u64,
}
obj!(EgressCall, "egresscall", parent: run, sort: seq);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ItemState {
    Todo,
    Doing,
    Review,
    Done,
}

/// Who a work item goes to.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Assignee {
    Agent { agent: String },
    Person { person: String },
}

/// The item in the outside tool that a work item is a copy of.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ItemSource {
    pub host: GitHost,
    /// As in [`WorkSource::project`].
    pub project: String,
    pub number: u64,
    pub url: String,
    /// Its type there, for example "Bug".
    pub kind: String,
    /// Its state there, in the words of the tool.
    pub state: String,
    /// The state of Ether that this one is.
    pub column: ItemState,
    /// Who has it there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assigned_to: Option<String>,
    /// Ether keeps the copy up to date, so its title, text and state are
    /// changed there only. False: the item is gone there, or the project
    /// takes no more items from there. Then it is an item of Ether.
    pub live: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
#[serde(remote = "Self")]
pub struct WorkItem {
    pub id: String,
    pub project: String,
    /// For example `BIL-212`.
    pub key: String,
    pub title: String,
    pub body: String,
    pub state: ItemState,
    pub thread: Option<String>,
    /// The newest PR of each repository that its threads changed.
    pub prs: Vec<PrRef>,
    pub created: u64,
    pub updated: u64,
    /// Goes up by one with each save from an edit form. Send it back as
    /// `version` in the PATCH: if the object changed since, the answer is
    /// 409 `changed` with the current object.
    #[serde(default)]
    pub version: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assignee: Option<Assignee>,
    /// The person who added it. None: it is from before Ether kept this.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_by: Option<String>,
    /// The item in the outside tool that this one is a copy of.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<ItemSource>,
}
obj!(WorkItem, "workitem", parent: project, sort: updated);
upgraded!(WorkItem);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum InboxKind {
    /// A run asks a question.
    Question,
    /// A PR is ready for review.
    Review,
    /// A run failed and needs a decision.
    Failed,
    /// An agent reached 80% or 100% of its budget.
    Budget,
    /// Schedules and events while Ether was paused.
    Paused,
    /// A node certificate ends soon. It closes by itself when the node has
    /// a new one (see `ether_operations::certs`).
    Certificate,
    /// An outside effect (a PR, a comment) failed on every try. Retry
    /// tries it again. Or, with `about`, something that the person must
    /// correct (see [`ProblemAbout`]).
    Problem,
    /// A person asks to join a project, or the answer to that (see
    /// `ether::directory`).
    Join,
}

/// What is wrong, for an item that closes by itself (see
/// `ether::problems`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ProblemCause {
    /// The Git host refuses a Git connection: connect it again.
    GitConnection,
    /// A model's service refuses the login or the key.
    ModelSignIn,
    /// An owner stopped the agent: resume it.
    AgentStopped,
    /// The agent used its budget of the month: raise the budget.
    BudgetUsed,
    /// A private package feed refuses its credential: give a new one.
    PackageFeed,
}

/// The problem of an Inbox item: the client shows its main action.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ProblemAbout {
    pub cause: ProblemCause,
    /// The ID of the Git connection, the model, the agent or the feed.
    pub subject: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct InboxItem {
    pub id: String,
    pub space: String,
    pub kind: InboxKind,
    pub project: Option<String>,
    pub thread: Option<String>,
    pub run: Option<String>,
    /// The agent it is about: the agent of a budget item, or the agent that
    /// the run acts as. None for older items and for runs of a person.
    #[serde(default)]
    pub agent: Option<String>,
    /// The person it is for; none means every member.
    pub person: Option<String>,
    pub title: String,
    pub body: String,
    pub options: Vec<String>,
    pub answer: Option<String>,
    pub resolved: Option<u64>,
    pub snoozed_until: Option<u64>,
    pub created: u64,
    /// For a problem: the key of the effect in the outbox of the space.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effect: Option<String>,
    /// For an item that closes by itself when its cause is gone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub about: Option<ProblemAbout>,
    /// For a request to join a project: the person who asks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asker: Option<String>,
    /// When it went out as a notification (see `ether::push`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pushed: Option<u64>,
    /// For a Review item: whether the PR loop resolved it. `None` is an old
    /// item that has not gone through the one-time backfill yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(ignore)]
    pub resolved_by_pr: Option<bool>,
}
obj!(InboxItem, "inbox", sort: created);

// ---- Schedules and event triggers (team space) ----

/// What a schedule does when Ether was paused at one or more of its times.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum MissedRun {
    /// One run when Ether is back, for all missed times together.
    #[default]
    RunOnce,
    /// No run now; the next scheduled time runs as usual.
    Skip,
    /// One run if the latest missed time is newer than `within_ms`, else skip.
    RunIfLate { within_ms: u64 },
    /// One run for each missed time, the latest `cap` of them.
    RunEach { cap: u32 },
}

/// A schedule of a project: a new thread with `task` every `every_ms`.
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct Schedule {
    pub id: String,
    pub space: String,
    pub project: String,
    pub name: String,
    /// The first message of each run's thread.
    pub task: String,
    /// The time between two runs, in ms.
    pub every_ms: u64,
    /// The next time it is due, in ms.
    pub next: u64,
    pub missed: MissedRun,
    /// The person who added it. In a project that acts as an agent this is
    /// only a note: its runs start as the agent. In a personal project they
    /// start as this person.
    pub created_by: String,
    /// The scheduled time of the last run.
    pub last_run: Option<u64>,
    pub created: u64,
}
obj!(Schedule, "schedule", parent: project, sort: created);

/// What an event trigger does with an event that Ether sees late (it came
/// in while Ether was paused).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum LateEvent {
    #[default]
    DeliverLate,
    DropOlderThan {
        ms: u64,
    },
}

/// The events that a trigger can start a run for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum EventKind {
    /// A new issue on GitHub, or a new work item on Azure DevOps.
    Issue,
    /// A new pull request.
    PullRequest,
}

/// An event trigger of a project: a new thread with `task` for each new
/// event of the kind `on` in the project's repository.
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct Trigger {
    pub id: String,
    pub space: String,
    pub project: String,
    pub name: String,
    pub on: EventKind,
    pub task: String,
    pub late: LateEvent,
    pub created_by: String,
    pub created: u64,
}
obj!(Trigger, "trigger", parent: project, sort: created);

/// A new issue, work item or PR that would start a run, from an author who
/// is not trusted: it waits for a person of the project, who starts it by
/// hand or dismisses it. It stays after that, so it does not come back.
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct OutsideItem {
    pub id: String,
    pub space: String,
    pub project: String,
    /// The event's ID, for example `github:o/r:issue:7`.
    pub event: String,
    pub on: EventKind,
    pub number: u64,
    pub title: String,
    /// The text as Ether read it first. A run that starts by hand gets this
    /// text, not a later edit.
    pub body: String,
    pub url: String,
    /// The author's account on the Git host.
    pub author: String,
    /// The author's identity ID on Azure DevOps.
    #[serde(default)]
    pub author_id: String,
    /// Ether could not check the author yet: it asks again, and starts the
    /// run if the author is trusted.
    pub unchecked: bool,
    /// When it happened on the host, in ms.
    pub at: u64,
    pub created: u64,
    /// When it was started or dismissed.
    pub resolved: Option<u64>,
    /// The threads that it started.
    #[serde(default)]
    pub threads: Vec<String>,
}
impl OutsideItem {
    /// Whether it waits for a person.
    pub fn waits(&self) -> bool {
        self.resolved.is_none() && !self.unchecked
    }
}

obj!(OutsideItem, "outside", parent: project, sort: created);

/// The time up to which Ether has all events of a repository of a project
/// (ID `wm_<project>_<host>:<repository>`; `wm_<project>` is one of an older
/// version, for the one repository that the project had).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Watermark {
    pub id: String,
    pub at: u64,
    /// When the repository came into the list of the project; its events
    /// from before start nothing.
    #[serde(default)]
    pub from: u64,
}
obj!(Watermark, "watermark", sort: at);

/// The ID of the watermark of a repository of a project.
pub fn watermark_id(project: &str, host: GitHost, name: &str) -> String {
    format!("wm_{project}_{}", RunRepo::new(host, name, None).key())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_subagent_settings_default_on_and_explicit_off_stays_off() {
        let person: Person = serde_json::from_value(json!({
            "id":"p1", "name":"Sam", "email":null, "owner":false,
            "space":"me-1", "created":1
        }))
        .unwrap();
        assert!(person.helpers);
        assert!(!person.list_subagents);
        let off: Person = serde_json::from_value(json!({
            "id":"p1", "name":"Sam", "email":null, "owner":false,
            "space":"me-1", "created":1, "helpers":false
        }))
        .unwrap();
        assert!(!off.helpers);
        assert!(!off.list_subagents);

        let enabled: Person = serde_json::from_value(json!({
            "id":"p1", "name":"Sam", "email":null, "owner":false,
            "space":"me-1", "created":1, "list_subagents":true
        }))
        .unwrap();
        assert!(enabled.list_subagents);

        let missing: ProjectHelpers = serde_json::from_value(json!({})).unwrap();
        assert!(missing.on);
        let off: ProjectHelpers = serde_json::from_value(json!({"on":false})).unwrap();
        assert!(!off.on);
    }

    #[test]
    fn legacy_public_choices_keep_project_grants_closed() {
        #[derive(Deserialize)]
        struct OldHost {
            active: bool,
        }
        #[derive(Deserialize)]
        struct OldPreset {
            enabled: bool,
        }

        let old_host: PublicHost = serde_json::from_value(json!({
            "id":"ph_old", "host":"packages.example.test", "active":true,
            "added_by":"owner", "added_by_name":"Owner", "created":1
        }))
        .unwrap();
        assert!(old_host.active);
        assert!(old_host.projects.is_empty());

        let scoped_host: PublicHost = serde_json::from_value(json!({
            "id":"ph_new", "host":"packages.example.test", "active":false, "projects":["p_1"],
            "added_by":"owner", "added_by_name":"Owner", "created":1
        }))
        .unwrap();
        let old_host: OldHost =
            serde_json::from_value(serde_json::to_value(scoped_host).unwrap()).unwrap();
        assert!(!old_host.active);

        let scoped_preset: PublicPreset = serde_json::from_value(json!({
            "id":"pp_new", "preset":"npm", "enabled":false, "projects":["p_1"],
            "changed_by":"owner", "changed_by_name":"Owner", "updated":1
        }))
        .unwrap();
        let old_preset: OldPreset =
            serde_json::from_value(serde_json::to_value(scoped_preset).unwrap()).unwrap();
        assert!(!old_preset.enabled);
    }

    fn pr_json(url: &str) -> Value {
        json!({
            "number": 7, "url": url, "title": "t", "branch": "ether/x", "state": "open",
            "checks": "passed", "failed_checks": [], "review_comments": 0, "auto_fix": true
        })
    }

    /// A person's own model goes first. A team shares none for a personal run.
    #[test]
    fn a_run_of_a_person_gets_a_model_that_serves_them() {
        let model = |id: &str, person: Option<&str>| -> Backend {
            serde_json::from_value(json!({
                "id": id, "name": id, "kind": "openai_compatible", "models": ["m"],
                "default_model": "m", "person": person, "has_secret": true, "created": 1
            }))
            .unwrap()
        };
        let all = [
            model("shared", None),
            model("bens", Some("ben")),
            model("anas", Some("ana")),
        ];
        let of = |person: &str, team: bool, chosen: Option<&str>| {
            Backend::of_person(&all, person, team, chosen).map(|b| b.id)
        };
        assert_eq!(of("ana", false, None).unwrap(), "anas");
        assert_eq!(of("cleo", false, None).unwrap(), "shared");
        assert_eq!(of("ana", false, Some("shared")).unwrap(), "shared");
        assert!(of("ana", false, Some("bens")).is_err());
        assert!(of("ana", false, Some("gone")).is_err());
        assert_eq!(of("ana", true, None).unwrap(), "anas");
        for chosen in [None, Some("shared")] {
            assert_eq!(of("cleo", true, chosen), Err(crate::parts::OWN_MODEL));
        }
    }

    /// What an older version stored loads with a list of one.
    #[test]
    fn a_project_a_thread_a_run_and_a_work_item_of_an_older_version_load() {
        let p: Project = serde_json::from_value(json!({
            "id": "p1", "space": "s1", "name": "Notes", "key": "NOT", "host": "azure_devops",
            "repo": "My Project/app", "default_branch": "dev",
            "acts_as": {"kind": "agent", "agent": "ag1"},
            "members": ["ana"], "next_item": 1, "created": 1
        }))
        .unwrap();
        assert_eq!(
            p.repos,
            [ProjectRepo {
                host: GitHost::AzureDevops,
                name: "My Project/app".into(),
                default_branch: "dev".into(),
            }]
        );
        // The new form has only the new fields, and reads back the same.
        let v = serde_json::to_value(&p).unwrap();
        assert!(v.get("repo").is_none() && v.get("host").is_none());
        let again: Project = serde_json::from_value(v).unwrap();
        assert_eq!(again.repos, p.repos);

        let thread = |repo: Value, pr: Value| -> Thread {
            serde_json::from_value(json!({
                "id": "t1", "space": "s1", "project": null, "repo": repo, "title": "t",
                "created_by": "ana", "worker": "Assistant", "state": "idle", "run": null,
                "work_item": null, "pr": pr, "created": 1, "updated": 1
            }))
            .unwrap()
        };
        let t = thread(json!("o/r"), pr_json("https://github.com/o/r/pull/7"));
        assert!(
            !t.from_chat,
            "an old record defaults to no Assistant source"
        );
        assert_eq!(t.note, "");
        assert!(t.tags.is_empty() && t.links.is_empty());
        assert!(t.past_titles.is_empty());
        assert_eq!(t.repos[0].name, "o/r");
        assert_eq!(
            (t.prs[0].host, t.prs[0].repo.as_str()),
            (GitHost::Github, "o/r")
        );
        let t = thread(
            Value::Null,
            pr_json("https://dev.azure.com/acme/My%20Project/_git/app/pullrequest/7"),
        );
        assert!(t.repos.is_empty());
        assert_eq!(
            (t.prs[0].host, t.prs[0].repo.as_str()),
            (GitHost::AzureDevops, "My Project/app")
        );
        assert!(thread(Value::Null, Value::Null).prs.is_empty());

        let run = |repo: Value| {
            json!({
                "id": "r1", "space": "s1", "thread": "t1", "project": "p1",
                "acts_as": {"kind": "agent", "agent": "ag1"}, "worker": "Dev", "backend": "b",
                "model": "m", "state": "done", "step": 4, "plan": [], "holder": "",
                "holder_name": "", "lease_epoch": 1, "lease_until": 0, "repo": repo,
                "base": "main", "branch": "ether/x", "pr": pr_json("https://github.com/o/r/pull/7"),
                "changes": {"files": [], "additions": 1, "deletions": 2}, "spent_cents": 0,
                "tokens": 0, "question": null, "error": null, "activity": null, "started": 1,
                "updated": 1, "fixed_sha": "abc", "seen_comment": 9, "fix_runs": 2
            })
        };
        let r: Run = serde_json::from_value(run(json!("o/r"))).unwrap();
        let [x] = r.repos.as_slice() else { panic!() };
        assert_eq!((x.name.as_str(), x.folder.as_str()), ("o/r", "r"));
        assert_eq!(x.base.as_deref(), Some("main"));
        assert_eq!(x.branch.as_deref(), Some("ether/x"));
        assert_eq!(x.pr.as_ref().unwrap().repo, "o/r");
        assert_eq!(x.changes.as_ref().unwrap().deletions, 2);
        assert_eq!(
            (x.fixed_sha.as_deref(), x.seen_comment, r.fix_runs),
            (Some("abc"), 9, 2)
        );
        assert!(!x.kept);
        let mut old = run(json!("o/r"));
        old["kept"] = json!({"reason": "Not yet"});
        let r: Run = serde_json::from_value(old).unwrap();
        assert!(r.repos[0].kept && r.kept.is_some());
        let r: Run = serde_json::from_value(run(Value::Null)).unwrap();
        assert!(r.repos.is_empty());

        let w: WorkItem = serde_json::from_value(json!({
            "id": "w1", "project": "p1", "key": "NOT-1", "title": "t", "body": "",
            "state": "review", "thread": "t1", "created": 1, "updated": 1,
            "pr": pr_json("https://github.com/o/r/pull/7")
        }))
        .unwrap();
        assert_eq!(w.prs[0].repo, "o/r");
    }

    /// An update, one node at a time: v0.1.7 reads what this version wrote,
    /// each changes its own form, and the other sees it.
    #[test]
    fn a_node_of_v0_1_7_and_this_one_work_on_the_same_objects() {
        use crate::model::merge_obj;
        // What a leader of v0.1.7 does with a patch: it knows no `set`.
        let old_merge = crate::model::merge;
        let patch = |mut p: Value| {
            both("run", &mut p);
            p
        };
        let entry = json!({"host": "github", "name": "o/r", "folder": "r", "base": null,
            "branch": null, "pr": null, "changes": null, "kept": false, "fixed_sha": null,
            "seen_comment": 0});
        let new = patch(json!({"id": "r1", "repos": [entry]}));
        assert_eq!(new["repo"], "o/r");

        // This version leads: the fields of an older node go into the entry,
        // and those of a newer patch win over the old form that is there.
        let mut run = new.clone();
        merge_obj(
            "run",
            &mut run,
            &json!({"branch": "ether/x", "changes": {"additions": 1}}),
        );
        assert_eq!(run["repos"][0]["branch"], "ether/x");
        let set = one_repo(GitHost::Github, "o/r", json!({"changes": {"additions": 2}}));
        merge_obj("run", &mut run, &patch(set.clone()));
        assert_eq!(
            (&run["changes"]["additions"], &run["branch"]),
            (&json!(2), &json!("ether/x"))
        );
        upgrade("run", &mut run);
        assert_eq!(run["repos"][0]["changes"]["additions"], 2);
        assert_eq!(run["repos"][0]["branch"], "ether/x");
        assert!(run.get("repo").is_none() && run.get("changes").is_none());

        // v0.1.7 leads: nothing of the patch is lost.
        let mut run = new;
        old_merge(&mut run, &json!({"branch": "ether/x"}));
        old_merge(&mut run, &patch(set));
        upgrade("run", &mut run);
        assert_eq!(run["repos"][0]["name"], "o/r");
        assert_eq!(run["repos"][0]["branch"], "ether/x");
        assert_eq!(run["repos"][0]["changes"]["additions"], 2);

        // The PR of a thread: v0.1.7 updates it, and does not know its host.
        let mut thread = json!({"id": "t1", "repos": [], "prs": [
            {"host": "github", "repo": "o/r", "number": 7, "state": "open", "outside_comments": 3}]});
        both("thread", &mut thread);
        assert_eq!(
            (&thread["repo"], &thread["pr"]["number"]),
            (&Value::Null, &json!(7))
        );
        old_merge(
            &mut thread,
            &json!({"pr": {"number": 7, "state": "merged",
            "url": "https://github.com/o/r/pull/7"}}),
        );
        upgrade("thread", &mut thread);
        assert_eq!(thread["prs"].as_array().unwrap().len(), 1);
        assert_eq!(
            (
                &thread["prs"][0]["state"],
                &thread["prs"][0]["outside_comments"]
            ),
            (&json!("merged"), &json!(3))
        );

        // A project must have its one repository for v0.1.7 to read it.
        let mut p = json!({"repos": [{"host": "github", "name": "o/r", "default_branch": "main"}]});
        both("project", &mut p);
        assert_eq!(
            (&p["host"], &p["repo"], &p["default_branch"]),
            (&json!("github"), &json!("o/r"), &json!("main"))
        );
    }

    /// Writers of one repository, and of other fields of it, lose nothing.
    #[test]
    fn a_patch_of_one_entry_keeps_the_others() {
        let mut list = vec![
            json!({"host": "github", "name": "o/a", "branch": "x"}),
            json!({"host": "github", "name": "o/b", "branch": "x"}),
        ];
        merge_set(
            &mut list,
            "name",
            &[json!({"host": "github", "name": "O/B", "base": "dev"})],
        );
        assert_eq!(list.len(), 2);
        assert_eq!(
            (&list[1]["branch"], &list[1]["base"]),
            (&json!("x"), &json!("dev"))
        );
        merge_set(
            &mut list,
            "name",
            &[json!({"host": "azure_devops", "name": "o/b"})],
        );
        assert_eq!(list.len(), 3);
        // The PR of an older version, with no repository.
        let mut prs = vec![json!({"number": 1})];
        merge_set(
            &mut prs,
            "repo",
            &[json!({"host": "github", "repo": "o/a", "number": 2})],
        );
        assert_eq!(prs, [json!({"host": "github", "repo": "o/a", "number": 2})]);
    }

    #[test]
    fn a_list_with_equal_folders_or_too_many_repositories_is_refused() {
        assert!(check_repos(["o/app", "o/web"]).is_ok());
        assert!(check_repos([]).is_ok());
        let e = check_repos(["acme/app", "o/web", "other/App"]).unwrap_err();
        assert!(e.contains("acme/app") && e.contains("other/App"), "{e}");
        assert!(
            check_repos(["o/app", "O/app"])
                .unwrap_err()
                .contains("two times")
        );
        for bad in ["app", "o/", "/app", "o/.ether", "o/..", "o/.git"] {
            assert!(check_repos([bad]).is_err(), "{bad}");
        }
        let many: Vec<String> = (0..21).map(|i| format!("o/r{i}")).collect();
        assert!(check_repos(many[..20].iter().map(String::as_str)).is_ok());
        let e = check_repos(many.iter().map(String::as_str)).unwrap_err();
        assert!(e.contains("20"), "{e}");
    }

    #[test]
    fn older_objects_read_with_the_new_fields_defaulted() {
        let pr: PrRef = serde_json::from_value(json!({
            "number": 7, "url": "u", "title": "t", "branch": "b", "state": "open",
            "checks": "passed", "failed_checks": [], "review_comments": 0, "auto_fix": true
        }))
        .unwrap();
        assert_eq!(pr.review, ReviewState::None);
        let item: InboxItem = serde_json::from_value(json!({
            "id": "ib-1", "space": "default", "kind": "budget", "project": null,
            "thread": null, "run": null, "person": null, "title": "t", "body": "b",
            "options": [], "answer": null, "resolved": null, "snoozed_until": null,
            "created": 1
        }))
        .unwrap();
        assert_eq!(item.agent, None);
        assert_eq!(item.resolved_by_pr, None);
        let old_thread: Thread = serde_json::from_value(json!({
            "id": "th-old", "space": "default", "project": null, "repos": [],
            "title": "Old thread", "created_by": "p1", "worker": "Assistant",
            "state": "idle", "run": null, "work_item": null, "prs": [],
            "created": 1, "updated": 1, "tags": ["Review"]
        }))
        .unwrap();
        assert!(old_thread.agent_tags.is_empty());
        assert!(old_thread.rejected_agent_tags.is_empty());
        let old_event: ThreadEvent = serde_json::from_value(json!({
            "id": "ev-old", "thread": "th-old", "who": "p1", "at": 1,
            "field": "tags", "added": ["Review"], "removed": []
        }))
        .unwrap();
        assert_eq!(old_event.run, None);
        assert_eq!(old_event.worker, None);
        assert_eq!(
            serde_json::to_value(ReviewState::ChangesRequested).unwrap(),
            json!("changes_requested")
        );
    }

    #[test]
    fn policies_have_a_tagged_shape() {
        assert_eq!(
            serde_json::to_value(MissedRun::RunIfLate { within_ms: 5 }).unwrap(),
            json!({"kind": "run_if_late", "within_ms": 5})
        );
        assert_eq!(MissedRun::default(), MissedRun::RunOnce);
        assert_eq!(
            serde_json::from_value::<LateEvent>(json!({"kind": "deliver_late"})).unwrap(),
            LateEvent::DeliverLate
        );
    }
}
