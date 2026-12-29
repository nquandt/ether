//! Which public GitHub repositories the sandboxes may read, and the hosts of
//! their files. How a read passes: `ether::github_public`.

use serde::{Deserialize, Serialize};

/// Raw files: `/<owner>/<repo>/<ref>/<path>`.
pub const RAW: &str = "raw.githubusercontent.com";
/// Archives: `/<owner>/<repo>/<kind>/<ref>`.
pub const CODELOAD: &str = "codeload.github.com";
/// The ruled hosts that public read adds.
pub const FILE_HOSTS: [&str; 2] = [RAW, CODELOAD];
/// The public roots that a signature of a release file is checked against:
/// Sigstore's own and GitHub's. mise reads them for tools with a build
/// attestation (Python). Open for reads, as a feed is.
pub const SIGNING_HOSTS: [&str; 2] = ["tuf-repo-cdn.sigstore.dev", "tuf-repo.github.com"];

/// Which public repositories the sandboxes may read: `on` (every one),
/// `off`, or a list of owners and repositories (`rust-lang,acme/app`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub enum PublicGithub {
    #[default]
    On,
    Off,
    /// `owner` or `owner/repo`, in lower case.
    Only(Vec<String>),
}

impl PublicGithub {
    pub fn parse(s: &str) -> Result<PublicGithub, String> {
        let mut items: Vec<String> = Vec::new();
        for i in s.split(',') {
            let i = i.trim().to_ascii_lowercase();
            if !i.is_empty() && !items.contains(&i) {
                items.push(i);
            }
        }
        match items.as_slice() {
            [] => return Ok(PublicGithub::Off),
            [one] if one == "on" => return Ok(PublicGithub::On),
            [one] if one == "off" || one == "none" => return Ok(PublicGithub::Off),
            _ => {}
        }
        for i in &items {
            let ok = match i.split_once('/') {
                Some((o, r)) => is_name(o) && is_name(r),
                None => is_name(i) && !["on", "off", "none"].contains(&i.as_str()),
            };
            if !ok {
                return Err(format!(
                    "{i:?} is not a GitHub owner or repository: give `on`, `off`, or a list such as rust-lang,acme/app"
                ));
            }
        }
        Ok(PublicGithub::Only(items))
    }

    pub fn is_on(&self) -> bool {
        *self != PublicGithub::Off
    }

    pub fn allows(&self, owner: &str, repo: &str) -> bool {
        match self {
            PublicGithub::On => true,
            PublicGithub::Off => false,
            PublicGithub::Only(list) => {
                let full = format!("{owner}/{repo}").to_ascii_lowercase();
                list.iter()
                    .any(|i| *i == full || i.eq_ignore_ascii_case(owner))
            }
        }
    }
}

impl std::fmt::Display for PublicGithub {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PublicGithub::On => f.write_str("on"),
            PublicGithub::Off => f.write_str("off"),
            PublicGithub::Only(l) => f.write_str(&l.join(",")),
        }
    }
}

impl From<PublicGithub> for String {
    fn from(p: PublicGithub) -> String {
        p.to_string()
    }
}

impl TryFrom<String> for PublicGithub {
    type Error = String;
    fn try_from(s: String) -> Result<Self, String> {
        PublicGithub::parse(&s)
    }
}

/// A name of an owner or a repository, as a path segment.
pub fn is_name(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 100
        && s != "."
        && s != ".."
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_setting_is_on_off_or_a_list() {
        let p = |s: &str| PublicGithub::parse(s);
        assert_eq!(PublicGithub::default(), PublicGithub::On);
        assert_eq!(p(" On "), Ok(PublicGithub::On));
        for s in ["off", "none", "", " , "] {
            assert_eq!(p(s), Ok(PublicGithub::Off), "{s:?}");
        }
        let l = p("Rust-Lang, acme/App ,rust-lang").unwrap();
        assert_eq!(l.to_string(), "rust-lang,acme/app");
        assert!(l.allows("rust-lang", "cargo") && l.allows("Acme", "app"));
        assert!(!l.allows("acme", "other") && !l.allows("rust", "lang"));
        for s in [
            "on,acme",
            "off,acme",
            "https://github.com/acme",
            "acme/*",
            "a/b/c",
            "acme/..",
            "/app",
            "a b",
        ] {
            assert!(p(s).is_err(), "{s:?}");
        }
        // As config.json carries it.
        let j = serde_json::to_string(&l).unwrap();
        assert_eq!(j, "\"rust-lang,acme/app\"");
        assert_eq!(serde_json::from_str::<PublicGithub>(&j).unwrap(), l);
        assert!(serde_json::from_str::<PublicGithub>("\"a b\"").is_err());
    }
}
