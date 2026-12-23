//! The GitHub device flow (RFC 8628): the calls that the sign-in to GitHub
//! Copilot ([`crate::copilot`]) and the sign-in to GitHub with the
//! deployment's app ([`crate::github_user`]) share.
//!
//! Ether asks GitHub for a device code, the person enters the user code on
//! GitHub, and Ether polls GitHub until they approve. It needs the client ID
//! of an app and no secret.

use std::sync::Mutex;
use std::time::Duration;

use reqwest::RequestBuilder;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::ToSchema;

const DEVICE_GRANT: &str = "urn:ietf:params:oauth:grant-type:device_code";
/// RFC 8628: the poll interval when GitHub names none, and the step that
/// `slow_down` adds when it names no new interval.
const DEFAULT_INTERVAL_S: u64 = 5;
const SLOW_DOWN_STEP_S: u64 = 5;
/// How long one call to GitHub may take.
pub const CALL_LIMIT: Duration = Duration::from_secs(15);

/// The state of a device sign-in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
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

/// What GitHub gave for a new sign-in.
pub struct DeviceCode {
    /// Stays on the node.
    pub device_code: String,
    pub user_code: String,
    pub verification_uri: String,
    /// Seconds that the code lives.
    pub expires_in: u64,
    /// Seconds between two polls.
    pub interval: u64,
}

pub enum Poll {
    /// The person approved: GitHub's answer with the tokens.
    Done(Value),
    Pending,
    /// Poll again after this many seconds.
    SlowDown(u64),
}

/// A client of the device flow at one GitHub.
pub struct DeviceFlow {
    /// The GitHub web base, for example `https://github.com`.
    github: String,
    user_agent: &'static str,
    http: reqwest::Client,
    poll_unit: Mutex<Duration>,
}

impl DeviceFlow {
    pub fn new(github: String, user_agent: &'static str) -> Self {
        DeviceFlow {
            github,
            user_agent,
            http: reqwest::Client::builder()
                .timeout(CALL_LIMIT)
                .build()
                .expect("the HTTP client builds"),
            poll_unit: Mutex::new(Duration::from_secs(1)),
        }
    }

    /// Sets the length of one second of the poll interval. Tests set zero,
    /// so the poll loop does not wait.
    pub fn set_poll_unit(&self, d: Duration) {
        *self.poll_unit.lock().expect("the poll lock") = d;
    }

    /// The wait before a poll.
    pub fn wait_for(&self, interval_s: u64) -> Duration {
        *self.poll_unit.lock().expect("the poll lock") * interval_s.max(1) as u32
    }

    fn form(&self, path: &str, form: &[(&str, &str)]) -> RequestBuilder {
        self.http
            .post(format!("{}{path}", self.github))
            .header("Accept", "application/json")
            .header("User-Agent", self.user_agent)
            .header("Content-Type", "application/x-www-form-urlencoded")
            .body(form_body(form))
    }

    /// Asks GitHub for a device code. An app that has its own permissions
    /// (a GitHub App) takes no `scope`.
    pub async fn start(&self, client_id: &str, scope: Option<&str>) -> Result<DeviceCode, String> {
        let mut form = vec![("client_id", client_id)];
        form.extend(scope.map(|s| ("scope", s)));
        let resp = self
            .form("/login/device/code", &form)
            .send()
            .await
            .map_err(|e| format!("GitHub did not answer: {e}"))?;
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        let v: Value = serde_json::from_str(&text).unwrap_or_default();
        if v["error"] == "device_flow_disabled" {
            return Err("the GitHub App does not let people sign in with a code: its owner turns on \"Enable Device Flow\" in the settings of the app on GitHub".into());
        }
        if !status.is_success() || v["error"].is_string() {
            return Err(format!(
                "GitHub refused the device sign-in ({status}): {text}"
            ));
        }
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
        Ok(DeviceCode {
            device_code: device_code.into(),
            user_code: user_code.into(),
            verification_uri: uri.into(),
            expires_in,
            interval: v["interval"].as_u64().unwrap_or(DEFAULT_INTERVAL_S),
        })
    }

    /// Asks GitHub once whether the person approved. `interval` is the one
    /// in use, in seconds.
    pub async fn poll(
        &self,
        client_id: &str,
        device_code: &str,
        interval: u64,
    ) -> Result<Poll, String> {
        let v = self
            .token(&[
                ("client_id", client_id),
                ("device_code", device_code),
                ("grant_type", DEVICE_GRANT),
            ])
            .await?;
        if v["access_token"].is_string() {
            return Ok(Poll::Done(v));
        }
        match v["error"].as_str() {
            Some("authorization_pending") => Ok(Poll::Pending),
            Some("slow_down") => Ok(Poll::SlowDown(
                v["interval"]
                    .as_u64()
                    .filter(|i| *i > 0)
                    .unwrap_or(interval + SLOW_DOWN_STEP_S),
            )),
            Some("expired_token") => Err("the code expired: start again".into()),
            Some("access_denied") => Err("the sign-in was denied on GitHub".into()),
            Some(e) => Err(match v["error_description"].as_str() {
                Some(d) => format!("the sign-in failed: {e}: {d}"),
                None => format!("the sign-in failed: {e}"),
            }),
            None => Err("GitHub gave an answer without a token or an error".into()),
        }
    }

    /// One call to GitHub's token endpoint. GitHub tells a refusal in the
    /// `error` field of a 200 answer.
    pub async fn token(&self, form: &[(&str, &str)]) -> Result<Value, String> {
        let resp = self
            .form("/login/oauth/access_token", form)
            .send()
            .await
            .map_err(|e| format!("GitHub did not answer: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!("GitHub answered {}", resp.status()));
        }
        resp.json().await.map_err(|e| e.to_string())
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
