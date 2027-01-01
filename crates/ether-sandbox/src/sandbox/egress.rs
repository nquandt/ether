//! The egress policy object, and the local groups' egress proxy that
//! applies it.
//!
//! **The policy** ([`EgressPolicy`]) is the same object for every kind: a
//! default action (deny), allow rules ([`Route`]), and header transforms
//! that set a header on a matching route (the runner token; later feed
//! credentials). The cloud group hands it to the platform; a local group
//! hands it to [`EgressProxy`].
//!
//! **The proxy** runs in the node. A sandbox sends each call to it, in one
//! of three forms:
//!
//! - origin form with the target in `Host` (`GET /path` with
//!   `Host: 127.0.0.1:4748`): the form the runner uses;
//! - absolute form (`GET http://host:port/path`), as an HTTP proxy client
//!   sends it;
//! - `CONNECT host:port`, only to an [`Scheme::Https`] route (a tunnel, so no
//!   header transform).
//!
//! The proxy refuses a target that no allow rule names (403), sets the
//! transform headers (a value that the sandbox sent under the same name is
//! dropped), and then copies bytes both ways. So a WebSocket upgrade, and
//! any stream, passes. A plain request gets `Connection: close` upstream: one
//! request per connection, so every request passes the policy.
//!
//! The proxy knows the sandbox of a connection by the port it reaches (one
//! listener per sandbox, [`EgressProxy::open`]).
//!
//! **Ruled hosts** ([`EgressPolicy::ruled`]): a `CONNECT` to a ruled host on
//! port 443 is not tunnelled. The proxy answers it, terminates TLS itself with
//! a leaf certificate of the deployment's egress CA (only when the client's
//! SNI is the `CONNECT` host), reads each HTTP/1 request (its `Host` must be
//! the same host) and hands it to the node's egress gateway
//! ([`EgressHooks::serve`]), which adds the credential outside the sandbox.
//! Every other allowed `CONNECT` is a plain tunnel: no decryption. Each
//! connection leaves one [`EgressRecord`] ([`EgressHooks::audit`]).

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;

/// The longest request head the proxy reads.
const HEAD_MAX: usize = 64 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Allow,
    Deny,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scheme {
    /// Plain HTTP (and WebSocket upgrades on it): header transforms apply.
    Http,
    /// A TLS stream through `CONNECT`: no header transform.
    Https,
}

/// A host (a name or an IP, matched exactly, case ignored), a port and a
/// scheme.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Route {
    pub host: String,
    pub port: u16,
    pub scheme: Scheme,
}

impl Route {
    pub fn http(host: impl Into<String>, port: u16) -> Route {
        Route {
            host: host.into(),
            port,
            scheme: Scheme::Http,
        }
    }

    pub fn https(host: impl Into<String>, port: u16) -> Route {
        Route {
            host: host.into(),
            port,
            scheme: Scheme::Https,
        }
    }

    fn matches(&self, host: &str, port: u16, scheme: Scheme) -> bool {
        self.port == port
            && self.scheme == scheme
            && self
                .host
                .trim_matches(['[', ']'])
                .eq_ignore_ascii_case(host)
    }
}

/// A value that never shows in logs or `Debug` output.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    pub fn new(s: impl Into<String>) -> Secret {
        Secret(s.into())
    }
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secret(***)")
    }
}

/// On a matching route, set `header` to `value`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeaderTransform {
    pub route: Route,
    pub header: String,
    pub value: Secret,
}

/// The egress of one sandbox. See the module documentation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EgressPolicy {
    pub default: Action,
    pub allow: Vec<Route>,
    pub transform: Vec<HeaderTransform>,
    /// Ruled hosts (HTTPS, port 443): a credential or a policy rule applies,
    /// so their calls go to the node's egress gateway. A pattern is a host
    /// (`github.com`) or `*.<suffix>` (any name under it, not the suffix).
    pub ruled: Vec<String>,
    /// Ruled hosts that still pass through undecrypted (clients that pin a
    /// certificate or use mTLS); they need an allow route then.
    pub bypass: Vec<String>,
    /// The sandbox's egress key: the gateway finds the sandbox's run by it.
    /// Never in the sandbox.
    pub key: Option<Secret>,
    /// A platform proxy (ACA): where it rewrites the ruled hosts' calls to
    /// (the gateway's host name). None for the node's own proxy.
    pub ruled_to: Option<Route>,
}

impl Default for EgressPolicy {
    fn default() -> Self {
        EgressPolicy::deny_all()
    }
}

impl EgressPolicy {
    /// Nothing goes out.
    pub fn deny_all() -> EgressPolicy {
        EgressPolicy {
            default: Action::Deny,
            allow: Vec::new(),
            transform: Vec::new(),
            ruled: Vec::new(),
            bypass: Vec::new(),
            key: None,
            ruled_to: None,
        }
    }

    /// Deny, except `route`.
    pub fn only(route: Route) -> EgressPolicy {
        EgressPolicy {
            allow: vec![route],
            ..EgressPolicy::deny_all()
        }
    }

    /// Adds a header transform on `route`.
    pub fn with_header(mut self, route: Route, header: &str, value: Secret) -> EgressPolicy {
        self.transform.push(HeaderTransform {
            route,
            header: header.to_string(),
            value,
        });
        self
    }

    /// Sends calls to `hosts` (HTTPS) to the egress gateway, with the
    /// sandbox's egress `key`.
    pub fn with_ruled(
        mut self,
        hosts: Vec<String>,
        bypass: Vec<String>,
        key: Secret,
    ) -> EgressPolicy {
        self.ruled = hosts;
        self.bypass = bypass;
        self.key = Some(key);
        self
    }

    /// Whether `host:port` is a ruled host that the gateway takes (not on
    /// the bypass list).
    pub fn is_ruled(&self, host: &str, port: u16) -> bool {
        let host = host.trim_matches(['[', ']']);
        port == 443
            && self.ruled.iter().any(|p| host_matches(p, host))
            && !self.bypass.iter().any(|p| host_matches(p, host))
    }

    /// Whether a call to `host:port` over `scheme` may go out.
    pub fn allows(&self, host: &str, port: u16, scheme: Scheme) -> bool {
        let host = host.trim_matches(['[', ']']);
        self.allow.iter().any(|r| r.matches(host, port, scheme)) || self.default == Action::Allow
    }

    /// The headers to set on a call to `host:port`.
    pub fn headers_for(&self, host: &str, port: u16, scheme: Scheme) -> Vec<(&str, &str)> {
        let host = host.trim_matches(['[', ']']);
        self.transform
            .iter()
            .filter(|t| t.route.matches(host, port, scheme))
            .map(|t| (t.header.as_str(), t.value.expose()))
            .collect()
    }

    /// A transform must be on an HTTP route (a tunnel has no headers to
    /// set), and a header name must be a plain token.
    pub fn validate(&self) -> Result<(), String> {
        for t in &self.transform {
            if t.route.scheme != Scheme::Http {
                return Err(format!(
                    "a header transform needs an HTTP route, not {}:{}",
                    t.route.host, t.route.port
                ));
            }
            if t.header.is_empty()
                || !t
                    .header
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
            {
                return Err(format!("not a header name: {:?}", t.header));
            }
            if t.value.expose().contains(['\r', '\n']) {
                return Err("a header value has a line break".into());
            }
        }
        for p in self.ruled.iter().chain(&self.bypass) {
            let name = p.strip_prefix("*.").unwrap_or(p);
            if name.is_empty()
                || !name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.')
            {
                return Err(format!("not a host pattern: {p:?}"));
            }
        }
        if !self.ruled.is_empty() && self.key.is_none() {
            return Err("ruled hosts need the sandbox's egress key".into());
        }
        Ok(())
    }
}

/// Whether `host` matches `pattern`: the same name (case ignored), or for
/// `*.<suffix>` any name under the suffix (not the suffix itself).
pub fn host_matches(pattern: &str, host: &str) -> bool {
    let host = host.trim_end_matches('.');
    match pattern.strip_prefix("*.") {
        Some(suffix) => {
            host.len() > suffix.len() + 1
                && host[host.len() - suffix.len()..].eq_ignore_ascii_case(suffix)
                && host.as_bytes()[host.len() - suffix.len() - 1] == b'.'
        }
        None => pattern.eq_ignore_ascii_case(host),
    }
}

/// Internal response metadata: the node gateway refused a public host by
/// its public-host rules. It is consumed by the local proxy and never sent to
/// the sandbox.
#[derive(Clone, Copy, Debug)]
pub struct PublicHostRefused;

/// One sandbox connection through the proxy, for the audit: the target, how
/// it went (`pass`: a tunnel, not decrypted; `ruled`: TLS terminated and
/// handed to the gateway; `http`: a plain HTTP request; `refused`) and the
/// bytes each way. Never a header or a body.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EgressRecord {
    pub sandbox: String,
    pub host: String,
    pub port: u16,
    pub mode: &'static str,
    pub result: String,
    pub bytes_up: u64,
    pub bytes_down: u64,
}

/// A request to a ruled host, as the proxy hands it to the gateway.
#[derive(Clone, Debug)]
pub struct RuledCall {
    /// The sandbox, as the proxy knows it.
    pub sandbox: String,
    /// The sandbox's egress key (from its policy).
    pub key: Option<Secret>,
    /// The ruled host (the `CONNECT` host, the SNI and the `Host`).
    pub host: String,
    /// The sandbox asked over `http://`, with no TLS. Only a public package
    /// host serves such a call, and the node reads it over HTTPS.
    pub plain: bool,
}

/// What the node gives the proxy for ruled hosts and the audit.
#[async_trait::async_trait]
pub trait EgressHooks: Send + Sync {
    /// The TLS server configuration for `host`: a leaf certificate of the
    /// deployment's egress CA.
    async fn tls_for(&self, host: &str) -> Result<Arc<rustls::ServerConfig>, String>;
    /// Serves one decrypted request to a ruled host.
    async fn serve(
        &self,
        call: RuledCall,
        req: axum::http::Request<axum::body::Body>,
    ) -> axum::response::Response;
    /// One record per connection.
    fn audit(&self, rec: EgressRecord);
}

/// The local groups' egress proxy. One per group; cheap to share.
pub struct EgressProxy {
    state: Mutex<State>,
    /// The node's egress gateway and audit, once the node sets them.
    hooks: std::sync::OnceLock<Arc<dyn EgressHooks>>,
}

#[derive(Default)]
struct State {
    /// The policy of each sandbox, by name.
    policies: HashMap<String, EgressPolicy>,
    /// One listener per sandbox: its address and task.
    ports: HashMap<String, (SocketAddr, JoinHandle<()>)>,
}

/// The next connection of a listener. An error of `accept` is of one
/// connection, or passes (the process has too many open files). It must not
/// end the listener: the sandbox would have no network from then on.
async fn accepted<T, F>(mut accept: impl FnMut() -> F) -> T
where
    F: Future<Output = std::io::Result<T>>,
{
    loop {
        match accept().await {
            Ok(c) => return c,
            Err(e) => {
                ether_data::log::log_line(&format!("egress: a connection was not accepted: {e}"));
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
        }
    }
}

impl Drop for EgressProxy {
    fn drop(&mut self) {
        let st = self.state.get_mut().expect("lock");
        for (_, (_, t)) in st.ports.drain() {
            t.abort();
        }
    }
}

impl EgressProxy {
    pub fn new() -> Arc<EgressProxy> {
        Arc::new(EgressProxy {
            state: Mutex::new(State::default()),
            hooks: std::sync::OnceLock::new(),
        })
    }

    /// Sets the node's egress gateway and audit (once; false if set).
    pub fn set_hooks(&self, hooks: Arc<dyn EgressHooks>) -> bool {
        self.hooks.set(hooks).is_ok()
    }

    /// Whether the node set its egress gateway.
    pub fn has_hooks(&self) -> bool {
        self.hooks.get().is_some()
    }

    fn policy(&self, sandbox: &str) -> Option<EgressPolicy> {
        self.state
            .lock()
            .expect("lock")
            .policies
            .get(sandbox)
            .cloned()
    }

    /// A listener for `sandbox` at `bind` (a free port), with `policy`.
    /// Opening it again sets the policy and returns the same address.
    pub async fn open(
        self: &Arc<Self>,
        sandbox: &str,
        policy: EgressPolicy,
        bind: IpAddr,
    ) -> std::io::Result<SocketAddr> {
        self.open_at(sandbox, policy, SocketAddr::new(bind, 0))
            .await
    }

    /// [`Self::open`] at a port that the sandbox knows already: the node
    /// started again, and the sandbox still runs.
    pub async fn open_at(
        self: &Arc<Self>,
        sandbox: &str,
        policy: EgressPolicy,
        at: SocketAddr,
    ) -> std::io::Result<SocketAddr> {
        policy
            .validate()
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidInput, e))?;
        {
            let mut st = self.state.lock().expect("lock");
            st.policies.insert(sandbox.to_string(), policy);
            if let Some((addr, _)) = st.ports.get(sandbox) {
                return Ok(*addr);
            }
        }
        let listener = TcpListener::bind(at).await?;
        let addr = listener.local_addr()?;
        let weak = Arc::downgrade(self);
        let name = sandbox.to_string();
        let task = tokio::spawn(async move {
            loop {
                let (c, _) = accepted(|| listener.accept()).await;
                let Some(me) = weak.upgrade() else { return };
                let name = name.clone();
                tokio::spawn(async move { me.serve(c, &name).await });
            }
        });
        let mut st = self.state.lock().expect("lock");
        if let Some((addr, _)) = st.ports.get(sandbox) {
            // Another open won the race; keep its listener.
            task.abort();
            return Ok(*addr);
        }
        st.ports.insert(sandbox.to_string(), (addr, task));
        Ok(addr)
    }

    /// The address of `sandbox`'s own listener.
    pub fn addr_of(&self, sandbox: &str) -> Option<SocketAddr> {
        self.state
            .lock()
            .expect("lock")
            .ports
            .get(sandbox)
            .map(|(a, _)| *a)
    }

    /// Sets the policy of a sandbox; false if the proxy does not know it.
    pub fn set_policy(&self, sandbox: &str, policy: EgressPolicy) -> Result<bool, String> {
        policy.validate()?;
        let mut st = self.state.lock().expect("lock");
        Ok(match st.policies.get_mut(sandbox) {
            Some(p) => {
                *p = policy;
                true
            }
            None => false,
        })
    }

    /// Forgets a sandbox: its listener closes, and its policy goes.
    pub fn close(&self, sandbox: &str) {
        let mut st = self.state.lock().expect("lock");
        st.policies.remove(sandbox);
        if let Some((_, t)) = st.ports.remove(sandbox) {
            t.abort();
        }
    }

    async fn serve(&self, c: TcpStream, sandbox: &str) {
        let policy = self.policy(sandbox).unwrap_or_else(EgressPolicy::deny_all);
        let hooks = self.hooks.get().cloned();
        let rec = handle(c, &policy, sandbox, hooks.as_ref()).await;
        if let (Some(rec), Some(h)) = (rec, hooks) {
            h.audit(rec);
        }
    }
}

/// Reads into `buf` until `pat`; the index of `pat`, or none at `max` bytes
/// or the end of the stream.
async fn read_until(c: &mut TcpStream, buf: &mut Vec<u8>, pat: &[u8], max: usize) -> Option<usize> {
    let mut chunk = [0u8; 4096];
    loop {
        if let Some(i) = buf.windows(pat.len()).position(|w| w == pat) {
            return Some(i);
        }
        if buf.len() >= max {
            return None;
        }
        let n = c.read(&mut chunk).await.ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&chunk[..n]);
    }
}

async fn refuse(mut c: TcpStream, code: u16, reason: &str) {
    let body = format!("egress: {reason}\n");
    let text = match code {
        400 => "Bad Request",
        403 => "Forbidden",
        431 => "Request Header Fields Too Large",
        _ => "Bad Gateway",
    };
    let _ = c
        .write_all(
            format!(
                "HTTP/1.1 {code} {text}\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .as_bytes(),
        )
        .await;
    let _ = c.shutdown().await;
}

/// `host:port` (with `[v6]:port`), with `default` as the port if none.
fn public_host_candidate(host: &str) -> bool {
    let host = host.trim_end_matches('.');
    if host.len() > 253
        || !host.contains('.')
        || host.parse::<std::net::IpAddr>().is_ok()
        || ["localhost", "local", "internal"].iter().any(|suffix| {
            host.eq_ignore_ascii_case(suffix)
                || host.to_ascii_lowercase().ends_with(&format!(".{suffix}"))
        })
    {
        return false;
    }
    host.split('.').all(|label| {
        !label.is_empty()
            && label.len() <= 63
            && label
                .as_bytes()
                .first()
                .is_some_and(u8::is_ascii_alphanumeric)
            && label
                .as_bytes()
                .last()
                .is_some_and(u8::is_ascii_alphanumeric)
            && label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    })
}

fn refused_route_result(host: &str, port: u16, scheme: Scheme) -> &'static str {
    if matches!((scheme, port), (Scheme::Https, 443) | (Scheme::Http, 80))
        && public_host_candidate(host)
    {
        "refused: public host"
    } else {
        "refused: not allowed"
    }
}

fn split_authority(a: &str, default: u16) -> Option<(String, u16)> {
    let a = a.trim();
    if a.is_empty() {
        return None;
    }
    if let Some(rest) = a.strip_prefix('[') {
        let (h, tail) = rest.split_once(']')?;
        let port = match tail.strip_prefix(':') {
            Some(p) => p.parse().ok()?,
            None if tail.is_empty() => default,
            None => return None,
        };
        return Some((h.to_string(), port));
    }
    match a.rsplit_once(':') {
        Some((h, p)) if !h.contains(':') => Some((h.to_string(), p.parse().ok()?)),
        Some(_) => None,
        None => Some((a.to_string(), default)),
    }
}

/// One request head.
struct Head {
    method: String,
    target: String,
    version: String,
    headers: Vec<(String, String)>,
}

fn parse_head(raw: &str) -> Option<Head> {
    let mut lines = raw.split("\r\n");
    let mut first = lines.next()?.split(' ');
    let (method, target, version) = (first.next()?, first.next()?, first.next()?);
    if first.next().is_some() || !version.starts_with("HTTP/1.") {
        return None;
    }
    let mut headers = Vec::new();
    for l in lines {
        let (k, v) = l.split_once(':')?;
        if k.is_empty() || k.contains(' ') {
            return None;
        }
        headers.push((k.to_string(), v.trim().to_string()));
    }
    Some(Head {
        method: method.to_string(),
        target: target.to_string(),
        version: version.to_string(),
        headers,
    })
}

impl Head {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    fn is_upgrade(&self) -> bool {
        self.header("upgrade").is_some()
            && self.header("connection").is_some_and(|v| {
                v.split(',')
                    .any(|t| t.trim().eq_ignore_ascii_case("upgrade"))
            })
    }
}

/// Serves one connection from a sandbox under `policy`. The record of the
/// connection, once it has a target.
async fn handle(
    mut c: TcpStream,
    policy: &EgressPolicy,
    sandbox: &str,
    hooks: Option<&Arc<dyn EgressHooks>>,
) -> Option<EgressRecord> {
    let mut buf = Vec::new();
    let Some(end) = read_until(&mut c, &mut buf, b"\r\n\r\n", HEAD_MAX).await else {
        if buf.len() >= HEAD_MAX {
            refuse(c, 431, "the request head is too large").await;
        }
        return None;
    };
    let Some(head) = std::str::from_utf8(&buf[..end]).ok().and_then(parse_head) else {
        refuse(c, 400, "not an HTTP/1 request").await;
        return None;
    };
    let rest = buf[end + 4..].to_vec();

    if head.method.eq_ignore_ascii_case("CONNECT") {
        let Some((host, port)) = split_authority(&head.target, 443) else {
            refuse(c, 400, "no target").await;
            return None;
        };
        let mut rec = EgressRecord {
            sandbox: sandbox.to_string(),
            host: host.to_ascii_lowercase(),
            port,
            mode: "pass",
            result: String::new(),
            bytes_up: 0,
            bytes_down: 0,
        };
        if let Some(h) = hooks
            && policy.is_ruled(&host, port)
        {
            rec.mode = "ruled";
            if !rest.is_empty() {
                // A client sends nothing before the proxy's answer.
                refuse(c, 400, "data before the tunnel was open").await;
                rec.result = "refused: data before the tunnel".into();
                return Some(rec);
            }
            let call = RuledCall {
                sandbox: sandbox.to_string(),
                key: policy.key.clone(),
                host: rec.host.clone(),
                plain: false,
            };
            let (result, up, down) = intercept(c, call, h.clone()).await;
            rec.result = result;
            rec.bytes_up = up;
            rec.bytes_down = down;
            return Some(rec);
        }
        if !policy.allows(&host, port, Scheme::Https) {
            refuse(c, 403, "this route is not allowed").await;
            rec.result = refused_route_result(&host, port, Scheme::Https).into();
            return Some(rec);
        }
        let Ok(mut up) = TcpStream::connect((host.as_str(), port)).await else {
            refuse(c, 502, "the target does not answer").await;
            rec.result = "refused: the target does not answer".into();
            return Some(rec);
        };
        if c.write_all(b"HTTP/1.1 200 Connection established\r\n\r\n")
            .await
            .is_err()
        {
            rec.result = "cut".into();
            return Some(rec);
        }
        if !rest.is_empty() && up.write_all(&rest).await.is_err() {
            rec.result = "cut".into();
            return Some(rec);
        }
        rec.bytes_up = rest.len() as u64;
        match tokio::io::copy_bidirectional(&mut c, &mut up).await {
            Ok((a, b)) => {
                rec.bytes_up += a;
                rec.bytes_down = b;
                rec.result = "ok".into();
            }
            Err(e) => rec.result = format!("cut: {e}"),
        }
        return Some(rec);
    }

    // The target: absolute form, else the Host header.
    let (authority, path) = if let Some(t) = head.target.strip_prefix("http://") {
        match t.find('/') {
            Some(i) => (t[..i].to_string(), t[i..].to_string()),
            None => (t.to_string(), "/".to_string()),
        }
    } else if head.target.starts_with('/') {
        match head.header("host") {
            Some(h) => (h.to_string(), head.target.clone()),
            None => {
                refuse(c, 400, "no Host header").await;
                return None;
            }
        }
    } else {
        refuse(c, 400, "this target form is not served").await;
        return None;
    };
    let Some((host, port)) = split_authority(&authority, 80) else {
        refuse(c, 400, "a bad target").await;
        return None;
    };
    let mut rec = EgressRecord {
        sandbox: sandbox.to_string(),
        host: host.to_ascii_lowercase(),
        port,
        mode: "http",
        result: String::new(),
        bytes_up: 0,
        bytes_down: 0,
    };
    if !policy.allows(&host, port, Scheme::Http) {
        // `apt` in the images of Debian and Ubuntu reads its packages over
        // `http://`: the gateway decides, by the rules of the host.
        if let Some(h) = hooks
            && port == 80
            && policy.is_ruled(&host, 443)
        {
            let call = RuledCall {
                sandbox: sandbox.to_string(),
                key: policy.key.clone(),
                host: rec.host.clone(),
                plain: true,
            };
            let (result, up, down) = plain(c, buf, call, h.clone()).await;
            rec.result = result;
            rec.bytes_up = up;
            rec.bytes_down = down;
            return Some(rec);
        }
        refuse(c, 403, "this route is not allowed").await;
        rec.result = refused_route_result(&host, port, Scheme::Http).into();
        return Some(rec);
    }
    let set = policy.headers_for(&host, port, Scheme::Http);
    let upgrade = head.is_upgrade();
    let mut out = format!("{} {} {}\r\n", head.method, path, head.version);
    for (k, v) in &head.headers {
        let drop = set.iter().any(|(h, _)| h.eq_ignore_ascii_case(k))
            || k.eq_ignore_ascii_case("host")
            || k.to_ascii_lowercase().starts_with("proxy-")
            || (!upgrade
                && (k.eq_ignore_ascii_case("connection") || k.eq_ignore_ascii_case("keep-alive")));
        if !drop {
            out.push_str(&format!("{k}: {v}\r\n"));
        }
    }
    out.push_str(&format!("Host: {authority}\r\n"));
    for (h, v) in &set {
        out.push_str(&format!("{h}: {v}\r\n"));
    }
    if !upgrade {
        out.push_str("Connection: close\r\n");
    }
    out.push_str("\r\n");
    let Ok(mut up) = TcpStream::connect((host.as_str(), port)).await else {
        refuse(c, 502, "the target does not answer").await;
        rec.result = "refused: the target does not answer".into();
        return Some(rec);
    };
    if up.write_all(out.as_bytes()).await.is_err()
        || (!rest.is_empty() && up.write_all(&rest).await.is_err())
    {
        rec.result = "cut".into();
        return Some(rec);
    }
    rec.bytes_up = (out.len() + rest.len()) as u64;
    match tokio::io::copy_bidirectional(&mut c, &mut up).await {
        Ok((a, b)) => {
            rec.bytes_up += a;
            rec.bytes_down = b;
            rec.result = "ok".into();
        }
        Err(e) => rec.result = format!("cut: {e}"),
    }
    // A call of the Docker client goes to the sandbox's own services VM, not
    // out. A tool makes hundreds of them.
    (set.is_empty() || !crate::names::is_own(&path)).then_some(rec)
}

/// Counts the bytes read from and written to a stream.
struct Counted<S> {
    inner: S,
    read: Arc<std::sync::atomic::AtomicU64>,
    written: Arc<std::sync::atomic::AtomicU64>,
}

impl<S: tokio::io::AsyncRead + Unpin> tokio::io::AsyncRead for Counted<S> {
    fn poll_read(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        let before = buf.filled().len();
        let r = std::pin::Pin::new(&mut self.inner).poll_read(cx, buf);
        let n = (buf.filled().len() - before) as u64;
        self.read.fetch_add(n, std::sync::atomic::Ordering::Relaxed);
        r
    }
}

impl<S: tokio::io::AsyncWrite + Unpin> tokio::io::AsyncWrite for Counted<S> {
    fn poll_write(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        let r = std::pin::Pin::new(&mut self.inner).poll_write(cx, buf);
        if let std::task::Poll::Ready(Ok(n)) = &r {
            self.written
                .fetch_add(*n as u64, std::sync::atomic::Ordering::Relaxed);
        }
        r
    }

    fn poll_flush(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

/// One `http://` request to a ruled host, whose head is in `buf` already. A
/// client may send the next request on the same connection to another host,
/// so the connection ends with the answer.
async fn plain(
    c: TcpStream,
    buf: Vec<u8>,
    call: RuledCall,
    hooks: Arc<dyn EgressHooks>,
) -> (String, u64, u64) {
    let already = buf.len() as u64;
    let read = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let written = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let (r, w) = tokio::io::split(Counted {
        inner: c,
        read: read.clone(),
        written: written.clone(),
    });
    let io = tokio::io::join(std::io::Cursor::new(buf).chain(r), w);
    let seen_refusal = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let seen = seen_refusal.clone();
    let svc = hyper::service::service_fn(move |req: axum::http::Request<hyper::body::Incoming>| {
        let (hooks, call, seen) = (hooks.clone(), call.clone(), seen.clone());
        async move {
            let req = req.map(axum::body::Body::new);
            let response = hooks.serve(call, req).await;
            if response.extensions().get::<PublicHostRefused>().is_some() {
                seen.store(true, std::sync::atomic::Ordering::Relaxed);
            }
            Ok::<_, std::convert::Infallible>(response)
        }
    });
    let res = hyper::server::conn::http1::Builder::new()
        .keep_alive(false)
        .serve_connection(hyper_util::rt::TokioIo::new(io), svc)
        .await;
    let result = if seen_refusal.load(std::sync::atomic::Ordering::Relaxed) {
        "refused: public host".into()
    } else {
        match res {
            Ok(()) => "ok".into(),
            Err(e) if e.is_shutdown() => "ok".into(),
            Err(e) => format!("cut: {e}"),
        }
    };
    (
        result,
        already + read.load(std::sync::atomic::Ordering::Relaxed),
        written.load(std::sync::atomic::Ordering::Relaxed),
    )
}

/// Whether a request's `Host` (or its absolute target) names `host` (port
/// 443 or none).
fn host_is(req: &axum::http::Request<hyper::body::Incoming>, host: &str) -> bool {
    let named = req
        .headers()
        .get(axum::http::header::HOST)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
        .or_else(|| req.uri().authority().map(|a| a.to_string()));
    let Some(named) = named else {
        return false;
    };
    let Some((h, port)) = split_authority(&named, 443) else {
        return false;
    };
    port == 443 && h.trim_end_matches('.').eq_ignore_ascii_case(host)
}

/// A ruled host's tunnel: answers the `CONNECT`, terminates TLS with the
/// host's leaf (only when the SNI is the host), and serves each HTTP/1
/// request through `hooks` (only when its `Host` is the host). The result and
/// the bytes each way (on the wire, TLS included).
async fn intercept(
    mut c: TcpStream,
    call: RuledCall,
    hooks: Arc<dyn EgressHooks>,
) -> (String, u64, u64) {
    let cfg = match hooks.tls_for(&call.host).await {
        Ok(cfg) => cfg,
        Err(e) => {
            refuse(c, 502, "no certificate for this host").await;
            return (format!("refused: no certificate: {e}"), 0, 0);
        }
    };
    if c.write_all(b"HTTP/1.1 200 Connection established\r\n\r\n")
        .await
        .is_err()
    {
        return ("cut".into(), 0, 0);
    }
    let read = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let written = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let io = Counted {
        inner: c,
        read: read.clone(),
        written: written.clone(),
    };
    let counts = || {
        (
            read.load(std::sync::atomic::Ordering::Relaxed),
            written.load(std::sync::atomic::Ordering::Relaxed),
        )
    };
    let acceptor = tokio_rustls::LazyConfigAcceptor::new(rustls::server::Acceptor::default(), io);
    let start = match acceptor.await {
        Ok(s) => s,
        Err(e) => {
            let (u, d) = counts();
            return (format!("refused: tls: {e}"), u, d);
        }
    };
    let sni = start.client_hello().server_name().map(str::to_string);
    if !sni
        .as_deref()
        .is_some_and(|n| n.trim_end_matches('.').eq_ignore_ascii_case(&call.host))
    {
        // The SNI must be the host of the CONNECT: no certificate, no
        // handshake for another name.
        let (u, d) = counts();
        return (
            format!(
                "refused: SNI {} is not the host",
                sni.as_deref().unwrap_or("(none)")
            ),
            u,
            d,
        );
    }
    let tls = match start.into_stream(cfg).await {
        Ok(t) => t,
        Err(e) => {
            let (u, d) = counts();
            return (format!("refused: tls: {e}"), u, d);
        }
    };
    let served = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let refused = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let misdirected = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let svc = {
        let served = served.clone();
        let refused = refused.clone();
        let misdirected = misdirected.clone();
        hyper::service::service_fn(move |req: axum::http::Request<hyper::body::Incoming>| {
            let hooks = hooks.clone();
            let call = call.clone();
            let served = served.clone();
            let refused = refused.clone();
            let misdirected = misdirected.clone();
            async move {
                if !host_is(&req, &call.host) {
                    misdirected.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let mut resp = axum::response::Response::new(axum::body::Body::from(
                        "egress: the Host header is not the TLS server name\n",
                    ));
                    *resp.status_mut() = axum::http::StatusCode::MISDIRECTED_REQUEST;
                    return Ok::<_, std::convert::Infallible>(resp);
                }
                served.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let req = req.map(axum::body::Body::new);
                let response = hooks.serve(call, req).await;
                if response.extensions().get::<PublicHostRefused>().is_some() {
                    refused.store(true, std::sync::atomic::Ordering::Relaxed);
                }
                Ok(response)
            }
        })
    };
    let res = hyper::server::conn::http1::Builder::new()
        .serve_connection(hyper_util::rt::TokioIo::new(tls), svc)
        .await;
    let (u, d) = counts();
    let n = served.load(std::sync::atomic::Ordering::Relaxed);
    let m = misdirected.load(std::sync::atomic::Ordering::Relaxed);
    let mut result = if refused.load(std::sync::atomic::Ordering::Relaxed) {
        "refused: public host".into()
    } else {
        match res {
            Ok(()) => format!("ok: {n} requests"),
            // Every answer was written and the client went away before the
            // close (Git over OpenSSL or Schannel sends no close_notify).
            Err(e) if e.is_shutdown() => format!("ok: {n} requests"),
            Err(e) => format!("cut: {e} after {n} requests"),
        }
    };
    if m > 0 {
        result = format!("{result}; refused {m}: Host is not the SNI");
    }
    (result, u, d)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_connection_that_is_not_accepted_does_not_end_the_listener() {
        let mut tries = 0;
        let c = accepted(|| {
            tries += 1;
            std::future::ready(match tries {
                1 => Err(std::io::Error::other("too many open files")),
                2 => Err(std::io::ErrorKind::ConnectionAborted.into()),
                n => Ok(n),
            })
        })
        .await;
        assert_eq!(c, 3);
    }

    #[tokio::test]
    async fn the_next_node_listens_at_the_port_that_the_sandbox_knows() {
        let deny = EgressPolicy::deny_all;
        let first = EgressProxy::new();
        let local = IpAddr::from([127, 0, 0, 1]);
        let at = first.open("s", deny(), local).await.unwrap();
        let next = EgressProxy::new();
        assert_eq!(next.set_policy("s", deny()), Ok(false));
        assert!(next.open_at("s", deny(), at).await.is_err(), "still in use");
        first.close("s");
        // The listener goes when its task ends.
        while next.open_at("s", deny(), at).await.is_err() {
            tokio::task::yield_now().await;
        }
        assert_eq!(next.addr_of("s"), Some(at));
        assert_eq!(next.set_policy("s", deny()), Ok(true));
        assert!(TcpStream::connect(at).await.is_ok());
    }

    struct Tap(tokio::sync::mpsc::UnboundedSender<EgressRecord>);

    #[async_trait::async_trait]
    impl EgressHooks for Tap {
        async fn tls_for(&self, _: &str) -> Result<Arc<rustls::ServerConfig>, String> {
            Err("not used".into())
        }
        async fn serve(&self, _: RuledCall, _: axum::extract::Request) -> axum::response::Response {
            unreachable!("no host is ruled")
        }
        fn audit(&self, rec: EgressRecord) {
            let _ = self.0.send(rec);
        }
    }

    /// One Docker command can make hundreds of connections, and the end of
    /// the run waits until its audit is saved.
    #[tokio::test]
    async fn a_connection_to_the_own_services_vm_makes_no_record() {
        let server = async || {
            let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = l.local_addr().unwrap().port();
            tokio::spawn(async move {
                while let Ok((mut c, _)) = l.accept().await {
                    let _ = read_until(&mut c, &mut Vec::new(), b"\r\n\r\n", 4096).await;
                    let _ = c.write_all(b"HTTP/1.1 200 OK\r\n\r\n").await;
                }
            });
            port
        };
        let (node, other) = (server().await, server().await);
        let mut policy = EgressPolicy::only(Route::http("127.0.0.1", other));
        let route = Route::http("127.0.0.1", node);
        policy.allow.push(route.clone());
        let policy = policy.with_header(route, "authorization", Secret::new("Bearer t"));
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let proxy = EgressProxy::new();
        assert!(proxy.set_hooks(Arc::new(Tap(tx))));
        let local = IpAddr::from([127, 0, 0, 1]);
        let at = proxy.open("s", policy, local).await.unwrap();
        // Only the node has these paths: another host is in the audit.
        for (port, path) in [
            (node, "/docker"),
            (node, "/services/stream/1"),
            (node, "/files"),
            (other, "/docker"),
        ] {
            let mut c = TcpStream::connect(at).await.unwrap();
            let ask = format!("GET http://127.0.0.1:{port}{path} HTTP/1.1\r\n\r\n");
            c.write_all(ask.as_bytes()).await.unwrap();
            c.shutdown().await.unwrap();
            let mut answer = String::new();
            c.read_to_string(&mut answer).await.unwrap();
            assert!(answer.contains(" 200 "), "{path}: {answer}");
        }
        assert_eq!(rx.recv().await.unwrap().port, node);
        assert_eq!(rx.recv().await.unwrap().port, other);
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn ruled_hosts_match_by_name_and_suffix_and_bypass_wins() {
        assert!(host_matches("github.com", "GitHub.com"));
        assert!(host_matches("github.com", "github.com."));
        assert!(!host_matches("github.com", "api.github.com"));
        assert!(host_matches("*.visualstudio.com", "acme.visualstudio.com"));
        assert!(!host_matches("*.visualstudio.com", "visualstudio.com"));
        assert!(!host_matches("*.visualstudio.com", "evilvisualstudio.com"));
        let p = EgressPolicy::deny_all().with_ruled(
            vec!["github.com".into(), "*.visualstudio.com".into()],
            vec!["cdn.visualstudio.com".into()],
            Secret::new("egk_1"),
        );
        assert!(p.validate().is_ok());
        assert!(p.is_ruled("github.com", 443));
        assert!(!p.is_ruled("github.com", 80));
        assert!(p.is_ruled("acme.visualstudio.com", 443));
        assert!(!p.is_ruled("cdn.visualstudio.com", 443));
        assert!(!p.is_ruled("example.invalid", 443));
        // Ruled is not allowed: a ruled host goes to the gateway only.
        assert!(!p.allows("github.com", 443, Scheme::Https));
        let mut no_key = p.clone();
        no_key.key = None;
        assert!(no_key.validate().is_err());
        let bad = EgressPolicy::deny_all().with_ruled(
            vec!["git hub.com".into()],
            vec![],
            Secret::new("egk_1"),
        );
        assert!(bad.validate().is_err());
    }

    #[test]
    fn deny_by_default_and_allow_by_route() {
        let p = EgressPolicy::only(Route::http("127.0.0.1", 4748));
        assert!(p.allows("127.0.0.1", 4748, Scheme::Http));
        assert!(!p.allows("127.0.0.1", 4749, Scheme::Http));
        assert!(!p.allows("127.0.0.1", 4748, Scheme::Https));
        assert!(!p.allows("example.invalid", 80, Scheme::Http));
        let open = EgressPolicy {
            default: Action::Allow,
            ..EgressPolicy::deny_all()
        };
        assert!(open.allows("example.invalid", 80, Scheme::Http));
        assert!(!EgressPolicy::deny_all().allows("127.0.0.1", 80, Scheme::Http));
    }

    #[test]
    fn only_dns_names_are_marked_as_public_host_route_refusals() {
        assert_eq!(
            refused_route_result("packages.example.com", 443, Scheme::Https),
            "refused: public host"
        );
        assert_eq!(
            refused_route_result("packages.example.com", 80, Scheme::Http),
            "refused: public host"
        );
        assert_eq!(
            refused_route_result("example.com", 22, Scheme::Https),
            "refused: not allowed",
            "allowing a host cannot help an SSH refusal"
        );
        assert_eq!(
            refused_route_result("example.com", 80, Scheme::Https),
            "refused: not allowed",
            "CONNECT only names a public-host refusal on 443"
        );
        assert_eq!(
            refused_route_result("example.com", 443, Scheme::Http),
            "refused: not allowed",
            "plain HTTP only names a public-host refusal on 80"
        );
        assert_eq!(
            refused_route_result("localhost", 443, Scheme::Https),
            "refused: not allowed"
        );
        assert_eq!(
            refused_route_result("node.local", 443, Scheme::Https),
            "refused: not allowed"
        );
        assert_eq!(
            refused_route_result("10.0.0.1", 443, Scheme::Https),
            "refused: not allowed"
        );
        assert_eq!(
            refused_route_result("bad..example.com", 443, Scheme::Https),
            "refused: not allowed"
        );
    }

    #[test]
    fn hosts_match_without_case_and_brackets() {
        let p = EgressPolicy::only(Route::http("Node.Local", 80)).with_header(
            Route::http("[::1]", 81),
            "X-T",
            Secret::new("v"),
        );
        assert!(p.allows("node.local", 80, Scheme::Http));
        assert_eq!(p.headers_for("::1", 81, Scheme::Http), vec![("X-T", "v")]);
        assert!(p.headers_for("::1", 80, Scheme::Http).is_empty());
    }

    #[test]
    fn a_transform_needs_an_http_route_and_a_clean_header() {
        let ok = EgressPolicy::deny_all().with_header(Route::http("h", 1), "X-A", Secret::new("v"));
        assert!(ok.validate().is_ok());
        let tls =
            EgressPolicy::deny_all().with_header(Route::https("h", 1), "X-A", Secret::new("v"));
        assert!(tls.validate().is_err());
        let bad =
            EgressPolicy::deny_all().with_header(Route::http("h", 1), "X A", Secret::new("v"));
        assert!(bad.validate().is_err());
        let crlf = EgressPolicy::deny_all().with_header(
            Route::http("h", 1),
            "X-A",
            Secret::new("v\r\nX: y"),
        );
        assert!(crlf.validate().is_err());
    }

    #[test]
    fn a_secret_never_shows_in_debug() {
        let p =
            EgressPolicy::deny_all().with_header(Route::http("h", 1), "X-A", Secret::new("s3cr3t"));
        assert!(!format!("{p:?}").contains("s3cr3t"));
    }

    #[test]
    fn authorities_split() {
        assert_eq!(split_authority("h:81", 80), Some(("h".into(), 81)));
        assert_eq!(split_authority("h", 80), Some(("h".into(), 80)));
        assert_eq!(split_authority("[::1]:9", 80), Some(("::1".into(), 9)));
        assert_eq!(split_authority("[::1]", 80), Some(("::1".into(), 80)));
        assert_eq!(split_authority("::1", 80), None);
        assert_eq!(split_authority("h:x", 80), None);
        assert_eq!(split_authority("", 80), None);
    }
}
