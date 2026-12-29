//! Microsoft Entra Agent ID (preview): the token of a team agent's agent
//! user, for a project run of the agent.
//!
//! One **blueprint** per deployment (`ETHER_AGENT_ID_BLUEPRINT`, its client
//! ID). Each team agent has an **agent identity** of that blueprint and an
//! **agent user** tied to it, one to one; an owner sets both on the agent
//! (see [`ether_data::types::AgentIdSetup`]). The Azure DevOps seat, the PR
//! author and the audit are the agent user's.
//!
//! No secret anywhere. The credential root is the deployment, not a node:
//! the blueprint has a federated credential that trusts the deployment's
//! identity, and [`DeploymentAssertion`] gives that identity's token. On
//! Azure it is the deployment's shared user-assigned managed identity, which
//! every node of the deployment has, so any node that serves a run can mint
//! its token. A later adapter can give the assertion from Ether's own OpenID
//! Connect issuer, for a deployment off Azure.
//!
//! The chain, three calls to the tenant's token endpoint (the agent user
//! impersonation protocol of Agent ID):
//!
//! 1. The blueprint, with the deployment's assertion and `fmi_path` = the
//!    agent identity, gets T1 for `api://AzureADTokenExchange`.
//! 2. The agent identity, with T1 as its assertion, gets T2 for the same
//!    audience.
//! 3. The agent identity, with T1 as its assertion and T2 as the
//!    `user_federated_identity_credential`, asks `grant_type=user_fic` for
//!    the agent user (`user_id` = object ID, or `username` = UPN) and the
//!    resource's scope. The answer is a user token of the agent user
//!    (`idtyp` user, `xms_sub_fct` 13).
//!
//! The result is kept per agent identity, agent user and scope until five
//! minutes before it expires ([`ether_bucket::token::REFRESH_BEFORE`]).

use std::collections::HashMap;
use std::sync::Arc;

use ether_bucket::entra as az;
use ether_bucket::token::{BoxFut, CachedToken, Clock, Token};

use crate::oidc::JWT_BEARER;
use ether_data::types::AgentIdSetup;

/// The audience of a token that is a federated credential.
pub const EXCHANGE_SCOPE: &str = "api://AzureADTokenExchange/.default";

/// The deployment's identity as a client assertion: the root of every
/// token. One seam, so that a deployment off Azure can give its own.
pub trait DeploymentAssertion: Send + Sync {
    /// A token for audience `api://AzureADTokenExchange`.
    fn assertion(&self) -> BoxFut<'_, Result<String, String>>;
}

/// On Azure: the deployment's user-assigned managed identity (every node of
/// the deployment has it).
pub struct ManagedIdentityAssertion(pub CachedToken);

impl DeploymentAssertion for ManagedIdentityAssertion {
    fn assertion(&self) -> BoxFut<'_, Result<String, String>> {
        Box::pin(async move {
            self.0.get().await.map_err(|e| {
                format!("the deployment's identity gave no token for its federated credential: {e}")
            })
        })
    }
}

/// Why no agent user token: what to do.
pub fn not_set_up(agent: &str) -> String {
    format!(
        "the agent {agent} has no Agent ID: an owner sets it up on the agent's page (Agents, {agent}, Agent ID), with the agent identity and the agent user that deploy/azure/agent-id-setup.sh printed"
    )
}

/// Why no Agent ID at all in this deployment.
pub const NO_BLUEPRINT: &str = "this deployment has no Agent ID blueprint: an admin runs deploy/azure/agent-id-setup.sh and sets ETHER_AGENT_ID_BLUEPRINT (the Bicep parameter agentIdBlueprint)";

/// The Agent ID adapter of a deployment.
pub struct AgentId {
    /// The blueprint's client ID.
    pub blueprint: String,
    issuer: String,
    http: reqwest::Client,
    clock: Clock,
    assertion: Arc<dyn DeploymentAssertion>,
    token_endpoint: tokio::sync::OnceCell<String>,
    cache: tokio::sync::Mutex<HashMap<(String, String, String), Token>>,
}

impl AgentId {
    /// The adapter for the tenant of `issuer` (its v2.0 issuer).
    pub fn new(
        blueprint: &str,
        issuer: &str,
        assertion: Arc<dyn DeploymentAssertion>,
        clock: Clock,
    ) -> Self {
        AgentId {
            blueprint: blueprint.trim().to_string(),
            issuer: issuer.to_string(),
            http: crate::oidc::http(),
            clock,
            assertion,
            token_endpoint: tokio::sync::OnceCell::new(),
            cache: tokio::sync::Mutex::new(HashMap::new()),
        }
    }

    async fn token_endpoint(&self) -> Result<&str, String> {
        self.token_endpoint
            .get_or_try_init(|| async {
                crate::oidc::discover(&self.http, &self.issuer)
                    .await
                    .map(|d| d.token_endpoint)
            })
            .await
            .map(String::as_str)
    }

    /// The agent user's token for `scope` (for Azure DevOps
    /// `ado::ado_scope`).
    pub async fn user_token(&self, setup: &AgentIdSetup, scope: &str) -> Result<String, String> {
        check_setup(setup)?;
        let key = (
            setup.identity_client_id.clone(),
            setup.user.clone(),
            scope.to_string(),
        );
        let mut cache = self.cache.lock().await;
        let now = (self.clock)();
        if let Some(t) = cache.get(&key)
            && now + ether_bucket::token::REFRESH_BEFORE < t.expires
        {
            return Ok(t.value.clone());
        }
        let t = self.fetch(setup, scope).await?;
        let v = t.value.clone();
        cache.insert(key, t);
        Ok(v)
    }

    async fn fetch(&self, setup: &AgentIdSetup, scope: &str) -> Result<Token, String> {
        let endpoint = self.token_endpoint().await?.to_string();
        let identity = setup.identity_client_id.as_str();
        let root = self.assertion.assertion().await?;
        // 1. The blueprint, for the agent identity.
        let t1 = self
            .call(
                &endpoint,
                &[
                    ("client_id", &self.blueprint),
                    ("scope", EXCHANGE_SCOPE),
                    ("fmi_path", identity),
                    ("client_assertion_type", JWT_BEARER),
                    ("client_assertion", &root),
                    ("grant_type", "client_credentials"),
                ],
                "the blueprint",
            )
            .await?;
        // 2. The agent identity.
        let t2 = self
            .call(
                &endpoint,
                &[
                    ("client_id", identity),
                    ("scope", EXCHANGE_SCOPE),
                    ("client_assertion_type", JWT_BEARER),
                    ("client_assertion", &t1.value),
                    ("grant_type", "client_credentials"),
                ],
                "the agent identity",
            )
            .await?;
        // 3. The agent user.
        let user_field = if is_object_id(&setup.user) {
            "user_id"
        } else {
            "username"
        };
        self.call(
            &endpoint,
            &[
                ("client_id", identity),
                ("scope", scope),
                ("client_assertion_type", JWT_BEARER),
                ("client_assertion", &t1.value),
                ("user_federated_identity_credential", &t2.value),
                (user_field, &setup.user),
                ("grant_type", "user_fic"),
                ("requested_token_use", "on_behalf_of"),
            ],
            "the agent user",
        )
        .await
    }

    async fn call(
        &self,
        endpoint: &str,
        form: &[(&str, &str)],
        step: &str,
    ) -> Result<Token, String> {
        let now = (self.clock)();
        let r = self
            .http
            .post(endpoint)
            .header("accept", "application/json")
            .header("content-type", "application/x-www-form-urlencoded")
            .body(crate::oidc::form_body(form))
            .send()
            .await
            .map_err(|e| format!("Entra did not answer: {}", e.without_url()))?;
        let status = r.status();
        let body = r.text().await.unwrap_or_default();
        if !status.is_success() {
            return Err(format!(
                "Agent ID: Entra gave {step} no token: {}",
                az::error_words(&body)
            ));
        }
        az::parse_token(&body, now).map_err(|e| format!("Agent ID: Entra's answer for {step}: {e}"))
    }
}

/// A GUID-like object ID (no `@`).
fn is_object_id(s: &str) -> bool {
    s.len() == 36 && s.chars().all(|c| c.is_ascii_hexdigit() || c == '-')
}

/// Checks an owner's Agent ID setup: an agent identity client ID (a GUID)
/// and an agent user (an object ID or a UPN).
pub fn check_setup(s: &AgentIdSetup) -> Result<(), String> {
    if !is_object_id(s.identity_client_id.trim()) {
        return Err(format!(
            "the agent identity is {:?}: give its client (app) ID, a GUID",
            s.identity_client_id
        ));
    }
    let u = s.user.trim();
    let upn = u.contains('@')
        && u.len() <= 113
        && u.chars()
            .all(|c| c.is_ascii_alphanumeric() || "@.-_'".contains(c));
    if !(is_object_id(u) || upn) {
        return Err(format!(
            "the agent user is {u:?}: give its object ID (a GUID) or its user principal name"
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_setup_takes_guids_and_upns_only() {
        let g = "00000000-0000-0000-0000-0000000000a1";
        let ok = |i: &str, u: &str| {
            check_setup(&AgentIdSetup {
                identity_client_id: i.into(),
                user: u.into(),
            })
        };
        assert!(ok(g, g).is_ok());
        assert!(ok(g, "fixer@example.test").is_ok());
        assert!(ok("not-a-guid", g).is_err());
        assert!(ok(g, "fixer").is_err());
        assert!(ok(g, "a&b@example.test").is_err());
    }
}
