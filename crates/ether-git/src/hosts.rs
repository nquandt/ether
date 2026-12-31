//! The Git hosts: their addresses, and the client of the one that a repository
//! is on.

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use std::net::IpAddr;
use utoipa::ToSchema;

/// Hears the HTTP status of each answer that a client gets, so that the node
/// sees when a host refuses a credential.
pub type Ear = Arc<dyn Fn(u16) + Send + Sync>;

/// GitHub: Git on `github.com`, REST on `api.github.com`.
pub const GITHUB: &str = "github.com";

pub const GITHUB_API: &str = "api.github.com";

/// Azure DevOps: Git and REST on `dev.azure.com` and the older
/// `<org>.visualstudio.com`.
pub const ADO: &str = "dev.azure.com";
pub const ADO_OLD: &str = "*.visualstudio.com";

/// Whether `host` is one of the Git hosts above.
fn is_git_host(host: &str) -> bool {
    let h = host.to_ascii_lowercase();
    [GITHUB, GITHUB_API, ADO].contains(&&*h) || h.ends_with(&ADO_OLD[1..])
}

/// Whether `h` can be a package host: a public DNS name, or `*.` and one, with
/// no scheme, port, path or address. A Git host has its own rules.
pub fn check_feed_host(h: &str) -> Result<(), String> {
    let name = h.strip_prefix("*.").unwrap_or(h);
    let label = |l: &str| {
        !l.is_empty()
            && l.len() <= 63
            && !l.starts_with('-')
            && !l.ends_with('-')
            && l.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
    };
    let labels: Vec<&str> = name.split('.').collect();
    let numeric = labels
        .last()
        .is_some_and(|l| l.chars().all(|c| c.is_ascii_digit()));
    if labels.len() < 2 || numeric || !labels.iter().all(|l| label(l)) {
        return Err(format!(
            "{h} is not a host name: give packages.example.com or *.example.com, with no scheme, port or path"
        ));
    }
    if name.ends_with(".localhost") {
        return Err(format!("{h} is a loopback name"));
    }
    let url = reqwest::Url::parse(&format!("https://{name}"))
        .map_err(|_| format!("{h} is not a valid DNS name"))?;
    if url
        .host_str()
        .is_some_and(|host| host.parse::<IpAddr>().is_ok())
    {
        return Err(format!("{h} is an IP address, not a DNS name"));
    }
    if is_git_host(name) || h == ADO_OLD {
        return Err(format!(
            "{h} is a Git host: it has its own rules and cannot be a feed"
        ));
    }
    Ok(())
}

/// The addresses of the Git hosts, for a test or a self-hosted host, and the
/// Azure DevOps organization of a deployment. Each one falls back to its
/// environment variable (`ETHER_GITHUB_API`, `ETHER_GITHUB_GIT`,
/// `ETHER_GITHUB_FILES`, `ETHER_ADO_GIT`, `ETHER_ADO_PKGS`,
/// `ETHER_ADO_ORG`), then to the public host. Who signs in
/// to Azure DevOps is not here: the run's acting identity decides (see
/// `ether_identity::sandbox`).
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
    /// The setting `v`, else the environment variable `var`.
    pub fn pick(v: &Option<String>, var: &str) -> Option<String> {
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
    pub fn github_url(&self, public: &reqwest::Url) -> String {
        let host = public.host_str().unwrap_or_default();
        let base = match host {
            GITHUB => self.github_git(),
            GITHUB_API => self.github_api(),
            _ => match Self::pick(&self.github_files, "ETHER_GITHUB_FILES") {
                Some(b) => format!("{b}/{host}"),
                None => format!("https://{host}"),
            },
        };
        let q = public.query().map(|q| format!("?{q}")).unwrap_or_default();
        format!("{base}{}{q}", public.path())
    }

    /// Where the node calls a public URL of Azure Artifacts or its storage.
    pub fn ado_pkgs_url(&self, public: &reqwest::Url) -> String {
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

#[derive(Serialize, ToSchema)]
pub struct Repo {
    pub full_name: String,
    pub default_branch: String,
    pub private: bool,
}

/// The client of the host of a repository.
pub enum Host {
    Github(crate::github::Github),
    Ado(crate::ado::Ado),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_package_host_is_a_public_name_and_no_git_host() {
        for h in [
            "packages.example.com",
            "*.feeds.example.com",
            "npm.pkg.github.com",
            "visualstudio.com",
        ] {
            assert_eq!(check_feed_host(h), Ok(()));
        }
        for (h, says) in [
            ("github.com", "Git host"),
            ("api.github.com", "Git host"),
            ("DEV.azure.com", "Git host"),
            ("acme.visualstudio.com", "Git host"),
            ("*.visualstudio.com", "Git host"),
            ("x.localhost", "loopback"),
            ("localhost", "not a host name"),
            ("10.0.0.1", "not a host name"),
            ("127.0.0.0x1", "IP address"),
            ("0x7f.0.0.0x1", "IP address"),
            ("packages.example.com:8443", "not a host name"),
        ] {
            let why = check_feed_host(h).unwrap_err();
            assert!(why.contains(says), "{h}: {why}");
        }
    }
}
