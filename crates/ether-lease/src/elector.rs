use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::clock::Clock;
use crate::store::{Cond, ObjectStore, StoreError, Version};

/// The lease record of one space on the referee.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeaseRecord {
    /// The node that leads the space.
    pub holder: String,
    /// The process of the holder that leads ([`process_instance`]): two
    /// processes with one node ID (an old and a new container revision) are
    /// two holders. A record with none is from a node of an earlier version,
    /// and counts as another process.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance: Option<String>,
    /// Goes up by one at each change of leader.
    pub epoch: u64,
    /// Goes up by one at each renewal, so followers see that the leader lives.
    pub beat: u64,
    /// The leader gave the lease up (planned handover). Any node may take it now.
    pub released: bool,
    /// The store of the deployment moved to another location (shown without
    /// a secret). Nobody takes this lease again: a node that still names
    /// this referee stays a follower, so the old store never gets a second
    /// leader.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub moved: Option<String>,
    /// The lease length of the holder, in ms: a follower waits at least
    /// this long (plus its grace) before a takeover, also when its own
    /// lease length is shorter. A record with none is from a node of an
    /// earlier version, whose lease was [`LEGACY_TTL`] at most by default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ttl_ms: Option<u64>,
}

/// The ID of this process: random, made once per process. Leases name it
/// next to the node ID, so that a lease counts as "mine" only for the
/// process that holds it, not for another copy of the node with the same
/// key.
pub fn process_instance() -> &'static str {
    use std::hash::{BuildHasher, Hasher};
    static ID: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    ID.get_or_init(|| {
        // Two hashers with the process's random keys, over the process ID
        // and the time: 128 bits, unlike any other process's.
        let state = std::collections::hash_map::RandomState::new();
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default();
        let mut words = [0u64; 2];
        for (i, w) in words.iter_mut().enumerate() {
            let mut h = state.build_hasher();
            h.write_u128(nanos);
            h.write_u32(std::process::id());
            h.write_usize(i);
            *w = h.finish();
        }
        format!("{:016x}{:016x}", words[0], words[1])
    })
}

/// The lease length that a follower assumes for a record that does not say
/// (a leader of an earlier version, whose default was 15 s).
pub const LEGACY_TTL: Duration = Duration::from_secs(15);

/// How often a follower reads the lease record, at most. The takeover can
/// come only `ttl + grace` after the follower first saw the last renewal,
/// so a read once a second puts it at most a second after the earliest
/// safe time. See [`Elector::next_tick`].
pub const FOLLOW_POLL: Duration = Duration::from_secs(1);

#[derive(Clone, Debug)]
pub struct ElectorConfig {
    /// How long a renewal keeps the lease, measured on the leader's own clock
    /// from the start of the renewal.
    pub ttl: Duration,
    /// Extra time that a follower waits after `ttl` before a takeover. It covers
    /// a difference in clock rate between nodes.
    pub grace: Duration,
}

impl Default for ElectorConfig {
    fn default() -> Self {
        Self {
            ttl: Duration::from_secs(15),
            grace: Duration::from_secs(3),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Role {
    Follower { leader: Option<String> },
    Leader { epoch: u64 },
}

/// Why this node took the lease, at its last takeover (for the log).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Took {
    /// There was no record yet.
    First,
    /// The leader gave the lease up.
    Released,
    /// The record named this node and this process ([`process_instance`]):
    /// this process held it before (for example before it left the space).
    Mine,
    /// The record did not change for this long on this node's clock.
    Expired(Duration),
}

impl std::fmt::Display for Took {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Took::First => write!(f, "the first lease"),
            Took::Released => write!(f, "the leader released it"),
            Took::Mine => write!(f, "this process held it before"),
            Took::Expired(d) => write!(f, "no renewal seen for {:.1} s", d.as_secs_f64()),
        }
    }
}

/// The last lease record that a follower read.
struct Seen {
    version: Version,
    /// When this node first saw this version (after the read).
    at: Duration,
    /// How long the record must stay the same before a takeover.
    wait: Duration,
}

enum State {
    Follower {
        seen: Option<Seen>,
        leader: Option<String>,
    },
    Leader {
        record: LeaseRecord,
        version: Version,
        /// After this time on our clock, we may no longer act as leader.
        valid_until: Duration,
        /// The start of the first renewal since the last answered one whose
        /// answer was lost (the referee may have written it). The renewals
        /// in between all write the same record.
        unanswered: Option<Duration>,
    },
}

/// Runs the leader lease of one space for one node.
///
/// Call [`Elector::tick`] when [`Elector::next_tick`] says: a leader renews
/// three times per `ttl`; a follower reads the record every
/// [`FOLLOW_POLL`], and once more at the moment the lease can run out. A
/// follower takes over only when the record has not changed for
/// `ttl + grace` on its own clock (the longer `ttl` of this node and of the
/// holder), so nodes never compare clocks. A leader stops at `valid_until`
/// when the referee cannot be reached; a leader whose turn comes after
/// `valid_until` keeps the lease, at the same epoch, only if its
/// conditional renewal shows that nobody took it (see [`Elector::tick`]).
pub struct Elector<S, C> {
    store: S,
    clock: C,
    key: String,
    me: String,
    /// This process ([`process_instance`], or [`Elector::with_instance`]).
    instance: String,
    cfg: ElectorConfig,
    /// See [`Elector::with_elder`].
    elder: Arc<AtomicBool>,
    state: State,
    /// The last record said the store moved there.
    moved: Option<String>,
    /// Why this node took the lease the last time.
    took: Option<Took>,
}

impl<S: ObjectStore, C: Clock> Elector<S, C> {
    pub fn new(store: S, clock: C, key: &str, me: &str, cfg: ElectorConfig) -> Self {
        Self {
            store,
            clock,
            key: key.to_string(),
            me: me.to_string(),
            instance: process_instance().to_string(),
            cfg,
            elder: Default::default(),
            state: State::Follower {
                seen: None,
                leader: None,
            },
            moved: None,
            took: None,
        }
    }

    /// The same elector for another process of the node (tests that run
    /// two copies of one node in one process).
    pub fn with_instance(mut self, instance: &str) -> Self {
        self.instance = instance.to_string();
        self
    }

    /// While `elder` is true, an older process of this node still works. A
    /// lease that another node released is then left to it, and to the other
    /// nodes: once this process led, the older one could write nothing (a
    /// node does not call its own ID), so its runs could not hand over. This
    /// process still takes a lease that the older one released, and one that
    /// ran out or that nobody took for as long.
    pub fn with_elder(mut self, elder: Arc<AtomicBool>) -> Self {
        self.elder = elder;
        self
    }

    /// Why this node took the lease, at its last takeover.
    pub fn took(&self) -> Option<&Took> {
        self.took.as_ref()
    }

    /// How long to wait before the next [`Elector::tick`]. A leader renews
    /// a third of `ttl` after the start of its last renewal (not after its
    /// end: a slow write to the referee must not push the next renewal
    /// back), so a renewal that is late by up to two thirds of `ttl` still
    /// comes in time. A follower reads the record every [`FOLLOW_POLL`]
    /// (at most a third of `ttl`), and at the moment that the record it
    /// saw can run out, so a takeover does not wait for a slow poll.
    pub fn next_tick(&self) -> Duration {
        let now = self.clock.now();
        let poll = FOLLOW_POLL.min(self.cfg.ttl / 3);
        match &self.state {
            State::Leader { valid_until, .. } => {
                // `valid_until` is the start of the last renewal plus `ttl`.
                let due = valid_until.saturating_sub(self.cfg.ttl) + self.cfg.ttl / 3;
                due.saturating_sub(now)
            }
            State::Follower { seen: Some(s), .. } if self.moved.is_none() => {
                poll.min((s.at + s.wait).saturating_sub(now))
            }
            State::Follower { .. } => poll,
        }
    }

    /// Where the store moved, if the lease record says it moved. The node
    /// then stays a follower of this lease.
    pub fn moved_to(&self) -> Option<&str> {
        self.moved.as_deref()
    }

    pub fn role(&self) -> Role {
        match &self.state {
            State::Follower { leader, .. } => Role::Follower {
                leader: leader.clone(),
            },
            State::Leader { record, .. } => Role::Leader {
                epoch: record.epoch,
            },
        }
    }

    /// Renews the lease, or checks whether this node can take it.
    ///
    /// A leader whose last renewal is older than `ttl` (its turn came late:
    /// a stalled process or a slow referee) still renews with a conditional
    /// write on the version that it wrote last. That write goes through only
    /// if no node took the lease in between (a takeover is a write, so it
    /// changes the version): the lease never had another holder, and it
    /// stays with this process at the same epoch. If the write is refused,
    /// or the referee cannot be reached, the leader steps down. (Stepping
    /// down at once would close the space, take the lease back at a higher
    /// epoch with [`Took::Mine`] at the next turn and open the space again:
    /// requests in between would find no leader.)
    ///
    /// A renewal whose answer was lost (a timeout) may still have landed.
    /// When the next renewal is refused with a conflict, the leader reads
    /// the record: if it is exactly the record that this renewal writes
    /// (same holder, instance, epoch and beat), the earlier write landed and
    /// nobody took the lease since, so the leader keeps it at the same epoch
    /// with the version that it read. Any other record steps it down.
    pub async fn tick(&mut self) -> Result<Role, StoreError> {
        let now = self.clock.now();
        match &self.state {
            State::Leader {
                record,
                version,
                valid_until,
                unanswered,
            } => {
                let lapsed = now >= *valid_until;
                let valid_until = *valid_until;
                let unanswered = *unanswered;
                let next = LeaseRecord {
                    beat: record.beat + 1,
                    ..record.clone()
                };
                let cond = Cond::IfMatch(version.clone());
                match self.store.put(&self.key, &encode(&next), cond).await {
                    Ok(v) => {
                        self.state = State::Leader {
                            record: next,
                            version: v,
                            valid_until: now + self.cfg.ttl,
                            unanswered: None,
                        };
                    }
                    Err(StoreError::Conflict) => {
                        self.landed(next, valid_until, unanswered).await;
                    }
                    // The lease ran out and the referee cannot say whether
                    // another node took it: another node may lead already.
                    Err(_) if lapsed => self.step_down(None),
                    // The referee is not reachable: keep the lease until
                    // valid_until. The write may have landed all the same.
                    Err(e) => {
                        if let State::Leader { unanswered: u, .. } = &mut self.state {
                            u.get_or_insert(now);
                        }
                        return Err(e);
                    }
                }
            }
            State::Follower { .. } => self.follow(now).await?,
        }
        Ok(self.role())
    }

    /// A renewal that writes `next` was refused with a conflict. If the
    /// record on the referee is `next`, an earlier renewal whose answer was
    /// lost wrote it: keep the lease, at the version read. A follower counts
    /// from when it first saw that record, which is after the start of the
    /// unanswered renewal, so the lease runs from that start (or, if none
    /// is known, from the last answered one). Else another node took the
    /// lease, or the referee cannot say: step down.
    async fn landed(
        &mut self,
        next: LeaseRecord,
        valid_until: Duration,
        unanswered: Option<Duration>,
    ) {
        let read = match self.store.get(&self.key).await {
            Ok(Some((raw, version))) => decode(&raw).ok().map(|r| (r, version)),
            _ => None,
        };
        match read {
            Some((record, version)) if record == next => {
                let valid_until = unanswered.map_or(valid_until, |at| at + self.cfg.ttl);
                self.state = State::Leader {
                    record,
                    version,
                    valid_until,
                    unanswered: None,
                };
            }
            _ => self.step_down(None),
        }
    }

    /// Gives the lease up, so another node can take it at once.
    pub async fn release(&mut self) -> Result<(), StoreError> {
        if let State::Leader {
            record, version, ..
        } = &self.state
        {
            let next = LeaseRecord {
                released: true,
                beat: record.beat + 1,
                ..record.clone()
            };
            let res = self
                .store
                .put(&self.key, &encode(&next), Cond::IfMatch(version.clone()))
                .await;
            self.step_down(None);
            match res {
                Ok(_) | Err(StoreError::Conflict) => {}
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    /// Ends the lease for good, because the store moved to `to`: the record
    /// says so, and no node takes it again ([`LeaseRecord::moved`]). Only a
    /// leader can retire its lease; the write is conditional on the version
    /// that it holds, so the lease never has a second holder in between.
    /// A conflict means that this node had lost the lease already.
    pub async fn retire(&mut self, to: &str) -> Result<(), StoreError> {
        let State::Leader {
            record, version, ..
        } = &self.state
        else {
            return Err(StoreError::Conflict);
        };
        let next = LeaseRecord {
            beat: record.beat + 1,
            moved: Some(to.to_string()),
            ..record.clone()
        };
        let res = self
            .store
            .put(&self.key, &encode(&next), Cond::IfMatch(version.clone()))
            .await;
        self.step_down(None);
        if res.is_ok() {
            self.moved = Some(to.to_string());
        }
        res.map(|_| ())
    }

    async fn follow(&mut self, now: Duration) -> Result<(), StoreError> {
        let Some((raw, version)) = self.store.get(&self.key).await? else {
            let first = LeaseRecord {
                holder: self.me.clone(),
                instance: Some(self.instance.clone()),
                epoch: 1,
                beat: 0,
                released: false,
                moved: None,
                ttl_ms: Some(self.ttl_ms()),
            };
            return self.take(first, Cond::IfAbsent, now, Took::First).await;
        };
        let record: LeaseRecord = decode(&raw)?;
        if let Some(to) = record.moved {
            // The store moved: never lead here again.
            self.moved = Some(to);
            self.step_down(None);
            return Ok(());
        }
        let State::Follower { seen, .. } = &self.state else {
            unreachable!()
        };
        // The time after the read: the renewal that made this version may
        // have landed while the read was on its way, so the read's start
        // would be too early.
        let read = self.clock.now();
        let since = match seen {
            Some(s) if s.version == version => s.at,
            _ => read,
        };
        let holder_ttl = record
            .ttl_ms
            .map(Duration::from_millis)
            .unwrap_or(LEGACY_TTL);
        let wait = self.cfg.ttl.max(holder_ttl) + self.cfg.grace;
        let still = read.saturating_sub(since);
        let expired = still >= wait;
        // A record with this node's ID and this process's instance was held
        // by this process before. Another process with the same node ID (a
        // new container revision next to the old one, or a restart after a
        // crash) waits for the lease to run out like any other node, so two
        // copies of one node never take the lease from each other.
        let mine =
            record.holder == self.me && record.instance.as_deref() == Some(self.instance.as_str());
        let left = record.released && record.holder != self.me && self.elder.load(Ordering::SeqCst);
        let why = if record.released && !left {
            Some(Took::Released)
        } else if mine {
            Some(Took::Mine)
        } else if expired {
            Some(Took::Expired(still))
        } else {
            None
        };
        if let Some(why) = why {
            let next = LeaseRecord {
                holder: self.me.clone(),
                instance: Some(self.instance.clone()),
                epoch: record.epoch + 1,
                beat: 0,
                released: false,
                moved: None,
                ttl_ms: Some(self.ttl_ms()),
            };
            return self.take(next, Cond::IfMatch(version), now, why).await;
        }
        self.state = State::Follower {
            seen: Some(Seen {
                version,
                at: since,
                wait,
            }),
            // A released lease has no leader to send a request to.
            leader: (!record.released).then_some(record.holder),
        };
        Ok(())
    }

    async fn take(
        &mut self,
        record: LeaseRecord,
        cond: Cond,
        now: Duration,
        why: Took,
    ) -> Result<(), StoreError> {
        match self.store.put(&self.key, &encode(&record), cond).await {
            Ok(version) => {
                self.took = Some(why);
                self.state = State::Leader {
                    record,
                    version,
                    valid_until: now + self.cfg.ttl,
                    unanswered: None,
                };
                Ok(())
            }
            // Another node was faster. Read the new record at the next tick.
            Err(StoreError::Conflict) => {
                self.step_down(None);
                Ok(())
            }
            Err(e) => Err(e),
        }
    }

    fn ttl_ms(&self) -> u64 {
        u64::try_from(self.cfg.ttl.as_millis()).unwrap_or(u64::MAX)
    }

    fn step_down(&mut self, leader: Option<String>) {
        self.state = State::Follower { seen: None, leader };
    }
}

fn encode(r: &LeaseRecord) -> Vec<u8> {
    serde_json::to_vec(r).expect("a lease record always encodes")
}

fn decode(raw: &[u8]) -> Result<LeaseRecord, StoreError> {
    serde_json::from_slice(raw)
        .map_err(|e| StoreError::Io(std::io::Error::new(std::io::ErrorKind::InvalidData, e)))
}
