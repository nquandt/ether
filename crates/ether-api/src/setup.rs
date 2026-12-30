//! The first questions of a client: who am I, which version answers, how do I
//! sign in, which nodes are there.

use ether_data::types::{Deployment, Person};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

#[derive(Serialize, Deserialize, ToSchema)]
pub struct ApiError {
    /// `refused`, `unavailable`, `not_found`, `unauthorized`, `forbidden`,
    /// `too_many` or `archived` (a write in an archived project).
    pub code: String,
    pub message: String,
}

/// The `Retry-After` of a 503: no node can answer for a space now, for
/// example while a lease changes hands. A new request is routed again.
pub const RETRY_AFTER_SECS: u64 = 2;

/// The first part of the CLI's user agent: `ether-cli/<version> (<host>)`.
pub const CLI_AGENT: &str = "ether-cli/";

#[derive(Serialize, Deserialize, ToSchema)]
pub struct VersionInfo {
    pub version: String,
    pub node: String,
    pub node_name: String,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct MeInfo {
    pub person: Person,
    pub deployment: Deployment,
    /// The spaces that this person sees: the team space first.
    pub spaces: Vec<String>,
    /// The person can sign in with the deployment's OIDC provider.
    pub oidc_linked: bool,
    /// With Microsoft Entra sign-in: the person's Microsoft account for
    /// their delegated calls (Azure DevOps), and whether the deployment has
    /// Agent ID. None without Entra.
    #[serde(default)]
    pub microsoft: Option<MicrosoftInfo>,
    /// The leader of the deployment space cannot save to the store: for how
    /// long, in ms. None while saves go through. The reason is for an owner
    /// only (`GET /deployment/storage`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub store_unsaved_ms: Option<u64>,
}

/// The Microsoft Entra state of a person and of the deployment.
#[derive(Serialize, Deserialize, ToSchema)]
pub struct MicrosoftInfo {
    /// The deployment keeps people's Microsoft account tokens (it has a
    /// token key). False: personal runs cannot reach Azure DevOps.
    pub keeps_accounts: bool,
    /// The person's Microsoft account is connected: Ether can act as them
    /// on Azure DevOps. False: sign in again with Microsoft to connect it.
    pub connected: bool,
    /// The connected account's name.
    pub account: Option<String>,
    /// The deployment has an Agent ID blueprint: an owner can give agents
    /// an Agent ID.
    pub agent_id: bool,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct PairStart {
    /// The request ID, for the approval link `/pair/<id>`.
    pub id: String,
    /// The code to compare on both devices, `K7F-29Q`.
    pub code: String,
    /// This device, as approvers see it.
    pub label: String,
    pub expires: u64,
    /// The approval link with the deployment's public base URL
    /// (`--base-url`), `<base>/pair/<id>`. None when the node has no base URL
    /// set: the client then uses the address it reached the node at. A
    /// browser is signed in at the public address, not at the node's local
    /// one.
    #[serde(default)]
    pub link: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum PairOutcome {
    /// Nobody answered yet.
    Pending,
    /// Approved: this answer signed the browser in.
    SignedIn,
    Denied,
    /// It expired, was used, or this browser holds no request: start again.
    Expired,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct PairStatus {
    pub outcome: PairOutcome,
    /// The person this browser is now signed in as.
    pub person: Option<Person>,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct NodeInfo {
    pub id: String,
    pub name: String,
    pub this_node: bool,
    pub online: bool,
    pub problem: Option<String>,
    /// The spaces it leads.
    pub leads: Vec<String>,
    /// When the node certificate expires, in ms.
    pub cert_expires: Option<u64>,
    pub slots: Option<usize>,
    pub running: Option<usize>,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct NodesView {
    pub nodes: Vec<NodeInfo>,
    pub deployment_id: String,
    /// A join ticket of this node, for `ether join` on a new node.
    pub ticket: String,
}
