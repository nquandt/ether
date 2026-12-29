//! The contract of a bucket and a referee, run against every adapter.
//!
//! The local folder and the memory always run. Azure Blob and S3 run when an env var points
//! at a store, else they pass with a "skipped" line:
//!
//! - `ETHER_TEST_AZURITE`: `azure+http://127.0.0.1:10000/<account>/<container>`,
//!   with `ETHER_AZURE_ACCOUNT_KEY`.
//! - `ETHER_TEST_AZURITE_SAS`: the same with a container SAS in the URL.
//! - `ETHER_TEST_S3`: `s3+http://127.0.0.1:9000/<bucket>`, with
//!   `ETHER_S3_ACCESS_KEY_ID` and `ETHER_S3_SECRET_ACCESS_KEY`.
//!
//! Each run writes under a new random prefix. No test sleeps, waits for a
//! timeout or retries: a race is two requests in flight at once, and the
//! store decides.

use std::time::Duration;

use ether_bucket::{Bucket, Location};
use ether_lease::{
    Cond, Elector, ElectorConfig, ManualClock, MemStore, ObjectStore, Role, StoreError,
};
use ether_store::{Error, Machine, SpaceStore};
use rusqlite::{Connection, Transaction};
use serde::{Deserialize, Serialize};
use tempfile::TempDir;

#[tokio::test(flavor = "multi_thread")]
async fn folder() {
    let tmp = TempDir::new().unwrap();
    let open = at(Location::Folder(tmp.path().join("bucket")));
    deleting(&open("deleting")).await;
    suite(open).await;
}

/// The bucket of tests keeps the same contract as the real ones.
#[tokio::test(flavor = "multi_thread")]
async fn memory() {
    deleting(&Bucket::Memory(MemStore::new())).await;
    suite(|_| Bucket::Memory(MemStore::new())).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn azurite() {
    from_env("ETHER_TEST_AZURITE", true).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn azurite_sas() {
    // A container SAS cannot make the container: the CI job makes it first.
    from_env("ETHER_TEST_AZURITE_SAS", false).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn s3() {
    from_env("ETHER_TEST_S3", true).await;
}

async fn from_env(var: &str, create: bool) {
    let Some(loc) = std::env::var(var).ok().filter(|v| !v.is_empty()) else {
        // The CI job sets ETHER_TEST_BUCKETS_REQUIRED, so a missing store
        // there is a failure, not a skip.
        assert!(
            std::env::var_os("ETHER_TEST_BUCKETS_REQUIRED").is_none(),
            "{var} is not set"
        );
        eprintln!("skipped: {var} is not set");
        return;
    };
    let loc: Location = loc.parse().unwrap();
    // Make the container or bucket once, then work under a new prefix.
    if create {
        loc.open().unwrap().create_if_missing().await.unwrap();
    }
    let mut id = [0u8; 8];
    getrandom::fill(&mut id).unwrap();
    let id: String = id.iter().map(|b| format!("{b:02x}")).collect();
    let open = at(loc.join(&format!("contract-{id}")));
    // The SAS of a deployment needs no right to delete: the store never deletes.
    if create {
        deleting(&open("deleting")).await;
    }
    suite(open).await;
}

/// Opens each part of the suite in a place of its own under `loc`.
fn at(loc: Location) -> impl Fn(&str) -> Bucket {
    move |sub| loc.join(sub).open().unwrap()
}

async fn suite(open: impl Fn(&str) -> Bucket) {
    let tmp = TempDir::new().unwrap();
    objects(&open("objects")).await;
    listing(&open("listing")).await;
    racing_writes(&open("race")).await;
    racing_electors(&open("lease")).await;
    fenced_leader_and_restore(&open("store"), &tmp).await;
}

/// Conditional writes: create once, then compare-and-swap on the version.
async fn objects(b: &Bucket) {
    assert!(b.get("a").await.unwrap().is_none());
    let v1 = b.put("a", b"one", Cond::IfAbsent).await.unwrap();
    assert!(matches!(
        b.put("a", b"again", Cond::IfAbsent).await,
        Err(StoreError::Conflict)
    ));
    assert_eq!(
        b.get("a").await.unwrap(),
        Some((b"one".to_vec(), v1.clone()))
    );
    let v2 = b.put("a", b"two", Cond::IfMatch(v1.clone())).await.unwrap();
    assert_ne!(v1, v2);
    assert!(matches!(
        b.put("a", b"three", Cond::IfMatch(v1)).await,
        Err(StoreError::Conflict)
    ));
    assert!(matches!(
        b.put("gone", b"x", Cond::IfMatch(v2.clone())).await,
        Err(StoreError::Conflict)
    ));
    assert_eq!(b.get("a").await.unwrap(), Some((b"two".to_vec(), v2)));
    // An empty object is an object.
    b.put("empty", b"", Cond::IfAbsent).await.unwrap();
    assert_eq!(b.get("empty").await.unwrap().unwrap().0, b"");
}

/// A deleted object is gone, and a second delete is no error.
async fn deleting(b: &Bucket) {
    b.put("empty", b"", Cond::IfAbsent).await.unwrap();
    b.delete("empty").await.unwrap();
    b.delete("empty").await.unwrap();
    assert!(b.get("empty").await.unwrap().is_none());
}

/// Segments and snapshots are found by prefix, across pages.
async fn listing(b: &Bucket) {
    for k in ["log/3", "log/1", "log/2", "snap/1", "logbook"] {
        b.put(k, k.as_bytes(), Cond::IfAbsent).await.unwrap();
    }
    let want = vec!["log/1", "log/2", "log/3"];
    assert_eq!(b.list("log/").await.unwrap(), want);
    assert_eq!(
        b.clone().with_page_size(2).list("log/").await.unwrap(),
        want
    );
    assert!(b.list("none/").await.unwrap().is_empty());
}

/// Two writers send a conditional write on the same version at the same
/// time: exactly one wins, in every round.
async fn racing_writes(b: &Bucket) {
    let (x, y) = tokio::join!(
        b.put("k", b"x", Cond::IfAbsent),
        b.put("k", b"y", Cond::IfAbsent)
    );
    let mut v = one_wins(x, y);
    for round in 0..5 {
        let (dx, dy) = (format!("x{round}"), format!("y{round}"));
        let (x, y) = tokio::join!(
            b.put("k", dx.as_bytes(), Cond::IfMatch(v.clone())),
            b.put("k", dy.as_bytes(), Cond::IfMatch(v.clone()))
        );
        v = one_wins(x, y);
        assert_eq!(b.get("k").await.unwrap().unwrap().1, v);
    }
}

fn one_wins(
    x: Result<ether_lease::Version, StoreError>,
    y: Result<ether_lease::Version, StoreError>,
) -> ether_lease::Version {
    match (x, y) {
        (Ok(v), Err(StoreError::Conflict)) | (Err(StoreError::Conflict), Ok(v)) => v,
        (x, y) => panic!("want exactly one winner, got {x:?} and {y:?}"),
    }
}

/// Two nodes race for the lease of a space: exactly one leads. After a
/// release they race again, and the winner has the next epoch.
async fn racing_electors(b: &Bucket) {
    let clock = ManualClock::new();
    let cfg = ElectorConfig {
        ttl: Duration::from_secs(15),
        grace: Duration::from_secs(3),
    };
    let key = "spaces/team/lease";
    let mut a = Elector::new(b.clone(), clock.clone(), key, "a", cfg.clone());
    let mut c = Elector::new(b.clone(), clock.clone(), key, "c", cfg);
    let (ra, rc) = tokio::join!(a.tick(), c.tick());
    let roles = [ra.unwrap(), rc.unwrap()];
    assert_eq!(leaders(&roles), vec![1], "{roles:?}");

    let leader = if roles[0] == (Role::Leader { epoch: 1 }) {
        &mut a
    } else {
        &mut c
    };
    // A renewal keeps the lease.
    assert_eq!(leader.tick().await.unwrap(), Role::Leader { epoch: 1 });
    leader.release().await.unwrap();
    let (ra, rc) = tokio::join!(a.tick(), c.tick());
    let roles = [ra.unwrap(), rc.unwrap()];
    assert_eq!(leaders(&roles), vec![2], "{roles:?}");
}

fn leaders(roles: &[Role]) -> Vec<u64> {
    roles
        .iter()
        .filter_map(|r| match r {
            Role::Leader { epoch } => Some(*epoch),
            Role::Follower { .. } => None,
        })
        .collect()
}

/// A leader that lost the space cannot write the manifest, and a later
/// leader restores only the segments that the manifest lists.
async fn fenced_leader_and_restore(b: &Bucket, tmp: &TempDir) {
    let db = |n: &str| tmp.path().join(format!("{n}.db"));
    let mut a: Store = SpaceStore::open(b.clone(), "team", 1, &db("a"))
        .await
        .unwrap();
    a.write(add("1", "from a")).unwrap();
    a.ship().await.unwrap();

    // B takes the space with epoch 2 and sees A's shipped write.
    let mut b2: Store = SpaceStore::open(b.clone(), "team", 2, &db("b"))
        .await
        .unwrap();
    assert_eq!(notes(&b2), vec![("1".into(), "from a".into())]);

    // A does not know yet. Its segment upload works, but the manifest write
    // through the fence is refused.
    a.write(add("2", "lost")).unwrap();
    match a.ship().await {
        Err(Error::Fenced {
            mine: 1,
            current: 2,
        }) => {}
        other => panic!("want fenced, got {other:?}"),
    }
    let log = b.list("spaces/team/store/log/").await.unwrap();
    assert!(
        log.iter()
            .any(|k| k.contains("/0000000001-") && k.ends_with("2")),
        "A's stray segment is in the bucket: {log:?}"
    );

    b2.write(add("3", "from b")).unwrap();
    b2.ship().await.unwrap();
    b2.snapshot().await.unwrap();
    b2.write(add("4", "after the snapshot")).unwrap();
    b2.ship().await.unwrap();

    // C leads next. It restores the snapshot and B's segment, never A's.
    let c: Store = SpaceStore::open(b.clone(), "team", 3, &db("c"))
        .await
        .unwrap();
    assert_eq!(
        notes(&c),
        vec![
            ("1".into(), "from a".into()),
            ("3".into(), "from b".into()),
            ("4".into(), "after the snapshot".into()),
        ]
    );
    assert_eq!(c.seq(), 3);

    // And B is fenced now.
    b2.write(add("5", "lost too")).unwrap();
    assert!(matches!(b2.ship().await, Err(Error::Fenced { .. })));
}

struct Notes;

type Store = SpaceStore<Notes, Bucket>;

#[derive(Clone, Serialize, Deserialize)]
enum Cmd {
    Add { id: String, text: String },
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
        let Cmd::Add { id, text } = cmd;
        tx.execute("INSERT INTO notes (id, text) VALUES (?1, ?2)", [id, text])
            .map_err(|e| e.to_string())?;
        Ok(())
    }
}

fn add(id: &str, text: &str) -> Cmd {
    Cmd::Add {
        id: id.into(),
        text: text.into(),
    }
}

fn notes(s: &Store) -> Vec<(String, String)> {
    s.read(|c| {
        let mut st = c.prepare("SELECT id, text FROM notes ORDER BY id")?;
        st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect()
    })
    .unwrap()
}
