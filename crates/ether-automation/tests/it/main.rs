//! What starts work by itself: the schedules, the triggers and the work items
//! of Azure DevOps. No node starts: the tests call the two loops with a clock
//! of their own, and read what is in the store. What needs the Inbox, the
//! outbox or the start of an item is in the tests of `ether-e2e`.

mod access;
mod triggers;
mod work_source;
mod world;
