//! The leases of a node: one lease per space says which node leads it.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ether_bucket::Bucket;
use ether_core::spaces::Spaces;
use ether_lease::{
    Cond, Elector, ElectorConfig, LeaseRecord, ObjectStore, Role, StoreError, SystemClock,
};
use ether_mesh::Mesh;
use tokio::sync::{OwnedMutexGuard, mpsc, oneshot, watch};
use tokio::task::JoinHandle;

/// The leases that a node takes part in, each with its task.
pub struct Leases {
    pub(crate) mesh: Arc<Mesh>,
    pub(crate) spaces: Arc<Spaces>,
    leased: Mutex<BTreeSet<String>>,
    /// One join of a lease at a time per space: a second `lease` call waits
    /// until the first turn of the first one is done.
    joining: Mutex<BTreeMap<String, Arc<tokio::sync::Mutex<()>>>>,
    tasks: Mutex<LeaseTasks>,
    /// Ends the lease task of a space for good, for a move of the store.
    retire: Mutex<BTreeMap<String, mpsc::UnboundedSender<Retire>>>,
    /// Ends the lease task of a space that this node may no longer hold (a
    /// personal space whose person did not opt this node in): it releases
    /// the lease, and the answer comes when it is done.
    leave: Mutex<BTreeMap<String, mpsc::UnboundedSender<oneshot::Sender<()>>>>,
    referee: Arc<Mutex<Bucket>>,
    elector: ElectorConfig,
    /// An older copy of this node still works ([`crate::handover`]).
    pub elder: Arc<AtomicBool>,
    stopped: watch::Receiver<bool>,
}

/// The lease tasks of a node.
#[derive(Default)]
struct LeaseTasks {
    tasks: Vec<JoinHandle<()>>,
    /// The node stops or is aborted: no new lease task starts. A lease task
    /// ships the led spaces when the node stops, so one that starts after
    /// the stop took the list would write to the store after the stop.
    closed: bool,
}

impl LeaseTasks {
    /// The tasks to end; none starts after this.
    fn close(&mut self) -> Vec<JoinHandle<()>> {
        self.closed = true;
        std::mem::take(&mut self.tasks)
    }
}

/// No space of these joins its lease while this is held.
pub type Joins = BTreeMap<String, OwnedMutexGuard<()>>;

impl Leases {
    /// `referee` is the store with the lease records; a move of the store
    /// changes it. `stopped` ends each lease task: it ships the last writes
    /// and releases its lease.
    pub fn new(
        mesh: Arc<Mesh>,
        spaces: Arc<Spaces>,
        referee: Arc<Mutex<Bucket>>,
        elector: ElectorConfig,
        stopped: watch::Receiver<bool>,
    ) -> Leases {
        Leases {
            mesh,
            spaces,
            leased: Mutex::new(BTreeSet::new()),
            joining: Mutex::new(BTreeMap::new()),
            tasks: Default::default(),
            retire: Mutex::new(BTreeMap::new()),
            leave: Mutex::new(BTreeMap::new()),
            referee,
            elector,
            elder: Default::default(),
            stopped,
        }
    }

    /// The store with the lease records, as it is now.
    pub fn referee(&self) -> Bucket {
        self.referee.lock().expect("lock").clone()
    }

    /// The spaces whose lease this node takes part in.
    pub fn leased(&self) -> BTreeSet<String> {
        self.leased.lock().expect("lock").clone()
    }

    /// The lease tasks to end; none starts after this.
    pub fn close(&self) -> Vec<JoinHandle<()>> {
        self.tasks.lock().expect("lock").close()
    }

    /// Leaves the lease of `space`, if this node takes part in it: ships the
    /// last writes, releases the lease if it leads, and stops serving the
    /// space here.
    pub async fn leave(&self, space: &str) {
        let tx = self.leave.lock().expect("lock").remove(space);
        let Some(tx) = tx else {
            return;
        };
        let (done, wait) = oneshot::channel();
        if tx.send(done).is_ok() {
            let _ = wait.await;
        }
        self.retire.lock().expect("lock").remove(space);
        self.leased.lock().expect("lock").remove(space);
        self.spaces.forget(space);
    }

    /// Joins the lease of `space`, once. The first turn runs before this
    /// returns, for every caller: a call that comes while another one joins
    /// waits for that first turn. If the first turn fails, the space is not
    /// joined, and the next call tries again.
    ///
    /// A node that cannot open the stores joins none: it forwards to the
    /// node that leads the space.
    pub async fn lease(&self, space: String) -> Result<(), StoreError> {
        if self.spaces.locked().is_some() {
            return Ok(());
        }
        let gate = self
            .joining
            .lock()
            .expect("lock")
            .entry(space.clone())
            .or_default()
            .clone();
        let _joining = gate.lock().await;
        if !self.leased.lock().expect("lock").insert(space.clone()) {
            return Ok(());
        }
        let joined = self.join_lease(space.clone()).await;
        if joined.is_err() {
            self.leased.lock().expect("lock").remove(&space);
        }
        joined
    }

    async fn join_lease(&self, space: String) -> Result<(), StoreError> {
        let store = self.referee();
        let ecfg = self.elector.clone();
        // After a referee error, the next turn waits at least this long,
        // so a turn that is due at once does not spin.
        let after_error = ecfg.ttl / 10;
        let key = format!("spaces/{space}/lease");
        let id = self.mesh.id().to_string();
        let mut elector =
            Elector::new(store, SystemClock::new(), &key, &id, ecfg).with_elder(self.elder.clone());
        let first = elector.tick().await?;
        let (retire_tx, retire) = mpsc::unbounded_channel::<Retire>();
        self.retire
            .lock()
            .expect("lock")
            .insert(space.clone(), retire_tx);
        let (leave_tx, leave) = mpsc::unbounded_channel::<oneshot::Sender<()>>();
        self.leave
            .lock()
            .expect("lock")
            .insert(space.clone(), leave_tx);
        let control = LeaseControl {
            retire,
            leave,
            stopped: self.stopped.clone(),
            after_error,
        };
        // The first turn ends when its role is in: a new leader has opened
        // the space. The lease renews in the meantime.
        let (joined_tx, joined) = oneshot::channel();
        // The check and the start are one step under the lock, so a stop
        // either gets this task or prevents it.
        let late = {
            let mut leases = self.tasks.lock().expect("lock");
            if leases.closed {
                Some(elector)
            } else {
                leases.tasks.push(tokio::spawn(run_lease(
                    elector,
                    space,
                    self.spaces.clone(),
                    first,
                    joined_tx,
                    control,
                )));
                None
            }
        };
        if let Some(mut elector) = late {
            // The node stops: give the lease back. Nothing opened the space.
            elector.release().await?;
            return Ok(());
        }
        let _ = joined.await;
        Ok(())
    }

    /// Waits for the joins under way (a new person's space), and gives the
    /// leased spaces: a space is in `leased` only while its join gate is held
    /// or after its first turn, so after taking each gate every leased space
    /// has its role. While the gates are held, these spaces do not join again.
    pub async fn hold_joins(&self) -> (Joins, Vec<String>) {
        let mut joins = BTreeMap::new();
        let leased: Vec<String> = loop {
            let leased = self.leased.lock().expect("lock").clone();
            let gates: Vec<_> = {
                let joining = self.joining.lock().expect("lock");
                leased
                    .iter()
                    .filter(|s| !joins.contains_key(*s))
                    .filter_map(|s| Some((s.clone(), joining.get(s)?.clone())))
                    .collect()
            };
            if gates.is_empty() {
                break leased.into_iter().collect();
            }
            for (space, gate) in gates {
                joins.insert(space, gate.lock_owned().await);
            }
        };
        (joins, leased)
    }

    /// Ends each lease task of this node, for a store that moved `to`: no node
    /// takes the lease on the old store again. `warn` hears what failed.
    pub async fn retire(&self, to: &str, warn: impl Fn(String)) {
        let retire: Vec<_> = std::mem::take(&mut *self.retire.lock().expect("lock"))
            .into_iter()
            .collect();
        for (space, tx) in retire {
            let (reply, answer) = oneshot::channel();
            if tx.send((to.to_string(), reply)).is_err() {
                continue;
            }
            match answer.await {
                Ok(Ok(())) => {}
                Ok(Err(e)) => warn(format!("{space}: retire the old lease: {e}")),
                Err(_) => warn(format!("{space}: the old lease task ended")),
            }
        }
    }

    /// Goes on with the lease records in `store`, where the store moved, and
    /// lets the spaces of `joins` join again.
    pub fn switch(&self, store: Bucket, joins: Joins) {
        *self.referee.lock().expect("lock") = store.clone();
        self.spaces.switch_bucket(store);
        self.leased.lock().expect("lock").clear();
        drop(joins);
    }
}

/// A request to retire a lease: the new location, and the answer.
type Retire = (String, oneshot::Sender<Result<(), String>>);

/// What a lease turn acts on: [`Spaces`] on a node; a test puts in its own.
trait LeaseHost: Send + Sync + 'static {
    /// Takes in a new role. A new leader opens the space here: a restore
    /// from the bucket, and file work that can take seconds on a slow disk.
    fn set_role(&self, space: &str, role: Role) -> impl Future<Output = ()> + Send;
    fn leads(&self, space: &str) -> bool;
    /// Ships the last writes of the led spaces.
    fn ship_all(&self) -> impl Future<Output = ()> + Send;
    /// Stops serving the space here.
    fn forget(&self, space: &str);
}

impl LeaseHost for Spaces {
    fn set_role(&self, space: &str, role: Role) -> impl Future<Output = ()> + Send {
        Spaces::set_role(self, space, role)
    }

    fn leads(&self, space: &str) -> bool {
        Spaces::leads(self, space)
    }

    async fn ship_all(&self) {
        // A lease that ends needs no new snapshot.
        let _ = Spaces::ship_all(self, false).await;
    }

    fn forget(&self, space: &str) {
        Spaces::forget(self, space)
    }
}

/// What ends or slows the lease task of a space, besides its own turns.
struct LeaseControl {
    /// The store moved: retire the lease for good.
    retire: mpsc::UnboundedReceiver<Retire>,
    /// This node may no longer hold the space: release the lease.
    leave: mpsc::UnboundedReceiver<oneshot::Sender<()>>,
    stopped: watch::Receiver<bool>,
    /// After a referee error, the next turn waits at least this long, so a
    /// turn that is due at once does not spin.
    after_error: Duration,
}

/// Takes in `role` on a thread of the blocking pool: the open of a space
/// is file and SQLite work that blocks its thread, and on a runtime worker
/// it would hold up the renewals of every other lease of the node.
fn apply_role<H: LeaseHost>(host: &Arc<H>, space: &str, role: Role) -> JoinHandle<()> {
    let (host, space) = (host.clone(), space.to_string());
    let rt = tokio::runtime::Handle::current();
    tokio::task::spawn_blocking(move || rt.block_on(host.set_role(&space, role)))
}

/// The lease task of `space`, after its first turn (`first`). A leader
/// renews at a third of the lease and a follower reads the record each
/// second, also while a role is still going in: the open of a space that
/// takes longer than the lease must not cost the lease. `joined` hears when
/// the first role is in. Roles go in one at a time, in order; a role that
/// comes while one goes in waits, and only the latest one goes in next.
async fn run_lease<S, C, H>(
    mut elector: Elector<S, C>,
    space: String,
    host: Arc<H>,
    first: Role,
    joined: oneshot::Sender<()>,
    mut control: LeaseControl,
) where
    S: ObjectStore,
    C: ether_lease::Clock,
    H: LeaseHost,
{
    let mut told = elector.moved_to().is_some();
    if let Some(to) = elector.moved_to() {
        eprintln!("{space}: {}", moved_note(to));
    }
    let mut joined = Some(joined);
    // The role that went in last or goes in now, and the one that waits.
    let mut applied = first.clone();
    let mut applying = Some(apply_role(&host, &space, first));
    let mut next: Option<Role> = None;
    let mut failed = false;
    loop {
        // A leader renews at a third of the lease; a follower reads the
        // record each second and at the moment it can run out.
        let mut wait = elector.next_tick();
        if failed {
            wait = wait.max(control.after_error);
        }
        tokio::select! {
            _ = async { applying.as_mut().expect("a role goes in").await }, if applying.is_some() => {
                applying = None;
                if let Some(tx) = joined.take() {
                    let _ = tx.send(());
                }
                if let Some(role) = next.take() {
                    applied = role.clone();
                    applying = Some(apply_role(&host, &space, role));
                }
            }
            _ = tokio::time::sleep(wait) => {
                let was = elector.role();
                failed = false;
                match elector.tick().await {
                    Ok(role) => {
                        if let (Role::Leader { epoch }, Role::Follower { .. }, Some(why)) =
                            (&role, &was, elector.took())
                        {
                            println!("space {space}: lease taken, epoch {epoch}: {why}");
                        }
                        if applying.is_some() {
                            next = (role != applied).then_some(role);
                        } else if role != applied || matches!(role, Role::Leader { .. }) {
                            // A leader's role goes in again at each renewal:
                            // a space that a failed restore or a fenced ship
                            // dropped opens again.
                            applied = role.clone();
                            applying = Some(apply_role(&host, &space, role));
                        }
                    }
                    Err(e) => {
                        failed = true;
                        eprintln!("{space}: referee error: {e}");
                    }
                }
                if let (Some(to), false) = (elector.moved_to(), told) {
                    eprintln!("{space}: {}", moved_note(to));
                    told = true;
                }
            }
            Some((to, reply)) = control.retire.recv() => {
                // The store moved: end this lease for good. The move has
                // shipped everything already.
                if let Some(h) = applying.take() {
                    let _ = h.await;
                }
                let _ = reply.send(elector.retire(&to).await.map_err(|e| e.to_string()));
                return;
            }
            Some(done) = control.leave.recv() => {
                // This node may no longer hold the space: ship the last
                // writes and give the lease up, so a node that may hold it
                // takes it. An open that is under way ends first, so it does
                // not serve the space again after this.
                if let Some(h) = applying.take() {
                    let _ = h.await;
                }
                if host.leads(&space) {
                    host.ship_all().await;
                }
                host.forget(&space);
                if let Err(e) = elector.release().await {
                    eprintln!("{space}: release failed: {e}");
                }
                let _ = done.send(());
                return;
            }
            _ = control.stopped.changed() => {
                // Ship the last writes before another node takes over.
                host.ship_all().await;
                if let Err(e) = elector.release().await {
                    eprintln!("{space}: release failed: {e}");
                }
                // An open that is under way claims the manifest: it ends
                // before the stop does, so nothing writes to the store
                // after it. The lease is free already.
                if let Some(h) = applying.take() {
                    let _ = h.await;
                }
                return;
            }
        }
    }
}

fn moved_note(to: &str) -> String {
    format!(
        "the store moved to {to}: this node stays a follower here; set it up with `ether setup --referee {to}` (and its credential)"
    )
}

/// The lease records at a referee, by key.
pub async fn lease_keys(referee: &Bucket) -> Result<Vec<(String, LeaseRecord)>, String> {
    let mut out = Vec::new();
    let keys = referee.list("spaces/").await.map_err(|e| e.to_string())?;
    for k in keys.into_iter().filter(|k| k.ends_with("/lease")) {
        if let Some((raw, _)) = referee.get(&k).await.map_err(|e| e.to_string())?
            && let Ok(rec) = serde_json::from_slice::<LeaseRecord>(&raw)
        {
            out.push((k, rec));
        }
    }
    Ok(out)
}

/// The leader of `space` by its lease record: its holder, unless the lease
/// was released or moved. For a node that does not take part in the lease.
pub async fn observe_leader(referee: &Bucket, space: &str) -> Option<String> {
    let (raw, _) = referee.get(&format!("spaces/{space}/lease")).await.ok()??;
    let rec: LeaseRecord = serde_json::from_slice(&raw).ok()?;
    (!rec.released && rec.moved.is_none()).then_some(rec.holder)
}

/// Marks a lease record moved, if it is not yet, with a conditional write.
pub async fn retire_record(referee: &Bucket, key: &str, to: &str) -> Result<(), String> {
    let Some((raw, v)) = referee.get(key).await.map_err(|e| e.to_string())? else {
        return Ok(());
    };
    let mut rec: LeaseRecord = serde_json::from_slice(&raw).map_err(|e| e.to_string())?;
    if rec.moved.is_some() {
        return Ok(());
    }
    rec.moved = Some(to.to_string());
    rec.beat += 1;
    let data = serde_json::to_vec(&rec).map_err(|e| e.to_string())?;
    referee
        .put(key, &data, Cond::IfMatch(v))
        .await
        .map(|_| ())
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ether_lease::MemStore;

    /// A referee in memory that tells each write (each renewal).
    #[derive(Clone)]
    struct Counted {
        inner: MemStore,
        puts: Arc<watch::Sender<u64>>,
    }

    impl ObjectStore for Counted {
        async fn get(
            &self,
            key: &str,
        ) -> Result<Option<(Vec<u8>, ether_lease::Version)>, ether_lease::StoreError> {
            self.inner.get(key).await
        }

        async fn put(
            &self,
            key: &str,
            data: &[u8],
            cond: Cond,
        ) -> Result<ether_lease::Version, ether_lease::StoreError> {
            let v = self.inner.put(key, data, cond).await?;
            self.puts.send_modify(|n| *n += 1);
            Ok(v)
        }

        async fn list(&self, prefix: &str) -> Result<Vec<String>, ether_lease::StoreError> {
            self.inner.list(prefix).await
        }
    }

    /// A host whose first open of a space blocks its thread until the test
    /// lets it go, as a restore on a slow disk does.
    struct StuckOpen {
        release: Mutex<Option<std::sync::mpsc::Receiver<()>>>,
        roles: Mutex<Vec<Role>>,
    }

    impl LeaseHost for StuckOpen {
        async fn set_role(&self, _space: &str, role: Role) {
            if matches!(role, Role::Leader { .. }) {
                let stuck = self.release.lock().unwrap().take();
                if let Some(rx) = stuck {
                    let _ = rx.recv();
                }
            }
            self.roles.lock().unwrap().push(role);
        }

        fn leads(&self, _space: &str) -> bool {
            false
        }

        async fn ship_all(&self) {}

        fn forget(&self, _space: &str) {}
    }

    /// The open of a space that takes longer than the lease does not cost
    /// the lease: while the open blocks its thread, the leader goes on
    /// renewing, and the first turn ends once the open is done. Before,
    /// the lease task waited for the open inside its turn, so an open
    /// longer than the lease (13 to 22 s on a slow CI runner, with the
    /// 10 s default) lost the lead, and the write that waited for its ship
    /// failed with "this node lost the lead".
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_open_longer_than_the_lease_keeps_the_lease() {
        let ecfg = ElectorConfig {
            ttl: Duration::from_secs(3),
            grace: Duration::from_millis(600),
        };
        let referee = Counted {
            inner: MemStore::new(),
            puts: Arc::new(watch::Sender::new(0)),
        };
        let mut puts = referee.puts.subscribe();
        let key = "spaces/s/lease";
        let mut elector = Elector::new(referee.clone(), SystemClock::new(), key, "a", ecfg.clone());
        let first = elector.tick().await.unwrap();
        assert_eq!(first, Role::Leader { epoch: 1 });

        let (release, stuck) = std::sync::mpsc::channel();
        let host = Arc::new(StuckOpen {
            release: Mutex::new(Some(stuck)),
            roles: Mutex::new(Vec::new()),
        });
        let (_retire_tx, retire) = mpsc::unbounded_channel();
        let (_leave_tx, leave) = mpsc::unbounded_channel();
        let (stop, stopped) = watch::channel(false);
        let control = LeaseControl {
            retire,
            leave,
            stopped,
            after_error: ecfg.ttl / 10,
        };
        let (joined_tx, mut joined) = oneshot::channel();
        let task = tokio::spawn(run_lease(
            elector,
            "s".to_string(),
            host.clone(),
            first,
            joined_tx,
            control,
        ));

        // Four renewals after the first write: the open has blocked for
        // longer than the lease by then. The bound only ends a failed run.
        // (The guard of `wait_for` is dropped at once: it would hold up the
        // next renewal.)
        let renewed = tokio::time::timeout(ecfg.ttl * 4, puts.wait_for(|n| *n >= 5))
            .await
            .is_ok_and(|r| r.is_ok());
        assert!(
            renewed,
            "the lease did not renew while the open was under way"
        );
        assert!(
            matches!(joined.try_recv(), Err(oneshot::error::TryRecvError::Empty)),
            "the first turn ends only when the open is done"
        );
        let (raw, _) = referee.get(key).await.unwrap().unwrap();
        let record: LeaseRecord = serde_json::from_slice(&raw).unwrap();
        assert_eq!((record.holder.as_str(), record.epoch), ("a", 1));
        assert!(record.beat >= 4, "{record:?}");

        release.send(()).unwrap();
        joined.await.unwrap();
        assert!(
            host.roles
                .lock()
                .unwrap()
                .iter()
                .all(|r| *r == Role::Leader { epoch: 1 }),
            "the lease was never lost"
        );
        stop.send(true).unwrap();
        task.await.unwrap();
        let (raw, _) = referee.get(key).await.unwrap().unwrap();
        let record: LeaseRecord = serde_json::from_slice(&raw).unwrap();
        assert!(record.released && record.epoch == 1, "{record:?}");
    }

    /// A host that tells each role that goes in.
    struct Told(mpsc::UnboundedSender<Role>);

    impl LeaseHost for Told {
        async fn set_role(&self, _space: &str, role: Role) {
            let _ = self.0.send(role);
        }

        fn leads(&self, _space: &str) -> bool {
            false
        }

        async fn ship_all(&self) {}

        fn forget(&self, _space: &str) {}
    }

    /// Another node took the lease: the node that led the space follows it,
    /// and gives nothing back at its stop.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_node_that_lost_the_lease_leads_no_more() {
        let ecfg = ElectorConfig {
            ttl: Duration::from_millis(600),
            grace: Duration::from_millis(100),
        };
        let referee = MemStore::new();
        let key = "spaces/s/lease";
        let clock = SystemClock::new();
        let mut elector = Elector::new(referee.clone(), clock, key, "a", ecfg.clone());
        let first = elector.tick().await.unwrap();
        assert_eq!(first, Role::Leader { epoch: 1 });

        let (_retire_tx, retire) = mpsc::unbounded_channel();
        let (_leave_tx, leave) = mpsc::unbounded_channel();
        let (stop, stopped) = watch::channel(false);
        let control = LeaseControl {
            retire,
            leave,
            stopped,
            after_error: ecfg.ttl / 10,
        };
        let (joined_tx, joined) = oneshot::channel();
        let (told, mut roles) = mpsc::unbounded_channel();
        let host = Arc::new(Told(told));
        let space = "s".to_string();
        let task = tokio::spawn(run_lease(elector, space, host, first, joined_tx, control));
        joined.await.unwrap();

        // The renewal can come between the read and the write: again then.
        let taken = LeaseRecord {
            holder: "b".into(),
            instance: Some("its-process".into()),
            epoch: 2,
            beat: 1,
            released: false,
            moved: None,
            ttl_ms: Some(3_600_000),
        };
        let raw = serde_json::to_vec(&taken).unwrap();
        loop {
            let (_, v) = referee.get(key).await.unwrap().unwrap();
            if referee.put(key, &raw, Cond::IfMatch(v)).await.is_ok() {
                break;
            }
        }
        let follows = async {
            while let Some(role) = roles.recv().await {
                if matches!(role, Role::Follower { .. }) {
                    return true;
                }
            }
            false
        };
        let follows = tokio::time::timeout(Duration::from_secs(30), follows).await;
        assert_eq!(follows, Ok(true), "it still leads");

        stop.send(true).unwrap();
        task.await.unwrap();
        let (now, _) = referee.get(key).await.unwrap().unwrap();
        assert_eq!(now, raw, "the lease of the other node stays");
    }
}
