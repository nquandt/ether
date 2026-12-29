//! The settings that the nodes of the tests share.

use std::cell::Cell;

use ether_bucket::Location;
use ether_config::config::{NetworkKind, NodeConfig};

thread_local! {
    static GROUPED: Cell<bool> = const { Cell::new(false) };
}

/// The settings of a test node: only this computer, a free port, and no wait
/// to group writes. Tests write one thing after the other, so with the wait of
/// a real node (200 ms) each write takes that long.
pub fn config(referee: impl Into<Location>, spaces: Vec<String>) -> NodeConfig {
    let mut cfg = NodeConfig::new(referee, spaces, NetworkKind::Direct);
    cfg.http = "127.0.0.1:0".into();
    if !GROUPED.get() {
        cfg.ship_group_ms = 0;
    }
    cfg
}

/// Until it is dropped, [`config`] groups writes as a real node does. For a
/// test of what happens while a write waits for its ship: with no wait, two
/// requests at the same time can miss each other, and a mistake goes unseen.
/// It is for the thread of the test, so other tests do not see it.
#[allow(dead_code, reason = "the small test programs have no such test")]
#[must_use]
pub fn grouped() -> Grouped {
    GROUPED.set(true);
    Grouped
}

pub struct Grouped;

impl Drop for Grouped {
    fn drop(&mut self) {
        GROUPED.set(false);
    }
}

#[test]
fn only_a_grouped_test_waits() {
    let at = std::path::Path::new("kit-referee");
    let wait = || config(at, vec![]).ship_group_ms;
    let real = NodeConfig::new(at, vec![], NetworkKind::Direct).ship_group_ms;
    assert_eq!(wait(), 0);
    let now = grouped();
    assert_eq!((wait(), real), (real, 200));
    drop(now);
    assert_eq!(wait(), 0);
}
