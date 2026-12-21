use std::sync::Arc;
use std::time::Duration;

use ether_bucket::CachedToken;
use reqwest::Method;

use crate::error::AcaError;
use crate::group::{GroupId, sandbox_segment};
use crate::model::{
    Command, CreateDiskImage, CreateSandbox, DiskImage, DiskImagePage, EgressAnswer, EgressPolicy,
    ExecResult, LifecyclePolicy, PolicyWarning, Sandbox, SandboxPage, SandboxState, ShellCommand,
    WriteAnswer,
};
use crate::{API_VERSION, AcaError as E};

/// How reads are retried. Only `GET` is ever sent twice: creates, execs,
/// file writes, stops, resumes and deletes are sent once, because the API
/// documents no idempotency for them.
#[derive(Clone, Debug)]
pub struct RetryPolicy {
    /// Tries in all, the first one included.
    pub attempts: u32,
    /// The wait before the second try; it doubles after each try.
    pub base: Duration,
    /// The longest wait, also for a `Retry-After` of the service. Zero: no
    /// wait at all (tests).
    pub max_wait: Duration,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        RetryPolicy {
            attempts: 4,
            base: Duration::from_millis(500),
            max_wait: Duration::from_secs(30),
        }
    }
}

/// A client for one sandbox group's data plane.
#[derive(Clone)]
pub struct AcaClient {
    http: reqwest::Client,
    endpoint: String,
    prefix: String,
    api_version: String,
    token: Arc<CachedToken>,
    retry: RetryPolicy,
    request_timeout: Duration,
    exec_timeout: Duration,
}

impl std::fmt::Debug for AcaClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AcaClient")
            .field("endpoint", &self.endpoint)
            .field("group", &self.prefix)
            .field("api_version", &self.api_version)
            .finish_non_exhaustive()
    }
}

enum Body {
    None,
    Json(Vec<u8>),
    Octets(Vec<u8>),
}

impl AcaClient {
    /// A client for `group` at `endpoint` (see [`crate::regional_endpoint`]).
    /// The endpoint must be `https`, except a loopback address for tests.
    pub fn new(endpoint: &str, group: &GroupId, token: CachedToken) -> Result<Self, AcaError> {
        let endpoint = endpoint.trim().trim_end_matches('/').to_string();
        let loopback = ["http://127.0.0.1:", "http://localhost:", "http://[::1]:"]
            .iter()
            .any(|p| endpoint.starts_with(p));
        if !endpoint.starts_with("https://") && !loopback {
            return Err(E::Invalid(
                "the data-plane endpoint must be an https URL".into(),
            ));
        }
        if endpoint[endpoint.find("://").unwrap_or(0) + 3..].contains(['/', '?', '#', '@']) {
            return Err(E::Invalid(
                "the data-plane endpoint is a scheme and a host, with no path".into(),
            ));
        }
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|e| E::Invalid(format!("http client: {e}")))?;
        Ok(AcaClient {
            http,
            endpoint,
            prefix: group.data_path(),
            api_version: API_VERSION.into(),
            token: Arc::new(token),
            retry: RetryPolicy::default(),
            request_timeout: Duration::from_secs(60),
            exec_timeout: crate::EXEC_LIMIT + Duration::from_secs(60),
        })
    }

    /// Another data-plane API version.
    pub fn with_api_version(mut self, v: impl Into<String>) -> Self {
        self.api_version = v.into();
        self
    }

    pub fn with_retry(mut self, retry: RetryPolicy) -> Self {
        self.retry = retry;
        self
    }

    /// The longest wait for an answer to any call but exec (default 60 s).
    pub fn with_request_timeout(mut self, t: Duration) -> Self {
        self.request_timeout = t;
        self
    }

    /// The longest wait for the answer to an exec (default: the service's
    /// [`EXEC_LIMIT`](crate::EXEC_LIMIT) of 600 s plus a minute).
    pub fn with_exec_timeout(mut self, t: Duration) -> Self {
        self.exec_timeout = t;
        self
    }

    pub fn api_version(&self) -> &str {
        &self.api_version
    }

    // ------------------------------------------------------------ sandboxes

    /// Creates a sandbox. Sent once: the service names the sandbox, so a
    /// second try could make a second one. The answer may come before the
    /// sandbox runs (from a public image it was already `Running` on the
    /// service); see [`AcaClient::wait_for_state`]. After an error with no
    /// clear answer, look for the sandbox by its labels.
    ///
    /// A sandbox from a disk image needs `resources` (the service answers
    /// 400 without it); such a request is refused here before any call.
    /// [`CreateSandbox::new`] fills them in.
    pub async fn create(&self, req: &CreateSandbox) -> Result<Sandbox, AcaError> {
        let what = "create a sandbox";
        let from_snapshot = req
            .sources_ref
            .as_ref()
            .is_some_and(|s| s.snapshot.is_some());
        if !from_snapshot && req.resources.is_none() {
            return Err(E::Invalid(
                "a sandbox from a disk image needs resources (cpu and memory); see CreateSandbox::new"
                    .into(),
            ));
        }
        let body = self
            .send(what, Method::POST, "/sandboxes", &[], json(req)?, false)
            .await?;
        decode(what, &body)
    }

    /// The sandbox, or [`AcaError::NotFound`].
    pub async fn get(&self, id: &str) -> Result<Sandbox, AcaError> {
        let what = "get a sandbox";
        let path = format!("/sandboxes/{}", sandbox_segment(id)?);
        let body = self
            .send(what, Method::GET, &path, &[], Body::None, true)
            .await?;
        decode(what, &body)
    }

    /// The sandboxes that have every one of `labels` (all of them for none),
    /// over all pages.
    pub async fn list(&self, labels: &[(&str, &str)]) -> Result<Vec<Sandbox>, AcaError> {
        let what = "list sandboxes";
        let mut q = Vec::new();
        if !labels.is_empty() {
            for (k, v) in labels {
                let ok = |s: &str| !s.is_empty() && !s.contains([',', '=']);
                if !ok(k) || !ok(v) {
                    return Err(E::Invalid(
                        "a label key or value for a list is not empty and has no ',' or '='".into(),
                    ));
                }
            }
            let sel = labels
                .iter()
                .map(|(k, v)| format!("{k}={v}"))
                .collect::<Vec<_>>()
                .join(",");
            q.push(("labels", sel));
        }
        let mut out = Vec::new();
        let mut url = self.url("/sandboxes", &q);
        // A cap, so a service that always answers with a next page cannot
        // keep the caller forever.
        for _ in 0..1000 {
            let body = self
                .send_url(what, Method::GET, &url, Body::None, true)
                .await?;
            // `2026-02-01-preview` answers with a bare array, no pages.
            let page = match decode::<SandboxPage>(what, &body) {
                Ok(p) => p,
                Err(e) => match serde_json::from_slice::<Vec<Sandbox>>(&body) {
                    Ok(value) => SandboxPage {
                        value,
                        next_link: None,
                    },
                    Err(_) => return Err(e),
                },
            };
            out.extend(page.value);
            match page.next_link.filter(|l| !l.is_empty()) {
                None => return Ok(out),
                Some(next) => url = self.next_url(what, &next)?,
            }
        }
        Err(E::Decode {
            what: what.into(),
            reason: "more than 1000 pages".into(),
        })
    }

    /// Deletes a sandbox. The service answers 204 for a sandbox that is
    /// already gone, so a delete is safe to send again and is retried like
    /// a read. A GET can still show the sandbox for a moment after the
    /// answer (see [`AcaClient::wait_deleted`]). A 404, should the service
    /// send one, is [`AcaError::NotFound`] ([`AcaError::is_not_found`]).
    pub async fn delete(&self, id: &str) -> Result<(), AcaError> {
        let path = format!("/sandboxes/{}", sandbox_segment(id)?);
        self.send(
            "delete a sandbox",
            Method::DELETE,
            &path,
            &[],
            Body::None,
            true,
        )
        .await
        .map(drop)
    }

    /// Suspends a sandbox. Sent once. On the service the state is already
    /// `Stopped` (reason `UserStopped`) when the answer comes; a sandbox that
    /// is not running gives a 409 with [`AcaError::is_not_running`].
    /// It is stopped when its state is
    /// `Stopped` or `Idle`.
    pub async fn stop(&self, id: &str) -> Result<(), AcaError> {
        let path = format!("/sandboxes/{}/stop", sandbox_segment(id)?);
        self.send(
            "stop a sandbox",
            Method::POST,
            &path,
            &[],
            Body::None,
            false,
        )
        .await
        .map(drop)
    }

    /// Resumes a suspended sandbox. Sent once. On the service the state is
    /// `Running` when the answer comes; a sandbox that is not stopped gives
    /// a 409 with the code `InvalidSandboxState`. Read its state with
    /// [`AcaClient::get`] before trying again.
    pub async fn resume(&self, id: &str) -> Result<(), AcaError> {
        let path = format!("/sandboxes/{}/resume", sandbox_segment(id)?);
        self.send(
            "resume a sandbox",
            Method::POST,
            &path,
            &[],
            Body::None,
            false,
        )
        .await
        .map(drop)
    }

    /// Replaces the sandbox's egress policy; the answer's warnings, if any.
    pub async fn set_egress_policy(
        &self,
        id: &str,
        policy: &EgressPolicy,
    ) -> Result<Vec<PolicyWarning>, AcaError> {
        let what = "set the egress policy";
        let path = format!("/sandboxes/{}/egresspolicy", sandbox_segment(id)?);
        let body = self
            .send(what, Method::POST, &path, &[], json(policy)?, false)
            .await?;
        if body.is_empty() {
            return Ok(Vec::new());
        }
        decode::<EgressAnswer>(what, &body).map(|a| a.validation_warnings)
    }

    /// Replaces the sandbox's suspend and delete policy.
    pub async fn set_lifecycle(&self, id: &str, policy: &LifecyclePolicy) -> Result<(), AcaError> {
        let path = format!("/sandboxes/{}/lifecycle", sandbox_segment(id)?);
        self.send(
            "set the lifecycle",
            Method::POST,
            &path,
            &[],
            json(policy)?,
            false,
        )
        .await
        .map(drop)
    }

    /// Reads the sandbox until its state is one of `states`, a terminal
    /// state (an error), or `timeout` has passed (an error), with `every`
    /// between reads.
    pub async fn wait_for_state(
        &self,
        id: &str,
        states: &[SandboxState],
        timeout: Duration,
        every: Duration,
    ) -> Result<Sandbox, AcaError> {
        let end = tokio::time::Instant::now() + timeout;
        loop {
            let s = self.get(id).await?;
            if states.contains(&s.state) {
                return Ok(s);
            }
            if s.state.is_terminal() {
                return Err(E::Failed {
                    what: "wait for a sandbox".into(),
                    reason: format!("the sandbox is {:?}", s.state),
                });
            }
            if tokio::time::Instant::now() + every >= end {
                return Err(E::Failed {
                    what: "wait for a sandbox".into(),
                    reason: format!("still {:?} after {} s", s.state, timeout.as_secs()),
                });
            }
            tokio::time::sleep(every).await;
        }
    }

    /// Reads the sandbox until it is gone (404), or `timeout` has passed.
    pub async fn wait_deleted(
        &self,
        id: &str,
        timeout: Duration,
        every: Duration,
    ) -> Result<(), AcaError> {
        let end = tokio::time::Instant::now() + timeout;
        loop {
            match self.get(id).await {
                Err(e) if e.is_not_found() => return Ok(()),
                Err(e) => return Err(e),
                Ok(s) => {
                    if tokio::time::Instant::now() + every >= end {
                        return Err(E::Failed {
                            what: "wait for a delete".into(),
                            reason: format!("still {:?} after {} s", s.state, timeout.as_secs()),
                        });
                    }
                }
            }
            tokio::time::sleep(every).await;
        }
    }

    // ------------------------------------------------------------ exec

    /// Runs a command line in the sandbox's shell and waits for it to end.
    /// Sent once. A nonzero exit code is a result, not an error.
    pub async fn exec_shell(&self, id: &str, cmd: &ShellCommand) -> Result<ExecResult, AcaError> {
        let what = "run a shell command";
        let path = format!("/sandboxes/{}/executeShellCommand", sandbox_segment(id)?);
        let body = self
            .send(what, Method::POST, &path, &[], json(cmd)?, false)
            .await?;
        decode(what, &body)
    }

    /// Runs a program with arguments (no shell) and waits for it to end.
    pub async fn exec(&self, id: &str, cmd: &Command) -> Result<ExecResult, AcaError> {
        let what = "run a command";
        let path = format!("/sandboxes/{}/executeCommand", sandbox_segment(id)?);
        let body = self
            .send(what, Method::POST, &path, &[], json(cmd)?, false)
            .await?;
        decode(what, &body)
    }

    /// Keeps a sandbox from suspending: an exec resets the idle timer, while
    /// outbound traffic from the sandbox does not (both seen on the service).
    /// Runs `true`. On a stopped sandbox it fails with
    /// [`AcaError::is_not_running`]: an exec does not wake a sandbox.
    pub async fn keepalive(&self, id: &str) -> Result<(), AcaError> {
        let r = self.exec_shell(id, &ShellCommand::new("true")).await?;
        if r.exit_code != 0 {
            return Err(E::Failed {
                what: "keepalive".into(),
                reason: format!("exit code {}", r.exit_code),
            });
        }
        Ok(())
    }

    // ------------------------------------------------------------ files

    /// Writes a file (missing folders are made). `mode` is the Unix mode,
    /// such as `0o644`. Returns the bytes written.
    pub async fn write_file(
        &self,
        id: &str,
        path: &str,
        data: Vec<u8>,
        mode: Option<u32>,
    ) -> Result<u64, AcaError> {
        let what = "write a file";
        file_path(path)?;
        let mut q = vec![("path", path.to_string()), ("createDirs", "true".into())];
        if let Some(m) = mode {
            q.push(("mode", m.to_string()));
        }
        let len = data.len() as u64;
        let p = format!("/sandboxes/{}/files", sandbox_segment(id)?);
        let body = self
            .send(what, Method::POST, &p, &q, Body::Octets(data), false)
            .await?;
        let a: WriteAnswer = decode(what, &body)?;
        if !a.success {
            return Err(E::Failed {
                what: what.into(),
                reason: a
                    .error
                    .unwrap_or_else(|| "the service said it failed".into()),
            });
        }
        Ok(a.bytes_written.unwrap_or(len))
    }

    /// Reads a file.
    pub async fn read_file(&self, id: &str, path: &str) -> Result<Vec<u8>, AcaError> {
        file_path(path)?;
        let p = format!("/sandboxes/{}/files", sandbox_segment(id)?);
        self.send(
            "read a file",
            Method::GET,
            &p,
            &[("path", path.into())],
            Body::None,
            true,
        )
        .await
    }

    // ------------------------------------------------------------ disk images

    /// Starts building a disk image of the group from an OCI image. Sent
    /// once; read it with [`AcaClient::get_disk_image`] until its state is
    /// `Ready`.
    pub async fn create_disk_image(&self, req: &CreateDiskImage) -> Result<DiskImage, AcaError> {
        let what = "create a disk image";
        let body = self
            .send(what, Method::POST, "/diskimages", &[], json(req)?, false)
            .await?;
        decode(what, &body)
    }

    pub async fn get_disk_image(&self, id: &str) -> Result<DiskImage, AcaError> {
        let what = "get a disk image";
        let path = format!("/diskimages/{}", sandbox_segment(id)?);
        let body = self
            .send(what, Method::GET, &path, &[], Body::None, true)
            .await?;
        decode(what, &body)
    }

    /// The disk images of the group, over all pages.
    pub async fn list_disk_images(&self) -> Result<Vec<DiskImage>, AcaError> {
        let what = "list disk images";
        let mut out = Vec::new();
        let mut url = self.url("/diskimages", &[]);
        for _ in 0..1000 {
            let body = self
                .send_url(what, Method::GET, &url, Body::None, true)
                .await?;
            let page: DiskImagePage = decode(what, &body)?;
            out.extend(page.value);
            match page.next_link.filter(|l| !l.is_empty()) {
                None => return Ok(out),
                Some(next) => url = self.next_url(what, &next)?,
            }
        }
        Err(E::Decode {
            what: what.into(),
            reason: "more than 1000 pages".into(),
        })
    }

    // ------------------------------------------------------------ transport

    fn url(&self, path: &str, query: &[(&str, String)]) -> String {
        let mut url = format!(
            "{}{}{}?api-version={}",
            self.endpoint,
            self.prefix,
            path,
            enc(&self.api_version)
        );
        for (k, v) in query {
            url.push('&');
            url.push_str(k);
            url.push('=');
            url.push_str(&enc(v));
        }
        url
    }

    /// A `nextLink` is followed only on the same host and group.
    fn next_url(&self, what: &str, next: &str) -> Result<String, AcaError> {
        let base = format!("{}{}/", self.endpoint, self.prefix);
        if !next.starts_with(&base) {
            return Err(E::Decode {
                what: what.into(),
                reason: "the next page is on another host or group".into(),
            });
        }
        let mut url = next.to_string();
        if !url.contains("api-version=") {
            url.push(if url.contains('?') { '&' } else { '?' });
            url.push_str("api-version=");
            url.push_str(&enc(&self.api_version));
        }
        Ok(url)
    }

    async fn send(
        &self,
        what: &str,
        method: Method,
        path: &str,
        query: &[(&str, String)],
        body: Body,
        safe: bool,
    ) -> Result<Vec<u8>, AcaError> {
        let url = self.url(path, query);
        self.send_url(what, method, &url, body, safe).await
    }

    /// One call; calls that are `safe` to send twice (the `GET`s, and a
    /// delete) are tried again on a transient error.
    async fn send_url(
        &self,
        what: &str,
        method: Method,
        url: &str,
        body: Body,
        safe: bool,
    ) -> Result<Vec<u8>, AcaError> {
        let attempts = if safe { self.retry.attempts.max(1) } else { 1 };
        let mut wait = self.retry.base;
        let mut n = 0;
        loop {
            n += 1;
            match self.once(what, method.clone(), url, &body).await {
                Ok(b) => return Ok(b),
                Err(e) if n < attempts && e.is_transient() => {
                    let w = e.retry_after().unwrap_or(wait).min(self.retry.max_wait);
                    if !w.is_zero() {
                        tokio::time::sleep(w).await;
                    }
                    wait = wait.saturating_mul(2);
                }
                Err(e) => return Err(e),
            }
        }
    }

    async fn once(
        &self,
        what: &str,
        method: Method,
        url: &str,
        body: &Body,
    ) -> Result<Vec<u8>, AcaError> {
        let token = self.token.get().await.map_err(E::Token)?;
        let exec = url.contains("/executeShellCommand?") || url.contains("/executeCommand?");
        let timeout = if exec {
            self.exec_timeout
        } else {
            self.request_timeout
        };
        let mut req = self
            .http
            .request(method, url)
            .bearer_auth(token)
            .header("accept", "application/json")
            .timeout(timeout);
        req = match body {
            Body::None => req,
            Body::Json(b) => req
                .header("content-type", "application/json")
                .body(b.clone()),
            Body::Octets(b) => req
                .header("content-type", "application/octet-stream")
                .body(b.clone()),
        };
        let r = req.send().await.map_err(|e| E::Transport {
            what: what.into(),
            reason: transport_reason(e),
        })?;
        let status = r.status().as_u16();
        let retry_after = r
            .headers()
            .get("retry-after")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.trim().parse::<u64>().ok())
            .map(Duration::from_secs);
        let www_authenticate = r
            .headers()
            .get("www-authenticate")
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        let bytes = r.bytes().await.map_err(|e| E::Transport {
            what: what.into(),
            reason: transport_reason(e),
        })?;
        if (200..300).contains(&status) {
            Ok(bytes.to_vec())
        } else {
            Err(AcaError::from_status(
                what,
                status,
                retry_after,
                www_authenticate.as_deref(),
                &bytes,
            ))
        }
    }
}

fn transport_reason(e: reqwest::Error) -> String {
    if e.is_timeout() {
        return "timed out".into();
    }
    if e.is_connect() {
        return "cannot connect".into();
    }
    // Without the URL: it names the subscription and the group.
    e.without_url().to_string()
}

fn json(v: &impl serde::Serialize) -> Result<Body, AcaError> {
    serde_json::to_vec(v)
        .map(Body::Json)
        .map_err(|e| E::Invalid(format!("encode the request: {e}")))
}

fn decode<T: serde::de::DeserializeOwned>(what: &str, body: &[u8]) -> Result<T, AcaError> {
    serde_json::from_slice(body).map_err(|e| E::Decode {
        what: what.into(),
        // The serde error names a position and a type, never the body.
        reason: e.classify_name().to_string(),
    })
}

trait Classify {
    fn classify_name(&self) -> &'static str;
}

impl Classify for serde_json::Error {
    fn classify_name(&self) -> &'static str {
        match self.classify() {
            serde_json::error::Category::Io => "read error",
            serde_json::error::Category::Syntax => "not JSON",
            serde_json::error::Category::Data => "JSON of another shape",
            serde_json::error::Category::Eof => "the JSON ends early",
        }
    }
}

/// An absolute path in the sandbox.
fn file_path(path: &str) -> Result<(), AcaError> {
    if !path.starts_with('/') || path.contains('\0') {
        return Err(E::Invalid("a sandbox file path is absolute".into()));
    }
    Ok(())
}

/// Percent-encodes a query value (everything but the unreserved set).
fn enc(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_values_are_encoded() {
        assert_eq!(enc("a=b,c d/é"), "a%3Db%2Cc%20d%2F%C3%A9");
    }
}
