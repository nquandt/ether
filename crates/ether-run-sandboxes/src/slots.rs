//! The slots of this node: how many runs it does at the same time, how many
//! it does now, and what it and the other nodes offer runs. The placement,
//! the sandboxes that stay between turns, the node record and the updater
//! share this one state.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use ether_sandbox::sandbox::Capacity;

use crate::dispatch::{self, Board};

/// What stays free for the computer itself when a sandbox starts, in MiB.
const RESERVE_MIB: u64 = 1024;

#[derive(Default)]
pub struct Slots {
    total: usize,
    running: AtomicUsize,
    image_missing: AtomicBool,
    group_shared: AtomicBool,
    /// The sandboxes that start now, and their memory in MiB: the computer
    /// does not count it yet.
    starting: Mutex<BTreeMap<String, u64>>,
    memory_short: AtomicBool,
    /// The sandbox capacities of this node and the others, for dispatch.
    pub board: Board,
}

impl Slots {
    pub fn new(total: usize, image_missing: bool) -> Arc<Slots> {
        Arc::new(Slots {
            total,
            image_missing: image_missing.into(),
            ..Slots::default()
        })
    }

    /// The setting: the runs that this node does at the same time.
    pub fn total(&self) -> usize {
        self.total
    }

    /// The runs that run on this node now. The warm sandboxes that also have
    /// a slot are not in it (see [`crate::kept::Keeper`]).
    pub fn running(&self) -> usize {
        self.running.load(Ordering::SeqCst)
    }

    /// Run `run` starts here. Only the placement does this, and it does one
    /// run after the other: so nothing comes between [`Slots::full`] and this.
    pub fn take(self: &Arc<Self>, run: &str) -> Slot {
        self.running.fetch_add(1, Ordering::SeqCst);
        Slot {
            slots: self.clone(),
            run: run.into(),
        }
    }

    /// No new run starts here now.
    pub fn full(&self) -> bool {
        self.image_missing() || self.running() >= self.total
    }

    /// The sandbox image is not on this computer yet: no runs until it is
    /// (see [`crate::sandbox_image`]).
    pub fn image_missing(&self) -> bool {
        self.image_missing.load(Ordering::SeqCst)
    }

    pub fn set_image_missing(&self, missing: bool) {
        self.image_missing.store(missing, Ordering::SeqCst);
    }

    /// Whether a sandbox of `mib` fits into `free`, next to the ones that
    /// start now.
    pub fn fits(&self, free: u64, mib: u64) -> bool {
        let starting: u64 = self.starting.lock().expect("lock").values().sum();
        free >= starting + mib + RESERVE_MIB
    }

    /// The sandbox of run `id` starts, and takes `mib`.
    pub fn starts(&self, id: &str, mib: u64) {
        self.starting.lock().expect("lock").insert(id.into(), mib);
    }

    /// It is there, or did not start: what it takes is in the free memory.
    pub fn started(&self, id: &str) {
        self.starting.lock().expect("lock").remove(id);
    }

    /// A queued run waits for memory here.
    pub fn set_memory_short(&self, short: bool) {
        self.memory_short.store(short, Ordering::SeqCst);
    }

    /// The node's sandbox group is shared (every gateway node reaches the
    /// same sandboxes, as on ACA): a sandbox outlives its gateway, so a run
    /// moves by reattach.
    pub fn group_shared(&self) -> bool {
        self.group_shared.load(Ordering::SeqCst)
    }

    /// The answer of the group's probe.
    pub fn set_group_shared(&self, shared: bool) {
        self.group_shared.store(shared, Ordering::SeqCst);
    }

    /// `mine`, the capacity of this node, with what is free of it now.
    pub fn now(&self, mut mine: Capacity) -> Capacity {
        mine.image_missing = self.image_missing();
        mine.memory_short = self.memory_short.load(Ordering::SeqCst);
        mine.free = dispatch::free(&mine, self.running());
        mine
    }
}

/// The slot of one run. Its drop gives it back, so also a task that ends in
/// an unexpected way leaves it free.
pub struct Slot {
    slots: Arc<Slots>,
    run: String,
}

impl Drop for Slot {
    fn drop(&mut self) {
        self.slots.started(&self.run);
        self.slots.running.fetch_sub(1, Ordering::SeqCst);
        if std::thread::panicking() {
            eprintln!(
                "run {}: its task failed unexpectedly; its slot is free again",
                self.run
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_node_is_full_with_all_slots_taken_or_with_no_image() {
        let s = Slots::new(2, true);
        let mine = || Capacity {
            slots: 2,
            ..Default::default()
        };
        assert!(s.full() && s.image_missing());
        assert_eq!((s.now(mine()).free, s.now(mine()).image_missing), (0, true));
        s.set_image_missing(false);
        assert_eq!((s.full(), s.running(), s.now(mine()).free), (false, 0, 2));
        let one = s.take("run-a");
        assert_eq!((s.full(), s.running(), s.now(mine()).free), (false, 1, 1));
        let _two = s.take("run-b");
        assert_eq!((s.full(), s.running(), s.now(mine()).free), (true, 2, 0));
        drop(one);
        assert_eq!((s.full(), s.running(), s.now(mine()).free), (false, 1, 1));
        assert!(Slots::new(0, false).full(), "no slots, no runs");
    }

    #[test]
    fn a_sandbox_that_starts_counts_until_it_is_there() {
        let s = Slots::new(2, false);
        assert!(s.fits(5120, 4096) && !s.fits(5119, 4096), "the reserve");
        let one = s.take("run-a");
        s.starts("run-a", 4096);
        assert!(!s.fits(9215, 4096) && s.fits(9216, 4096));
        s.started("run-a");
        assert!(s.fits(5120, 4096));
        // A run that ends while its sandbox starts takes nothing either.
        s.starts("run-a", 4096);
        drop(one);
        assert!(s.fits(5120, 4096));
        // Other nodes do not wait for a node with no memory left.
        s.set_memory_short(true);
        let mine = s.now(Capacity {
            slots: 2,
            ..Default::default()
        });
        assert_eq!((mine.free, mine.memory_short), (0, true));
    }
}
