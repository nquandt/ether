//! What a change of a space asks for outside of it: a PR, a comment on the Git
//! host. The write of the change adds the effect to the outbox of the space
//! (`NewEffect`), so whoever makes one needs no Git host. The leader of the
//! space carries it out.

use serde::{Deserialize, Serialize};

use crate::model::NewEffect;
use crate::types::{ActsAs, EventKind, GitHost, SourceRef};
use crate::util::key_id;

/// The kind of an effect that opens a PR.
pub const OPEN_PR: &str = "open_pr";
/// The kind of an effect that adds a comment.
pub const COMMENT: &str = "comment";

/// What opens a PR, and what to record when it is open.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct OpenPr {
    pub host: GitHost,
    pub acts_as: ActsAs,
    pub repo: String,
    pub branch: String,
    pub base: String,
    pub title: String,
    /// The body, without the marker.
    pub body: String,
    pub run: String,
    pub thread: String,
    pub worker: String,
    pub project: Option<String>,
    pub agent: Option<String>,
    /// The person the Review item is for.
    pub person: Option<String>,
    /// The team space and the work item of the thread, if any.
    pub team: Option<String>,
    pub work_item: Option<String>,
    /// Where the thread came from: Ether comments there with the PR.
    pub source: Option<SourceRef>,
}

/// Where a comment goes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "on", rename_all = "snake_case")]
pub enum CommentOn {
    /// A PR (its conversation).
    Pr { number: u64 },
    /// A GitHub issue.
    Issue { number: u64 },
    /// An Azure DevOps work item.
    WorkItem { number: u64 },
}

/// What adds a comment.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AddComment {
    pub host: GitHost,
    pub acts_as: ActsAs,
    pub repo: String,
    #[serde(flatten)]
    pub on: CommentOn,
    /// The text, without the marker.
    pub body: String,
}

/// The effect that opens a PR for a branch. One per branch and run: a
/// later run on the same branch updates the PR with a push.
pub fn open_pr(p: &OpenPr, space: &str, now: u64) -> NewEffect {
    NewEffect {
        key: key_id("fx", &[space, OPEN_PR, &p.repo, &p.branch]),
        kind: OPEN_PR.into(),
        target: format!("pr:{}:{}", p.repo, p.branch),
        payload: serde_json::to_value(p).expect("payloads serialize"),
        now,
    }
}

/// The effect that adds a comment; `what` makes the key (the same `what`
/// is the same comment). `target` orders it after the other effects of the
/// same PR or issue.
pub fn comment(c: &AddComment, space: &str, target: String, what: &str, now: u64) -> NewEffect {
    let on = serde_json::to_string(&c.on).expect("payloads serialize");
    NewEffect {
        key: key_id("fx", &[space, COMMENT, &c.repo, &on, what]),
        kind: COMMENT.into(),
        target,
        payload: serde_json::to_value(c).expect("payloads serialize"),
        now,
    }
}

/// The comment on the source of a thread (the issue, work item or PR that
/// a trigger started it for), if it has one.
pub fn source_comment(
    src: &SourceRef,
    acts_as: &ActsAs,
    space: &str,
    what: &str,
    body: String,
    now: u64,
) -> NewEffect {
    let on = match (src.host, src.kind) {
        (_, EventKind::PullRequest) => CommentOn::Pr { number: src.number },
        (GitHost::Github, EventKind::Issue) => CommentOn::Issue { number: src.number },
        (GitHost::AzureDevops, EventKind::Issue) => CommentOn::WorkItem { number: src.number },
    };
    let c = AddComment {
        host: src.host,
        acts_as: acts_as.clone(),
        repo: src.repo.clone(),
        on,
        body,
    };
    comment(&c, space, format!("src:{}", src.url), what, now)
}
