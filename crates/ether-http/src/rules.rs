//! Where a request runs, when that is not simply the node that gets it. Each
//! feature says it as data beside its routes, and `ether` does what it says:
//! so `ether` has one way to the other nodes, with no name of a feature in it.

use axum::http::Method;
use ether_core::Core;
use ether_data::types::Deployment;

/// Where the requests at some paths of a feature run. A path with no rule runs
/// on the node that gets the request.
#[derive(Clone, Copy)]
pub struct Rule {
    /// The paths under `/api/v1`, such as `/s/*/threads/*/files/**`. `*` is one
    /// part of a path; `**` at the end is all that follows, also nothing. With
    /// a method in front (`DELETE /backends/*`), only its requests.
    pub paths: &'static [&'static str],
    pub runs: Runs,
}

/// The node that runs a request.
#[derive(Clone, Copy)]
pub enum Runs {
    /// The one that gets it. For an exception from a rule that comes later.
    Here,
    /// The one that gets it, and another node may send it there with
    /// [`Nodes`](crate::Nodes), whoever leads.
    Asked,
    /// The leader of the space in the path (`/s/{space}/…`), else of the
    /// deployment space. A leader that does not say `cap` does not get it:
    /// one of an earlier version answers a path that it does not know with the
    /// page of the web app. A new path always needs a `cap`.
    Leader { cap: Option<&'static str> },
    /// The one that the settings of the deployment choose.
    Chosen(Chosen),
}

/// A node that the settings of the deployment choose. While they choose none,
/// the request runs on the node that gets it.
#[derive(Clone, Copy)]
pub struct Chosen {
    pub node: fn(&Deployment) -> Option<&str>,
    /// What the node must say that it can do.
    pub cap: &'static str,
    /// The largest body, in bytes.
    pub max_body: usize,
    /// What a person reads when it does not answer: "the node with …".
    pub name: &'static str,
}

impl Chosen {
    /// The node, if it is not this one.
    pub async fn other(&self, core: &Core) -> Option<String> {
        let deployment = core.deployment().await.ok().flatten()?;
        let node = (self.node)(&deployment)?;
        (node != core.node_id).then(|| node.to_string())
    }
}

/// The rule for a request: the first one that has its path.
pub fn rule<'a>(
    rules: impl IntoIterator<Item = &'a Rule>,
    method: &Method,
    path: &str,
) -> Option<&'a Rule> {
    let has = |r: &&Rule| r.paths.iter().any(|p| covers(p, method, path));
    rules.into_iter().find(has)
}

fn covers(pattern: &str, method: &Method, path: &str) -> bool {
    let pattern = match pattern.split_once(' ') {
        Some((only, _)) if only != method.as_str() => return false,
        Some((_, pattern)) => pattern,
        None => pattern,
    };
    let mut parts = path.split('/');
    for want in pattern.split('/') {
        let part = parts.next();
        if let Some(start) = want.strip_suffix("**") {
            return part.unwrap_or_default().starts_with(start);
        }
        if part.is_none_or(|p| want != "*" && want != p) {
            return false;
        }
    }
    parts.next().is_none()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pattern_has_the_paths_that_it_says() {
        for (pattern, yes, no) in [
            (
                "/me",
                vec!["/me"],
                vec!["/", "/me/", "/me/x", "/mee", "me", "//me"],
            ),
            (
                "/a/*/b",
                vec!["/a/1/b", "/a//b"],
                vec!["/a/b", "/a/1/b/c", "/a/1/2/b"],
            ),
            ("/a/*", vec!["/a/1", "/a/"], vec!["/a", "/a/1/2"]),
            (
                "/a/**",
                vec!["/a", "/a/", "/a/1", "/a/1/2"],
                vec!["/ab", "/"],
            ),
            (
                "/a/b**",
                vec!["/a/b", "/a/bc", "/a/b/c"],
                vec!["/a", "/a/c"],
            ),
        ] {
            for path in yes {
                assert!(covers(pattern, &Method::GET, path), "{pattern} {path}");
            }
            for path in no {
                assert!(!covers(pattern, &Method::GET, path), "{pattern} {path}");
            }
        }
        assert!(covers("PUT /a/*", &Method::PUT, "/a/1"));
        assert!(!covers("PUT /a/*", &Method::GET, "/a/1"));
    }

    #[test]
    fn the_first_rule_counts() {
        let new = |paths, runs| Rule { paths, runs };
        let rules = [
            new(&["/git/app/**"], Runs::Here),
            new(&["/git/**", "/work"], Runs::Leader { cap: None }),
        ];
        let runs = |path| rule(&rules, &Method::GET, path).map(|r| r.runs);
        assert!(matches!(runs("/git/app/x"), Some(Runs::Here)));
        assert!(matches!(runs("/git/1"), Some(Runs::Leader { cap: None })));
        assert!(matches!(runs("/work"), Some(Runs::Leader { cap: None })));
        assert!(runs("/version").is_none());
    }
}
