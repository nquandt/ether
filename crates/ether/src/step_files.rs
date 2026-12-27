//! Step files on the node: what a checkpoint holds besides the session and
//! the diff (Git-ignored files, secret files, local commits). See
//! `docs/design/step-files.md`.
//!
//! The runner cuts the content in pieces and lists them in a manifest. The
//! node only stores pieces, each under a new random ref at
//! `files/<space>/<thread>/<ref>` in the deployment's bucket, and names the
//! newest manifest in the run's `runstate`. It encrypts the pieces of secret
//! files, and removes what no manifest names any more.

use std::collections::{BTreeSet, HashMap};
use std::io::ErrorKind;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aws_lc_rs::aead::{AES_256_GCM, Aad, LessSafeKey, NONCE_LEN, Nonce, UnboundKey};
use data_encoding::BASE64;
use ether_lease::{Cond, ObjectStore, StoreError};
use futures_util::StreamExt;
use serde_json::{Value, json};
use tokio::sync::{Semaphore, mpsc};

use crate::app::App;
use crate::runner_protocol::{Down, StageFiles, TakeRepo};
use crate::spaces::{Res, SpaceError};
use crate::types::{Run, Thread};

/// The largest saved file.
pub const MAX_FILE: u64 = 20 << 20;
/// All saved files of a step together.
pub const MAX_TOTAL: u64 = 500 << 20;
/// The largest secret file.
pub const MAX_SECRET: u64 = 1 << 20;
/// The most files of a step.
pub const MAX_COUNT: u64 = 20_000;
/// The largest pack of local commits.
pub const MAX_PACK: u64 = 100 << 20;
/// The largest piece (`PIECE` in the runner).
pub const MAX_PIECE: usize = 1 << 20;

/// What one run may hold in the store, in bytes. The runner keeps the limits
/// above; this one holds when it does not. A step stores its new pieces
/// before the old ones go, so there is room for two full steps with their
/// packs and patches.
const RUN_BYTES: u64 = 2 << 30;
/// The pieces that one run may hold in the store.
const RUN_PIECES: usize = 60_000;
/// Calls of one run that work on the store at the same time (`WINDOW` in the
/// runner).
const RUN_AT_ONCE: usize = 8;
/// Calls of one run that the node keeps, the ones that wait included. A
/// runner asks again on a new connection, so there is room for some rounds.
const RUN_CALLS: usize = 32;

/// How the name of a piece ends in the bucket that is sealed with the key of
/// its space (see [`crate::store_key`]). Its ref stays without it.
pub(crate) const SEALED: &str = ether_store::seal::SEALED;

/// The deployment secret that seals secret files: 32 random bytes, base64.
pub const ENV_KEY: &str = "ETHER_CHECKPOINT_KEY";
/// Deletes at the same time.
const DELETES: usize = 8;

/// The value of [`ENV_KEY`]. It never shows in `Debug` output.
#[derive(Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct CheckpointKey([u8; 32]);

impl std::fmt::Debug for CheckpointKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("CheckpointKey(***)")
    }
}

impl TryFrom<String> for CheckpointKey {
    type Error = String;
    fn try_from(s: String) -> Result<Self, String> {
        BASE64
            .decode(s.trim().as_bytes())
            .ok()
            .and_then(|b| b.try_into().ok())
            .map(CheckpointKey)
            .ok_or_else(|| "the checkpoint key must be the base64 of 32 random bytes".to_string())
    }
}

impl CheckpointKey {
    pub(crate) fn bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

impl From<CheckpointKey> for String {
    fn from(k: CheckpointKey) -> String {
        BASE64.encode(&k.0)
    }
}

pub(crate) fn aead(key: &[u8; 32]) -> LessSafeKey {
    LessSafeKey::new(UnboundKey::new(&AES_256_GCM, key).expect("a key of 32 bytes"))
}

/// AES-256-GCM: a random nonce, then the ciphertext and its tag.
fn seal(key: &[u8; 32], aad: &[u8], mut data: Vec<u8>) -> Result<Vec<u8>, String> {
    let mut nonce = [0u8; NONCE_LEN];
    getrandom::fill(&mut nonce).map_err(|_| "no random source")?;
    aead(key)
        .seal_in_place_append_tag(
            Nonce::assume_unique_for_key(nonce),
            Aad::from(aad),
            &mut data,
        )
        .map_err(|_| "a secret file could not be sealed")?;
    let mut out = nonce.to_vec();
    out.append(&mut data);
    Ok(out)
}

fn open(key: &[u8; 32], aad: &[u8], sealed: &[u8]) -> Option<Vec<u8>> {
    let (n, c) = sealed.split_at_checked(NONCE_LEN)?;
    let mut data = c.to_vec();
    let n = Nonce::try_assume_unique_for_key(n).ok()?;
    let len = aead(key)
        .open_in_place(n, Aad::from(aad), &mut data)
        .ok()?
        .len();
    data.truncate(len);
    Some(data)
}

/// Whose pieces a runner connection may store and read: the run's thread,
/// and for sealed ones its owner.
#[derive(Clone, Debug)]
pub struct Scope {
    pub deployment: String,
    pub space: String,
    pub thread: String,
    /// Who the run acts as ([`crate::identity::label`]).
    pub owner: String,
    /// What the run uses; every copy of the scope shares it.
    pub meter: Arc<Meter>,
}

/// What one run uses of the store and of the node.
#[derive(Debug)]
pub struct Meter {
    /// The size of each piece that the run stored and that is still there.
    held: Mutex<(u64, HashMap<String, u64>)>,
    at_once: Semaphore,
    calls: AtomicUsize,
}

impl Default for Meter {
    fn default() -> Meter {
        Meter {
            held: Mutex::default(),
            at_once: Semaphore::new(RUN_AT_ONCE),
            calls: AtomicUsize::new(0),
        }
    }
}

/// One call of the runner, counted until it ends.
struct Call<'a>(&'a Meter);

impl Drop for Call<'_> {
    fn drop(&mut self) {
        self.0.calls.fetch_sub(1, Ordering::Relaxed);
    }
}

impl Meter {
    /// None when the run has too many calls open.
    fn call(&self) -> Option<Call<'_>> {
        let before = self.calls.fetch_add(1, Ordering::Relaxed);
        let call = Call(self);
        (before < RUN_CALLS).then_some(call)
    }

    /// Books a piece before it goes to the store; false when the run holds
    /// too much.
    fn book(&self, r: &str, size: u64) -> bool {
        let mut h = self.held.lock().expect("lock");
        if h.0 + size > RUN_BYTES || h.1.len() >= RUN_PIECES {
            return false;
        }
        h.0 += size;
        h.1.insert(r.to_string(), size);
        true
    }

    /// The piece is not in the store, or not any more.
    fn free(&self, r: &str) {
        let mut h = self.held.lock().expect("lock");
        if let Some(size) = h.1.remove(r) {
            h.0 -= size;
        }
    }
}

/// `p` or `s` (sealed) and 32 hex digits.
fn is_ref(r: &str) -> bool {
    r.len() == 33
        && matches!(r.as_bytes()[0], b'p' | b's')
        && r.bytes()
            .skip(1)
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Whether `key` is the object of a piece that anyone can read who reads the
/// bucket: not sealed for its owner, and not with the key of its space.
pub(crate) fn is_clear(key: &str) -> bool {
    key.rsplit('/')
        .next()
        .is_some_and(|r| is_ref(r) && r.starts_with('p'))
}

/// Where the pieces of a thread are; none for IDs that are no object key.
fn prefix(space: &str, thread: &str) -> Option<String> {
    let ok = |s: &str| {
        !s.is_empty()
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    };
    (ok(space) && ok(thread)).then(|| format!("files/{space}/{thread}/"))
}

impl Scope {
    fn at(&self, r: &str) -> Option<String> {
        if !is_ref(r) {
            return None;
        }
        prefix(&self.space, &self.thread).map(|p| p + r)
    }

    /// What a sealed piece is bound to. JSON keeps the parts apart.
    fn aad(&self, r: &str) -> Vec<u8> {
        json!([self.deployment, self.space, self.thread, self.owner, r])
            .to_string()
            .into_bytes()
    }

    fn log(&self, e: impl std::fmt::Display) -> &'static str {
        eprintln!("step files of {}: {e}", self.thread);
        "store"
    }

    /// Stores a piece: its new ref, or `no_key`, `size` or `store`.
    async fn put(&self, app: &App, sealed: bool, data: &str) -> Result<String, &'static str> {
        let mut data = BASE64
            .decode(data.as_bytes())
            .map_err(|_| self.log("a piece is not base64"))?;
        if data.len() > MAX_PIECE {
            return Err("size");
        }
        let kind = if sealed { 's' } else { 'p' };
        let r = format!("{kind}{}", crate::app::random_hex(16));
        let at = self
            .at(&r)
            .ok_or_else(|| self.log("no place for the thread"))?;
        if sealed {
            let k = app.checkpoint_keys.seal_key().await;
            let k = k.map_err(|e| self.log(e))?.ok_or("no_key")?;
            data = seal(&k, &self.aad(&r), data).map_err(|e| self.log(e))?;
        }
        if !self.meter.book(&r, data.len() as u64) {
            return Err(self.log("the run holds too many saved files"));
        }
        let done = match sealed {
            false => store_plain(app, &self.space, &at, &data).await,
            true => {
                // A move of the store copies its keys: no new one meanwhile.
                let _gate = app.spaces.gate.read().await;
                let put = app.spaces.bucket().put(&at, &data, Cond::IfAbsent).await;
                put.map(|_| ()).map_err(|e| e.to_string())
            }
        };
        if let Err(e) = done {
            self.meter.free(&r);
            return Err(self.log(e));
        }
        Ok(r)
    }

    /// Reads a piece; `missing`, `sealed` (it does not open for this
    /// owner) or `store`.
    async fn get(&self, app: &App, r: &str) -> Result<Vec<u8>, &'static str> {
        let at = self.at(r).ok_or("missing")?;
        if r.starts_with('p') {
            return match read_plain(app, &self.space, &at).await {
                Ok(d) => d.ok_or("missing"),
                Err(e) => Err(self.log(e)),
            };
        }
        let got = app.spaces.bucket().get(&at).await;
        let (data, _) = got.map_err(|e| self.log(e))?.ok_or("missing")?;
        let (keys, err) = app.checkpoint_keys.all().await;
        let aad = self.aad(r);
        match keys.iter().find_map(|k| open(k, &aad, &data)) {
            Some(d) => Ok(d),
            None => Err(err.map_or("sealed", |e| self.log(e))),
        }
    }

    /// Runs one call of the runner in its turn, or refuses it.
    async fn turn<T>(
        &self,
        work: impl Future<Output = Result<T, &'static str>>,
    ) -> Result<T, &'static str> {
        let Some(_call) = self.meter.call() else {
            return Err(self.log("the runner has too many calls open"));
        };
        let _turn = self.meter.at_once.acquire().await.expect("never closed");
        work.await
    }

    /// The answer to `file_put`.
    pub async fn on_put(&self, app: &App, call: String, sealed: bool, data: &str) -> Down {
        let (r#ref, error) = match self.turn(self.put(app, sealed, data)).await {
            Ok(r) => (Some(r), None),
            Err(e) => (None, Some(e.into())),
        };
        Down::FileRef { call, r#ref, error }
    }

    /// The answer to `file_get`.
    pub async fn on_get(&self, app: &App, call: String, r: &str) -> Down {
        let (data, error) = match self.turn(self.get(app, r)).await {
            Ok(d) => (Some(BASE64.encode(&d)), None),
            Err(e) => (None, Some(e.into())),
        };
        Down::FileData { call, data, error }
    }

    /// Reads a manifest.
    async fn manifest(&self, app: &App, refs: &[String]) -> Result<Value, &'static str> {
        let mut text = Vec::new();
        for r in refs {
            text.extend(self.get(app, r).await?);
        }
        serde_json::from_slice(&text).map_err(|_| self.log("the manifest is no JSON"))
    }

    /// The refs that a manifest names, its own pieces included; none when
    /// it cannot be read.
    async fn named(&self, app: &App, manifest: &[String]) -> Option<BTreeSet<String>> {
        let mut json = Vec::new();
        for r in manifest {
            json.extend(self.get(app, r).await.ok()?);
        }
        let mut out = refs_of(&json)?;
        out.extend(manifest.iter().cloned());
        Some(out)
    }
}

/// Stores a piece that is not sealed for its owner: sealed with the key of
/// its space where the store is sealed.
async fn store_plain(app: &App, space: &str, at: &str, data: &[u8]) -> Result<(), String> {
    if let Some(why) = app.spaces.locked() {
        return Err(why.to_string());
    }
    let sealed = match app.spaces.sealer(space) {
        Some(s) => {
            let at = format!("{at}{SEALED}");
            let data = s.seal(&at, data)?;
            Some((at, data))
        }
        None => None,
    };
    let (at, data) = match &sealed {
        Some((at, data)) => (at.as_str(), data.as_slice()),
        None => (at, data),
    };
    // A move of the store copies its keys: no new one meanwhile.
    let _gate = app.spaces.gate.read().await;
    let put = app.spaces.bucket().put(at, data, Cond::IfAbsent).await;
    put.map(|_| ()).map_err(|e| e.to_string())
}

/// Reads a piece that is not sealed for its owner: the object that is
/// sealed with the space's key, or the clear one from before; None if it is
/// not there. The clear one may get its seal between the two reads, so the
/// sealed one is read once more.
async fn read_plain(app: &App, space: &str, at: &str) -> Result<Option<Vec<u8>>, String> {
    let bucket = app.spaces.bucket();
    let sealed = format!("{at}{SEALED}");
    let sealer = app.spaces.sealer(space);
    let mut order = vec![at, &sealed];
    if sealer.is_some() {
        order.insert(0, &sealed);
    }
    for key in order {
        let got = bucket.get(key).await.map_err(|e| e.to_string())?;
        let Some((data, _)) = got else { continue };
        if key == at {
            return Ok(Some(data));
        }
        // Not "missing": the piece is there for a node with the key.
        return match &sealer {
            Some(s) => s.open(key, data).map(Some).map_err(|e| e.to_string()),
            None => Err("a saved file is encrypted, and this node has no key yet".into()),
        };
    }
    Ok(None)
}

/// Where the pieces of the files are that a run saved for people (see
/// [`crate::files`]). They are under the prefix of the thread, so
/// [`forget`] removes them with it, but not right under it, so [`sweep`]
/// leaves them, in an earlier version too.
fn out_prefix(space: &str, thread: &str) -> Option<String> {
    prefix(space, thread).map(|p| p + "out/")
}

/// Stores the bytes of a file that a run saved: the refs of its pieces. If
/// one piece fails, none stays.
pub(crate) async fn save_out(
    app: &App,
    space: &str,
    thread: &str,
    data: &[u8],
) -> Result<Vec<String>, String> {
    let prefix = out_prefix(space, thread).ok_or("no place for the thread")?;
    let mut refs: Vec<String> = Vec::new();
    for piece in data.chunks(MAX_PIECE) {
        let r = format!("p{}", crate::app::random_hex(16));
        if let Err(e) = store_plain(app, space, &format!("{prefix}{r}"), piece).await {
            // The failed one too: its answer may be lost.
            refs.push(r);
            drop_out(app, space, thread, refs).await;
            return Err(e);
        }
        refs.push(r);
    }
    Ok(refs)
}

/// The bytes of a file that a run saved; None if a piece is gone.
pub(crate) async fn read_out(
    app: &App,
    space: &str,
    thread: &str,
    refs: &[String],
) -> Result<Option<Vec<u8>>, String> {
    let prefix = out_prefix(space, thread).ok_or("no place for the thread")?;
    let mut out = Vec::new();
    for r in refs {
        if !is_ref(r) {
            return Ok(None);
        }
        match read_plain(app, space, &format!("{prefix}{r}")).await? {
            Some(d) => out.extend(d),
            None => return Ok(None),
        }
    }
    Ok(Some(out))
}

/// Removes the pieces of a file that a run saved. What fails stays until
/// the thread goes.
pub(crate) async fn drop_out(app: &App, space: &str, thread: &str, refs: Vec<String>) {
    if let Some(prefix) = out_prefix(space, thread) {
        delete(app, &prefix, refs).await;
    }
}

/// The refs in a manifest's text. The runner wrote it, so a ref that no
/// piece can have makes the whole manifest unreadable: nothing is deleted
/// by it.
fn refs_of(json: &[u8]) -> Option<BTreeSet<String>> {
    let m: Value = serde_json::from_slice(json).ok()?;
    let mut blobs: Vec<&Value> = m["files"].as_array()?.iter().collect();
    for r in m["repos"].as_array()? {
        blobs.extend(r["files"].as_array()?);
        blobs.extend([&r["patch"], &r["given"], &r["git"]["pack"]]);
    }
    let mut out = BTreeSet::new();
    for b in blobs {
        for p in b["pieces"].as_array().into_iter().flatten() {
            out.insert(p["ref"].as_str().filter(|r| is_ref(r))?.to_string());
        }
    }
    Some(out)
}

/// The manifest in a `runstate`, if it names one.
pub fn manifest_of(state: &Value) -> Option<Vec<String>> {
    serde_json::from_value(state["files"]["manifest"].clone()).ok()
}

/// The step files of a stage, for a run with this `runstate`.
pub async fn stage(app: &App, state: &Value, helper: bool) -> StageFiles {
    let secrets = match app.checkpoint_keys.seal_key().await {
        Ok(k) => k.is_some(),
        Err(e) => {
            eprintln!("step files: secret files are not saved now: {e}");
            false
        }
    };
    StageFiles {
        manifest: manifest_of(state),
        change: state["files"]["change"].as_bool().unwrap_or(true),
        secrets,
        max_file: MAX_FILE,
        max_total: MAX_TOTAL,
        max_secret: MAX_SECRET,
        max_count: MAX_COUNT,
        max_pack: MAX_PACK,
        helper,
    }
}

/// The `files` that the next run of a thread starts with.
///
/// `finished` are the repositories ([`crate::types::RunRepo::key`]) whose
/// saved change and commits are finished work: their PR is merged or closed.
pub fn carried(state: &Value, finished: &[String]) -> Value {
    match &state["files"] {
        Value::Null => Value::Null,
        f => {
            let mut all: Vec<String> = finished.to_vec();
            all.extend(
                finished_of(state)
                    .into_iter()
                    .filter(|k| !finished.contains(k)),
            );
            json!({"manifest": f["manifest"], "change": f["change"] != json!(false), "finished": all})
        }
    }
}

/// Copies what a helper starts with (see [`crate::helpers`]): the change and
/// the local commits of the repositories in `folders`, from `state`, the
/// `runstate` of its parent. They become pieces of the helper's own thread `to`, because a later
/// step of the parent deletes the ones of `from`.
///
/// The files that git ignores and the secret files stay behind: only the
/// patch and the commits go over, the runner puts no secret file in a patch,
/// and commits that hold one are sealed. None when there is nothing to copy.
pub async fn for_helper(
    app: &App,
    from: &Scope,
    to: &Scope,
    state: &Value,
    folders: &[String],
) -> Result<Option<Value>, &'static str> {
    let Some(manifest) = manifest_of(state).filter(|_| !folders.is_empty()) else {
        return Ok(None);
    };
    let mut m = from.manifest(app, &manifest).await?;
    let mut any = false;
    for repo in m["repos"].as_array_mut().into_iter().flatten() {
        repo["files"] = json!([]);
        if !folders.iter().any(|f| repo["folder"] == **f) {
            repo["patch"] = Value::Null;
            repo["given"] = Value::Null;
            repo["git"] = Value::Null;
            continue;
        }
        let sealed = |b: &Value| {
            let all = b["pieces"].as_array();
            b["sealed"] == json!(true)
                || all.is_some_and(|p| {
                    p.iter()
                        .any(|p| !p["ref"].as_str().unwrap_or_default().starts_with('p'))
                })
        };
        if sealed(&repo["git"]["pack"]) {
            repo["git"] = Value::Null;
            repo["git_lost"] = json!(
                "local commits (one holds a secret file); their other content is there as an uncommitted change"
            );
        }
        if sealed(&repo["patch"]) {
            repo["patch"] = Value::Null;
        }
        any |= !repo["patch"].is_null() || !repo["git"].is_null();
        for blob in ["/patch", "/git/pack"] {
            let pieces = repo
                .pointer_mut(blob)
                .and_then(|b| b["pieces"].as_array_mut());
            for p in pieces.into_iter().flatten() {
                let data = from.get(app, p["ref"].as_str().unwrap_or_default()).await?;
                p["ref"] = json!(to.put(app, false, &BASE64.encode(&data)).await?);
            }
        }
        // Its own change is what it has more than this (see [`from_helper`]).
        repo["given"] = repo["patch"].clone();
    }
    if !any {
        return Ok(None);
    }
    for (k, v) in [
        ("files", json!([])),
        ("clones", json!([])),
        ("skipped", json!([])),
        ("more", json!(0)),
        ("caches", json!([])),
    ] {
        if !m[k].is_null() {
            m[k] = v;
        }
    }
    let mut refs = Vec::new();
    for part in m.to_string().as_bytes().chunks(MAX_PIECE) {
        refs.push(to.put(app, false, &BASE64.encode(part)).await?);
    }
    Ok(Some(json!({"manifest": refs, "change": true})))
}

/// The way back: what the parent needs to take the change of its helper, from
/// `state`, the `runstate` of the helper. The patches become pieces of the
/// parent's thread `to`, where its runner reads them; the next sweep there
/// removes them. `folder_of` gives the folder of a repository in the
/// workspace of the parent.
///
/// None when the helper has no saved files, so it changed nothing. The error
/// is a text for the agent.
pub async fn from_helper(
    app: &App,
    from: &Scope,
    to: &Scope,
    state: &Value,
    folder_of: impl Fn(&Value) -> Option<String>,
) -> Result<Option<Vec<TakeRepo>>, String> {
    let Some(manifest) = manifest_of(state) else {
        return Ok(None);
    };
    let lost = lost_change;
    let m = from.manifest(app, &manifest).await.map_err(lost)?;
    let mut out = Vec::new();
    for (repo, name, start) in own_changes(&m)? {
        let folder = folder_of(repo).ok_or_else(|| format!("you have no repository {name}"))?;
        let mut sides = [Vec::new(), Vec::new()];
        for (side, blob) in sides.iter_mut().zip([&repo["given"], &repo["patch"]]) {
            for p in blob["pieces"].as_array().into_iter().flatten() {
                let r = p["ref"].as_str().unwrap_or_default();
                let data = from.get(app, r).await.map_err(lost)?;
                let new = to.put(app, false, &BASE64.encode(&data)).await;
                side.push(new.map_err(lost)?);
            }
        }
        let [before, after] = sides;
        out.push(TakeRepo {
            folder,
            start: start.into(),
            before,
            after,
            branch: None,
        });
    }
    Ok(Some(out))
}

fn lost_change(e: &str) -> String {
    format!("the change of the helper could not be read: {e}")
}

/// The repositories in the manifest of a helper where it changed something
/// itself, each with its name and its start commit. The error is a text for
/// the agent.
fn own_changes(m: &Value) -> Result<Vec<(&Value, &str, &str)>, String> {
    let mut out = Vec::new();
    for repo in m["repos"].as_array().into_iter().flatten() {
        let name = repo["name"].as_str().unwrap_or_default();
        let Some(start) = repo["start"]
            .as_str()
            .filter(|_| repo.get("given").is_some())
        else {
            if repo["start"].is_null() && repo["patch"].is_null() {
                continue;
            }
            // Its patch has the change of the parent in it too. With no way to
            // tell them apart, a take could undo work of the parent.
            return Err(format!(
                "it is not known what the helper itself changed in {name}, so its change cannot be taken: \
                 ask it for a report of what to change, and make the changes yourself"
            ));
        };
        if repo["given"] != repo["patch"] {
            out.push((repo, name, start));
        }
    }
    Ok(out)
}

/// The change of a helper that started with a clean clone of one repository:
/// the start commit and the patch on it. None when it changed nothing. The
/// error is a text for the agent.
pub async fn own_patch(
    app: &App,
    from: &Scope,
    state: &Value,
    most: u64,
) -> Result<Option<(String, Vec<u8>)>, String> {
    let Some(manifest) = manifest_of(state) else {
        return Ok(None);
    };
    let m = from.manifest(app, &manifest).await.map_err(lost_change)?;
    let Some((repo, _, start)) = own_changes(&m)?.into_iter().next() else {
        return Ok(None);
    };
    let mut patch = Vec::new();
    for p in repo["patch"]["pieces"].as_array().into_iter().flatten() {
        let r = p["ref"].as_str().unwrap_or_default();
        patch.extend(from.get(app, r).await.map_err(lost_change)?);
        if patch.len() as u64 > most {
            return Err(format!(
                "the change of the helper is larger than {} MB, so it cannot come as a patch: \
                 ask it for a report of what to change",
                most >> 20
            ));
        }
    }
    Ok((!patch.is_empty()).then(|| (start.into(), patch)))
}

/// The repositories whose saved change is finished work (see [`carried`]).
pub fn finished_of(state: &Value) -> Vec<String> {
    state["files"]["finished"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|k| k.as_str().map(String::from))
        .collect()
}

/// Whether the saved change of the repository `key` belongs to the run's
/// branch. In the state of an older version one answer is for all.
pub fn change_of(state: &Value, key: &str) -> bool {
    state["files"]["change"] != json!(false) && !finished_of(state).iter().any(|k| k == key)
}

async fn delete(app: &App, prefix: &str, refs: impl IntoIterator<Item = String>) {
    let bucket = app.spaces.bucket();
    let bucket = &bucket;
    let sealing = app.spaces.sealing_on();
    futures_util::stream::iter(refs.into_iter().filter(|r| is_ref(r)))
        .for_each_concurrent(DELETES, |r| async move {
            // The clear object first: see `store_key::seal_piece`.
            let clear = format!("{prefix}{r}");
            let sealed = (sealing && is_clear(&clear)).then(|| format!("{clear}{SEALED}"));
            for key in std::iter::once(clear).chain(sealed) {
                // What stays goes with the next sweep.
                if let Err(e) = bucket.delete(&key).await {
                    eprintln!("step files: delete a piece: {e}");
                }
            }
        })
        .await;
}

/// Removes the pieces of a run's thread that no manifest names any more:
/// after each commit, what the last manifest had and the new one does not.
/// A ref names one content for good and the runner never names a dropped
/// one again, so a late delete harms nothing.
pub struct Keeper(mpsc::UnboundedSender<Vec<String>>);

impl Keeper {
    /// `state` is the run's `runstate` at the start.
    pub fn start(app: Arc<App>, scope: Scope, state: &Value) -> Keeper {
        let (tx, mut rx) = mpsc::unbounded_channel::<Vec<String>>();
        let mut last = manifest_of(state).unwrap_or_default();
        tokio::spawn(async move {
            let Some(prefix) = prefix(&scope.space, &scope.thread) else {
                return;
            };
            let mut had: Option<BTreeSet<String>> = None;
            while let Some(mut next) = rx.recv().await {
                // Only the newest one counts.
                while let Ok(n) = rx.try_recv() {
                    next = n;
                }
                if next == last {
                    continue;
                }
                if had.is_none() && !last.is_empty() {
                    had = scope.named(&app, &last).await;
                }
                // Not to be read now: the older one stays the measure.
                let Some(now) = scope.named(&app, &next).await else {
                    continue;
                };
                if let Some(h) = &had {
                    delete(&app, &prefix, h.difference(&now).cloned()).await;
                    h.difference(&now).for_each(|r| scope.meter.free(r));
                }
                had = Some(now);
                last = next;
            }
        });
        Keeper(tx)
    }

    /// A commit that names this manifest is durable.
    pub fn committed(&self, manifest: Vec<String>) {
        let _ = self.0.send(manifest);
    }
}

/// Before a run makes its sandbox: removes the pieces of its thread that
/// the newest manifest does not name (of an upload that no commit named).
/// Only while the run is the thread's newest and this node holds it: read
/// after the listing, so nothing that another owner stored is in the list.
pub async fn sweep(app: &App, scope: &Scope, run: &str, epoch: u64, state: &Value) {
    let Some(prefix) = prefix(&scope.space, &scope.thread) else {
        return;
    };
    let keys = match app.spaces.bucket().list(&prefix).await {
        Ok(k) if k.is_empty() => return,
        Ok(k) => k,
        Err(e) => {
            scope.log(e);
            return;
        }
    };
    let thread = app.spaces.get::<Thread>(&scope.space, &scope.thread).await;
    let held = app.spaces.get::<Run>(&scope.space, run).await;
    if !matches!(thread, Ok(Some(t)) if t.run.as_deref() == Some(run))
        || !matches!(held, Ok(Some(r)) if r.lease_epoch == epoch)
    {
        return;
    }
    let keep = match manifest_of(state) {
        None => BTreeSet::new(),
        Some(m) => match scope.named(app, &m).await {
            Some(k) => k,
            None => return,
        },
    };
    let old: Vec<String> = keys
        .iter()
        .filter_map(|k| k.strip_prefix(&prefix))
        .map(|r| r.strip_suffix(SEALED).unwrap_or(r))
        .filter(|r| !keep.contains(*r))
        .map(str::to_string)
        .collect();
    delete(app, &prefix, old).await;
}

/// Removes every piece of a thread, when the thread is deleted. A store
/// credential with no right to delete does not hold the thread: its pieces
/// stay in the bucket, and the log says so.
pub async fn forget(app: &App, space: &str, thread: &str) -> Res<()> {
    let Some(prefix) = prefix(space, thread) else {
        return Ok(());
    };
    let bucket = app.spaces.bucket();
    let failed = |e: StoreError| SpaceError::Unavailable(format!("the thread's files: {e}"));
    for k in bucket.list(&prefix).await.map_err(failed)? {
        match bucket.delete(&k).await {
            Err(StoreError::Io(e)) if e.kind() == ErrorKind::PermissionDenied => {
                eprintln!("step files: the files of a deleted thread stay in the store: {e}");
                return Ok(());
            }
            r => r.map_err(failed)?,
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scope() -> Scope {
        Scope {
            deployment: "dep-1".into(),
            space: "s1".into(),
            thread: "t1".into(),
            owner: "person:p1".into(),
            meter: Arc::default(),
        }
    }

    #[test]
    fn a_run_holds_only_so_many_bytes_and_pieces() {
        let m = Meter::default();
        assert!(m.book("a", RUN_BYTES - 1) && m.book("b", 1));
        assert!(!m.book("c", 1));
        // A piece that went makes room; one that the run did not store
        // counts for nothing.
        m.free("b");
        m.free("b");
        m.free("other");
        assert!(m.book("c", 1) && !m.book("d", 1));

        let m = Meter::default();
        assert!((0..RUN_PIECES).all(|i| m.book(&i.to_string(), 1)));
        assert!(!m.book("one more", 1));
        m.free("7");
        assert!(m.book("one more", 1));
    }

    #[tokio::test]
    async fn the_calls_of_a_run_take_turns_and_too_many_are_refused() {
        let s = scope();
        let (tx, rx) = tokio::sync::watch::channel(false);
        let (now, most) = (AtomicUsize::new(0), AtomicUsize::new(0));
        let call = || {
            let mut rx = rx.clone();
            let (now, most) = (&now, &most);
            s.turn(async move {
                most.fetch_max(now.fetch_add(1, Ordering::Relaxed) + 1, Ordering::Relaxed);
                rx.wait_for(|open| *open).await.unwrap();
                now.fetch_sub(1, Ordering::Relaxed);
                Ok(())
            })
        };
        // The first poll of all of them comes before the gate opens.
        let all = futures_util::future::join_all((0..RUN_CALLS + 3).map(|_| call()));
        let (done, _) = tokio::join!(all, async { tx.send(true).unwrap() });
        assert_eq!(done.iter().filter(|r| r.is_ok()).count(), RUN_CALLS);
        assert_eq!(done.iter().filter(|r| **r == Err("store")).count(), 3);
        assert_eq!(most.into_inner(), RUN_AT_ONCE);
        assert_eq!(s.turn(async { Ok(1) }).await, Ok(1));
    }

    #[test]
    fn a_sealed_piece_opens_only_for_its_thread_owner_and_ref() {
        let key = [7u8; 32];
        let r = format!("s{}", "0a".repeat(16));
        let s = scope();
        let sealed = seal(&key, &s.aad(&r), b"TOKEN=x".to_vec()).unwrap();
        assert!(!sealed.windows(5).any(|w| w == b"TOKEN"));
        let plain = open(&key, &s.aad(&r), &sealed);
        assert_eq!(plain.as_deref(), Some(&b"TOKEN=x"[..]));
        // The same bytes seal to other bytes: no equality shows.
        let again = seal(&key, &s.aad(&r), b"TOKEN=x".to_vec()).unwrap();
        assert_ne!(again, sealed);
        let change: [fn(&mut Scope); 4] = [
            |s| s.deployment = "dep-2".into(),
            |s| s.space = "s2".into(),
            |s| s.thread = "t2".into(),
            |s| s.owner = "agent:p1".into(),
        ];
        for c in change {
            let mut other = scope();
            c(&mut other);
            assert_eq!(open(&key, &other.aad(&r), &sealed), None, "{other:?}");
        }
        assert_eq!(open(&key, &s.aad("s0"), &sealed), None);
        assert_eq!(open(&[8u8; 32], &s.aad(&r), &sealed), None);
        assert_eq!(open(&key, &s.aad(&r), &sealed[..5]), None);
    }

    #[test]
    fn a_ref_and_an_id_cannot_leave_the_thread() {
        let s = scope();
        let r = format!("p{}", "ab".repeat(16));
        assert_eq!(s.at(&r), Some(format!("files/s1/t1/{r}")));
        let other_kind = format!("x{}", &r[1..]);
        for bad in [
            "",
            "p",
            "../t2/x",
            "p/../../../spaces/x",
            &r[1..],
            &other_kind,
        ] {
            assert_eq!(s.at(bad), None, "{bad}");
        }
        for bad in ["", "..", "a/b"] {
            assert_eq!(prefix("s1", bad), None);
            assert_eq!(prefix(bad, "t1"), None);
        }
    }

    #[test]
    fn a_checkpoint_key_is_32_bytes_and_never_shows() {
        let text = BASE64.encode(&[9u8; 32]);
        let k = CheckpointKey::try_from(text.clone()).unwrap();
        assert_eq!(format!("{k:?}"), "CheckpointKey(***)");
        assert_eq!(String::from(k), text);
        assert!(CheckpointKey::try_from(BASE64.encode(&[9u8; 16])).is_err());
        assert!(CheckpointKey::try_from("no key".to_string()).is_err());
    }

    #[test]
    fn the_next_run_takes_the_change_only_on_the_same_branch() {
        let st = json!({"session": "x", "files": {"manifest": ["p1"], "change": true}});
        let next = |st: &Value, f: &[&str]| {
            let f: Vec<String> = f.iter().map(|k| k.to_string()).collect();
            json!({"files": carried(st, &f)})
        };
        let on = next(&st, &[]);
        assert!(change_of(&on, "h:o/a") && change_of(&on, "h:o/b"));
        let one = next(&st, &["h:o/a"]);
        assert!(!change_of(&one, "h:o/a") && change_of(&one, "h:o/b"));
        // A run that did nothing on the new branch keeps it so.
        assert!(!change_of(&next(&one, &[]), "h:o/a"));
        // An older version has one answer for all.
        let old = json!({"files": {"manifest": ["p1"], "change": false}});
        assert!(!change_of(&next(&old, &[]), "h:o/a"));
        assert_eq!(carried(&json!({"session": "x"}), &[]), Value::Null);
    }

    #[test]
    fn the_refs_of_a_manifest_are_those_of_files_patch_and_pack() {
        let id = |k: &str, n: u8| format!("{k}{n:032x}");
        let m = json!({
            "files": [
                {"path": "a", "pieces": [{"ref": id("p", 1)}, {"ref": id("p", 2)}]},
                {"path": "l", "link": "a"},
            ],
            "repos": [
                {
                    "files": [{"path": ".env", "sealed": true, "pieces": [{"ref": id("s", 5)}]}],
                    "patch": {"pieces": [{"ref": id("p", 3)}]},
                    "git": {"pack": {"sealed": true, "pieces": [{"ref": id("s", 4)}]}},
                },
                {"files": [], "patch": {"pieces": [{"ref": id("p", 6)}]}, "git": null},
            ],
        });
        let refs = refs_of(m.to_string().as_bytes()).unwrap();
        assert_eq!(
            refs.into_iter().collect::<Vec<_>>(),
            [
                id("p", 1),
                id("p", 2),
                id("p", 3),
                id("p", 6),
                id("s", 4),
                id("s", 5)
            ]
        );
        // A ref that is no piece of the thread: the manifest counts for
        // nothing, so nothing is deleted by it.
        for bad in ["../../../spaces/x/store/manifest", "p1", "", "p/.."] {
            let mut b = m.clone();
            b["files"][0]["pieces"][1]["ref"] = json!(bad);
            assert_eq!(refs_of(b.to_string().as_bytes()), None, "{bad}");
        }
        let none = json!({"files": [], "repos": []});
        assert!(refs_of(none.to_string().as_bytes()).unwrap().is_empty());
        // Not a manifest: nothing may be deleted by it.
        assert_eq!(refs_of(b"{}"), None);
        assert_eq!(refs_of(br#"{"files": []}"#), None);
    }
}
