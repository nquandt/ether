//! The hosts that the egress gateway has rules for.

use ether_git::hosts::{GITHUB, GITHUB_API};
use ether_sandbox::sandbox::egress::host_matches;

use crate::config::{EgressConfig, FeedHost};
use crate::github_public::{FILE_HOSTS, SIGNING_HOSTS};

/// Azure DevOps: Git and REST on `dev.azure.com` and the older
/// `<org>.visualstudio.com`.
pub const ADO: &str = "dev.azure.com";
pub const ADO_OLD: &str = "*.visualstudio.com";

/// The ruled hosts: the Git hosts, GitHub's file hosts when public
/// repositories may be read, and the configured feeds.
pub fn ruled_hosts(cfg: &EgressConfig) -> Vec<String> {
    // The private feeds first: on ACA the first rule that matches wins, and
    // `<org>.pkgs.visualstudio.com` is under a pattern of the Git hosts.
    let mut v = crate::ado_feeds::hosts(&cfg.ado_feeds);
    v.extend([GITHUB, GITHUB_API, ADO, ADO_OLD].map(String::from));
    if cfg.github.is_on() {
        v.extend(FILE_HOSTS.map(String::from));
        v.extend(SIGNING_HOSTS.map(String::from));
    }
    for f in &cfg.feeds {
        let h = f.host.to_ascii_lowercase();
        if !v.contains(&h) {
            v.push(h);
        }
    }
    v
}

/// What a ruled host is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RuledKind {
    /// `github.com`: Git.
    GithubGit,
    /// `api.github.com`: REST.
    GithubApi,
    /// `dev.azure.com`, `*.visualstudio.com`: Git and REST.
    Ado,
    /// `raw.githubusercontent.com`, `codeload.github.com`: public files.
    GithubFiles,
    Feed(FeedHost),
    /// `pkgs.dev.azure.com`, `<org>.pkgs.visualstudio.com`: private feeds.
    AdoFeed,
}

/// What `host` is for the Git hosts and `feeds`.
pub fn kind_of(host: &str, feeds: &[FeedHost]) -> Option<RuledKind> {
    if host.eq_ignore_ascii_case(GITHUB) {
        Some(RuledKind::GithubGit)
    } else if host.eq_ignore_ascii_case(GITHUB_API) {
        Some(RuledKind::GithubApi)
    } else if host_matches(ADO, host) || host_matches(ADO_OLD, host) {
        Some(RuledKind::Ado)
    } else {
        feeds
            .iter()
            .find(|f| host_matches(&f.host, host))
            .cloned()
            .map(RuledKind::Feed)
    }
}
