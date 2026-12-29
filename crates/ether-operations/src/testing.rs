//! For tests only (the feature `testing`): a fake of [`Sandboxes`], and the
//! promises of the trait.

use std::collections::BTreeMap;
use std::sync::Mutex;

use ether_data::util::now_ms;
use ether_sandbox::sandbox::Capacity;

use crate::Sandboxes;

/// Sandboxes that a test sets.
#[derive(Default)]
pub struct FakeSandboxes {
    pub mine: Mutex<Option<Capacity>>,
    pub others: Mutex<BTreeMap<String, Capacity>>,
    pub running: Mutex<usize>,
}

impl Sandboxes for FakeSandboxes {
    fn mine(&self) -> Option<Capacity> {
        let mut c = self.mine.lock().unwrap().clone()?;
        let running = self.running() as u32;
        c.free = match c.image_missing {
            true => 0,
            false => c.slots.saturating_sub(running),
        };
        Some(c)
    }

    fn others(&self) -> Vec<(String, Capacity)> {
        let all = self.others.lock().unwrap().clone();
        let on = |c: &Capacity| now_ms().saturating_sub(c.at) <= 30_000;
        all.into_iter().filter(|(_, c)| on(c)).collect()
    }

    fn running(&self) -> usize {
        *self.running.lock().unwrap()
    }
}

/// What [`sandboxes_contract`] sets in the world of a [`Sandboxes`].
pub trait SandboxesWorld {
    fn sandboxes(&self) -> &dyn Sandboxes;
    fn offer(&self, slots: u32, image_missing: bool);
    fn run(&self, running: usize);
    /// Another node says `slots`, `ago` ms ago.
    fn hear(&self, node: &str, slots: u32, ago: u64);
}

impl SandboxesWorld for FakeSandboxes {
    fn sandboxes(&self) -> &dyn Sandboxes {
        self
    }
    fn offer(&self, slots: u32, image_missing: bool) {
        *self.mine.lock().unwrap() = Some(Capacity {
            slots,
            image_missing,
            ..Default::default()
        });
    }
    fn run(&self, running: usize) {
        *self.running.lock().unwrap() = running;
    }
    fn hear(&self, node: &str, slots: u32, ago: u64) {
        let c = Capacity {
            slots,
            at: now_ms() - ago,
            ..Default::default()
        };
        self.others.lock().unwrap().insert(node.into(), c);
    }
}

/// The promises of [`Sandboxes`], for the fake and for the real one.
pub fn sandboxes_contract(w: &dyn SandboxesWorld) {
    let s = w.sandboxes();
    assert_eq!(s.mine(), None, "no agents here");
    assert_eq!(s.running(), 0);
    w.offer(3, false);
    w.run(2);
    assert_eq!(s.running(), 2);
    let free = || s.mine().map(|c| (c.slots, c.free));
    assert_eq!(free(), Some((3, 1)));
    w.run(5);
    assert_eq!(free(), Some((3, 0)), "more runs than slots");
    w.run(0);
    assert_eq!(free(), Some((3, 3)));
    w.offer(3, true);
    assert_eq!(free(), Some((3, 0)), "no image, no free slot");

    w.hear("node-b", 2, 0);
    w.hear("node-c", 9, 120_000);
    w.hear("node-a", 4, 1_000);
    let others: Vec<_> = s.others().into_iter().map(|(n, c)| (n, c.slots)).collect();
    assert_eq!(others, [("node-a".to_string(), 4), ("node-b".into(), 2)]);
}
