//! The store of one space: a SQLite file that only the leader writes, with a
//! command log and snapshots shipped to the bucket.
//!
//! - A write is a typed command of a [`Machine`]. The leader applies it in one
//!   transaction and gives it the next sequence number. The command must be
//!   deterministic: put IDs and times into the command before the write.
//! - [`SpaceStore::ship`] uploads the new commands as one segment, then writes
//!   the manifest through the fence. Call it about once a second.
//! - [`SpaceStore::snapshot`] uploads the whole file and starts a new segment
//!   list.
//! - [`SpaceStore::open`] claims the manifest with the leader's epoch, then
//!   restores: the snapshot, then each listed segment in order. A segment that
//!   a fenced leader wrote is not listed, so it is ignored.
//! - With a [`Sealer`], everything that the store writes is sealed (see
//!   [`seal`]). A clear store opens too: [`SpaceStore::wants_seal`] says that
//!   a snapshot must replace its clear objects.
//!
//! See `docs/v1-progress.md`, "Store format".

use std::fs;
use std::marker::PhantomData;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use ether_lease::{Cond, Fence, FenceError, ObjectStore, StoreError as ObjError};
use futures_util::{StreamExt, stream};
use rusqlite::{Connection, OptionalExtension, Transaction};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub mod seal;
pub use seal::{OpenError, Sealer};
use seal::{SEALED, Seal};

/// The data model of a space: its tables and its commands.
pub trait Machine {
    type Cmd: Serialize + DeserializeOwned + Clone;
    /// The answer to a command. A write with a request ID keeps it, so a
    /// second try of the same request gets the same answer.
    type Out: Serialize + DeserializeOwned;

    /// Makes the tables. It runs on an empty database.
    fn init(conn: &Connection) -> rusqlite::Result<()>;

    /// Brings a database to the current schema. It runs at each open, after
    /// the snapshot (or `init`) and before the log replays, so it must be
    /// safe to run again. It must give the same result on every node: it
    /// changes only derived data (an index), never what commands wrote.
    fn migrate(_conn: &Connection) -> rusqlite::Result<()> {
        Ok(())
    }

    /// Applies one command. It must not read a clock or a random source.
    /// An error rolls the transaction back, and the command is not logged.
    fn apply(tx: &Transaction<'_>, cmd: &Self::Cmd) -> Result<Self::Out, String>;
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("this node is no longer the leader of the space (epoch {mine}, now {current})")]
    Fenced { mine: u64, current: u64 },
    #[error("the command was refused: {0}")]
    Refused(String),
    /// The store in the bucket is sealed and this node cannot open it. The
    /// open changed nothing.
    #[error("the store is encrypted: {0}")]
    Locked(String),
    #[error("sqlite: {0}")]
    Sql(#[from] rusqlite::Error),
    #[error("bucket: {0}")]
    Bucket(String),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("bad data: {0}")]
    Decode(#[from] serde_json::Error),
}

impl From<FenceError> for Error {
    fn from(e: FenceError) -> Self {
        match e {
            FenceError::Fenced { mine, current } => Error::Fenced { mine, current },
            other => Error::Bucket(other.to_string()),
        }
    }
}

impl From<ObjError> for Error {
    fn from(e: ObjError) -> Self {
        Error::Bucket(e.to_string())
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Manifest {
    /// The last sequence number in the bucket.
    last_seq: u64,
    snapshot: Option<Snap>,
    /// The segments after the snapshot, in order.
    segments: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Snap {
    key: String,
    seq: u64,
}

#[derive(Serialize, Deserialize)]
struct Entry {
    seq: u64,
    cmd: serde_json::Value,
    /// The request ID of a write that may be sent twice (see
    /// [`SpaceStore::write_once`]). A node of an earlier version ignores it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    req: Option<String>,
}

/// What an open restored from the bucket (for the log).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Restored {
    /// The size of the snapshot, if there was one.
    pub snapshot_bytes: Option<usize>,
    /// The segments replayed after the snapshot.
    pub segments: usize,
    /// The commands in those segments.
    pub commands: u64,
}

/// What a ship or a snapshot did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shipped {
    pub commands: usize,
    pub last_seq: u64,
}

/// A snapshot that is not in the bucket yet: see [`SpaceStore::draft`].
pub struct Draft<S> {
    bucket: S,
    seal: Seal,
    key: String,
    data: Vec<u8>,
    made: Made,
}

/// A snapshot in the bucket that no manifest names yet: see
/// [`SpaceStore::adopt`].
pub struct Made {
    snap: Snap,
    /// The snapshot of the manifest at the draft.
    base: Option<Snap>,
    /// How many segments of the manifest at the draft are in this snapshot.
    segments: usize,
}

impl<S: ObjectStore> Draft<S> {
    /// Puts the snapshot in the bucket. Nothing uses it before
    /// [`SpaceStore::adopt`].
    pub async fn upload(self) -> Result<Made, Error> {
        let mut made = self.made;
        made.snap.key = put_new(&self.bucket, &self.seal, self.key, self.data).await?;
        Ok(made)
    }
}

pub struct SpaceStore<M: Machine, S: ObjectStore + Clone> {
    conn: Connection,
    path: PathBuf,
    bucket: S,
    prefix: String,
    fence: Fence<S>,
    seal: Seal,
    manifest: Manifest,
    /// The manifest in the bucket is clear.
    clear: bool,
    seq: u64,
    pending: Vec<Entry>,
    fenced: Option<(u64, u64)>,
    req_keep: u64,
    restored: Restored,
    _m: PhantomData<M>,
}

const META: &str =
    "CREATE TABLE IF NOT EXISTS _ether_meta (k TEXT PRIMARY KEY, v INTEGER NOT NULL)";

/// The request IDs of the last writes, with their sequence numbers and
/// answers. The log carries the IDs, so a new leader has the same table.
const REQS: &str = "CREATE TABLE IF NOT EXISTS _ether_req (id TEXT PRIMARY KEY, seq INTEGER NOT NULL, out TEXT NOT NULL);
CREATE INDEX IF NOT EXISTS _ether_req_seq ON _ether_req (seq);";

/// How many writes a request ID is kept for. A request is sent again only
/// while it waits (a lease change, a lost answer): seconds, not thousands of
/// writes.
pub const REQ_KEEP: u64 = 10_000;

/// How many segments an open fetches from the bucket at a time.
const FETCH_AHEAD: usize = 16;

impl<M: Machine, S: ObjectStore + Clone> SpaceStore<M, S> {
    /// Takes the space for `epoch` and restores it into `path` from the
    /// bucket. A file at `path` is replaced.
    pub async fn open(bucket: S, space: &str, epoch: u64, path: &Path) -> Result<Self, Error> {
        Self::open_keeping(bucket, space, epoch, path, REQ_KEEP, None).await
    }

    /// [`SpaceStore::open`] with the sealer of the space.
    pub async fn open_sealed(
        bucket: S,
        space: &str,
        epoch: u64,
        path: &Path,
        seal: Option<Arc<dyn Sealer>>,
    ) -> Result<Self, Error> {
        Self::open_keeping(bucket, space, epoch, path, REQ_KEEP, seal).await
    }

    /// [`SpaceStore::open`], keeping the request IDs of the last `req_keep`
    /// writes in place of [`REQ_KEEP`]. Every node of a space must use the
    /// same number; tests use a small one.
    pub async fn open_keeping(
        bucket: S,
        space: &str,
        epoch: u64,
        path: &Path,
        req_keep: u64,
        seal: Option<Arc<dyn Sealer>>,
    ) -> Result<Self, Error> {
        let prefix = format!("spaces/{space}/store");
        let at = manifest_key(&prefix);
        // Read before the claim: a node that cannot open the store does not
        // take it from one that can.
        let (fence, (manifest, clear)) = Fence::claim_with(bucket.clone(), &at, epoch, |raw| {
            seal::read_manifest(&seal, &at, raw)
        })
        .await?;
        for p in [path.to_path_buf(), wal(path, "-wal"), wal(path, "-shm")] {
            match fs::remove_file(&p) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
                _ => {}
            }
        }
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        let mut restored = Restored::default();
        if let Some(snap) = &manifest.snapshot {
            let (data, _) = bucket
                .get(&snap.key)
                .await?
                .ok_or_else(|| Error::Bucket(format!("missing snapshot {}", snap.key)))?;
            let data = opened(&seal, &snap.key, data)?;
            restored.snapshot_bytes = Some(data.len());
            fs::write(path, data)?;
        }
        let mut conn = Connection::open(path)?;
        // The file is a working copy: a write is durable once it is in the
        // bucket, and every open replaces the file with a restore from the
        // bucket. So SQLite does not sync it to the disk. A sync per commit
        // made an open of an empty space a dozen syncs, and each write one
        // more; on a disk with slow syncs (the Windows CI runner) they
        // queued the syncs of the bucket and the referee for seconds, past
        // the 10 s that a write waits for its ship. Set before the journal
        // mode, so the switch to WAL does not sync either.
        //
        // OFF can corrupt the file on an OS crash or a power loss (not on a
        // crash of the process). That is safe only because every open
        // deletes the file and its -wal and -shm files and restores from
        // the bucket, and nothing reads the file without that restore. A
        // change that reuses the local file across opens (a "fast start"
        // that skips the restore) must switch to NORMAL (or FULL) in the
        // same change.
        conn.pragma_update(None, "synchronous", "OFF")?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.execute(META, [])?;
        conn.execute_batch(REQS)?;
        let fresh = manifest.snapshot.is_none();
        if fresh {
            M::init(&conn)?;
        }
        M::migrate(&conn)?;
        let mut seq = read_seq(&conn)?;
        // The segments come in parallel (at most FETCH_AHEAD at a time) and
        // are replayed in order: a new leader waits for one round trip to
        // the bucket for each FETCH_AHEAD segments, not for each segment.
        let from = bucket.clone();
        let mut fetches = stream::iter(manifest.segments.clone().into_iter().map(move |key| {
            let bucket = from.clone();
            async move {
                let got = bucket.get(&key).await?;
                Ok::<_, Error>((key, got))
            }
        }))
        .buffered(FETCH_AHEAD);
        while let Some(fetched) = fetches.next().await {
            let (key, got) = fetched?;
            let (data, _) = got.ok_or_else(|| Error::Bucket(format!("missing segment {key}")))?;
            let data = opened(&seal, &key, data)?;
            let entries: Vec<Entry> = serde_json::from_slice(&data)?;
            restored.segments += 1;
            restored.commands += entries.len() as u64;
            for e in entries {
                if e.seq != seq + 1 {
                    return Err(Error::Bucket(format!(
                        "segment {key}: seq {} after {seq}",
                        e.seq
                    )));
                }
                let cmd: M::Cmd = serde_json::from_value(e.cmd)?;
                let tx = conn.transaction()?;
                let out = M::apply(&tx, &cmd).map_err(|why| {
                    Error::Bucket(format!("replay of seq {} failed: {why}", e.seq))
                })?;
                write_seq(&tx, e.seq)?;
                if let Some(req) = &e.req {
                    record_req(&tx, req, e.seq, &out, req_keep)?;
                }
                tx.commit()?;
                seq = e.seq;
            }
        }
        if seq != manifest.last_seq {
            return Err(Error::Bucket(format!(
                "restored to seq {seq}, but the manifest says {}",
                manifest.last_seq
            )));
        }
        Ok(SpaceStore {
            conn,
            path: path.to_path_buf(),
            bucket,
            prefix,
            fence,
            seal,
            manifest,
            clear,
            seq,
            pending: Vec::new(),
            fenced: None,
            req_keep,
            restored,
            _m: PhantomData,
        })
    }

    /// What the open restored from the bucket.
    pub fn restored(&self) -> &Restored {
        &self.restored
    }

    /// Seals from now on. What is in the bucket already stays as it is until
    /// the next snapshot (see [`SpaceStore::wants_seal`]).
    pub fn seal_with(&mut self, seal: Arc<dyn Sealer>) {
        self.seal = Some(seal);
    }

    /// Whether the store writes sealed objects.
    pub fn seals(&self) -> bool {
        self.seal.is_some()
    }

    /// The store seals, and the bucket still needs a clear object of it: a
    /// [`SpaceStore::snapshot`] ends that.
    pub fn wants_seal(&self) -> bool {
        let m = &self.manifest;
        let named = m.snapshot.iter().map(|s| &s.key).chain(&m.segments);
        self.seals() && (self.clear || named.into_iter().any(|k| !k.ends_with(SEALED)))
    }

    /// The clear snapshots and segments of a space in the bucket that may be
    /// deleted: once the manifest is sealed and names only sealed objects,
    /// nothing needs them, also after a change of the leader. An error if
    /// it does not, or if an object that it names does not open.
    pub async fn clear_objects(
        bucket: &S,
        space: &str,
        seal: Arc<dyn Sealer>,
    ) -> Result<Vec<String>, Error> {
        let prefix = format!("spaces/{space}/store");
        let at = manifest_key(&prefix);
        let mut keys = bucket.list(&format!("{prefix}/")).await?;
        keys.retain(|k| *k != at && !k.ends_with(SEALED));
        if keys.is_empty() {
            return Ok(keys);
        }
        let seal = Some(seal);
        let raw = Fence::read(bucket, &at).await?;
        let (m, clear) = seal::read_manifest(&seal, &at, &raw)?;
        if clear || raw.is_empty() {
            return Err(Error::Bucket(format!("{at} is not sealed")));
        }
        for key in m.snapshot.iter().map(|s| &s.key).chain(&m.segments) {
            let got = bucket.get(key).await?;
            let (data, _) = got.ok_or_else(|| Error::Bucket(format!("missing {key}")))?;
            seal::open(&seal, key, data)?;
        }
        Ok(keys)
    }

    pub fn epoch(&self) -> u64 {
        self.fence.epoch()
    }

    /// The last applied sequence number (shipped or not).
    pub fn seq(&self) -> u64 {
        self.seq
    }

    /// The last sequence number in the bucket.
    pub fn shipped_seq(&self) -> u64 {
        self.manifest.last_seq
    }

    /// The segments in the bucket after the last snapshot: what a new
    /// leader fetches and replays when it opens the space.
    pub fn segments(&self) -> usize {
        self.manifest.segments.len()
    }

    /// Whether the fence refused a ship: another node leads the space now.
    pub fn fenced(&self) -> bool {
        self.fenced.is_some()
    }

    /// Applies one command at once. The bucket gets it at the next ship.
    pub fn write(&mut self, cmd: M::Cmd) -> Result<M::Out, Error> {
        self.apply(None, cmd).map(|(out, _)| out)
    }

    /// Applies one command once per request ID `req`, and returns its answer
    /// and its sequence number. A request ID that this store (or the leader
    /// before it) applied in the last [`REQ_KEEP`] writes is not applied
    /// again: the answer is the one of the first time, with its sequence
    /// number, so the caller can wait until that write is in the bucket.
    pub fn write_once(&mut self, req: &str, cmd: M::Cmd) -> Result<(M::Out, u64), Error> {
        if let Some((mine, current)) = self.fenced {
            return Err(Error::Fenced { mine, current });
        }
        let seen: Option<(i64, String)> = self
            .conn
            .query_row(
                "SELECT seq, out FROM _ether_req WHERE id = ?1",
                [req],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        if let Some((seq, out)) = seen {
            return Ok((serde_json::from_str(&out)?, seq as u64));
        }
        self.apply(Some(req), cmd)
    }

    fn apply(&mut self, req: Option<&str>, cmd: M::Cmd) -> Result<(M::Out, u64), Error> {
        if let Some((mine, current)) = self.fenced {
            return Err(Error::Fenced { mine, current });
        }
        let next = self.seq + 1;
        let tx = self.conn.transaction()?;
        let out = M::apply(&tx, &cmd).map_err(Error::Refused)?;
        write_seq(&tx, next)?;
        if let Some(req) = req {
            record_req(&tx, req, next, &out, self.req_keep)?;
        }
        tx.commit()?;
        self.seq = next;
        self.pending.push(Entry {
            seq: next,
            cmd: serde_json::to_value(&cmd)?,
            req: req.map(str::to_string),
        });
        Ok((out, next))
    }

    /// Runs a read on the current data.
    pub fn read<T>(&self, f: impl FnOnce(&Connection) -> rusqlite::Result<T>) -> Result<T, Error> {
        Ok(f(&self.conn)?)
    }

    /// Ships the new commands: one segment, then the manifest through the
    /// fence. After a fence error the store refuses all writes.
    pub async fn ship(&mut self) -> Result<Shipped, Error> {
        if let Some((mine, current)) = self.fenced {
            return Err(Error::Fenced { mine, current });
        }
        if self.pending.is_empty() {
            return Ok(Shipped {
                commands: 0,
                last_seq: self.manifest.last_seq,
            });
        }
        let first = self.pending[0].seq;
        let key = format!(
            "{}/log/{:010}-{first:020}-{:020}",
            self.prefix,
            self.epoch(),
            self.seq
        );
        let data = serde_json::to_vec(&self.pending)?;
        let key = put_new(&self.bucket, &self.seal, key, data).await?;
        let mut next = self.manifest.clone();
        next.segments.push(key);
        next.last_seq = self.seq;
        self.write_manifest(next).await?;
        let commands = std::mem::take(&mut self.pending).len();
        Ok(Shipped {
            commands,
            last_seq: self.seq,
        })
    }

    /// Ships, then uploads the whole file and starts a new segment list.
    /// A snapshot of a state that already has one changes nothing, so a
    /// second call with no write between (a move right after the periodic
    /// snapshot) succeeds. The first snapshot of a store that seals replaces
    /// the clear one.
    pub async fn snapshot(&mut self) -> Result<Shipped, Error> {
        let shipped = self.ship().await?;
        if let Some(draft) = self.draft()? {
            let made = draft.upload().await?;
            self.adopt(made).await?;
        }
        Ok(shipped)
    }

    /// A snapshot of what is shipped, not in the bucket yet; none when the
    /// bucket has it, or while a write waits for its ship. With
    /// [`Draft::upload`] and [`SpaceStore::adopt`] it is a
    /// [`SpaceStore::snapshot`] that does not need the store during the
    /// upload: writes and ships go on.
    pub fn draft(&mut self) -> Result<Option<Draft<S>>, Error> {
        let m = &self.manifest;
        let has = m.segments.is_empty() && m.snapshot.as_ref().is_some_and(|s| s.seq == self.seq);
        if !self.pending.is_empty() || (has && !self.wants_seal()) {
            return Ok(None);
        }
        let tmp = self.path.with_extension("snapshot");
        let _ = fs::remove_file(&tmp);
        self.conn
            .execute("VACUUM INTO ?1", [tmp.to_string_lossy()])?;
        let data = fs::read(&tmp)?;
        fs::remove_file(&tmp)?;
        Ok(Some(Draft {
            bucket: self.bucket.clone(),
            seal: self.seal.clone(),
            key: format!(
                "{}/snap/{:010}-{:020}.db",
                self.prefix,
                self.epoch(),
                self.seq
            ),
            data,
            made: Made {
                snap: Snap {
                    key: String::new(),
                    seq: self.seq,
                },
                base: self.manifest.snapshot.clone(),
                segments: self.manifest.segments.len(),
            },
        }))
    }

    /// Makes an uploaded snapshot the one of the manifest. The segments that
    /// shipped after its draft stay. False, and nothing changes, when it is
    /// out of date: another snapshot came first, or the store seals now and
    /// this snapshot is clear.
    pub async fn adopt(&mut self, made: Made) -> Result<bool, Error> {
        if let Some((mine, current)) = self.fenced {
            return Err(Error::Fenced { mine, current });
        }
        if made.base != self.manifest.snapshot || (self.seals() && !made.snap.key.ends_with(SEALED))
        {
            return Ok(false);
        }
        let next = Manifest {
            last_seq: self.manifest.last_seq,
            snapshot: Some(made.snap),
            // With the same base, the list only grew since the draft.
            segments: self.manifest.segments[made.segments..].to_vec(),
        };
        self.write_manifest(next).await?;
        Ok(true)
    }

    async fn write_manifest(&mut self, next: Manifest) -> Result<(), Error> {
        let raw = seal::write_manifest(&self.seal, &manifest_key(&self.prefix), &next)?;
        match self.fence.write(&raw).await {
            Ok(()) => {
                self.clear = !self.seals();
                self.manifest = next;
                Ok(())
            }
            Err(e) => {
                let e = Error::from(e);
                if let Error::Fenced { mine, current } = e {
                    self.fenced = Some((mine, current));
                }
                Err(e)
            }
        }
    }
}

/// Puts a new object, and returns the key it has. A key that is there
/// already with the same data (an earlier try whose answer was lost) is
/// used as it is. With other data it is left over from before an older
/// copy of the store was put back into this bucket: the epochs and the
/// sequence numbers went back, so they name the same keys again. The
/// manifest must never name that object, so the new one gets a key with
/// the hash of its data.
async fn put_new<S: ObjectStore>(
    bucket: &S,
    seal: &Seal,
    key: String,
    data: Vec<u8>,
) -> Result<String, Error> {
    let end = if seal.is_some() { SEALED } else { "" };
    let at = format!("{key}{end}");
    let Err(e) = put_same(bucket, seal, &at, &data).await? else {
        return Ok(at);
    };
    if bucket.get(&at).await?.is_none() {
        return Err(e.into());
    }
    // A hash of the content in a readable name would tell who has the same
    // content: a sealed object gets the hash of its sealed form, which is
    // another one each time.
    let hash = match seal {
        Some(s) => Sha256::digest(s.seal(&at, &data).map_err(Error::Bucket)?),
        None => Sha256::digest(&data),
    };
    let hash: String = hash[..8].iter().map(|b| format!("{b:02x}")).collect();
    let own = format!("{key}-{hash}{end}");
    put_same(bucket, seal, &own, &data).await??;
    Ok(own)
}

/// Puts an object that is not there, or is there with the same data. The
/// inner error is the one of the put.
async fn put_same<S: ObjectStore>(
    bucket: &S,
    seal: &Seal,
    key: &str,
    data: &[u8],
) -> Result<Result<(), ObjError>, Error> {
    let put = match seal {
        Some(s) => {
            let sealed = s.seal(key, data).map_err(Error::Bucket)?;
            bucket.put(key, &sealed, Cond::IfAbsent).await
        }
        None => bucket.put(key, data, Cond::IfAbsent).await,
    };
    let Err(e) = put else {
        return Ok(Ok(()));
    };
    let there = bucket.get(key).await?.map(|(d, _)| match seal {
        // What does not open is not this data.
        Some(s) => s.open(key, d).ok(),
        None => Some(d),
    });
    match there.flatten() {
        Some(d) if d == data => Ok(Ok(())),
        _ => Ok(Err(e)),
    }
}

/// The data of an object that the manifest names.
fn opened(seal: &Seal, key: &str, data: Vec<u8>) -> Result<Vec<u8>, Error> {
    if key.ends_with(SEALED) {
        seal::open(seal, key, data)
    } else {
        Ok(data)
    }
}

fn manifest_key(prefix: &str) -> String {
    format!("{prefix}/manifest")
}

/// A store closes its SQLite file and then deletes it (with its WAL and
/// shared-memory files): the file is a working copy, and the next open of
/// the space restores into a file of its own. Closed first, so the delete
/// also works on Windows, where an open file cannot be deleted.
impl<M: Machine, S: ObjectStore + Clone> Drop for SpaceStore<M, S> {
    fn drop(&mut self) {
        let Ok(none) = Connection::open_in_memory() else {
            return;
        };
        let conn = std::mem::replace(&mut self.conn, none);
        if conn.close().is_err() {
            return;
        }
        for p in [
            self.path.clone(),
            wal(&self.path, "-wal"),
            wal(&self.path, "-shm"),
        ] {
            let _ = fs::remove_file(p);
        }
    }
}

fn wal(path: &Path, suffix: &str) -> PathBuf {
    let mut s = path.as_os_str().to_owned();
    s.push(suffix);
    PathBuf::from(s)
}

fn read_seq(conn: &Connection) -> rusqlite::Result<u64> {
    let v: Option<i64> = conn
        .query_row("SELECT v FROM _ether_meta WHERE k = 'seq'", [], |r| {
            r.get(0)
        })
        .optional()?;
    Ok(v.unwrap_or(0) as u64)
}

/// Keeps the answer of request `req`, applied as write `seq`, and forgets the
/// requests older than `keep` writes. Only the sequence number decides
/// what goes, so the leader and a replay keep the same rows.
fn record_req<O: Serialize>(
    tx: &Transaction<'_>,
    req: &str,
    seq: u64,
    out: &O,
    keep: u64,
) -> Result<(), Error> {
    tx.execute(
        "INSERT OR REPLACE INTO _ether_req (id, seq, out) VALUES (?1, ?2, ?3)",
        rusqlite::params![req, seq as i64, serde_json::to_string(out)?],
    )?;
    tx.execute(
        "DELETE FROM _ether_req WHERE seq <= ?1",
        [seq.saturating_sub(keep) as i64],
    )?;
    Ok(())
}

fn write_seq(tx: &Transaction<'_>, seq: u64) -> rusqlite::Result<()> {
    tx.execute(
        "INSERT INTO _ether_meta (k, v) VALUES ('seq', ?1) ON CONFLICT(k) DO UPDATE SET v = ?1",
        [seq as i64],
    )?;
    Ok(())
}
