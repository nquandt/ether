//! What `ether-operations` needs from the runs and from the updater.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use ether_core::Core;
use ether_install::update::Updater;
use ether_sandbox::sandbox::Capacity;

use crate::dispatch::{self, Board};
use crate::kept::Keeper;

/// The sandboxes of this node, and what the others say of theirs.
pub struct Sandboxes {
    pub board: Arc<Board>,
    pub keeper: Arc<Keeper>,
    pub image_missing: Arc<AtomicBool>,
    pub running: Arc<AtomicUsize>,
}

impl ether_operations::Sandboxes for Sandboxes {
    /// The sandbox capacity of this node now, with the free slots and the time
    /// of this moment.
    fn mine(&self) -> Option<Capacity> {
        let mut c = self.board.mine()?;
        c.image_missing = self.image_missing.load(Ordering::SeqCst);
        c.free = dispatch::free(&c, self.running());
        let (idle, suspended) = self.keeper.count();
        c.idle = idle as u32;
        c.suspended = suspended as u32;
        c.at = ether_data::util::now_ms();
        Some(c)
    }

    fn others(&self) -> Vec<(String, Capacity)> {
        self.board.live(ether_data::util::now_ms())
    }

    fn running(&self) -> usize {
        self.running.load(Ordering::SeqCst)
    }
}

/// The updater of this node, as the routes use it.
pub fn updater(core: Arc<Core>, updater: Arc<Updater>) -> ether_operations::Updater {
    ether_operations::Updater {
        wake: updater.wake.clone(),
        check: Box::new(move |now| {
            let (core, updater) = (core.clone(), updater.clone());
            Box::pin(async move {
                updater.check_now(&core, now).await;
            })
        }),
    }
}
