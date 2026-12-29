//! Private package feeds: a sandbox reads NuGet and npm packages from them,
//! and no credential is in the sandbox.
//!
//! - **Azure Artifacts** ([`AdoFeeds`]). The settings file of a node says which
//!   feeds are open, and the identity of the run reads them.
//! - **Every other server** ([`PrivateFeeds`]). An owner connects it in the web
//!   app, with a credential that Ether keeps, and says which projects read it.
//!
//! The public package hosts are not here. They have no credential, and the
//! settings of a node name them (`ether_egress::settings::feeds`).
//!
//! The egress gateway (`ether-egress`) gets each call of a sandbox, and knows its
//! run. It asks this crate which feed serves the call, and passes the call on.
//! `ether-egress` says as a trait what it asks ([`PrivatePackages`]), and
//! [`SandboxFeeds`] is the answer of this crate.
//!
//! [`PrivatePackages`]: ether_egress::PrivatePackages

mod ado;
mod api;
mod private;
mod sandbox;
#[cfg(feature = "testing")]
pub mod testing;
mod wire;

pub use ado::AdoFeeds;
pub use api::{FeedCheck, FeedCheckResult, NewPrivateFeed, PrivateFeedPatch, routes};
pub use private::{Found, Open, PrivateFeeds};
pub use sandbox::SandboxFeeds;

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
