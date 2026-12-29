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
    /// The records of the calls of the runs (see [`ether_audit`]).
    pub audit: Arc<ether_audit::Audit>,
    /// The files that a run saves for people (see [`ether_files`]).
    pub files: Arc<ether_files::Files>,
    /// The projects, their directory and the agents (see [`ether_projects`]).
    pub projects: Arc<ether_projects::Projects>,
    /// The threads, the work items and the Inbox (see [`ether_threads`]).
    pub threads: Arc<ether_threads::Threads>,
    /// The import of a project from another tool (see [`ether_import`]).
    pub import: Arc<ether_import::Import>,
    /// The schedules, the triggers and the work items of outside tools (see
    /// [`ether_automation`]).
    pub automation: Arc<ether_automation::Automation>,
    /// The Ether tools of the runs, with their cards (see [`ether_tools`]).
    pub tools: Arc<ether_tools::Tools>,
    /// The helpers that the runs start (see [`ether_helpers`]).
    pub helpers: Arc<ether_helpers::Helpers>,
    /// Sandbox slots on this node.
    pub slots: usize,
    /// The sandbox image is not on this computer yet: no runs until it is
    /// (see [`crate::sandbox_image`]).
    pub image_missing: Arc<std::sync::atomic::AtomicBool>,
    /// The runs that run on this node now.
    pub running: Arc<std::sync::atomic::AtomicUsize>,
    /// The folder of the built web client, if any.
    pub web_dir: Option<PathBuf>,
    /// Who acts on a Git host or a cloud, and with which credential.
    pub credentials: Arc<ether_identity::Credentials>,
    /// The Git route of the runs.
    pub git_gateway: Arc<ether_egress::GitGateway>,
    /// The ways to connect a Git host.
    pub connections: Arc<ether_connections::Connections>,
    /// The models: their routes, GitHub Copilot and Azure OpenAI.
    pub models: Arc<ether_models::Models>,
    /// The model services that the gateway calls.
    pub model_hosts: Arc<ether_model_hosts::ModelHosts>,
    /// The model calls of the runs (see [`ether_model_gateway`]).
    pub model_gateway: Arc<ether_model_gateway::ModelGateway>,
    /// The limits of the model calls of one run.
    pub gateway_limits: ether_data::parts::GatewayLimits,
    /// Self-update of this node.
    pub updater: Arc<ether_install::update::Updater>,
    /// The release that this node gives to computers (see [`crate::get`]).
    pub shelf: crate::get::Shelf,
    /// The nodes, their certificates, the storage and the updates (see
    /// [`ether_operations`]).
    pub operations: Arc<ether_operations::Operations>,
    /// The outbox drain of this node (see [`ether_outbox`]).
    pub outbox: Arc<ether_outbox::Outbox>,
    /// The look for the problems that a person must correct (see [`ether_problems`]).
    pub problems: Arc<ether_problems::Problems>,
    /// The private package feeds (see [`ether_feeds`]).
    pub private_feeds: Arc<ether_feeds::PrivateFeeds>,
    /// Voice to text (see [`ether_dictation`]).
    pub dictations: Arc<ether_dictation::Dictations>,
    /// The local sessions, and the computers where one can start.
    pub local_sessions: Arc<ether_local_sessions::LocalSessions>,
    /// Wakes the PR loop at once, for example after a PR event.
    pub wake_prs: Arc<tokio::sync::Notify>,
    /// The sandbox capacities of this node and the others, for dispatch.
    pub board: Arc<crate::dispatch::Board>,
    /// Enterprise sign-in with Microsoft Entra ID, if the deployment sets it:
    /// then claim codes and invites are off.
    pub entra: Option<Arc<ether_sign_in::entra_sign_in::Entra>>,
    /// The keys that seal the secret files of checkpoints.
    pub checkpoint_keys: Arc<ether_keys::checkpoint_key::Keys>,
    /// The saved files of the runs (see [`ether_checkpoints`]).
    pub step_files: Arc<ether_checkpoints::StepFiles>,
    /// What this node does: control (web app, API), gateway (runs and the
    /// sandbox routes), or both.
    pub roles: ether_config::config::Roles,
    /// Wakes the run placement at once, for example when a runner of a
    /// sandbox that outlived its gateway connects here.
    pub wake_runs: Arc<tokio::sync::Notify>,
    /// Whether the traffic is here, for a new copy of a container.
    pub traffic: crate::handover::Traffic,
    /// The node's sandbox group is shared (every gateway node reaches the
    /// same sandboxes, as on ACA): a sandbox outlives its gateway, so a run
    /// moves by reattach. Set by the group's probe.
    pub group_shared: std::sync::atomic::AtomicBool,
    /// The connections of the runners in the sandboxes (see [`ether_runner_link`]).
    pub runner_link: Arc<ether_runner_link::RunnerLink>,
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
