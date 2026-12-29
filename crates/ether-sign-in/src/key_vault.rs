//! Azure Key Vault, read with the identity of the node: where a deployment
//! keeps its secrets.

use ether_bucket::CachedToken;
use ether_bucket::entra::{self, ManagedEndpoint};
use ether_bucket::token::{BoxFut, Clock, TokenSource, system_clock};

/// The Key Vault API version of a secret read.
pub const KEY_VAULT_API: &str = "7.4";
/// A lookup of an environment variable; empty counts as unset.
pub trait Env: Fn(&str) -> Option<String> {}
impl<F: Fn(&str) -> Option<String>> Env for F {}

/// A variable without the spaces around it; empty counts as unset.
pub fn get(env: &impl Env, k: &str) -> Option<String> {
    env(k)
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

/// A vault URL is HTTPS; plain HTTP only on loopback (a test).
pub fn check_vault_url(url: &str) -> Result<(), String> {
    let loopback = ["http://127.0.0.1:", "http://localhost:", "http://[::1]:"];
    if url.starts_with("https://") || loopback.iter().any(|p| url.starts_with(p)) {
        Ok(())
    } else {
        Err(format!(
            "ETHER_KEYVAULT_URL is {url}: give https://<vault>.vault.azure.net"
        ))
    }
}

/// Key Vault secret names: 1 to 127 letters, digits and `-`.
pub fn check_secret_name(n: &str) -> Result<(), String> {
    if !n.is_empty() && n.len() <= 127 && n.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
        Ok(())
    } else {
        Err(format!(
            "{n:?} is not a Key Vault secret name (letters, digits and -)"
        ))
    }
}

/// A store of named secrets. Key Vault in a deployment, a fake in tests.
pub trait SecretStore: Send + Sync {
    /// The value of a secret; `None` when there is no such secret.
    fn secret<'a>(&'a self, name: &'a str) -> BoxFut<'a, Result<Option<String>, String>>;
}

/// Azure Key Vault, read with an Entra token.
pub struct KeyVault {
    http: reqwest::Client,
    url: String,
    token: CachedToken,
}

impl KeyVault {
    /// A vault at `url` with tokens from `source`.
    pub fn new(url: &str, source: impl TokenSource + 'static, clock: Clock) -> Self {
        KeyVault {
            http: http_client(),
            url: url.trim_end_matches('/').to_string(),
            token: CachedToken::new(source, clock),
        }
    }

    /// A vault read with the managed identity of the Azure resource the node
    /// runs on: `IDENTITY_ENDPOINT` and `IDENTITY_HEADER` on Container Apps,
    /// else IMDS. `ETHER_AZURE_CLIENT_ID` picks a user-assigned identity.
    pub fn managed(url: &str, env: &impl Env) -> Self {
        let clock = system_clock();
        let source = entra::Managed {
            http: http_client(),
            endpoint: ManagedEndpoint::from_env(|k: &str| get(env, k)),
            client_id: get(env, "ETHER_AZURE_CLIENT_ID"),
            resource: Some(entra::KEY_VAULT_RESOURCE.into()),
            clock: clock.clone(),
        };
        KeyVault::new(url, source, clock)
    }
}

fn http_client() -> reqwest::Client {
    reqwest::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(5))
        .timeout(std::time::Duration::from_secs(15))
        .build()
        .expect("the HTTP client builds")
}

impl SecretStore for KeyVault {
    fn secret<'a>(&'a self, name: &'a str) -> BoxFut<'a, Result<Option<String>, String>> {
        Box::pin(async move {
            check_secret_name(name)?;
            let token = self
                .token
                .get()
                .await
                .map_err(|e| format!("key vault: {e}"))?;
            let r = self
                .http
                .get(format!(
                    "{}/secrets/{name}?api-version={KEY_VAULT_API}",
                    self.url
                ))
                .bearer_auth(token)
                .send()
                .await
                .map_err(|e| format!("key vault: {}", e.without_url()))?;
            let status = r.status().as_u16();
            let body = r.text().await.unwrap_or_default();
            match status {
                200 => {}
                404 => return Ok(None),
                401 | 403 => {
                    return Err(format!(
                        "key vault: the node's identity may not read secret {name} ({status} {}); give it the role Key Vault Secrets User on the vault",
                        error_code(&body)
                    ));
                }
                _ => {
                    return Err(format!(
                        "key vault: reading secret {name} failed: {status} {}",
                        error_code(&body)
                    ));
                }
            }
            let v: serde_json::Value = serde_json::from_str(&body)
                .map_err(|_| format!("key vault: the answer for {name} is not JSON"))?;
            v["value"]
                .as_str()
                .map(|s| Some(s.to_string()))
                .ok_or_else(|| format!("key vault: the answer for {name} has no value"))
        })
    }
}

/// The error code of a Key Vault error answer, never its whole body.
fn error_code(body: &str) -> String {
    serde_json::from_str::<serde_json::Value>(body)
        .ok()
        .and_then(|v| v["error"]["code"].as_str().map(String::from))
        .unwrap_or_default()
}
