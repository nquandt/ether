//! The tests of voice to text, as one program. They start no node: the router
//! has a `Core` of `ether-testkit`, and the other nodes are a fake. The tests
//! with real nodes are in `crates/ether-e2e/tests/dictation.rs`.

mod dictation;
mod nodes;
