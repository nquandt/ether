//! Tokens for the data plane. All three ways reuse the Entra code of
//! `ether-bucket`, with the data-plane audience:
//!
//! - [`managed`]: a managed identity (IMDS, or `IDENTITY_ENDPOINT` with
//!   `IDENTITY_HEADER` on Container Apps and App Service).
//! - [`federated`]: a federated client assertion signed by the deployment's
//!   own issuer (workload identity).
//! - [`AzureCli`]: the Azure CLI's signed-in account, for development only.

use std::sync::Arc;
use std::time::Duration;

use ether_bucket::entra::{self, Federated, Managed, ManagedEndpoint};
use ether_bucket::token::{AssertionSigner, BoxFut, Clock, Token, TokenSource};

use crate::{DATA_PLANE_RESOURCE, DATA_PLANE_SCOPE};

/// A client for token endpoints: short timeouts, no redirects.
pub fn token_http() -> reqwest::Client {
    reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(10))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .expect("http client")
}

/// A managed identity token for the data plane. `client_id` picks a
/// user-assigned identity. `env` reads environment variables (a function so
/// a test can pass its own).
pub fn managed(
    client_id: Option<String>,
    env: impl Fn(&str) -> Option<String>,
    clock: Clock,
) -> Managed {
    let endpoint = match (env("IDENTITY_ENDPOINT"), env("IDENTITY_HEADER")) {
        (Some(url), Some(header)) => ManagedEndpoint::AppService { url, header },
        _ => ManagedEndpoint::Imds(env("ETHER_AZURE_IMDS").unwrap_or_else(|| entra::IMDS.into())),
    };
    Managed {
        http: token_http(),
        endpoint,
        client_id,
        resource: Some(DATA_PLANE_RESOURCE.into()),
        clock,
    }
}

/// A token for a federated client assertion (workload identity), with the
/// data-plane scope.
pub fn federated(
    authority: Option<String>,
    tenant: String,
    client_id: String,
    signer: Arc<dyn AssertionSigner>,
    clock: Clock,
) -> Federated {
    Federated {
        http: token_http(),
        authority: authority.unwrap_or_else(|| entra::DEFAULT_AUTHORITY.into()),
        tenant,
        client_id,
        subject: None,
        audience: None,
        scope: Some(DATA_PLANE_SCOPE.into()),
        signer,
        clock,
    }
}

/// The Azure CLI's signed-in account (`az account get-access-token`), for
/// development on a desktop. Never used by a node in a deployment.
pub struct AzureCli {
    pub clock: Clock,
}

impl TokenSource for AzureCli {
    fn fetch(&self) -> BoxFut<'_, Result<Token, String>> {
        Box::pin(async move {
            let args = [
                "account",
                "get-access-token",
                "--scope",
                DATA_PLANE_SCOPE,
                "--output",
                "json",
            ];
            // On Windows `az` is a batch file, which only `cmd` runs.
            let mut cmd = if cfg!(windows) {
                let mut c = tokio::process::Command::new("cmd");
                c.arg("/C").arg("az");
                c
            } else {
                tokio::process::Command::new("az")
            };
            let out = cmd
                .args(args)
                .stdin(std::process::Stdio::null())
                .kill_on_drop(true)
                .output()
                .await
                .map_err(|e| format!("azure cli: cannot start az: {e}"))?;
            if !out.status.success() {
                // The CLI's error text says what to do ("run az login"); it
                // holds no token.
                let err = String::from_utf8_lossy(&out.stderr);
                let line = err.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
                return Err(format!("azure cli: {}", line.trim()));
            }
            cli_token(&String::from_utf8_lossy(&out.stdout), (self.clock)())
        })
    }
}

/// The token of `az account get-access-token --output json`:
/// `accessToken` with `expires_on` (Unix seconds; older versions only have
/// `expiresOn` as local time, so the token is then kept 10 minutes).
pub(crate) fn cli_token(stdout: &str, now: u64) -> Result<Token, String> {
    let v: serde_json::Value = serde_json::from_str(stdout)
        .map_err(|_| "azure cli: the answer is not JSON".to_string())?;
    let value = v["accessToken"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or("azure cli: the answer has no accessToken")?
        .to_string();
    let expires = match &v["expires_on"] {
        serde_json::Value::Number(n) => n.as_u64(),
        serde_json::Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
    .unwrap_or(now + 600);
    Ok(Token { value, expires })
}

/// A fixed token (tests, or a token got some other way). Its `Debug` hides
/// the value.
pub struct StaticToken(pub String);

impl std::fmt::Debug for StaticToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("StaticToken(..)")
    }
}

impl TokenSource for StaticToken {
    fn fetch(&self) -> BoxFut<'_, Result<Token, String>> {
        let value = self.0.clone();
        Box::pin(async move {
            Ok(Token {
                value,
                expires: u64::MAX / 2,
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cli_token_takes_expires_on() {
        let t = cli_token(
            r#"{"accessToken":"tok","expiresOn":"2026-12-21 10:00:00.000000","expires_on":1800000000,"tokenType":"Bearer"}"#,
            1,
        )
        .unwrap();
        assert_eq!((t.value.as_str(), t.expires), ("tok", 1800000000));
        let t = cli_token(r#"{"accessToken":"tok","expiresOn":"x"}"#, 100).unwrap();
        assert_eq!(t.expires, 700);
        assert!(cli_token(r#"{"accessToken":""}"#, 1).is_err());
        assert!(cli_token("not json", 1).is_err());
    }

    #[test]
    fn managed_uses_the_data_plane_resource_and_the_app_service_endpoint() {
        let m = managed(
            None,
            |k| match k {
                "IDENTITY_ENDPOINT" => Some("http://127.0.0.1:1/token".into()),
                "IDENTITY_HEADER" => Some("h".into()),
                _ => None,
            },
            ether_bucket::token::system_clock(),
        );
        assert_eq!(m.resource.as_deref(), Some(DATA_PLANE_RESOURCE));
        assert!(matches!(m.endpoint, ManagedEndpoint::AppService { .. }));
        let m = managed(None, |_| None, ether_bucket::token::system_clock());
        assert_eq!(m.endpoint, ManagedEndpoint::Imds(entra::IMDS.into()));
    }
}
