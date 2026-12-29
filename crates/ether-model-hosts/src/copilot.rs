//! GitHub Copilot as a personal login: its tokens and its API.
//!
//! The long-lived GitHub token is the person's secret in the deployment store
//! (the secret of their `github_copilot` backend), so any node can serve their
//! runs. The sign-in that gets it is in `ether-models`. For each model call the
//! gateway exchanges it for a short-lived Copilot token, cached per person
//! until shortly before it expires.
//!
//! A personal login serves that person's own runs only: never an agent,
//! never another person.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use reqwest::RequestBuilder;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use ether_data::util::{now_ms, sha256_hex};
use ether_git::hosts::GitHosts;

/// The headers that the Copilot API expects from a client.
pub const COPILOT_HEADERS: [(&str, &str); 4] = [
    ("User-Agent", "GitHubCopilotChat/0.35.0"),
    ("Editor-Version", "vscode/1.107.0"),
    ("Editor-Plugin-Version", "copilot-chat/0.35.0"),
    ("Copilot-Integration-Id", "vscode-chat"),
];
/// The API version of the Copilot model list.
const COPILOT_API_VERSION: &str = "2026-06-01";
/// The Copilot API of an individual plan, when the token names none.
const DEFAULT_API: &str = "https://api.individual.githubcopilot.com";
/// A cached Copilot token is renewed when less than this is left.
const TOKEN_MARGIN_MS: u64 = 5 * 60 * 1000;
/// The addresses that a GitHub Copilot login uses, for a test or GitHub
/// Enterprise. Each one falls back to its environment variable
/// (`ETHER_COPILOT_GITHUB`, `ETHER_COPILOT_GITHUB_API`, `ETHER_COPILOT_API`),
/// then to the public host.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CopilotHosts {
    /// The GitHub web base of the device sign-in, for example
    /// `https://github.com` (`/login/device/code`, `/login/oauth/access_token`).
    #[serde(default)]
    pub github: Option<String>,
    /// The GitHub REST API base, for example `https://api.github.com`
    /// (`/copilot_internal/v2/token`, `/user`).
    #[serde(default)]
    pub github_api: Option<String>,
    /// The Copilot API base. Default: the endpoint that the token exchange
    /// names.
    #[serde(default)]
    pub api: Option<String>,
}

impl CopilotHosts {
    pub fn github(&self) -> String {
        GitHosts::pick(&self.github, "ETHER_COPILOT_GITHUB")
            .unwrap_or_else(|| "https://github.com".into())
    }

    pub fn github_api(&self) -> String {
        GitHosts::pick(&self.github_api, "ETHER_COPILOT_GITHUB_API")
            .unwrap_or_else(|| "https://api.github.com".into())
    }

    /// A fixed Copilot API base, if set.
    pub fn api(&self) -> Option<String> {
        GitHosts::pick(&self.api, "ETHER_COPILOT_API")
    }
}

/// A Copilot token and the API base it is for.
#[derive(Clone, Debug)]
pub struct CopilotToken {
    pub token: String,
    pub api: String,
}

#[derive(Clone)]
struct Cached {
    /// The SHA-256 of the GitHub token that it came from.
    key: String,
    token: CopilotToken,
    renew_at: u64,
}

type Clock = Arc<dyn Fn() -> u64 + Send + Sync>;

/// GitHub Copilot as this node calls it, with the Copilot tokens that it has.
/// They are in memory only.
pub struct Copilot {
    hosts: CopilotHosts,
    http: reqwest::Client,
    clock: Mutex<Clock>,
    tokens: Mutex<HashMap<String, Cached>>,
}

impl Copilot {
    pub fn new(hosts: CopilotHosts) -> Self {
        Copilot {
            hosts,
            http: reqwest::Client::new(),
            clock: Mutex::new(Arc::new(now_ms)),
            tokens: Mutex::default(),
        }
    }

    /// The GitHub web base of the device sign-in.
    pub fn github(&self) -> String {
        self.hosts.github()
    }

    /// Sets the clock (ms since 1970) of token expiry and code expiry. For
    /// tests.
    pub fn set_clock(&self, f: impl Fn() -> u64 + Send + Sync + 'static) {
        *self.clock.lock().expect("the clock lock") = Arc::new(f);
    }

    /// The time of that clock.
    pub fn now(&self) -> u64 {
        let f = self.clock.lock().expect("the clock lock").clone();
        f()
    }

    /// Forgets the person's Copilot token (at sign-out).
    pub fn forget(&self, person: &str) {
        self.tokens.lock().expect("the tokens lock").remove(person);
    }

    /// The Copilot token for a person's GitHub token: the cached one, or a
    /// new one from GitHub.
    pub async fn token(&self, person: &str, github_token: &str) -> Result<CopilotToken, String> {
        let key = sha256_hex(github_token);
        let now = self.now();
        if let Some(c) = self.tokens.lock().expect("the tokens lock").get(person)
            && c.key == key
            && now < c.renew_at
        {
            return Ok(c.token.clone());
        }
        let (token, expires_at_s) = self.exchange(github_token).await?;
        let renew_at = (expires_at_s * 1000).saturating_sub(TOKEN_MARGIN_MS);
        self.tokens.lock().expect("the tokens lock").insert(
            person.into(),
            Cached {
                key,
                token: token.clone(),
                renew_at,
            },
        );
        Ok(token)
    }

    /// Exchanges a GitHub token for a Copilot token and its expiry (s).
    async fn exchange(&self, github_token: &str) -> Result<(CopilotToken, u64), String> {
        let url = format!("{}/copilot_internal/v2/token", self.hosts.github_api());
        let resp = with_copilot_headers(self.http.get(&url))
            .header("Accept", "application/json")
            .bearer_auth(github_token)
            .send()
            .await
            .map_err(|e| format!("GitHub did not answer: {e}"))?;
        let status = resp.status();
        if status == reqwest::StatusCode::UNAUTHORIZED {
            return Err("the GitHub sign-in is no longer valid: sign in to GitHub Copilot again in Settings, My models".into());
        }
        if !status.is_success() {
            let text = resp.text().await.unwrap_or_default();
            return Err(format!(
                "GitHub gave no Copilot token ({status}): is Copilot on for this account? {text}"
            ));
        }
        let v: Value = resp.json().await.map_err(|e| e.to_string())?;
        let (Some(token), Some(expires_at)) = (v["token"].as_str(), v["expires_at"].as_u64())
        else {
            return Err("GitHub gave a Copilot token without its fields".into());
        };
        let api = self
            .hosts
            .api()
            .or_else(|| {
                v["endpoints"]["api"]
                    .as_str()
                    .filter(|u| u.starts_with("https://") || u.starts_with("http://"))
                    .map(|u| u.trim_end_matches('/').to_string())
            })
            .or_else(|| api_from_token(token))
            .unwrap_or_else(|| DEFAULT_API.into());
        Ok((
            CopilotToken {
                token: token.into(),
                api,
            },
            expires_at,
        ))
    }

    /// The models of the account that can call tools.
    pub async fn models(&self, t: &CopilotToken) -> Result<Vec<String>, String> {
        let resp = with_copilot_headers(self.http.get(format!("{}/models", t.api)))
            .header("Accept", "application/json")
            .header("X-GitHub-Api-Version", COPILOT_API_VERSION)
            .bearer_auth(&t.token)
            .send()
            .await
            .map_err(|e| e.to_string())?;
        if !resp.status().is_success() {
            return Err(format!("the model list answered {}", resp.status()));
        }
        let v: Value = resp.json().await.map_err(|e| e.to_string())?;
        Ok(parse_models(&v))
    }

    /// The GitHub login of a token.
    pub async fn login(&self, github_token: &str) -> Result<String, String> {
        let resp = self
            .http
            .get(format!("{}/user", self.hosts.github_api()))
            .header("Accept", "application/json")
            .header("User-Agent", COPILOT_HEADERS[0].1)
            .bearer_auth(github_token)
            .send()
            .await
            .map_err(|e| e.to_string())?;
        if !resp.status().is_success() {
            return Err(format!("GitHub /user answered {}", resp.status()));
        }
        let v: Value = resp.json().await.map_err(|e| e.to_string())?;
        v["login"]
            .as_str()
            .map(String::from)
            .ok_or_else(|| "GitHub /user has no login".into())
    }
}

/// Adds the Copilot client headers.
pub fn with_copilot_headers(mut rb: RequestBuilder) -> RequestBuilder {
    for (k, v) in COPILOT_HEADERS {
        rb = rb.header(k, v);
    }
    rb
}

/// The API base from the `proxy-ep` field of a Copilot token
/// (`proxy.x` becomes `api.x`).
fn api_from_token(token: &str) -> Option<String> {
    let ep = token.split(';').find_map(|p| p.strip_prefix("proxy-ep="))?;
    let host = ep.strip_prefix("proxy.").map(|h| format!("api.{h}"));
    Some(format!("https://{}", host.as_deref().unwrap_or(ep)))
}

/// The usable models of a Copilot model list: models that can call tools
/// and that the account's picker shows and its policy does not turn off;
/// if the picker shows none, the models that the policy turns on.
pub fn parse_models(v: &Value) -> Vec<String> {
    let items: Vec<&Value> = v["data"]
        .as_array()
        .map(|a| a.iter().collect())
        .unwrap_or_default();
    let usable: Vec<&Value> = items
        .into_iter()
        .filter(|m| m["id"].is_string())
        .filter(|m| m["capabilities"]["supports"]["tool_calls"] != Value::Bool(false))
        .collect();
    let id = |m: &&Value| m["id"].as_str().unwrap_or_default().to_string();
    let picker: Vec<String> = usable
        .iter()
        .filter(|m| m["model_picker_enabled"] == Value::Bool(true))
        .filter(|m| m["policy"]["state"] != "disabled")
        .map(id)
        .collect();
    let mut out = if picker.is_empty() {
        usable
            .iter()
            .filter(|m| m["policy"]["state"] == "enabled")
            .map(id)
            .collect()
    } else {
        picker
    };
    out.dedup();
    out
}

/// The front shape of a Copilot model: Claude models through the messages
/// API, the newer OpenAI-family models through the responses API, and the
/// rest through chat completions.
pub fn api_of(model: &str) -> &'static str {
    if model.starts_with("claude-") {
        "anthropic-messages"
    } else if ["gpt-5", "gpt-6", "grok-", "mai-"]
        .iter()
        .any(|p| model.starts_with(p))
    {
        "openai-responses"
    } else {
        "openai-completions"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_api_base_comes_from_the_proxy_endpoint_of_the_token() {
        assert_eq!(
            api_from_token("tid=1;exp=2;proxy-ep=proxy.business.githubcopilot.com;st=x").as_deref(),
            Some("https://api.business.githubcopilot.com")
        );
        assert_eq!(api_from_token("tid=1;exp=2"), None);
    }

    #[test]
    fn the_model_list_keeps_picker_models_that_call_tools() {
        let v = json!({"data": [
            {"id": "a", "model_picker_enabled": true, "policy": {"state": "enabled"}},
            {"id": "b", "model_picker_enabled": true, "policy": {"state": "disabled"}},
            {"id": "c", "model_picker_enabled": true, "capabilities": {"supports": {"tool_calls": false}}},
            {"id": "d", "model_picker_enabled": false, "policy": {"state": "enabled"}},
        ]});
        assert_eq!(parse_models(&v), vec!["a"]);
        let v = json!({"data": [
            {"id": "d", "model_picker_enabled": false, "policy": {"state": "enabled"}},
            {"id": "e", "model_picker_enabled": false, "policy": {"state": "unconfigured"}},
        ]});
        assert_eq!(parse_models(&v), vec!["d"]);
    }

    #[test]
    fn each_model_family_has_its_front_shape() {
        assert_eq!(api_of("claude-sonnet-4.6"), "anthropic-messages");
        assert_eq!(api_of("gpt-6-luna"), "openai-responses");
        assert_eq!(api_of("gemini-3.8-flash"), "openai-completions");
    }
}
