//! Private package feeds: a sandbox reads NuGet and npm packages from them,
//! and no credential is in the sandbox.
//!
//! - **Azure Artifacts** ([`AdoFeeds`]). The settings file of a node says which
//!   feeds are open, and the identity of the run reads them.
//! - **Every other server** ([`PrivateFeeds`]). An owner connects it in the web
//!   app, with a credential that Ether keeps, and says which projects read it.
//!
//! The public package hosts are not here. They have no credential, and the
//! settings of a node name them (`ether_config::feeds`).
//!
//! The egress gateway of `ether` gets each call of a sandbox, and knows its
//! run. It asks this crate which feed serves the call, and passes the call on.
//! What this crate needs is in two traits, which `ether` implements:
//! [`AdoIdentity`] and [`Problems`].

mod ado;
mod api;
mod private;
#[cfg(feature = "testing")]
pub mod testing;
mod wire;

pub use ado::{AdoFeeds, AdoIdentity};
pub use api::{FeedCheck, FeedCheckResult, NewPrivateFeed, PrivateFeedPatch, routes};
pub use private::{Found, Open, PrivateFeeds, Reader, closed};
pub use wire::refuse;

use ether_http::{Rule, Runs};

/// The capability of a node that knows the routes of this crate.
pub const CAP_PRIVATE_FEEDS: &str = "private-feeds/1";

/// Where the requests run.
pub const FORWARD: &[Rule] = &[
    // This node calls the feed.
    Rule {
        paths: &["/private-feeds/*/check"],
        runs: Runs::Here,
    },
    Rule {
        paths: &["/private-feeds/**"],
        runs: Runs::Leader {
            cap: Some(CAP_PRIVATE_FEEDS),
        },
    },
];

/// Hears what the feeds say about their stored credentials, so that the owners
/// get a problem in their Inbox. `ether` has the Inbox.
///
/// Each implementation keeps these promises. `testing::problems_contract`
/// checks them, for the fake and, in `ether-e2e`, for the real one.
///
/// - Neither function waits or fails.
/// - After a 401 the feed has a problem. After a 2xx it has none. Every other
///   status changes nothing: it is about a package, not about the credential.
/// - A credential that is stored after the 401 ends the problem. So does the
///   end of the feed.
pub trait Problems: Send + Sync {
    /// The feed with this ID answered a call that had its credential.
    fn answered(&self, feed: &str, status: u16);

    /// An owner changed or removed a feed: look now, not at the next time.
    fn changed(&self);
}
