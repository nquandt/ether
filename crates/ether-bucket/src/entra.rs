//! Microsoft Entra tokens, with no secret on the node. Azure Blob is the
//! default audience; another service (the ACA sandbox data plane in
//! `ether-aca`) sets its own resource or scope:
//!
//! - [`Managed`]: the managed identity of the Azure resource the node runs
//!   on, from the instance metadata service (IMDS) or, on App Service and
//!   Container Apps, from `IDENTITY_ENDPOINT` with `IDENTITY_HEADER`.
//! - [`Federated`]: workload identity federation. The node signs a short
//!   client assertion as the deployment's issuer and trades it at the
//!   tenant's token endpoint (client credentials with a `jwt-bearer`
//!   assertion).

use std::sync::Arc;

use crate::sign::enc;
use crate::token::{ASSERTION_LIFE, AssertionSigner, BoxFut, Clock, Token, TokenSource, json_u64};

/// The scope of a token for Azure Storage (the v2 token endpoint).
pub const STORAGE_SCOPE: &str = "https://storage.azure.com/.default";
/// The resource of a token for Azure Storage (managed identity endpoints).
pub const STORAGE_RESOURCE: &str = "https://storage.azure.com/";
/// The resource of a token for Azure Key Vault (managed identity endpoints).
pub const KEY_VAULT_RESOURCE: &str = "https://vault.azure.net";
/// The audience that Entra wants in a federated assertion.
pub const AZURE_AUDIENCE: &str = "api://AzureADTokenExchange";
/// The Entra sign-in host of the public cloud.
pub const DEFAULT_AUTHORITY: &str = "https://login.microsoftonline.com";
/// The instance metadata service of an Azure VM (and AKS, Container
/// Instances).
pub const IMDS: &str = "http://169.254.169.254/metadata/identity/oauth2/token";

/// How a node gets its token.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntraMode {
    Managed,
    Federated,
}

impl EntraMode {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "managed" => Some(EntraMode::Managed),
            "federated" => Some(EntraMode::Federated),
            _ => None,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            EntraMode::Managed => "managed",
            EntraMode::Federated => "federated",
        }
    }
}

/// Where a managed identity token comes from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ManagedEndpoint {
    /// IMDS (the URL is [`IMDS`] outside a test).
    Imds(String),
    /// App Service and Container Apps: `IDENTITY_ENDPOINT`, with
    /// `IDENTITY_HEADER` in `X-IDENTITY-HEADER`.
    AppService { url: String, header: String },
}

impl ManagedEndpoint {
    /// The endpoint of this process's environment: `IDENTITY_ENDPOINT` with
    /// `IDENTITY_HEADER` (App Service, Container Apps), else IMDS at
    /// `ETHER_AZURE_IMDS` (a test) or [`IMDS`].
    pub fn from_env(env: impl Fn(&str) -> Option<String>) -> ManagedEndpoint {
        match (env("IDENTITY_ENDPOINT"), env("IDENTITY_HEADER")) {
            (Some(url), Some(header)) => ManagedEndpoint::AppService { url, header },
            _ => ManagedEndpoint::Imds(env("ETHER_AZURE_IMDS").unwrap_or_else(|| IMDS.to_string())),
        }
    }
}

/// A managed identity token. `client_id` picks a user-assigned identity.
pub struct Managed {
    pub http: reqwest::Client,
    pub endpoint: ManagedEndpoint,
    pub client_id: Option<String>,
    /// The resource of the token. `None`: [`STORAGE_RESOURCE`].
    pub resource: Option<String>,
    pub clock: Clock,
}

impl TokenSource for Managed {
    fn fetch(&self) -> BoxFut<'_, Result<Token, String>> {
        Box::pin(async move {
            let resource = self.resource.as_deref().unwrap_or(STORAGE_RESOURCE);
            let mut q = vec![("resource", resource.to_string())];
            let (url, req) = match &self.endpoint {
                ManagedEndpoint::Imds(url) => {
                    q.insert(0, ("api-version", "2018-02-01".into()));
                    if let Some(c) = &self.client_id {
                        q.push(("client_id", c.clone()));
                    }
                    (url, ("metadata", "true".to_string()))
                }
                ManagedEndpoint::AppService { url, header } => {
                    q.insert(0, ("api-version", "2019-08-01".into()));
                    if let Some(c) = &self.client_id {
                        q.push(("client_id", c.clone()));
                    }
                    (url, ("x-identity-header", header.clone()))
                }
            };
            let full = format!("{url}?{}", form(&q));
            let r = self
                .http
                .get(full)
                .header(req.0, req.1)
                .send()
                .await
                .map_err(|e| format!("managed identity: {}", e.without_url()))?;
            let status = r.status();
            let body = r.text().await.unwrap_or_default();
            if !status.is_success() {
                return Err(format!("managed identity: {status} {}", error_words(&body)));
            }
            parse_token(&body, (self.clock)()).map_err(|e| format!("managed identity: {e}"))
        })
    }
}

/// A token for a federated client assertion.
pub struct Federated {
    pub http: reqwest::Client,
    /// `https://login.microsoftonline.com`, or a national cloud.
    pub authority: String,
    pub tenant: String,
    pub client_id: String,
    /// The `sub` of the assertion. Default: the signer's subject.
    pub subject: Option<String>,
    /// The `aud` of the assertion. Default: [`AZURE_AUDIENCE`].
    pub audience: Option<String>,
    /// The scope of the token. `None`: [`STORAGE_SCOPE`].
    pub scope: Option<String>,
    pub signer: Arc<dyn AssertionSigner>,
    pub clock: Clock,
}

impl Federated {
    /// The token endpoint of the tenant.
    pub fn token_url(&self) -> String {
        format!(
            "{}/{}/oauth2/v2.0/token",
            self.authority.trim_end_matches('/'),
            enc(&self.tenant, false)
        )
    }
}

impl TokenSource for Federated {
    fn fetch(&self) -> BoxFut<'_, Result<Token, String>> {
        Box::pin(async move {
            let now = (self.clock)();
            let sub = self
                .subject
                .clone()
                .unwrap_or_else(|| self.signer.subject());
            let aud = self.audience.as_deref().unwrap_or(AZURE_AUDIENCE);
            let assertion = self
                .signer
                .sign(&sub, aud, now, ASSERTION_LIFE)
                .map_err(|e| format!("entra token: sign the assertion: {e}"))?;
            let body = form(&[
                ("client_id", self.client_id.clone()),
                (
                    "scope",
                    self.scope.as_deref().unwrap_or(STORAGE_SCOPE).to_string(),
                ),
                ("grant_type", "client_credentials".into()),
                (
                    "client_assertion_type",
                    "urn:ietf:params:oauth:client-assertion-type:jwt-bearer".into(),
                ),
                ("client_assertion", assertion),
            ]);
            let r = self
                .http
                .post(self.token_url())
                .header("content-type", "application/x-www-form-urlencoded")
                .body(body)
                .send()
                .await
                .map_err(|e| format!("entra token: {}", e.without_url()))?;
            let status = r.status();
            let text = r.text().await.unwrap_or_default();
            if !status.is_success() {
                return Err(format!("entra token: {status} {}", error_words(&text)));
            }
            parse_token(&text, now).map_err(|e| format!("entra token: {e}"))
        })
    }
}

fn form(pairs: &[(&str, String)]) -> String {
    pairs
        .iter()
        .map(|(k, v)| format!("{k}={}", enc(v, false)))
        .collect::<Vec<_>>()
        .join("&")
}

/// The token of an answer: `access_token`, with `expires_on` (Unix seconds)
/// or `expires_in` (seconds from `now`).
pub fn parse_token(body: &str, now: u64) -> Result<Token, String> {
    let v: serde_json::Value =
        serde_json::from_str(body).map_err(|_| "the answer is not JSON".to_string())?;
    let value = v["access_token"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or("the answer has no access_token")?
        .to_string();
    let expires = json_u64(&v["expires_on"])
        .or_else(|| json_u64(&v["expires_in"]).map(|s| now + s))
        .ok_or("the answer has no expiry")?;
    Ok(Token { value, expires })
}

/// The error code and the first line of the description of an OAuth error
/// answer (`AADSTS…` codes say what is wrong), never the whole body.
pub fn error_words(body: &str) -> String {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(body) else {
        return String::new();
    };
    let code = v["error"].as_str().unwrap_or_default();
    let desc = v["error_description"]
        .as_str()
        .or_else(|| v["message"].as_str())
        .unwrap_or_default()
        .lines()
        .next()
        .unwrap_or_default();
    format!("{code}: {desc}")
        .trim_matches([':', ' '])
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_parse() {
        let t = parse_token(r#"{"access_token":"a","expires_in":3599}"#, 100).unwrap();
        assert_eq!(
            t,
            Token {
                value: "a".into(),
                expires: 3699
            }
        );
        let t = parse_token(r#"{"access_token":"b","expires_on":"1800000000"}"#, 100).unwrap();
        assert_eq!(t.expires, 1_800_000_000);
        assert!(parse_token(r#"{"expires_in":1}"#, 0).is_err());
        assert_eq!(
            error_words(
                r#"{"error":"invalid_client","error_description":"AADSTS700211: No matching federated identity record found.\r\nTrace ID: x"}"#
            ),
            "invalid_client: AADSTS700211: No matching federated identity record found."
        );
        assert_eq!(EntraMode::parse("Federated"), Some(EntraMode::Federated));
        assert_eq!(EntraMode::parse("x"), None);
    }
}
