//! What `ether-threads` needs from the local sessions.

use std::sync::Arc;

use ether_api::local::Order;
use ether_data::types::LocalSession;
use ether_http::Fail;
use ether_local_sessions::LocalSessions;
use ether_threads::Terminal;

/// The [`ether_threads::Terminals`] of a node.
pub struct Terminals(pub Arc<LocalSessions>);

struct One<'a>(ether_local_sessions::Terminal<'a>);

impl Terminal for One<'_> {
    fn send(&self, order: Order) {
        self.0.send(order);
    }
}

impl ether_threads::Terminals for Terminals {
    fn terminal<'a>(
        &'a self,
        thread: &str,
        l: &LocalSession,
    ) -> Result<Box<dyn Terminal + 'a>, Fail> {
        Ok(Box::new(One(self.0.terminal(thread, l)?)))
    }
}
