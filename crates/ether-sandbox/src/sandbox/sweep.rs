//! The orphan sweep (design, section 5, "Recovery").
//!
//! - **Who.** A shared group (the ACA group, which every node reaches) is
//!   swept by the leader of the deployment space, under its lease: the
//!   sweep stops at the first sandbox after the lease is lost. A local group
//!   is its machine's only, so each node sweeps its own, every
//!   [`SWEEP_EVERY`] (see "Sandbox groups" in `docs/decisions.md`).
//!   A node whose group holds the ACA group next to its machine's kind
//!   reports the whole group shared, so only the leader sweeps it then.
//! - **What.** It lists the deployment's sandboxes by the `ether.deployment`
//!   label and deletes each one whose run is gone or not running (queued,
//!   paused, done, failed, stopped), or whose epoch is older than the run's.
//!   A sandbox in state `Unknown`, or whose run cannot be read now, is left
//!   for the next pass, never treated as stopped. A sandbox that is kept
//!   between the turns of a thread is not an orphan: its holder ends it
//!   (`ether::kept::view`).
//! - **At node start**, before the node takes any run, it deletes every
//!   sandbox of its own machine's group that it made itself
//!   ([`sweep_own`]): a sandbox of an earlier process of the node serves no
//!   run any more. A kept one stays for the node's keeper, which takes it
//!   over (a shared group) or deletes it.
//! - **Before a create**, the node deletes the run's sandboxes of an older
//!   epoch ([`clear_older`], from `Remote::start`): a node that lost the run
//!   (it died mid-turn) left its sandbox, which a shared group keeps.

use std::collections::BTreeMap;
use std::future::Future;
use std::time::Duration;

use super::*;
use ether_data::types::RunState;

/// How often a node sweeps (a shared group: the leader only).
pub const SWEEP_EVERY: Duration = Duration::from_secs(5 * 60);

/// What the store says of a sandbox's run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RunView {
    /// The run is not in its space (or the sandbox names no run).
    Missing,
    /// The space does not answer now, or this node may not read it.
    Unreadable,
    /// It is kept for its thread, or a later run of the thread uses it.
    Kept,
    Found {
        state: RunState,
        epoch: u64,
        /// The run's current sandbox (`runner_sandbox`); empty if none.
        sandbox: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
    Keep,
    /// Delete it, and why.
    Destroy(&'static str),
    /// Leave it for the next pass, and why.
    Leave(&'static str),
}

/// What to do with one sandbox.
pub fn verdict(info: &SandboxInfo, run: &RunView) -> Verdict {
    if info.state == SandboxState::Unknown {
        return Verdict::Leave("its state is unknown");
    }
    let Some(epoch) = info.epoch() else {
        return Verdict::Destroy("it names no epoch");
    };
    match run {
        RunView::Unreadable => Verdict::Leave("its run cannot be read now"),
        RunView::Missing => Verdict::Destroy("its run is gone"),
        RunView::Kept => Verdict::Keep,
        RunView::Found {
            state,
            epoch: cur,
            sandbox,
        } => {
            if !matches!(state, RunState::Running | RunState::NeedsInput) {
                Verdict::Destroy("its run is not running")
            } else if *sandbox == info.owner() {
                // The run's current sandbox, adopted at a newer epoch than
                // the one that made it.
                Verdict::Keep
            } else if epoch < *cur {
                Verdict::Destroy("its epoch is older than the run's")
            } else {
                Verdict::Keep
            }
        }
    }
}

/// What a sweep did.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct SweepReport {
    pub kept: u32,
    pub destroyed: Vec<String>,
    pub left: Vec<String>,
    pub errors: Vec<String>,
    /// The lease was lost during the sweep, and it stopped.
    pub stopped: bool,
}

/// Sweeps the sandboxes of `deployment` in `group`. `lookup(space, run,
/// sandbox)` reads what the store has of a sandbox; `holds()` says whether this node may still sweep (the
/// deployment lease for a shared group; always true for a local one). It is
/// checked before each delete.
pub async fn sweep<L, F>(
    group: &dyn SandboxGroup,
    deployment: &str,
    lookup: L,
    holds: impl Fn() -> bool,
) -> Result<SweepReport, GroupError>
where
    L: Fn(String, String, String) -> F,
    F: Future<Output = RunView>,
{
    let want = BTreeMap::from([(LABEL_DEPLOYMENT.to_string(), deployment.to_string())]);
    let mut report = SweepReport::default();
    for info in group.list(&want).await? {
        let run = match (info.label(LABEL_SPACE), info.label(LABEL_RUN)) {
            (Some(space), Some(run)) => {
                lookup(space.to_string(), run.to_string(), info.owner().into()).await
            }
            _ => RunView::Missing,
        };
        match verdict(&info, &run) {
            Verdict::Keep => report.kept += 1,
            Verdict::Leave(_) => report.left.push(info.sb.name.clone()),
            Verdict::Destroy(why) => {
                if !holds() {
                    report.stopped = true;
                    return Ok(report);
                }
                match group.destroy(&info.sb).await {
                    Ok(()) => {
                        ether_data::log::log_line(&format!(
                            "sweep: removed sandbox {}: {why}",
                            info.sb.name
                        ));
                        report.destroyed.push(info.sb.name.clone());
                    }
                    Err(e) => report.errors.push(format!("{}: {e}", info.sb.name)),
                }
            }
        }
    }
    Ok(report)
}

/// At node start: deletes every sandbox of `deployment` that `node` made in
/// this machine's group. The node runs nothing yet, so none of them serves
/// a run, except the current sandbox of a live run (`lookup`, as for
/// [`sweep()`]): that one outlived the node's restart, and the node adopts it.
pub async fn sweep_own<L, F>(
    group: &dyn SandboxGroup,
    deployment: &str,
    node: &str,
    lookup: L,
) -> Result<Vec<String>, GroupError>
where
    L: Fn(String, String, String) -> F,
    F: Future<Output = RunView>,
{
    let want = BTreeMap::from([
        (LABEL_DEPLOYMENT.to_string(), deployment.to_string()),
        (LABEL_NODE.to_string(), node.to_string()),
    ]);
    let mut gone = Vec::new();
    for info in group.list(&want).await? {
        if let (Some(space), Some(run)) = (info.label(LABEL_SPACE), info.label(LABEL_RUN)) {
            match lookup(space.to_string(), run.to_string(), info.owner().into()).await {
                RunView::Found {
                    state: RunState::Running | RunState::NeedsInput,
                    sandbox,
                    ..
                } if sandbox == info.owner() && info.state == SandboxState::Running => continue,
                // Not known yet (the store may not answer this early): the
                // periodic sweep decides later.
                RunView::Unreadable | RunView::Kept => continue,
                _ => {}
            }
        }
        group.destroy(&info.sb).await?;
        gone.push(info.sb.name);
    }
    Ok(gone)
}

/// Before a create: deletes the sandboxes of `run` at an epoch older than
/// `epoch`.
pub async fn clear_older(
    group: &dyn SandboxGroup,
    deployment: &str,
    run: &str,
    epoch: u64,
) -> Result<Vec<String>, GroupError> {
    let want = BTreeMap::from([
        (LABEL_DEPLOYMENT.to_string(), deployment.to_string()),
        (LABEL_RUN.to_string(), run.to_string()),
    ]);
    let mut gone = Vec::new();
    for info in group.list(&want).await? {
        if info.epoch().is_none_or(|e| e < epoch) {
            group.destroy(&info.sb).await?;
            gone.push(info.sb.name);
        }
    }
    Ok(gone)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sandbox::fake::FakeGroup;

    fn info(state: SandboxState, epoch: Option<u64>) -> SandboxInfo {
        let mut l = labels("d", "s", "r", 0, "n", SandboxKind::Host);
        match epoch {
            Some(e) => l.insert(LABEL_EPOCH.into(), e.to_string()),
            None => l.remove(LABEL_EPOCH),
        };
        SandboxInfo {
            sb: SandboxRef {
                name: "x".into(),
                kind: SandboxKind::Host,
            },
            labels: l,
            state,
            size: None,
            image: None,
        }
    }

    #[test]
    fn the_verdicts() {
        let running = |epoch| RunView::Found {
            state: RunState::Running,
            epoch,
            sandbox: String::new(),
        };
        let r = SandboxState::Running;
        assert_eq!(verdict(&info(r, Some(3)), &running(3)), Verdict::Keep);
        // A sandbox made after a newer take than the sweep read is kept.
        assert_eq!(verdict(&info(r, Some(4)), &running(3)), Verdict::Keep);
        assert!(matches!(
            verdict(&info(r, Some(2)), &running(3)),
            Verdict::Destroy(_)
        ));
        assert_eq!(
            verdict(
                &info(r, Some(3)),
                &RunView::Found {
                    state: RunState::NeedsInput,
                    epoch: 3,
                    sandbox: String::new()
                }
            ),
            Verdict::Keep
        );
        for s in [
            RunState::Queued,
            RunState::Paused,
            RunState::Done,
            RunState::Failed,
            RunState::Stopped,
        ] {
            assert!(matches!(
                verdict(
                    &info(r, Some(3)),
                    &RunView::Found {
                        state: s,
                        epoch: 3,
                        sandbox: String::new()
                    }
                ),
                Verdict::Destroy(_)
            ));
        }
        assert!(matches!(
            verdict(&info(r, Some(3)), &RunView::Missing),
            Verdict::Destroy(_)
        ));
        assert!(matches!(
            verdict(&info(r, None), &running(3)),
            Verdict::Destroy(_)
        ));
        // Unknown and unreadable are left, whatever the run says.
        assert!(matches!(
            verdict(&info(SandboxState::Unknown, Some(1)), &RunView::Missing),
            Verdict::Leave(_)
        ));
        assert!(matches!(
            verdict(&info(SandboxState::Stopped, Some(1)), &RunView::Unreadable),
            Verdict::Leave(_)
        ));
    }

    /// A services VM has the verdict of its sandbox, also when a later epoch
    /// of the run took the sandbox over.
    #[tokio::test]
    async fn a_services_vm_has_the_verdict_of_its_sandbox() {
        let mut svc = info(SandboxState::Running, Some(1));
        svc.sb.name = "x-svc".into();
        svc.labels.insert(LABEL_SERVES.into(), "x".into());
        let uses = |sandbox: &str| RunView::Found {
            state: RunState::Running,
            epoch: 3,
            sandbox: sandbox.into(),
        };
        assert_eq!(verdict(&svc, &uses("x")), Verdict::Keep);
        assert!(matches!(verdict(&svc, &uses("y")), Verdict::Destroy(_)));

        let g = FakeGroup::new(SandboxKind::Host, 8);
        g.insert("x-svc", svc.labels.clone(), SandboxState::Running);
        let asked = |_: String, _: String, sandbox: String| async move {
            assert_eq!(sandbox, "x");
            RunView::Found {
                state: RunState::Running,
                epoch: 3,
                sandbox,
            }
        };
        assert_eq!(sweep(&g, "d", asked, || true).await.unwrap().kept, 1);
        assert!(sweep_own(&g, "d", "n", asked).await.unwrap().is_empty());
        let gone = |_: String, _: String, _: String| async { RunView::Missing };
        let r = sweep(&g, "d", gone, || true).await.unwrap();
        assert_eq!(r.destroyed, ["x-svc"]);
    }

    fn put(g: &FakeGroup, dep: &str, run: &str, epoch: u64, node: &str, state: SandboxState) {
        g.insert(
            &sandbox_name(dep, run, epoch),
            labels(dep, "s", run, epoch, node, SandboxKind::Host),
            state,
        );
    }

    #[tokio::test]
    async fn the_sweep_removes_orphans_and_leaves_the_rest() {
        let g = FakeGroup::new(SandboxKind::Host, 16);
        put(&g, "d", "live", 2, "a", SandboxState::Running);
        put(&g, "d", "kept", 1, "a", SandboxState::Suspended);
        put(&g, "d", "live", 1, "a", SandboxState::Stopped);
        put(&g, "d", "done", 1, "b", SandboxState::Running);
        put(&g, "d", "gone", 1, "b", SandboxState::Running);
        put(&g, "d", "dark", 1, "b", SandboxState::Running);
        put(&g, "d", "odd", 1, "b", SandboxState::Unknown);
        put(&g, "other", "gone", 1, "b", SandboxState::Running);
        let lookup = |_space: String, run: String, _sandbox: String| async move {
            match run.as_str() {
                "live" => RunView::Found {
                    state: RunState::Running,
                    epoch: 2,
                    sandbox: String::new(),
                },
                "done" => RunView::Found {
                    state: RunState::Done,
                    epoch: 1,
                    sandbox: String::new(),
                },
                "dark" => RunView::Unreadable,
                "kept" => RunView::Kept,
                _ => RunView::Missing,
            }
        };
        let r = sweep(&g, "d", lookup, || true).await.expect("sweep");
        assert_eq!(r.kept, 2);
        let mut destroyed = r.destroyed.clone();
        destroyed.sort();
        assert_eq!(
            destroyed,
            vec![
                sandbox_name("d", "done", 1),
                sandbox_name("d", "gone", 1),
                sandbox_name("d", "live", 1),
            ]
        );
        let mut left = r.left.clone();
        left.sort();
        assert_eq!(
            left,
            vec![sandbox_name("d", "dark", 1), sandbox_name("d", "odd", 1)]
        );
        // Another deployment's sandbox is not touched.
        assert!(g.names().contains(&sandbox_name("other", "gone", 1)));
        assert!(!r.stopped);
    }

    #[tokio::test]
    async fn the_sweep_stops_when_the_lease_is_lost() {
        let g = FakeGroup::new(SandboxKind::Host, 16);
        put(&g, "d", "gone1", 1, "a", SandboxState::Running);
        put(&g, "d", "gone2", 1, "a", SandboxState::Running);
        let r = sweep(&g, "d", |_, _, _| async { RunView::Missing }, || false)
            .await
            .expect("sweep");
        assert!(r.stopped);
        assert!(r.destroyed.is_empty());
        assert_eq!(g.names().len(), 2);
    }

    #[tokio::test]
    async fn at_start_a_node_removes_its_own_sandboxes_only() {
        let g = FakeGroup::new(SandboxKind::Host, 16);
        put(&g, "d", "r1", 1, "me", SandboxState::Running);
        put(&g, "d", "r2", 3, "me", SandboxState::Unknown);
        put(&g, "d", "r3", 1, "peer", SandboxState::Running);
        put(&g, "x", "r4", 1, "me", SandboxState::Running);
        put(&g, "d", "r5", 2, "me", SandboxState::Running);
        put(&g, "d", "r6", 1, "me", SandboxState::Suspended);
        let lookup = |_space: String, run: String, _sandbox: String| async move {
            match run.as_str() {
                // The current sandbox of a live run (adopted at epoch 3).
                "r5" => RunView::Found {
                    state: RunState::Running,
                    epoch: 3,
                    sandbox: sandbox_name("d", "r5", 2),
                },
                "r6" => RunView::Kept,
                _ => RunView::Missing,
            }
        };
        let gone = sweep_own(&g, "d", "me", lookup).await.expect("sweep");
        assert!(!gone.contains(&sandbox_name("d", "r5", 2)), "{gone:?}");
        assert_eq!(gone.len(), 2);
        let names = g.names();
        assert!(names.contains(&sandbox_name("d", "r3", 1)));
        assert!(names.contains(&sandbox_name("x", "r4", 1)));
    }

    #[tokio::test]
    async fn before_a_create_older_epochs_of_the_run_go() {
        let g = FakeGroup::new(SandboxKind::Host, 16);
        for e in [1, 2, 3] {
            put(&g, "d", "r", e, "a", SandboxState::Running);
        }
        put(&g, "d", "q", 1, "a", SandboxState::Running);
        let gone = clear_older(&g, "d", "r", 3).await.expect("clear");
        assert_eq!(gone.len(), 2);
        let names = g.names();
        assert!(names.contains(&sandbox_name("d", "r", 3)));
        assert!(names.contains(&sandbox_name("d", "q", 1)));
    }
}
