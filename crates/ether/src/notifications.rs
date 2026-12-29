//! What `ether-notifications` needs from the other features.

use std::sync::Arc;

use ether_core::Core;
use ether_core::spaces::Res;
use ether_data::types::{InboxItem, Person, Project};
use futures_util::future::BoxFuture;

/// The Inbox of this deployment.
pub struct Inbox(pub Arc<Core>);

impl ether_notifications::Inbox for Inbox {
    fn shows(&self, i: &InboxItem, p: &Person, projects: &[Project]) -> bool {
        crate::api::shows(i, p, projects)
    }

    fn pr_comes<'a>(
        &'a self,
        space: &'a str,
        run: &'a str,
        person: &'a str,
    ) -> BoxFuture<'a, Res<bool>> {
        Box::pin(crate::outbox::pr_comes(&self.0, space, run, person))
    }
}
