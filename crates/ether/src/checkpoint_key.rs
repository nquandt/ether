//! The keys that seal the secret files of checkpoints (see
//! [`crate::step_files`]), and how each node of a deployment gets them with
//! no hand work. See `docs/design/step-files.md`, "The key".
//!
//! A node knows a key from its settings (the checkpoint key, the Entra token
//! key, the Key Vault secret of the template), or it has one in
//! `checkpoint.key` in its data folder. If no node has a key, a local node
//! makes one.
//!
//! The record [`RECORD`] in the referee names the deployment's keys by an ID
//! and the nodes that have them. It never holds a key: a key next to the
//! files that it seals protects nothing. A node that lacks a key asks a node
//! that has it, over the mesh ([`Handler`]).

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use data_encoding::BASE64;
use ether_lease::{Cond, ObjectStore, StoreError};
use ether_mesh::{AppHandler, Mesh};
use ether_trust::{CertBody, Spaces};
use futures_util::StreamExt;
use futures_util::stream::FuturesUnordered;
use serde::{Deserialize, Serialize};

use crate::entra_sign_in::Entra;
use crate::model::DEPLOYMENT;
use crate::runner_token::hmac;
use crate::step_files::CheckpointKey;

/// A key as it seals: already derived for this use.
pub type Key = [u8; 32];

/// The file in the data folder: one key per line, base64.
pub const FILE: &str = "checkpoint.key";
/// The record in the referee.
pub const RECORD: &str = "checkpoint-key.json";
/// What the derived key is for (the HMAC's message).
const KEY_LABEL: &[u8] = b"ether step files v1";
/// A key's ID: it tells keys apart and gives nothing of the key away.
const ID_LABEL: &[u8] = b"ether step files key id v1";
/// How long the nodes that have a key get to answer, all together.
const ASK_LIMIT: Duration = Duration::from_secs(3);
/// Tries when other nodes write the record at the same time. The next turn
/// goes on.
const TRIES: usize = 8;

/// The record: the deployment's keys, the one to seal with first.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Record {
    keys: Vec<Entry>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Entry {
    id: String,
    /// The IDs of the nodes that have the key.
    nodes: BTreeSet<String>,
}

/// The question to a node that has the key with this ID.
#[derive(Serialize, Deserialize)]
struct Ask {
    checkpoint_key: String,
}

/// How each [`Ask`] starts, so that other requests are not parsed twice.
const ASK_START: &[u8] = b"{\"checkpoint_key\":";

pub fn id_of(key: &Key) -> String {
    data_encoding::HEXLOWER.encode(&hmac(key, ID_LABEL)[..16])
}

#[derive(Default)]
struct State {
    /// The keys of [`FILE`].
    held: Vec<Key>,
    /// The record as this node last saw it.
    record: Record,
    /// The last trouble in the log: each one is logged once.
    said: String,
}

/// Where the keys of a node come from.
pub struct Sources {
    /// The `checkpoint_key` setting or `ETHER_CHECKPOINT_KEY`.
    pub setting: Option<CheckpointKey>,
    pub entra: Option<Arc<Entra>>,
    /// The Key Vault secret of the template.
    pub vault: Option<CheckpointKey>,
    /// Make a key if the deployment has none.
    pub make: bool,
}

/// The keys that this node has.
pub struct Keys {
    dir: PathBuf,
    /// This node's ID.
    node: String,
    /// The certificate allows every space. A key opens the secret files of
    /// every space, so a node that is limited to some takes no part.
    full: bool,
    from: Sources,
    state: Mutex<State>,
}

impl Keys {
    pub fn load(dir: &Path, cert: &CertBody, from: Sources) -> Result<Self, String> {
        let held = match std::fs::read_to_string(dir.join(FILE)) {
            Ok(text) => text
                .lines()
                .map(|l| CheckpointKey::try_from(l.to_string()).map(|k| *k.bytes()))
                .collect::<Result<_, _>>()
                .map_err(|e| format!("{FILE}: {e}"))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(format!("{FILE}: {e}")),
        };
        Ok(Keys {
            dir: dir.to_path_buf(),
            node: cert.node.clone(),
            full: cert.spaces == Spaces::All,
            from,
            state: Mutex::new(State {
                held,
                ..State::default()
            }),
        })
    }

    async fn entra(&self) -> Result<Option<Key>, String> {
        match &self.from.entra {
            Some(e) => e.derived_key(KEY_LABEL).await,
            None => Ok(None),
        }
    }

    /// The key to seal with, or none: then secret files are not saved. The
    /// settings come first, in the order of the versions that added them, so
    /// an upgrade changes no key. `Err`: there is a key, but it cannot be
    /// read now.
    pub async fn seal_key(&self) -> Result<Option<Key>, String> {
        if let Some(k) = &self.from.setting {
            return Ok(Some(hmac(k.bytes(), KEY_LABEL)));
        }
        if let Some(k) = self.entra().await? {
            return Ok(Some(k));
        }
        if let Some(k) = &self.from.vault {
            return Ok(Some(hmac(k.bytes(), KEY_LABEL)));
        }
        let s = self.state.lock().expect("lock");
        let mut listed = s.record.keys.iter();
        Ok(listed.find_map(|e| s.held.iter().find(|k| id_of(k) == e.id).copied()))
    }

    /// The keys of the settings, the one to seal with first, and why one
    /// cannot be read now.
    async fn configured(&self) -> (Vec<Key>, Option<String>) {
        let (entra, err) = match self.entra().await {
            Ok(k) => (k, None),
            Err(e) => (None, Some(e)),
        };
        let of = |k: &Option<CheckpointKey>| k.as_ref().map(|k| hmac(k.bytes(), KEY_LABEL));
        let all = [of(&self.from.setting), entra, of(&self.from.vault)];
        (all.into_iter().flatten().collect(), err)
    }

    /// The key from a place that outlives this node's disk: a setting or Key
    /// Vault. For the stores of the spaces ([`crate::store_key`]), which
    /// nobody can read once it is lost. The Entra token key comes last: it
    /// is the one that somebody may renew.
    pub async fn durable(&self) -> Result<Option<Key>, String> {
        let first = self.from.setting.as_ref().or(self.from.vault.as_ref());
        match first {
            Some(k) => Ok(Some(hmac(k.bytes(), KEY_LABEL))),
            None => self.entra().await,
        }
    }

    /// Every key that this node has: a file opens with the key that sealed
    /// it, also after the deployment changed its key.
    pub async fn all(&self) -> (Vec<Key>, Option<String>) {
        let (mut keys, err) = self.configured().await;
        keys.extend(&self.state.lock().expect("lock").held);
        (keys, err)
    }

    /// Logs a trouble once, until it changes.
    fn say(&self, what: &str) {
        let mut s = self.state.lock().expect("lock");
        if s.said != what {
            s.said = what.to_string();
            if !what.is_empty() {
                eprintln!("the key for secret files: {what}");
            }
        }
    }

    /// Changes the keys of the file. It is on the disk when this returns.
    fn hold(&self, change: impl FnOnce(&mut Vec<Key>)) -> Result<(), String> {
        let mut s = self.state.lock().expect("lock");
        let mut held = s.held.clone();
        change(&mut held);
        let text: String = held.iter().map(|k| BASE64.encode(k) + "\n").collect();
        ether_os::files::replace_private(&self.dir.join(FILE), text.as_bytes())
            .map_err(|e| format!("{FILE}: {e}"))?;
        s.held = held;
        Ok(())
    }

    /// Brings the record and this node together: names the node's keys in
    /// it, and makes a key if the deployment has none (or only keys that no
    /// node has any more: `removed` says which nodes are gone). The write is
    /// conditional, so of several nodes that start together one makes the
    /// key. `true`: the record names a key that this node must ask for.
    pub async fn settle<S: ObjectStore>(
        &self,
        referee: &S,
        removed: impl Fn(&str) -> bool,
    ) -> Result<bool, String> {
        if !self.full {
            return Ok(false);
        }
        let (configured, err) = self.configured().await;
        for _ in 0..TRIES {
            let got = referee.get(RECORD).await.map_err(|e| e.to_string())?;
            let (old, cond) = match got {
                Some((d, v)) => (
                    serde_json::from_slice(&d).map_err(|e| format!("{RECORD}: {e}"))?,
                    Cond::IfMatch(v),
                ),
                None => (Record::default(), Cond::IfAbsent),
            };
            let held = self.state.lock().expect("lock").held.clone();
            let mine: BTreeSet<String> = configured.iter().chain(&held).map(id_of).collect();
            let mut new = old.clone();
            // A new key of the settings goes first; one that is there
            // already keeps its place, so nodes with different settings do
            // not change the order back and forth.
            for k in configured.iter().rev() {
                add(&mut new, k, true);
            }
            for k in &held {
                add(&mut new, k, false);
            }
            for e in &mut new.keys {
                match mine.contains(&e.id) {
                    true => e.nodes.insert(self.node.clone()),
                    false => e.nodes.remove(&self.node),
                };
            }
            let lost = |e: &Entry| e.nodes.iter().all(|n| removed(n));
            let mut made = None;
            if new.keys.iter().all(lost) && self.from.make && err.is_none() {
                let mut k = [0u8; 32];
                getrandom::fill(&mut k).map_err(|_| "no random source")?;
                // On the disk before the record names it.
                self.hold(|held| held.push(k))?;
                add(&mut new, &k, true);
                new.keys[0].nodes.insert(self.node.clone());
                made = Some(k);
            }
            if new != old {
                let data = serde_json::to_vec(&new).expect("records serialize");
                match referee.put(RECORD, &data, cond).await {
                    Ok(_) => {}
                    Err(StoreError::Conflict) => {
                        // Another node was first. No file has this key.
                        if let Some(k) = made {
                            self.hold(|held| held.retain(|h| *h != k))?;
                        }
                        continue;
                    }
                    // The write may have landed: a made key stays.
                    Err(e) => return Err(e.to_string()),
                }
                if let Some(k) = made {
                    crate::log_line(&format!(
                        "made the key that seals saved secret files (key {})",
                        id_of(&k)
                    ));
                }
            }
            let asks = |e: &Entry| !e.nodes.contains(&self.node) && !lost(e);
            let asks = new.keys.iter().any(asks);
            self.state.lock().expect("lock").record = new;
            return match err {
                Some(e) => Err(e),
                None => Ok(asks),
            };
        }
        Err("other nodes keep changing the record".into())
    }

    /// Asks the nodes that have them for the keys that this node lacks.
    /// `true`: it got one.
    async fn fetch(&self, mesh: &Mesh) -> bool {
        let record = self.state.lock().expect("lock").record.clone();
        let removed = mesh.removals();
        let mut want = BTreeSet::new();
        let mut asks = FuturesUnordered::new();
        for e in &record.keys {
            if e.nodes.contains(&self.node) {
                continue;
            }
            for n in e.nodes.iter().filter(|n| !removed.contains(n)) {
                let Ok(node) = n.parse() else { continue };
                want.insert(&e.id);
                let ask = Ask {
                    checkpoint_key: e.id.clone(),
                };
                let body = serde_json::to_vec(&ask).expect("asks serialize");
                asks.push(async move {
                    let raw = mesh.app_call(node, DEPLOYMENT, body).await.ok()?;
                    let key = Key::try_from(raw).ok().filter(|k| id_of(k) == e.id)?;
                    Some((e.id.clone(), key))
                });
            }
        }
        let mut got = BTreeMap::new();
        let _ = tokio::time::timeout(ASK_LIMIT, async {
            while got.len() < want.len()
                && let Some(answer) = asks.next().await
            {
                got.extend(answer);
            }
        })
        .await;
        if got.len() < want.len() {
            self.say("no node that has it answers now; this node asks again");
        }
        if got.is_empty() {
            return false;
        }
        let ids: Vec<String> = got.keys().cloned().collect();
        if let Err(e) = self.hold(|held| held.extend(got.into_values())) {
            self.say(&e);
            return false;
        }
        crate::log_line(&format!(
            "got the key that seals saved secret files from another node (key {})",
            ids.join(", ")
        ));
        true
    }

    /// One turn: [`Keys::settle`], then ask for what is missing. `learn`
    /// runs before the questions: it takes in the addresses of the other
    /// nodes. A trouble is logged; the next turn tries again.
    pub async fn sync<S: ObjectStore>(
        &self,
        referee: &S,
        mesh: &Mesh,
        learn: impl Future<Output = ()>,
    ) {
        let removals = mesh.removals();
        let removed = |n: &str| removals.contains(n);
        let mut res = self.settle(referee, removed).await;
        if res == Ok(true) {
            learn.await;
            if !self.fetch(mesh).await {
                return;
            }
            res = self.settle(referee, removed).await;
        }
        match res {
            Ok(false) => self.say(""),
            Ok(true) => {}
            Err(e) => self.say(&e),
        }
    }

    /// The answer to a node that asks for a key. The mesh has checked the
    /// caller by now: the owner signed its certificate, it is not expired
    /// and the node is not removed, and the connection proves its node key.
    /// A runner or a sandbox has no certificate, and no HTTP route leads
    /// here.
    async fn give(&self, caller: &CertBody, id: &str) -> Result<Vec<u8>, String> {
        if caller.spaces != Spaces::All {
            return Err("a node that is limited to some spaces does not get this key".into());
        }
        let (keys, _) = self.all().await;
        keys.iter()
            .find(|k| id_of(k) == id)
            .map(|k| k.to_vec())
            .ok_or_else(|| "this node does not have the key".into())
    }
}

/// Names a key in the record, if it is not there.
fn add(r: &mut Record, key: &Key, first: bool) {
    let id = id_of(key);
    if r.keys.iter().all(|e| e.id != id) {
        let at = if first { 0 } else { r.keys.len() };
        let nodes = BTreeSet::new();
        r.keys.insert(at, Entry { id, nodes });
    }
}

/// The node's side of the mesh calls: the questions for a key, and the rest
/// goes to `next`.
pub struct Handler<H> {
    pub keys: Arc<Keys>,
    pub next: H,
}

impl<H: AppHandler> AppHandler for Handler<H> {
    fn handle(
        &self,
        caller: CertBody,
        space: String,
        body: Vec<u8>,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<u8>, String>> + Send + '_>> {
        if space != DEPLOYMENT || !body.starts_with(ASK_START) {
            return self.next.handle(caller, space, body);
        }
        Box::pin(async move {
            let ask: Ask = serde_json::from_slice(&body).map_err(|e| e.to_string())?;
            self.keys.give(&caller, &ask.checkpoint_key).await
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entra_sign_in::{EntraConfig, EntraCredential, TokenKeySource};
    use ether_lease::{MemStore, Version};
    use tempfile::TempDir;

    fn cert(node: &str, spaces: Spaces) -> CertBody {
        CertBody::new("dep-1", node, node, spaces, 0)
    }

    fn setting(b: u8) -> Option<CheckpointKey> {
        Some(CheckpointKey::try_from(BASE64.encode(&[b; 32])).unwrap())
    }

    fn from(setting: Option<CheckpointKey>, vault: Option<CheckpointKey>, make: bool) -> Sources {
        Sources {
            setting,
            entra: None,
            vault,
            make,
        }
    }

    fn node(dir: &TempDir, name: &str, s: Sources) -> Keys {
        let d = dir.path().join(name);
        std::fs::create_dir_all(&d).unwrap();
        Keys::load(&d, &cert(name, Spaces::All), s).unwrap()
    }

    async fn record(store: &MemStore) -> Record {
        let (d, _) = store.get(RECORD).await.unwrap().unwrap();
        serde_json::from_slice(&d).unwrap()
    }

    const HERE: fn(&str) -> bool = |_| false;

    #[tokio::test]
    async fn the_first_node_makes_the_key_and_keeps_it() {
        let (tmp, store) = (TempDir::new().unwrap(), MemStore::new());
        let a = node(&tmp, "a", from(None, None, true));
        assert_eq!(a.seal_key().await, Ok(None));
        assert_eq!(a.settle(&store, HERE).await, Ok(false));
        let k = a.seal_key().await.unwrap().expect("a key");
        // The record has the ID, not the key.
        let (raw, _) = store.get(RECORD).await.unwrap().unwrap();
        let raw = String::from_utf8(raw).unwrap();
        assert!(raw.contains(&id_of(&k)));
        assert!(!raw.contains(&BASE64.encode(&k)));
        assert!(!raw.contains(&data_encoding::HEXLOWER.encode(&k)));
        // After a restart: the same key, and the record does not change.
        let before = record(&store).await;
        let a = node(&tmp, "a", from(None, None, true));
        assert_eq!(a.settle(&store, HERE).await, Ok(false));
        assert_eq!(a.seal_key().await, Ok(Some(k)));
        assert_eq!(record(&store).await, before);
    }

    /// A store where another node makes its key between this node's read and
    /// its write.
    struct Race<'a> {
        store: MemStore,
        other: &'a Keys,
    }

    impl ObjectStore for Race<'_> {
        async fn get(&self, key: &str) -> Result<Option<(Vec<u8>, Version)>, StoreError> {
            let got = self.store.get(key).await;
            self.other.settle(&self.store, HERE).await.unwrap();
            got
        }
        async fn put(&self, key: &str, data: &[u8], cond: Cond) -> Result<Version, StoreError> {
            self.store.put(key, data, cond).await
        }
        async fn list(&self, prefix: &str) -> Result<Vec<String>, StoreError> {
            self.store.list(prefix).await
        }
    }

    #[tokio::test]
    async fn of_two_nodes_that_start_together_one_makes_the_key() {
        let tmp = TempDir::new().unwrap();
        let a = node(&tmp, "a", from(None, None, true));
        let b = node(&tmp, "b", from(None, None, true));
        let race = Race {
            store: MemStore::new(),
            other: &b,
        };
        // Both read an empty record; b writes first. a drops its key and
        // must ask for b's.
        assert_eq!(a.settle(&race, HERE).await, Ok(true));
        assert_eq!(a.seal_key().await, Ok(None));
        assert_eq!(a.all().await, (vec![], None));
        let file = std::fs::read_to_string(tmp.path().join("a").join(FILE)).unwrap();
        assert_eq!(file, "");
        let k = b.seal_key().await.unwrap().expect("a key");
        let r = record(&race.store).await;
        assert_eq!(r.keys.len(), 1);
        assert_eq!(r.keys[0].id, id_of(&k));
        assert_eq!(r.keys[0].nodes, BTreeSet::from(["b".to_string()]));
    }

    #[tokio::test]
    async fn a_crash_between_the_file_and_the_record_loses_no_key() {
        let (tmp, store) = (TempDir::new().unwrap(), MemStore::new());
        let a = node(&tmp, "a", from(None, None, true));
        a.hold(|h| h.push([5; 32])).unwrap();
        // The key is in the file, the record does not name it.
        let a = node(&tmp, "a", from(None, None, true));
        a.settle(&store, HERE).await.unwrap();
        assert_eq!(a.seal_key().await, Ok(Some([5; 32])));
        assert_eq!(a.all().await.0, vec![[5; 32]]);
    }

    #[tokio::test]
    async fn the_settings_win_and_older_keys_still_open() {
        let (tmp, store) = (TempDir::new().unwrap(), MemStore::new());
        let a = node(&tmp, "a", from(None, None, true));
        a.settle(&store, HERE).await.unwrap();
        let made = a.seal_key().await.unwrap().unwrap();
        // Then the deployment gets a key in a setting, and one in Key Vault.
        let a = node(&tmp, "a", from(setting(1), setting(2), true));
        assert_eq!(a.settle(&store, HERE).await, Ok(false));
        let (s, v) = (hmac(&[1; 32], KEY_LABEL), hmac(&[2; 32], KEY_LABEL));
        assert_eq!(a.seal_key().await, Ok(Some(s)));
        assert_eq!(a.all().await, (vec![s, v, made], None));
        let ids: Vec<String> = record(&store)
            .await
            .keys
            .into_iter()
            .map(|e| e.id)
            .collect();
        assert_eq!(ids, vec![id_of(&s), id_of(&v), id_of(&made)]);
        // The keys of the settings are not written to the disk.
        let file = std::fs::read_to_string(tmp.path().join("a").join(FILE)).unwrap();
        assert_eq!(file, BASE64.encode(&made) + "\n");
        // A node with another setting adds its key once: no back and forth.
        let c = node(&tmp, "c", from(setting(3), None, true));
        c.settle(&store, HERE).await.unwrap();
        let r = record(&store).await;
        a.settle(&store, HERE).await.unwrap();
        c.settle(&store, HERE).await.unwrap();
        assert_eq!(record(&store).await, r);
    }

    fn entra(token_key: TokenKeySource) -> Option<Arc<Entra>> {
        let dead = "http://127.0.0.1:1";
        let cfg = EntraConfig {
            issuer: dead.into(),
            client_id: "client-1".into(),
            admin_group: "admins".into(),
            users_group: "users".into(),
            credential: EntraCredential::ManagedIdentity {
                identity_client_id: None,
            },
            graph: Some(dead.into()),
            graph_groups: false,
            identity_endpoint: Some(format!("{dead}/msi")),
            agent_id_blueprint: None,
            token_key: Some(token_key),
        };
        crate::entra_sign_in::from_config(Some(&cfg), &|_: &str| None).unwrap()
    }

    #[tokio::test]
    async fn an_entra_deployment_keeps_its_key_when_the_vault_gets_one() {
        let (tmp, store) = (TempDir::new().unwrap(), MemStore::new());
        let mut s = from(None, setting(2), false);
        s.entra = entra(TokenKeySource::Value {
            base64: BASE64.encode(&[3; 32]),
        });
        let a = node(&tmp, "a", s);
        assert_eq!(a.settle(&store, HERE).await, Ok(false));
        // The key as every version derived it from the token key.
        let (e, v) = (hmac(&[3; 32], KEY_LABEL), hmac(&[2; 32], KEY_LABEL));
        assert_eq!(a.seal_key().await, Ok(Some(e)));
        assert_eq!(a.all().await, (vec![e, v], None));
        assert_eq!(record(&store).await.keys[0].id, id_of(&e));
    }

    #[tokio::test]
    async fn a_token_key_that_cannot_be_read_makes_no_other_key() {
        let (tmp, store) = (TempDir::new().unwrap(), MemStore::new());
        let mut s = from(None, None, true);
        s.entra = entra(TokenKeySource::KeyVault {
            vault: "http://127.0.0.1:1".into(),
            secret: "token-key".into(),
        });
        let a = node(&tmp, "a", s);
        assert!(a.settle(&store, HERE).await.is_err());
        assert!(a.seal_key().await.is_err());
        assert!(store.get(RECORD).await.unwrap().is_none());
        assert!(!tmp.path().join("a").join(FILE).exists());
    }

    #[tokio::test]
    async fn a_new_key_is_made_only_when_no_node_can_have_the_old_one() {
        let (tmp, store) = (TempDir::new().unwrap(), MemStore::new());
        let a = node(&tmp, "a", from(None, None, true));
        a.settle(&store, HERE).await.unwrap();
        // a is away: b waits, it makes no second key.
        let b = node(&tmp, "b", from(None, None, true));
        assert_eq!(b.settle(&store, HERE).await, Ok(true));
        assert_eq!(b.seal_key().await, Ok(None));
        assert_eq!(record(&store).await.keys.len(), 1);
        // a was removed from the deployment: b makes one.
        assert_eq!(b.settle(&store, |n| n == "a").await, Ok(false));
        let k = b.seal_key().await.unwrap().expect("a key");
        let r = record(&store).await;
        assert_eq!((r.keys.len(), r.keys[0].id.clone()), (2, id_of(&k)));
        // And it is one key: the next turn makes no other.
        b.settle(&store, |n| n == "a").await.unwrap();
        assert_eq!(record(&store).await, r);
    }

    #[tokio::test]
    async fn a_container_makes_no_key_and_a_limited_node_takes_no_part() {
        let (tmp, store) = (TempDir::new().unwrap(), MemStore::new());
        let c = node(&tmp, "c", from(None, None, false));
        assert_eq!(c.settle(&store, HERE).await, Ok(false));
        assert_eq!(c.seal_key().await, Ok(None));
        let some = Spaces::Only(vec!["team".into()]);
        let l = Keys::load(tmp.path(), &cert("l", some), from(None, None, true)).unwrap();
        assert_eq!(l.settle(&store, HERE).await, Ok(false));
        assert_eq!(l.seal_key().await, Ok(None));
        assert!(store.get(RECORD).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn only_a_node_of_every_space_gets_a_key() {
        let tmp = TempDir::new().unwrap();
        let a = node(&tmp, "a", from(setting(1), None, true));
        let k = hmac(&[1; 32], KEY_LABEL);
        let b = cert("b", Spaces::All);
        assert_eq!(a.give(&b, &id_of(&k)).await, Ok(k.to_vec()));
        assert!(a.give(&b, &id_of(&[9; 32])).await.is_err());
        let some = cert("b", Spaces::Only(vec!["default".into()]));
        assert!(a.give(&some, &id_of(&k)).await.is_err());
    }

    #[test]
    fn a_damaged_key_file_is_not_overwritten() {
        let tmp = TempDir::new().unwrap();
        std::fs::write(tmp.path().join(FILE), "damaged\n").unwrap();
        let all = cert("a", Spaces::All);
        let err = Keys::load(tmp.path(), &all, from(None, None, true)).err();
        let err = err.expect("refused");
        assert!(err.contains(FILE) && !err.contains("damaged"), "{err}");
    }
}
