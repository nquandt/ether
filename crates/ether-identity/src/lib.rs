//! Who acts, and with which credential.
//!
//! Many features call a Git host or a cloud for somebody: a run, the Git
//! route, a package feed, a trigger. This crate finds the credential for it,
//! and renews it:
//!
//! - [`connections`]: which Git connection covers a repository, and its token;
//! - [`github_user`]: the tokens of a person who signed in to GitHub;
//! - [`microsoft`]: the Microsoft account of a person, and the Entra token of
//!   an agent or a person;
//! - [`sandbox`]: who a sandbox acts as, and the credential of its calls;
//! - [`refusals`]: which credentials a service refused;
//! - [`authors`]: whose words on a Git host count.
//!
//! It has no route, and it knows no feature. How a person connects an account
//! is in `ether-connections`.

pub mod authors;
pub mod connections;
pub mod github_user;
pub mod microsoft;
pub mod refusals;
pub mod sandbox;

use std::sync::Arc;

use ether_core::Core;
use ether_git::device_flow::DeviceFlow;
use ether_git::hosts::GitHosts;
use ether_sign_in::entra_sign_in::Entra;

/// What this node needs to find and renew a credential. The credentials
/// themselves are in the deployment space.
pub struct Credentials {
    pub core: Arc<Core>,
    /// Where the Git hosts are.
    pub git_hosts: GitHosts,
    /// The sign-in to GitHub with the deployment's GitHub App.
    pub github_device: Arc<DeviceFlow>,
    /// Sign-in with Microsoft Entra ID, if the deployment has it.
    pub entra: Option<Arc<Entra>>,
    /// What the services said about the credentials.
    pub refusals: Arc<refusals::Refusals>,
    /// This node has the gateway role: only such a node gives out the
    /// credential of a sandbox.
    gateway: bool,
    /// What the Git hosts said about authors.
    authors: authors::Cache,
}

impl Credentials {
    pub fn new(
        core: Arc<Core>,
        git_hosts: GitHosts,
        entra: Option<Arc<Entra>>,
        refusals: Arc<refusals::Refusals>,
        gateway: bool,
    ) -> Arc<Credentials> {
        Arc::new(Credentials {
            core,
            github_device: Arc::new(DeviceFlow::new(git_hosts.github_git(), "ether-node")),
            git_hosts,
            entra,
            refusals,
            gateway,
            authors: Default::default(),
        })
    }
}
