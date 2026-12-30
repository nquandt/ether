//! What `ether-operations` needs from the runs and from the updater.

use std::sync::Arc;

use ether_core::Core;
use ether_install::update::Updater;
use ether_sandbox::sandbox::Capacity;

use ether_run_sandboxes::kept::Keeper;
use ether_run_sandboxes::slots::Slots;

/// The sandboxes of this node, and what the others say of theirs.
pub struct Sandboxes {
    pub slots: Arc<Slots>,
    pub keeper: Arc<Keeper>,
}

impl ether_operations::Sandboxes for Sandboxes {
    /// The sandbox capacity of this node now, with the free slots and the time
    /// of this moment.
    fn mine(&self) -> Option<Capacity> {
        let mut c = self.slots.now(self.slots.board.mine()?);
        let (idle, suspended) = self.keeper.count();
        c.idle = idle as u32;
        c.suspended = suspended as u32;
        c.at = ether_data::util::now_ms();
        Some(c)
    }

    fn others(&self) -> Vec<(String, Capacity)> {
        self.slots.board.live(ether_data::util::now_ms())
    }

    fn running(&self) -> usize {
        self.slots.running()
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
