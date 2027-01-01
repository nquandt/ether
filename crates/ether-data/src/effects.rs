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
/// The kind of an effect that updates the title or description of a PR.
pub const UPDATE_PR: &str = "update_pr";

/// Stable ID of the per-thread, per-repository PR description.
pub fn pr_description_id(thread: &str, host: GitHost, repo: &str) -> String {
    let host = serde_json::to_value(host).expect("Git host serializes");
    key_id(
        "prd",
        &[
            thread,
            host.as_str().unwrap_or_default(),
            &repo.to_lowercase(),
        ],
    )
}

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

/// What updates one open PR. The effect may change only fields that still
/// have the value Ether last wrote; a person-owned field is left alone.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UpdatePr {
    pub host: GitHost,
    pub acts_as: ActsAs,
    pub repo: String,
    pub branch: String,
    pub number: u64,
    pub thread: String,
    pub run: String,
    pub title: String,
    pub text: String,
    /// When the agent made this choice ([`PrDescription::updated`]). It makes
    /// the key: one choice is one effect, also when later runs send it again.
    ///
    /// [`PrDescription::updated`]: crate::types::PrDescription::updated
    #[serde(default)]
    pub chosen: u64,
}

/// The footer that Ether adds; agent text never controls it.
pub fn pr_footer(worker: &str, run: &str) -> String {
    format!("Opened by {worker} in Ether (run `{run}`).")
}

/// The whole PR text, with the footer of a run and the hidden outbox marker.
pub fn pr_body(text: &str, worker: &str, run: &str, marker_key: &str) -> String {
    pr_body_with(text, &pr_footer(worker, run), marker_key)
}

/// The whole PR text with a footer that is there already.
pub fn pr_body_with(text: &str, footer: &str, marker_key: &str) -> String {
    let body = if text.is_empty() {
        format!("---\n{footer}")
    } else {
        format!("{text}\n\n---\n{footer}")
    };
    format!("{}\n\n<!-- ether:{marker_key} -->", body.trim_end())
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

/// The effect that updates a PR. Each choice of the agent has its own key and
/// target, so a leader that does not know this effect cannot block others.
pub fn update_pr(p: &UpdatePr, space: &str, now: u64) -> NewEffect {
    let (number, chosen) = (p.number.to_string(), p.chosen.to_string());
    let key = key_id(
        "fx",
        &[
            space, UPDATE_PR, &p.thread, &p.repo, &p.branch, &number, &chosen,
        ],
    );
    NewEffect {
        key: key.clone(),
        kind: UPDATE_PR.into(),
        target: format!("pr-update:{key}"),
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
