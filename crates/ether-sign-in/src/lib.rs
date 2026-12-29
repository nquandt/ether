//! The sign-in with Microsoft Entra ID or another OpenID Connect provider,
//! the Agent ID of an agent, and the Key Vault with the secrets of a
//! deployment.
//!
//! This crate has no store, no session and no page. The rules for people and
//! sessions, and who acts on what, belong to `ether`.

pub mod agent_id;
pub mod entra_sign_in;
pub mod key_vault;
pub mod oidc;
