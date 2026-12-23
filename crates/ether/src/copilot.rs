//! GitHub Copilot as a personal login.
//!
//! A person signs in from the web with the GitHub device flow (RFC 8628):
//! Ether asks GitHub for a device code, shows the user code and the
//! verification URL, and polls GitHub in a background task until the person
//! approves. The long-lived GitHub token is then the person's secret in the
//! deployment store (the secret of their `github_copilot` backend), so any
//! node can serve their runs. For each model call the gateway exchanges it
//! for a short-lived Copilot token, cached per person until shortly before
//! it expires.
//!
//! A personal login serves that person's own runs only: never an agent,
//! never another person.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use reqwest::RequestBuilder;
use serde::Serialize;
use serde_json::Value;
use tokio::sync::watch;
use utoipa::ToSchema;

use crate::app::{App, new_id, now_ms, sha256_hex};
use crate::config::CopilotHosts;
use crate::model::DEPLOYMENT;
use crate::types::{Backend, BackendKind};

/// The OAuth client ID of the device sign-in.
const CLIENT_ID: &str = "Iv1.b507a08c87ecfe98";
/// The scope of the GitHub token.
const SCOPE: &str = "read:user";
const DEVICE_GRANT: &str = "urn:ietf:params:oauth:grant-type:device_code";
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
/// RFC 8628: the poll interval when GitHub names none, and the step that
/// `slow_down` adds when it names no new interval.
const DEFAULT_INTERVAL_S: u64 = 5;
const SLOW_DOWN_STEP_S: u64 = 5;
/// The models offered when the Copilot model list cannot be read.
const FALLBACK_MODELS: [&str; 3] = ["claude-sonnet-4.6", "claude-haiku-4.5", "gemini-3.8-flash"];

/// The state of a device sign-in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum SignInState {
    /// Waiting for the person to enter the code on GitHub.
    Pending,
    SignedIn,
    Failed,
    /// The code expired before the person entered it.
    Expired,
    Cancelled,
}

/// A device sign-in to GitHub Copilot. The device code stays on the node.
#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct CopilotSignIn {
    pub state: SignInState,
    /// The code that the person enters on GitHub.
    pub user_code: String,
    /// Where the person enters the code.
    pub verification_uri: String,
    /// Seconds that the code lives, from the start.
    pub expires_in: u64,
    /// When the code expires (ms since 1970).
    pub expires_at: u64,
    /// Seconds between two polls of GitHub now. It grows when GitHub asks
    /// to slow down.
    pub interval: u64,
    /// The GitHub login, once signed in.
    pub login: Option<String>,
    /// The person's `github_copilot` backend, once signed in.
    pub backend: Option<String>,
    pub error: Option<String>,
}

/// A Copilot token and the API base it is for.
#[derive(Clone, Debug)]
pub struct CopilotToken {
    pub token: String,
    pub api: String,
}

struct Flow {
    tx: Arc<watch::Sender<CopilotSignIn>>,
    task: Option<tokio::task::AbortHandle>,
}

#[derive(Clone)]
struct Cached {
    /// The SHA-256 of the GitHub token that it came from.
    key: String,
    token: CopilotToken,
    renew_at: u64,
}

type Clock = Arc<dyn Fn() -> u64 + Send + Sync>;

/// The Copilot logins of a node: sign-ins in progress and cached Copilot
/// tokens. Both are in memory only.
pub struct Copilot {
    hosts: CopilotHosts,
    http: reqwest::Client,
    clock: Mutex<Clock>,
    poll_unit: Mutex<Duration>,
    flows: Mutex<HashMap<String, Flow>>,
    tokens: Mutex<HashMap<String, Cached>>,
}

impl Copilot {
    pub fn new(hosts: CopilotHosts) -> Self {
        Copilot {
            hosts,
            http: reqwest::Client::new(),
            clock: Mutex::new(Arc::new(now_ms)),
            poll_unit: Mutex::new(Duration::from_secs(1)),
            flows: Mutex::default(),
            tokens: Mutex::default(),
        }
    }

    /// Sets the clock (ms since 1970) of token expiry and code expiry. For
    /// tests.
    pub fn set_clock(&self, f: impl Fn() -> u64 + Send + Sync + 'static) {
        *self.clock.lock().expect("the clock lock") = Arc::new(f);
    }

    /// Sets the length of one second of the poll interval. Tests set zero,
    /// so the poll loop does not wait.
    pub fn set_poll_unit(&self, d: Duration) {
        *self.poll_unit.lock().expect("the poll lock") = d;
    }

    fn now(&self) -> u64 {
        let f = self.clock.lock().expect("the clock lock").clone();
        f()
    }

    fn wait_for(&self, interval_s: u64) -> Duration {
        *self.poll_unit.lock().expect("the poll lock") * interval_s.max(1) as u32
    }

    /// The person's sign-in, if one started on this node.
    pub fn status(&self, person: &str) -> Option<CopilotSignIn> {
        self.flows
            .lock()
            .expect("the flows lock")
            .get(person)
            .map(|f| f.tx.borrow().clone())
    }

    /// Follows the person's sign-in.
    pub fn watch(&self, person: &str) -> Option<watch::Receiver<CopilotSignIn>> {
        self.flows
            .lock()
            .expect("the flows lock")
            .get(person)
            .map(|f| f.tx.subscribe())
    }

    /// Stops the person's sign-in. True if one was pending.
    pub fn cancel(&self, person: &str) -> bool {
        let Some(f) = self.flows.lock().expect("the flows lock").remove(person) else {
            return false;
        };
        if let Some(t) = f.task {
            t.abort();
        }
        let mut was = false;
        f.tx.send_modify(|s| {
            if s.state == SignInState::Pending {
                s.state = SignInState::Cancelled;
                was = true;
            }
        });
        was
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
            return Err("the GitHub sign-in is no longer valid: sign in to GitHub Copilot again in Settings, Models".into());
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
    async fn models(&self, t: &CopilotToken) -> Result<Vec<String>, String> {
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
    async fn login(&self, github_token: &str) -> Result<String, String> {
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

    fn form(&self, url: String, form: &[(&str, &str)]) -> RequestBuilder {
        self.http
            .post(url)
            .header("Accept", "application/json")
            .header("User-Agent", COPILOT_HEADERS[0].1)
            .header("Content-Type", "application/x-www-form-urlencoded")
            .body(form_body(form))
    }
}

/// An `application/x-www-form-urlencoded` body.
fn form_body(fields: &[(&str, &str)]) -> String {
    let enc = |s: &str| {
        s.bytes()
            .map(|b| match b {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                    (b as char).to_string()
                }
                _ => format!("%{b:02X}"),
            })
            .collect::<String>()
    };
    fields
        .iter()
        .map(|(k, v)| format!("{}={}", enc(k), enc(v)))
        .collect::<Vec<_>>()
        .join("&")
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

/// Starts a device sign-in for a person. An earlier one of the same person
/// stops. GitHub is polled in the background; follow it with
/// [`Copilot::status`].
pub async fn start_sign_in(app: &Arc<App>, person: &str) -> Result<CopilotSignIn, String> {
    let c = &app.copilot;
    c.cancel(person);
    let resp = c
        .form(
            format!("{}/login/device/code", c.hosts.github()),
            &[("client_id", CLIENT_ID), ("scope", SCOPE)],
        )
        .send()
        .await
        .map_err(|e| format!("GitHub did not answer: {e}"))?;
    if !resp.status().is_success() {
        let s = resp.status();
        let text = resp.text().await.unwrap_or_default();
        return Err(format!("GitHub refused the device sign-in ({s}): {text}"));
    }
    let v: Value = resp.json().await.map_err(|e| e.to_string())?;
    let (Some(device_code), Some(user_code), Some(uri), Some(expires_in)) = (
        v["device_code"].as_str(),
        v["user_code"].as_str(),
        v["verification_uri"].as_str(),
        v["expires_in"].as_u64(),
    ) else {
        return Err("GitHub gave a device code without its fields".into());
    };
    if !(uri.starts_with("https://") || uri.starts_with("http://")) {
        return Err("GitHub gave a verification URL that is not a web address".into());
    }
    let interval = v["interval"].as_u64().unwrap_or(DEFAULT_INTERVAL_S);
    let state = CopilotSignIn {
        state: SignInState::Pending,
        user_code: user_code.into(),
        verification_uri: uri.into(),
        expires_in,
        expires_at: c.now() + expires_in * 1000,
        interval,
        login: None,
        backend: None,
        error: None,
    };
    let tx = Arc::new(watch::channel(state.clone()).0);
    let task = tokio::spawn(poll(
        app.clone(),
        person.to_string(),
        device_code.to_string(),
        tx.clone(),
    ));
    c.flows.lock().expect("the flows lock").insert(
        person.into(),
        Flow {
            tx,
            task: Some(task.abort_handle()),
        },
    );
    Ok(state)
}

enum Poll {
    Done(String),
    Pending,
    SlowDown(Option<u64>),
}

async fn poll_once(c: &Copilot, device_code: &str) -> Result<Poll, String> {
    let resp = c
        .form(
            format!("{}/login/oauth/access_token", c.hosts.github()),
            &[
                ("client_id", CLIENT_ID),
                ("device_code", device_code),
                ("grant_type", DEVICE_GRANT),
            ],
        )
        .send()
        .await
        .map_err(|e| format!("GitHub did not answer: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("GitHub answered {}", resp.status()));
    }
    let v: Value = resp.json().await.map_err(|e| e.to_string())?;
    if let Some(t) = v["access_token"].as_str() {
        return Ok(Poll::Done(t.into()));
    }
    match v["error"].as_str() {
        Some("authorization_pending") => Ok(Poll::Pending),
        Some("slow_down") => Ok(Poll::SlowDown(v["interval"].as_u64())),
        Some("expired_token") => Err("the code expired: start again".into()),
        Some("access_denied") => Err("the sign-in was denied on GitHub".into()),
        Some(e) => Err(match v["error_description"].as_str() {
            Some(d) => format!("the sign-in failed: {e}: {d}"),
            None => format!("the sign-in failed: {e}"),
        }),
        None => Err("GitHub gave an answer without a token or an error".into()),
    }
}

/// The poll loop of one sign-in, then the store of the login.
async fn poll(
    app: Arc<App>,
    person: String,
    device_code: String,
    tx: Arc<watch::Sender<CopilotSignIn>>,
) {
    let c = &app.copilot;
    let fail = |state: SignInState, e: String| {
        tx.send_modify(|s| {
            s.state = state;
            s.error = Some(e);
        })
    };
    let (mut interval, deadline) = {
        let s = tx.borrow();
        (s.interval, s.expires_at)
    };
    let github_token = loop {
        // RFC 8628: wait one interval before each poll, the first too.
        tokio::time::sleep(c.wait_for(interval)).await;
        if c.now() >= deadline {
            return fail(
                SignInState::Expired,
                "the code expired before it was entered: start again".into(),
            );
        }
        match poll_once(c, &device_code).await {
            Ok(Poll::Done(t)) => break t,
            Ok(Poll::Pending) => {}
            Ok(Poll::SlowDown(next)) => {
                interval = next
                    .filter(|i| *i > 0)
                    .unwrap_or(interval + SLOW_DOWN_STEP_S);
                tx.send_modify(|s| s.interval = interval);
            }
            Err(e) => return fail(SignInState::Failed, e),
        }
    };
    match store(&app, &person, &github_token).await {
        Ok((backend, login)) => tx.send_modify(|s| {
            s.state = SignInState::SignedIn;
            s.login = Some(login);
            s.backend = Some(backend);
        }),
        Err(e) => fail(SignInState::Failed, e),
    }
}

/// Checks the GitHub token against Copilot, reads the login and the models,
/// and keeps the token as the secret of the person's `github_copilot`
/// backend (one per person). Returns the backend ID and the login.
async fn store(app: &App, person: &str, github_token: &str) -> Result<(String, String), String> {
    let c = &app.copilot;
    c.forget(person);
    let t = c.token(person, github_token).await?;
    let login = c.login(github_token).await?;
    let mut models = c.models(&t).await.unwrap_or_default();
    if models.is_empty() {
        models = FALLBACK_MODELS.iter().map(|m| m.to_string()).collect();
    }
    let mine = app
        .spaces
        .list::<Backend>(DEPLOYMENT, None)
        .await
        .map_err(|e| e.to_string())?
        .into_iter()
        .find(|b| b.kind == BackendKind::GithubCopilot && b.person.as_deref() == Some(person));
    let default_model = mine
        .as_ref()
        .map(|b| b.default_model.clone())
        .filter(|m| models.contains(m))
        .or_else(|| models.iter().find(|m| m.contains("sonnet")).cloned())
        .unwrap_or_else(|| models[0].clone());
    let b = Backend {
        version: 0,
        id: mine
            .as_ref()
            .map(|b| b.id.clone())
            .unwrap_or_else(|| new_id("be")),
        name: "GitHub Copilot".into(),
        kind: BackendKind::GithubCopilot,
        base_url: None,
        azure: None,
        catalog: Default::default(),
        models,
        default_model,
        provider: None,
        person: Some(person.into()),
        account: Some(login.clone()),
        has_secret: true,
        created: mine.as_ref().map(|b| b.created).unwrap_or_else(now_ms),
    };
    app.set_secret(&b.id, github_token)
        .await
        .map_err(|e| e.to_string())?;
    app.spaces
        .put(DEPLOYMENT, &b)
        .await
        .map_err(|e| e.to_string())?;
    Ok((b.id, login))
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
