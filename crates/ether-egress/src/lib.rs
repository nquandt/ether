//! The egress layer: which hosts a sandbox may reach, and with which credential.
//! Credentials never enter a sandbox.
//!
//! - [`NodeEgress`] serves the calls of a sandbox to a host with a rule: the Git
//!   hosts and the package feeds. It holds the CA whose certificates the egress
//!   proxy shows for these hosts.
//! - [`GitGateway`] is the Git route of a run: its own repositories, a push only
//!   to its own branch, with the Git credential that the node adds.
//! - [`settings`] says which hosts have a rule.
//!
//! A run is known by its token or by the egress key of its sandbox
//! (`ether-run-tokens`). The private feeds are of another part of the node:
//! [`PrivatePackages`]. The listener that takes the calls is in `ether`.

mod ca;
mod gateway;
mod git_route;
mod github_public;
mod private;
pub mod public;
pub mod settings;
#[cfg(any(test, feature = "testing"))]
pub mod testing;

pub use ca::DeploymentCa;
pub use gateway::{
    Credential, CredentialSource, EgressFilter, FilterCtx, Filters, GitConnections, NoFilter,
    NodeEgress, Parts, Purpose, RuledSandbox, Vault, ca_env, middleware, new_key,
};
pub use git_route::{GitGateway, mirror_name};
pub use private::{
    AdoIdentity, Feed, Found, PrivatePackages, PublicHostCheck, PublicHostDecision, Reader, closed,
    refuse,
};
