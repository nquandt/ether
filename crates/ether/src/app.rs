//! The app state that the HTTP API and the runner share, and small helpers.

use ether_core::facts::Core;
use std::path::PathBuf;
use std::sync::Arc;

use ether_core::spaces::Res;

pub struct App {
    /// The facts of this node and its spaces; the features take this part.
    pub core: Arc<Core>,
    /// Who may ask: the check of each request (see [`ether_http::Me`]).
    pub gate: Arc<ether_http::Gate>,
    /// See [`ether_config::config::NodeConfig::audit_days`].
    pub audit_days: u32,
    /// Sandbox slots on this node.
    pub slots: usize,
    /// The sandbox image is not on this computer yet: no runs until it is
    /// (see [`crate::sandbox_image`]).
    pub image_missing: std::sync::atomic::AtomicBool,
    /// The runs that run on this node now.
    pub running: Arc<std::sync::atomic::AtomicUsize>,
    /// The folder of the built web client, if any.
    pub web_dir: Option<PathBuf>,
    /// Where the Git hosts are.
    pub git_hosts: ether_git::hosts::GitHosts,
    /// GitHub Copilot logins: sign-ins in progress and Copilot tokens.
    pub copilot: crate::copilot::Copilot,
    /// The sign-in to GitHub with the deployment's GitHub App.
    pub github_device: Arc<ether_git::device_flow::DeviceFlow>,
    /// Azure OpenAI with the node's managed identity.
    pub azure_models: crate::azure_models::AzureModels,
    /// The model services that limit their calls now.
    pub throttle: crate::throttle::Throttle,
    /// The limits of the model calls of one run.
    pub gateway_limits: ether_config::config::GatewayLimits,
    /// Self-update of this node.
    pub updater: ether_install::update::Updater,
    /// The release that this node gives to computers (see [`crate::get`]).
    pub shelf: crate::get::Shelf,
    /// Where the store is, and a move of it.
    pub storage: crate::storage::Ctl,
    /// The certificates of the nodes (see [`crate::certs`]).
    pub certs: crate::certs::Ctl,
    /// The outbox drain of this node (see [`crate::outbox`]).
    pub outbox: crate::outbox::Ctl,
    /// What the Git hosts said about authors (see [`crate::authors`]).
    pub authors: crate::authors::Cache,
    /// The problems that a person must correct (see [`crate::problems`]).
    pub problems: Arc<crate::problems::Ctl>,
    /// The private package feeds (see [`crate::private_feeds`]).
    pub private_feeds: crate::private_feeds::PrivateFeeds,
    /// Voice to text (see [`ether_dictation`]).
    pub dictations: Arc<ether_dictation::Dictations>,
    /// Wakes the PR loop at once, for example after a PR event.
    pub wake_prs: tokio::sync::Notify,
    /// The sandbox capacities of this node and the others, for dispatch.
    pub board: crate::dispatch::Board,
    /// Enterprise sign-in with Microsoft Entra ID, if the deployment sets it:
    /// then claim codes and invites are off.
    pub entra: Option<Arc<ether_sign_in::entra_sign_in::Entra>>,
    /// The keys that seal the secret files of checkpoints.
    pub checkpoint_keys: Arc<crate::checkpoint_key::Keys>,
    /// What this node does: control (web app, API), gateway (runs and the
    /// sandbox routes), or both.
    pub roles: ether_config::config::Roles,
    /// Wakes the run placement at once, for example when a runner of a
    /// sandbox that outlived its gateway connects here.
    pub wake_runs: tokio::sync::Notify,
    /// Whether the traffic is here, for a new copy of a container.
    pub traffic: crate::handover::Traffic,
    /// The node's sandbox group is shared (every gateway node reaches the
    /// same sandboxes, as on ACA): a sandbox outlives its gateway, so a run
    /// moves by reattach. Set by the group's probe.
    pub group_shared: std::sync::atomic::AtomicBool,
    /// The deployment's runner key, once read (see [`crate::runner_token::key`]).
    pub runner_key: std::sync::OnceLock<Vec<u8>>,
    /// The sandboxes that stay between the turns of their threads.
    pub keeper: Arc<crate::kept::Keeper>,
    /// Who may sign in, and with which devices (see [`ether_people`]).
    pub people: Arc<ether_people::People>,
    /// The notifications to phones and computers (see [`ether_notifications`]).
    pub notifications: Arc<ether_notifications::Notifications>,
}

impl std::ops::Deref for App {
    type Target = Core;
    fn deref(&self) -> &Core {
        &self.core
    }
}

impl ether_http::HasGate for App {
    fn gate(&self) -> &ether_http::Gate {
        &self.gate
    }
}

impl App {
    /// A one-time code to claim the deployment (`owner`), or an invite: see
    /// [`ether_people::People::new_claim`].
    pub async fn new_claim(&self, owner: bool) -> Res<(String, String)> {
        self.people.new_claim(owner).await
    }
}
