//! Push notifications for the installed web app (Web Push, RFC 8030, 8291
//! and 8292): an Inbox item that needs a person shows on their phone or
//! computer, also when Ether is not open.
//!
//! **A device turns it on for itself.** The browser gives an address at its
//! maker's push service (Apple, Google, Mozilla, Microsoft) and two keys.
//! They are on the [`Session`] of the device, so a sign-out, the end of a
//! session and the removal of a person stop the notifications too.
//!
//! **What goes out.** The text is encrypted for the browser; the push service
//! sees only that something came, and when. The node sends only to the known
//! push services (`web_push.rs`): a person gives the address, and the node must
//! not call other addresses for them.
//!
//! **When.** The leader of a space looks at its open Inbox items
//! ([`Notifications::tick`]). An item goes to each person whose Inbox shows it,
//! [`DELAY_MS`] after it came, so one that closes at once disturbs nobody. A
//! card of an agent that waits for approval goes to its person in the same way.
//! A snoozed item goes out when it comes back. [`InboxItem::pushed`] keeps that
//! it went out. A device gets nothing from before it turned the notifications
//! on, and nothing that is older than [`LATE_MS`].
//!
//! **Without an Inbox item.** The end of a turn, a question in a local
//! session, and a command with no output, are a [`Notice`]. A run and a local
//! session write it, so its type is in `ether-data`; what becomes of it is
//! decided here (`news.rs`). The end of a turn goes only to a device that wants
//! it ([`PushTo::finished`]).
//!
//! `ether` makes one [`Notifications`], gives it to the router of [`routes`],
//! and calls its `tick` again and again. Every node answers the routes itself,
//! so there are no rules for the forwarding.
//!
//! [`LATE_MS`]: ether_api::local::LATE_MS
//! [`Notice`]: ether_data::notice::Notice
//! [`PushTo::finished`]: ether_data::types::PushTo::finished
//! [`Session`]: ether_data::types::Session

mod api;
mod news;
mod sender;
#[cfg(feature = "testing")]
pub mod testing;
mod web_push;

pub use api::{PushChange, PushOn, PushView, routes};

use std::sync::Arc;

use ether_core::Core;
use ether_core::spaces::Res;
use ether_data::types::{InboxItem, Person, Project};
use ether_http::{Gate, HasGate};
use futures_util::future::BoxFuture;
use tokio::sync::Mutex;

use sender::Seen;
use web_push::Services;

/// An item waits this long: one that closes at once disturbs nobody.
pub const DELAY_MS: u64 = 10_000;

/// The state of the routes and of the sender.
pub struct Notifications {
    core: Arc<Core>,
    gate: Arc<Gate>,
    inbox: Arc<dyn Inbox>,
    services: Services,
    seen: Mutex<Seen>,
}

impl Notifications {
    /// `gate` is the one of the node.
    pub fn new(core: Arc<Core>, gate: Arc<Gate>, inbox: Arc<dyn Inbox>) -> Arc<Notifications> {
        Arc::new(Notifications {
            core,
            gate,
            inbox,
            services: Services::default(),
            seen: Mutex::default(),
        })
    }

    /// Lets devices have an address outside the known push services. For
    /// tests.
    pub fn allow_any_service(&self) {
        self.services.allow_any();
    }
}

impl HasGate for Notifications {
    fn gate(&self) -> &Gate {
        &self.gate
    }
}

/// What the notifications need to know of the Inbox, and what only other
/// features know. `ether` implements it. `testing::inbox_contract` checks the
/// promises. It cannot see that the item of a PR comes in one write with the end
/// of its row: `record` in `outbox.rs` of `ether` does that.
pub trait Inbox: Send + Sync {
    /// Whether the Inbox of `p` shows the item. `p` sees the space of the item,
    /// and `projects` are all projects of the deployment. It is false for an
    /// item of a different person, for one of a project that `p` may not read
    /// or that is gone, and for the request of `p` to join.
    fn shows(&self, i: &InboxItem, p: &Person, projects: &[Project]) -> bool;

    /// Whether Ether still opens a PR for `run`, and then tells `person` or
    /// everybody. It stays true until the write that adds the Inbox item of the
    /// PR: so a caller that asks this first, and then reads the items, misses
    /// nothing.
    fn pr_comes<'a>(
        &'a self,
        space: &'a str,
        run: &'a str,
        person: &'a str,
    ) -> BoxFuture<'a, Res<bool>>;
}
