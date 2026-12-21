//! The spaces that this node serves. A space that this node leads has its
//! store here; a request for another space goes over iroh to its leader.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ether_bucket::Bucket;
use ether_lease::Role;
use ether_mesh::{AppHandler, CertBody, EndpointId, Mesh};
use ether_store::SpaceStore;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::broadcast;

use crate::model::{self, Cmd, Model, Obj, Query};

type Store = SpaceStore<Model, Bucket>;

/// A request for a space.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Ask {
    Write(Cmd),
    Query(Query),
}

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
}

pub struct Spaces {
    mesh: Arc<Mesh>,
    bucket: std::sync::RwLock<Bucket>,
    /// Writes and ships take it to read; a move of the store takes it to
    /// write, so no write comes in while the move copies.
    pub(crate) gate: tokio::sync::RwLock<()>,
    health: Mutex<ShipHealth>,
    /// Counts the moves of the store in this process. The local copies of
    /// a moved store get new files, so a copy of the old store that a
    /// request still holds open cannot stop the restore.
    generation: std::sync::atomic::AtomicU64,
    dir: PathBuf,
    led: Mutex<HashMap<String, Arc<tokio::sync::Mutex<Store>>>>,
    pub roles: Mutex<BTreeMap<String, Role>>,
    changes: broadcast::Sender<String>,
    /// Asks the node to join the lease of a space that it does not serve yet.
    want: std::sync::OnceLock<tokio::sync::mpsc::UnboundedSender<String>>,
}

impl Spaces {
    pub fn new(mesh: Arc<Mesh>, bucket: Bucket, dir: PathBuf) -> Arc<Self> {
        let (changes, _) = broadcast::channel(256);
        Arc::new(Spaces {
            mesh,
            bucket: std::sync::RwLock::new(bucket),
            gate: tokio::sync::RwLock::new(()),
            health: Mutex::new(ShipHealth::default()),
            generation: Default::default(),
            dir,
            led: Mutex::new(HashMap::new()),
            roles: Mutex::new(BTreeMap::new()),
            changes,
            want: std::sync::OnceLock::new(),
        })
    }

    pub fn mesh(&self) -> &Mesh {
        &self.mesh
    }

    /// A space changed on this node (only for spaces that it leads).
    pub fn subscribe(&self) -> broadcast::Receiver<String> {
        self.changes.subscribe()
    }

    /// The node gets the spaces that requests want here.
    pub fn on_want(&self, tx: tokio::sync::mpsc::UnboundedSender<String>) {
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
    pub(crate) async fn snapshot_all(&self) -> Result<(), String> {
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
    pub(crate) fn switch_bucket(&self, bucket: Bucket) {
        let old: Vec<String> = self.led.lock().expect("lock").keys().cloned().collect();
        let paths: Vec<_> = old.iter().map(|s| self.local_path(s)).collect();
        self.led.lock().expect("lock").clear();
        self.roles.lock().expect("lock").clear();
        *self.bucket.write().expect("lock") = bucket;
        self.generation
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        for p in paths {
            // The old local copies; one still open stays until the restart.
            let _ = std::fs::remove_file(p);
        }
    }

    /// The local file of a led space.
    fn local_path(&self, space: &str) -> PathBuf {
        match self.generation.load(std::sync::atomic::Ordering::SeqCst) {
            0 => self.dir.join(format!("{space}.db")),
            g => self.dir.join(format!("{space}.{g}.db")),
        }
    }

    pub fn leads(&self, space: &str) -> bool {
        self.led.lock().expect("lock").contains_key(space)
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
                    match Store::open(self.bucket(), space, *epoch, &path).await {
                        Ok(store) => {
                            self.led.lock().expect("lock").insert(
                                space.to_string(),
                                Arc::new(tokio::sync::Mutex::new(store)),
                            );
                            let _ = self.changes.send(space.to_string());
                        }
                        Err(e) => {
                            eprintln!("{space}: restore failed: {e}");
                            self.led.lock().expect("lock").remove(space);
                        }
                    }
                }
            }
            Role::Follower { .. } => {
                self.led.lock().expect("lock").remove(space);
            }
        }
        let old = self
            .roles
            .lock()
            .expect("lock")
            .insert(space.to_string(), role.clone());
        if let Some(line) = role_change(space, old.as_ref(), &role) {
            println!("{line}");
        }
    }

    /// Ships each led space to the bucket. Call about once a second. A space
    /// whose fence refuses the ship is dropped: another node leads it now.
    pub async fn ship_all(&self, snapshot: bool) {
        let _gate = self.gate.read().await;
        let mut failed = None;
        let led: Vec<_> = self
            .led
            .lock()
            .expect("lock")
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        for (space, store) in led {
            let mut s = store.lock().await;
            let res = if snapshot {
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
            }
        }
        let mut h = self.health.lock().expect("lock");
        match failed {
            None => {
                h.last_ok = Some(crate::app::now_ms());
                h.error = None;
            }
            Some(e) => h.error = Some(e),
        }
    }

    pub async fn ask(&self, space: &str, ask: Ask) -> Res<Value> {
        // A write waits while the store moves, and then goes to the store in
        // its new place; a read does not wait.
        let _gate = match ask {
            Ask::Write(_) => Some(self.gate.read().await),
            Ask::Query(_) => None,
        };
        let local = self.led.lock().expect("lock").get(space).cloned();
        if let Some(store) = local {
            return self.local(space, &store, ask).await;
        }
        let mut role = self.roles.lock().expect("lock").get(space).cloned();
        if role.is_none() && self.mesh.allows(space) {
            // A new space (a new person's own space): join its lease and wait
            // for the first turn.
            if let Some(tx) = self.want.get() {
                let _ = tx.send(space.to_string());
                for _ in 0..50 {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    let led = self.led.lock().expect("lock").get(space).cloned();
                    if let Some(store) = led {
                        return self.local(space, &store, ask).await;
                    }
                    role = self.roles.lock().expect("lock").get(space).cloned();
                    if matches!(role, Some(Role::Follower { leader: Some(_) })) {
                        break;
                    }
                }
            }
        }
        let leader = match role {
            Some(Role::Follower { leader: Some(l) }) => l,
            Some(Role::Leader { .. }) => {
                return Err(SpaceError::Unavailable(format!(
                    "space {space} is starting on this node"
                )));
            }
            _ => {
                return Err(SpaceError::Unavailable(format!(
                    "no node leads space {space} now"
                )));
            }
        };
        let id: EndpointId = leader
            .parse()
            .map_err(|_| SpaceError::Unavailable(format!("bad leader id {leader}")))?;
        let body = serde_json::to_vec(&ask).expect("asks serialize");
        let raw = self
            .mesh
            .app_call(id, space, body)
            .await
            .map_err(|e| SpaceError::Unavailable(format!("the leader of {space}: {e}")))?;
        match serde_json::from_slice(&raw) {
            Ok(Wire::Ok(v)) => Ok(v),
            Ok(Wire::Refused(w)) => Err(SpaceError::Refused(w)),
            Ok(Wire::Unavailable(w)) => Err(SpaceError::Unavailable(w)),
            Err(e) => Err(SpaceError::Unavailable(format!("bad answer: {e}"))),
        }
    }

    async fn local(&self, space: &str, store: &tokio::sync::Mutex<Store>, ask: Ask) -> Res<Value> {
        let mut s = store.lock().await;
        match ask {
            Ask::Write(cmd) => match s.write(cmd) {
                Ok(v) => {
                    let _ = self.changes.send(space.to_string());
                    Ok(v)
                }
                Err(ether_store::Error::Refused(w)) => Err(SpaceError::Refused(w)),
                Err(e) => Err(SpaceError::Unavailable(e.to_string())),
            },
            Ask::Query(q) => {
                let seq = s.seq();
                s.read(|c| Ok(model::query(c, &q, seq)))
                    .map_err(|e| SpaceError::Unavailable(e.to_string()))?
                    .map_err(SpaceError::Unavailable)
            }
        }
    }

    // ---- Typed helpers ----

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

    pub async fn list<T: Obj>(&self, space: &str, parent: Option<&str>) -> Res<Vec<T>> {
        self.list_q(space, model::list_q::<T>(parent)).await
    }

    pub async fn list_q<T: DeserializeOwned>(&self, space: &str, q: Query) -> Res<Vec<T>> {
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

    pub async fn seq(&self, space: &str) -> Res<u64> {
        Ok(self.query(space, Query::Seq).await?.as_u64().unwrap_or(0))
    }
}

/// The leader's side of forwarded requests.
pub struct Forwarded(pub Arc<Spaces>);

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
            let wire = if !self.0.leads(&space) {
                Wire::Unavailable(format!("this node does not lead space {space} now"))
            } else {
                match self.0.ask(&space, ask).await {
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
    Some(format!("space {space}: {}", crate::node::describe(new)))
}

#[cfg(test)]
mod tests {
    use super::*;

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
