//! The settings of the egress layer: which hosts a sandbox may reach, and what
//! each of them is. `config.json` of a node has them, so `ether-config` uses
//! these types.

pub mod feeds;
pub mod github;
pub mod ruled;

use serde::{Deserialize, Serialize};

/// The egress layer of the local sandbox groups.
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
    /// ([`feeds`]).
    #[serde(default)]
    pub feeds: Vec<FeedHost>,
    /// Keep the public package hosts in this file or container environment
    /// authoritative. False by default for a personal node.
    #[serde(default, skip_serializing_if = "is_false")]
    pub locked: bool,
    /// The public package hosts that a sandbox may read, besides `feeds`:
    /// preset names and hosts, `all` or `none` ([`feeds::parse`]). A
    /// local node has `all`, also with a file from before this setting: its
    /// sandboxes had open internet access until 0.1.20. Container mode starts
    /// from `ETHER_EGRESS_FEEDS`, or `none` when it is unset.
    #[serde(default = "all_packages")]
    pub packages: String,
    /// The private Azure Artifacts feeds that a sandbox may read (NuGet and
    /// npm), with its run's own Azure DevOps identity: `<org>/<project>/<feed>`,
    /// `<org>/<feed>` or `<org>`. None by default. A container sets them with
    /// `ETHER_EGRESS_ADO_FEEDS`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ado_feeds: Vec<ether_git::ado_feeds::AdoFeed>,
    /// The public GitHub repositories that a sandbox may read, besides its
    /// run's own: `on` (the default), `off`, or a list of owners and
    /// repositories. A container sets it with `ETHER_EGRESS_GITHUB`.
    #[serde(default)]
    pub github: github::PublicGithub,
    /// Addresses for the names of private feeds (`ether-feeds`) and
    /// of the hosts that they redirect to, in place of DNS:
    /// `"packages.example.com": "10.1.2.3:443"`. For a name that the DNS of
    /// the node does not know.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub resolve: std::collections::BTreeMap<String, std::net::SocketAddr>,
}

fn yes() -> bool {
    true
}

fn is_false(value: &bool) -> bool {
    !value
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
            locked: false,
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
    pub fn all_feeds(&self) -> Result<Vec<FeedHost>, String> {
        let mut out = self.feeds.clone();
        for f in feeds::parse(&self.packages)? {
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
