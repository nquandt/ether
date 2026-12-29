//! Build step 1 proof: stop the leader; another node takes the lease with a
//! higher epoch; the old leader's next write is refused.
//!
//! All tests use a manual clock and an in-memory or folder referee. No test
//! sleeps, waits for a timeout or retries.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use ether_lease::{
    Clock, Cond, Elector, ElectorConfig, FOLLOW_POLL, Fence, FenceError, FolderStore, LEGACY_TTL,
    ManualClock, MemStore, ObjectStore, Role, StoreError, Took, Version,
};

const LEASE: &str = "spaces/billing/lease";
const MANIFEST: &str = "spaces/billing/manifest";

fn cfg() -> ElectorConfig {
    ElectorConfig {
        ttl: Duration::from_secs(15),
        grace: Duration::from_secs(3),
    }
}

fn node<S: ObjectStore + Clone>(
    store: &S,
    clock: &ManualClock,
    name: &str,
) -> Elector<S, ManualClock> {
    Elector::new(store.clone(), clock.clone(), LEASE, name, cfg())
}

fn secs(n: u64) -> Duration {
    Duration::from_secs(n)
}

#[tokio::test]
async fn the_first_node_leads_and_the_second_follows() {
    let store = MemStore::new();
    let clock = ManualClock::new();
    let mut a = node(&store, &clock, "a");
    let mut b = node(&store, &clock, "b");

    assert_eq!(a.tick().await.unwrap(), Role::Leader { epoch: 1 });
    assert_eq!(
        b.tick().await.unwrap(),
        Role::Follower {
            leader: Some("a".into())
        }
    );
}

#[tokio::test]
async fn the_same_process_takes_its_own_lease_back_at_once() {
    let store = MemStore::new();
    let clock = ManualClock::new();
    let mut a = node(&store, &clock, "a");
    assert_eq!(a.tick().await.unwrap(), Role::Leader { epoch: 1 });
    // The process leaves the space with no release, and joins it again.
    drop(a);
    let mut again = node(&store, &clock, "a");
    assert_eq!(again.tick().await.unwrap(), Role::Leader { epoch: 2 });
    assert_eq!(again.took(), Some(&Took::Mine));
}

/// The lease of the node defaults (10 s and 2 s of grace).
fn node_default() -> ElectorConfig {
    ElectorConfig {
        ttl: secs(10),
        grace: secs(2),
    }
}

/// Two processes of one node (an old and a new container revision): the
/// same node ID, another instance.
fn copy<S: ObjectStore + Clone>(
    store: &S,
    clock: &ManualClock,
    instance: &str,
) -> Elector<S, ManualClock> {
    Elector::new(store.clone(), clock.clone(), LEASE, "a", node_default()).with_instance(instance)
}

/// Ticks each elector when it is due, until `until` on the clock. Returns
/// the epochs that the lease record had, in order, with no repeats.
async fn run_both<S: ObjectStore + Clone>(
    store: &S,
    clock: &ManualClock,
    els: &mut [&mut Elector<S, ManualClock>],
    until: Duration,
) -> Vec<(u64, Option<String>)> {
    let mut due: Vec<Duration> = els.iter().map(|_| clock.now()).collect();
    let mut seen: Vec<(u64, Option<String>)> = Vec::new();
    loop {
        let (i, at) = due
            .iter()
            .copied()
            .enumerate()
            .min_by_key(|(_, at)| *at)
            .unwrap();
        if at > until {
            return seen;
        }
        clock.advance(at.saturating_sub(clock.now()));
        els[i].tick().await.unwrap();
        due[i] = clock.now() + els[i].next_tick().max(Duration::from_millis(1));
        if let Some((raw, _)) = store.get(LEASE).await.unwrap() {
            let r: ether_lease::LeaseRecord = serde_json::from_slice(&raw).unwrap();
            let now = (r.epoch, r.instance);
            if seen.last() != Some(&now) {
                seen.push(now);
            }
        }
    }
}

#[tokio::test]
async fn two_copies_of_one_node_never_take_the_lease_from_each_other() {
    let store = MemStore::new();
    let clock = ManualClock::new();
    let mut old = copy(&store, &clock, "old");
    assert_eq!(old.tick().await.unwrap(), Role::Leader { epoch: 1 });
    // The new revision starts next to the old one, and both run for a
    // minute: the old copy renews, the new one follows, nothing flips.
    let mut new = copy(&store, &clock, "new");
    let seen = run_both(&store, &clock, &mut [&mut old, &mut new], secs(60)).await;
    assert_eq!(seen, vec![(1, Some("old".into()))]);
    assert_eq!(old.role(), Role::Leader { epoch: 1 });
    assert_eq!(
        new.role(),
        Role::Follower {
            leader: Some("a".into())
        }
    );

    // The old copy is killed (no release): the new one takes the lease
    // when it runs out, and keeps it.
    let killed = clock.now();
    drop(old);
    let seen = run_both(&store, &clock, &mut [&mut new], killed + secs(60)).await;
    assert_eq!(seen.last(), Some(&(2, Some("new".into()))));
    assert_eq!(new.role(), Role::Leader { epoch: 2 });
    assert!(matches!(new.took(), Some(Took::Expired(d)) if *d >= secs(12)));
}

#[tokio::test]
async fn a_new_copy_never_takes_back_from_an_old_copy_that_lost_it() {
    // The old copy was paused past its lease; the new one took it. When
    // the old copy runs again it reads its own node ID as holder, but not
    // its instance: it follows.
    let store = MemStore::new();
    let clock = ManualClock::new();
    let mut old = copy(&store, &clock, "old");
    let mut new = copy(&store, &clock, "new");
    old.tick().await.unwrap();
    new.tick().await.unwrap();
    clock.advance(secs(13));
    new.tick().await.unwrap();
    assert_eq!(new.role(), Role::Leader { epoch: 2 });
    let seen = run_both(
        &store,
        &clock,
        &mut [&mut old, &mut new],
        clock.now() + secs(60),
    )
    .await;
    assert_eq!(seen, vec![(2, Some("new".into()))]);
    assert!(matches!(old.role(), Role::Follower { .. }));
}

#[tokio::test]
async fn a_clean_stop_hands_over_to_the_new_copy_within_a_second() {
    let store = MemStore::new();
    let clock = ManualClock::new();
    let mut old = copy(&store, &clock, "old");
    let mut new = copy(&store, &clock, "new");
    old.tick().await.unwrap();
    run_both(&store, &clock, &mut [&mut old, &mut new], secs(30)).await;
    // SIGTERM: the node stops and releases its leases.
    let stop = clock.now();
    old.release().await.unwrap();
    drop(old);
    clock.advance(new.next_tick());
    assert_eq!(new.tick().await.unwrap(), Role::Leader { epoch: 2 });
    assert_eq!(new.took(), Some(&Took::Released));
    let handover = clock.now() - stop;
    assert!(
        handover <= FOLLOW_POLL && handover < secs(3),
        "{handover:?}"
    );
}

#[tokio::test]
async fn a_record_with_no_instance_is_another_process() {
    // A leader of an earlier version wrote no instance: a node with the
    // same ID waits for it to run out instead of taking it at once.
    let store = MemStore::new();
    let clock = ManualClock::new();
    let raw = br#"{"holder":"a","epoch":3,"beat":0,"released":false,"ttl_ms":10000}"#;
    store.put(LEASE, raw, Cond::IfAbsent).await.unwrap();
    let mut a = copy(&store, &clock, "new");
    assert!(matches!(a.tick().await.unwrap(), Role::Follower { .. }));
    clock.advance(secs(11));
    assert!(matches!(a.tick().await.unwrap(), Role::Follower { .. }));
    clock.advance(secs(1));
    assert_eq!(a.tick().await.unwrap(), Role::Leader { epoch: 4 });
}

#[tokio::test]
async fn a_live_leader_keeps_the_lease() {
    let store = MemStore::new();
    let clock = ManualClock::new();
    let mut a = node(&store, &clock, "a");
    let mut b = node(&store, &clock, "b");
    a.tick().await.unwrap();

    for _ in 0..20 {
        clock.advance(secs(5));
        assert_eq!(a.tick().await.unwrap(), Role::Leader { epoch: 1 });
        assert_eq!(
            b.tick().await.unwrap(),
            Role::Follower {
                leader: Some("a".into())
            }
        );
    }
}

#[tokio::test]
async fn proof_stop_the_leader_and_its_next_write_is_refused() {
    let store = MemStore::new();
    let clock = ManualClock::new();
    let mut a = node(&store, &clock, "a");
    let mut b = node(&store, &clock, "b");

    // a leads and owns the manifest of the space.
    assert_eq!(a.tick().await.unwrap(), Role::Leader { epoch: 1 });
    let (mut a_fence, _) = Fence::claim(store.clone(), MANIFEST, 1).await.unwrap();
    a_fence.write(b"log up to 41").await.unwrap();
    b.tick().await.unwrap();

    // a stops (no more ticks). b waits ttl + grace on its own clock.
    clock.advance(secs(17));
    assert_eq!(
        b.tick().await.unwrap(),
        Role::Follower {
            leader: Some("a".into())
        }
    );
    clock.advance(secs(1));
    assert_eq!(b.tick().await.unwrap(), Role::Leader { epoch: 2 });

    // b claims the manifest with the higher epoch and sees a's last write.
    let (mut b_fence, data) = Fence::claim(store.clone(), MANIFEST, 2).await.unwrap();
    assert_eq!(data, b"log up to 41");
    b_fence.write(b"log up to 42").await.unwrap();

    // a comes back. Its next write is refused, and it learns that it is fenced.
    let err = a_fence.write(b"log up to 42, from a").await.unwrap_err();
    assert!(
        matches!(
            err,
            FenceError::Fenced {
                mine: 1,
                current: 2
            }
        ),
        "{err:?}"
    );
    assert_eq!(a.tick().await.unwrap(), Role::Follower { leader: None });
    assert_eq!(
        a.tick().await.unwrap(),
        Role::Follower {
            leader: Some("b".into())
        }
    );

    // The data is b's.
    let (_, after) = Fence::claim(store.clone(), MANIFEST, 2).await.unwrap();
    assert_eq!(after, b"log up to 42");
}

/// A referee that a test can take off line: reads and writes fail with an
/// I/O error while it is down.
#[derive(Clone)]
struct Flaky {
    inner: MemStore,
    down: Arc<AtomicBool>,
}

impl Flaky {
    fn new(inner: &MemStore) -> Self {
        Self {
            inner: inner.clone(),
            down: Arc::new(AtomicBool::new(false)),
        }
    }

    fn set_down(&self, down: bool) {
        self.down.store(down, Ordering::SeqCst);
    }

    fn check(&self) -> Result<(), StoreError> {
        if self.down.load(Ordering::SeqCst) {
            return Err(StoreError::Io(std::io::Error::other("the referee is down")));
        }
        Ok(())
    }
}

impl ObjectStore for Flaky {
    async fn get(&self, key: &str) -> Result<Option<(Vec<u8>, Version)>, StoreError> {
        self.check()?;
        self.inner.get(key).await
    }

    async fn put(&self, key: &str, data: &[u8], cond: Cond) -> Result<Version, StoreError> {
        self.check()?;
        self.inner.put(key, data, cond).await
    }

    async fn list(&self, prefix: &str) -> Result<Vec<String>, StoreError> {
        self.check()?;
        self.inner.list(prefix).await
    }
}

/// A referee whose writes take `delay` on the test clock (a slow disk or
/// a slow network).
#[derive(Clone)]
struct Slow {
    inner: MemStore,
    clock: ManualClock,
    delay: Duration,
}

impl ObjectStore for Slow {
    async fn get(&self, key: &str) -> Result<Option<(Vec<u8>, Version)>, StoreError> {
        self.inner.get(key).await
    }

    async fn put(&self, key: &str, data: &[u8], cond: Cond) -> Result<Version, StoreError> {
        self.clock.advance(self.delay);
        self.inner.put(key, data, cond).await
    }

    async fn list(&self, prefix: &str) -> Result<Vec<String>, StoreError> {
        self.inner.list(prefix).await
    }
}

async fn record(store: &MemStore) -> ether_lease::LeaseRecord {
    let (raw, _) = store.get(LEASE).await.unwrap().unwrap();
    serde_json::from_slice(&raw).unwrap()
}

#[tokio::test]
async fn a_leader_that_cannot_renew_stops_before_a_follower_takes_over() {
    let store = MemStore::new();
    let referee = Flaky::new(&store);
    let clock = ManualClock::new();
    let mut a = Elector::new(referee.clone(), clock.clone(), LEASE, "a", cfg());
    let mut b = node(&store, &clock, "b");
    a.tick().await.unwrap();
    b.tick().await.unwrap();

    // a's renewals do not get through. Before ttl, a keeps the lease and
    // hears the error; at ttl, a may no longer lead, but b still waits for
    // the grace time.
    referee.set_down(true);
    clock.advance(secs(5));
    assert!(a.tick().await.is_err());
    assert_eq!(a.role(), Role::Leader { epoch: 1 });
    clock.advance(secs(10));
    assert_eq!(a.tick().await.unwrap(), Role::Follower { leader: None });
    assert_eq!(
        b.tick().await.unwrap(),
        Role::Follower {
            leader: Some("a".into())
        }
    );
}

#[tokio::test]
async fn a_planned_handover_moves_at_once() {
    let store = MemStore::new();
    let clock = ManualClock::new();
    let mut a = node(&store, &clock, "a");
    let mut b = node(&store, &clock, "b");
    a.tick().await.unwrap();
    b.tick().await.unwrap();

    a.release().await.unwrap();
    assert_eq!(a.role(), Role::Follower { leader: None });
    assert_eq!(b.tick().await.unwrap(), Role::Leader { epoch: 2 });
}

/// Another node releases its lease while two copies of node `a` run. The old
/// copy gets it, not the new one: with the new one as leader the old one
/// could not hand its runs over.
#[tokio::test]
async fn a_new_copy_leaves_a_lease_of_another_node_to_the_old_copy() {
    let store = MemStore::new();
    let clock = ManualClock::new();
    let elder = Arc::new(AtomicBool::new(true));
    let mut b = node(&store, &clock, "b");
    let mut old = copy(&store, &clock, "old");
    let mut new = copy(&store, &clock, "new").with_elder(elder.clone());
    b.tick().await.unwrap();
    old.tick().await.unwrap();
    new.tick().await.unwrap();

    // The new copy looks first, and leaves it.
    b.release().await.unwrap();
    assert_eq!(new.tick().await.unwrap(), Role::Follower { leader: None });
    assert_eq!(old.tick().await.unwrap(), Role::Leader { epoch: 2 });

    // What the old copy releases, the new one takes at once.
    old.release().await.unwrap();
    assert_eq!(new.tick().await.unwrap(), Role::Leader { epoch: 3 });
    assert_eq!(new.took(), Some(&Took::Released));
}

/// The old copy ended (or crashed and never said so): no lease stays free.
#[tokio::test]
async fn a_new_copy_takes_a_released_lease_that_nobody_takes() {
    for ended in [true, false] {
        let store = MemStore::new();
        let clock = ManualClock::new();
        let elder = Arc::new(AtomicBool::new(true));
        let mut b = node(&store, &clock, "b");
        let mut new = copy(&store, &clock, "new").with_elder(elder.clone());
        b.tick().await.unwrap();
        b.release().await.unwrap();
        assert_eq!(new.tick().await.unwrap(), Role::Follower { leader: None });
        match ended {
            true => elder.store(false, Ordering::SeqCst),
            false => clock.advance(secs(18)),
        }
        assert_eq!(new.tick().await.unwrap(), Role::Leader { epoch: 2 });
    }
}

/// A referee that answers reads with an old copy, as a slow node sees it.
#[derive(Clone)]
struct Stale {
    inner: MemStore,
    copy: Option<(Vec<u8>, Version)>,
}

impl ObjectStore for Stale {
    async fn get(&self, key: &str) -> Result<Option<(Vec<u8>, Version)>, StoreError> {
        match &self.copy {
            Some(c) => Ok(Some(c.clone())),
            None => self.inner.get(key).await,
        }
    }

    async fn put(&self, key: &str, data: &[u8], cond: Cond) -> Result<Version, StoreError> {
        self.inner.put(key, data, cond).await
    }

    async fn list(&self, prefix: &str) -> Result<Vec<String>, StoreError> {
        self.inner.list(prefix).await
    }
}

#[tokio::test]
async fn two_followers_race_and_one_wins() {
    let store = MemStore::new();
    let clock = ManualClock::new();
    let mut a = node(&store, &clock, "a");
    let mut b = node(&store, &clock, "b");
    a.tick().await.unwrap();
    b.tick().await.unwrap();

    // c read the record before b took over, and still sees that copy.
    let copy = store.get(LEASE).await.unwrap();
    let stale = Stale {
        inner: store.clone(),
        copy,
    };
    let mut c = Elector::new(stale, clock.clone(), LEASE, "c", cfg());
    c.tick().await.unwrap();

    clock.advance(secs(18));
    assert_eq!(b.tick().await.unwrap(), Role::Leader { epoch: 2 });
    // c's takeover uses the old version, so the referee refuses it.
    assert_eq!(c.tick().await.unwrap(), Role::Follower { leader: None });
    assert_eq!(b.tick().await.unwrap(), Role::Leader { epoch: 2 });
}

#[tokio::test]
async fn after_a_takeover_the_other_followers_follow_the_new_leader() {
    let store = MemStore::new();
    let clock = ManualClock::new();
    let mut a = node(&store, &clock, "a");
    let mut b = node(&store, &clock, "b");
    let mut c = node(&store, &clock, "c");
    a.tick().await.unwrap();
    b.tick().await.unwrap();
    c.tick().await.unwrap();

    clock.advance(secs(18));
    assert_eq!(b.tick().await.unwrap(), Role::Leader { epoch: 2 });
    assert_eq!(
        c.tick().await.unwrap(),
        Role::Follower {
            leader: Some("b".into())
        }
    );
}

#[tokio::test]
async fn an_old_epoch_cannot_claim_the_manifest() {
    let store = MemStore::new();
    let _ = Fence::claim(store.clone(), MANIFEST, 3).await.unwrap();
    let err = Fence::claim(store.clone(), MANIFEST, 2)
        .await
        .err()
        .unwrap();
    assert!(
        matches!(
            err,
            FenceError::Fenced {
                mine: 2,
                current: 3
            }
        ),
        "{err:?}"
    );
}

#[tokio::test]
async fn folder_store_writes_are_conditional() {
    let dir = tempfile::tempdir().unwrap();
    let s = FolderStore::new(dir.path()).unwrap();

    assert!(s.get("spaces/x/lease").await.unwrap().is_none());
    let v1 = s
        .put("spaces/x/lease", b"one", Cond::IfAbsent)
        .await
        .unwrap();
    assert!(matches!(
        s.put("spaces/x/lease", b"two", Cond::IfAbsent).await,
        Err(StoreError::Conflict)
    ));
    let v2 = s
        .put("spaces/x/lease", b"two", Cond::IfMatch(v1.clone()))
        .await
        .unwrap();
    assert!(matches!(
        s.put("spaces/x/lease", b"three", Cond::IfMatch(v1)).await,
        Err(StoreError::Conflict)
    ));
    assert_eq!(
        s.get("spaces/x/lease").await.unwrap(),
        Some((b"two".to_vec(), v2))
    );
}

#[tokio::test]
async fn proof_on_a_folder_referee() {
    let dir = tempfile::tempdir().unwrap();
    let store = FolderStore::new(dir.path()).unwrap();
    let clock = ManualClock::new();
    let mut a = node(&store, &clock, "a");
    let mut b = node(&store, &clock, "b");

    a.tick().await.unwrap();
    let (mut a_fence, _) = Fence::claim(store.clone(), MANIFEST, 1).await.unwrap();
    b.tick().await.unwrap();
    clock.advance(secs(18));
    assert_eq!(b.tick().await.unwrap(), Role::Leader { epoch: 2 });
    Fence::claim(store.clone(), MANIFEST, 2).await.unwrap();
    assert!(matches!(
        a_fence.write(b"late").await,
        Err(FenceError::Fenced {
            mine: 1,
            current: 2
        })
    ));
}

#[tokio::test]
async fn a_retired_lease_is_never_taken_again() {
    let store = MemStore::new();
    let clock = ManualClock::new();
    let mut a = node(&store, &clock, "a");
    let mut b = node(&store, &clock, "b");
    assert_eq!(a.tick().await.unwrap(), Role::Leader { epoch: 1 });
    assert_eq!(
        b.tick().await.unwrap(),
        Role::Follower {
            leader: Some("a".into())
        }
    );

    // The store moved: the leader retires its lease.
    a.retire("azure+https://example.test/c").await.unwrap();
    assert_eq!(a.role(), Role::Follower { leader: None });

    // Not after the lease time, not by the same node after a restart.
    clock.advance(secs(60));
    assert_eq!(b.tick().await.unwrap(), Role::Follower { leader: None });
    assert_eq!(b.moved_to(), Some("azure+https://example.test/c"));
    let mut again = node(&store, &clock, "a");
    assert_eq!(again.tick().await.unwrap(), Role::Follower { leader: None });
    clock.advance(secs(60));
    assert_eq!(b.tick().await.unwrap(), Role::Follower { leader: None });

    // A follower cannot retire a lease that it does not hold.
    assert!(matches!(b.retire("x").await, Err(StoreError::Conflict)));
}

fn short() -> ElectorConfig {
    ElectorConfig {
        ttl: secs(10),
        grace: secs(2),
    }
}

fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

/// A follower reads the record every second, and its last turn comes at
/// the moment that the record it saw can run out: no slow poll in between.
#[tokio::test]
async fn a_follower_turns_at_the_moment_the_lease_can_run_out() {
    let store = MemStore::new();
    let clock = ManualClock::new();
    let mut a = Elector::new(store.clone(), clock.clone(), LEASE, "a", short());
    let mut b = Elector::new(store.clone(), clock.clone(), LEASE, "b", short());
    assert_eq!(a.tick().await.unwrap(), Role::Leader { epoch: 1 });
    // The leader renews at a third of the lease.
    assert_eq!(a.next_tick(), ms(3333) + Duration::from_nanos(333_333));
    b.tick().await.unwrap();
    assert_eq!(b.next_tick(), FOLLOW_POLL);

    // a is gone. b reads each second until the last second.
    for _ in 0..11 {
        clock.advance(b.next_tick());
        assert!(matches!(b.tick().await.unwrap(), Role::Follower { .. }));
    }
    assert_eq!(b.next_tick(), secs(1));
    clock.advance(ms(400));
    b.tick().await.unwrap();
    assert_eq!(b.next_tick(), ms(600), "the turn at the end of ttl + grace");
    clock.advance(b.next_tick());
    assert_eq!(b.tick().await.unwrap(), Role::Leader { epoch: 2 });
    assert_eq!(b.took(), Some(&Took::Expired(secs(12))));
}

/// A leader whose renewals do not get through is due again at once (the
/// lease task spaces the turns after an error), and steps down at the end
/// of its lease.
#[tokio::test]
async fn a_leader_that_cannot_renew_steps_down_at_the_end_of_its_lease() {
    let store = MemStore::new();
    let referee = Flaky::new(&store);
    let clock = ManualClock::new();
    let mut a = Elector::new(referee.clone(), clock.clone(), LEASE, "a", short());
    a.tick().await.unwrap();
    referee.set_down(true);
    clock.advance(ms(9500));
    assert_eq!(a.next_tick(), Duration::ZERO);
    assert!(a.tick().await.is_err());
    assert_eq!(a.role(), Role::Leader { epoch: 1 });
    clock.advance(ms(500));
    assert_eq!(a.tick().await.unwrap(), Role::Follower { leader: None });
}

/// The leader renews a third of the lease after the start of its last
/// renewal: a renewal that took long does not push the next one back.
#[tokio::test]
async fn a_slow_renewal_does_not_push_the_next_one_back() {
    let store = MemStore::new();
    let clock = ManualClock::new();
    let slow = Slow {
        inner: store.clone(),
        clock: clock.clone(),
        delay: ms(1500),
    };
    let mut a = Elector::new(slow, clock.clone(), LEASE, "a", short());
    assert_eq!(a.tick().await.unwrap(), Role::Leader { epoch: 1 });
    // The first write took 1.5 s: the renewal is due 3.33 s after its start.
    assert_eq!(a.next_tick(), ms(1833) + Duration::from_nanos(333_333));
    // Each renewal takes 1.5 s; a turn that comes when it is due keeps the
    // lease for a minute, at its epoch.
    for _ in 0..30 {
        clock.advance(a.next_tick());
        assert_eq!(a.tick().await.unwrap(), Role::Leader { epoch: 1 });
    }
    assert_eq!(record(&store).await.epoch, 1);
}

/// The turn of the leader comes late, after its lease ran out (a stalled
/// process, a slow disk): no node took the lease in between, so its
/// conditional renewal goes through and it keeps the lease at its epoch.
/// This is what a CI runner hit: the lease of the default space went from
/// epoch 1 to 2 with no other node, and the space closed and opened again.
#[tokio::test]
async fn a_late_renewal_keeps_the_lease_at_its_epoch() {
    let store = MemStore::new();
    let clock = ManualClock::new();
    let mut a = node(&store, &clock, "a");
    let mut b = node(&store, &clock, "b");
    assert_eq!(a.tick().await.unwrap(), Role::Leader { epoch: 1 });
    b.tick().await.unwrap();

    // a's turn comes 16 s later, past its 15 s lease; b still waits (18 s).
    clock.advance(secs(16));
    assert_eq!(a.tick().await.unwrap(), Role::Leader { epoch: 1 });
    let rec = record(&store).await;
    assert_eq!((rec.holder.as_str(), rec.epoch, rec.beat), ("a", 1, 1));
    assert_eq!(a.took(), Some(&Took::First));

    // b saw the renewal, so it counts again from it: no takeover.
    clock.advance(secs(5));
    assert_eq!(
        b.tick().await.unwrap(),
        Role::Follower {
            leader: Some("a".into())
        }
    );
    clock.advance(secs(5));
    assert_eq!(a.tick().await.unwrap(), Role::Leader { epoch: 1 });
}

/// A late turn after another node took the lease: the conditional renewal
/// is refused, and the old leader steps down.
#[tokio::test]
async fn a_late_renewal_after_a_takeover_steps_down() {
    let store = MemStore::new();
    let clock = ManualClock::new();
    let mut a = node(&store, &clock, "a");
    let mut b = node(&store, &clock, "b");
    a.tick().await.unwrap();
    b.tick().await.unwrap();
    clock.advance(secs(18));
    assert_eq!(b.tick().await.unwrap(), Role::Leader { epoch: 2 });
    assert_eq!(a.tick().await.unwrap(), Role::Follower { leader: None });
    let rec = record(&store).await;
    assert_eq!((rec.holder.as_str(), rec.epoch), ("b", 2));
}

/// A late turn while the referee is down: the leader cannot learn whether
/// another node took the lease, so it steps down.
#[tokio::test]
async fn a_late_turn_with_the_referee_down_steps_down() {
    let store = MemStore::new();
    let referee = Flaky::new(&store);
    let clock = ManualClock::new();
    let mut a = Elector::new(referee.clone(), clock.clone(), LEASE, "a", cfg());
    a.tick().await.unwrap();
    referee.set_down(true);
    clock.advance(secs(16));
    assert_eq!(a.tick().await.unwrap(), Role::Follower { leader: None });
}

/// Nodes with different lease lengths: the follower waits for the longer
/// lease of the holder, which the record names.
#[tokio::test]
async fn a_follower_waits_for_the_longer_lease_of_the_holder() {
    let store = MemStore::new();
    let clock = ManualClock::new();
    let mut a = node(&store, &clock, "a"); // 15 s
    let mut b = Elector::new(store.clone(), clock.clone(), LEASE, "b", short());
    a.tick().await.unwrap();
    b.tick().await.unwrap();
    clock.advance(secs(16));
    assert!(matches!(b.tick().await.unwrap(), Role::Follower { .. }));
    clock.advance(secs(1));
    assert_eq!(b.tick().await.unwrap(), Role::Leader { epoch: 2 });
}

/// A record of a node of an earlier version does not name its lease
/// length: the follower counts the old default, 15 s.
#[tokio::test]
async fn a_record_with_no_lease_length_counts_as_the_old_default() {
    let store = MemStore::new();
    let clock = ManualClock::new();
    let old = br#"{"holder":"a","epoch":4,"beat":9,"released":false}"#;
    store.put(LEASE, old, Cond::IfAbsent).await.unwrap();
    let mut b = Elector::new(store.clone(), clock.clone(), LEASE, "b", short());
    b.tick().await.unwrap();
    clock.advance(LEGACY_TTL + secs(2) - ms(1));
    assert!(matches!(b.tick().await.unwrap(), Role::Follower { .. }));
    clock.advance(ms(1));
    assert_eq!(b.tick().await.unwrap(), Role::Leader { epoch: 5 });
}

/// A referee that writes, then loses the answer of the next write while
/// `lose` is set (a timeout after the write landed).
#[derive(Clone)]
struct Lossy {
    inner: MemStore,
    lose: Arc<AtomicBool>,
}

impl ObjectStore for Lossy {
    async fn get(&self, key: &str) -> Result<Option<(Vec<u8>, Version)>, StoreError> {
        self.inner.get(key).await
    }

    async fn put(&self, key: &str, data: &[u8], cond: Cond) -> Result<Version, StoreError> {
        let v = self.inner.put(key, data, cond).await?;
        if self.lose.swap(false, Ordering::SeqCst) {
            return Err(StoreError::Io(std::io::Error::other("timed out")));
        }
        Ok(v)
    }

    async fn list(&self, prefix: &str) -> Result<Vec<String>, StoreError> {
        self.inner.list(prefix).await
    }
}

/// A renewal lands but its answer is lost: the next renewal is refused, the
/// leader reads its own record and keeps the lease at the same epoch.
#[tokio::test]
async fn a_lost_answer_to_a_renewal_keeps_the_lease_at_its_epoch() {
    let store = MemStore::new();
    let lose = Arc::new(AtomicBool::new(false));
    let referee = Lossy {
        inner: store.clone(),
        lose: lose.clone(),
    };
    let clock = ManualClock::new();
    let mut a = Elector::new(referee, clock.clone(), LEASE, "a", cfg());
    let mut b = node(&store, &clock, "b");
    assert_eq!(a.tick().await.unwrap(), Role::Leader { epoch: 1 });
    b.tick().await.unwrap();

    clock.advance(secs(5));
    lose.store(true, Ordering::SeqCst);
    assert!(a.tick().await.is_err());
    assert_eq!(
        (record(&store).await.epoch, record(&store).await.beat),
        (1, 1)
    );

    clock.advance(secs(5));
    assert_eq!(a.tick().await.unwrap(), Role::Leader { epoch: 1 });
    assert_eq!(a.took(), Some(&Took::First));
    // The next renewal goes through on the version that it read.
    clock.advance(secs(5));
    assert_eq!(a.tick().await.unwrap(), Role::Leader { epoch: 1 });
    let rec = record(&store).await;
    assert_eq!((rec.holder.as_str(), rec.epoch, rec.beat), ("a", 1, 2));
    assert_eq!(
        b.tick().await.unwrap(),
        Role::Follower {
            leader: Some("a".into())
        }
    );
}

/// A renewal's answer is lost and another node takes the lease: the next
/// renewal is refused, the record is not this one, the leader steps down.
#[tokio::test]
async fn a_lost_answer_then_a_takeover_steps_down() {
    let store = MemStore::new();
    let lose = Arc::new(AtomicBool::new(false));
    let referee = Lossy {
        inner: store.clone(),
        lose: lose.clone(),
    };
    let clock = ManualClock::new();
    let mut a = Elector::new(referee, clock.clone(), LEASE, "a", cfg());
    let mut b = node(&store, &clock, "b");
    a.tick().await.unwrap();
    clock.advance(secs(5));
    lose.store(true, Ordering::SeqCst);
    assert!(a.tick().await.is_err());
    b.tick().await.unwrap();
    clock.advance(secs(18));
    assert_eq!(b.tick().await.unwrap(), Role::Leader { epoch: 2 });
    assert_eq!(a.tick().await.unwrap(), Role::Follower { leader: None });
    let rec = record(&store).await;
    assert_eq!((rec.holder.as_str(), rec.epoch), ("b", 2));
}
