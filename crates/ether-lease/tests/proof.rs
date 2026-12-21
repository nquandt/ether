//! Build step 1 proof: stop the leader; another node takes the lease with a
//! higher epoch; the old leader's next write is refused.
//!
//! All tests use a manual clock and an in-memory or folder referee. No test
//! sleeps, waits for a timeout or retries.

use std::time::Duration;

use ether_lease::{
    Cond, Elector, ElectorConfig, FOLLOW_POLL, Fence, FenceError, FolderStore, LEGACY_TTL,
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
async fn a_restarted_node_takes_its_own_lease_back_at_once() {
    let store = MemStore::new();
    let clock = ManualClock::new();
    let mut a = node(&store, &clock, "a");
    assert_eq!(a.tick().await.unwrap(), Role::Leader { epoch: 1 });
    // The process stops with no release, and the node starts again.
    drop(a);
    let mut again = node(&store, &clock, "a");
    assert_eq!(again.tick().await.unwrap(), Role::Leader { epoch: 2 });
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

#[tokio::test]
async fn a_leader_that_cannot_renew_stops_before_a_follower_takes_over() {
    let store = MemStore::new();
    let clock = ManualClock::new();
    let mut a = node(&store, &clock, "a");
    let mut b = node(&store, &clock, "b");
    a.tick().await.unwrap();
    b.tick().await.unwrap();

    // a's renewals do not arrive (it does not tick). At ttl, a may no longer lead,
    // but b still waits for the grace time.
    clock.advance(secs(15));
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

/// A leader whose renewals do not get through turns at the end of its
/// lease, and steps down then.
#[tokio::test]
async fn a_leader_turns_at_the_end_of_its_lease() {
    let store = MemStore::new();
    let clock = ManualClock::new();
    let mut a = Elector::new(store.clone(), clock.clone(), LEASE, "a", short());
    a.tick().await.unwrap();
    clock.advance(ms(9500));
    assert_eq!(a.next_tick(), ms(500));
    clock.advance(ms(500));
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
