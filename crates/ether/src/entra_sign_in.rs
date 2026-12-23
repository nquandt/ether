//! Enterprise sign-in with Microsoft Entra ID, set per deployment at deploy
//! time (`ETHER_ENTRA_*` in a container, `entra` in the node config).
//!
//! With it, the provider is fixed (Settings shows it read-only) and claim
//! codes and invites are off. Who gets in comes from two Entra groups:
//!
//! - a member of the **admin group** is an owner;
//! - a member of the **users group** is a member, made at their first
//!   sign-in from the name and email in the ID token (no invite);
//! - anyone else is refused.
//!
//! The groups come from the ID token's `groups` claim, and from nowhere else
//! by default: Ether needs no Microsoft Graph permission. With the groups
//! claim `ApplicationGroup` the token lists only the two groups, so they
//! always fit; with `SecurityGroup` a token of an account in more than 200
//! groups has only the overage marker (`_claim_names.groups` or
//! `hasgroups`), and that sign-in is refused with a reason.
//!
//! Each sign-in reads the groups again, and so does each session renewal (at
//! most once a day per session) and each start of a schedule or a trigger of
//! a personal project (a project with an agent starts them as the agent):
//! Ether redeems the person's kept refresh token for a new ID token
//! ([`crate::identity::renewed_claims`]). An owner who left the admin group
//! becomes a member, and someone in neither group is signed out and nothing
//! starts for them. When Entra gives no answer, the last known groups count
//! for [`GRACE_MS`]; when it wants the person to sign in again, the session
//! ends.
//!
//! Optional ([`EntraConfig::graph_groups`]): Ether asks Microsoft Graph
//! (`checkMemberGroups`) with the app's own credential, for nested groups or
//! the overage case. That needs the application permissions
//! `GroupMember.Read.All` and `User.ReadBasic.All` with admin consent, which
//! open every group of the tenant.
//!
//! The client credential: by default no secret at all. A federated
//! credential on the app registration trusts the deployment's identity (on
//! Azure its user-assigned managed identity, which every node of the
//! deployment has); a node sends that identity's token (audience
//! `api://AzureADTokenExchange`) as the client assertion. The fallback is a
//! client secret that the node reads from Key Vault with the deployment's
//! identity.
//!
//! The same deployment identity is the root of the acting identities (see
//! [`crate::identity`]): it proves the Agent ID blueprint
//! ([`crate::agent_id`]), and it is the client assertion when a person's
//! refresh token is redeemed for their delegated Azure DevOps token. The
//! sign-in asks for `offline_access` for that refresh token, which Ether
//! keeps sealed with the deployment's token key ([`TokenKeySource`]).

use std::collections::HashMap;
use std::sync::Arc;

use aws_lc_rs::aead::{AES_256_GCM, Aad, LessSafeKey, NONCE_LEN, Nonce, UnboundKey};
use data_encoding::BASE64;
use ether_bucket::entra::{self as az, ManagedEndpoint};
use ether_bucket::token::{CachedToken, Clock, Token, system_clock};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::agent_id::{AgentId, DeploymentAssertion, ManagedIdentityAssertion};
use crate::container::{Env, KeyVault, SecretStore};
use crate::oidc::ClientAuth;

/// Microsoft Graph in the public cloud.
pub const DEFAULT_GRAPH: &str = "https://graph.microsoft.com";
/// The name on the sign-in button.
pub const BUTTON: &str = "Microsoft Entra ID";
/// The Graph application permissions that `checkMemberGroups` needs for
/// another user.
pub const GRAPH_PERMISSIONS: &str = "GroupMember.Read.All and User.ReadBasic.All";

/// How long the last known groups of a person count while Entra gives no
/// answer, or wants the person to sign in again before a schedule starts.
pub const GRACE_MS: u64 = 3 * 24 * 3600 * 1000;
/// The sign-in app's own permission (`api://<client ID>/sign-in`), which
/// `entra-setup.sh` makes and pre-authorizes the app for. Alone, `openid
/// profile email offline_access` are permissions of Microsoft Graph, and need
/// the consent of the person or of an admin. Asked for together with the
/// app's own permission, they need none.
pub const OWN_PERMISSION: &str = "sign-in";

/// Why claim codes and invites are refused.
pub const CLAIM_OFF: &str = "this Ether signs people in with Microsoft Entra ID: claim codes and invites are off. Owners are the members of the deployment's Entra admin group, members the members of its users group; they sign in with Microsoft Entra ID";

/// Why there is no join ticket, and no list of nodes.
pub const JOIN_OFF: &str = "this Ether is a company's deployment: no computer can be paired with it. An owner sees its services in Settings, System";

/// Why a signed-in device cannot sign another one in: the rules of the tenant
/// (more factors, a managed device) hold for each device only when it signs in
/// at Microsoft itself.
pub const PAIR_OFF: &str = "this Ether signs people in with Microsoft Entra ID: open it on the new device and sign in with Microsoft there. A signed-in device cannot approve another one, and `ether login` is off";

/// The deployment's Entra sign-in settings.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntraConfig {
    /// The tenant's v2.0 issuer:
    /// `https://login.microsoftonline.com/<tenant ID>/v2.0`.
    pub issuer: String,
    /// The application (client) ID of the app registration.
    pub client_id: String,
    /// The object ID of the Entra group whose members are owners.
    pub admin_group: String,
    /// The object ID of the Entra group whose members are members.
    pub users_group: String,
    pub credential: EntraCredential,
    /// Microsoft Graph. Default: [`DEFAULT_GRAPH`] (a national cloud has its
    /// own).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub graph: Option<String>,
    /// Ask Microsoft Graph for the groups that a token does not list
    /// (`ETHER_ENTRA_GRAPH_GROUPS`): needs [`GRAPH_PERMISSIONS`] with admin
    /// consent. Default: off, no Graph call at all.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub graph_groups: bool,
    /// The managed identity endpoint, in the IMDS form. Default: from the
    /// environment (`IDENTITY_ENDPOINT` on Container Apps, else IMDS). For
    /// tests.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity_endpoint: Option<String>,
    /// The client ID of the deployment's Agent ID blueprint
    /// (`ETHER_AGENT_ID_BLUEPRINT`). None: no agent acts on Azure DevOps.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id_blueprint: Option<String>,
    /// The key that seals people's refresh tokens. None: Ether keeps no
    /// refresh token, so personal runs cannot reach Azure DevOps, people sign
    /// in again each day, and schedules stop [`GRACE_MS`] after the last
    /// sign-in of the person who added them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_key: Option<TokenKeySource>,
}

impl EntraConfig {
    fn own_permission(&self) -> String {
        format!("api://{}/{OWN_PERMISSION}", self.client_id)
    }

    /// The scope of a sign-in. With a token key also `offline_access`: the
    /// refresh token that renews the groups and serves the person's Azure
    /// DevOps calls (see [`crate::identity`]).
    pub fn sign_in_scope(&self) -> String {
        let offline = if self.token_key.is_some() {
            " offline_access"
        } else {
            ""
        };
        format!(
            "{} {}{offline}",
            self.own_permission(),
            crate::oidc::SIGN_IN_SCOPE
        )
    }

    /// The scope of a renewed ID token ([`Entra::redeem`] adds
    /// `offline_access`).
    pub fn renew_scope(&self) -> String {
        format!("{} openid profile", self.own_permission())
    }
}

/// Where the deployment's token key is: 32 random bytes, base64, outside
/// the store. It seals people's refresh tokens (AES-256-GCM).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TokenKeySource {
    /// A Key Vault secret, read with the deployment's identity.
    KeyVault { vault: String, secret: String },
    /// The value itself (a local deployment or a test).
    Value { base64: String },
}

/// How the deployment proves itself as the app registration.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum EntraCredential {
    /// A federated credential on the app registration trusts the
    /// deployment's identity (its user-assigned managed identity): no secret
    /// anywhere.
    ManagedIdentity {
        /// The client ID of a user-assigned identity. None: the system one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        identity_client_id: Option<String>,
    },
    /// A client secret in Key Vault, read with the deployment's identity.
    KeyVaultSecret {
        /// `https://<vault>.vault.azure.net`.
        vault: String,
        /// The name of the secret.
        secret: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        identity_client_id: Option<String>,
    },
}

impl EntraCredential {
    /// `managed_identity` or `key_vault_secret`.
    pub fn kind(&self) -> &'static str {
        match self {
            EntraCredential::ManagedIdentity { .. } => "managed_identity",
            EntraCredential::KeyVaultSecret { .. } => "key_vault_secret",
        }
    }

    fn identity_client_id(&self) -> Option<String> {
        match self {
            EntraCredential::ManagedIdentity { identity_client_id }
            | EntraCredential::KeyVaultSecret {
                identity_client_id, ..
            } => identity_client_id.clone(),
        }
    }
}

/// The v2.0 issuer of a tenant at an authority
/// (`https://login.microsoftonline.com`).
pub fn issuer_of_tenant(authority: &str, tenant: &str) -> String {
    format!("{}/{tenant}/v2.0", authority.trim_end_matches('/'))
}

/// A directory object ID: a GUID (letters, digits and `-`). It goes into a
/// Graph URL, so nothing else passes.
fn check_object_id(what: &str, id: &str) -> Result<(), String> {
    if !id.is_empty() && id.len() <= 64 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
    {
        Ok(())
    } else {
        Err(format!("{what} is {id:?}: give the object ID (a GUID)"))
    }
}

impl EntraConfig {
    /// Checks the settings, as a node start does.
    pub fn check(&self) -> Result<(), String> {
        crate::oidc::check_issuer_url(&self.issuer).map_err(|e| format!("entra issuer: {e}"))?;
        if self.client_id.trim().is_empty() {
            return Err("entra: give the client ID of the app registration".into());
        }
        check_object_id("the admin group", &self.admin_group)?;
        check_object_id("the users group", &self.users_group)?;
        if self.admin_group.eq_ignore_ascii_case(&self.users_group) {
            return Err("entra: the admin group and the users group must differ".into());
        }
        if let EntraCredential::KeyVaultSecret { vault, secret, .. } = &self.credential {
            crate::container::check_vault_url(vault)?;
            crate::container::check_secret_name(secret)
                .map_err(|e| format!("the client secret's name: {e}"))?;
        }
        if let Some(g) = &self.graph {
            crate::oidc::check_issuer_url(g).map_err(|e| format!("entra graph: {e}"))?;
        }
        if let Some(b) = &self.agent_id_blueprint
            && !(b.len() == 36 && b.chars().all(|c| c.is_ascii_hexdigit() || c == '-'))
        {
            return Err(format!(
                "ETHER_AGENT_ID_BLUEPRINT is {b:?}: give the blueprint's client ID (a GUID)"
            ));
        }
        match &self.token_key {
            Some(TokenKeySource::KeyVault { vault, secret }) => {
                crate::container::check_vault_url(vault)?;
                crate::container::check_secret_name(secret)
                    .map_err(|e| format!("the token key's name: {e}"))?;
            }
            Some(TokenKeySource::Value { base64 }) => {
                key_of(base64)?;
            }
            None => {}
        }
        Ok(())
    }

    /// Microsoft Graph, without a trailing slash.
    pub fn graph(&self) -> &str {
        self.graph
            .as_deref()
            .unwrap_or(DEFAULT_GRAPH)
            .trim_end_matches('/')
    }

    /// The settings from the environment of a container:
    ///
    /// | Variable | Meaning |
    /// | --- | --- |
    /// | `ETHER_ENTRA_TENANT` | the tenant ID (or `ETHER_ENTRA_ISSUER`) |
    /// | `ETHER_ENTRA_ISSUER` | the v2.0 issuer; default from the tenant |
    /// | `ETHER_ENTRA_AUTHORITY` | default `https://login.microsoftonline.com` |
    /// | `ETHER_ENTRA_CLIENT_ID` | the app registration's client ID |
    /// | `ETHER_ENTRA_ADMIN_GROUP` | the admin group's object ID: owners |
    /// | `ETHER_ENTRA_USERS_GROUP` | the users group's object ID: members |
    /// | `ETHER_ENTRA_CREDENTIAL` | `managed_identity` (default) or `key_vault_secret` |
    /// | `ETHER_ENTRA_SECRET_NAME` | with `key_vault_secret`: the secret in `ETHER_KEYVAULT_URL` |
    /// | `ETHER_ENTRA_GRAPH` | default `https://graph.microsoft.com` |
    /// | `ETHER_ENTRA_GRAPH_GROUPS` | `true`: also ask Graph for the groups; default `false` |
    /// | `ETHER_ENTRA_TOKEN_KEY_SECRET` | the token key: a secret in `ETHER_KEYVAULT_URL` |
    /// | `ETHER_AGENT_ID_BLUEPRINT` | the Agent ID blueprint's client ID |
    ///
    /// The identity is `ETHER_AZURE_CLIENT_ID` (a user-assigned one). None
    /// when no `ETHER_ENTRA_*` variable is set.
    pub fn from_env(env: &impl Env) -> Result<Option<Self>, String> {
        let get = |k: &str| {
            env(k)
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
        };
        const ALL: [&str; 11] = [
            "ETHER_ENTRA_TENANT",
            "ETHER_ENTRA_ISSUER",
            "ETHER_ENTRA_AUTHORITY",
            "ETHER_ENTRA_CLIENT_ID",
            "ETHER_ENTRA_ADMIN_GROUP",
            "ETHER_ENTRA_USERS_GROUP",
            "ETHER_ENTRA_CREDENTIAL",
            "ETHER_ENTRA_SECRET_NAME",
            "ETHER_ENTRA_GRAPH",
            "ETHER_ENTRA_GRAPH_GROUPS",
            "ETHER_ENTRA_TOKEN_KEY_SECRET",
        ];
        if ALL.iter().all(|k| get(k).is_none()) {
            return Ok(None);
        }
        let need =
            |k: &str, what: &str| get(k).ok_or_else(|| format!("Entra sign-in needs {k}: {what}"));
        let issuer = match get("ETHER_ENTRA_ISSUER") {
            Some(i) => i,
            None => issuer_of_tenant(
                &get("ETHER_ENTRA_AUTHORITY").unwrap_or_else(|| az::DEFAULT_AUTHORITY.into()),
                &need("ETHER_ENTRA_TENANT", "the tenant ID")?,
            ),
        };
        let identity_client_id = get("ETHER_AZURE_CLIENT_ID");
        let credential = match get("ETHER_ENTRA_CREDENTIAL").as_deref() {
            None | Some("managed_identity") => {
                EntraCredential::ManagedIdentity { identity_client_id }
            }
            Some("key_vault_secret") => EntraCredential::KeyVaultSecret {
                vault: need("ETHER_KEYVAULT_URL", "the vault of the client secret")?
                    .trim_end_matches('/')
                    .to_string(),
                secret: need(
                    "ETHER_ENTRA_SECRET_NAME",
                    "the name of the client secret in Key Vault",
                )?,
                identity_client_id,
            },
            Some(other) => {
                return Err(format!(
                    "ETHER_ENTRA_CREDENTIAL is {other}: give managed_identity or key_vault_secret"
                ));
            }
        };
        let cfg = EntraConfig {
            issuer,
            client_id: need("ETHER_ENTRA_CLIENT_ID", "the app registration's client ID")?,
            admin_group: need(
                "ETHER_ENTRA_ADMIN_GROUP",
                "the object ID of the admin group",
            )?,
            users_group: need(
                "ETHER_ENTRA_USERS_GROUP",
                "the object ID of the users group",
            )?,
            credential,
            graph: get("ETHER_ENTRA_GRAPH"),
            graph_groups: match get("ETHER_ENTRA_GRAPH_GROUPS").as_deref() {
                None | Some("false") => false,
                Some("true") => true,
                Some(other) => {
                    return Err(format!(
                        "ETHER_ENTRA_GRAPH_GROUPS is {other}: give true or false"
                    ));
                }
            },
            identity_endpoint: None,
            agent_id_blueprint: get("ETHER_AGENT_ID_BLUEPRINT"),
            token_key: match get("ETHER_ENTRA_TOKEN_KEY_SECRET") {
                Some(secret) => Some(TokenKeySource::KeyVault {
                    vault: need("ETHER_KEYVAULT_URL", "the vault of the token key")?
                        .trim_end_matches('/')
                        .to_string(),
                    secret,
                }),
                None => None,
            },
        };
        cfg.check()?;
        Ok(Some(cfg))
    }
}

/// What the groups make of a person.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Owner,
    Member,
}

/// The role of a person in `groups`: the admin group wins. None: neither
/// group, so refused.
pub fn role_of(cfg: &EntraConfig, groups: &[String]) -> Option<Role> {
    let has = |g: &str| groups.iter().any(|x| x.eq_ignore_ascii_case(g));
    if has(&cfg.admin_group) {
        Some(Role::Owner)
    } else if has(&cfg.users_group) {
        Some(Role::Member)
    } else {
        None
    }
}

/// Why Graph gave no answer.
#[derive(Debug, PartialEq, Eq)]
pub enum GraphError {
    /// Graph refused the app (401 or 403): the permissions are not granted.
    NotGranted,
    /// Anything else: no token, no answer, a bad answer.
    Failed(String),
}

impl GraphError {
    /// The reason, for a person.
    pub fn words(&self) -> String {
        match self {
            GraphError::NotGranted => format!(
                "this Ether may not read group membership in Microsoft Graph: an Entra admin grants its app registration the application permissions {GRAPH_PERMISSIONS}, with admin consent"
            ),
            GraphError::Failed(e) => {
                format!("Ether could not read the groups in Microsoft Graph: {e}")
            }
        }
    }
}

/// Why a refresh token gave no token.
#[derive(Debug, PartialEq, Eq)]
pub enum RedeemError {
    /// Entra says that the person is no longer let in: the account is
    /// disabled or deleted, or not assigned to the app any more.
    Gone(String),
    /// Entra refuses the refresh token: the person signs in again.
    SignIn(String),
    /// No answer, or a problem that is not the person's (the app's
    /// credential, a limit, an outage): the refresh token stays.
    Failed(String),
}

impl RedeemError {
    pub fn words(&self) -> &str {
        match self {
            RedeemError::Gone(w) | RedeemError::SignIn(w) | RedeemError::Failed(w) => w,
        }
    }

    /// What the token endpoint's error answer means.
    fn of(status: u16, body: &str) -> Self {
        let v: Value = serde_json::from_str(body).unwrap_or(Value::Null);
        let words = az::error_words(body);
        // AADSTS50057 disabled, 50034 not in the tenant, 50105 not assigned.
        const GONE: [&str; 3] = ["AADSTS50057:", "AADSTS50034:", "AADSTS50105:"];
        let desc = v["error_description"].as_str().unwrap_or_default();
        if status >= 500 || status == 429 {
            return RedeemError::Failed(format!("Entra answered {status} ({words})"));
        }
        if GONE.iter().any(|c| desc.starts_with(c)) {
            return RedeemError::Gone(format!("Entra no longer lets this account in ({words})"));
        }
        match v["error"].as_str().unwrap_or_default() {
            "invalid_grant" | "interaction_required" | "login_required" | "consent_required" => {
                RedeemError::SignIn(format!(
                    "Entra did not renew your Microsoft account's token ({words}): sign in again to connect it"
                ))
            }
            _ => RedeemError::Failed(format!("Entra answered {status} ({words})")),
        }
    }
}

/// What a refresh token gave.
pub struct Redeemed {
    pub token: Token,
    /// The new refresh token, if Entra rotated it.
    pub refresh_token: Option<String>,
    /// With `openid` in the scope: a new ID token.
    pub id_token: Option<String>,
}

/// Entra sign-in at run time: the settings, the deployment's identity, and
/// a Graph token.
pub struct Entra {
    pub cfg: EntraConfig,
    http: reqwest::Client,
    clock: Clock,
    /// The deployment's identity as a client assertion (audience
    /// `api://AzureADTokenExchange`): the sign-in app's federated
    /// credential, and the Agent ID blueprint's.
    deployment: Arc<dyn DeploymentAssertion>,
    /// The vault of the client secret.
    vault: Option<KeyVault>,
    graph_token: tokio::sync::Mutex<Option<Token>>,
    /// The Agent ID adapter, when the deployment has a blueprint.
    pub agent_id: Option<AgentId>,
    /// The vault of the token key, and the key once read.
    key_vault: Option<KeyVault>,
    token_key: tokio::sync::OnceCell<[u8; 32]>,
    /// People's delegated Azure DevOps tokens, by person: redeemed from the
    /// sealed refresh token, kept until five minutes before they expire.
    delegated: tokio::sync::Mutex<HashMap<String, Token>>,
    token_endpoint: tokio::sync::OnceCell<String>,
    /// One check of a person's groups at a time (a page sends many requests
    /// at once when its session is due). Holds when a check last got no
    /// answer (ms; 0: never), so that in an outage the sessions do not each
    /// wait for their own timeout.
    pub(crate) recheck: tokio::sync::Mutex<u64>,
}

impl Entra {
    /// The run-time state of `cfg`. `env` gives the managed identity
    /// endpoint when the config names none.
    pub fn new(cfg: EntraConfig, env: &impl Env) -> Result<Self, String> {
        Self::with_clock(cfg, env, system_clock())
    }

    /// [`Entra::new`] with a clock (Unix seconds) for the token caches.
    pub fn with_clock(cfg: EntraConfig, env: &impl Env, clock: Clock) -> Result<Self, String> {
        cfg.check()?;
        let http = crate::oidc::http();
        let endpoint = match &cfg.identity_endpoint {
            Some(u) => ManagedEndpoint::Imds(u.clone()),
            None => ManagedEndpoint::from_env(|k: &str| env(k)),
        };
        let managed = |resource: &str| az::Managed {
            http: http.clone(),
            endpoint: endpoint.clone(),
            client_id: cfg.credential.identity_client_id(),
            resource: Some(resource.into()),
            clock: clock.clone(),
        };
        let deployment: Arc<dyn DeploymentAssertion> = Arc::new(ManagedIdentityAssertion(
            CachedToken::new(managed(az::AZURE_AUDIENCE), clock.clone()),
        ));
        let vault = match &cfg.credential {
            EntraCredential::ManagedIdentity { .. } => None,
            EntraCredential::KeyVaultSecret { vault, .. } => Some(KeyVault::new(
                vault,
                managed(az::KEY_VAULT_RESOURCE),
                clock.clone(),
            )),
        };
        let key_vault = match &cfg.token_key {
            Some(TokenKeySource::KeyVault { vault, .. }) => Some(KeyVault::new(
                vault,
                managed(az::KEY_VAULT_RESOURCE),
                clock.clone(),
            )),
            _ => None,
        };
        let agent_id = cfg
            .agent_id_blueprint
            .as_deref()
            .map(|b| AgentId::new(b, &cfg.issuer, deployment.clone(), clock.clone()));
        Ok(Entra {
            cfg,
            http,
            clock,
            deployment,
            vault,
            graph_token: tokio::sync::Mutex::new(None),
            agent_id,
            key_vault,
            token_key: tokio::sync::OnceCell::new(),
            delegated: tokio::sync::Mutex::new(HashMap::new()),
            token_endpoint: tokio::sync::OnceCell::new(),
            recheck: tokio::sync::Mutex::new(0),
        })
    }

    /// The client credential for the token endpoint.
    pub async fn client_auth(&self) -> Result<ClientAuth, String> {
        let (Some(vault), EntraCredential::KeyVaultSecret { secret, .. }) =
            (&self.vault, &self.cfg.credential)
        else {
            return self.deployment.assertion().await.map(ClientAuth::Assertion);
        };
        match vault.secret(secret).await {
            Ok(Some(s)) => Ok(ClientAuth::Secret(s)),
            Ok(None) => Err(format!(
                "the client secret {secret} is not in the Key Vault"
            )),
            Err(e) => Err(format!("the client secret could not be read: {e}")),
        }
    }

    // ---- People's refresh tokens ----

    /// The deployment's token key.
    async fn key(&self) -> Result<&[u8; 32], String> {
        self.token_key
            .get_or_try_init(|| async {
                match &self.cfg.token_key {
                    None => Err(NO_TOKEN_KEY.to_string()),
                    Some(TokenKeySource::Value { base64 }) => key_of(base64),
                    Some(TokenKeySource::KeyVault { secret, .. }) => {
                        let vault = self.key_vault.as_ref().ok_or(NO_TOKEN_KEY)?;
                        match vault.secret(secret).await {
                            Ok(Some(v)) => key_of(&v),
                            Ok(None) => Err(format!(
                                "the token key {secret} is not in the Key Vault: deploy/azure/entra-setup.sh makes it"
                            )),
                            Err(e) => Err(format!("the token key could not be read: {e}")),
                        }
                    }
                }
            })
            .await
    }

    /// A key for another use, derived from the token key (HMAC-SHA-256 with
    /// `label`); none if the deployment has no token key.
    pub async fn derived_key(&self, label: &[u8]) -> Result<Option<[u8; 32]>, String> {
        if self.cfg.token_key.is_none() {
            return Ok(None);
        }
        Ok(Some(crate::runner_token::hmac(self.key().await?, label)))
    }

    /// Whether this deployment keeps people's refresh tokens.
    pub fn keeps_refresh_tokens(&self) -> bool {
        self.cfg.token_key.is_some()
    }

    /// Seals a refresh token of `person`.
    pub async fn seal(&self, person: &str, token: &str) -> Result<String, String> {
        seal(self.key().await?, person, token)
    }

    /// Opens a refresh token of `person`.
    pub async fn open(&self, person: &str, sealed: &str) -> Result<String, String> {
        open(self.key().await?, person, sealed)
    }

    /// The person's tokens for `scope` from their refresh token, with the
    /// sign-in app's credential, at `token_endpoint`.
    pub async fn redeem(
        &self,
        token_endpoint: &str,
        refresh_token: &str,
        scope: &str,
    ) -> Result<Redeemed, RedeemError> {
        let now = (self.clock)();
        let auth = self.client_auth().await.map_err(RedeemError::Failed)?;
        let scope = format!("{scope} offline_access");
        let mut form = vec![
            ("grant_type", "refresh_token"),
            ("client_id", self.cfg.client_id.as_str()),
            ("refresh_token", refresh_token),
            ("scope", scope.as_str()),
        ];
        auth.add_to_form(&mut form);
        let r = self
            .http
            .post(token_endpoint)
            .header("accept", "application/json")
            .header("content-type", "application/x-www-form-urlencoded")
            .body(crate::oidc::form_body(&form))
            .send()
            .await
            .map_err(|e| {
                RedeemError::Failed(format!("Entra did not answer: {}", e.without_url()))
            })?;
        let status = r.status();
        let body = r.text().await.unwrap_or_default();
        if !status.is_success() {
            return Err(RedeemError::of(status.as_u16(), &body));
        }
        let token = az::parse_token(&body, now)
            .map_err(|e| RedeemError::Failed(format!("Entra's token answer: {e}")))?;
        let v: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
        let text = |k: &str| v[k].as_str().filter(|s| !s.is_empty()).map(str::to_string);
        Ok(Redeemed {
            token,
            refresh_token: text("refresh_token"),
            id_token: text("id_token"),
        })
    }

    /// People's delegated tokens, by person (see [`crate::identity`]).
    pub(crate) fn delegated(&self) -> &tokio::sync::Mutex<HashMap<String, Token>> {
        &self.delegated
    }

    /// The tenant's token endpoint, from its discovery document (read once).
    pub async fn token_endpoint(&self) -> Result<String, String> {
        self.token_endpoint
            .get_or_try_init(|| async {
                crate::oidc::discover(&self.http, &self.cfg.issuer)
                    .await
                    .map(|d| d.token_endpoint)
            })
            .await
            .cloned()
    }

    /// Now, in Unix seconds, on the token clock.
    pub(crate) fn now_s(&self) -> u64 {
        (self.clock)()
    }

    /// An app-only token for Graph, from `token_endpoint` (the tenant's).
    async fn graph_token(&self, token_endpoint: &str) -> Result<String, GraphError> {
        let now = (self.clock)();
        let mut cur = self.graph_token.lock().await;
        if let Some(t) = cur.as_ref()
            && now + ether_bucket::token::REFRESH_BEFORE < t.expires
        {
            return Ok(t.value.clone());
        }
        let auth = self.client_auth().await.map_err(GraphError::Failed)?;
        let scope = format!("{}/.default", self.cfg.graph());
        let mut form = vec![
            ("grant_type", "client_credentials"),
            ("client_id", self.cfg.client_id.as_str()),
            ("scope", scope.as_str()),
        ];
        auth.add_to_form(&mut form);
        let r = self
            .http
            .post(token_endpoint)
            .header("accept", "application/json")
            .header("content-type", "application/x-www-form-urlencoded")
            .body(crate::oidc::form_body(&form))
            .send()
            .await
            .map_err(|e| {
                GraphError::Failed(format!("Entra did not answer: {}", e.without_url()))
            })?;
        let status = r.status();
        let body = r.text().await.unwrap_or_default();
        if !status.is_success() {
            return Err(GraphError::Failed(format!(
                "Entra gave no token for Graph: {}",
                az::error_words(&body)
            )));
        }
        let t = az::parse_token(&body, now)
            .map_err(|e| GraphError::Failed(format!("Entra's token answer: {e}")))?;
        let v = t.value.clone();
        *cur = Some(t);
        Ok(v)
    }

    /// Which of the two groups the user `oid` is in (transitively), from
    /// Graph `checkMemberGroups`, with the app's own credential.
    pub async fn member_groups(
        &self,
        token_endpoint: &str,
        oid: &str,
    ) -> Result<Vec<String>, GraphError> {
        check_object_id("the user's oid", oid).map_err(GraphError::Failed)?;
        let token = self.graph_token(token_endpoint).await?;
        let r = self
            .http
            .post(format!(
                "{}/v1.0/users/{oid}/checkMemberGroups",
                self.cfg.graph()
            ))
            .bearer_auth(token)
            .json(&json!({"groupIds": [self.cfg.admin_group, self.cfg.users_group]}))
            .send()
            .await
            .map_err(|e| {
                GraphError::Failed(format!("Graph did not answer: {}", e.without_url()))
            })?;
        let status = r.status().as_u16();
        let body: Value = r.json().await.unwrap_or(Value::Null);
        match status {
            200 => {}
            401 | 403 => {
                // A token that Graph no longer takes is fetched again next time.
                *self.graph_token.lock().await = None;
                return Err(GraphError::NotGranted);
            }
            // The user is gone from the directory: in no group.
            404 => return Ok(Vec::new()),
            s => {
                let why = body["error"]["message"]
                    .as_str()
                    .unwrap_or("no reason given");
                return Err(GraphError::Failed(format!("Graph answered {s}: {why}")));
            }
        }
        let groups = body["value"]
            .as_array()
            .ok_or_else(|| GraphError::Failed("Graph's answer has no value".into()))?;
        Ok(groups
            .iter()
            .filter_map(|g| g.as_str().map(str::to_string))
            .collect())
    }
}

/// Why a person's refresh token cannot be kept.
pub const NO_TOKEN_KEY: &str = "this deployment keeps no Microsoft account tokens: an admin sets ETHER_ENTRA_TOKEN_KEY_SECRET (deploy/azure/entra-setup.sh makes the key in the Key Vault)";

/// The 32-byte key of a base64 value.
fn key_of(base64: &str) -> Result<[u8; 32], String> {
    let b = BASE64
        .decode(base64.trim().as_bytes())
        .map_err(|_| "the token key is not base64".to_string())?;
    b.try_into()
        .map_err(|_| "the token key must be 32 bytes (base64 of 32 random bytes)".to_string())
}

/// AES-256-GCM with a random nonce; the additional data binds the sealed
/// token to its person, so it cannot be moved to another. Base64 of nonce
/// and ciphertext.
fn seal(key: &[u8; 32], person: &str, token: &str) -> Result<String, String> {
    let k = LessSafeKey::new(UnboundKey::new(&AES_256_GCM, key).map_err(|_| "the token key")?);
    let mut nonce = [0u8; NONCE_LEN];
    getrandom::fill(&mut nonce).map_err(|_| "no random source")?;
    let mut data = token.as_bytes().to_vec();
    k.seal_in_place_append_tag(
        Nonce::assume_unique_for_key(nonce),
        Aad::from(person.as_bytes()),
        &mut data,
    )
    .map_err(|_| "the token could not be sealed")?;
    let mut out = nonce.to_vec();
    out.extend(data);
    Ok(BASE64.encode(&out))
}

fn open(key: &[u8; 32], person: &str, sealed: &str) -> Result<String, String> {
    let bad = "the kept Microsoft account token does not open (the token key changed?): sign in again to connect it";
    let b = BASE64.decode(sealed.as_bytes()).map_err(|_| bad)?;
    if b.len() < NONCE_LEN {
        return Err(bad.into());
    }
    let (n, c) = b.split_at(NONCE_LEN);
    let k = LessSafeKey::new(UnboundKey::new(&AES_256_GCM, key).map_err(|_| bad)?);
    let nonce = Nonce::try_assume_unique_for_key(n).map_err(|_| bad)?;
    let mut data = c.to_vec();
    let plain = k
        .open_in_place(nonce, Aad::from(person.as_bytes()), &mut data)
        .map_err(|_| bad)?;
    String::from_utf8(plain.to_vec()).map_err(|_| bad.into())
}

/// The deployment's Entra sign-in, if the config sets one.
pub fn from_config(
    cfg: Option<&EntraConfig>,
    env: &impl Env,
) -> Result<Option<Arc<Entra>>, String> {
    cfg.map(|c| Entra::new(c.clone(), env).map(Arc::new))
        .transpose()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env_of(pairs: &'static [(&'static str, &'static str)]) -> impl Env {
        move |k: &str| {
            pairs
                .iter()
                .find(|(n, _)| *n == k)
                .map(|(_, v)| v.to_string())
        }
    }

    #[test]
    fn only_a_refusal_of_the_person_ends_their_refresh_token() {
        let of = |s: u16, e: &str, d: &str| {
            RedeemError::of(s, &json!({"error": e, "error_description": d}).to_string())
        };
        let gone = of(
            400,
            "invalid_grant",
            "AADSTS50057: The user account is disabled.",
        );
        assert!(matches!(gone, RedeemError::Gone(_)), "{gone:?}");
        let gone = of(400, "invalid_grant", "AADSTS50105: not assigned to a role");
        assert!(matches!(gone, RedeemError::Gone(_)), "{gone:?}");
        let old = of(
            400,
            "invalid_grant",
            "AADSTS700082: The refresh token has expired.",
        );
        assert!(matches!(old, RedeemError::SignIn(_)), "{old:?}");
        // The app's own credential, a limit, an outage: not the person.
        for e in [
            of(
                401,
                "invalid_client",
                "AADSTS700213: no matching federated identity",
            ),
            of(429, "invalid_grant", "slow down"),
            RedeemError::of(503, "<html>"),
        ] {
            assert!(matches!(e, RedeemError::Failed(_)), "{e:?}");
        }
    }

    const ADMIN: &str = "00000000-0000-0000-0000-00000000000a";
    const USERS: &str = "00000000-0000-0000-0000-00000000000b";

    #[test]
    fn no_entra_variables_means_no_entra() {
        assert_eq!(EntraConfig::from_env(&env_of(&[])).unwrap(), None);
    }

    #[test]
    fn the_environment_gives_the_settings() {
        let c = EntraConfig::from_env(&env_of(&[
            ("ETHER_ENTRA_TENANT", "tenant-1"),
            ("ETHER_ENTRA_CLIENT_ID", "client-1"),
            ("ETHER_ENTRA_ADMIN_GROUP", ADMIN),
            ("ETHER_ENTRA_USERS_GROUP", USERS),
            ("ETHER_AZURE_CLIENT_ID", "mi-1"),
        ]))
        .unwrap()
        .unwrap();
        assert_eq!(c.issuer, "https://login.microsoftonline.com/tenant-1/v2.0");
        assert_eq!(
            c.credential,
            EntraCredential::ManagedIdentity {
                identity_client_id: Some("mi-1".into())
            }
        );
        assert_eq!(c.graph(), DEFAULT_GRAPH);

        let c = EntraConfig::from_env(&env_of(&[
            ("ETHER_ENTRA_TENANT", "tenant-1"),
            ("ETHER_ENTRA_CLIENT_ID", "client-1"),
            ("ETHER_ENTRA_ADMIN_GROUP", ADMIN),
            ("ETHER_ENTRA_USERS_GROUP", USERS),
            ("ETHER_ENTRA_CREDENTIAL", "key_vault_secret"),
            ("ETHER_ENTRA_SECRET_NAME", "ether-entra-secret"),
            ("ETHER_KEYVAULT_URL", "https://vault.example.test/"),
        ]))
        .unwrap()
        .unwrap();
        assert_eq!(
            c.credential,
            EntraCredential::KeyVaultSecret {
                vault: "https://vault.example.test".into(),
                secret: "ether-entra-secret".into(),
                identity_client_id: None,
            }
        );
    }

    #[test]
    fn missing_or_bad_values_are_named() {
        let e = EntraConfig::from_env(&env_of(&[("ETHER_ENTRA_CLIENT_ID", "c")])).unwrap_err();
        assert!(e.contains("ETHER_ENTRA_TENANT"), "{e}");
        let e = EntraConfig::from_env(&env_of(&[
            ("ETHER_ENTRA_TENANT", "t"),
            ("ETHER_ENTRA_CLIENT_ID", "c"),
            ("ETHER_ENTRA_ADMIN_GROUP", ADMIN),
        ]))
        .unwrap_err();
        assert!(e.contains("ETHER_ENTRA_USERS_GROUP"), "{e}");
        let e = EntraConfig::from_env(&env_of(&[
            ("ETHER_ENTRA_TENANT", "t"),
            ("ETHER_ENTRA_CLIENT_ID", "c"),
            ("ETHER_ENTRA_ADMIN_GROUP", ADMIN),
            ("ETHER_ENTRA_USERS_GROUP", ADMIN),
        ]))
        .unwrap_err();
        assert!(e.contains("differ"), "{e}");
        let e = EntraConfig::from_env(&env_of(&[
            ("ETHER_ENTRA_TENANT", "t"),
            ("ETHER_ENTRA_CLIENT_ID", "c"),
            ("ETHER_ENTRA_ADMIN_GROUP", "a/../b"),
            ("ETHER_ENTRA_USERS_GROUP", USERS),
        ]))
        .unwrap_err();
        assert!(e.contains("admin group"), "{e}");
        let e = EntraConfig::from_env(&env_of(&[
            ("ETHER_ENTRA_TENANT", "t"),
            ("ETHER_ENTRA_CLIENT_ID", "c"),
            ("ETHER_ENTRA_ADMIN_GROUP", ADMIN),
            ("ETHER_ENTRA_USERS_GROUP", USERS),
            ("ETHER_ENTRA_CREDENTIAL", "key_vault_secret"),
        ]))
        .unwrap_err();
        assert!(e.contains("ETHER_KEYVAULT_URL"), "{e}");
    }

    #[test]
    fn a_sealed_token_opens_only_for_its_person_and_key() {
        let key = [7u8; 32];
        let s = seal(&key, "p-ana", "rt-secret-value").unwrap();
        assert!(!s.contains("rt-secret-value"));
        assert_ne!(
            s,
            seal(&key, "p-ana", "rt-secret-value").unwrap(),
            "a fresh nonce"
        );
        assert_eq!(open(&key, "p-ana", &s).unwrap(), "rt-secret-value");
        assert!(open(&key, "p-ben", &s).is_err(), "bound to the person");
        assert!(open(&[8u8; 32], "p-ana", &s).is_err(), "another key");
        assert!(key_of(&BASE64.encode(&[1u8; 16])).is_err());
        assert_eq!(key_of(&BASE64.encode(&key)).unwrap(), key);
    }

    #[test]
    fn the_blueprint_and_token_key_come_from_the_environment() {
        let c = EntraConfig::from_env(&env_of(&[
            ("ETHER_ENTRA_TENANT", "tenant-1"),
            ("ETHER_ENTRA_CLIENT_ID", "client-1"),
            ("ETHER_ENTRA_ADMIN_GROUP", ADMIN),
            ("ETHER_ENTRA_USERS_GROUP", USERS),
            (
                "ETHER_AGENT_ID_BLUEPRINT",
                "00000000-0000-0000-0000-0000000000bb",
            ),
            ("ETHER_ENTRA_TOKEN_KEY_SECRET", "ether-token-key"),
            ("ETHER_KEYVAULT_URL", "https://vault.example.test/"),
        ]))
        .unwrap()
        .unwrap();
        assert_eq!(
            c.agent_id_blueprint.as_deref(),
            Some("00000000-0000-0000-0000-0000000000bb")
        );
        assert_eq!(
            c.token_key,
            Some(TokenKeySource::KeyVault {
                vault: "https://vault.example.test".into(),
                secret: "ether-token-key".into(),
            })
        );
        let e = EntraConfig::from_env(&env_of(&[
            ("ETHER_ENTRA_TENANT", "tenant-1"),
            ("ETHER_ENTRA_CLIENT_ID", "client-1"),
            ("ETHER_ENTRA_ADMIN_GROUP", ADMIN),
            ("ETHER_ENTRA_USERS_GROUP", USERS),
            ("ETHER_AGENT_ID_BLUEPRINT", "my-blueprint"),
        ]))
        .unwrap_err();
        assert!(e.contains("ETHER_AGENT_ID_BLUEPRINT"), "{e}");
    }

    #[test]
    fn the_admin_group_wins() {
        let c = EntraConfig {
            issuer: "https://id.example.test".into(),
            client_id: "c".into(),
            admin_group: ADMIN.into(),
            users_group: USERS.into(),
            credential: EntraCredential::ManagedIdentity {
                identity_client_id: None,
            },
            graph: None,
            graph_groups: false,
            identity_endpoint: None,
            agent_id_blueprint: None,
            token_key: None,
        };
        let g = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(role_of(&c, &g(&[USERS, ADMIN])), Some(Role::Owner));
        assert_eq!(
            role_of(&c, &g(&[&USERS.to_uppercase()])),
            Some(Role::Member)
        );
        assert_eq!(role_of(&c, &g(&["other"])), None);
        assert_eq!(role_of(&c, &[]), None);
    }
}
