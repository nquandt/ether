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
//!
//! See `docs/v1-progress.md`, "Store format".

use std::fs;
use std::marker::PhantomData;
use std::path::{Path, PathBuf};

use ether_lease::{Cond, Fence, FenceError, ObjectStore, StoreError as ObjError};
use rusqlite::{Connection, OptionalExtension, Transaction};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

/// The data model of a space: its tables and its commands.
pub trait Machine {
    type Cmd: Serialize + DeserializeOwned + Clone;
    type Out;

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
}

/// What a ship or a snapshot did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shipped {
    pub commands: usize,
    pub last_seq: u64,
}

pub struct SpaceStore<M: Machine, S: ObjectStore + Clone> {
    conn: Connection,
    path: PathBuf,
    bucket: S,
    prefix: String,
    fence: Fence<S>,
    manifest: Manifest,
    seq: u64,
    pending: Vec<Entry>,
    fenced: Option<(u64, u64)>,
    _m: PhantomData<M>,
}

const META: &str =
    "CREATE TABLE IF NOT EXISTS _ether_meta (k TEXT PRIMARY KEY, v INTEGER NOT NULL)";

impl<M: Machine, S: ObjectStore + Clone> SpaceStore<M, S> {
    /// Takes the space for `epoch` and restores it into `path` from the
    /// bucket. A file at `path` is replaced.
    pub async fn open(bucket: S, space: &str, epoch: u64, path: &Path) -> Result<Self, Error> {
        let prefix = format!("spaces/{space}/store");
        let (fence, raw) =
            Fence::claim(bucket.clone(), &format!("{prefix}/manifest"), epoch).await?;
        let manifest: Manifest = if raw.is_empty() {
            Manifest::default()
        } else {
            serde_json::from_slice(&raw)?
        };
        for p in [path.to_path_buf(), wal(path, "-wal"), wal(path, "-shm")] {
            match fs::remove_file(&p) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
                _ => {}
            }
        }
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        if let Some(snap) = &manifest.snapshot {
            let (data, _) = bucket
                .get(&snap.key)
                .await?
                .ok_or_else(|| Error::Bucket(format!("missing snapshot {}", snap.key)))?;
            fs::write(path, data)?;
        }
        let mut conn = Connection::open(path)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.execute(META, [])?;
        let fresh = manifest.snapshot.is_none();
        if fresh {
            M::init(&conn)?;
        }
        M::migrate(&conn)?;
        let mut seq = read_seq(&conn)?;
        for key in &manifest.segments {
            let (data, _) = bucket
                .get(key)
                .await?
                .ok_or_else(|| Error::Bucket(format!("missing segment {key}")))?;
            let entries: Vec<Entry> = serde_json::from_slice(&data)?;
            for e in entries {
                if e.seq != seq + 1 {
                    return Err(Error::Bucket(format!(
                        "segment {key}: seq {} after {seq}",
                        e.seq
                    )));
                }
                let cmd: M::Cmd = serde_json::from_value(e.cmd)?;
                let tx = conn.transaction()?;
                M::apply(&tx, &cmd).map_err(|why| {
                    Error::Bucket(format!("replay of seq {} failed: {why}", e.seq))
                })?;
                write_seq(&tx, e.seq)?;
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
            manifest,
            seq,
            pending: Vec::new(),
            fenced: None,
            _m: PhantomData,
        })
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

    /// Applies one command at once. The bucket gets it at the next ship.
    pub fn write(&mut self, cmd: M::Cmd) -> Result<M::Out, Error> {
        if let Some((mine, current)) = self.fenced {
            return Err(Error::Fenced { mine, current });
        }
        let next = self.seq + 1;
        let tx = self.conn.transaction()?;
        let out = M::apply(&tx, &cmd).map_err(Error::Refused)?;
        write_seq(&tx, next)?;
        tx.commit()?;
        self.seq = next;
        self.pending.push(Entry {
            seq: next,
            cmd: serde_json::to_value(&cmd)?,
        });
        Ok(out)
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
        let key = format!("{}/log/{:010}-{first:020}", self.prefix, self.epoch());
        let data = serde_json::to_vec(&self.pending)?;
        self.bucket.put(&key, &data, Cond::IfAbsent).await?;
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
    /// snapshot) succeeds.
    pub async fn snapshot(&mut self) -> Result<Shipped, Error> {
        let shipped = self.ship().await?;
        if self.manifest.segments.is_empty()
            && self
                .manifest
                .snapshot
                .as_ref()
                .is_some_and(|s| s.seq == self.seq)
        {
            return Ok(shipped);
        }
        let tmp = self.path.with_extension("snapshot");
        let _ = fs::remove_file(&tmp);
        self.conn
            .execute("VACUUM INTO ?1", [tmp.to_string_lossy()])?;
        let data = fs::read(&tmp)?;
        fs::remove_file(&tmp)?;
        let key = format!(
            "{}/snap/{:010}-{:020}.db",
            self.prefix,
            self.epoch(),
            self.seq
        );
        // One leader per epoch, and a sequence number names one state: a key
        // that is there already (an earlier try that did not reach the
        // manifest) holds the same data, so it is used as it is.
        if let Err(e) = self.bucket.put(&key, &data, Cond::IfAbsent).await {
            if self.bucket.get(&key).await?.is_none() {
                return Err(e.into());
            }
        }
        let next = Manifest {
            last_seq: self.seq,
            snapshot: Some(Snap { key, seq: self.seq }),
            segments: Vec::new(),
        };
        self.write_manifest(next).await?;
        Ok(shipped)
    }

    async fn write_manifest(&mut self, next: Manifest) -> Result<(), Error> {
        match self.fence.write(&serde_json::to_vec(&next)?).await {
            Ok(()) => {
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

fn write_seq(tx: &Transaction<'_>, seq: u64) -> rusqlite::Result<()> {
    tx.execute(
        "INSERT INTO _ether_meta (k, v) VALUES ('seq', ?1) ON CONFLICT(k) DO UPDATE SET v = ?1",
        [seq as i64],
    )?;
    Ok(())
}
