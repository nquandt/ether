//! The spaces that this node serves. A space that this node leads has its
//! store here; a request for another space goes over iroh to its leader.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ether_bucket::Bucket;
use ether_lease::Role;
use ether_mesh::{AppHandler, CertBody, EndpointId, Mesh, MeshError};
use ether_store::SpaceStore;
use futures_util::FutureExt;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::{Notify, broadcast, watch};
use tokio::time::Instant;

use crate::seal::Sealing;
use ether_data::model::{self, Cmd, Model, Obj, Query};

pub type Store = SpaceStore<Model, Bucket>;

/// A request for a space.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Ask {
    /// A write with no request ID (a node of an earlier version sends it).
    Write(Cmd),
    Query(Query),
    /// A write with a request ID: the store applies it once, also when the
    /// request goes to a new leader after the old one applied it (see
    /// `SpaceStore::write_once`). Only to a leader that has [`CAP_REQ`].
    WriteOnce {
        req: String,
        cmd: Cmd,
    },
}

/// The capability of a node that takes [`Ask::WriteOnce`].
pub const CAP_REQ: &str = "req/1";

#[derive(Debug, thiserror::Error)]
pub enum SpaceError {
    /// The command or query was refused (a rule of the data).
    #[error("{0}")]
    Refused(String),
    /// No node can answer for the space now.
    #[error("{0}")]
    Unavailable(String),
}

pub type Res<T> = Result<T, SpaceError>;

/// The answer to a forwarded request, as it goes over iroh.
#[derive(Serialize, Deserialize)]
enum Wire {
    Ok(Value),
    Refused(String),
    Unavailable(String),
}

/// How the ships to the bucket went.
#[derive(Clone, Debug, Default)]
pub struct ShipHealth {
    /// The last ship with no error, in ms.
    pub last_ok: Option<u64>,
    /// The error of the last ship, if it failed.
    pub error: Option<String>,
    /// Since when no ship went through, in ms: the first one that failed.
    pub failing_since: Option<u64>,
}

impl ShipHealth {
    /// A round of ships ended at `now`, with an error or none.
    fn after(&mut self, failed: Option<String>, now: u64) {
        match failed {
            None => {
                self.last_ok = Some(now);
                self.failing_since = None;
            }
            Some(_) => {
                self.failing_since.get_or_insert(now);
            }
        }
        self.error = failed;
    }

    /// For how long nothing was saved, in ms; none while saves go through.
    /// It says no reason, so everyone may see it.
    pub fn unsaved_ms(&self, now: u64) -> Option<u64> {
        self.failing_since.map(|t| now.saturating_sub(t))
    }
}

pub struct Spaces {
    mesh: Arc<Mesh>,
    bucket: std::sync::RwLock<Bucket>,
    /// Writes and ships take it to read; a move of the store takes it to
    /// write, so no write comes in while the move copies.
    pub gate: tokio::sync::RwLock<()>,
    health: Mutex<ShipHealth>,
    /// Counts the opens of spaces in this process. Each open restores into
    /// a file of its own (see [`Spaces::local_path`]).
    opens: std::sync::atomic::AtomicU64,
    dir: PathBuf,
    /// Whether the stores are sealed, and with which key (see
    /// [`crate::seal`]). The node keeps it current.
    sealing: std::sync::RwLock<Sealing>,
    /// An open found a sealed store with no key for it.
    sealed: std::sync::atomic::AtomicBool,
    /// For each led space with a sealed store: how far the removal of its
    /// clear objects is, by the epoch of the store.
    cleaning: Mutex<HashMap<String, (u64, Clean)>>,
    /// The spaces whose snapshot uploads now, or failed a short time ago.
    snapshotting: Mutex<HashMap<String, Upload>>,
    led: Mutex<HashMap<String, Arc<tokio::sync::Mutex<Store>>>>,
    pub roles: Mutex<BTreeMap<String, Role>>,
    changes: broadcast::Sender<String>,
    /// Asks the node to join the lease of a space that it does not serve yet.
    want: std::sync::OnceLock<tokio::sync::mpsc::UnboundedSender<Want>>,
    forwarding: Forwarding,
    /// The wait for an earlier copy of this node (an update of a container).
    handover: Mutex<Handover>,
    /// Wakes the shipper: a write waits for its ship.
    ship_wake: Notify,
    /// Counts the ships (and the losses of a lead), so a waiting write looks
    /// again.
    shipped: watch::Sender<u64>,
    /// Learns about a leader that is not a peer yet (auto-join).
    finder: std::sync::OnceLock<Finder>,
    /// For each personal space that this node knows: whether it may hold it
    /// (lead or follow), by its person's opt-in and the certificate. The
    /// node keeps it current (see `Node::sync_people`).
    personal: Mutex<HashMap<String, bool>>,
    /// Reads the leader of a space that this node does not hold from its
    /// lease record, without taking part in the lease.
    observer: std::sync::OnceLock<Observer>,
    /// The leaders that [`Spaces::observe`] read, and when.
    observed: Mutex<HashMap<String, (String, Instant)>>,
    /// Runs before each open of a space (tests: a slow disk).
    open_hook: std::sync::OnceLock<OpenHook>,
    /// Runs before each upload of a snapshot (tests: a slow connection).
    upload_hook: std::sync::OnceLock<UploadHook>,
    /// The node stops: as a leader it takes no run for another node (see
    /// [`Spaces::close_takes`]).
    takes_closed: std::sync::atomic::AtomicBool,
}

/// A space that this node leads, with its store.
pub type Led = (String, Arc<tokio::sync::Mutex<Store>>);

/// Where the snapshot of a space is.
enum Upload {
    Runs,
    Failed(Instant),
}

/// Runs before each upload of a snapshot, with the space's name: see
/// [`Spaces::on_upload`].
pub type UploadHook =
    Arc<dyn Fn(String) -> std::pin::Pin<Box<dyn Future<Output = ()> + Send>> + Send + Sync>;

/// Where the removal of the clear objects of a space is.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Clean {
    First,
    /// A pass ran. One more follows with the next periodic snapshot: the
    /// leader before this one may have put an object after the first pass.
    Again,
    Runs,
    Done,
}

/// Runs before each open of a space, on the thread of the open, with the
/// space's name: see [`Spaces::on_open`].
pub type OpenHook = Arc<dyn Fn(&str) + Send + Sync>;

/// Reads the leader of a space from its lease record: see
/// [`Spaces::on_observe`].
pub type Observer = Arc<
    dyn Fn(String) -> std::pin::Pin<Box<dyn Future<Output = Option<String>> + Send>> + Send + Sync,
>;

/// How long a leader read by [`Spaces::observe`] is used before it is read
/// again.
pub const OBSERVE_FOR: Duration = Duration::from_secs(2);

/// Whether `space` is the personal space of a person (`me-…`).
pub fn is_personal(space: &str) -> bool {
    space.starts_with("me-")
}

/// Looks up a node that is not a peer yet, by its record in the referee,
/// and makes it a peer if its certificate is good. True if it is a peer now.
pub type Finder =
    Arc<dyn Fn(EndpointId) -> std::pin::Pin<Box<dyn Future<Output = bool> + Send>> + Send + Sync>;

async fn collect_pages<T, F, Fut>(mut q: Query, mut fetch: F) -> Res<Vec<T>>
where
    T: Obj,
    F: FnMut(Query) -> Fut,
    Fut: std::future::Future<Output = Res<Value>>,
{
    let (mut after, mut after_id, page_size, desc) = match &mut q {
        Query::List {
            after,
            after_id,
            limit,
            desc,
            ..
        } => (
            *after,
            after_id.clone(),
            limit.unwrap_or(500).clamp(1, 500) as usize,
            *desc,
        ),
        _ => {
            return Err(SpaceError::Unavailable(
                "every_q requires a list query".into(),
            ));
        }
    };
    let mut items = BTreeMap::<(i64, String), T>::new();
    let mut positions = HashMap::<String, (i64, String)>::new();
    loop {
        if let Query::List {
            after: cursor,
            after_id: cursor_id,
            limit,
            ..
        } = &mut q
        {
            *cursor = after;
            *cursor_id = after_id.clone();
            *limit = Some(page_size as i64);
        }
        let value = fetch(q.clone()).await?;
        let rows = value.as_array().map(Vec::as_slice).unwrap_or_default();
        let mut last_cursor = None;
        for row in rows {
            let Ok(item) = serde_json::from_value::<T>(row.clone()) else {
                continue;
            };
            let key = (item.sort(), item.id().to_string());
            last_cursor = Some(key.clone());
            if let Some(old) = positions.insert(key.1.clone(), key.clone()) {
                items.remove(&old);
            }
            items.insert(key, item);
        }

        let full_page = rows.len() >= page_size;
        let Some((sort, id)) = last_cursor else {
            if full_page {
                return Err(SpaceError::Unavailable(format!(
                    "a full {} list page did not advance its cursor",
                    T::KIND
                )));
            }
            break;
        };
        let moved = match after {
            None => true,
            Some(old_sort) if sort != old_sort => {
                if desc {
                    sort < old_sort
                } else {
                    sort > old_sort
                }
            }
            Some(_) => match (desc, after_id.as_deref()) {
                (true, Some(old_id)) => id.as_str() < old_id,
                (false, Some(old_id)) => id.as_str() > old_id,
                (_, None) => false,
            },
        };
        if !moved {
            if full_page {
                return Err(SpaceError::Unavailable(format!(
                    "a full {} list page did not advance its cursor",
                    T::KIND
                )));
            }
            break;
        }
        after = Some(sort);
        after_id = Some(id);
        if !full_page {
            break;
        }
    }
    let mut out: Vec<T> = items.into_values().collect();
    if desc {
        out.reverse();
    }
    Ok(out)
}

impl Spaces {
    pub fn new(mesh: Arc<Mesh>, bucket: Bucket, dir: PathBuf) -> Arc<Self> {
        // The working copies of an earlier process (one that did not stop
        // cleanly): no store has them open, and each open restores into a
        // file of its own.
        if let Ok(files) = std::fs::read_dir(&dir) {
            for f in files.flatten() {
                let _ = std::fs::remove_file(f.path());
            }
        }
        let (changes, _) = broadcast::channel(256);
        Arc::new(Spaces {
            mesh,
            bucket: std::sync::RwLock::new(bucket),
            gate: tokio::sync::RwLock::new(()),
            health: Mutex::new(ShipHealth::default()),
            opens: Default::default(),
            dir,
            sealing: Default::default(),
            sealed: Default::default(),
            cleaning: Default::default(),
            snapshotting: Default::default(),
            led: Mutex::new(HashMap::new()),
            roles: Mutex::new(BTreeMap::new()),
            changes,
            want: std::sync::OnceLock::new(),
            forwarding: Forwarding::new(FORWARD_LIMIT),
            handover: Default::default(),
            ship_wake: Notify::new(),
            shipped: watch::Sender::new(0),
            finder: std::sync::OnceLock::new(),
            personal: Mutex::new(HashMap::new()),
            observer: std::sync::OnceLock::new(),
            observed: Mutex::new(HashMap::new()),
            takes_closed: Default::default(),
            open_hook: std::sync::OnceLock::new(),
            upload_hook: std::sync::OnceLock::new(),
        })
    }

    /// For tests: `f` runs before each open of a space, on the thread of
    /// the open, so a test can make an open as slow as a slow disk does.
    #[doc(hidden)]
    pub fn on_open(&self, f: OpenHook) {
        let _ = self.open_hook.set(f);
    }

    /// For tests: `f` runs before each upload of a snapshot in the
    /// background, so a test can make it as slow as a slow connection does.
    #[doc(hidden)]
    pub fn on_upload(&self, f: UploadHook) {
        let _ = self.upload_hook.set(f);
    }

    /// The node gives the reader of lease records.
    pub fn on_observe(&self, f: Observer) {
        let _ = self.observer.set(f);
    }

    /// Records whether this node may hold the personal space `space`.
    pub fn set_personal(&self, space: &str, may: bool) {
        self.personal
            .lock()
            .expect("lock")
            .insert(space.to_string(), may);
    }

    /// Whether this node may hold `space` (lead or follow it): always for a
    /// space that is not personal (the certificate is checked apart); for a
    /// personal space, by its person's opt-in, or None if the node does not
    /// know yet.
    pub fn may_hold(&self, space: &str) -> Option<bool> {
        if !is_personal(space) {
            return Some(true);
        }
        self.personal.lock().expect("lock").get(space).copied()
    }

    /// The leader of `space`: as the lease shows it if this node takes part
    /// in it, else read from its lease record (for a personal space that the
    /// person did not opt this node in to). None if no node leads it now.
    pub async fn leader_or_observed(&self, space: &str) -> Option<String> {
        if self.roles.lock().expect("lock").contains_key(space) {
            return self.leader_of(space);
        }
        self.observe(space).await
    }

    /// The leader of a space that this node does not take part in, from its
    /// lease record; kept for [`OBSERVE_FOR`].
    pub async fn observe(&self, space: &str) -> Option<String> {
        if let Some((l, at)) = self.observed.lock().expect("lock").get(space)
            && at.elapsed() < OBSERVE_FOR
            && !self.forwarding.silent(l)
        {
            return Some(l.clone());
        }
        let f = self.observer.get()?.clone();
        let leader = f(space.to_string()).await;
        let mut seen = self.observed.lock().expect("lock");
        match &leader {
            Some(l) => {
                seen.insert(space.to_string(), (l.clone(), Instant::now()));
            }
            None => {
                seen.remove(space);
            }
        }
        leader
    }

    /// Asks the node to look at `space` again: to join its lease if it may
    /// hold it (see [`Spaces::on_want`]).
    pub fn want(&self, space: &str) {
        if let Some(tx) = self.want.get() {
            // Nobody waits for this one.
            let (done, _) = tokio::sync::oneshot::channel();
            let _ = tx.send((space.to_string(), done));
        }
    }

    /// Looks at `space` again as [`Spaces::want`] does, and waits until this
    /// node took part in its lease or found that it may not.
    pub async fn wanted(&self, space: &str) {
        if let Some(tx) = self.want.get() {
            let (done, looked) = tokio::sync::oneshot::channel();
            if tx.send((space.to_string(), done)).is_ok() {
                let _ = looked.await;
            }
        }
    }

    /// Whether this node can ask no leader of `space` now: a request for it
    /// would wait for one. So it is too while an earlier copy of this node
    /// leads: a node cannot call its own ID.
    pub fn leaderless(&self, space: &str) -> bool {
        match self.role_of(space) {
            Some(Role::Follower { leader }) => {
                leader.is_none_or(|l| l == self.mesh.id().to_string())
            }
            Some(Role::Leader { .. }) => !self.leads(space),
            None => false,
        }
    }

    /// Looks whether an earlier copy of this node leads a space, and says so
    /// in the log: once when it starts, and once more when it lasts. Call it
    /// after a change of a role, and now and then.
    pub fn note_handover(&self) {
        let me = self.mesh.id().to_string();
        let held: Vec<String> = {
            let roles = self.roles.lock().expect("lock");
            let old = |r: &Role| matches!(r, Role::Follower { leader: Some(l) } if *l == me);
            let held = roles.iter().filter(|(_, r)| old(r));
            held.map(|(s, _)| s.clone()).collect()
        };
        let line = self
            .handover
            .lock()
            .expect("lock")
            .note(&held, Instant::now());
        if let Some(line) = line {
            ether_data::log::log_line(&line);
        }
    }

    /// Logs that a job of this node failed. Not while an earlier copy of this
    /// node still leads ([`Spaces::note_handover`] said it): then the job
    /// only waits, and its next turn does the work.
    pub fn log_failed(&self, what: &str, why: &impl std::fmt::Display) {
        let why = why.to_string();
        if why != STARTING || !self.handover.lock().expect("lock").quiet() {
            ether_data::log::log_line(&format!("{what}: {why}"));
        }
    }

    /// Stops serving `space` here: this node left its lease.
    pub fn forget(&self, space: &str) {
        if self.led.lock().expect("lock").remove(space).is_some() {
            self.shipped.send_modify(|n| *n += 1);
        }
        if self.roles.lock().expect("lock").remove(space).is_some() {
            self.forwarding.role_changed();
            println!("space {space}: left (this node does not hold it)");
        }
    }

    /// The node gives the lookup of nodes that are not peers yet.
    pub fn on_unknown(&self, f: Finder) {
        let _ = self.finder.set(f);
    }

    /// Makes `id` a peer if it is not one yet: from its record in the
    /// referee. True if it is a peer now.
    pub async fn know(&self, id: EndpointId) -> bool {
        if self.mesh.peers().iter().any(|p| p.id == id) {
            return true;
        }
        match self.finder.get() {
            Some(f) => f(id).await,
            None => false,
        }
    }

    /// The leader of `space` as this node sees it: its node ID.
    pub fn leader_of(&self, space: &str) -> Option<String> {
        match self.roles.lock().expect("lock").get(space)? {
            Role::Follower { leader } => leader.clone(),
            Role::Leader { .. } => None,
        }
    }

    /// This node's role in the lease of `space`, as the lease task last set it.
    pub fn role_of(&self, space: &str) -> Option<Role> {
        self.roles.lock().expect("lock").get(space).cloned()
    }

    /// Ends when this node's role in the lease of `space` is no longer
    /// `from`: the lease changed hands, or this node opened the space.
    pub async fn role_moved(&self, space: &str, from: Option<Role>) {
        let mut changes = self.forwarding.changed.subscribe();
        loop {
            if self.role_of(space) != from {
                return;
            }
            if changes.changed().await.is_err() {
                std::future::pending::<()>().await;
            }
        }
    }

    /// Whether the leader `id` failed to answer a forward just now (see
    /// [`SUSPECT_FOR`]): a request for it gets a 503 at once.
    pub fn silent(&self, id: &str) -> bool {
        self.forwarding.silent(id)
    }

    /// The leader `id` did not answer a forward.
    pub fn went_silent(&self, id: &str) {
        self.forwarding
            .silent
            .lock()
            .expect("lock")
            .insert(id.to_string(), Instant::now());
    }

    /// Ships the led spaces until `stopped`: see [`shipper`].
    pub async fn ship_loop(self: Arc<Self>, group: Duration, stopped: watch::Receiver<bool>) {
        let me = &self;
        shipper(&self.ship_wake, group, stopped, |snapshot| async move {
            let due = me.ship_all(snapshot).await;
            me.snapshots(due);
            me.clean(snapshot);
        })
        .await
    }

    /// Uploads a snapshot of each store in `due`, one at a time for each
    /// space. It takes as long as the connection needs for the whole space,
    /// so it must not hold the store: writes, reads and ships go on.
    fn snapshots(self: &Arc<Self>, due: Vec<Led>) {
        for (space, store) in due {
            {
                let mut now = self.snapshotting.lock().expect("lock");
                match now.get(&space) {
                    Some(Upload::Runs) => continue,
                    Some(Upload::Failed(at)) if at.elapsed() < SNAPSHOT_RETRY => continue,
                    _ => now.insert(space.clone(), Upload::Runs),
                };
            }
            let me = self.clone();
            tokio::spawn(async move {
                let res = me.snapshot(&space, &store).await;
                let mut now = me.snapshotting.lock().expect("lock");
                match res {
                    Ok(()) => now.remove(&space),
                    Err(e) => {
                        eprintln!("{space}: snapshot failed (tried again later): {e}");
                        now.insert(space, Upload::Failed(Instant::now()))
                    }
                };
            });
        }
    }

    async fn snapshot(
        &self,
        space: &str,
        store: &Arc<tokio::sync::Mutex<Store>>,
    ) -> Result<(), ether_store::Error> {
        // A move of the store copies its keys and then changes the bucket:
        // it waits for this upload.
        let _gate = self.gate.read().await;
        // Another node can lead the space by now, or the bucket changed.
        let led = || {
            let led = self.led.lock().expect("lock").get(space).cloned();
            led.is_some_and(|l| Arc::ptr_eq(&l, store))
        };
        let draft = {
            let mut s = store.lock().await;
            if !led() {
                return Ok(());
            }
            s.ship().await?;
            s.draft()?
        };
        let Some(draft) = draft else {
            return Ok(());
        };
        if let Some(hook) = self.upload_hook.get() {
            hook(space.to_string()).await;
        }
        let made = draft.upload().await?;
        let mut s = store.lock().await;
        if led() {
            s.adopt(made).await?;
        }
        Ok(())
    }

    pub fn set_sealing(&self, s: Sealing) {
        *self.sealing.write().expect("lock") = s;
    }

    /// Why this node can open no store now, if so.
    pub fn locked(&self) -> Option<String> {
        match &*self.sealing.read().expect("lock") {
            Sealing::Locked(why) => Some(format!("the store is encrypted: {why}")),
            _ => None,
        }
    }

    pub fn sealing_on(&self) -> bool {
        matches!(&*self.sealing.read().expect("lock"), Sealing::On(_))
    }

    pub fn found_sealed(&self) -> bool {
        self.sealed.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Seals and opens what `space` has in the bucket; none while the
    /// deployment does not seal its stores.
    pub fn sealer(&self, space: &str) -> Option<Arc<dyn ether_store::Sealer>> {
        match &*self.sealing.read().expect("lock") {
            Sealing::On(k) => Some(Arc::new(k.sealer(space))),
            _ => None,
        }
    }

    /// Removes the clear objects of the led spaces whose store is sealed, in
    /// the background: once after the store got its seal (or opened), and
    /// with the periodic snapshots until a pass finds none.
    fn clean(self: &Arc<Self>, tick: bool) {
        let mut cleaning = self.cleaning.lock().expect("lock");
        for (space, (epoch, state)) in cleaning.iter_mut() {
            let first = *state == Clean::First;
            if !first && !(tick && *state == Clean::Again) {
                continue;
            }
            *state = Clean::Runs;
            let (me, space, epoch) = (self.clone(), space.clone(), *epoch);
            tokio::spawn(async move {
                let next = match crate::seal::clean(&me, &space).await {
                    Ok(0) if !first => {
                        println!("space {space}: the bucket has no clear object of it");
                        Clean::Done
                    }
                    Ok(0) => Clean::Again,
                    Ok(n) => {
                        println!(
                            "space {space}: replaced or deleted {n} clear objects in the bucket"
                        );
                        Clean::Again
                    }
                    Err(e) => {
                        eprintln!(
                            "{space}: clear objects of before the encryption are still in the bucket (tried again later): {e}"
                        );
                        Clean::Again
                    }
                };
                let mut cleaning = me.cleaning.lock().expect("lock");
                if let Some(c) = cleaning.get_mut(&space).filter(|c| c.0 == epoch) {
                    c.1 = next;
                }
            });
        }
    }

    pub fn mesh(&self) -> &Mesh {
        &self.mesh
    }

    /// A space changed on this node (only for spaces that it leads).
    pub fn subscribe(&self) -> broadcast::Receiver<String> {
        self.changes.subscribe()
    }

    /// The node gets the spaces that requests want here.
    pub fn on_want(&self, tx: tokio::sync::mpsc::UnboundedSender<Want>) {
        let _ = self.want.set(tx);
    }

    /// The bucket of the space stores.
    pub fn bucket(&self) -> Bucket {
        self.bucket.read().expect("lock").clone()
    }

    pub fn health(&self) -> ShipHealth {
        self.health.lock().expect("lock").clone()
    }

    /// The writes of the led spaces that are not in the bucket yet.
    pub async fn unshipped(&self) -> u64 {
        let led: Vec<_> = self.led.lock().expect("lock").values().cloned().collect();
        let mut n = 0;
        for store in led {
            let s = store.lock().await;
            n += s.seq().saturating_sub(s.shipped_seq());
        }
        n
    }

    /// For a move of the store, with the gate held: a snapshot of each led
    /// space in the bucket, so the bucket has all of it.
    pub async fn snapshot_all(&self) -> Result<(), String> {
        let led: Vec<_> = self
            .led
            .lock()
            .expect("lock")
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        for (space, store) in led {
            store
                .lock()
                .await
                .snapshot()
                .await
                .map_err(|e| format!("{space}: snapshot failed: {e}"))?;
        }
        Ok(())
    }

    /// For a move of the store, with the gate held: closes every led space
    /// and serves from `bucket` from now on. The leases on the new referee
    /// open the spaces again.
    pub fn switch_bucket(&self, bucket: Bucket) {
        // Each old store deletes its file when its last holder drops it.
        self.led.lock().expect("lock").clear();
        self.roles.lock().expect("lock").clear();
        *self.bucket.write().expect("lock") = bucket;
    }

    /// A new file for an open of `space`, never the file of an earlier open
    /// in this process. The store of an earlier epoch can still have its
    /// file open: it stays in `led` until the new store replaces it, and a
    /// request that waits for its ship holds it a little longer. On
    /// Windows an open file cannot be deleted, so a restore into the same
    /// file failed ("being used by another process"); on Unix the restore
    /// deleted the file under the old store. The old store deletes its own
    /// file when it is dropped. A file of an earlier process with the same
    /// name is not open, and the open replaces it.
    fn local_path(&self, space: &str) -> PathBuf {
        let n = self.opens.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.dir.join(format!("{space}.{n}.db"))
    }

    /// The spaces that this node leads now.
    pub fn leading(&self) -> Vec<String> {
        self.led.lock().expect("lock").keys().cloned().collect()
    }

    pub fn leads(&self, space: &str) -> bool {
        self.led.lock().expect("lock").contains_key(space)
    }

    /// The led store of `space`, for tests of what happens to its writes.
    /// The store of a space that this node leads, for tests.
    #[doc(hidden)]
    pub fn led_store(&self, space: &str) -> Option<Arc<tokio::sync::Mutex<Store>>> {
        self.led.lock().expect("lock").get(space).cloned()
    }

    /// For a space that this node leads: the last sequence number and the
    /// last one in the bucket.
    pub async fn shipped(&self, space: &str) -> Option<(u64, u64)> {
        let store = self.led.lock().expect("lock").get(space).cloned()?;
        let s = store.lock().await;
        Some((s.seq(), s.shipped_seq()))
    }

    /// Takes in a new role from the lease of `space`. A new leader restores
    /// the space from the bucket before it serves it.
    pub async fn set_role(&self, space: &str, role: Role) {
        let current = self.led.lock().expect("lock").get(space).cloned();
        match &role {
            Role::Leader { epoch } => {
                let same = match &current {
                    Some(s) => s.lock().await.epoch() == *epoch,
                    None => false,
                };
                if !same {
                    let path = self.local_path(space);
                    let start = Instant::now();
                    if let Some(hook) = self.open_hook.get() {
                        hook(space);
                    }
                    let seal = self.sealer(space);
                    match Store::open_sealed(self.bucket(), space, *epoch, &path, seal).await {
                        Ok(store) => {
                            println!(
                                "space {space}: opened in {} ms ({})",
                                start.elapsed().as_millis(),
                                describe_restore(store.restored())
                            );
                            self.led.lock().expect("lock").insert(
                                space.to_string(),
                                Arc::new(tokio::sync::Mutex::new(store)),
                            );
                            let _ = self.changes.send(space.to_string());
                            // Wakes the requests that wait for this open.
                            self.forwarding.role_changed();
                        }
                        Err(e) => {
                            eprintln!("{space}: restore failed: {e}");
                            if matches!(e, ether_store::Error::Locked(_)) {
                                self.sealed.store(true, std::sync::atomic::Ordering::SeqCst);
                            }
                            self.led.lock().expect("lock").remove(space);
                        }
                    }
                }
            }
            Role::Follower { .. } => {
                if self.led.lock().expect("lock").remove(space).is_some() {
                    // A write that waits for its ship hears that it will
                    // not come from this node.
                    self.shipped.send_modify(|n| *n += 1);
                }
            }
        }
        let old = self
            .roles
            .lock()
            .expect("lock")
            .insert(space.to_string(), role.clone());
        if old.as_ref() != Some(&role) {
            self.forwarding.role_changed();
        }
        self.note_handover();
        let earlier =
            matches!(&role, Role::Follower { leader: Some(l) } if *l == self.mesh.id().to_string());
        if !earlier && let Some(line) = role_change(space, old.as_ref(), &role) {
            println!("{line}");
        }
    }

    /// Ships each led space to the bucket. Call about once a second. A space
    /// whose fence refuses the ship is dropped: another node leads it now.
    /// Returns the stores that need a new snapshot: all with `snapshot`,
    /// else those with many segments.
    pub async fn ship_all(&self, snapshot: bool) -> Vec<Led> {
        let mut due = Vec::new();
        let _gate = self.gate.read().await;
        let mut failed = self.locked();
        let led: Vec<_> = self
            .led
            .lock()
            .expect("lock")
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        for (space, store) in led {
            let mut s = store.lock().await;
            if !s.seals()
                && let Some(seal) = self.sealer(&space)
            {
                s.seal_with(seal);
            }
            // The first seal of a store comes once, and the cleaner needs it
            // in the manifest: not in the background.
            let res = if s.wants_seal() {
                s.snapshot().await
            } else {
                s.ship().await
            };
            if let Err(e) = res {
                eprintln!("{space}: ship failed: {e}");
                if matches!(e, ether_store::Error::Fenced { .. }) {
                    drop(s);
                    self.led.lock().expect("lock").remove(&space);
                } else {
                    failed = Some(format!("{space}: {e}"));
                }
            } else {
                if s.seals() {
                    let mut cleaning = self.cleaning.lock().expect("lock");
                    let c = cleaning.entry(space.clone()).or_insert((0, Clean::First));
                    if c.0 != s.epoch() {
                        *c = (s.epoch(), Clean::First);
                    }
                }
                if snapshot || s.segments() >= SNAPSHOT_SEGMENTS {
                    due.push((space, store.clone()));
                }
            }
        }
        {
            let mut h = self.health.lock().expect("lock");
            h.after(failed, ether_data::util::now_ms());
        }
        self.shipped.send_modify(|n| *n += 1);
        due
    }

    pub async fn ask(&self, space: &str, ask: Ask) -> Res<Value> {
        // A write gets its request ID where it starts: if it goes to a new
        // leader after the old one applied it, it is applied once.
        let ask = match ask {
            Ask::Write(cmd) => Ask::WriteOnce {
                req: ether_data::util::new_id("rq"),
                cmd: cmd.both_forms(),
            },
            a => a,
        };
        self.serve(space, ask).await
    }

    /// Serves `ask` here if this node leads the space, else at its leader.
    async fn serve(&self, space: &str, ask: Ask) -> Res<Value> {
        // A new space (a new person's own space): join its lease and wait for
        // the first turn, however long the referee takes. Before the gate, so
        // a move of the store (which waits for joins) never waits for this.
        let unknown = !self.led.lock().expect("lock").contains_key(space)
            && !self.roles.lock().expect("lock").contains_key(space);
        // A node that cannot open the stores joins no lease.
        if unknown
            && self.locked().is_none()
            && self.mesh.allows(space)
            && self.may_hold(space) != Some(false)
            && let Some(tx) = self.want.get()
        {
            let (done, joined) = tokio::sync::oneshot::channel();
            if tx.send((space.to_string(), done)).is_ok() {
                let _ = joined.await;
            }
        }
        // A write waits while the store moves, and then goes to the store in
        // its new place; a read does not wait.
        let gate = match ask {
            Ask::Query(_) => None,
            _ => Some(self.gate.read().await),
        };
        let local = self.led.lock().expect("lock").get(space).cloned();
        if let Some(store) = local {
            return self.local(space, store, ask, gate).await;
        }
        let role = self.roles.lock().expect("lock").get(space).cloned();
        // A space that this node does not hold (a personal space whose
        // person did not opt this node in): its leader, from the lease
        // record, serves the request.
        let observed;
        let roles = if role.is_none() {
            let Some(leader) = self.observe(space).await else {
                let why = self.locked().map(|w| format!(": {w}"));
                return Err(SpaceError::Unavailable(format!(
                    "no node holds space {space} now{}",
                    why.unwrap_or_default()
                )));
            };
            observed = Mutex::new(BTreeMap::from([(
                space.to_string(),
                Role::Follower {
                    leader: Some(leader),
                },
            )]));
            &observed
        } else {
            &self.roles
        };
        let route = route(
            space,
            roles,
            &self.forwarding,
            || self.leads(space),
            |leader| {
                let ask = &ask;
                async move {
                    let id: EndpointId = leader
                        .parse()
                        .map_err(|_| MeshError::Refused(format!("bad leader id {leader}")))?;
                    // A leader that is not a peer yet: its record in the
                    // referee makes it one (auto-join).
                    self.know(id).await;
                    let body = self.encode(id, ask).await;
                    self.mesh.app_call(id, space, body).await
                }
            },
        )
        .await;
        let raw = match route {
            Route::Answer(raw) => raw,
            Route::Fail(e) => return Err(e),
            Route::Local => {
                // The lease came to this node while the request waited.
                let Some(store) = self.led.lock().expect("lock").get(space).cloned() else {
                    return Err(SpaceError::Unavailable(STARTING.into()));
                };
                return self.local(space, store, ask, gate).await;
            }
        };
        match serde_json::from_slice(&raw) {
            Ok(Wire::Ok(v)) => Ok(v),
            Ok(Wire::Refused(w)) => Err(SpaceError::Refused(w)),
            Ok(Wire::Unavailable(w)) => Err(SpaceError::Unavailable(w)),
            Err(e) => Err(SpaceError::Unavailable(format!("bad answer: {e}"))),
        }
    }

    /// `ask` as the leader `id` reads it: a leader of an earlier version
    /// gets a write without its request ID. The first call to a leader asks
    /// it what it can do.
    async fn encode(&self, id: EndpointId, ask: &Ask) -> Vec<u8> {
        if let Ask::WriteOnce { cmd, .. } = ask {
            if self.mesh.caps(&id).is_none() {
                let _ = self.mesh.ping(id).await;
            }
            let new = self
                .mesh
                .caps(&id)
                .is_some_and(|c| c.iter().any(|c| c == CAP_REQ));
            if !new {
                return serde_json::to_vec(&Ask::Write(cmd.clone())).expect("asks serialize");
            }
        }
        serde_json::to_vec(ask).expect("asks serialize")
    }

    /// Serves `ask` from the led store. A write is answered only once it is
    /// in the bucket (the space's durable point): first the write, then the
    /// gate goes (a move of the store must not wait for the ship), then the
    /// wait for the ship.
    async fn local(
        &self,
        space: &str,
        store: Arc<tokio::sync::Mutex<Store>>,
        ask: Ask,
        gate: Option<tokio::sync::RwLockReadGuard<'_, ()>>,
    ) -> Res<Value> {
        let written = {
            let mut s = store.lock().await;
            let res = match ask {
                Ask::Write(cmd) => s.write(cmd).map(|v| (v, s.seq())),
                Ask::WriteOnce { req, cmd } => s.write_once(&req, cmd),
                Ask::Query(q) => {
                    let seq = s.seq();
                    return s
                        .read(|c| Ok(model::query(c, &q, seq)))
                        .map_err(|e| SpaceError::Unavailable(e.to_string()))?
                        .map_err(SpaceError::Unavailable);
                }
            };
            match res {
                Ok(w) => w,
                Err(ether_store::Error::Refused(w)) => return Err(SpaceError::Refused(w)),
                Err(e) => return Err(SpaceError::Unavailable(e.to_string())),
            }
        };
        let (v, seq) = written;
        let _ = self.changes.send(space.to_string());
        drop(gate);
        self.durable(space, &store, seq).await?;
        Ok(v)
    }

    /// Waits until write `seq` of the led `store` is in the bucket.
    async fn durable(
        &self,
        space: &str,
        store: &Arc<tokio::sync::Mutex<Store>>,
        seq: u64,
    ) -> Res<()> {
        let mut shipped = self.shipped.subscribe();
        self.ship_wake.notify_one();
        let wait = async {
            loop {
                {
                    let s = store.lock().await;
                    if s.shipped_seq() >= seq {
                        return Ok(());
                    }
                    let led = self.led.lock().expect("lock").get(space).cloned();
                    if s.fenced() || !led.is_some_and(|l| Arc::ptr_eq(&l, store)) {
                        return Err(SpaceError::Unavailable(format!(
                            "this node lost the lead of space {space} before the write was in the store: it is not saved"
                        )));
                    }
                }
                if shipped.changed().await.is_err() {
                    return Err(SpaceError::Unavailable("the node stops".into()));
                }
            }
        };
        match tokio::time::timeout(DURABLE_LIMIT, wait).await {
            Ok(r) => r,
            Err(_) => {
                let why = self
                    .health()
                    .error
                    .unwrap_or_else(|| "the bucket is slow, it gave no error".into());
                Err(SpaceError::Unavailable(format!(
                    "the write is not in the store after {} s (it may be saved later): {why}",
                    DURABLE_LIMIT.as_secs()
                )))
            }
        }
    }

    // ---- Typed helpers ----

    /// From now on, a run take that another node forwards is unavailable
    /// here. A node calls it when it starts to stop: its runs hand over,
    /// and the next holder must take a run through the next leader, not
    /// through this one, which leaves right after. Else the new holder's
    /// first writes go to a leader that is gone, and the run is stuck on it
    /// until its lease ends.
    pub fn close_takes(&self) {
        self.takes_closed
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }

    pub async fn write(&self, space: &str, cmd: Cmd) -> Res<Value> {
        self.ask(space, Ask::Write(cmd)).await
    }

    pub async fn query(&self, space: &str, q: Query) -> Res<Value> {
        self.ask(space, Ask::Query(q)).await
    }

    pub async fn get<T: Obj>(&self, space: &str, id: &str) -> Res<Option<T>> {
        let v = self.query(space, model::get_q::<T>(id)).await?;
        if v.is_null() {
            return Ok(None);
        }
        serde_json::from_value(v)
            .map(Some)
            .map_err(|e| SpaceError::Unavailable(format!("bad {}: {e}", T::KIND)))
    }

    /// The first objects only, up to the query's limit (500 by default).
    /// Use [`Self::every`] when all matching objects are needed.
    pub async fn first<T: Obj>(&self, space: &str, parent: Option<&str>) -> Res<Vec<T>> {
        self.first_q(space, model::list_q::<T>(parent)).await
    }

    /// Every object of a kind, page by page.
    pub async fn every<T: Obj>(&self, space: &str, parent: Option<&str>) -> Res<Vec<T>> {
        self.every_q(space, model::list_q::<T>(parent)).await
    }

    /// Every object matching a list query, continuing from its `after` cursor.
    pub async fn every_q<T: Obj>(&self, space: &str, q: Query) -> Res<Vec<T>> {
        collect_pages(q, |q| self.query(space, q)).await
    }

    pub async fn first_q<T: DeserializeOwned>(&self, space: &str, q: Query) -> Res<Vec<T>> {
        let v = self.query(space, q).await?;
        let arr = v.as_array().cloned().unwrap_or_default();
        Ok(arr
            .into_iter()
            .filter_map(|x| serde_json::from_value(x).ok())
            .collect())
    }

    pub async fn put<T: Obj>(&self, space: &str, o: &T) -> Res<()> {
        self.write(space, model::put_cmd(o)).await.map(|_| ())
    }

    pub async fn insert<T: Obj>(&self, space: &str, o: &T) -> Res<()> {
        self.write(space, model::insert_cmd(o)).await.map(|_| ())
    }

    pub async fn patch<T: Obj>(&self, space: &str, id: &str, patch: Value) -> Res<()> {
        self.write(space, model::patch_cmd::<T>(id, patch))
            .await
            .map(|_| ())
    }

    pub async fn delete<T: Obj>(&self, space: &str, id: &str) -> Res<()> {
        let cmd = Cmd::Delete {
            kind: T::KIND.into(),
            id: id.into(),
        };
        self.write(space, cmd).await.map(|_| ())
    }

    pub async fn seq(&self, space: &str) -> Res<u64> {
        Ok(self.query(space, Query::Seq).await?.as_u64().unwrap_or(0))
    }
}

/// How long a write waits for its ship before the answer is a 503.
pub const DURABLE_LIMIT: Duration = Duration::from_secs(10);

/// The shortest time between two ship starts, by default
/// (`ship_group_ms`): the writes that come within it share one ship.
pub const SHIP_GROUP: Duration = Duration::from_millis(200);

/// How long a forwarded request may take before this node gives up on the
/// leader and answers 503.
pub const FORWARD_LIMIT: Duration = Duration::from_secs(10);

/// After a forward to a leader failed, requests that would go to it get a
/// 503 at once for this long, or until a lease changes hands, instead of a
/// wait each.
pub const SUSPECT_FOR: Duration = Duration::from_secs(5);

/// What a person sees when a request waited for a leader and none came in
/// time: the takeover after a start or an update still runs.
pub const STARTING: &str = "Ether starts just now. Try again in a moment.";

/// How often a waiting request looks again for the record of a leader that
/// this node does not know (the record can come later than the lease).
const PEER_RETRY: Duration = Duration::from_secs(1);

/// How many leaders one request tries, when the lease changes hands while
/// it waits.
const ROUTE_TRIES: u32 = 3;

/// An update of a container starts the new copy of a node while the old one
/// still runs, with the same node ID. The old copy keeps its leases until it
/// stops. For this long the new copy waits without a complaint; a normal
/// update takes about 30 s, and a killed copy loses its leases sooner.
const HANDOVER_LIMIT: Duration = Duration::from_secs(120);

/// The wait for an earlier copy of this node.
#[derive(Default)]
struct Handover {
    /// Since when the earlier copy leads a space, as this copy sees it.
    since: Option<Instant>,
    /// It lasts too long, and the log says so.
    late: bool,
}

impl Handover {
    /// The line for the log, if there is news. `held`: the spaces that the
    /// earlier copy leads.
    fn note(&mut self, held: &[String], now: Instant) -> Option<String> {
        if held.is_empty() {
            *self = Handover::default();
            return None;
        }
        let Some(since) = self.since else {
            self.since = Some(now);
            return Some("an earlier copy of this node still runs and leads its spaces. This is normal in an update: this copy takes over when the earlier one stops".into());
        };
        if self.late || now.duration_since(since) < HANDOVER_LIMIT {
            return None;
        }
        self.late = true;
        Some(format!(
            "PROBLEM: an earlier copy of this node still leads {} after {} minutes, so this copy cannot work. Stop the earlier copy (an old revision, or another computer with a copy of this node's data folder)",
            held.join(", "),
            HANDOVER_LIMIT.as_secs() / 60
        ))
    }

    /// Whether the jobs of this node wait without a line in the log.
    fn quiet(&self) -> bool {
        self.since.is_some() && !self.late
    }
}

/// What the forwards of this node know: a counter of the role changes, so
/// a forward in flight sees a lease change hands, and the leaders that did
/// not answer lately.
pub struct Forwarding {
    changed: watch::Sender<u64>,
    silent: Mutex<HashMap<String, Instant>>,
    /// The spaces for which a request waited the full limit and got no
    /// leader: others get their 503 at once for [`SUSPECT_FOR`].
    waited: Mutex<HashMap<String, Instant>>,
    limit: Duration,
}

impl Forwarding {
    pub fn new(limit: Duration) -> Self {
        Forwarding {
            changed: watch::Sender::new(0),
            silent: Mutex::new(HashMap::new()),
            waited: Mutex::new(HashMap::new()),
            limit,
        }
    }

    /// A lease changed hands (or this node's view of it changed): wake the
    /// forwards in flight, and try every leader again.
    pub fn role_changed(&self) {
        self.silent.lock().expect("lock").clear();
        self.waited.lock().expect("lock").clear();
        self.changed.send_modify(|n| *n += 1);
    }

    /// Waits until a lease changes (or for `again`, if given), for a request
    /// for `space` that came at `start`. False when its time is over, or
    /// when another request waited in vain just now.
    async fn wait(
        &self,
        space: &str,
        start: Instant,
        changes: &mut watch::Receiver<u64>,
        again: Option<Duration>,
    ) -> bool {
        let end = start + self.limit;
        let lately = self
            .waited
            .lock()
            .expect("lock")
            .get(space)
            .is_some_and(|since| since.elapsed() < SUSPECT_FOR);
        if lately {
            return false;
        }
        let next = again.map_or(end, |a| end.min(Instant::now() + a));
        tokio::select! {
            biased;
            c = changes.changed() => c.is_ok(),
            _ = tokio::time::sleep_until(next) => {
                if next < end {
                    return true;
                }
                self.waited
                    .lock()
                    .expect("lock")
                    .insert(space.to_string(), Instant::now());
                false
            }
        }
    }

    fn silent(&self, leader: &str) -> bool {
        self.silent
            .lock()
            .expect("lock")
            .get(leader)
            .is_some_and(|since| since.elapsed() < SUSPECT_FOR)
    }
}

/// Where a request for a space that this node does not lead went.
pub enum Route {
    /// The leader's answer.
    Answer(Vec<u8>),
    /// This node leads the space now: serve it here.
    Local,
    Fail(SpaceError),
}

/// Sends a request to the leader of `space` with `call`, and follows the
/// lease: when it changes hands while the request waits, the request goes
/// to the new leader, or is served here if this node took the lease
/// (`leads`). A write is applied here only when this node holds the lease
/// and has the space open at its epoch: the store's fence refuses the ships
/// of an older epoch. With a leader that did not answer just now, the answer
/// is a 503 at once (the API adds `Retry-After`).
///
/// With no leader to ask, the request waits for one, at most the limit of
/// `fwd`, and then gets [`STARTING`]. That is: no leader is known, this node
/// opens the space, or the lease still names a node that this node cannot
/// call. The last one is the case after an update of a container: the new
/// process has the node ID of the old one, so the last leader is "this
/// node" (never its own peer) until the lease of the old process ends. The
/// certificate check stays as it is: this node only waits.
pub async fn route<F, Fut>(
    space: &str,
    roles: &Mutex<BTreeMap<String, Role>>,
    fwd: &Forwarding,
    leads: impl Fn() -> bool,
    call: F,
) -> Route
where
    F: Fn(String) -> Fut,
    Fut: Future<Output = Result<Vec<u8>, MeshError>>,
{
    let unavailable = |w: String| Route::Fail(SpaceError::Unavailable(w));
    let start = Instant::now();
    let mut tries = 0;
    loop {
        // Subscribe before reading the role, so no change is missed.
        let mut changes = fwd.changed.subscribe();
        if leads() {
            return Route::Local;
        }
        let role = roles.lock().expect("lock").get(space).cloned();
        let leader = match &role {
            Some(Role::Follower { leader: Some(l) }) => l.clone(),
            _ => {
                if fwd.wait(space, start, &mut changes, None).await {
                    continue;
                }
                return unavailable(STARTING.into());
            }
        };
        if fwd.silent(&leader) {
            return unavailable(format!(
                "the leader of space {space} did not answer just now; if it is gone, another node takes over when its lease ends"
            ));
        }
        tries += 1;
        let moved = async {
            loop {
                if changes.changed().await.is_err() {
                    std::future::pending::<()>().await;
                }
                if roles.lock().expect("lock").get(space) != role.as_ref() {
                    return;
                }
            }
        };
        let res = tokio::select! {
            r = tokio::time::timeout(fwd.limit, call(leader.clone())) => r,
            // The lease changed hands while the request waited.
            _ = moved => {
                if tries < ROUTE_TRIES {
                    continue;
                }
                return unavailable(format!("the leader of space {space} keeps changing"));
            }
        };
        let why = match res {
            Ok(Ok(raw)) => return Route::Answer(raw),
            // The lease names a node that this node cannot call. It never
            // got the request.
            Ok(Err(MeshError::UnknownPeer)) => {
                tries -= 1;
                let mut changes = fwd.changed.subscribe();
                if leads() || roles.lock().expect("lock").get(space) != role.as_ref() {
                    continue;
                }
                if fwd.wait(space, start, &mut changes, Some(PEER_RETRY)).await {
                    continue;
                }
                return unavailable(STARTING.into());
            }
            Ok(Err(MeshError::Refused(w))) => {
                return unavailable(format!("the leader of {space}: refused: {w}"));
            }
            Ok(Err(e)) => e.to_string(),
            Err(_) => format!("no answer within {} s", fwd.limit.as_secs()),
        };
        let now = roles.lock().expect("lock").get(space).cloned();
        if now != role && tries < ROUTE_TRIES {
            continue;
        }
        fwd.silent
            .lock()
            .expect("lock")
            .insert(leader.clone(), Instant::now());
        return unavailable(format!(
            "the leader of space {space} does not answer: {why}"
        ));
    }
}

/// The leader's side of forwarded requests.
pub struct Forwarded(pub Arc<Spaces>);

/// A space that a request wants here, and who hears when its first turn
/// is done (or the join failed).
pub type Want = (String, tokio::sync::oneshot::Sender<()>);

impl AppHandler for Forwarded {
    fn handle(
        &self,
        _caller: CertBody,
        space: String,
        body: Vec<u8>,
    ) -> std::pin::Pin<Box<dyn Future<Output = Result<Vec<u8>, String>> + Send + '_>> {
        Box::pin(async move {
            let ask: Ask = serde_json::from_slice(&body).map_err(|e| e.to_string())?;
            // Only answer for a space that this node leads: no second hop.
            let take = matches!(
                &ask,
                Ask::Write(Cmd::RunTake { .. })
                    | Ask::WriteOnce {
                        cmd: Cmd::RunTake { .. },
                        ..
                    }
            );
            let wire = if !self.0.leads(&space) {
                Wire::Unavailable(format!("this node does not lead space {space} now"))
            } else if take
                && self
                    .0
                    .takes_closed
                    .load(std::sync::atomic::Ordering::SeqCst)
            {
                Wire::Unavailable(format!(
                    "this node stops: take the run through the next leader of space {space}"
                ))
            } else {
                // `serve`, not `ask`: a write keeps the caller's request ID.
                match self.0.serve(&space, ask).await {
                    Ok(v) => Wire::Ok(v),
                    Err(SpaceError::Refused(w)) => Wire::Refused(w),
                    Err(SpaceError::Unavailable(w)) => Wire::Unavailable(w),
                }
            };
            Ok(serde_json::to_vec(&wire).expect("answers serialize"))
        })
    }
}

/// How often the node ships its led spaces, and how many ships between
/// snapshots.
pub const SHIP_EVERY: Duration = Duration::from_secs(1);
pub const SNAPSHOT_EVERY: u32 = 600;

/// A space with this many segments after its snapshot gets a new snapshot
/// at its next ship, before [`SNAPSHOT_EVERY`]: a new leader fetches and
/// replays every segment when it opens the space, so a busy space would
/// take longer to fail over. Measured on Azure Blob: 44 segments opened in
/// 1.1 s when fetched one after the other.
pub const SNAPSHOT_SEGMENTS: usize = 120;

/// How long after a failed snapshot the next try comes. The segments are in
/// the bucket, so nothing is lost meanwhile.
pub const SNAPSHOT_RETRY: Duration = Duration::from_secs(30);

/// Ships with `ship` until `stopped`, then ships once more. A write that
/// waits wakes it (`wake`): the ship starts at once, but at most one ship
/// starts per `group`, so the writes that come within it share one ship.
/// It also ships every [`SHIP_EVERY`], with a snapshot every
/// [`SNAPSHOT_EVERY`] of these.
pub async fn shipper<F, Fut>(
    wake: &Notify,
    group: Duration,
    mut stopped: watch::Receiver<bool>,
    ship: F,
) where
    F: Fn(bool) -> Fut,
    Fut: Future<Output = ()>,
{
    let mut timer = tokio::time::interval_at(Instant::now() + SHIP_EVERY, SHIP_EVERY);
    timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut n: u32 = 0;
    let mut last: Option<Instant> = None;
    loop {
        let snapshot = tokio::select! {
            _ = timer.tick() => {
                n = n.wrapping_add(1);
                n.is_multiple_of(SNAPSHOT_EVERY)
            }
            _ = wake.notified() => false,
            _ = stopped.changed() => {
                ship(false).await;
                return;
            }
        };
        if let Some(l) = last {
            tokio::time::sleep_until(l + group).await;
        }
        // The writes that woke it while it waited are in this ship.
        let _ = wake.notified().now_or_never();
        last = Some(Instant::now());
        ship(snapshot).await;
    }
}

/// What an open restored, for the log.
fn describe_restore(r: &ether_store::Restored) -> String {
    let snap = match r.snapshot_bytes {
        Some(b) => format!("snapshot {} kB", b.div_ceil(1024)),
        None => "no snapshot".into(),
    };
    format!("{snap}, {} segments, {} commands", r.segments, r.commands)
}

/// The log line for a new role of `space`, or none if nothing changed: the
/// node logs when it takes or loses a lease, so a failover shows in the log.
pub fn role_change(space: &str, old: Option<&Role>, new: &Role) -> Option<String> {
    if old == Some(new) {
        return None;
    }
    // A follower that does not know the leader yet is not news.
    if old.is_none() && *new == (Role::Follower { leader: None }) {
        return None;
    }
    Some(format!("space {space}: {}", describe(new)))
}

/// A role in words, for the log and the status.
pub fn describe(role: &Role) -> String {
    match role {
        Role::Leader { epoch } => format!("leader, epoch {epoch}"),
        Role::Follower { leader: Some(l) } => format!("follower of {l}"),
        Role::Follower { leader: None } => "follower".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ether_data::types::{AuthorKind, Message};
    use std::sync::atomic::{AtomicBool, Ordering};
    use tokio::sync::mpsc;

    /// The files in `dir`, sorted.
    fn files(dir: &std::path::Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|f| f.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn the_time_with_no_save_counts_from_the_first_failure() {
        let mut h = ShipHealth::default();
        h.after(None, 1_000);
        assert_eq!(h.unsaved_ms(5_000), None);
        h.after(Some("the disk is full".into()), 6_000);
        h.after(Some("the disk is full".into()), 60_000);
        assert_eq!(h.unsaved_ms(126_000), Some(120_000));
        h.after(None, 127_000);
        assert_eq!(h.unsaved_ms(128_000), None);
        assert_eq!((h.last_ok, h.error), (Some(127_000), None));
    }

    /// The spaces of a node with a mesh of its own, all in `tmp`.
    async fn on_a_node(tmp: &tempfile::TempDir) -> Arc<Spaces> {
        let data_dir = tmp.path().join("node");
        let owner = ether_trust::OwnerKey::generate();
        let id = ether_mesh::node_id(&data_dir).unwrap().to_string();
        let t0 = 1_800_000_000;
        let body = CertBody::new("dep", &id, "node", ether_trust::Spaces::All, t0);
        let member = ether_trust::Membership {
            trust: ether_trust::TrustRoot {
                deployment: "dep".into(),
                owners: vec![owner.id()],
            },
            cert: owner.certify(&body),
        };
        let mesh = Mesh::start(
            ether_mesh::MeshConfig {
                data_dir,
                network: ether_mesh::Network::Direct,
            },
            Some(member),
            ether_trust::ManualWall::new(t0),
        )
        .await
        .unwrap();
        let referee = ether_lease::FolderStore::new(tmp.path().join("bucket")).unwrap();
        let dir = tmp.path().join("spaces");
        Spaces::new(Arc::new(mesh), Bucket::Folder(referee), dir)
    }

    #[tokio::test]
    async fn every_pages_past_more_than_500_objects_with_equal_sort_values() {
        let tmp = tempfile::TempDir::new().unwrap();
        let spaces = on_a_node(&tmp).await;
        spaces.set_role("s", Role::Leader { epoch: 1 }).await;
        let (_stop, stopped) = watch::channel(false);
        tokio::spawn(spaces.clone().ship_loop(Duration::ZERO, stopped));
        let cmds = (0..1207)
            .map(|n| {
                ether_data::model::put_cmd(&Message {
                    id: format!("message-{n:04}"),
                    thread: "thread".into(),
                    author: AuthorKind::Person,
                    author_id: "person".into(),
                    author_name: "Sam".into(),
                    body: format!("message {n}"),
                    from: None,
                    client_id: None,
                    created: 7,
                    tools: Vec::new(),
                })
            })
            .collect();
        spaces
            .write(
                "s",
                Cmd::Batch {
                    cmds,
                    effects: Vec::new(),
                },
            )
            .await
            .unwrap();

        let all = spaces.every::<Message>("s", Some("thread")).await.unwrap();
        assert_eq!(all.len(), 1207);
        assert_eq!(all.first().unwrap().id, "message-0000");
        assert_eq!(all.last().unwrap().id, "message-1206");
    }

    /// A snapshot that uploads for as long as it likes: the writes, the
    /// reads and the ships of its space go on. The upload held the store
    /// before, so each write of a busy run failed after [`DURABLE_LIMIT`].
    /// No second upload starts meanwhile, and the snapshot counts at its end.
    #[tokio::test]
    async fn every_skips_one_unreadable_object_between_600_good_objects() {
        let tmp = tempfile::TempDir::new().unwrap();
        let spaces = on_a_node(&tmp).await;
        spaces.set_role("s", Role::Leader { epoch: 1 }).await;
        let (_stop, stopped) = watch::channel(false);
        tokio::spawn(spaces.clone().ship_loop(Duration::ZERO, stopped));
        let message = |n: usize| Message {
            id: format!("message-{n:04}"),
            thread: "thread".into(),
            author: AuthorKind::Person,
            author_id: "person".into(),
            author_name: "Sam".into(),
            body: format!("message {n}"),
            from: None,
            client_id: None,
            created: n as u64,
            tools: Vec::new(),
        };
        let mut cmds: Vec<_> = (0..600)
            .map(|n| ether_data::model::put_cmd(&message(n)))
            .collect();
        let mut bad = serde_json::to_value(message(300)).unwrap();
        bad.as_object_mut().unwrap().remove("author_name");
        cmds.push(Cmd::Put {
            kind: Message::KIND.into(),
            id: "message-bad".into(),
            parent: Some("thread".into()),
            sort: 300,
            data: bad,
        });
        spaces
            .write(
                "s",
                Cmd::Batch {
                    cmds,
                    effects: Vec::new(),
                },
            )
            .await
            .unwrap();

        let all = spaces.every::<Message>("s", Some("thread")).await.unwrap();
        assert_eq!(all.len(), 600);
        assert_eq!(all.last().unwrap().id, "message-0599");
    }

    #[tokio::test]
    async fn every_keeps_an_updated_duplicate_at_its_new_sort_position() {
        fn message(id: String, created: u64) -> Message {
            Message {
                id,
                thread: "thread".into(),
                author: AuthorKind::Person,
                author_id: "person".into(),
                author_name: "Sam".into(),
                body: "message".into(),
                from: None,
                client_id: None,
                created,
                tools: Vec::new(),
            }
        }
        let page = |messages: Vec<Message>| {
            serde_json::Value::Array(
                messages
                    .into_iter()
                    .map(|message| serde_json::to_value(message).unwrap())
                    .collect(),
            )
        };
        let first = (0..500)
            .map(|n| message(format!("message-{n:04}"), n))
            .collect();
        let mut second: Vec<_> = (500..999)
            .map(|n| message(format!("message-{n:04}"), n))
            .collect();
        second.push(message("message-0000".into(), 999));
        let third = vec![
            message("message-0999".into(), 999),
            message("message-1000".into(), 1000),
        ];
        let mut pages = std::collections::VecDeque::from([page(first), page(second), page(third)]);
        let all =
            collect_pages::<Message, _, _>(model::list_q::<Message>(Some("thread")), move |_| {
                let page = pages.pop_front().expect("three pages");
                async move { Ok(page) }
            })
            .await
            .unwrap();

        assert_eq!(all.len(), 1001);
        let moved = all.iter().position(|m| m.id == "message-0000").unwrap();
        assert_eq!(all[moved].created, 999);
        assert_eq!(all[moved - 1].id, "message-0998");
        assert_eq!(all[moved + 1].id, "message-0999");
    }

    #[tokio::test]
    async fn every_errors_when_a_full_page_cannot_advance_its_cursor() {
        let mut calls = 0;
        let result = collect_pages::<Message, _, _>(
            Query::List {
                kind: Message::KIND.into(),
                parent: None,
                after: None,
                after_id: None,
                limit: Some(500),
                desc: false,
            },
            |_| {
                calls += 1;
                async { Ok(serde_json::Value::Array(vec![serde_json::Value::Null; 500])) }
            },
        )
        .await;
        assert!(matches!(result, Err(SpaceError::Unavailable(_))));
        assert_eq!(calls, 1, "the blocked cursor fails rather than looping");
    }

    #[tokio::test]
    async fn writes_go_on_while_a_slow_snapshot_uploads() {
        let tmp = tempfile::TempDir::new().unwrap();
        let spaces = on_a_node(&tmp).await;
        let (started, mut uploads) = mpsc::unbounded_channel();
        let go = Arc::new(tokio::sync::Semaphore::new(0));
        let wait = go.clone();
        spaces.on_upload(Arc::new(move |space| {
            let _ = started.send(space);
            let wait = wait.clone();
            Box::pin(async move { wait.acquire().await.unwrap().forget() })
        }));
        spaces.set_role("s", Role::Leader { epoch: 1 }).await;
        let (_stop, stopped) = watch::channel(false);
        tokio::spawn(spaces.clone().ship_loop(Duration::ZERO, stopped));
        let put = |n: usize| {
            let cmd = Cmd::Put {
                kind: "note".into(),
                id: format!("n{n}"),
                parent: None,
                sort: 0,
                data: serde_json::json!({ "n": n }),
            };
            spaces.write("s", cmd)
        };
        // Each answer comes after its ship, so each write is a segment.
        for n in 0..SNAPSHOT_SEGMENTS {
            put(n).await.unwrap();
        }
        assert_eq!(uploads.recv().await.as_deref(), Some("s"));
        for n in 0..5 {
            put(SNAPSHOT_SEGMENTS + n).await.unwrap();
        }
        assert!(spaces.seq("s").await.unwrap() > SNAPSHOT_SEGMENTS as u64);
        assert!(uploads.try_recv().is_err(), "one upload at a time");

        go.add_permits(1);
        let store = spaces.led_store("s").unwrap();
        while spaces.snapshotting.lock().unwrap().contains_key("s") {
            tokio::task::yield_now().await;
        }
        let s = store.lock().await;
        assert!(s.segments() >= 5, "the writes during the upload stay");
        assert!(s.segments() < SNAPSHOT_SEGMENTS, "the snapshot counts");
        let (seq, epoch) = (s.seq(), 2);
        drop(s);
        spaces.set_role("s", Role::Leader { epoch }).await;
        assert_eq!(spaces.seq("s").await.unwrap(), seq);
    }

    /// A node that loses the lease of a space and takes it back opens the
    /// space again, while the store of the lost lease is still open: here a
    /// request that waits for its ship holds it. The new store restores
    /// into a file of its own; on Windows a restore into the file of the
    /// old store failed with "being used by another process" (os error 32)
    /// and the node did not lead the space. The old store deletes its
    /// file when the last holder drops it.
    #[tokio::test]
    async fn a_lease_taken_back_opens_while_the_old_store_is_open() {
        let tmp = tempfile::TempDir::new().unwrap();
        let dir = tmp.path().join("spaces");
        let spaces = on_a_node(&tmp).await;
        let led = |spaces: &Spaces| spaces.led.lock().unwrap().get("s").cloned();

        spaces.set_role("s", Role::Leader { epoch: 1 }).await;
        let first = led(&spaces).expect("leads at epoch 1");
        let first_files = files(&dir);
        assert!(!first_files.is_empty());

        // The lease is lost and taken back; the old store stays open.
        spaces.set_role("s", follower("other")).await;
        assert!(led(&spaces).is_none());
        spaces.set_role("s", Role::Leader { epoch: 2 }).await;
        let second = led(&spaces).expect("leads again at epoch 2");
        assert_eq!(second.lock().await.epoch(), 2);
        assert_eq!(first.lock().await.epoch(), 1);

        // A new epoch while the old store is still led: the same.
        spaces.set_role("s", Role::Leader { epoch: 3 }).await;
        let third = led(&spaces).expect("leads at epoch 3");
        assert_eq!(third.lock().await.epoch(), 3);
        drop(second);

        // The last holder lets go: the old file goes with the old store.
        drop(first);
        let now = files(&dir);
        assert!(
            first_files.iter().all(|f| !now.contains(f)),
            "{first_files:?} left in {now:?}"
        );
        assert!(!now.is_empty(), "the led store keeps its file");
    }

    fn follower(of: &str) -> Role {
        Role::Follower {
            leader: Some(of.into()),
        }
    }

    fn roles(space: &str, role: Role) -> Mutex<BTreeMap<String, Role>> {
        Mutex::new(BTreeMap::from([(space.to_string(), role)]))
    }

    /// A leader that never answers ("gone"), or one that answers with its
    /// name. Each call is logged on `log`.
    type Call = std::pin::Pin<Box<dyn Future<Output = Result<Vec<u8>, MeshError>> + Send>>;

    fn leaders(log: mpsc::UnboundedSender<String>) -> impl Fn(String) -> Call {
        move |leader: String| {
            let _ = log.send(leader.clone());
            Box::pin(async move {
                match leader.as_str() {
                    "gone" => std::future::pending().await,
                    "off" => Err(MeshError::Unreachable("no route".into())),
                    l => Ok(l.as_bytes().to_vec()),
                }
            })
        }
    }

    fn unavailable(r: Route) -> String {
        match r {
            Route::Fail(SpaceError::Unavailable(w)) => w,
            Route::Answer(a) => panic!("answer {a:?}"),
            Route::Local => panic!("local"),
            Route::Fail(e) => panic!("{e}"),
        }
    }

    /// The leader is gone while a request waits for it; this node takes the
    /// lease: the request is served here, without waiting for the network.
    #[tokio::test(start_paused = true)]
    async fn a_waiting_request_is_served_here_when_this_node_takes_the_lease() {
        let roles = roles("s", follower("gone"));
        let fwd = Forwarding::new(FORWARD_LIMIT);
        let leads = AtomicBool::new(false);
        let (tx, mut log) = mpsc::unbounded_channel();
        let start = Instant::now();
        let (route, ()) = tokio::join!(
            route(
                "s",
                &roles,
                &fwd,
                || leads.load(Ordering::SeqCst),
                leaders(tx)
            ),
            async {
                assert_eq!(log.recv().await.unwrap(), "gone");
                // What the lease task does when this node takes the lease:
                // the space opens, then the role changes.
                leads.store(true, Ordering::SeqCst);
                roles
                    .lock()
                    .unwrap()
                    .insert("s".into(), Role::Leader { epoch: 2 });
                fwd.role_changed();
            }
        );
        assert!(matches!(route, Route::Local));
        assert_eq!(start.elapsed(), Duration::ZERO, "no wait for a time limit");
        assert!(log.try_recv().is_err(), "no second call");
    }

    /// Another node takes the lease while a request waits: the request goes
    /// to it.
    #[tokio::test(start_paused = true)]
    async fn a_waiting_request_goes_to_the_new_leader() {
        let roles = roles("s", follower("gone"));
        let fwd = Forwarding::new(FORWARD_LIMIT);
        let (tx, mut log) = mpsc::unbounded_channel();
        let (route, ()) = tokio::join!(route("s", &roles, &fwd, || false, leaders(tx)), async {
            assert_eq!(log.recv().await.unwrap(), "gone");
            roles.lock().unwrap().insert("s".into(), follower("node-b"));
            fwd.role_changed();
        });
        assert!(matches!(route, Route::Answer(a) if a == b"node-b"));
        assert_eq!(log.try_recv().unwrap(), "node-b");
    }

    /// A role change of another space does not stop the forward.
    #[tokio::test(start_paused = true)]
    async fn a_change_of_another_space_does_not_move_the_request() {
        let roles = roles("s", follower("gone"));
        let fwd = Forwarding::new(FORWARD_LIMIT);
        let (tx, mut log) = mpsc::unbounded_channel();
        let start = Instant::now();
        let (route, ()) = tokio::join!(route("s", &roles, &fwd, || false, leaders(tx)), async {
            assert_eq!(log.recv().await.unwrap(), "gone");
            roles.lock().unwrap().insert("t".into(), follower("node-b"));
            fwd.role_changed();
        });
        let why = unavailable(route);
        assert!(why.contains("no answer within 10 s"), "{why}");
        assert_eq!(start.elapsed(), FORWARD_LIMIT);
        assert!(log.try_recv().is_err());
    }

    /// A leader that does not answer: a 503 after the limit, then a 503 at
    /// once with no call, until a lease changes hands or a while passed.
    #[tokio::test(start_paused = true)]
    async fn a_silent_leader_gets_one_wait_then_quick_503s() {
        let roles = roles("s", follower("gone"));
        let fwd = Forwarding::new(FORWARD_LIMIT);
        let (tx, mut log) = mpsc::unbounded_channel();
        let call = leaders(tx);
        let start = Instant::now();
        unavailable(route("s", &roles, &fwd, || false, &call).await);
        assert_eq!(start.elapsed(), FORWARD_LIMIT);
        assert_eq!(log.try_recv().unwrap(), "gone");

        let start = Instant::now();
        let why = unavailable(route("s", &roles, &fwd, || false, &call).await);
        assert!(why.contains("did not answer just now"), "{why}");
        assert_eq!(start.elapsed(), Duration::ZERO);
        assert!(log.try_recv().is_err(), "no call to the silent leader");

        // A lease change: the next request tries again.
        roles.lock().unwrap().insert("s".into(), follower("node-b"));
        fwd.role_changed();
        let r = route("s", &roles, &fwd, || false, &call).await;
        assert!(matches!(r, Route::Answer(a) if a == b"node-b"));

        // After a failed connect, a request after SUSPECT_FOR tries again.
        roles.lock().unwrap().insert("s".into(), follower("off"));
        fwd.role_changed();
        let _ = log.try_recv();
        unavailable(route("s", &roles, &fwd, || false, &call).await);
        unavailable(route("s", &roles, &fwd, || false, &call).await);
        assert_eq!(log.try_recv().unwrap(), "off");
        assert!(log.try_recv().is_err());
        tokio::time::advance(SUSPECT_FOR).await;
        unavailable(route("s", &roles, &fwd, || false, &call).await);
        assert_eq!(log.try_recv().unwrap(), "off");
    }

    /// No leader, or a space that does not open here: the request waits for
    /// the limit and then says that Ether starts. The requests right after
    /// it do not wait again.
    #[tokio::test(start_paused = true)]
    async fn no_leader_is_a_wait_inside_the_limit() {
        let (tx, mut log) = mpsc::unbounded_channel();
        let call = leaders(tx);
        for role in [Role::Follower { leader: None }, Role::Leader { epoch: 1 }] {
            let fwd = Forwarding::new(FORWARD_LIMIT);
            let roles = roles("s", role);
            let start = Instant::now();
            let why = unavailable(route("s", &roles, &fwd, || false, &call).await);
            assert_eq!(why, STARTING);
            assert_eq!(start.elapsed(), FORWARD_LIMIT);
            let why = unavailable(route("s", &roles, &fwd, || false, &call).await);
            assert_eq!(why, STARTING);
            assert_eq!(start.elapsed(), FORWARD_LIMIT, "no second wait");
        }
        assert!(log.try_recv().is_err());
    }

    /// The lease still names a node that this node cannot call (after an
    /// update: the old process with this node's own ID). The request waits,
    /// and is served here as soon as this node takes the lease.
    #[tokio::test(start_paused = true)]
    async fn a_request_waits_while_the_takeover_runs() {
        let roles = roles("s", follower("me-before"));
        let fwd = Forwarding::new(FORWARD_LIMIT);
        let leads = AtomicBool::new(false);
        let (tx, mut log) = mpsc::unbounded_channel();
        let call = |l: String| {
            let _ = tx.send(l);
            std::future::ready(Err(MeshError::UnknownPeer))
        };
        let (route, ()) = tokio::join!(
            route("s", &roles, &fwd, || leads.load(Ordering::SeqCst), call),
            async {
                assert_eq!(log.recv().await.unwrap(), "me-before");
                leads.store(true, Ordering::SeqCst);
                roles
                    .lock()
                    .unwrap()
                    .insert("s".into(), Role::Leader { epoch: 2 });
                fwd.role_changed();
            }
        );
        assert!(matches!(route, Route::Local));
    }

    /// The takeover takes longer than the limit: the text says that Ether
    /// starts, and never names a peer or a refusal.
    #[tokio::test(start_paused = true)]
    async fn a_takeover_longer_than_the_limit_says_that_ether_starts() {
        let roles = roles("s", follower("me-before"));
        let fwd = Forwarding::new(FORWARD_LIMIT);
        let start = Instant::now();
        let call = |_| std::future::ready(Err(MeshError::UnknownPeer));
        let why = unavailable(route("s", &roles, &fwd, || false, call).await);
        assert_eq!(why, STARTING);
        assert_eq!(start.elapsed(), FORWARD_LIMIT);
    }

    /// The record of the leader comes a little later than its lease: the
    /// request that waits goes to it.
    #[tokio::test(start_paused = true)]
    async fn a_leader_whose_record_comes_late_gets_the_request() {
        let roles = roles("s", follower("node-b"));
        let fwd = Forwarding::new(FORWARD_LIMIT);
        let calls = std::sync::atomic::AtomicU32::new(0);
        let call = |l: String| {
            std::future::ready(match calls.fetch_add(1, Ordering::SeqCst) {
                0..=4 => Err(MeshError::UnknownPeer),
                _ => Ok(l.into_bytes()),
            })
        };
        let r = route("s", &roles, &fwd, || false, call).await;
        assert!(matches!(r, Route::Answer(a) if a == b"node-b"));
    }

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    /// A write that comes alone ships at once; the writes of a burst share
    /// one ship, at most one per group; the timer ships too; a stop ships
    /// the last writes.
    #[tokio::test(start_paused = true)]
    async fn the_writes_of_a_burst_share_one_ship() {
        let wake = Notify::new();
        let (stop, stopped) = watch::channel(false);
        let (tx, mut ships) = mpsc::unbounded_channel();
        let start = Instant::now();
        let shipping = shipper(&wake, ms(200), stopped, |snapshot| {
            let tx = tx.clone();
            async move {
                let _ = tx.send((start.elapsed(), snapshot));
            }
        });
        let test = async {
            wake.notify_one();
            assert_eq!(ships.recv().await.unwrap(), (ms(0), false), "at once");
            tokio::time::sleep(ms(50)).await;
            wake.notify_one();
            wake.notify_one();
            tokio::time::sleep(ms(20)).await;
            wake.notify_one();
            assert_eq!(ships.recv().await.unwrap(), (ms(200), false), "one ship");
            // Nothing more until the timer.
            assert_eq!(ships.recv().await.unwrap(), (ms(1000), false));
            // A write right after a ship waits for the group.
            wake.notify_one();
            assert_eq!(ships.recv().await.unwrap(), (ms(1200), false));
            stop.send(true).unwrap();
            assert_eq!(
                ships.recv().await.unwrap(),
                (ms(1200), false),
                "at the stop"
            );
        };
        tokio::join!(shipping, test);
        assert!(ships.try_recv().is_err());
    }

    #[tokio::test(start_paused = true)]
    async fn an_earlier_copy_of_this_node_is_said_once_and_again_when_it_lasts() {
        let mut h = Handover::default();
        let start = Instant::now();
        let held = ["default".to_string(), "deployment".to_string()];
        assert_eq!(h.note(&[], start), None);
        assert!(!h.quiet());
        let first = h.note(&held[..1], start).unwrap();
        assert!(first.contains("normal in an update"), "{first}");
        assert!(h.quiet());
        // The next space, and each look until the limit: nothing new.
        assert_eq!(h.note(&held, start), None);
        let almost = start + HANDOVER_LIMIT - Duration::from_millis(1);
        assert_eq!(h.note(&held, almost), None);
        assert!(h.quiet());
        // It lasts: a problem, once, and the jobs complain again.
        let late = h.note(&held, start + HANDOVER_LIMIT).unwrap();
        assert!(
            late.starts_with("PROBLEM") && late.contains("default, deployment after 2 minutes"),
            "{late}"
        );
        assert!(!h.quiet());
        assert_eq!(h.note(&held, start + 2 * HANDOVER_LIMIT), None);
        // The earlier copy stopped. A later update starts from the beginning.
        assert_eq!(h.note(&[], start + 3 * HANDOVER_LIMIT), None);
        assert!(h.note(&held, start + 4 * HANDOVER_LIMIT).is_some());
        assert!(h.quiet());
    }

    #[test]
    fn a_new_role_is_logged_once() {
        let lead = |epoch| Role::Leader { epoch };
        let follow = |l: &str| Role::Follower {
            leader: Some(l.into()),
        };
        assert_eq!(
            role_change("default", None, &lead(1)).as_deref(),
            Some("space default: leader, epoch 1")
        );
        assert_eq!(role_change("default", Some(&lead(1)), &lead(1)), None);
        assert_eq!(
            role_change("default", Some(&lead(1)), &follow("n2")).as_deref(),
            Some("space default: follower of n2")
        );
        assert_eq!(
            role_change("default", Some(&follow("n2")), &lead(3)).as_deref(),
            Some("space default: leader, epoch 3")
        );
        assert_eq!(
            role_change("default", None, &Role::Follower { leader: None }),
            None
        );
    }
}
