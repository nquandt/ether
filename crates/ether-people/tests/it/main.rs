//! The tests of the people, as one program. They start no node: the router has
//! a `Core` of `ether-testkit`, and Microsoft Entra ID or another provider is a
//! fake. What needs runs, schedules or a second node is in
//! `crates/ether-e2e/tests/people.rs`.

mod entra;
mod leaving;
mod oidc;
mod pairing;
mod removal;
mod setup;
mod world;
