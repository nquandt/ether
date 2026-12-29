//! What a Git host says about people: who wrote something, the new issues, work
//! items and pull requests, and the reviews.

use ether_data::types::{EventKind, ProjectRepo, ReviewState, SourceRef};

/// A new issue, work item or PR on the Git host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostEvent {
    /// Unique per host and repository, for example `github:o/r:issue:7`.
    pub id: String,
    pub kind: EventKind,
    pub number: u64,
    pub title: String,
    pub body: String,
    pub url: String,
    /// When it happened on the host, in ms.
    pub created: u64,
    /// Who opened it.
    pub author: Author,
}

impl HostEvent {
    pub fn source(&self, r: &ProjectRepo) -> SourceRef {
        SourceRef {
            host: r.host,
            repo: r.name.clone(),
            kind: self.kind,
            number: self.number,
            url: self.url.clone(),
        }
    }
}

/// The account on the Git host that wrote something.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Author {
    /// The GitHub login, or the Azure DevOps unique name (the sign-in name).
    pub login: String,
    /// The Azure DevOps identity ID; empty on GitHub.
    pub id: String,
    pub bot: bool,
}

impl Author {
    /// From a GitHub `user` (null for a deleted account).
    pub fn github(user: &serde_json::Value) -> Author {
        let login = user["login"].as_str().unwrap_or_default().to_string();
        Author {
            bot: user["type"].as_str() == Some("Bot") || login.ends_with("[bot]"),
            login,
            id: String::new(),
        }
    }

    /// From an Azure DevOps identity (`createdBy`, `author`, a reviewer).
    pub fn ado(identity: &serde_json::Value) -> Author {
        Author {
            login: identity["uniqueName"].as_str().unwrap_or_default().into(),
            id: identity["id"].as_str().unwrap_or_default().into(),
            bot: false,
        }
    }
}

/// A reviewer's decision on a PR.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Vote {
    Approve,
    Changes,
    /// Takes back the reviewer's earlier decision.
    Dismiss,
}

#[derive(Clone, Debug)]
pub struct Decision {
    pub by: Author,
    pub vote: Vote,
}

/// The review decision from the decisions in the order they were given: the
/// latest one of each reviewer counts, and any request for changes wins over
/// approvals.
pub fn review_state(decisions: &[Decision]) -> ReviewState {
    let mut latest: Vec<&Decision> = Vec::new();
    for d in decisions {
        latest.retain(|x| x.by != d.by);
        latest.push(d);
    }
    if latest.iter().any(|d| d.vote == Vote::Changes) {
        ReviewState::ChangesRequested
    } else if latest.iter().any(|d| d.vote == Vote::Approve) {
        ReviewState::Approved
    } else {
        ReviewState::None
    }
}

/// At most `max` bytes of `s`, cut between two characters.
pub fn clip(s: &str, max: usize) -> &str {
    let mut n = s.len().min(max);
    while !s.is_char_boundary(n) {
        n -= 1;
    }
    &s[..n]
}

/// A name from outside on one line, with no control characters.
pub fn one_line(s: &str) -> String {
    s.chars().filter(|c| !c.is_control()).take(100).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cut_never_splits_a_character() {
        assert_eq!(clip("abc", 10), "abc");
        assert_eq!(clip("a\u{e9}", 2), "a");
        assert_eq!(clip("a\u{e9}", 3), "a\u{e9}");
        assert_eq!(one_line("bui\nld"), "build");
    }
}
