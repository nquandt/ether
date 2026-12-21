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
    /// third of this; a takeover waits a fifth more. Default 15 s.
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
    /// How often the leader reads the open PRs, in ms. Default 30 s.
    #[serde(default = "default_pr_poll_ms")]
    pub pr_poll_ms: u64,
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

/// The addresses of the Git hosts, for a test or a self-hosted host. Each
/// one falls back to its environment variable (`ETHER_GITHUB_API`,
/// `ETHER_GITHUB_GIT`, `ETHER_ADO_GIT`), then to the public host.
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

    /// The clone base of Azure DevOps, if it is not the organization URL.
    pub fn ado_git(&self) -> Option<String> {
        Self::pick(&self.ado_git, "ETHER_ADO_GIT")
    }
}

/// The team space of a deployment.
pub const DEFAULT_SPACE: &str = "default";

fn default_http() -> String {
    "127.0.0.1:4747".into()
}
fn default_slots() -> usize {
    2
}
fn default_space_lease_ms() -> u64 {
    15_000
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
            base_url: None,
            slots: default_slots(),
            bucket: None,
            sandbox: default_sandbox(),
            web: None,
            space_lease_ms: default_space_lease_ms(),
            run_lease_ms: default_run_lease_ms(),
            scheduler: default_scheduler(),
            pr_poll_ms: default_pr_poll_ms(),
            git_hosts: GitHosts::default(),
            copilot_hosts: CopilotHosts::default(),
            msb_home: None,
            stop_runs_ms: default_stop_runs_ms(),
            stop_drain_ms: default_stop_drain_ms(),
            ship_group_ms: default_ship_group_ms(),
            update_seed: None,
            update_program: None,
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
        serde_json::from_slice(&raw).map_err(io::Error::other)
    }

    pub fn save(&self, dir: &Path) -> io::Result<()> {
        fs::create_dir_all(dir)?;
        let raw = serde_json::to_vec_pretty(self).map_err(io::Error::other)?;
        fs::write(dir.join("config.json"), raw)
    }
}

/// The default data folder of a node, in the user's own profile.
pub fn default_data_dir() -> PathBuf {
    let env = |k: &str| std::env::var_os(k).map(PathBuf::from);
    if cfg!(windows) {
        if let Some(d) = env("LOCALAPPDATA") {
            return d.join("ether");
        }
    } else if cfg!(target_os = "macos") {
        if let Some(h) = env("HOME") {
            return h.join("Library/Application Support/ether");
        }
    } else if let Some(d) = env("XDG_DATA_HOME") {
        return d.join("ether");
    } else if let Some(h) = env("HOME") {
        return h.join(".local/share/ether");
    }
    PathBuf::from("ether-data")
}

/// Makes the data folder private to the node's user. On Unix it sets mode
/// 0700. On Windows a folder takes the access list of its parent, so this
/// returns a warning when the folder is not inside the user's profile.
pub fn secure_dir(dir: &Path) -> io::Result<Option<String>> {
    fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
        Ok(None)
    }
    #[cfg(not(unix))]
    {
        let dir = fs::canonicalize(dir)?;
        let profile = std::env::var_os("USERPROFILE").map(PathBuf::from);
        let inside = profile
            .and_then(|p| fs::canonicalize(p).ok())
            .is_some_and(|p| dir.starts_with(p));
        Ok((!inside).then(|| {
            format!(
                "the data folder {} is not inside the user's profile; make sure only this user can read it",
                dir.display()
            )
        }))
    }
}
