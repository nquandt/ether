//! The tests of the notifications, as one program. They start no node: the
//! router has a `Core` of `ether-testkit`, and the push service is a fake that
//! reads each message as the browser does. What needs a local session, a run or
//! the loop of a node is in `crates/ether-e2e/tests/notifications.rs`.

mod inbox;
mod items;
mod turns;
mod world;
