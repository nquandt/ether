//! Private package feeds: a sandbox reads NuGet and npm packages from them,
//! and no credential is in the sandbox.
//!
//! - **Azure Artifacts** ([`AdoFeeds`]). The settings file of a node says which
//!   feeds are open, and the identity of the run reads them.
//! - **Every other server** ([`PrivateFeeds`]). An owner connects it in the web
//!   app, with a credential that Ether keeps, and says which projects read it.
//!
//! Public package hosts have no credential. The node's package settings limit
//! what its sandboxes may reach; when those settings leave the list open, an
//! owner can add a host in Settings, Network access.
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
pub use api::{
    DeploymentFeed, FeedCheck, FeedCheckResult, NewPrivateFeed, NewPublicHost, PrivateFeedPatch,
    PublicHostSettings, PublicPresetSetting, RefusedPublicHostStatus, SetPublicPreset,
    public_host_add_check, refused_public_host_statuses, routes,
};
pub use private::{Found, Open, PrivateFeeds, PublicFeedsConfig};
pub use sandbox::SandboxFeeds;

use ether_http::{Rule, Runs};

/// The capability of a node that knows the routes of this crate.
pub const CAP_PRIVATE_FEEDS: &str = "private-feeds/1";
/// The capability of a node that knows public-host owner settings.
pub const CAP_PUBLIC_HOSTS: &str = "public-hosts/1";
/// Project-scoped public host choices are safe only on a leader that knows them.
pub const CAP_PUBLIC_HOSTS_PROJECTS: &str = "public-hosts/2";

/// Where the requests run.
pub const FORWARD: &[Rule] = &[
    Rule {
        paths: &[
            "/public-hosts/project",
            "/public-hosts/*/projects/*",
            "/public-presets/*/projects/*",
        ],
        runs: Runs::Leader {
            cap: Some(CAP_PUBLIC_HOSTS_PROJECTS),
        },
    },
    Rule {
        paths: &["/public-hosts", "/public-hosts/*", "/public-presets/*"],
        runs: Runs::Leader {
            cap: Some(CAP_PUBLIC_HOSTS),
        },
    },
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
