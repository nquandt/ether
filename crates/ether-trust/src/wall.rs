//! Wall time in unix seconds. Certificates use wall time, because they must
//! mean the same on every node. Leader election never uses it.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

pub trait Wall: Send + Sync + 'static {
    fn unix(&self) -> u64;
}

#[derive(Clone, Copy, Default)]
pub struct SystemWall;

impl Wall for SystemWall {
    fn unix(&self) -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0)
    }
}

/// A wall clock for tests. Clones share the same time.
#[derive(Clone)]
pub struct ManualWall(Arc<AtomicU64>);

impl ManualWall {
    pub fn new(start: u64) -> Self {
        ManualWall(Arc::new(AtomicU64::new(start)))
    }

    pub fn advance(&self, secs: u64) {
        self.0.fetch_add(secs, Ordering::SeqCst);
    }
}

impl Wall for ManualWall {
    fn unix(&self) -> u64 {
        self.0.load(Ordering::SeqCst)
    }
}
