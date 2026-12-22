//! Build step 2 proof, store: a new leader restores from the bucket and reads
//! the same data. An old leader is fenced, and its unshipped or stray writes
//! are lost, never mixed in. Deterministic: an in-memory bucket or a temp
//! folder, no clock.

use ether_lease::{Cond, FolderStore, MemStore, ObjectStore};
use ether_store::{Error, Machine, SpaceStore};
use rusqlite::{Connection, Transaction};
use serde::{Deserialize, Serialize};
use tempfile::TempDir;

/// A small model: notes with an ID and a text.
struct Notes;

#[derive(Clone, Serialize, Deserialize)]
enum Cmd {
    Add { id: String, text: String },
    Edit { id: String, text: String },
}

impl Machine for Notes {
    type Cmd = Cmd;
    type Out = ();

    fn init(conn: &Connection) -> rusqlite::Result<()> {
        conn.execute(
            "CREATE TABLE notes (id TEXT PRIMARY KEY, text TEXT NOT NULL)",
            [],
        )?;
        Ok(())
    }

    fn apply(tx: &Transaction<'_>, cmd: &Cmd) -> Result<(), String> {
        let n = match cmd {
            Cmd::Add { id, text } => tx
                .execute("INSERT INTO notes (id, text) VALUES (?1, ?2)", [id, text])
                .map_err(|e| e.to_string())?,
            Cmd::Edit { id, text } => tx
                .execute("UPDATE notes SET text = ?2 WHERE id = ?1", [id, text])
                .map_err(|e| e.to_string())?,
        };
        if n == 0 {
            Err("no such note".into())
        } else {
            Ok(())
        }
    }
}

fn add(id: &str, text: &str) -> Cmd {
    Cmd::Add {
        id: id.into(),
        text: text.into(),
    }
}

fn notes<S: ObjectStore + Clone>(s: &SpaceStore<Notes, S>) -> Vec<(String, String)> {
    s.read(|c| {
        let mut st = c.prepare("SELECT id, text FROM notes ORDER BY id")?;
        st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect()
    })
    .unwrap()
}

type Store<S> = SpaceStore<Notes, S>;

#[tokio::test]
async fn proof_a_new_leader_restores_the_same_data() {
    let tmp = TempDir::new().unwrap();
    let bucket = MemStore::new();
    let mut a: Store<_> = SpaceStore::open(bucket.clone(), "team-a", 1, &tmp.path().join("a.db"))
        .await
        .unwrap();
    a.write(add("1", "first")).unwrap();
    a.write(add("2", "second")).unwrap();
    assert_eq!(a.ship().await.unwrap().commands, 2);
    a.write(Cmd::Edit {
        id: "1".into(),
        text: "first, edited".into(),
    })
    .unwrap();
    a.ship().await.unwrap();

    let b: Store<_> = SpaceStore::open(bucket, "team-a", 2, &tmp.path().join("b.db"))
        .await
        .unwrap();
    assert_eq!(notes(&b), notes(&a));
    assert_eq!(b.seq(), 3);
}

#[tokio::test]
async fn a_second_snapshot_of_the_same_state_succeeds() {
    let tmp = TempDir::new().unwrap();
    let bucket = MemStore::new();
    let mut a: Store<_> = SpaceStore::open(bucket.clone(), "s", 1, &tmp.path().join("a.db"))
        .await
        .unwrap();
    a.write(add("1", "x")).unwrap();
    a.snapshot().await.unwrap();
    // The periodic snapshot ran, then a move asks for one: no write between.
    a.snapshot().await.unwrap();
    a.write(add("2", "y")).unwrap();
    a.ship().await.unwrap();

    let b: Store<_> = SpaceStore::open(bucket.clone(), "s", 2, &tmp.path().join("b.db"))
        .await
        .unwrap();
    assert_eq!(notes(&b), notes(&a));
    assert_eq!(b.seq(), 2);
}

/// An older copy of the store is put back over the newer one: the manifest
/// goes back, and the later objects are still there. The next leader has an
/// epoch and sequence numbers that were used before.
#[tokio::test]
async fn an_older_copy_over_a_newer_store_never_takes_the_newer_objects() {
    let tmp = TempDir::new().unwrap();
    let bucket = MemStore::new();
    let manifest = "spaces/s/store/manifest";
    let mut a: Store<_> = SpaceStore::open(bucket.clone(), "s", 1, &tmp.path().join("a.db"))
        .await
        .unwrap();
    a.write(add("1", "kept")).unwrap();
    a.ship().await.unwrap();
    let (backup, _) = bucket.get(manifest).await.unwrap().unwrap();

    // The time after the backup, at epoch 2: a segment and a snapshot.
    let mut b: Store<_> = SpaceStore::open(bucket.clone(), "s", 2, &tmp.path().join("b.db"))
        .await
        .unwrap();
    b.write(add("2", "lost")).unwrap();
    b.snapshot().await.unwrap();
    let before = bucket.list("spaces/s/").await.unwrap();

    let (_, now) = bucket.get(manifest).await.unwrap().unwrap();
    bucket
        .put(manifest, &backup, Cond::IfMatch(now))
        .await
        .unwrap();

    // Epoch 2 and sequence number 2 again, with other commands.
    let mut c: Store<_> = SpaceStore::open(bucket.clone(), "s", 2, &tmp.path().join("c.db"))
        .await
        .unwrap();
    c.write(add("2", "new")).unwrap();
    c.ship().await.unwrap();
    let want = vec![("1".into(), "kept".into()), ("2".into(), "new".into())];
    let d: Store<_> = SpaceStore::open(bucket.clone(), "s", 2, &tmp.path().join("d.db"))
        .await
        .unwrap();
    assert_eq!(notes(&d), want, "from the segments");
    drop(d);
    c.snapshot().await.unwrap();
    let e: Store<_> = SpaceStore::open(bucket.clone(), "s", 3, &tmp.path().join("e.db"))
        .await
        .unwrap();
    assert_eq!(notes(&e), want, "from the snapshot");
    // One new segment and one new snapshot, each with a key of its own.
    let after = bucket.list("spaces/s/").await.unwrap();
    assert_eq!(after.len(), before.len() + 2, "{after:?}");
}

#[tokio::test]
async fn a_snapshot_and_later_segments_restore_the_same_data() {
    let tmp = TempDir::new().unwrap();
    let bucket = MemStore::new();
    let mut a: Store<_> = SpaceStore::open(bucket.clone(), "s", 1, &tmp.path().join("a.db"))
        .await
        .unwrap();
    for i in 0..5 {
        a.write(add(&i.to_string(), "x")).unwrap();
    }
    a.snapshot().await.unwrap();
    a.write(add("9", "after the snapshot")).unwrap();
    a.ship().await.unwrap();

    let b: Store<_> = SpaceStore::open(bucket, "s", 2, &tmp.path().join("b.db"))
        .await
        .unwrap();
    assert_eq!(notes(&b), notes(&a));
    assert_eq!(b.seq(), 6);
}

#[tokio::test]
async fn an_old_leader_is_fenced_and_its_unshipped_writes_are_lost() {
    let tmp = TempDir::new().unwrap();
    let bucket = MemStore::new();
    let mut a: Store<_> = SpaceStore::open(bucket.clone(), "s", 1, &tmp.path().join("a.db"))
        .await
        .unwrap();
    a.write(add("1", "shipped")).unwrap();
    a.ship().await.unwrap();
    a.write(add("2", "not shipped")).unwrap();

    // b takes over with a higher epoch, before a ships again.
    let mut b: Store<_> = SpaceStore::open(bucket.clone(), "s", 2, &tmp.path().join("b.db"))
        .await
        .unwrap();
    assert_eq!(notes(&b), vec![("1".into(), "shipped".into())]);

    // a's ship uploads a stray segment, but the manifest refuses it.
    assert!(matches!(
        a.ship().await,
        Err(Error::Fenced {
            mine: 1,
            current: 2
        })
    ));
    assert!(matches!(a.write(add("3", "x")), Err(Error::Fenced { .. })));

    // b goes on, and a later leader never sees a's stray segment.
    b.write(add("2", "from b")).unwrap();
    b.ship().await.unwrap();
    let c: Store<_> = SpaceStore::open(bucket, "s", 3, &tmp.path().join("c.db"))
        .await
        .unwrap();
    assert_eq!(
        notes(&c),
        vec![
            ("1".into(), "shipped".into()),
            ("2".into(), "from b".into())
        ]
    );
}

#[tokio::test]
async fn an_older_epoch_cannot_open_the_space() {
    let tmp = TempDir::new().unwrap();
    let bucket = MemStore::new();
    let _b: Store<_> = SpaceStore::open(bucket.clone(), "s", 5, &tmp.path().join("b.db"))
        .await
        .unwrap();
    let old = Store::open(bucket, "s", 4, &tmp.path().join("a.db")).await;
    assert!(matches!(
        old,
        Err(Error::Fenced {
            mine: 4,
            current: 5
        })
    ));
}

#[tokio::test]
async fn a_refused_command_is_not_logged() {
    let tmp = TempDir::new().unwrap();
    let bucket = MemStore::new();
    let mut a: Store<_> = SpaceStore::open(bucket.clone(), "s", 1, &tmp.path().join("a.db"))
        .await
        .unwrap();
    a.write(add("1", "x")).unwrap();
    assert!(matches!(a.write(add("1", "again")), Err(Error::Refused(_))));
    assert!(matches!(
        a.write(Cmd::Edit {
            id: "nope".into(),
            text: "y".into()
        }),
        Err(Error::Refused(_))
    ));
    assert_eq!(a.seq(), 1);
    a.ship().await.unwrap();
    let b: Store<_> = SpaceStore::open(bucket, "s", 2, &tmp.path().join("b.db"))
        .await
        .unwrap();
    assert_eq!(b.seq(), 1);
}

#[tokio::test]
async fn spaces_are_separate_and_an_empty_ship_does_nothing() {
    let tmp = TempDir::new().unwrap();
    let bucket = MemStore::new();
    let mut a: Store<_> = SpaceStore::open(bucket.clone(), "a", 1, &tmp.path().join("a.db"))
        .await
        .unwrap();
    let mut b: Store<_> = SpaceStore::open(bucket.clone(), "b", 1, &tmp.path().join("b.db"))
        .await
        .unwrap();
    a.write(add("1", "in a")).unwrap();
    a.ship().await.unwrap();
    assert_eq!(b.ship().await.unwrap().commands, 0);
    let b2: Store<_> = SpaceStore::open(bucket, "b", 2, &tmp.path().join("b2.db"))
        .await
        .unwrap();
    assert!(notes(&b2).is_empty());
    let _ = &mut b;
}

#[tokio::test]
async fn the_proof_holds_on_a_folder_bucket() {
    let tmp = TempDir::new().unwrap();
    let bucket = FolderStore::new(tmp.path().join("bucket")).unwrap();
    let mut a: Store<_> = SpaceStore::open(bucket.clone(), "s", 1, &tmp.path().join("a.db"))
        .await
        .unwrap();
    a.write(add("1", "on disk")).unwrap();
    a.snapshot().await.unwrap();
    a.write(add("2", "after")).unwrap();
    a.ship().await.unwrap();
    let b: Store<_> = SpaceStore::open(bucket, "s", 2, &tmp.path().join("b.db"))
        .await
        .unwrap();
    assert_eq!(notes(&b), notes(&a));
}

/// The SQLite file is a working copy: the bucket holds what is durable, and
/// an open restores from the bucket and never reads an earlier file. So
/// SQLite does not sync the file (`synchronous` OFF); the syncs of an open
/// and of each write queued the syncs of the bucket and the referee on a
/// slow disk. A write still reaches a new leader through the bucket.
#[tokio::test]
async fn the_local_file_is_a_working_copy_that_is_not_synced() {
    let tmp = TempDir::new().unwrap();
    let bucket = FolderStore::new(tmp.path().join("bucket")).unwrap();
    let mut a: Store<_> = SpaceStore::open(bucket.clone(), "s", 1, &tmp.path().join("a.db"))
        .await
        .unwrap();
    let (sync, journal): (i64, String) = a
        .read(|c| {
            let sync = c.query_row("PRAGMA synchronous", [], |r| r.get(0))?;
            let journal = c.query_row("PRAGMA journal_mode", [], |r| r.get(0))?;
            Ok((sync, journal))
        })
        .unwrap();
    assert_eq!(sync, 0, "synchronous is OFF");
    assert_eq!(journal, "wal");
    a.write(add("1", "shipped")).unwrap();
    a.ship().await.unwrap();
    a.write(add("2", "not shipped")).unwrap();
    drop(a);
    // A dropped store closes its file and deletes it, with the WAL and
    // shared-memory files: the file is a working copy.
    for f in ["a.db", "a.db-wal", "a.db-shm"] {
        assert!(!tmp.path().join(f).exists(), "{f} is left");
    }
    // The next open replaces the file with what the bucket holds.
    let b: Store<_> = SpaceStore::open(bucket, "s", 2, &tmp.path().join("a.db"))
        .await
        .unwrap();
    assert_eq!(notes(&b), vec![("1".to_string(), "shipped".to_string())]);
}

/// The PR #51 gap: the old leader applied and shipped a write but its answer
/// never came, so the follower sends it again to the new leader. The request
/// ID is in the log, so the new leader answers it without a second apply.
#[tokio::test]
async fn a_request_sent_again_to_the_new_leader_is_applied_once() {
    let tmp = TempDir::new().unwrap();
    let bucket = MemStore::new();
    let mut a: Store<_> = SpaceStore::open(bucket.clone(), "s", 1, &tmp.path().join("a.db"))
        .await
        .unwrap();
    let ((), seq) = a.write_once("rq-1", add("1", "once")).unwrap();
    assert_eq!(seq, 1);
    // The same request on the same leader: no second apply (an insert of an
    // existing ID would be refused), the same sequence number.
    assert_eq!(a.write_once("rq-1", add("1", "once")).unwrap().1, 1);
    a.ship().await.unwrap();

    let mut b: Store<_> = SpaceStore::open(bucket.clone(), "s", 2, &tmp.path().join("b.db"))
        .await
        .unwrap();
    assert_eq!(b.write_once("rq-1", add("1", "once")).unwrap().1, 1);
    assert_eq!(b.seq(), 1, "nothing applied twice");
    // A new request is applied.
    assert_eq!(b.write_once("rq-2", add("2", "two")).unwrap().1, 2);

    // Through a snapshot too.
    b.snapshot().await.unwrap();
    let mut c: Store<_> = SpaceStore::open(bucket, "s", 3, &tmp.path().join("c.db"))
        .await
        .unwrap();
    assert_eq!(c.write_once("rq-2", add("2", "two")).unwrap().1, 2);
    assert_eq!(c.seq(), 2);
    assert_eq!(notes(&c).len(), 2);
}

/// A refused write keeps no request ID: it was never applied, so a second
/// try is decided again.
#[tokio::test]
async fn a_refused_request_is_not_kept() {
    let tmp = TempDir::new().unwrap();
    let mut a: Store<_> = SpaceStore::open(MemStore::new(), "s", 1, &tmp.path().join("a.db"))
        .await
        .unwrap();
    let edit = Cmd::Edit {
        id: "1".into(),
        text: "x".into(),
    };
    assert!(matches!(
        a.write_once("rq-1", edit.clone()),
        Err(Error::Refused(_))
    ));
    a.write(add("1", "now it exists")).unwrap();
    assert_eq!(a.write_once("rq-1", edit).unwrap().1, 2);
}

/// The table of request IDs keeps the last writes (REQ_KEEP; 5 here), on
/// the leader and in a replay alike.
#[tokio::test]
async fn old_request_ids_are_forgotten_by_sequence_number() {
    const KEEP: u64 = 5;
    let tmp = TempDir::new().unwrap();
    let bucket = MemStore::new();
    let mut a: Store<_> =
        SpaceStore::open_keeping(bucket.clone(), "s", 1, &tmp.path().join("a.db"), KEEP)
            .await
            .unwrap();
    for i in 0..KEEP + 2 {
        a.write_once(&format!("rq-{i}"), add(&i.to_string(), "x"))
            .unwrap();
    }
    a.ship().await.unwrap();
    let count = |s: &Store<MemStore>| {
        s.read(|c| {
            c.query_row("SELECT count(*) FROM _ether_req", [], |r| {
                r.get::<_, i64>(0)
            })
        })
        .unwrap()
    };
    assert_eq!(count(&a), KEEP as i64);
    let mut b: Store<_> = SpaceStore::open_keeping(bucket, "s", 2, &tmp.path().join("b.db"), KEEP)
        .await
        .unwrap();
    assert_eq!(count(&b), count(&a));
    // The oldest request is forgotten; the newest is kept.
    assert_eq!(b.write_once("rq-6", add("6", "x")).unwrap().1, 7);
    assert!(matches!(
        b.write_once("rq-0", add("0", "x")),
        Err(Error::Refused(_))
    ));
}

/// A bucket whose next `lose` puts land but answer with an error, as a
/// write does whose answer a timeout or a dropped connection lost.
#[derive(Clone)]
struct LostAnswers {
    inner: MemStore,
    lose: std::sync::Arc<std::sync::Mutex<Vec<&'static str>>>,
}

impl ObjectStore for LostAnswers {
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
        let mut lose = self.lose.lock().unwrap();
        if let Some(i) = lose.iter().position(|part| key.contains(part)) {
            lose.remove(i);
            return Err(std::io::Error::other("the answer was lost").into());
        }
        Ok(v)
    }

    async fn list(&self, prefix: &str) -> Result<Vec<String>, ether_lease::StoreError> {
        self.inner.list(prefix).await
    }
}

/// A ship whose segment or manifest landed but whose answer was lost: the
/// next ship goes through (it used to fail with a conflict at each ship
/// after that, until the lease moved), and a new leader restores every
/// write once.
#[tokio::test]
async fn a_ship_whose_answer_was_lost_does_not_block_the_next() {
    for part in ["/log/", "/manifest"] {
        let tmp = TempDir::new().unwrap();
        let bucket = LostAnswers {
            inner: MemStore::new(),
            lose: Default::default(),
        };
        let mut a: Store<_> = SpaceStore::open(bucket.clone(), "s", 1, &tmp.path().join("a.db"))
            .await
            .unwrap();
        a.write(add("1", "one")).unwrap();
        bucket.lose.lock().unwrap().push(part);
        // A lost segment answer is found at once (the segment is there,
        // with these commands); a lost manifest answer fails this ship.
        let first = a.ship().await;
        assert_eq!(first.is_ok(), part == "/log/", "{part}");
        // Ship again, as the shipper does a second later, with and
        // without a new write between.
        a.ship().await.unwrap();
        a.write(add("2", "two")).unwrap();
        bucket.lose.lock().unwrap().push(part);
        assert_eq!(a.ship().await.is_ok(), part == "/log/", "{part}");
        a.write(add("3", "three")).unwrap();
        a.ship().await.unwrap();
        assert_eq!(a.shipped_seq(), 3, "{part}");

        let b: Store<_> = SpaceStore::open(bucket.inner.clone(), "s", 2, &tmp.path().join("b.db"))
            .await
            .unwrap();
        assert_eq!(notes(&b), notes(&a), "{part}");
        assert_eq!(b.seq(), 3, "{part}");
    }
}
