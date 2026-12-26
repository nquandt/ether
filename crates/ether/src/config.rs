//! The node config, kept in `config.json` in the data folder.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use ether_bucket::Location;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NetworkKind {
    /// Public iroh relays and address lookup.
    Public,
    /// Direct addresses only (one local network).
    Direct,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeConfig {
    /// The referee: a folder (a local disk or a NAS share), or an Azure Blob
    /// or S3-compatible URL (`azure+https://…`, `s3+https://…`).
    pub referee: Location,
    /// The spaces that this node takes part in the lease of.
    pub spaces: Vec<String>,
    pub network: NetworkKind,
    /// The address of the web app and the API.
    #[serde(default = "default_http")]
    pub http: String,
    /// The addresses of the model gateway (`/gw/<run token>/…`), the only
    /// listener that the sandboxes call. It is never on `http`: a run token
    /// works on the gateway while its run lives, so these addresses must not
    /// be behind a tunnel or a proxy, or on a public interface.
    ///
    /// Default (none): `127.0.0.1` at port [`GATEWAY_PORT`] (a free port
    /// when `http` has port 0). Microsandbox and the host sandbox reach the
    /// host on loopback; Docker Desktop sends `host.docker.internal` to the
    /// host's loopback too. With the Docker sandbox on Linux the node also
    /// listens on the Docker bridge gateway (where `host-gateway` points),
    /// which only the host and its containers reach.
    ///
    /// All addresses share one port: a later address with port 0 takes the
    /// port of the first.
    #[serde(default)]
    pub gateway_http: Option<Vec<String>>,
    /// The limits of one run on the model gateway.
    #[serde(default)]
    pub gateway_limits: GatewayLimits,
    /// The limits of one run on the Git route (`/git/<run token>/…` on the
    /// gateway listener). A project can only narrow them.
    #[serde(default)]
    pub git_limits: GitLimits,
    /// The egress layer of the local sandbox groups: calls to ruled hosts
    /// (GitHub, Azure DevOps, the package feeds here) go through the node's
    /// egress gateway, which adds the credential outside the sandbox.
    #[serde(default)]
    pub egress: EgressConfig,
    /// Keep a bare mirror of each repository that runs fetch, in
    /// `git-mirror` in the data folder, and serve fetches from it after a
    /// fetch from the host. An optimization: off by default, and everything
    /// works with it off. Leave it off in a deployment for a team: the mirror
    /// is one copy for all runs of a repository, whoever they act as.
    #[serde(default)]
    pub git_mirror: bool,
    /// The public URL of the web app, for claim links. Default: from `http`.
    #[serde(default)]
    pub base_url: Option<String>,
    /// How many runs this node runs at the same time.
    #[serde(default = "default_slots")]
    pub slots: usize,
    /// The bucket of the space stores, in the same forms as `referee`.
    /// Default: the referee.
    #[serde(default)]
    pub bucket: Option<Location>,
    /// Where runs run: `docker` (default) or `host`.
    #[serde(default = "default_sandbox")]
    pub sandbox: crate::harness::SandboxKind,
    /// The folder of the built web app. Default: `web/dist` next to the binary.
    #[serde(default)]
    pub web: Option<PathBuf>,
    /// The lease of a space at the referee, in ms. The leader renews it at a
    /// third of this; a takeover waits a fifth more. Default 10 s (15 s
    /// before 2026-12-21; a config file written then still says 15000).
    /// Shorter: a faster takeover after a crash, more renewals (writes at
    /// the referee), and less room for a slow referee before a leader
    /// steps down. See `docs/install.md`, "Failover".
    #[serde(default = "default_space_lease_ms")]
    pub space_lease_ms: u64,
    /// The session lease of a run, in ms. Its node renews it at a third of
    /// this. Default 30 s.
    #[serde(default = "default_run_lease_ms")]
    pub run_lease_ms: u64,
    /// Fire schedules and catch up Git host events when this node leads the
    /// team space. Default on; tests turn it off and drive the scheduler
    /// with their own clock.
    #[serde(default = "default_scheduler")]
    pub scheduler: bool,
    /// Carry out the outside effects (PRs, comments) of the spaces that this
    /// node leads. Default on; tests turn it off and drain the outbox with
    /// their own clock.
    #[serde(default = "default_scheduler")]
    pub outbox: bool,
    /// How often the leader reads the open PRs, in ms. Default 30 s.
    #[serde(default = "default_pr_poll_ms")]
    pub pr_poll_ms: u64,
    /// How many days the audit records stay (model calls, Git calls and
    /// network connections of the runs). The node that leads a space deletes
    /// the older ones. Default 0: they stay for ever.
    #[serde(default)]
    pub audit_days: u32,
    /// Where the Git hosts are. Default: the public hosts.
    #[serde(default)]
    pub git_hosts: GitHosts,
    /// Where GitHub Copilot sign-in and the Copilot API are. Default: the
    /// public hosts.
    #[serde(default)]
    pub copilot_hosts: CopilotHosts,
    /// The microsandbox home (`MSB_HOME`): where `msb` is (`bin/msb`) and
    /// where it keeps its images and VMs. The node sets `MSB_HOME` to it for
    /// every `msb` command. Default: none, so `msb` on the PATH and its own
    /// default (`~/.microsandbox`). A system-scope install sets it to a
    /// folder in the machine data folder.
    #[serde(default)]
    pub msb_home: Option<PathBuf>,
    /// At a stop, how long the runs get to hand over, in ms. A run that has
    /// not handed over by then is left: runs are durable, so another node
    /// (or this one after a restart) resumes it when its lease expires.
    /// Default 10 s.
    #[serde(default = "default_stop_runs_ms")]
    pub stop_runs_ms: u64,
    /// At a stop, how long each later phase gets, in ms: the HTTP server, the
    /// last ship and the release of the leases, and the local socket (these
    /// run together), then the mesh. A phase that is not done by then is
    /// aborted. Default 3 s.
    #[serde(default = "default_stop_drain_ms")]
    pub stop_drain_ms: u64,
    /// The leader answers a write only once it is in the bucket. A ship
    /// starts at once for a write that waits, but at most one ship starts
    /// in this many ms, so the writes of a burst share one ship. Default 200.
    #[serde(default = "default_ship_group_ms")]
    pub ship_group_ms: u64,
    /// The update settings that `ether install --update-source` and
    /// `--update-policy` give. The node writes them into the deployment
    /// only if it has no update settings yet.
    #[serde(default)]
    pub update_seed: Option<crate::update::UpdateSeed>,
    /// The program folder that self-update replaces (`ether` and `web/`).
    /// Default: the folder of the running program.
    #[serde(default)]
    pub update_program: Option<PathBuf>,
    /// The owner's labels of this node (for example `gpu` or `big-disk`),
    /// published in its node record with its sandbox capacity. A run that
    /// needs a label goes only to a node that has it. Default: none.
    #[serde(default)]
    pub labels: Vec<String>,
    /// How long a run that waits on a question keeps its sandbox, in ms.
    /// Then the node parks it: it saves the session, stops the sandbox and
    /// frees the slot; the answer resumes it on any node. Default 10 min.
    #[serde(default = "default_sandbox_idle_ms")]
    pub sandbox_idle_ms: u64,
    /// How long a sandbox stays up and connected after a turn, in ms, so the
    /// next message of the thread starts at once in it (see
    /// [`crate::kept`]). It starts again after each turn. On a cloud group
    /// it costs compute for this time. 0: not at all. Default 15 min.
    #[serde(default = "default_sandbox_warm_ms")]
    pub sandbox_warm_ms: u64,
    /// How long a sandbox stays suspended after its warm window, in ms, on a
    /// group that can suspend; a message in that time resumes it. 0: not at
    /// all. Default 48 h.
    #[serde(default = "default_sandbox_keep_ms")]
    pub sandbox_keep_ms: u64,
    /// The most suspended sandboxes that this node keeps; at the cap the one
    /// that is idle longest goes. 0: none. Default: 20 on a shared group,
    /// the slots on a machine's own group.
    #[serde(default)]
    pub sandbox_kept_max: Option<u32>,
    /// How long a sandbox waits for a message once a person begins to type,
    /// in ms: a new one for a new chat, or the suspended one of the thread
    /// (see [`crate::kept`]). It has no rights before the message. At most
    /// one per person; a run takes its slot. On a cloud group it costs
    /// compute for this time. 0: no sandbox starts before a message.
    /// Default 2 min.
    #[serde(default = "default_sandbox_typing_ms")]
    pub sandbox_typing_ms: u64,
    /// An Azure Container Apps sandbox group that this node also makes
    /// sandboxes in (kind `aca` in its sandbox group): the group's resource
    /// ID, its region or endpoint, and the sign-in (a managed identity, or
    /// the Azure CLI for development). Default: none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aca: Option<crate::sandbox::aca::AcaConfig>,
    /// Enterprise sign-in with Microsoft Entra ID (an Azure deployment):
    /// the tenant, the app registration, its credential and the two groups
    /// (owners, members). With it the provider is fixed and claim codes and
    /// invites are off. Default: none (a personal install claims with a
    /// code). See [`crate::entra_sign_in`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entra: Option<crate::entra_sign_in::EntraConfig>,
    /// Seals the secret files (`.env` and such) in the checkpoints of runs:
    /// the base64 of 32 random bytes, the same on every gateway node.
    /// Default: the environment variable `ETHER_CHECKPOINT_KEY`, else a key
    /// derived from the Entra token key, else the Key Vault secret of a
    /// container, else the key that the nodes make and share. See
    /// [`crate::checkpoint_key`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkpoint_key: Option<crate::step_files::CheckpointKey>,
    /// Make the key for secret files if the deployment has none. Default on.
    /// Off in a container, whose disk does not last: Key Vault has its key.
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub make_checkpoint_key: bool,
    /// The key for secret files from Key Vault (container mode). It is never
    /// written to `config.json`.
    #[serde(skip)]
    pub vault_checkpoint_key: Option<crate::step_files::CheckpointKey>,
    /// This start found no sandbox image: the node gets it, and takes no
    /// runs until then. Set by [`crate::harness::check_slots`], never saved.
    #[serde(skip)]
    pub sandbox_image_missing: bool,
    /// Encrypt the store in the bucket. Default (or the environment variable
    /// `ETHER_SEAL_STORE`): yes if the key is in a setting or in Key Vault,
    /// no if the nodes made it. `true` also takes a key that a node made:
    /// then keep a copy of `checkpoint.key`, without it all data is lost.
    /// `false` keeps a clear store clear; it does not decrypt one. See
    /// [`crate::store_key`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seal_store: Option<bool>,
    /// What this node does: `control` (the web app and the API), `gateway`
    /// (owns runs: the run leases, `/runner`, `/gw`, `/git`), or both (the
    /// default). See docs/design/remote-runner.md, section 14.
    #[serde(default, skip_serializing_if = "Roles::is_both")]
    pub roles: Roles,
}

/// The roles of a node. A node with neither is refused at start.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Roles {
    pub control: bool,
    pub gateway: bool,
}

impl Default for Roles {
    fn default() -> Self {
        Roles::BOTH
    }
}

impl Roles {
    pub const BOTH: Roles = Roles {
        control: true,
        gateway: true,
    };
    pub const CONTROL: Roles = Roles {
        control: true,
        gateway: false,
    };
    pub const GATEWAY: Roles = Roles {
        control: false,
        gateway: true,
    };

    pub fn is_both(&self) -> bool {
        *self == Roles::BOTH
    }

    /// `control`, `gateway` or `control,gateway` (any order, spaces
    /// allowed).
    pub fn parse(s: &str) -> Result<Roles, String> {
        let mut r = Roles {
            control: false,
            gateway: false,
        };
        for p in s.split(',').map(str::trim).filter(|p| !p.is_empty()) {
            match p {
                "control" => r.control = true,
                "gateway" => r.gateway = true,
                _ => return Err(format!("unknown role {p:?}: use control, gateway or both")),
            }
        }
        if !r.control && !r.gateway {
            return Err("a node needs the control role, the gateway role or both".into());
        }
        Ok(r)
    }
}

/// The limits of one run on the model gateway. A run over a limit gets an
/// error with the reason, which its run log shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GatewayLimits {
    /// The most calls that one run makes on the gateway, over all its
    /// resumes (429 after it). Default 2,000.
    #[serde(default = "default_max_calls")]
    pub max_calls: u64,
    /// The largest request body, in bytes (413 above it). Default 32 MiB:
    /// Pi sends the whole conversation at each call and keeps each image up
    /// to 4.5 MiB, so a few images in the history pass 8 MiB; 32 MB is also
    /// the most that the Anthropic API takes.
    #[serde(default = "default_max_request_bytes")]
    pub max_request_bytes: u64,
    /// The longest time, in seconds, that one call waits for a model service
    /// that is over its rate limit (see [`crate::throttle`]). Then the run
    /// fails. Default 30 minutes; 0: do not wait.
    #[serde(default = "default_max_wait_secs")]
    pub max_wait_secs: u64,
}

impl Default for GatewayLimits {
    fn default() -> Self {
        GatewayLimits {
            max_calls: default_max_calls(),
            max_request_bytes: default_max_request_bytes(),
            max_wait_secs: default_max_wait_secs(),
        }
    }
}

/// The limits of one run on the Git route. A call over a limit fails with
/// the reason (413 or 429), and a stream over its cap is cut.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
pub struct GitLimits {
    /// The largest push request body, in bytes. Default 512 MiB.
    #[serde(default = "default_max_push_bytes")]
    pub max_push_bytes: u64,
    /// The largest answer to one fetch, in bytes. Default 4 GiB.
    #[serde(default = "default_max_fetch_bytes")]
    pub max_fetch_bytes: u64,
    /// The most Git calls of one run open at the same time. Default 4.
    #[serde(default = "default_max_open")]
    pub max_open: u32,
}

impl Default for GitLimits {
    fn default() -> Self {
        GitLimits {
            max_push_bytes: default_max_push_bytes(),
            max_fetch_bytes: default_max_fetch_bytes(),
            max_open: default_max_open(),
        }
    }
}

impl GitLimits {
    /// These limits, narrowed by `other`: the lower value of each. A setting
    /// can only narrow, never widen.
    pub fn narrow(self, other: Option<GitLimits>) -> GitLimits {
        match other {
            None => self,
            Some(o) => GitLimits {
                max_push_bytes: self.max_push_bytes.min(o.max_push_bytes),
                max_fetch_bytes: self.max_fetch_bytes.min(o.max_fetch_bytes),
                max_open: self.max_open.min(o.max_open),
            },
        }
    }
}

fn default_max_push_bytes() -> u64 {
    512 * 1024 * 1024
}
fn default_max_fetch_bytes() -> u64 {
    4 * 1024 * 1024 * 1024
}
fn default_max_open() -> u32 {
    4
}

fn default_true() -> bool {
    true
}
fn is_true(b: &bool) -> bool {
    *b
}

fn default_max_wait_secs() -> u64 {
    30 * 60
}

fn default_max_calls() -> u64 {
    2_000
}
fn default_max_request_bytes() -> u64 {
    32 * 1024 * 1024
}

/// The addresses that a GitHub Copilot login uses, for a test or GitHub
/// Enterprise. Each one falls back to its environment variable
/// (`ETHER_COPILOT_GITHUB`, `ETHER_COPILOT_GITHUB_API`, `ETHER_COPILOT_API`),
/// then to the public host.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CopilotHosts {
    /// The GitHub web base of the device sign-in, for example
    /// `https://github.com` (`/login/device/code`, `/login/oauth/access_token`).
    #[serde(default)]
    pub github: Option<String>,
    /// The GitHub REST API base, for example `https://api.github.com`
    /// (`/copilot_internal/v2/token`, `/user`).
    #[serde(default)]
    pub github_api: Option<String>,
    /// The Copilot API base. Default: the endpoint that the token exchange
    /// names.
    #[serde(default)]
    pub api: Option<String>,
}

impl CopilotHosts {
    pub fn github(&self) -> String {
        GitHosts::pick(&self.github, "ETHER_COPILOT_GITHUB")
            .unwrap_or_else(|| "https://github.com".into())
    }

    pub fn github_api(&self) -> String {
        GitHosts::pick(&self.github_api, "ETHER_COPILOT_GITHUB_API")
            .unwrap_or_else(|| "https://api.github.com".into())
    }

    /// A fixed Copilot API base, if set.
    pub fn api(&self) -> Option<String> {
        GitHosts::pick(&self.api, "ETHER_COPILOT_API")
    }
}

/// The addresses of the Git hosts, for a test or a self-hosted host, and the
/// Azure DevOps organization of a deployment. Each one falls back to its
/// environment variable (`ETHER_GITHUB_API`, `ETHER_GITHUB_GIT`,
/// `ETHER_GITHUB_FILES`, `ETHER_ADO_GIT`, `ETHER_ADO_PKGS`,
/// `ETHER_ADO_ORG`), then to the public host. Who signs in
/// to Azure DevOps is not here: the run's acting identity decides (see
/// [`crate::identity`]).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitHosts {
    /// The GitHub REST API base, for example `https://api.github.com`.
    #[serde(default)]
    pub github_api: Option<String>,
    /// The base of GitHub clone URLs: `{base}/{owner}/{repo}.git`.
    #[serde(default)]
    pub github_git: Option<String>,
    /// The base of Azure DevOps clone URLs in place of the organization URL:
    /// `{base}/{project}/_git/{repo}`. The REST API is the connection's
    /// organization URL.
    #[serde(default)]
    pub ado_git: Option<String>,
    /// The base of GitHub's file hosts for public reads, in place of
    /// `https://<host>`: `{base}/{host}/...` (a test, a mirror).
    #[serde(default)]
    pub github_files: Option<String>,
    /// The base of the Azure Artifacts hosts and their storage, in place of
    /// `https://<host>`: `{base}/{host}/...` (a test).
    #[serde(default)]
    pub ado_pkgs: Option<String>,
    /// The Azure DevOps organization URL of the deployment
    /// (`https://dev.azure.com/<org>`): the default of a Microsoft Entra
    /// connection.
    #[serde(default)]
    pub ado_org: Option<String>,
}

impl GitHosts {
    fn pick(v: &Option<String>, var: &str) -> Option<String> {
        v.clone()
            .or_else(|| std::env::var(var).ok())
            .filter(|s| !s.is_empty())
            .map(|s| s.trim_end_matches('/').to_string())
    }

    pub fn github_api(&self) -> String {
        Self::pick(&self.github_api, "ETHER_GITHUB_API")
            .unwrap_or_else(|| "https://api.github.com".into())
    }

    pub fn github_git(&self) -> String {
        Self::pick(&self.github_git, "ETHER_GITHUB_GIT")
            .unwrap_or_else(|| "https://github.com".into())
    }

    /// Where the node calls a public URL of GitHub.
    pub(crate) fn github_url(&self, public: &reqwest::Url) -> String {
        let host = public.host_str().unwrap_or_default();
        let base = match host {
            crate::egress_gw::GITHUB => self.github_git(),
            crate::egress_gw::GITHUB_API => self.github_api(),
            _ => match Self::pick(&self.github_files, "ETHER_GITHUB_FILES") {
                Some(b) => format!("{b}/{host}"),
                None => format!("https://{host}"),
            },
        };
        let q = public.query().map(|q| format!("?{q}")).unwrap_or_default();
        format!("{base}{}{q}", public.path())
    }

    /// Where the node calls a public URL of Azure Artifacts or its storage.
    pub(crate) fn ado_pkgs_url(&self, public: &reqwest::Url) -> String {
        match Self::pick(&self.ado_pkgs, "ETHER_ADO_PKGS") {
            Some(b) => {
                let q = public.query().map(|q| format!("?{q}")).unwrap_or_default();
                let host = public.host_str().unwrap_or_default();
                format!("{b}/{host}{}{q}", public.path())
            }
            None => public.to_string(),
        }
    }

    /// The clone base of Azure DevOps, if it is not the organization URL.
    pub fn ado_git(&self) -> Option<String> {
        Self::pick(&self.ado_git, "ETHER_ADO_GIT")
    }

    /// The deployment's Azure DevOps organization URL, if set.
    pub fn ado_org(&self) -> Option<String> {
        Self::pick(&self.ado_org, "ETHER_ADO_ORG")
    }
}

/// The egress layer of the local sandbox groups (see `crate::egress_gw`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EgressConfig {
    /// Terminate TLS for the ruled hosts with the deployment's egress CA and
    /// send their calls through the egress gateway. On by default; off, the
    /// sandbox reaches its Git host only on the `/git/<run token>/` route.
    #[serde(default = "yes")]
    pub intercept: bool,
    /// Ruled hosts that pass through undecrypted all the same (clients that
    /// pin a certificate or use mTLS), as `host` or `*.suffix`.
    #[serde(default)]
    pub bypass: Vec<String>,
    /// Package feeds: ruled hosts whose reads (GET and HEAD) the gateway
    /// forwards (to `upstream` if set, else `https://<host>`), with no
    /// credential. A container sets them with `ETHER_EGRESS_FEEDS`
    /// (`crate::feeds`).
    #[serde(default)]
    pub feeds: Vec<FeedHost>,
    /// The public package hosts that a sandbox may read, besides `feeds`:
    /// preset names and hosts, `all` or `none` (`crate::feeds::parse`). A
    /// local node has `all`, also with a file from before this setting: its
    /// sandboxes had open internet access until 0.1.20. In a container
    /// `ETHER_EGRESS_FEEDS` alone decides, so this is `none`.
    #[serde(default = "all_packages")]
    pub packages: String,
    /// The private Azure Artifacts feeds that a sandbox may read (NuGet and
    /// npm), with its run's own Azure DevOps identity: `<org>/<project>/<feed>`,
    /// `<org>/<feed>` or `<org>`. None by default. A container sets them with
    /// `ETHER_EGRESS_ADO_FEEDS`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ado_feeds: Vec<crate::ado_feeds::AdoFeed>,
    /// The public GitHub repositories that a sandbox may read, besides its
    /// run's own: `on` (the default), `off`, or a list of owners and
    /// repositories. A container sets it with `ETHER_EGRESS_GITHUB`.
    #[serde(default)]
    pub github: crate::github_public::PublicGithub,
    /// Addresses for the names of private feeds (`crate::private_feeds`) and
    /// of the hosts that they redirect to, in place of DNS:
    /// `"packages.example.com": "10.1.2.3:443"`. For a name that the DNS of
    /// the node does not know.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub resolve: std::collections::BTreeMap<String, std::net::SocketAddr>,
}

fn yes() -> bool {
    true
}

fn all_packages() -> String {
    "all".into()
}

/// Nothing is open but the Git hosts. A node has [`EgressConfig::local`].
impl Default for EgressConfig {
    fn default() -> Self {
        EgressConfig {
            intercept: true,
            bypass: Vec::new(),
            feeds: Vec::new(),
            packages: "none".into(),
            ado_feeds: Vec::new(),
            github: Default::default(),
            resolve: Default::default(),
        }
    }
}

impl EgressConfig {
    /// The settings of a new local node: its sandboxes can get packages.
    pub fn local() -> Self {
        EgressConfig {
            packages: all_packages(),
            ..Default::default()
        }
    }

    /// `feeds` and the hosts of `packages`. A host of `feeds` stays as it is
    /// set there.
    pub(crate) fn all_feeds(&self) -> Result<Vec<FeedHost>, String> {
        let mut out = self.feeds.clone();
        for f in crate::feeds::parse(&self.packages)? {
            if !out.iter().any(|o| o.host.eq_ignore_ascii_case(&f.host)) {
                out.push(f);
            }
        }
        Ok(out)
    }
}

/// A package feed host of the egress layer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FeedHost {
    /// The host the sandbox calls, for example `pkgs.dev.azure.com`.
    pub host: String,
    /// Only paths that start with this (`/bucket/`), for a host that many
    /// share. None: every path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// Where the gateway sends its calls, in place of `https://<host>` (a
    /// mirror, a test).
    #[serde(default)]
    pub upstream: Option<String>,
}

/// The team space of a deployment.
pub const DEFAULT_SPACE: &str = "default";

fn default_http() -> String {
    "127.0.0.1:4747".into()
}

/// The default port of the model gateway (see [`NodeConfig::gateway_http`]).
pub const GATEWAY_PORT: u16 = 4748;
fn default_slots() -> usize {
    2
}
fn default_space_lease_ms() -> u64 {
    10_000
}
pub(crate) fn default_sandbox_idle_ms() -> u64 {
    600_000
}
fn default_sandbox_warm_ms() -> u64 {
    15 * 60_000
}
fn default_sandbox_keep_ms() -> u64 {
    48 * 3_600_000
}
fn default_sandbox_typing_ms() -> u64 {
    2 * 60_000
}

fn default_run_lease_ms() -> u64 {
    30_000
}
fn default_scheduler() -> bool {
    true
}
fn default_pr_poll_ms() -> u64 {
    30_000
}
fn default_stop_runs_ms() -> u64 {
    crate::node::STOP_RUNS.as_millis() as u64
}
fn default_stop_drain_ms() -> u64 {
    crate::node::STOP_DRAIN.as_millis() as u64
}
fn default_ship_group_ms() -> u64 {
    crate::spaces::SHIP_GROUP.as_millis() as u64
}
fn default_sandbox() -> crate::harness::SandboxKind {
    crate::harness::SandboxKind::Microsandbox
}

impl NodeConfig {
    pub fn new(referee: impl Into<Location>, spaces: Vec<String>, network: NetworkKind) -> Self {
        NodeConfig {
            referee: referee.into(),
            spaces,
            network,
            http: default_http(),
            gateway_http: None,
            gateway_limits: GatewayLimits::default(),
            git_limits: GitLimits::default(),
            egress: EgressConfig::local(),
            git_mirror: false,
            base_url: None,
            slots: default_slots(),
            bucket: None,
            sandbox: default_sandbox(),
            web: None,
            space_lease_ms: default_space_lease_ms(),
            run_lease_ms: default_run_lease_ms(),
            scheduler: default_scheduler(),
            outbox: true,
            pr_poll_ms: default_pr_poll_ms(),
            audit_days: 0,
            git_hosts: GitHosts::default(),
            copilot_hosts: CopilotHosts::default(),
            msb_home: None,
            stop_runs_ms: default_stop_runs_ms(),
            stop_drain_ms: default_stop_drain_ms(),
            ship_group_ms: default_ship_group_ms(),
            update_seed: None,
            update_program: None,
            labels: Vec::new(),
            sandbox_idle_ms: default_sandbox_idle_ms(),
            sandbox_warm_ms: default_sandbox_warm_ms(),
            sandbox_keep_ms: default_sandbox_keep_ms(),
            sandbox_typing_ms: default_sandbox_typing_ms(),
            sandbox_kept_max: None,
            aca: None,
            entra: None,
            checkpoint_key: None,
            make_checkpoint_key: true,
            vault_checkpoint_key: None,
            sandbox_image_missing: false,
            seal_store: None,
            roles: Roles::BOTH,
        }
    }

    /// The longest that a stop of a node with this config takes: the runs,
    /// then the drain, then the mesh, each bounded.
    pub fn stop_bound(&self) -> std::time::Duration {
        crate::node::stop_bound(
            std::time::Duration::from_millis(self.stop_runs_ms),
            std::time::Duration::from_millis(self.stop_drain_ms),
        )
    }

    /// The bucket of the space stores: `bucket`, else the referee.
    pub fn bucket(&self) -> &Location {
        self.bucket.as_ref().unwrap_or(&self.referee)
    }

    pub fn base_url(&self) -> String {
        self.base_url
            .clone()
            .unwrap_or_else(|| format!("http://{}", self.http.replace("0.0.0.0", "localhost")))
    }

    /// The addresses of the gateway listener: `gateway_http`, else loopback
    /// and, when given, the Docker bridge gateway `bridge` (only with the
    /// Docker sandbox), at [`GATEWAY_PORT`], or at port 0 when `http` has
    /// port 0 (a test, or a node that takes a free port).
    pub fn gateway_addrs(&self, bridge: Option<std::net::IpAddr>) -> Vec<String> {
        if let Some(a) = &self.gateway_http {
            return a.clone();
        }
        let free = self
            .http
            .trim()
            .rsplit_once(':')
            .is_some_and(|(_, p)| p == "0");
        let port = if free { 0 } else { GATEWAY_PORT };
        let mut out = vec![format!("127.0.0.1:{port}")];
        if self.sandbox == crate::harness::SandboxKind::Docker
            && let Some(ip) = bridge
        {
            out.push(std::net::SocketAddr::new(ip, port).to_string());
        }
        out
    }
}

impl NodeConfig {
    pub fn load(dir: &Path) -> io::Result<Self> {
        let raw = fs::read(dir.join("config.json")).map_err(|e| {
            if e.kind() == io::ErrorKind::NotFound {
                io::Error::new(e.kind(), "no config.json: run `ether setup` first")
            } else {
                e
            }
        })?;
        let cfg: Self = serde_json::from_slice(&raw).map_err(io::Error::other)?;
        // A wrong name stops the start, and does not close or open a host.
        cfg.egress
            .all_feeds()
            .map_err(|e| io::Error::other(format!("config.json, egress.packages: {e}")))?;
        Ok(cfg)
    }

    pub fn save(&self, dir: &Path) -> io::Result<()> {
        fs::create_dir_all(dir)?;
        let raw = serde_json::to_vec_pretty(self).map_err(io::Error::other)?;
        fs::write(dir.join("config.json"), raw)
    }
}

/// The default data folder of a node, in the user's own profile.
pub fn default_data_dir() -> PathBuf {
    ether_os::folders::data().map_or_else(|| PathBuf::from("ether-data"), |d| d.join("ether"))
}

/// Makes the data folder private to the node's user. On Unix it sets mode
/// 0700. On Windows a folder takes the access list of its parent, so this
/// returns a warning when the folder is not inside the user's profile.
pub fn secure_dir(dir: &Path) -> io::Result<Option<String>> {
    ether_os::files::make_private_dir(dir)?;
    if ether_os::files::dir_is_private(dir)? {
        return Ok(None);
    }
    Ok(Some(format!(
        "the data folder {} is not inside the user's profile; make sure only this user can read it",
        fs::canonicalize(dir)?.display()
    )))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::SandboxKind;

    fn cfg() -> NodeConfig {
        NodeConfig::new(Path::new("referee"), vec![], NetworkKind::Direct)
    }

    /// The gateway is on loopback at its own port by default, never on the
    /// address of the web app and the API.
    #[test]
    fn the_gateway_listens_on_loopback_by_default() {
        let c = cfg();
        assert_eq!(c.gateway_http, None);
        assert_eq!(c.gateway_addrs(None), vec!["127.0.0.1:4748"]);
        assert_ne!(c.gateway_addrs(None)[0], c.http);

        // A config.json from before the gateway listener has the default.
        let mut raw = serde_json::to_value(&c).unwrap();
        raw.as_object_mut().unwrap().remove("gateway_http");
        let old: NodeConfig = serde_json::from_value(raw).unwrap();
        assert_eq!(old.gateway_http, None);

        // A public `http` does not make the gateway public.
        let mut public = cfg();
        public.http = "0.0.0.0:4747".into();
        assert_eq!(public.gateway_addrs(None), vec!["127.0.0.1:4748"]);
    }

    #[test]
    fn the_docker_sandbox_adds_the_bridge_gateway() {
        let bridge = Some("172.17.0.1".parse().unwrap());
        let mut c = cfg();
        c.sandbox = SandboxKind::Docker;
        assert_eq!(
            c.gateway_addrs(bridge),
            vec!["127.0.0.1:4748", "172.17.0.1:4748"]
        );
        // No bridge found: loopback only.
        assert_eq!(c.gateway_addrs(None), vec!["127.0.0.1:4748"]);
        // Microsandbox and the host sandbox reach the host on loopback.
        for kind in [SandboxKind::Microsandbox, SandboxKind::Host] {
            c.sandbox = kind;
            assert_eq!(c.gateway_addrs(bridge), vec!["127.0.0.1:4748"]);
        }
    }

    #[test]
    fn the_gateway_takes_a_free_port_with_http_and_follows_its_setting() {
        let mut c = cfg();
        c.http = "127.0.0.1:0".into();
        assert_eq!(c.gateway_addrs(None), vec!["127.0.0.1:0"]);
        c.gateway_http = Some(vec!["127.0.0.1:5000".into(), "10.0.0.1:0".into()]);
        assert_eq!(
            c.gateway_addrs(Some("172.17.0.1".parse().unwrap())),
            vec!["127.0.0.1:5000", "10.0.0.1:0"]
        );
    }
}
