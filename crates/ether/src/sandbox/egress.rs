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
//! listener per sandbox: microsandbox, host, the fake group), or by a line
//! that the Docker group's forwarder sends first, with a secret and the
//! sandbox's address on the internal network ([`EgressProxy::open_shared`]).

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
        }
    }

    /// Deny, except `route`.
    pub fn only(route: Route) -> EgressPolicy {
        EgressPolicy {
            default: Action::Deny,
            allow: vec![route],
            transform: Vec::new(),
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
        Ok(())
    }
}

/// The local groups' egress proxy. One per group; cheap to share.
pub struct EgressProxy {
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    /// The policy of each sandbox, by name.
    policies: HashMap<String, EgressPolicy>,
    /// One listener per sandbox: its address and task.
    ports: HashMap<String, (SocketAddr, JoinHandle<()>)>,
    /// The shared listener: a sandbox by its address on the internal
    /// network.
    by_ip: HashMap<IpAddr, String>,
    shared: Vec<JoinHandle<()>>,
}

impl Drop for EgressProxy {
    fn drop(&mut self) {
        let st = self.state.get_mut().expect("lock");
        for (_, (_, t)) in st.ports.drain() {
            t.abort();
        }
        for t in st.shared.drain(..) {
            t.abort();
        }
    }
}

impl EgressProxy {
    pub fn new() -> Arc<EgressProxy> {
        Arc::new(EgressProxy {
            state: Mutex::new(State::default()),
        })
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
        let listener = TcpListener::bind(SocketAddr::new(bind, 0)).await?;
        let addr = listener.local_addr()?;
        let weak = Arc::downgrade(self);
        let name = sandbox.to_string();
        let task = tokio::spawn(async move {
            while let Ok((c, _)) = listener.accept().await {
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

    /// Sets the policy of a sandbox behind the shared listener, and the
    /// address it calls from.
    pub fn map_ip(&self, ip: IpAddr, sandbox: &str, policy: EgressPolicy) -> Result<(), String> {
        policy.validate()?;
        let mut st = self.state.lock().expect("lock");
        st.by_ip.retain(|_, s| s != sandbox);
        st.by_ip.insert(ip, sandbox.to_string());
        st.policies.insert(sandbox.to_string(), policy);
        Ok(())
    }

    /// Forgets a sandbox: its listener closes, and its policy goes.
    pub fn close(&self, sandbox: &str) {
        let mut st = self.state.lock().expect("lock");
        st.policies.remove(sandbox);
        st.by_ip.retain(|_, s| s != sandbox);
        if let Some((_, t)) = st.ports.remove(sandbox) {
            t.abort();
        }
    }

    /// The shared listener of the Docker group, on each of `binds` at one
    /// port (the port of the first). Each connection starts with a line
    /// `ETHER-FWD <secret> <address>`, which the forwarder on the internal
    /// network writes; a connection without the secret is closed.
    pub async fn open_shared(
        self: &Arc<Self>,
        binds: &[IpAddr],
        secret: String,
    ) -> std::io::Result<u16> {
        let mut port = 0;
        let secret = Arc::new(secret);
        for ip in binds {
            let listener = TcpListener::bind(SocketAddr::new(*ip, port)).await?;
            port = listener.local_addr()?.port();
            let weak = Arc::downgrade(self);
            let secret = secret.clone();
            let task = tokio::spawn(async move {
                while let Ok((c, _)) = listener.accept().await {
                    let Some(me) = weak.upgrade() else { return };
                    let secret = secret.clone();
                    tokio::spawn(async move { me.serve_forwarded(c, &secret).await });
                }
            });
            self.state.lock().expect("lock").shared.push(task);
        }
        Ok(port)
    }

    async fn serve_forwarded(&self, mut c: TcpStream, secret: &str) {
        let mut buf = Vec::new();
        let Some(end) = read_until(&mut c, &mut buf, b"\r\n", 512).await else {
            return;
        };
        let line = String::from_utf8_lossy(&buf[..end]).into_owned();
        let rest = buf[end + 2..].to_vec();
        let mut parts = line.split(' ');
        let (Some("ETHER-FWD"), Some(s), Some(ip)) = (parts.next(), parts.next(), parts.next())
        else {
            return;
        };
        if !constant_eq(s.as_bytes(), secret.as_bytes()) {
            return;
        }
        let ip = ip.trim_start_matches("::ffff:");
        let sandbox = ip
            .parse::<IpAddr>()
            .ok()
            .and_then(|ip| self.state.lock().expect("lock").by_ip.get(&ip).cloned());
        let policy = sandbox
            .as_deref()
            .and_then(|s| self.policy(s))
            .unwrap_or_else(EgressPolicy::deny_all);
        handle(c, rest, &policy).await;
    }

    async fn serve(&self, c: TcpStream, sandbox: &str) {
        let policy = self.policy(sandbox).unwrap_or_else(EgressPolicy::deny_all);
        handle(c, Vec::new(), &policy).await;
    }
}

fn constant_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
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

/// Serves one connection from a sandbox under `policy`. `pre` holds bytes
/// already read from it.
async fn handle(mut c: TcpStream, mut buf: Vec<u8>, policy: &EgressPolicy) {
    let Some(end) = read_until(&mut c, &mut buf, b"\r\n\r\n", HEAD_MAX).await else {
        if buf.len() >= HEAD_MAX {
            refuse(c, 431, "the request head is too large").await;
        }
        return;
    };
    let Some(head) = std::str::from_utf8(&buf[..end]).ok().and_then(parse_head) else {
        refuse(c, 400, "not an HTTP/1 request").await;
        return;
    };
    let rest = buf[end + 4..].to_vec();

    if head.method.eq_ignore_ascii_case("CONNECT") {
        let Some((host, port)) = split_authority(&head.target, 443) else {
            refuse(c, 400, "no target").await;
            return;
        };
        if !policy.allows(&host, port, Scheme::Https) {
            refuse(c, 403, "this route is not allowed").await;
            return;
        }
        let Ok(mut up) = TcpStream::connect((host.as_str(), port)).await else {
            refuse(c, 502, "the target does not answer").await;
            return;
        };
        if c.write_all(b"HTTP/1.1 200 Connection established\r\n\r\n")
            .await
            .is_err()
        {
            return;
        }
        if !rest.is_empty() && up.write_all(&rest).await.is_err() {
            return;
        }
        let _ = tokio::io::copy_bidirectional(&mut c, &mut up).await;
        return;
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
                return;
            }
        }
    } else {
        refuse(c, 400, "this target form is not served").await;
        return;
    };
    let Some((host, port)) = split_authority(&authority, 80) else {
        refuse(c, 400, "a bad target").await;
        return;
    };
    if !policy.allows(&host, port, Scheme::Http) {
        refuse(c, 403, "this route is not allowed").await;
        return;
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
        return;
    };
    if up.write_all(out.as_bytes()).await.is_err() {
        return;
    }
    if !rest.is_empty() && up.write_all(&rest).await.is_err() {
        return;
    }
    let _ = tokio::io::copy_bidirectional(&mut c, &mut up).await;
}

#[cfg(test)]
mod tests {
    use super::*;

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
