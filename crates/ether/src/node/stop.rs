//! The stop of a node: the runs first, then the leases, then the mesh, each
//! with its bound.

use std::fs;
use std::time::Duration;

use tokio::task::JoinHandle;
use tokio::time::Instant;

use super::Node;

impl Node {
    /// Hands the runs over, releases the leases, closes the socket and stops
    /// the mesh. Each phase is bounded, so a stop always ends, within
    /// [`ether_config::config::NodeConfig::stop_bound`]:
    ///
    /// 1. The runs hand over, for up to `stop_runs_ms`. A run that has not
    ///    handed over by then is left as it is (its sandbox is stopped):
    ///    another node, or this one after a restart, resumes it when its lease
    ///    expires.
    /// 2. The HTTP server drains, the led spaces ship, the leases are
    ///    released and the local socket closes, together, for up to
    ///    `stop_drain_ms`. What is still open then is aborted.
    /// 3. The mesh shuts down, for up to `stop_drain_ms` ([`MESH_ALONE`]
    ///    for a restart into a new version with no other node).
    ///
    /// Each phase goes into one log line with its time.
    pub async fn stop(self) {
        let mut phases = Phases::new("stop");
        // The runs hand over now: their next holders take them through the
        // next leader of each space, not through this node.
        self.inner.spaces.close_takes();
        let _ = self.runner_stop.send(true);
        finish(
            "the hand-over of the runs",
            self.runner,
            Instant::now() + self.stop_runs,
        )
        .await;
        phases.mark("runs");

        let _ = self.stop.send(true);
        let deadline = Instant::now() + self.stop_drain;
        finish("the HTTP server", self.http_task, deadline).await;
        // The gateway's listeners stop on `stopped` too, like the HTTP
        // server.
        for t in self.gateway_tasks {
            finish("the model gateway", t, deadline).await;
        }
        phases.mark("http and gateway");
        // The background tasks and the leases end together: a task may wait
        // for a write to ship (the updater's last report), and the lease
        // tasks ship the last writes before they release. One after the
        // other, such a task waited out the whole bound, and the leases got
        // none of it left.
        let leases = self.inner.leases.close();
        let tasks = self
            .tasks
            .into_iter()
            .chain(leases.into_iter().map(|l| ("the release of a lease", l)))
            .map(|(what, t)| finish(what, t, deadline));
        futures_util::future::join_all(tasks).await;
        phases.mark("tasks, ship and release");
        finish("the local socket", self.server, deadline).await;
        let _ = fs::remove_file(self.dir.join("local.json"));
        ether_os::socket::remove(&self.socket);
        phases.mark("socket");

        // The mesh waits until each peer has the close of its connection,
        // so peers notice at once (about 1 s on a relay, even with no
        // peer). On a restart into a new version with no other node there
        // is nobody to tell, and the process ends right after: a short
        // bound is enough.
        let alone =
            self.inner.mesh.peers().is_empty() && self.inner.app.updater.restarting().is_some();
        let bound = if alone {
            MESH_ALONE.min(self.stop_drain)
        } else {
            self.stop_drain
        };
        // Only now is this copy off the list of the copies that run: until
        // here a newer one left the leases to it.
        let leave = async {
            if self.listed {
                let referee = self.inner.leases.referee();
                let id = self.inner.mesh.id().to_string();
                let leave = ether_cluster::handover::leave(&referee, &id, &self.me);
                if let Ok(Err(e)) = tokio::time::timeout(self.stop_drain, leave).await {
                    ether_data::log::log_line(&format!("the list of the copies of this node: {e}"));
                }
            }
        };
        let mesh = tokio::time::timeout(bound, self.inner.mesh.shutdown());
        let (_, mesh) = tokio::join!(leave, mesh);
        if mesh.is_err() && !alone {
            eprintln!("stop: the mesh did not shut down in time; left it");
        }
        phases.mark("mesh");
        ether_data::log::log_line(&phases.line());
    }
}

/// The time of each phase of a start or a stop, for the log, so a person
/// sees where the seconds go: `stop: runs 0 ms, http 2 ms, ... (total 40 ms)`.
pub struct Phases {
    what: &'static str,
    last: std::time::Instant,
    parts: Vec<(&'static str, Duration)>,
}

impl Phases {
    pub fn new(what: &'static str) -> Phases {
        Phases {
            what,
            last: std::time::Instant::now(),
            parts: Vec::new(),
        }
    }

    /// Ends the phase `name` now.
    pub fn mark(&mut self, name: &'static str) {
        let now = std::time::Instant::now();
        self.push(name, now - self.last);
        self.last = now;
    }

    /// Adds a phase that took `took`.
    pub fn push(&mut self, name: &'static str, took: Duration) {
        self.parts.push((name, took));
    }

    pub fn total(&self) -> Duration {
        self.parts.iter().map(|(_, d)| *d).sum()
    }

    /// One line for the log.
    pub fn line(&self) -> String {
        let parts = self
            .parts
            .iter()
            .map(|(n, d)| format!("{n} {} ms", d.as_millis()))
            .collect::<Vec<_>>()
            .join(", ");
        format!(
            "{}: {parts} (total {} ms)",
            self.what,
            self.total().as_millis()
        )
    }
}

/// The mesh phase of a stop for a restart into a new version, when no other
/// node is known (see [`Node::stop`]).
pub const MESH_ALONE: Duration = Duration::from_millis(100);

/// Waits for `task` until `deadline`, then aborts it. A task that is aborted
/// is not awaited: a task that never yields would hold the stop again.
async fn finish(what: &str, mut task: JoinHandle<()>, deadline: Instant) {
    if tokio::time::timeout_at(deadline, &mut task).await.is_err() {
        eprintln!("stop: {what} did not finish in time; aborted it");
        task.abort();
    }
}

impl Node {
    /// Stops at once, as a crash does: the runs, the leases and the last
    /// writes are left as they are, so other nodes take over only when the
    /// leases expire. For tests of failover.
    pub async fn abort(self) {
        self.runner.abort();
        let _ = self.runner.await;
        self.inner.app.sandboxes.keeper.forget();
        // The tasks first: one of them joins leases, and would else add a
        // lease task after the list was taken.
        for (_, t) in self.tasks {
            t.abort();
            let _ = t.await;
        }
        let leases = self.inner.leases.close();
        for t in leases {
            t.abort();
            let _ = t.await;
        }
        for t in [self.server, self.http_task]
            .into_iter()
            .chain(self.gateway_tasks)
        {
            t.abort();
            let _ = t.await;
        }
        let _ = fs::remove_file(self.dir.join("local.json"));
        self.inner.mesh.shutdown().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    use ether_config::config::{NetworkKind, NodeConfig};
    use ether_data::model::DEPLOYMENT;
    use ether_install::folder::SERVICE_STOP_TIMEOUT;
    use ether_lease::{LeaseRecord, ObjectStore};
    use ether_trust::Membership;

    fn a_write(n: u64) -> ether_data::model::Cmd {
        ether_data::model::Cmd::Lease {
            id: format!("w{n}"),
            node: "x".into(),
            now: n,
            ttl: 1,
        }
    }

    /// A node that stopped (or was aborted) writes nothing to the led
    /// stores any more, also when a join of a lease ends after that. The
    /// lease task of such a join found the node stopped, and shipped the
    /// led spaces while a backup copied them: the copy had the new manifest
    /// without the log segment that it names ("missing segment").
    #[tokio::test(flavor = "multi_thread")]
    async fn a_join_that_ends_after_the_stop_ships_nothing() {
        for abort in [false, true] {
            let tmp = tempfile::TempDir::new().unwrap();
            let dir = tmp.path().join("node");
            let owner = ether_trust::OwnerKey::generate();
            let id = ether_mesh::node_id(&dir).unwrap().to_string();
            let all = ether_trust::Spaces::All;
            let member = Membership {
                trust: ether_trust::TrustRoot {
                    deployment: "dep".into(),
                    owners: vec![owner.id()],
                },
                cert: owner.certify(&ether_trust::CertBody::new("dep", &id, "n", all, 0)),
            };
            let mut cfg = NodeConfig::new(tmp.path().join("store"), vec![], NetworkKind::Direct);
            cfg.http = "127.0.0.1:0".into();
            cfg.slots = 0;
            let wall = ether_trust::ManualWall::new(0);
            let node = Node::start(&dir, &cfg, Some(member), wall).await.unwrap();
            let inner = node.inner.clone();
            if abort {
                node.abort().await;
            } else {
                node.stop().await;
            }

            // A write that no ship took: a late ship would show it.
            let led = inner.spaces.led_store(DEPLOYMENT).expect("led");
            led.lock().await.write(a_write(1)).unwrap();
            let before = led.lock().await.shipped_seq();

            inner.leases.lease("late".into()).await.unwrap();
            let late = inner.leases.close();
            let started = late.len();
            for t in late {
                t.await.unwrap();
            }
            assert_eq!(led.lock().await.shipped_seq(), before, "abort: {abort}");
            assert_eq!(started, 0, "abort: {abort}");
            // The late lease is free for the next node.
            let bucket = inner.leases.referee();
            let (raw, _) = bucket.get("spaces/late/lease").await.unwrap().unwrap();
            let record: LeaseRecord = serde_json::from_slice(&raw).unwrap();
            assert!(record.released, "{record:?}");
        }
    }

    #[test]
    fn the_phases_of_a_stop_make_one_line() {
        let mut p = Phases::new("stop");
        p.push("http", Duration::from_millis(3));
        p.push("mesh", Duration::from_millis(100));
        assert_eq!(p.line(), "stop: http 3 ms, mesh 100 ms (total 103 ms)");
        assert!(MESH_ALONE < ether_config::config::STOP_DRAIN);
    }

    /// The service managers wait longer than a stop with the default config
    /// can take, with room to spare.
    #[test]
    fn the_service_stop_timeout_covers_the_stop_bound() {
        let cfg = NodeConfig::new(Path::new("referee"), vec![], NetworkKind::Direct);
        assert_eq!(cfg.stop_bound(), Duration::from_secs(16));
        assert!(cfg.stop_bound() + Duration::from_secs(10) <= SERVICE_STOP_TIMEOUT);
    }
}
