//! The objects of the app. They are stored in the space files (see
//! [`crate::model`]) and they are the types of the HTTP API.
//!
//! Secrets are never in these objects: they are objects of kind `secret`,
//! which the API never returns.

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::model::Obj;

macro_rules! obj {
    ($t:ty, $kind:literal, parent: $p:ident, sort: $s:ident) => {
        impl Obj for $t {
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
        impl Obj for $t {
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
        impl Obj for $t {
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

/// The OpenID Connect provider that people sign in with (one object, ID
/// `oidc`). The client secret, if any, is the secret `oidc`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct OidcProvider {
    pub id: String,
    /// The name on the sign-in button, for example `Google`.
    pub name: String,
    /// The issuer URL, exactly as the provider's discovery document gives it.
    pub issuer: String,
    pub client_id: String,
    pub has_secret: bool,
    pub created: u64,
    /// Goes up by one with each save from an edit form. Send it back as
    /// `version` in the PATCH: if the object changed since, the answer is
    /// 409 `changed` with the current object.
    #[serde(default)]
    pub version: u64,
}
obj!(OidcProvider, "oidc", sort: created);

/// A sign-in that went to the provider and has not come back yet. The ID is
/// the SHA-256 of the `state` value; the browser holds `state` in a cookie.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct OidcLogin {
    pub id: String,
    pub nonce: String,
    /// The PKCE code verifier.
    pub verifier: String,
    /// The SHA-256 of a claim code (an owner code or an invite) to use if
    /// the subject is not linked yet.
    pub claim: Option<String>,
    /// A signed-in person who links this sign-in to themselves.
    pub link_person: Option<String>,
    pub expires: u64,
    pub used: bool,
}
obj!(OidcLogin, "oidclogin", sort: expires);

/// A person's OIDC subject. The ID is the SHA-256 of `issuer`, a newline
/// and `subject`, so one subject maps to one person.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct OidcLink {
    pub id: String,
    pub person: String,
    pub issuer: String,
    pub subject: String,
    pub created: u64,
    /// Entra: the user's object ID (the token's `oid`), for the group check
    /// at a session renewal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub object_id: Option<String>,
}
obj!(OidcLink, "oidclink", parent: person, sort: created);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    /// Projects act as their owner.
    JustMe,
    /// Projects act as an agent.
    Team,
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
    /// Azure DevOps with Microsoft Entra: no stored secret. Each call uses
    /// an Entra token of the run's acting identity: an agent's Agent ID
    /// agent user for a project run of the agent, the person (their
    /// delegated token) for a personal run. Never the deployment's own
    /// identity. `managed` is the old name (release 0.1.6 had none).
    #[serde(alias = "managed")]
    Entra,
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
    /// key is the connection's secret.
    #[serde(default)]
    pub app_id: Option<String>,
    /// For a GitHub App connection: the installation that runs use.
    #[serde(default)]
    pub installation_id: Option<u64>,
    /// For an Azure DevOps token: the identity ID of its account. The login
    /// is only a display name, which proves nothing.
    #[serde(default)]
    pub account: Option<String>,
    pub created: u64,
}
obj!(GitConn, "gitconn", sort: created);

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
pub struct Project {
    pub id: String,
    pub space: String,
    pub name: String,
    /// For example `BIL`; work item keys start with it.
    pub key: String,
    pub host: GitHost,
    /// `owner/name` on GitHub, `project/repo` on Azure DevOps.
    pub repo: String,
    pub default_branch: String,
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
    pub needs: crate::dispatch::Needs,
    /// The preferred machine for the project's runs (a node ID).
    #[serde(default)]
    pub prefer_node: Option<String>,
    /// Accounts on the Git host that may start and steer agents, besides the
    /// people who can write to the repository and the people of the project:
    /// GitHub logins, or Azure DevOps sign-in names (see [`crate::authors`]).
    #[serde(default)]
    pub trusted_authors: Vec<String>,
    /// What happens with the changes at the end of a message.
    #[serde(default)]
    pub when_done: WhenDone,
}
obj!(Project, "project", sort: created);

/// What a project narrows on the Git route of its runs (see
/// [`crate::git_route`]). Nothing here can widen the deployment's policy.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ProjectGit {
    /// Lower caps than the node's `git_limits`; a higher value has no effect.
    #[serde(default)]
    pub limits: Option<crate::config::GitLimits>,
    /// More branches that a run may never push, besides the default branch
    /// and the host's protected branches.
    #[serde(default)]
    pub protected: Vec<String>,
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
/// (see [`crate::identity`]). The ID is the sandbox name.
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
pub struct Thread {
    pub id: String,
    pub space: String,
    pub project: Option<String>,
    /// For a personal thread: a repository to work on (`owner/name`).
    pub repo: Option<String>,
    pub title: String,
    pub created_by: String,
    /// The name of who works in it: an agent, or "Assistant".
    pub worker: String,
    pub state: ThreadState,
    pub run: Option<String>,
    pub work_item: Option<String>,
    pub pr: Option<PrRef>,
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
}

/// The parent of every quick chat, so that one list finds them (see
/// [`crate::quick`]). Other threads have no parent.
pub const QUICK_PARENT: &str = "quick";

impl Obj for Thread {
    const KIND: &'static str = "thread";
    fn id(&self) -> &str {
        &self.id
    }
    fn parent(&self) -> Option<&str> {
        self.quick.then_some(QUICK_PARENT)
    }
    fn sort(&self) -> i64 {
        self.updated as i64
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

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct PrRef {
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
/// [`crate::kept`]). Its ID is the sandbox's name. Internal: no API has it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeptSandbox {
    pub id: String,
    pub space: String,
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
    /// What it was made with ([`crate::kept::print`]): a run reuses it only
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

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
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
    /// The repository (`owner/name`) and its base branch, if the run works
    /// on code.
    pub repo: Option<String>,
    pub base: Option<String>,
    pub branch: Option<String>,
    pub pr: Option<PrRef>,
    pub changes: Option<Changes>,
    pub spent_cents: i64,
    pub tokens: u64,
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
    /// For the PR loop: the head commit whose failed checks were sent back,
    /// the last review comment sent back, and how many fix runs there were.
    #[serde(default)]
    pub fixed_sha: Option<String>,
    #[serde(default)]
    pub seen_comment: u64,
    #[serde(default)]
    pub fix_runs: u32,
    /// What the run needs of the node that takes it (from its project).
    #[serde(default)]
    pub needs: crate::dispatch::Needs,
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
    /// The highest runner sequence that the run's commits hold: the node
    /// acks the runner only up to it, and a new owner starts from it.
    #[serde(default)]
    #[schema(ignore)]
    pub runner_ack: u64,
    /// What happens with the changes at the end of this message, if not the
    /// project's default.
    #[serde(default)]
    pub end_choice: Option<EndChoice>,
    /// The thread has changes that no push had: a message kept them. A
    /// person opens the PR with them later, or a later message ships them.
    #[serde(default)]
    pub kept: Option<KeptChanges>,
    /// The run pushes the kept changes and opens the PR, with no turn of the
    /// model.
    #[serde(default)]
    pub ship_only: bool,
}
obj!(Run, "run", opt_parent: project, sort: started);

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
    pub node: String,
    pub created: u64,
}
obj!(Step, "step", parent: run, sort: seq);

/// The audit record of one call on the model gateway (see
/// [`crate::gateway`]). Never a header or a body: only what was called, how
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
    pub created: u64,
}
obj!(GatewayCall, "gwcall", parent: run, sort: seq);

/// The audit record of one call on the Git route (see
/// [`crate::git_route`]). Never a header or a body: the service, the ref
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
/// (see [`crate::egress_gw`]): the target, how it went and the bytes each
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

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct WorkItem {
    pub id: String,
    pub project: String,
    /// For example `BIL-212`.
    pub key: String,
    pub title: String,
    pub body: String,
    pub state: ItemState,
    pub thread: Option<String>,
    pub pr: Option<PrRef>,
    pub created: u64,
    pub updated: u64,
    /// Goes up by one with each save from an edit form. Send it back as
    /// `version` in the PATCH: if the object changed since, the answer is
    /// 409 `changed` with the current object.
    #[serde(default)]
    pub version: u64,
}
obj!(WorkItem, "workitem", parent: project, sort: updated);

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
    /// A node certificate expires soon.
    Certificate,
    /// An outside effect (a PR, a comment) failed on every try. Retry
    /// tries it again.
    Problem,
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
    /// The person who added it; its runs start as this person.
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
obj!(OutsideItem, "outside", parent: project, sort: created);

/// The time up to which Ether has all events of a project's repository
/// (ID `wm_<project>`).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Watermark {
    pub id: String,
    pub at: u64,
}
obj!(Watermark, "watermark", sort: at);

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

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
