//! A typed client for the data plane of an Azure Container Apps (ACA)
//! sandbox group: create a sandbox, list by label, get, delete, exec, write
//! and read a file, stop and resume, and set the egress and lifecycle
//! policies of a sandbox.
//!
//! The facts this client is built on, with their sources and whether each is
//! documented or still unverified, are in `docs/research/aca-sandboxes.md`.
//! In short:
//!
//! - The sandbox group itself (`Microsoft.App/sandboxGroups`) is an ARM
//!   resource, made by the deployment's templates. This crate never calls
//!   ARM.
//! - Sandboxes live on a separate data plane, at a regional host
//!   ([`regional_endpoint`]), under
//!   `/subscriptions/{sub}/resourceGroups/{rg}/sandboxGroups/{group}` (no
//!   `providers` segment).
//! - Every call carries a Microsoft Entra token for [`DATA_PLANE_SCOPE`]. The
//!   caller needs the role [`DATA_OWNER_ROLE`] on the group.
//!
//! The client only retries reads (`GET`): the API documents no idempotency
//! key and a sandbox's ID is chosen by the service, so a repeated create
//! could make a second sandbox. A caller that lost the answer to a create
//! finds the sandbox by its labels ([`AcaClient::list`]).
//!
//! The client logs nothing. Its errors carry the status, the service's error
//! code and the first line of its message, never a token or a request body.
//! Values that may be secret ([`model::Secret`]: environment values, header
//! values of an egress transform) print as `Secret(..)` in `Debug`.

pub mod auth;
mod client;
mod error;
mod group;
pub mod model;

pub use client::{AcaClient, RetryPolicy};
pub use error::AcaError;
pub use group::GroupId;

/// The OAuth scope of a data-plane token (the v2 token endpoint, the Azure
/// CLI).
pub const DATA_PLANE_SCOPE: &str = "https://dynamicsessions.io/.default";

/// The resource of a data-plane token from a managed identity endpoint (the
/// scope without `/.default`).
pub const DATA_PLANE_RESOURCE: &str = "https://dynamicsessions.io";

/// The global data-plane host. The SDKs use a regional host
/// ([`regional_endpoint`]) and fall back to this one.
pub const DEFAULT_ENDPOINT: &str = "https://management.azuredevcompute.io";

/// The data-plane API version this client speaks (the default of the
/// published SDK). The ARM API version of the group (`2026-07-01`) is a
/// different thing.
pub const API_VERSION: &str = "2026-09-01-preview";

/// The only data-plane role.
pub const DATA_OWNER_ROLE: &str = "Container Apps SandboxGroup Data Owner";

/// The regional data-plane host for an Azure region name such as
/// `centralus`.
pub fn regional_endpoint(region: &str) -> String {
    format!("https://management.{}.azuredevcompute.io", region.trim())
}
