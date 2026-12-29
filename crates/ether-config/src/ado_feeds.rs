//! The private feeds of Azure Artifacts that a deployment allows. How a call
//! to one passes: `ether::ado_feeds`.

use serde::{Deserialize, Serialize};

/// The package host, with the organization in the path.
pub const PKGS: &str = "pkgs.dev.azure.com";
/// The older one: `<org>.pkgs.visualstudio.com`.
const PKGS_OLD: &str = ".pkgs.visualstudio.com";

/// The feeds that a deployment allows: one feed, or every feed of an
/// organization. As text: `<org>`, `<org>/<feed>` (a feed of the
/// organization) or `<org>/<project>/<feed>`. In lower case.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct AdoFeed {
    pub org: String,
    pub project: Option<String>,
    /// None: every feed of the organization.
    pub feed: Option<String>,
}

impl TryFrom<String> for AdoFeed {
    type Error = String;
    fn try_from(s: String) -> Result<AdoFeed, String> {
        let t = s.trim().to_lowercase();
        let parts: Vec<&str> = t.split('/').map(str::trim).collect();
        let (org, project, feed) = match parts.as_slice() {
            [o] => (*o, None, None),
            [o, f] => (*o, None, Some(*f)),
            [o, p, f] => (*o, Some(*p), Some(*f)),
            _ => ("", None, None),
        };
        if !is_org(org) || !project.iter().chain(&feed).all(|n| is_name(n)) {
            return Err(format!(
                "{s:?} is not an Azure Artifacts feed: give <organization>/<project>/<feed>, <organization>/<feed> for a feed of the organization, or <organization> for all its feeds, with no URL"
            ));
        }
        Ok(AdoFeed {
            org: org.into(),
            project: project.map(String::from),
            feed: feed.map(String::from),
        })
    }
}

impl From<AdoFeed> for String {
    fn from(f: AdoFeed) -> String {
        f.to_string()
    }
}

impl std::fmt::Display for AdoFeed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.org)?;
        for part in self.project.iter().chain(&self.feed) {
            write!(f, "/{part}")?;
        }
        Ok(())
    }
}

/// The feeds of a comma-separated list. `none` or an empty list is no feed.
pub fn parse(list: &str) -> Result<Vec<AdoFeed>, String> {
    let mut out: Vec<AdoFeed> = Vec::new();
    for i in list.split(',').map(str::trim).filter(|i| !i.is_empty()) {
        let f = AdoFeed::try_from(i.to_string())?;
        if !out.contains(&f) {
            out.push(f);
        }
    }
    let none = |f: &AdoFeed| f.org == "none" && f.feed.is_none();
    match out.as_slice() {
        [one] if none(one) => Ok(Vec::new()),
        l if l.iter().any(none) => Err("none is not a feed: give it alone, for no feed".into()),
        _ => Ok(out),
    }
}

pub fn is_org(s: &str) -> bool {
    !s.is_empty()
        && !s.starts_with('-')
        && !s.ends_with('-')
        && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

/// A name of a project or a feed (decoded): it may have spaces and dots.
pub fn is_name(s: &str) -> bool {
    !s.is_empty()
        && s != "."
        && s != ".."
        && !s.starts_with('_')
        && !s
            .chars()
            .any(|c| c.is_control() || "/\\%?#@*:;<>|\"".contains(c))
}

/// Whether `host` serves Azure Artifacts feeds.
pub fn is_host(host: &str) -> bool {
    org_of(host).is_some() || host.eq_ignore_ascii_case(PKGS)
}

/// The organization in the older host name.
pub fn org_of(host: &str) -> Option<String> {
    let h = host.trim_end_matches('.').to_ascii_lowercase();
    h.strip_suffix(PKGS_OLD)
        .filter(|o| is_org(o))
        .map(String::from)
}

/// The ruled hosts of the allowed feeds, by their full names.
pub fn hosts(allowed: &[AdoFeed]) -> Vec<String> {
    let mut v = Vec::new();
    if !allowed.is_empty() {
        v.push(PKGS.to_string());
    }
    for f in allowed {
        let h = format!("{}{PKGS_OLD}", f.org);
        if !v.contains(&h) {
            v.push(h);
        }
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_setting_names_feeds_and_organizations() {
        let l = parse(" Acme/Web App/Packages , acme/shared,other, acme/shared").unwrap();
        let text: Vec<String> = l.iter().map(ToString::to_string).collect();
        assert_eq!(text, ["acme/web app/packages", "acme/shared", "other"]);
        let json = serde_json::to_string(&l).unwrap();
        assert_eq!(serde_json::from_str::<Vec<AdoFeed>>(&json).unwrap(), l);
        for s in ["", " , ", "none", " None "] {
            assert_eq!(parse(s).unwrap(), vec![], "{s:?}");
        }
        for bad in [
            "none,acme",
            "https://pkgs.dev.azure.com/acme",
            "pkgs.dev.azure.com/acme/web",
            "acme/web/packages/nuget",
            "acme/",
            "acme//packages",
            "acme/web/..",
            "acme/*",
            "acme/web/packages@release",
            "ac me",
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_hosts_are_full_names_and_only_with_the_setting() {
        assert!(hosts(&[]).is_empty());
        assert_eq!(
            hosts(&parse("acme/a,acme/b,other").unwrap()),
            [
                "pkgs.dev.azure.com",
                "acme.pkgs.visualstudio.com",
                "other.pkgs.visualstudio.com"
            ]
        );
        assert!(is_host("PKGS.dev.azure.com") && is_host("acme.pkgs.visualstudio.com"));
        for h in [
            "dev.azure.com",
            "acme.visualstudio.com",
            "a.b.pkgs.visualstudio.com",
            "pkgs.visualstudio.com",
            "pkgs.dev.azure.com.example.com",
        ] {
            assert!(!is_host(h), "{h}");
        }
    }
}
