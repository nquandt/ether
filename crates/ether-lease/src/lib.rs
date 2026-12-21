//! Leader election for one space, and fenced writes.
//!
//! - A referee is an object store with conditional writes ([`ObjectStore`]).
//! - One lease record per space names the leader and its epoch ([`Elector`]).
//! - A new leader raises the epoch on the fence object of the space. After that,
//!   every write of an older leader is refused ([`Fence`]).
//!
//! Time comes from a [`Clock`]. Tests use [`ManualClock`], so no test waits.

mod clock;
mod elector;
mod fence;
mod store;

pub use clock::{Clock, ManualClock, SystemClock};
pub use elector::{
    Elector, ElectorConfig, FOLLOW_POLL, LEGACY_TTL, LeaseRecord, Role, Took, process_instance,
};
pub use fence::{Fence, FenceError};
pub use store::{Cond, FolderStore, MemStore, ObjectStore, StoreError, Version};
