//! The spaces that this node serves. A space that this node leads has its
//! store here; a request for another space goes over iroh to its leader.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ether_lease::{FolderStore, Role};
use ether_mesh::{AppHandler, CertBody, EndpointId, Mesh};
use ether_store::SpaceStore;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::broadcast;

use crate::model::{self, Cmd, Model, Obj, Query};

type Store = SpaceStore<Model, FolderStore>;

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

pub struct Spaces {
    mesh: Arc<Mesh>,
    bucket: FolderStore,
    dir: PathBuf,
    led: Mutex<HashMap<String, Arc<tokio::sync::Mutex<Store>>>>,
    pub roles: Mutex<BTreeMap<String, Role>>,
    changes: broadcast::Sender<String>,
    /// Asks the node to join the lease of a space that it does not serve yet.
    want: std::sync::OnceLock<tokio::sync::mpsc::UnboundedSender<String>>,
}

impl Spaces {
    pub fn new(mesh: Arc<Mesh>, bucket: FolderStore, dir: PathBuf) -> Arc<Self> {
        let (changes, _) = broadcast::channel(256);
        Arc::new(Spaces {
            mesh,
            bucket,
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
                    let path = self.dir.join(format!("{space}.db"));
                    match Store::open(self.bucket.clone(), space, *epoch, &path).await {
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
        self.roles
            .lock()
            .expect("lock")
            .insert(space.to_string(), role);
    }

    /// Ships each led space to the bucket. Call about once a second. A space
    /// whose fence refuses the ship is dropped: another node leads it now.
    pub async fn ship_all(&self, snapshot: bool) {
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
                }
            }
        }
    }

    pub async fn ask(&self, space: &str, ask: Ask) -> Res<Value> {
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
