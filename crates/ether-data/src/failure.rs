//! Why a run failed, for the box in its thread: what ran out, what the run
//! did at that time, and whether a retry with more room is possible.

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::sandbox::DISK_GB;
use crate::sandbox::SandboxKind;
use crate::sandbox::Size;
use crate::sandbox_settings::{MoreRoom, SandboxLimits, has_size};

/// What the runner says of a repository with no commit.
const EMPTY_AT_RUNNER: &str = "the repository is empty";

/// The text for a repository with no commit.
pub fn empty_repo(name: &str) -> String {
    format!(
        "The repository {name} is empty. An agent needs a first commit to start from. \
         Add one, for example a README, then send a message here."
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum FailureKind {
    /// The sandbox ran out of memory.
    Memory,
    /// The sandbox ran out of disk.
    Disk,
    /// The repository has no commit.
    EmptyRepo,
    #[serde(other)]
    Other,
}

/// Why the run failed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct Failure {
    pub kind: FailureKind,
    /// The command that ran when it failed.
    #[serde(default)]
    pub during: Option<String>,
    /// The memory or disk that the sandbox had, in GB, if that ran out.
    #[serde(default)]
    pub had_gb: Option<u32>,
    /// A retry can have this much. None: the deployment allows no more, or
    /// more does not help.
    #[serde(default)]
    pub more_gb: Option<u32>,
}

/// One try of a run that failed. The first makes Ether try again by itself.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct FailedTry {
    /// The node that ran it.
    pub node: String,
    pub error: String,
    /// The last step that was saved before it failed.
    pub step: u64,
    pub at: u64,
}

pub fn kind_of(error: &str) -> FailureKind {
    let e = error.to_lowercase();
    let any = |l: &[&str]| l.iter().any(|x| e.contains(x));
    if any(&[
        "out of memory",
        "oomkilled",
        "exit code 137",
        "exit status: 137",
        "exit 137",
    ]) {
        FailureKind::Memory
    } else if any(&["no space left on device", "enospc", "disk is full"]) {
        FailureKind::Disk
    } else if is_empty_repo(error) {
        FailureKind::EmptyRepo
    } else {
        FailureKind::Other
    }
}

/// Only a person can end it: no retry.
pub fn is_empty_repo(error: &str) -> bool {
    error.contains(EMPTY_AT_RUNNER) || error.contains(" is empty. An agent needs a first commit")
}

/// The next size: twice as much, inside the limit.
fn more(had: u32, limit: u32) -> Option<u32> {
    let next = had.saturating_mul(2).min(limit);
    (next > had).then_some(next)
}

impl Failure {
    pub fn of(
        error: &str,
        during: Option<String>,
        kind: SandboxKind,
        size: &Size,
        limits: &SandboxLimits,
    ) -> Failure {
        let what = kind_of(error);
        let gb = |mib: u64| u32::try_from(mib / 1024).unwrap_or(u32::MAX);
        let (had_gb, more_gb) = match what {
            FailureKind::Memory if has_size(kind) => {
                let had = gb(size.memory_mib);
                (Some(had), more(had, limits.memory_gb))
            }
            FailureKind::Disk if has_size(kind) => {
                let had = size.disk_mib.map_or(DISK_GB, gb);
                (Some(had), more(had, limits.disk_gb))
            }
            _ => (None, None),
        };
        Failure {
            kind: what,
            during: during.filter(|_| what != FailureKind::EmptyRepo),
            had_gb,
            more_gb,
        }
    }

    /// The room for a retry with more, by the limits of now.
    pub fn room(&self, limits: &SandboxLimits) -> Option<MoreRoom> {
        let had = self.had_gb?;
        match self.kind {
            FailureKind::Memory => more(had, limits.memory_gb).map(|g| MoreRoom {
                memory_gb: Some(g),
                disk_gb: None,
            }),
            FailureKind::Disk => more(had, limits.disk_gb).map(|g| MoreRoom {
                memory_gb: None,
                disk_gb: Some(g),
            }),
            _ => None,
        }
    }

    /// The answers of the Inbox item.
    pub fn options(&self) -> Vec<String> {
        let mut l: Vec<String> = Vec::new();
        l.extend(self.more_gb.map(|g| format!("{RETRY_WITH}{g} GB")));
        l.push(RETRY.into());
        l
    }
}

/// The answers of a failed run in the Inbox.
pub const RETRY: &str = "Retry";
pub const RETRY_WITH: &str = "Retry with ";

#[cfg(test)]
mod tests {
    use super::*;

    fn of(e: &str, kind: SandboxKind, l: &SandboxLimits) -> Failure {
        Failure::of(e, Some("npm test".into()), kind, &Size::default(), l)
    }

    #[test]
    fn more_room_only_where_it_helps_and_is_allowed() {
        let mut l = SandboxLimits::default();
        let oom = "the runner stopped: the sandbox ran out of memory";
        let f = of(oom, SandboxKind::Microsandbox, &l);
        assert_eq!(
            (f.kind, f.had_gb, f.more_gb),
            (FailureKind::Memory, Some(4), Some(8))
        );
        assert_eq!(f.options(), ["Retry with 8 GB", "Retry"]);
        assert_eq!(f.room(&l).unwrap().memory_gb, Some(8));
        // The limit went down after the failure.
        l.memory_gb = 4;
        assert_eq!(f.room(&l), None);
        assert_eq!(of(oom, SandboxKind::Microsandbox, &l).options(), ["Retry"]);
        l.memory_gb = 6;
        assert_eq!(of(oom, SandboxKind::Aca, &l).more_gb, Some(6));
        // A host sandbox has the memory of the machine.
        assert_eq!(of(oom, SandboxKind::Host, &l).more_gb, None);

        let full = "ENOSPC: no space left on device";
        assert_eq!(of(full, SandboxKind::Host, &l).more_gb, None);
        for kind in [SandboxKind::Microsandbox, SandboxKind::Aca] {
            let f = of(full, kind, &l);
            assert_eq!((f.had_gb, f.more_gb), (Some(20), Some(40)));
            assert_eq!(f.room(&l).unwrap().disk_gb, Some(40));
        }
        assert_eq!(
            of("the model said no", SandboxKind::Aca, &l).options(),
            ["Retry"]
        );
    }

    #[test]
    fn an_empty_repository_is_known_in_each_wording() {
        let l = SandboxLimits::default();
        let new = empty_repo("o/r");
        let old = "could not clone o/r: the repository is empty: it has no branch yet";
        for e in [&new, old] {
            assert!(is_empty_repo(e), "{e}");
            let f = of(e, SandboxKind::Microsandbox, &l);
            assert_eq!((f.kind, f.during), (FailureKind::EmptyRepo, None));
        }
        assert!(!is_empty_repo("the disk is empty"));
    }
}
