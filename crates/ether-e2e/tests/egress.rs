//! The egress layer: a sandbox clones and pushes the real URL of its Git
//! host (`https://github.com/acme/app.git`), and the credential is added
//! outside the sandbox.
//!
//! - **Local:** the node's egress proxy terminates TLS for the ruled hosts
//!   with a leaf of the deployment's egress CA and hands each request to the
//!   egress gateway, which maps it to the run's Git route (repository,
//!   branch and push rules, the credential). The client is the real `git`
//!   with the proxy and the CA, and nothing else: no token anywhere in its
//!   folder or environment. Other allowed hosts pass undecrypted, denied
//!   hosts are refused, a Host that is not the SNI is refused, an SNI that is
//!   not the CONNECT host gets no handshake.
//! - **ACA:** the platform's egress proxy rewrites a ruled call to the
//!   gateway's listener with the sandbox's egress key (simulated: `git` sends
//!   the headers that the Rewrite rule sets); the gateway adds the
//!   credential.
//! - **Public GitHub:** another public repository can be read and not
//!   written, with no credential of the run; a private one looks like one
//!   that does not exist.
//! - **The CA:** made once per deployment and kept; one leaf per host.
//!
//! The fake Git host is `git http-backend` over a bare repository; it takes
//! only the node's credential. Skipped when `git` is missing. No sleeps: each
//! wait is on an event (a record on a channel, a process that ends).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use axum::extract::{Request, State};
use axum::http::{Method, StatusCode};
use axum::response::{IntoResponse, Response};
use ether::Node;
use ether_data::parts::GatewayLimits;
use ether_data::parts::GitLimits;
use ether_data::types::{
    ActsAs, BackendKind, EgressCall, FeedAuth, GitCall, GitHost, PrivateFeed, Project, PublicHost,
    PublicPreset, Run, Step,
};
use ether_egress::AdoIdentity;
use ether_egress::settings::github::PublicGithub;
use ether_egress::settings::{EgressConfig, FeedHost};
use ether_egress::{self as egress_gw, NodeEgress};
use ether_egress::{Credential, CredentialSource, Purpose, RuledSandbox};
use ether_egress::{
    EgressFilter, FilterCtx, Filters, Found, Parts, PrivatePackages, PublicHostDecision,
};
use ether_feeds::testing::{FEED, FakeCompany};
use ether_git::hosts::GitHosts;
use ether_mesh::node_id;
use ether_run_tokens::{self as run_tokens, Route as GwRoute, RunAudit};
use ether_run_tokens::{GitCred, GitRoute, Guard};
use ether_sandbox::sandbox::Secret;
use ether_sandbox::sandbox::egress::{
    EgressHooks, EgressPolicy, EgressProxy, EgressRecord, Route, RuledCall,
};
use ether_trust::{CertBody, ManualWall, Membership, OwnerKey, Spaces, TrustRoot};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::mpsc;

use crate::test_node;

const T0: u64 = 1_800_000_000;
const SECRET: &str = "sekrit-egress-token-7d2a";
const PUBLIC: &str = "https://github.com/acme/app.git";
const BRANCH: &str = "ether/fix-1";

fn has_git() -> bool {
    std::process::Command::new("git")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
}

fn cred() -> String {
    let b = data_encoding::BASE64.encode(format!("x-access-token:{SECRET}").as_bytes());
    format!("Basic {b}")
}

async fn start(tmp: &TempDir) -> Node {
    start_with(tmp, GitHosts::default()).await
}

async fn start_with(tmp: &TempDir, hosts: GitHosts) -> Node {
    start_with_policy(tmp, hosts, None).await
}

async fn start_with_policy(tmp: &TempDir, hosts: GitHosts, packages: Option<&str>) -> Node {
    start_with_options(tmp, hosts, packages, BTreeMap::new()).await
}

async fn start_with_options(
    tmp: &TempDir,
    hosts: GitHosts,
    packages: Option<&str>,
    resolve: BTreeMap<String, std::net::SocketAddr>,
) -> Node {
    let owner = OwnerKey::generate();
    let trust = TrustRoot {
        deployment: "dep-1".into(),
        owners: vec![owner.id()],
    };
    let dir = tmp.path().join("node-1");
    let id = node_id(&dir).unwrap().to_string();
    let body = CertBody::new("dep-1", &id, "node-1", Spaces::All, T0);
    let member = Membership {
        trust,
        cert: owner.certify(&body),
    };
    let mut cfg = test_node::config(tmp.path().join("referee"), vec!["default".into()]);
    cfg.slots = 0;
    cfg.git_hosts = hosts;
    if let Some(packages) = packages {
        cfg.egress.packages = packages.into();
    }
    cfg.egress.resolve = resolve;
    Node::start(&dir, &cfg, Some(member), ManualWall::new(T0))
        .await
        .expect("node starts")
}

/// `git` with no system or global config and an empty environment for
/// credentials: only `extra` (the proxy and the CA) and `args`.
async fn git(dir: &Path, extra: &[String], args: &[&str]) -> (bool, String) {
    let empty = dir.join(".empty.gitconfig");
    if !empty.exists() {
        let _ = std::fs::write(&empty, "");
    }
    let mut cmd = tokio::process::Command::new("git");
    cmd.args([
        "-c",
        "user.name=Test",
        "-c",
        "user.email=test@example.invalid",
        "-c",
        "init.defaultBranch=main",
        "-c",
        "credential.helper=",
    ]);
    for e in extra {
        cmd.args(["-c", e]);
    }
    let out = cmd
        .args(args)
        .current_dir(dir)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", &empty)
        .env_remove("HTTPS_PROXY")
        .env_remove("HTTP_PROXY")
        .env_remove("https_proxy")
        .env_remove("http_proxy")
        .env_remove("GIT_SSL_CAINFO")
        .output()
        .await
        .unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    (out.status.success(), text)
}

async fn ok(dir: &Path, extra: &[String], args: &[&str]) -> String {
    let (good, text) = git(dir, extra, args).await;
    assert!(good, "git {args:?}: {text}");
    text
}

// ---- A fake Git host ----

/// Method, path and query, and the authorization header of each call.
type Calls = Arc<Mutex<Vec<(String, String)>>>;

struct Upstream {
    base: String,
    root: PathBuf,
    calls: Calls,
}

impl Upstream {
    fn calls(&self) -> Vec<(String, String)> {
        self.calls.lock().unwrap().clone()
    }
    fn pushes(&self) -> usize {
        self.calls()
            .iter()
            .filter(|(w, _)| w.starts_with("POST") && w.contains("git-receive-pack"))
            .count()
    }
    async fn head_of(&self, branch: &str) -> Option<String> {
        let bare = self.root.join("acme").join("app.git");
        let (good, text) = git(&bare, &[], &["rev-parse", "--verify", "-q", branch]).await;
        good.then(|| text.trim().to_string())
    }
}

async fn fake_host(tmp: &TempDir) -> Upstream {
    let root = tmp.path().join("host");
    let bare = root.join("acme").join("app.git");
    std::fs::create_dir_all(&bare).unwrap();
    ok(&bare, &[], &["init", "--bare", "-q", "."]).await;
    let seed = tmp.path().join("seed");
    std::fs::create_dir_all(&seed).unwrap();
    ok(&seed, &[], &["init", "-q", "."]).await;
    std::fs::write(seed.join("README.md"), "# app\n").unwrap();
    ok(&seed, &[], &["add", "-A"]).await;
    ok(&seed, &[], &["commit", "-q", "-m", "first"]).await;
    let url = bare.to_string_lossy().into_owned();
    ok(&seed, &[], &["push", "-q", &url, "HEAD:refs/heads/main"]).await;
    ok(&seed, &[], &["push", "-q", &url, "HEAD:refs/heads/release"]).await;

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let calls: Calls = Arc::default();
    let served = root.clone();
    let app = axum::Router::new()
        .fallback(move |State(calls): State<Calls>, req: Request| {
            let root = served.clone();
            async move {
                let auth = req
                    .headers()
                    .get("authorization")
                    .map(|v| v.to_str().unwrap().to_string())
                    .unwrap_or_default();
                let what = format!(
                    "{} {}{}",
                    req.method(),
                    req.uri().path(),
                    req.uri()
                        .query()
                        .map(|q| format!("?{q}"))
                        .unwrap_or_default()
                );
                calls.lock().unwrap().push((what, auth.clone()));
                if auth != cred() {
                    return axum::response::IntoResponse::into_response((
                        axum::http::StatusCode::UNAUTHORIZED,
                        [("www-authenticate", "Basic realm=\"git\"")],
                        "no",
                    ));
                }
                ether_egress::testing::serve_bare(&root, req, true).await
            }
        })
        .with_state(calls.clone());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    Upstream { base, root, calls }
}

fn open_run(node: &Node, token: &str, run: &str, up: &Upstream) {
    open_run_as(node, token, run, up, GitCred::Header(cred()));
}

fn open_run_as(node: &Node, token: &str, run: &str, up: &Upstream, cred: GitCred) {
    run_tokens::open_run(
        token,
        GwRoute {
            kind: BackendKind::Echo,
            upstream: String::new(),
            secret: None,
            provider: None,
            backend: "be-test".into(),
            person: None,
            azure: None,
            recall: None,
        },
        GatewayLimits::default(),
        RunAudit {
            core: node.app().core.clone(),
            space: "default".into(),
            run: run.into(),
            calls: 0,
        },
    );
    let route = GitRoute {
        epoch: 1,
        name: "git.example/acme/app".into(),
        upstream: format!("{}/acme/app.git", up.base),
        public: Some(PUBLIC.into()),
        branch: BRANCH.into(),
        read_only: false,
        cred,
        guard: Some(Guard {
            default_branch: "main".into(),
            protected: vec!["release".into()],
        }),
        protected: vec![],
        limits: GitLimits::default(),
        mirror: None,
    };
    assert!(run_tokens::open_git(token, route, 0));
}

/// The node's egress gateway, with each connection's record also on a
/// channel, so the test waits for it.
struct Tap {
    inner: Arc<NodeEgress>,
    tx: mpsc::UnboundedSender<EgressRecord>,
}

#[async_trait::async_trait]
impl EgressHooks for Tap {
    async fn tls_for(&self, host: &str) -> Result<Arc<rustls::ServerConfig>, String> {
        self.inner.tls_for(host).await
    }
    async fn serve(&self, call: RuledCall, req: Request) -> axum::response::Response {
        self.inner.serve(call, req).await
    }
    fn audit(&self, rec: EgressRecord) {
        self.inner.audit(rec.clone());
        let _ = self.tx.send(rec);
    }
}

/// Sends `CONNECT target` to the proxy; the status line and the stream.
async fn connect(proxy: std::net::SocketAddr, target: &str) -> (String, TcpStream) {
    let mut c = TcpStream::connect(proxy).await.unwrap();
    c.write_all(format!("CONNECT {target} HTTP/1.1\r\nHost: {target}\r\n\r\n").as_bytes())
        .await
        .unwrap();
    let mut head = Vec::new();
    let mut b = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        if c.read(&mut b).await.unwrap() == 0 {
            break;
        }
        head.push(b[0]);
    }
    let text = String::from_utf8_lossy(&head).into_owned();
    (text.lines().next().unwrap_or_default().to_string(), c)
}

fn tls_client(ca_pem: &str) -> tokio_rustls::TlsConnector {
    let mut roots = rustls::RootCertStore::empty();
    for c in rustls_pemfile_certs(ca_pem) {
        roots.add(c).unwrap();
    }
    let cfg = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .unwrap()
    .with_root_certificates(roots)
    .with_no_client_auth();
    tokio_rustls::TlsConnector::from(Arc::new(cfg))
}

fn rustls_pemfile_certs(pem: &str) -> Vec<rustls::pki_types::CertificateDer<'static>> {
    use rustls::pki_types::pem::PemObject;
    rustls::pki_types::CertificateDer::pem_slice_iter(pem.as_bytes())
        .map(|c| c.unwrap())
        .collect()
}

/// One request over TLS to a ruled host through the proxy: the response
/// head and body as text.
async fn over_tls(
    proxy: std::net::SocketAddr,
    ca: &str,
    connect_to: &str,
    sni: &str,
    request: &str,
) -> Result<String, String> {
    let (status, c) = connect(proxy, &format!("{connect_to}:443")).await;
    assert!(status.contains(" 200 "), "{status}");
    let name = rustls::pki_types::ServerName::try_from(sni.to_string()).unwrap();
    let mut tls = tls_client(ca)
        .connect(name, c)
        .await
        .map_err(|e| e.to_string())?;
    tls.write_all(request.as_bytes()).await.unwrap();
    let mut out = Vec::new();
    let _ = tls.read_to_end(&mut out).await;
    Ok(String::from_utf8_lossy(&out).into_owned())
}

fn files_with(dir: &Path, needle: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for e in std::fs::read_dir(dir).unwrap() {
        let p = e.unwrap().path();
        if p.is_dir() {
            out.extend(files_with(&p, needle));
        } else if std::fs::read(&p)
            .map(|b| String::from_utf8_lossy(&b).contains(needle))
            .unwrap_or(false)
        {
            out.push(p);
        }
    }
    out
}

/// Waits for the record of the next connection that `pick` takes.
async fn next_rec(
    rx: &mut mpsc::UnboundedReceiver<EgressRecord>,
    pick: impl Fn(&EgressRecord) -> bool,
) -> EgressRecord {
    loop {
        let r = rx.recv().await.expect("the proxy is open");
        if pick(&r) {
            return r;
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_sandbox_reaches_github_with_no_token_and_the_node_adds_it() {
    if !has_git() {
        eprintln!("skipped: no git");
        return;
    }
    let tmp = TempDir::new().unwrap();
    let node = start(&tmp).await;
    let up = fake_host(&tmp).await;
    let (token, run, sandbox) = ("egress-test-token-1", "run-egress-1", "sb-egress-1");
    open_run(&node, token, run, &up);
    let key = egress_gw::new_key();
    assert!(run_tokens::bind_egress(token, &key, sandbox));

    // The node's egress gateway and a proxy with it, as a local group has.
    // This deployment opens no other repository.
    let cfg = EgressConfig {
        github: PublicGithub::Off,
        ..Default::default()
    };
    let egress = ether::egress::gateway(node.app(), "dep-1", cfg.clone());
    let (tx, mut rx) = mpsc::unbounded_channel();
    let proxy = EgressProxy::new();
    assert!(proxy.set_hooks(Arc::new(Tap {
        inner: egress.clone(),
        tx,
    })));
    // A host that is allowed but not ruled: it records what it gets.
    let plain = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let plain_port = plain.local_addr().unwrap().port();
    let (got_tx, mut got_rx) = mpsc::unbounded_channel::<Vec<u8>>();
    tokio::spawn(async move {
        let (mut s, _) = plain.accept().await.unwrap();
        let mut b = vec![0u8; 13];
        s.read_exact(&mut b).await.unwrap();
        s.write_all(b"pong").await.unwrap();
        let _ = got_tx.send(b);
    });
    let policy = EgressPolicy::only(Route::https("127.0.0.1", plain_port)).with_ruled(
        ether_egress::settings::ruled::ruled_hosts(&cfg),
        vec![],
        Secret::new(key.clone()),
    );
    let addr = proxy
        .open(sandbox, policy, [127, 0, 0, 1].into())
        .await
        .unwrap();

    // The CA: made once and kept; the sandbox gets only its certificate.
    let ca = egress.ca().await.unwrap();
    let again = ether::egress::gateway(node.app(), "dep-1", EgressConfig::default());
    assert_eq!(again.ca().await.unwrap().cert_pem(), ca.cert_pem());
    let stored = node.app().secret("egress-ca").await.unwrap().unwrap();
    assert!(stored.contains("PRIVATE KEY"));
    let pem = ca.cert_pem().to_string();
    assert!(!pem.contains("PRIVATE"));

    // The sandbox: a folder with the CA certificate, and git with the proxy.
    let sb = tmp.path().join("sandbox");
    std::fs::create_dir_all(&sb).unwrap();
    let ca_file = sb.join("egress-ca.pem");
    std::fs::write(&ca_file, &pem).unwrap();
    let mut extra = vec![
        format!("http.proxy=http://{addr}"),
        format!(
            "http.sslCAInfo={}",
            ca_file.to_string_lossy().replace('\\', "/")
        ),
    ];
    if ether_os::Os::current() == ether_os::Os::Windows {
        extra.push("http.sslBackend=openssl".into());
    }

    // Clone the real URL: TLS ends at the proxy, the node adds the
    // credential.
    ok(&sb, &extra, &["clone", "-q", PUBLIC, "work"]).await;
    let work = sb.join("work");
    assert_eq!(
        std::fs::read_to_string(work.join("README.md")).unwrap(),
        "# app\n"
    );
    assert!(up.calls().iter().all(|(_, a)| a == &cred()));
    assert!(!up.calls().is_empty());
    let r = next_rec(&mut rx, |r| r.mode == "ruled").await;
    assert_eq!((r.host.as_str(), r.port), ("github.com", 443));
    assert!(!r.result.starts_with("refused"), "{r:?}");

    // Push the run branch: it reaches the host.
    std::fs::write(work.join("fix.txt"), "one\n").unwrap();
    ok(&work, &extra, &["add", "-A"]).await;
    ok(&work, &extra, &["commit", "-q", "-m", "fix"]).await;
    ok(
        &work,
        &extra,
        &["push", "-q", "origin", &format!("HEAD:refs/heads/{BRANCH}")],
    )
    .await;
    let head = ok(&work, &extra, &["rev-parse", "HEAD"]).await;
    assert_eq!(up.head_of(BRANCH).await.as_deref(), Some(head.trim()));

    // A protected branch: refused at the node, never sent to the host.
    let pushes = up.pushes();
    let (good, text) = git(
        &work,
        &extra,
        &["push", "origin", "HEAD:refs/heads/release"],
    )
    .await;
    assert!(!good, "{text}");
    assert_eq!(up.pushes(), pushes, "the refused push reached the host");
    let main = up.head_of("main").await;
    assert_eq!(up.head_of("release").await, main);

    // No token in the sandbox: not in its files, not in git's environment.
    assert!(files_with(&sb, SECRET).is_empty());
    assert!(files_with(&sb, "x-access-token").is_empty());
    assert!(files_with(&sb, "PRIVATE KEY").is_empty());

    // Another repository on the ruled host: refused.
    let other = over_tls(
        addr,
        &pem,
        "github.com",
        "github.com",
        "GET /acme/other.git/info/refs?service=git-upload-pack HTTP/1.1\r\nHost: github.com\r\nConnection: close\r\n\r\n",
    )
    .await
    .unwrap();
    assert!(other.starts_with("HTTP/1.1 403"), "{other}");
    assert!(other.contains("not the repository of this run"), "{other}");

    // A Host that is not the SNI: 421, nothing goes out.
    let calls = up.calls().len();
    let mis = over_tls(
        addr,
        &pem,
        "github.com",
        "github.com",
        "GET /acme/app.git/info/refs?service=git-upload-pack HTTP/1.1\r\nHost: evil.example\r\nConnection: close\r\n\r\n",
    )
    .await
    .unwrap();
    assert!(mis.starts_with("HTTP/1.1 421"), "{mis}");
    assert_eq!(up.calls().len(), calls);
    // (The records of earlier connections may come first: wait for this one.)
    let r = next_rec(&mut rx, |r| r.result.contains("Host is not the SNI")).await;
    assert_eq!(r.mode, "ruled");

    // An SNI that is not the CONNECT host: no handshake.
    let bad = over_tls(
        addr,
        &pem,
        "github.com",
        "dev.azure.com",
        "GET / HTTP/1.1\r\nHost: dev.azure.com\r\n\r\n",
    )
    .await;
    assert!(bad.is_err(), "{bad:?}");
    let r = next_rec(&mut rx, |r| r.result.starts_with("refused: SNI")).await;
    assert!(r.result.starts_with("refused: SNI dev.azure.com"), "{r:?}");

    // An allowed host that is not ruled: a tunnel, not decrypted (the bytes
    // arrive as the sandbox sent them).
    let (status, mut c) = connect(addr, &format!("127.0.0.1:{plain_port}")).await;
    assert!(status.contains(" 200 "), "{status}");
    c.write_all(b"not-tls-hello").await.unwrap();
    let mut pong = [0u8; 4];
    c.read_exact(&mut pong).await.unwrap();
    assert_eq!(&pong, b"pong");
    assert_eq!(got_rx.recv().await.unwrap(), b"not-tls-hello");
    drop(c);
    let r = next_rec(&mut rx, |r| r.mode == "pass" && r.port == plain_port).await;
    assert_eq!(r.result, "ok");
    assert_eq!((r.bytes_up, r.bytes_down), (13, 4));

    // A host that is neither: refused.
    let (status, _c) = connect(addr, "example.invalid:443").await;
    assert!(status.contains(" 403 "), "{status}");
    let r = next_rec(&mut rx, |r| r.host == "example.invalid").await;
    assert!(r.result.starts_with("refused"), "{r:?}");

    // The audit: a record of each connection in the run, and the Git calls.
    run_tokens::finish(token).await;
    let recs = node
        .app()
        .spaces
        .first::<EgressCall>("default", Some(run))
        .await
        .unwrap();
    assert!(recs.iter().any(|r| r.mode == "pass" && r.result == "ok"));
    assert!(recs.iter().any(|r| r.host == "example.invalid"));
    assert!(
        recs.iter()
            .any(|r| r.mode == "ruled" && r.result.contains("SNI"))
    );
    let git_calls = node
        .app()
        .spaces
        .first::<GitCall>("default", Some(run))
        .await
        .unwrap();
    assert!(
        git_calls
            .iter()
            .any(|c| c.op == "push" && c.result.starts_with("refused"))
    );
    assert!(git_calls.iter().any(|c| c.op == "fetch"));
    // One leaf for github.com (the cache), none for a refused SNI.
    assert_eq!(ca.leaves_made(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_call_that_the_aca_egress_proxy_rewrote_gets_the_credential_at_the_node() {
    if !has_git() {
        eprintln!("skipped: no git");
        return;
    }
    let tmp = TempDir::new().unwrap();
    let node = start(&tmp).await;
    let up = fake_host(&tmp).await;
    let (token, run, sandbox) = ("egress-test-token-2", "run-egress-2", "sb-egress-2");
    open_run(&node, token, run, &up);
    let key = egress_gw::new_key();
    assert!(run_tokens::bind_egress(token, &key, sandbox));
    let gw = node.gateway();

    // What the Rewrite rule makes of `https://github.com/acme/app.git/...`:
    // the same path on the gateway's listener over http, with the key and the
    // host set and the sandbox's Authorization removed. `git` here sends
    // those headers itself, as the platform would.
    let sb = tmp.path().join("sandbox");
    std::fs::create_dir_all(&sb).unwrap();
    let extra = vec![
        format!(
            "http.extraHeader={}: {key}",
            ether_sandbox::names::KEY_HEADER
        ),
        format!(
            "http.extraHeader={}: github.com",
            ether_sandbox::names::HOST_HEADER
        ),
    ];
    let url = format!("http://{gw}/acme/app.git");
    ok(&sb, &extra, &["clone", "-q", &url, "work"]).await;
    assert!(!up.calls().is_empty());
    assert!(up.calls().iter().all(|(_, a)| a == &cred()));
    assert!(files_with(&sb, SECRET).is_empty());

    // A forged or stale key: refused, nothing goes out.
    let calls = up.calls().len();
    let http = reqwest::Client::new();
    let r = http
        .get(format!(
            "http://{gw}/acme/app.git/info/refs?service=git-upload-pack"
        ))
        .header(ether_sandbox::names::KEY_HEADER, "egk_forged")
        .header(ether_sandbox::names::HOST_HEADER, "github.com")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 403);
    // A placeholder credential from the sandbox never reaches the host.
    let r = http
        .get(format!(
            "http://{gw}/acme/app.git/info/refs?service=git-upload-pack"
        ))
        .header(ether_sandbox::names::KEY_HEADER, &key)
        .header(ether_sandbox::names::HOST_HEADER, "github.com")
        .header("authorization", "token ether-managed")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    assert_eq!(up.calls().len(), calls + 1);
    assert_eq!(up.calls().last().unwrap().1, cred());
    // The other routes of the listener are as they were.
    let r = http
        .get(format!(
            "http://{gw}/acme/app.git/info/refs?service=git-upload-pack"
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 404);
}

/// A package host that records each call and answers by the path.
async fn fake_feed() -> (String, Calls) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let calls: Calls = Arc::default();
    let app = axum::Router::new()
        .fallback(|State(calls): State<Calls>, req: Request| async move {
            let auth = req
                .headers()
                .get("authorization")
                .map(|v| v.to_str().unwrap().to_string())
                .unwrap_or_default();
            let path = req.uri().path().to_string();
            calls
                .lock()
                .unwrap()
                .push((format!("{} {path}", req.method()), auth));
            let r = axum::response::Response::builder();
            if path == "/moved" {
                r.status(302)
                    .header("location", "http://169.254.169.254/metadata")
                    .body(axum::body::Body::empty())
            } else {
                r.body(axum::body::Body::from("a package"))
            }
            .unwrap()
        })
        .with_state(calls.clone());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (base, calls)
}

struct GatewayPublicHost {
    host: String,
    upstream: Option<String>,
    open: Arc<AtomicBool>,
}

#[async_trait::async_trait]
impl PrivatePackages for GatewayPublicHost {
    async fn find(
        &self,
        _: Option<&ether_egress::Reader>,
        _: &str,
        _: &str,
    ) -> Result<Found, String> {
        Ok(Found::None)
    }

    async fn public_host(
        &self,
        host: &str,
        _: Option<&ether_egress::Reader>,
    ) -> Result<PublicHostDecision, String> {
        if !self.host.eq_ignore_ascii_case(host) {
            return Ok(PublicHostDecision::Configured);
        }
        Ok(if self.open.load(Ordering::SeqCst) {
            PublicHostDecision::Open(FeedHost {
                host: self.host.clone(),
                path: None,
                upstream: self.upstream.clone(),
            })
        } else {
            PublicHostDecision::Closed
        })
    }

    fn azure(&self, _: &str, _: &Method, _: &str) -> Result<bool, (StatusCode, String)> {
        Err((StatusCode::FORBIDDEN, "no Azure feed".into()))
    }

    async fn read_azure(
        &self,
        _: &dyn AdoIdentity,
        _: &str,
        host: &str,
        _: bool,
        _: Request,
    ) -> Response {
        (StatusCode::FORBIDDEN, format!("no Azure feed on {host}")).into_response()
    }
}

struct CaptureAuthorization(Arc<Mutex<Vec<(String, String)>>>);

impl EgressFilter for CaptureAuthorization {
    fn request(
        &self,
        ctx: &FilterCtx,
        head: &mut axum::http::request::Parts,
    ) -> Result<(), String> {
        let authorization = head
            .headers
            .get("authorization")
            .map(|value| value.to_str().unwrap_or_default().to_string())
            .unwrap_or_default();
        self.0
            .lock()
            .unwrap()
            .push((ctx.host.clone(), authorization));
        Ok(())
    }
}

fn owner_host_gateway(
    node: &Node,
    host: &str,
    upstream: Option<String>,
    open: Arc<AtomicBool>,
) -> Arc<NodeEgress> {
    NodeEgress::new(
        Parts {
            git: node.app().git_gateway.clone(),
            packages: Arc::new(GatewayPublicHost {
                host: host.into(),
                upstream,
                open,
            }),
            filters: Filters::default(),
            vault: Arc::new(|| Ok(None)),
        },
        "dep-1",
        EgressConfig::default(),
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn a_proxy_refusal_is_shown_and_an_owner_can_open_the_host() {
    let tmp = TempDir::new().unwrap();
    let node = start(&tmp).await;
    let owner = ether_testkit::person(&node.app().core, "Ana", true).await;
    let api = format!("http://{}/api/v1", node.http());
    let http = reqwest::Client::new();
    let backend = http.post(format!("{api}/backends"))
        .header("cookie", &owner.cookie)
        .json(&serde_json::json!({"name":"Echo","kind":"echo","models":["echo"],"default_model":"echo"}))
        .send().await.unwrap();
    assert_eq!(backend.status(), StatusCode::OK);
    let team = node
        .app()
        .core
        .deployment()
        .await
        .unwrap()
        .unwrap()
        .team_space;
    let project: Project = serde_json::from_value(serde_json::json!({
        "id":"egress-project", "space":"default", "name":"Egress project", "key":"EG",
        "repos":[], "acts_as":ActsAs::Owner { person: owner.id.clone() }, "members":[],
        "next_item":1, "created":T0,
    }))
    .unwrap();
    node.app().spaces.put(&team, &project).await.unwrap();
    let created = http
        .post(format!("{api}/threads"))
        .header("cookie", &owner.cookie)
        .json(&serde_json::json!({"text":"Install package", "project":"egress-project"}))
        .send()
        .await
        .unwrap();
    assert_eq!(created.status(), StatusCode::OK);
    let created: serde_json::Value = created.json().await.unwrap();
    let run = created["run"]["id"].as_str().unwrap();
    let space = created["thread"]["space"].as_str().unwrap();
    let thread = created["thread"]["id"].as_str().unwrap();
    let path = format!("/s/{space}/threads/{thread}");
    let (token, sandbox, host) = (
        "egress-refusal-proxy-token",
        "sb-egress-refusal-proxy",
        "refused.example.com",
    );
    node.app()
        .spaces
        .put(
            "deployment",
            &PublicHost {
                id: format!("ph_{}", &ether_data::util::sha256_hex(host)[..24]),
                host: host.into(),
                active: false,
                projects: Vec::new(),
                added_by: owner.id.clone(),
                added_by_name: "Ana".into(),
                created: T0,
            },
        )
        .await
        .unwrap();
    let policy_cfg = EgressConfig::local();
    let make_egress_policy = |ruled| ether_run_sandboxes::remote::SandboxEgress {
        ruled,
        bypass: policy_cfg.bypass.clone(),
        github: policy_cfg.github.to_string(),
        key: Secret::new("fingerprint-key"),
        trust: ether_run_sandboxes::remote::Trust::Pem("test certificate".into()),
        rewrite_to: None,
    };
    let before_hosts = node
        .app()
        .private_feeds
        .hosts(Some("egress-project"))
        .await
        .unwrap();
    assert!(!before_hosts.iter().any(|rule| rule == host));
    let before_policy =
        make_egress_policy(ether_run::runner::egress_hosts(before_hosts, &policy_cfg));
    assert!(!before_policy.ruled.iter().any(|rule| rule == host));
    let before_fingerprint = ether_run::runner::egress_policy_fingerprint(&before_policy);
    run_tokens::open_run(
        token,
        GwRoute {
            kind: BackendKind::Echo,
            upstream: String::new(),
            secret: None,
            provider: None,
            backend: "be-test".into(),
            person: None,
            azure: None,
            recall: None,
        },
        GatewayLimits::default(),
        RunAudit {
            core: node.app().core.clone(),
            space: space.into(),
            run: run.into(),
            calls: 0,
        },
    );
    let key = egress_gw::new_key();
    assert!(run_tokens::bind_egress(token, &key, sandbox));
    let gateway = ether::egress::gateway(node.app(), "dep-1", EgressConfig::local());
    let proxy = EgressProxy::new();
    assert!(proxy.set_hooks(gateway));
    let policy = EgressPolicy::deny_all().with_ruled(vec![host.into()], vec![], Secret::new(key));
    let addr = proxy
        .open(sandbox, policy, [127, 0, 0, 1].into())
        .await
        .unwrap();
    let client = reqwest::Client::builder()
        .proxy(reqwest::Proxy::http(format!("http://{addr}")).unwrap())
        .build()
        .unwrap();
    let refused = client
        .get(format!("http://{host}/package.tgz"))
        .send()
        .await
        .unwrap();
    assert_eq!(refused.status(), StatusCode::FORBIDDEN);
    let unruled = client
        .get("http://unruled.example.com/package.tgz")
        .send()
        .await
        .unwrap();
    assert_eq!(unruled.status(), StatusCode::FORBIDDEN);
    // The proxy records a refusal after its answer. Both must be in before the
    // others, because the list has room for 20 hosts.
    let recorded = async |n: usize| {
        let begun = std::time::Instant::now();
        loop {
            let spaces = &node.app().core.spaces;
            let all = spaces.every::<EgressCall>(space, Some(run)).await.unwrap();
            if all.len() == n {
                return;
            }
            assert!(
                begun.elapsed() < std::time::Duration::from_secs(40),
                "{all:#?}"
            );
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    };
    recorded(2).await;

    for i in 0..20 {
        run_tokens::audit_egress(
            sandbox,
            EgressRecord {
                sandbox: sandbox.into(),
                host: format!("extra-{i}.example.com"),
                port: 443,
                mode: "ruled",
                result: "refused: public host".into(),
                bytes_up: 0,
                bytes_down: 0,
            },
        );
    }
    run_tokens::audit_egress(
        sandbox,
        EgressRecord {
            sandbox: sandbox.into(),
            host: "bad..example.com".into(),
            port: 443,
            mode: "ruled",
            result: "refused: public host".into(),
            bytes_up: 0,
            bytes_down: 0,
        },
    );
    recorded(23).await;
    node.app()
        .core
        .spaces
        .put(
            space,
            &Step {
                id: format!("{run}-failed-command"),
                run: run.into(),
                seq: 1,
                kind: ether_data::types::StepKind::Error,
                title: "Command failed".into(),
                detail: None,
                command: Some("curl command-only.example.invalid".into()),
                node: "node-1".into(),
                created: 1,
            },
        )
        .await
        .unwrap();
    let view = http
        .get(format!("{api}{path}"))
        .header("cookie", &owner.cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(view.status(), StatusCode::OK);
    let view: serde_json::Value = view.json().await.unwrap();
    let rows = view["refused_public_hosts"].as_array().unwrap();
    assert_eq!(rows.len(), 20);
    let refused = rows.iter().find(|row| row["host"] == host).unwrap();
    assert_eq!(refused["can_allow"], true);
    assert_eq!(refused["project_id"], "egress-project");
    assert_eq!(refused["project_name"], "Egress project");
    assert!(
        rows.iter()
            .any(|row| { row["host"] == "unruled.example.com" && row["can_allow"] == true }),
        "an unruled public host refused by the real proxy is actionable"
    );
    assert!(
        !view["refused_public_hosts"]
            .to_string()
            .contains("command-only.example.invalid")
    );
    assert!(
        !view["refused_public_hosts"]
            .to_string()
            .contains("extra-19.example.com"),
        "the 21st distinct refusal is audited but not offered"
    );
    let mut member_project = node
        .app()
        .spaces
        .get::<Project>(&team, "egress-project")
        .await
        .unwrap()
        .unwrap();
    let member = ether_testkit::person(&node.app().core, "Project member", false).await;
    member_project.members.push(member.id.clone());
    node.app().spaces.put(&team, &member_project).await.unwrap();
    let member_view = http
        .get(format!("{api}{path}"))
        .header("cookie", &member.cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(member_view.status(), StatusCode::OK);
    let member_view: serde_json::Value = member_view.json().await.unwrap();
    assert!(
        !member_view["refused_public_hosts"]
            .to_string()
            .contains("Egress project")
    );
    assert!(
        !member_view["refused_public_hosts"]
            .to_string()
            .contains("egress-project")
    );

    let allowed = http
        .post(format!("{api}/public-hosts/project"))
        .header("cookie", &owner.cookie)
        .json(&serde_json::json!({"host": host, "project":"egress-project"}))
        .send()
        .await
        .unwrap();
    assert_eq!(allowed.status(), StatusCode::OK);
    assert!(matches!(
        node.app()
            .private_feeds
            .public_host(
                host,
                Some(&ether_egress::Reader {
                    space: space.into(),
                    run: run.into()
                })
            )
            .await
            .unwrap(),
        PublicHostDecision::Open(_)
    ));
    let after_hosts = node
        .app()
        .private_feeds
        .hosts(Some("egress-project"))
        .await
        .unwrap();
    assert!(after_hosts.iter().any(|h| h == host));
    assert!(
        !node
            .app()
            .private_feeds
            .hosts(None)
            .await
            .unwrap()
            .iter()
            .any(|h| h == host),
        "project grants are not global"
    );
    let next_policy = make_egress_policy(ether_run::runner::egress_hosts(after_hosts, &policy_cfg));
    assert!(next_policy.ruled.iter().any(|rule| rule == host));
    let next_fingerprint = ether_run::runner::egress_policy_fingerprint(&next_policy);
    assert_ne!(before_fingerprint, next_fingerprint);
    let view = http
        .get(format!("{api}{path}"))
        .header("cookie", &owner.cookie)
        .send()
        .await
        .unwrap()
        .json::<serde_json::Value>()
        .await
        .unwrap();
    let row = view["refused_public_hosts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["host"] == host)
        .unwrap();
    assert_eq!(row["open"], true);
    assert_eq!(row["can_allow"], false);
    run_tokens::finish(token).await;
    let audit = node
        .app()
        .spaces
        .every::<EgressCall>(space, Some(run))
        .await
        .unwrap();
    assert!(audit.iter().any(|record| {
        record.host == "extra-19.example.com" && record.result == "refused: not allowed"
    }));
    assert!(audit.iter().any(|record| {
        record.host == "bad..example.com" && record.result == "refused: not allowed"
    }));

    // The next message starts a new run in the same thread; its sandbox reads
    // the now-live public-host settings when it builds its egress fingerprint.
    node.app()
        .core
        .spaces
        .patch::<ether_data::types::Run>(space, run, serde_json::json!({"state": "done"}))
        .await
        .unwrap();
    let next = http
        .post(format!("{api}{path}/messages"))
        .header("cookie", &owner.cookie)
        .json(&serde_json::json!({"text": "Try again"}))
        .send()
        .await
        .unwrap();
    assert_eq!(next.status(), StatusCode::OK);
    let next: serde_json::Value = next.json().await.unwrap();
    assert_eq!(next["thread"]["id"], thread);
    assert_ne!(next["run"]["id"], run);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_proxy_records_unruled_public_hosts_by_scheme_and_port() {
    let tmp = TempDir::new().unwrap();
    let node = start(&tmp).await;
    let owner = ether_testkit::person(&node.app().core, "Ana", true).await;
    let api = format!("http://{}/api/v1", node.http());
    let http = reqwest::Client::new();
    let backend = http
        .post(format!("{api}/backends"))
        .header("cookie", &owner.cookie)
        .json(&serde_json::json!({
            "name": "Echo", "kind": "echo", "models": ["echo"], "default_model": "echo"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(backend.status(), StatusCode::OK);
    let created = http
        .post(format!("{api}/threads"))
        .header("cookie", &owner.cookie)
        .json(&serde_json::json!({"text": "Install package"}))
        .send()
        .await
        .unwrap();
    assert_eq!(created.status(), StatusCode::OK);
    let created: serde_json::Value = created.json().await.unwrap();
    let run = created["run"]["id"].as_str().unwrap();
    let space = created["thread"]["space"].as_str().unwrap();
    let thread = created["thread"]["id"].as_str().unwrap();
    let (token, sandbox) = ("egress-unruled-host-token", "sb-egress-unruled-host");
    run_tokens::open_run(
        token,
        GwRoute {
            kind: BackendKind::Echo,
            upstream: String::new(),
            secret: None,
            provider: None,
            backend: "be-test".into(),
            person: None,
            azure: None,
            recall: None,
        },
        GatewayLimits::default(),
        RunAudit {
            core: node.app().core.clone(),
            space: space.into(),
            run: run.into(),
            calls: 0,
        },
    );
    let key = egress_gw::new_key();
    assert!(run_tokens::bind_egress(token, &key, sandbox));
    let gateway = ether::egress::gateway(node.app(), "dep-1", EgressConfig::local());
    let (tx, mut rx) = mpsc::unbounded_channel();
    let proxy = EgressProxy::new();
    assert!(proxy.set_hooks(Arc::new(Tap { inner: gateway, tx })));
    let addr = proxy
        .open(sandbox, EgressPolicy::deny_all(), [127, 0, 0, 1].into())
        .await
        .unwrap();

    let (status, conn) = connect(addr, "unruled.example.com:443").await;
    assert!(status.contains(" 403 "), "{status}");
    drop(conn);
    let connect_record = next_rec(&mut rx, |record| {
        record.host == "unruled.example.com" && record.port == 443
    })
    .await;
    assert_eq!(connect_record.mode, "pass");
    assert_eq!(connect_record.result, "refused: public host");

    let client = reqwest::Client::builder()
        .proxy(reqwest::Proxy::http(format!("http://{addr}")).unwrap())
        .build()
        .unwrap();
    let refused = client
        .get("http://plain-no-rule.example.net/package.tgz")
        .send()
        .await
        .unwrap();
    assert_eq!(refused.status(), StatusCode::FORBIDDEN);
    let plain_record = next_rec(&mut rx, |record| {
        record.host == "plain-no-rule.example.net" && record.port == 80
    })
    .await;
    assert_eq!(plain_record.mode, "http");

    let (status, conn) = connect(addr, "example.com:22").await;
    assert!(status.contains(" 403 "), "{status}");
    drop(conn);
    let port_22_record = next_rec(&mut rx, |record| {
        record.host == "example.com" && record.port == 22
    })
    .await;
    assert_eq!(port_22_record.result, "refused: not allowed");

    node.app()
        .core
        .spaces
        .put(
            space,
            &Step {
                id: format!("{run}-failed-command"),
                run: run.into(),
                seq: 1,
                kind: ether_data::types::StepKind::Error,
                title: "Command failed".into(),
                detail: None,
                command: Some("install".into()),
                node: "node-1".into(),
                created: 1,
            },
        )
        .await
        .unwrap();
    run_tokens::finish(token).await;
    let audit = node
        .app()
        .spaces
        .every::<EgressCall>(space, Some(run))
        .await
        .unwrap();
    assert!(audit.iter().any(|record| {
        record.host == "unruled.example.com"
            && record.port == 443
            && record.result == "refused: public host"
    }));
    assert!(audit.iter().any(|record| {
        record.host == "plain-no-rule.example.net"
            && record.port == 80
            && record.result == "refused: public host"
    }));
    assert!(audit.iter().any(|record| {
        record.host == "example.com" && record.port == 22 && record.result == "refused: not allowed"
    }));
    let view = http
        .get(format!("{api}/s/{space}/threads/{thread}"))
        .header("cookie", &owner.cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(view.status(), StatusCode::OK);
    let view: serde_json::Value = view.json().await.unwrap();
    let rows = view["refused_public_hosts"].as_array().unwrap();
    assert!(
        rows.iter()
            .any(|row| { row["host"] == "unruled.example.com" && row["can_allow"] == true })
    );
    assert!(
        rows.iter()
            .any(|row| { row["host"] == "plain-no-rule.example.net" && row["can_allow"] == true })
    );
    assert!(!rows.iter().any(|row| row["host"] == "example.com"));
}

#[tokio::test(flavor = "multi_thread")]
async fn preset_registry_keeps_its_bearer_but_owner_added_host_does_not() {
    let tmp = TempDir::new().unwrap();
    let node = start_with_policy(&tmp, GitHosts::default(), Some("none")).await;
    let (base, calls) = fake_feed().await;
    let preset = "docker";
    node.app()
        .spaces
        .put(
            "deployment",
            &PublicPreset {
                id: format!("pp_{}", &ether_data::util::sha256_hex(preset)[..24]),
                preset: preset.into(),
                enabled: true,
                projects: Vec::new(),
                changed_by: "owner".into(),
                changed_by_name: "Owner".into(),
                updated: T0,
            },
        )
        .await
        .unwrap();
    let owner_host = "packages.example.invalid";
    node.app()
        .spaces
        .put(
            "deployment",
            &PublicHost {
                id: format!("ph_{}", &ether_data::util::sha256_hex(owner_host)[..24]),
                host: owner_host.into(),
                active: true,
                projects: Vec::new(),
                added_by: "owner".into(),
                added_by_name: "Owner".into(),
                created: T0,
            },
        )
        .await
        .unwrap();
    assert!(matches!(
        node.app()
            .private_feeds
            .public_host("registry-1.docker.io", None)
            .await
            .unwrap(),
        PublicHostDecision::Preset(_)
    ));
    assert!(matches!(
        node.app()
            .private_feeds
            .public_host(owner_host, None)
            .await
            .unwrap(),
        PublicHostDecision::Open(_)
    ));

    let (token, run, sandbox) = ("egress-preset-token", "run-preset", "sb-preset");
    let none = Upstream {
        base: "http://127.0.0.1:9".into(),
        root: tmp.path().into(),
        calls: Calls::default(),
    };
    open_run(&node, token, run, &none);
    let key = egress_gw::new_key();
    assert!(run_tokens::bind_egress(token, &key, sandbox));

    let captured = Arc::new(Mutex::new(Vec::new()));
    let cfg = EgressConfig {
        packages: "none".into(),
        feeds: vec![FeedHost {
            host: "registry-1.docker.io".into(),
            path: None,
            upstream: Some(base),
        }],
        ..Default::default()
    };
    let gateway = NodeEgress::new(
        Parts {
            git: node.app().git_gateway.clone(),
            packages: ether_feeds::SandboxFeeds::new(
                node.app().private_feeds.clone(),
                vec![],
                node.app().credentials.git_hosts.clone(),
            ),
            filters: Filters(vec![Arc::new(CaptureAuthorization(captured.clone()))]),
            vault: Arc::new(|| Ok(None)),
        },
        "dep-1",
        cfg,
    );
    let send = async |host: &str| {
        let req = Request::builder()
            .method("GET")
            .uri("/v2/")
            .header("authorization", "Bearer short-lived-registry-token")
            .body(axum::body::Body::empty())
            .unwrap();
        gateway
            .serve_ruled(
                RuledCall {
                    sandbox: sandbox.into(),
                    key: Some(Secret::new(key.clone())),
                    host: host.into(),
                    plain: false,
                },
                req,
            )
            .await
    };
    assert_eq!(send("registry-1.docker.io").await.status(), StatusCode::OK);
    assert_eq!(send(owner_host).await.status(), StatusCode::BAD_GATEWAY);
    assert_eq!(
        captured.lock().unwrap().as_slice(),
        [
            (
                "registry-1.docker.io".into(),
                "Bearer short-lived-registry-token".into()
            ),
            (owner_host.into(), String::new()),
        ]
    );
    assert_eq!(
        calls.lock().unwrap().as_slice(),
        [(
            "GET /v2/".into(),
            "Bearer short-lived-registry-token".into()
        )]
    );
    run_tokens::finish(token).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_private_feed_outside_its_path_falls_back_to_public_preset() {
    let tmp = TempDir::new().unwrap();
    let node = start(&tmp).await;
    let (base, calls) = fake_feed().await;
    let feed = PrivateFeed {
        id: "private-preset-overlap".into(),
        name: "Private npm".into(),
        host: "registry.npmjs.org".into(),
        path: Some("/@acme/".into()),
        auth: FeedAuth::Bearer,
        user: None,
        ca: None,
        everywhere: true,
        projects: vec![],
        created: T0,
    };
    node.app()
        .set_secret(&feed.id, "private-feed-credential")
        .await
        .unwrap();
    node.app().spaces.put("deployment", &feed).await.unwrap();

    let private_config = EgressConfig::local();
    let private = ether_feeds::PrivateFeeds::with_public_hosts(
        node.app().core.clone(),
        node.app().gate.clone(),
        BTreeMap::new(),
        (&private_config).into(),
    );
    assert!(matches!(
        private
            .public_host("registry.npmjs.org", None)
            .await
            .unwrap(),
        PublicHostDecision::Preset(_)
    ));
    let mut cfg = EgressConfig::local();
    cfg.feeds.push(FeedHost {
        host: "registry.npmjs.org".into(),
        path: None,
        upstream: Some(base),
    });
    let make_gateway = |private| {
        NodeEgress::new(
            Parts {
                git: node.app().git_gateway.clone(),
                packages: ether_feeds::SandboxFeeds::new(private, vec![], GitHosts::default()),
                filters: Filters::default(),
                vault: Arc::new(|| Ok(None)),
            },
            "dep-1",
            cfg.clone(),
        )
    };
    let gateway = make_gateway(private);
    let (token, run, sandbox) = (
        "egress-private-preset-token",
        "run-private-preset",
        "sb-private-preset",
    );
    let none = Upstream {
        base: "http://127.0.0.1:9".into(),
        root: tmp.path().into(),
        calls: Calls::default(),
    };
    open_run(&node, token, run, &none);
    let key = egress_gw::new_key();
    assert!(run_tokens::bind_egress(token, &key, sandbox));
    let call = || {
        Request::builder()
            .method("GET")
            .uri("/v2/")
            .body(axum::body::Body::empty())
            .unwrap()
    };
    let ruled = || RuledCall {
        sandbox: sandbox.into(),
        key: Some(Secret::new(key.clone())),
        host: "registry.npmjs.org".into(),
        plain: false,
    };
    let response = gateway.serve_ruled(ruled(), call()).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        calls.lock().unwrap().as_slice(),
        [("GET /v2/".into(), String::new())]
    );

    let mut disabled = EgressConfig::local();
    disabled.packages = "none".into();
    let private = ether_feeds::PrivateFeeds::with_public_hosts(
        node.app().core.clone(),
        node.app().gate.clone(),
        BTreeMap::new(),
        (&disabled).into(),
    );
    let response = make_gateway(private).serve_ruled(ruled(), call()).await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    assert_eq!(calls.lock().unwrap().len(), 1);
    run_tokens::finish(token).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_private_feed_still_serves_when_its_public_host_is_closed() {
    let company = FakeCompany::start().await;
    let tmp = TempDir::new().unwrap();
    let node = start_with_options(&tmp, GitHosts::default(), Some("none"), company.resolve()).await;
    let feed = PrivateFeed {
        id: "private-feed-closed-public-host".into(),
        name: "Private company packages".into(),
        host: FEED.into(),
        path: None,
        auth: FeedAuth::Bearer,
        user: None,
        ca: Some(company.ca.clone()),
        everywhere: true,
        projects: vec![],
        created: T0,
    };
    node.app()
        .set_secret(&feed.id, ether_feeds::testing::TOKEN)
        .await
        .unwrap();
    node.app().spaces.put("deployment", &feed).await.unwrap();
    let closed = PublicHost {
        id: format!("ph_{}", &ether_data::util::sha256_hex(FEED)[..24]),
        host: FEED.into(),
        active: false,
        projects: Vec::new(),
        added_by: "owner".into(),
        added_by_name: "Owner".into(),
        created: T0,
    };
    node.app().spaces.put("deployment", &closed).await.unwrap();
    assert!(matches!(
        node.app()
            .private_feeds
            .public_host(FEED, None)
            .await
            .unwrap(),
        PublicHostDecision::Closed
    ));

    let (token, run, sandbox) = (
        "egress-closed-private-feed-token",
        "run-closed-private-feed",
        "sb-closed-private-feed",
    );
    let none = Upstream {
        base: "http://127.0.0.1:9".into(),
        root: tmp.path().into(),
        calls: Calls::default(),
    };
    open_run(&node, token, run, &none);
    let key = egress_gw::new_key();
    assert!(run_tokens::bind_egress(token, &key, sandbox));
    let gateway = ether::egress::gateway(node.app(), "dep-1", EgressConfig::local());
    let response = gateway
        .serve_ruled(
            RuledCall {
                sandbox: sandbox.into(),
                key: Some(Secret::new(key)),
                host: FEED.into(),
                plain: false,
            },
            Request::builder()
                .method("GET")
                .uri("/npm/@acme/ui")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert!(company.take().iter().any(|(request, auth)| request
        == &format!("GET {FEED} /npm/@acme/ui")
        && auth.contains(ether_feeds::testing::TOKEN)));
    run_tokens::finish(token).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_closed_page_host_is_not_public_for_a_private_feed_redirect() {
    let company = FakeCompany::start().await;
    let mut resolve = company.resolve();
    let local = resolve[FEED];
    resolve.insert("registry.npmjs.org".into(), local);
    let owner_host = "packages.example.invalid";
    resolve.insert(owner_host.into(), local);
    let tmp = TempDir::new().unwrap();
    let node = start_with_options(&tmp, GitHosts::default(), Some("all"), resolve).await;
    let team = "";
    let project: Project = serde_json::from_value(serde_json::json!({
        "id":"redirect-project", "space":"default", "name":"Redirect project", "key":"RP",
        "repos":[], "acts_as":ActsAs::Owner { person: "owner".into() }, "members":[],
        "next_item":1, "created":T0,
    }))
    .unwrap();
    node.app().spaces.put(team, &project).await.unwrap();
    let preset = "npm";
    node.app()
        .spaces
        .put(
            "deployment",
            &PublicPreset {
                id: format!("pp_{}", &ether_data::util::sha256_hex(preset)[..24]),
                preset: preset.into(),
                enabled: false,
                projects: vec!["redirect-project".into()],
                changed_by: "owner".into(),
                changed_by_name: "Owner".into(),
                updated: T0,
            },
        )
        .await
        .unwrap();
    node.app()
        .spaces
        .put(
            "deployment",
            &PublicHost {
                id: format!("ph_{}", &ether_data::util::sha256_hex(owner_host)[..24]),
                host: owner_host.into(),
                active: false,
                projects: vec!["redirect-project".into()],
                added_by: "owner".into(),
                added_by_name: "Owner".into(),
                created: T0,
            },
        )
        .await
        .unwrap();
    let feed = PrivateFeed {
        id: "private-redirect-feed".into(),
        name: "Company packages".into(),
        host: FEED.into(),
        path: None,
        auth: FeedAuth::Bearer,
        user: None,
        ca: Some(company.ca.clone()),
        everywhere: true,
        projects: vec![],
        created: T0,
    };
    node.app()
        .set_secret(&feed.id, ether_feeds::testing::TOKEN)
        .await
        .unwrap();
    node.app().spaces.put("deployment", &feed).await.unwrap();
    assert!(matches!(
        node.app()
            .private_feeds
            .public_host("registry.npmjs.org", None)
            .await
            .unwrap(),
        PublicHostDecision::Closed
    ));

    let (token, run, sandbox) = (
        "egress-closed-redirect-token",
        "run-closed-redirect",
        "sb-closed-redirect",
    );
    let none = Upstream {
        base: "http://127.0.0.1:9".into(),
        root: tmp.path().into(),
        calls: Calls::default(),
    };
    open_run(&node, token, run, &none);
    let key = egress_gw::new_key();
    assert!(run_tokens::bind_egress(token, &key, sandbox));
    let gateway = ether::egress::gateway(node.app(), "dep-1", EgressConfig::local());
    let response = gateway
        .serve_ruled(
            RuledCall {
                sandbox: sandbox.into(),
                key: Some(Secret::new(key.clone())),
                host: FEED.into(),
                plain: false,
            },
            Request::builder()
                .method("GET")
                .uri("/redirect/npm")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    assert!(response.headers().get("location").is_none());

    let (project_token, project_run, project_sandbox) = (
        "egress-open-redirect-project-token",
        "run-open-redirect-project",
        "sb-open-redirect-project",
    );
    open_run(&node, project_token, project_run, &none);
    let run_record: Run = serde_json::from_value(serde_json::json!({
        "id":project_run, "space":"default", "thread":"t", "project":"redirect-project",
        "acts_as":ActsAs::Owner { person: "owner".into() }, "worker":"", "backend":"",
        "model":"", "state":"running", "step":0, "plan":[], "holder":"",
        "holder_name":"", "lease_epoch":0, "lease_until":0, "repos":[],
        "spent_cents":0, "tokens":0, "question":null, "error":null, "activity":null,
        "started":0, "updated":0,
    }))
    .unwrap();
    node.app().spaces.put("default", &run_record).await.unwrap();
    let project_reader = ether_egress::Reader {
        space: "default".into(),
        run: project_run.into(),
    };
    assert!(matches!(
        node.app()
            .private_feeds
            .public_host(owner_host, Some(&project_reader))
            .await
            .unwrap(),
        PublicHostDecision::Open(_)
    ));
    assert!(matches!(
        node.app()
            .private_feeds
            .public_host("registry.npmjs.org", Some(&project_reader))
            .await
            .unwrap(),
        PublicHostDecision::Preset(_)
    ));
    let project_key = egress_gw::new_key();
    assert!(run_tokens::bind_egress(
        project_token,
        &project_key,
        project_sandbox
    ));
    let response = gateway
        .serve_ruled(
            RuledCall {
                sandbox: project_sandbox.into(),
                key: Some(Secret::new(project_key)),
                host: FEED.into(),
                plain: false,
            },
            Request::builder()
                .method("GET")
                .uri("/redirect/owner")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(
        response.headers().get("location").unwrap(),
        "https://packages.example.invalid/artifact"
    );

    let response = gateway
        .serve_ruled(
            RuledCall {
                sandbox: sandbox.into(),
                key: Some(Secret::new(key.clone())),
                host: FEED.into(),
                plain: false,
            },
            Request::builder()
                .method("GET")
                .uri("/redirect/owner")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    assert!(response.headers().get("location").is_none());
    run_tokens::finish(project_token).await;
    run_tokens::finish(token).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn public_host_goes_through_the_gateway_and_closes_and_filters_dns() {
    let tmp = TempDir::new().unwrap();
    let node = start(&tmp).await;
    let (base, calls) = fake_feed().await;
    let none = Upstream {
        base: "http://127.0.0.1:9".into(),
        root: tmp.path().into(),
        calls: Calls::default(),
    };
    let (token, run, sandbox) = (
        "egress-public-host-token",
        "run-public-host",
        "sb-public-host",
    );
    open_run(&node, token, run, &none);
    let key = egress_gw::new_key();
    assert!(run_tokens::bind_egress(token, &key, sandbox));

    let open = Arc::new(AtomicBool::new(true));
    let gateway = owner_host_gateway(&node, "packages.example.test", Some(base), open.clone());
    let send = async |gateway: &Arc<NodeEgress>, method: &str, host: &str| {
        let req = Request::builder()
            .method(method)
            .uri("/package.tgz")
            .header("authorization", "Bearer sandbox-secret")
            .body(axum::body::Body::empty())
            .unwrap();
        gateway
            .serve_ruled(
                RuledCall {
                    sandbox: sandbox.into(),
                    key: Some(Secret::new(key.clone())),
                    host: host.into(),
                    plain: false,
                },
                req,
            )
            .await
    };

    let opened = send(&gateway, "GET", "packages.example.test").await;
    assert_eq!(opened.status(), StatusCode::OK);
    let body = axum::body::to_bytes(opened.into_body(), 1024)
        .await
        .unwrap();
    assert_eq!(&body[..], b"a package");
    assert_eq!(
        calls.lock().unwrap().as_slice(),
        [("GET /package.tgz".into(), String::new())]
    );

    let post = send(&gateway, "POST", "packages.example.test").await;
    assert_eq!(post.status(), StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(
        calls.lock().unwrap().len(),
        1,
        "POST must not reach the host"
    );

    open.store(false, Ordering::SeqCst);
    let closed = send(&gateway, "GET", "packages.example.test").await;
    assert_eq!(
        closed.status(),
        StatusCode::FORBIDDEN,
        "Close is live at the gateway"
    );
    let closed_text = axum::body::to_bytes(closed.into_body(), 1024)
        .await
        .unwrap();
    let closed_text = String::from_utf8_lossy(&closed_text);
    assert!(
        closed_text.contains("public host is closed"),
        "{closed_text}"
    );
    assert!(
        closed_text.contains("closed in Settings, Network access"),
        "{closed_text}"
    );
    assert_eq!(calls.lock().unwrap().len(), 1, "a closed host gets no call");

    for host in ["127.0.0.0x1", "0x7f.0.0.0x1"] {
        let numeric = owner_host_gateway(
            &node,
            host,
            Some("http://127.0.0.1:9".into()),
            Arc::new(AtomicBool::new(true)),
        );
        let refused = send(&numeric, "GET", host).await;
        assert_eq!(refused.status(), StatusCode::FORBIDDEN, "{host}");
    }
    assert_eq!(
        calls.lock().unwrap().len(),
        1,
        "numeric IP names get no call"
    );

    let loopback = owner_host_gateway(&node, "localhost", None, Arc::new(AtomicBool::new(true)));
    let refused = send(&loopback, "GET", "localhost").await;
    assert_eq!(refused.status(), StatusCode::BAD_GATEWAY);
    assert_eq!(
        calls.lock().unwrap().len(),
        1,
        "DNS to localhost is rejected before a call"
    );
    run_tokens::finish(token).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_feed_is_read_only_and_its_redirects_go_back_to_the_sandbox() {
    let tmp = TempDir::new().unwrap();
    let node = start(&tmp).await;
    let (base, calls) = fake_feed().await;
    let (token, run, sandbox) = ("egress-test-token-3", "run-egress-3", "sb-egress-3");
    let none = Upstream {
        base: "http://127.0.0.1:9".into(),
        root: tmp.path().into(),
        calls: Calls::default(),
    };
    open_run(&node, token, run, &none);
    let key = egress_gw::new_key();
    assert!(run_tokens::bind_egress(token, &key, sandbox));
    let feed = |host: &str, path: Option<&str>| FeedHost {
        host: host.into(),
        path: path.map(String::from),
        upstream: Some(base.clone()),
    };
    let egress = ether::egress::gateway(
        node.app(),
        "dep-1",
        EgressConfig {
            feeds: vec![
                feed("packages.example.test", None),
                feed("shared.example.test", Some("/bucket/")),
            ],
            ..Default::default()
        },
    );
    let plain = std::cell::Cell::new(false);
    let send = async |method: &str, host: &str, path: &str| {
        let auth = match path {
            "/v2/basic" => "Basic from-the-sandbox",
            _ => "Bearer from-the-sandbox",
        };
        let req = Request::builder()
            .method(method)
            .uri(path)
            .header("authorization", auth)
            .body(axum::body::Body::from("up"))
            .unwrap();
        let call = RuledCall {
            sandbox: sandbox.into(),
            key: Some(Secret::new(key.clone())),
            host: host.into(),
            plain: plain.get(),
        };
        let r = egress.serve_ruled(call, req).await;
        let (head, body) = r.into_parts();
        let body = axum::body::to_bytes(body, 1 << 16).await.unwrap();
        (head, String::from_utf8_lossy(&body).into_owned())
    };

    // Reads pass, without the credential that the sandbox sent.
    let (h, body) = send("GET", "packages.example.test", "/a").await;
    assert_eq!((h.status.as_u16(), body.as_str()), (200, "a package"));
    let (h, body) = send("HEAD", "packages.example.test", "/a").await;
    assert_eq!((h.status.as_u16(), body.as_str()), (200, ""));
    assert_eq!(h.headers["content-length"], "9");
    // Anything else is refused, and nothing goes out.
    for m in ["POST", "PUT", "PATCH", "DELETE", "OPTIONS"] {
        let (h, body) = send(m, "packages.example.test", "/a").await;
        assert_eq!(h.status, 405, "{m}");
        assert_eq!(h.headers["allow"], "GET, HEAD");
        assert!(body.contains("read only"), "{body}");
    }
    // The node does not follow the redirect; the sandbox gets it.
    let (h, _) = send("GET", "packages.example.test", "/moved").await;
    assert_eq!(h.status, 302);
    assert_eq!(h.headers["location"], "http://169.254.169.254/metadata");
    // A host with a path limit.
    let (h, _) = send("GET", "shared.example.test", "/bucket/a").await;
    assert_eq!(h.status, 200);
    let (h, body) = send("GET", "shared.example.test", "/bucket/%2e%2e/other").await;
    assert_eq!(h.status, 403);
    assert!(body.contains("/bucket/"), "{body}");
    // A host that no setting names.
    let (h, _) = send("GET", "other.example.test", "/a").await;
    assert_eq!(h.status, 403);
    // Over `http://`: a package host only, by the same rules.
    plain.set(true);
    let (h, _) = send("GET", "packages.example.test", "/plain").await;
    assert_eq!(h.status, 200);
    let (h, _) = send("PUT", "packages.example.test", "/plain").await;
    assert_eq!(h.status, 405);
    let (h, body) = send("GET", "github.com", "/acme/app.git/info/refs").await;
    assert_eq!(h.status, 403);
    assert!(body.contains("https://"), "{body}");
    plain.set(false);

    let seen = std::mem::take(&mut *calls.lock().unwrap());
    let what: Vec<&str> = seen.iter().map(|(w, _)| w.as_str()).collect();
    assert_eq!(
        what,
        [
            "GET /a",
            "HEAD /a",
            "GET /moved",
            "GET /bucket/a",
            "GET /plain"
        ]
    );
    assert!(seen.iter().all(|(_, a)| a.is_empty()), "{seen:?}");

    // A registry gets back the token that it gave a reader, and no other
    // credential. An image is never written.
    for path in ["/v2/acme/app/manifests/1", "/v2/basic", "/token"] {
        send("GET", "packages.example.test", path).await;
    }
    let (h, _) = send("PUT", "packages.example.test", "/v2/acme/app/manifests/1").await;
    assert_eq!(h.status, 405);
    let auth: Vec<String> = calls
        .lock()
        .unwrap()
        .iter()
        .map(|(_, a)| a.clone())
        .collect();
    assert_eq!(auth, ["Bearer from-the-sandbox", "", ""]);

    // The same through the proxy, as `apt` sends it: two reads on one client,
    // then a host with no `http://`, and one that no setting names.
    calls.lock().unwrap().clear();
    let proxy = EgressProxy::new();
    assert!(proxy.set_hooks(egress.clone()));
    let ruled = vec!["packages.example.test".into(), "github.com".into()];
    let policy = EgressPolicy::deny_all().with_ruled(ruled, vec![], Secret::new(key.clone()));
    let addr = proxy
        .open(sandbox, policy, [127, 0, 0, 1].into())
        .await
        .unwrap();
    let http = reqwest::Client::builder()
        .proxy(reqwest::Proxy::http(format!("http://{addr}")).unwrap())
        .build()
        .unwrap();
    let get = async |url: &str| {
        let r = http.get(url).send().await.unwrap();
        (r.status().as_u16(), r.text().await.unwrap())
    };
    for path in ["one", "two"] {
        let r = get(&format!("http://packages.example.test/{path}")).await;
        assert_eq!(r, (200, "a package".into()));
    }
    assert_eq!(get("http://github.com/acme/app").await.0, 403);
    assert_eq!(get("http://other.example.test/a").await.0, 403);
    assert_eq!(calls.lock().unwrap().len(), 2);
}

// ---- Public GitHub ----

/// The credentials of a run whose connection is a GitHub App: the token of
/// its repository, and the one for public reads.
struct FakeTokens {
    api: String,
}

impl AdoIdentity for FakeTokens {}

#[async_trait::async_trait]
impl CredentialSource for FakeTokens {
    async fn credential(
        &self,
        _: &RuledSandbox,
        _: &str,
        _: Purpose,
    ) -> Result<Option<Credential>, String> {
        Ok(Some(Credential {
            authorization: "Bearer own-token".into(),
            api: self.api.clone(),
            public_api: "https://api.github.com".into(),
        }))
    }
    async fn public_read(&self, s: &RuledSandbox) -> Option<String> {
        assert_eq!(s.repo, "acme/app");
        Some("public-token".into())
    }
}

/// One call that the fake GitHub got: `<host> <method> <path>`, and every
/// header value that could be a credential.
type Seen = Arc<Mutex<Vec<(String, String)>>>;

/// GitHub: `/git` is github.com, `/api` api.github.com, and `/files/<host>`
/// each file host. `lib/tool` is public, `lib/secret` private, `lib/none`
/// does not exist, `lib/old` was renamed to `lib/tool`.
async fn fake_github(tmp: &TempDir) -> (GitHosts, Seen) {
    use axum::http::StatusCode;
    use axum::response::{IntoResponse, Response};
    let root = tmp.path().join("github");
    let bare = root.join("lib").join("tool.git");
    std::fs::create_dir_all(&bare).unwrap();
    ok(&bare, &[], &["init", "--bare", "-q", "."]).await;
    let seed = tmp.path().join("github-seed");
    std::fs::create_dir_all(&seed).unwrap();
    ok(&seed, &[], &["init", "-q", "."]).await;
    std::fs::write(seed.join("TOOL.md"), "a tool\n").unwrap();
    ok(&seed, &[], &["add", "-A"]).await;
    ok(&seed, &[], &["commit", "-q", "-m", "first"]).await;
    let url = bare.to_string_lossy().into_owned();
    ok(&seed, &[], &["push", "-q", &url, "HEAD:refs/heads/main"]).await;

    fn git_hub(path: &str, authed: bool) -> Response {
        let to = |l: &str| (StatusCode::FOUND, [("location", l.to_string())]).into_response();
        let asset = "https://release-assets.githubusercontent.com/a.bin?sig=s1&token=t1";
        match path {
            "/git/lib/tool/releases/download/v1/a.bin" => to(asset),
            "/git/lib/tool/releases/download/v1/inside" => to("http://169.254.169.254/metadata"),
            "/git/lib/tool/releases/download/v1/ado" => to("https://dev.azure.com/acme/_git/x"),
            "/git/lib/tool/releases/download/v1/loop" => {
                to("https://objects.githubusercontent.com/loop")
            }
            "/files/objects.githubusercontent.com/loop" => {
                to("https://objects.githubusercontent.com/loop")
            }
            "/git/lib/tool/archive/v1.tar.gz" => {
                to("https://codeload.github.com/lib/tool/tar.gz/v1")
            }
            "/files/release-assets.githubusercontent.com/a.bin" => "the asset".into_response(),
            "/files/codeload.github.com/lib/tool/tar.gz/v1" => "the archive".into_response(),
            "/files/raw.githubusercontent.com/lib/tool/main/TOOL.md" => "a tool\n".into_response(),
            "/api/repos/lib/tool" => (
                [("set-cookie", "s=1"), ("x-oauth-scopes", "repo")],
                "{\"full_name\":\"lib/tool\"}",
            )
                .into_response(),
            "/api/repos/lib/old/releases" => to("https://api.github.com/repositories/42/releases"),
            "/api/repositories/42/releases" => (
                [(
                    "link",
                    "<https://api.github.com/repositories/42/releases?page=2>; rel=\"next\"",
                )],
                "[]",
            )
                .into_response(),
            // The app's limit is used up; an address still has some.
            "/api/repos/lib/tool/tags" if authed => {
                (StatusCode::FORBIDDEN, [("x-ratelimit-remaining", "0")], "").into_response()
            }
            "/api/repos/lib/tool/tags" => "[1]".into_response(),
            // Both are used up.
            "/api/repos/lib/tool/commits" => (
                StatusCode::FORBIDDEN,
                [("x-ratelimit-remaining", "0"), ("x-ratelimit-reset", "99")],
                "API rate limit exceeded for 203.0.113.7",
            )
                .into_response(),
            "/api/repos/lib/tool/releases/assets/1" => to(asset),
            "/api/repos/acme/app" => "{\"private\":true}".into_response(),
            // GitHub's own texts differ from each other.
            p if p.contains("secret") => {
                (StatusCode::NOT_FOUND, "Not Found (secret)").into_response()
            }
            _ => (StatusCode::NOT_FOUND, "Not Found").into_response(),
        }
    }

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let seen = Seen::default();
    let app = axum::Router::new()
        .fallback(move |State(seen): State<Seen>, mut req: Request| {
            let root = root.clone();
            async move {
                let creds: Vec<String> = req
                    .headers()
                    .iter()
                    .filter(|(k, _)| {
                        ["authorization", "cookie", "private-token"].contains(&k.as_str())
                            || k.as_str().starts_with("x-forged")
                    })
                    .map(|(_, v)| v.to_str().unwrap().to_string())
                    .collect();
                let creds = creds.join("|");
                let all = req.uri().path_and_query().unwrap().as_str().to_string();
                let path = req.uri().path().to_string();
                seen.lock()
                    .unwrap()
                    .push((format!("{} {all}", req.method()), creds.clone()));
                if path.contains("/info/refs") || path.contains("/git-") {
                    // As GitHub: it asks for a credential for what an
                    // anonymous caller cannot see.
                    if !path.starts_with("/git/lib/tool.git/") {
                        let why = if path.contains("secret") { "a" } else { "b" };
                        return (
                            StatusCode::UNAUTHORIZED,
                            [("www-authenticate", "Basic realm=\"GitHub\"")],
                            why,
                        )
                            .into_response();
                    }
                    *req.uri_mut() = all.strip_prefix("/git").unwrap().parse().unwrap();
                    return ether_egress::testing::serve_bare(&root, req, true).await;
                }
                git_hub(&path, !creds.is_empty())
            }
        })
        .with_state(seen.clone());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let hosts = GitHosts {
        github_git: Some(format!("{base}/git")),
        github_api: Some(format!("{base}/api")),
        github_files: Some(format!("{base}/files")),
        ..Default::default()
    };
    (hosts, seen)
}

/// Any other public repository can be read, never written; no call of it has
/// a credential that opens something private; a private repository and one
/// that does not exist get the same answer.
#[tokio::test(flavor = "multi_thread")]
async fn a_sandbox_reads_public_github_and_nothing_private() {
    if !has_git() {
        eprintln!("skipped: no git");
        return;
    }
    let tmp = TempDir::new().unwrap();
    let (hosts, seen) = fake_github(&tmp).await;
    let github_api = hosts.github_api.clone().unwrap();
    let node = start_with(&tmp, hosts).await;
    let (token, run, sandbox) = ("egress-test-token-5", "run-egress-5", "sb-egress-5");
    let up = fake_host(&tmp).await;
    let conn = GitCred::Conn {
        host: GitHost::Github,
        sandbox: sandbox.into(),
        repo: "acme/app".into(),
    };
    open_run_as(&node, token, run, &up, conn);
    let key = egress_gw::new_key();
    assert!(run_tokens::bind_egress(token, &key, sandbox));
    let gw = |cfg: EgressConfig| {
        let api = github_api.clone();
        NodeEgress::with_source(
            ether::egress::parts(node.app(), &cfg),
            "dep-1",
            cfg,
            Arc::new(FakeTokens { api }),
        )
    };
    let egress = gw(EgressConfig::default());
    let send_to = async |egress: &Arc<NodeEgress>, method: &str, host: &str, path: &str| {
        let req = Request::builder()
            .method(method)
            .uri(path)
            .header("authorization", "Bearer from-the-sandbox")
            .header("cookie", "sandbox-cookie")
            .header("private-token", "from-the-sandbox")
            .header("x-forged", "from-the-sandbox")
            .body(axum::body::Body::empty())
            .unwrap();
        let call = RuledCall {
            sandbox: sandbox.into(),
            key: Some(Secret::new(key.clone())),
            host: host.into(),
            plain: false,
        };
        let (head, body) = egress.serve_ruled(call, req).await.into_parts();
        let body = axum::body::to_bytes(body, 1 << 16).await.unwrap();
        (head, String::from_utf8_lossy(&body).into_owned())
    };
    let send =
        async |method: &str, host: &str, path: &str| send_to(&egress, method, host, path).await;
    let take = || std::mem::take(&mut *seen.lock().unwrap());
    let (web, api) = ("github.com", "api.github.com");
    let raw = "raw.githubusercontent.com";

    // A release file: the node follows the redirect to the signed URL, and
    // no call has a credential.
    let (h, body) = send("GET", web, "/lib/tool/releases/download/v1/a.bin").await;
    assert_eq!((h.status.as_u16(), body.as_str()), (200, "the asset"));
    let calls = take();
    assert_eq!(calls.len(), 2);
    assert_eq!(
        calls[1].0,
        "GET /files/release-assets.githubusercontent.com/a.bin?sig=s1&token=t1"
    );
    assert!(calls.iter().all(|(_, c)| c.is_empty()), "{calls:?}");
    // An archive: the sandbox may go there itself.
    let (h, _) = send("GET", web, "/lib/tool/archive/v1.tar.gz").await;
    let to = "https://codeload.github.com/lib/tool/tar.gz/v1";
    assert_eq!(
        (h.status.as_u16(), h.headers["location"].as_bytes()),
        (302, to.as_bytes())
    );
    let (_, body) = send("GET", "codeload.github.com", "/lib/tool/tar.gz/v1").await;
    assert_eq!(body, "the archive");
    take();
    let (_, body) = send("GET", raw, "/lib/tool/main/TOOL.md?token=secret").await;
    assert_eq!(body, "a tool\n");
    assert_eq!(
        take(),
        [(
            "GET /files/raw.githubusercontent.com/lib/tool/main/TOOL.md".into(),
            String::new()
        )]
    );

    // A redirect to an internal address, to another ruled host, or without
    // an end: refused, and nothing goes there.
    for f in ["inside", "ado", "loop"] {
        let path = format!("/lib/tool/releases/download/v1/{f}");
        let (h, body) = send("GET", web, &path).await;
        assert_eq!(h.status, 502, "{f}");
        assert!(!h.headers.contains_key("location"));
        assert!(body.contains("may not read"), "{body}");
    }
    let calls = take();
    assert!(
        calls
            .iter()
            .all(|(w, c)| !w.contains("metadata") && c.is_empty())
    );
    assert_eq!(calls.len(), 2 + 4, "{calls:?}");
    // The storage hosts are not open to the sandbox itself.
    let (h, _) = send(
        "GET",
        "release-assets.githubusercontent.com",
        "/a.bin?sig=s1",
    )
    .await;
    assert_eq!(h.status, 403);
    assert!(take().is_empty());

    // REST: with the token for public reads, and nothing that the sandbox sent.
    let (h, body) = send("GET", api, "/repos/lib/tool").await;
    assert_eq!((h.status.as_u16(), body.contains("lib/tool")), (200, true));
    assert!(!h.headers.contains_key("set-cookie") && !h.headers.contains_key("x-oauth-scopes"));
    assert_eq!(
        take(),
        [(
            "GET /api/repos/lib/tool".into(),
            "Bearer public-token".into()
        )]
    );
    let (h, _) = send("HEAD", api, "/repos/lib/tool").await;
    assert_eq!(h.status, 200);
    // A renamed repository, and the next page of its list.
    let (h, _) = send("GET", api, "/repos/lib/old/releases").await;
    assert_eq!(h.status, 200);
    assert_eq!(
        h.headers["link"],
        "<https://api.github.com/repos/lib/old/releases?page=2>; rel=\"next\""
    );
    take();
    // A release file by its number: the token is for GitHub's API, not for the
    // host that has the file.
    let (h, body) = send("GET", api, "/repos/lib/tool/releases/assets/1").await;
    assert_eq!((h.status.as_u16(), body.as_str()), (200, "the asset"));
    let creds: Vec<String> = take().into_iter().map(|(_, c)| c).collect();
    assert_eq!(creds, ["Bearer public-token", ""]);
    // The app's limit is used up: once more as anyone. That one too: said so,
    // and not with the node's address.
    let (_, body) = send("GET", api, "/repos/lib/tool/tags").await;
    assert_eq!(body, "[1]");
    let creds: Vec<String> = take().into_iter().map(|(_, c)| c).collect();
    assert_eq!(creds, ["Bearer public-token", ""]);
    let (h, body) = send("GET", api, "/repos/lib/tool/commits").await;
    assert_eq!(h.status, 429);
    assert_eq!(h.headers["x-ratelimit-reset"], "99");
    assert!(
        body.contains("rate limit") && !body.contains("203.0.113"),
        "{body}"
    );
    take();

    // The run's own repository: as before, with its own credential.
    let (h, body) = send("GET", api, "/repos/acme/app").await;
    assert_eq!((h.status.as_u16(), body.contains("private")), (200, true));
    let own = take();
    assert_eq!(own.len(), 1);
    assert_eq!(own[0].0, "GET /api/repos/acme/app");
    assert!(own[0].1.contains("Bearer own-token"), "{own:?}");
    assert!(
        !own[0].1.contains("Bearer from-the-sandbox") && !own[0].1.contains("sandbox-cookie"),
        "{own:?}"
    );
    let (h, _) = send("POST", api, "/repos/acme/app/issues").await;
    assert_eq!(h.status, 403);

    // A private repository and one that does not exist: the same answer, in
    // each way to read one.
    for (host, path) in [
        (web, "/lib/{}.git/info/refs?service=git-upload-pack"),
        (web, "/lib/{}/releases/download/v1/a.bin"),
        (web, "/lib/{}/archive/v1.tar.gz"),
        (raw, "/lib/{}/main/README.md"),
        ("codeload.github.com", "/lib/{}/tar.gz/v1"),
        (api, "/repos/lib/{}"),
        (api, "/repos/lib/{}/contents/README.md"),
    ] {
        let mut answers = Vec::new();
        for repo in ["secret", "none"] {
            let (h, body) = send("GET", host, &path.replace("{}", repo)).await;
            answers.push((h.status, h.headers, body));
        }
        assert_eq!(answers[0], answers[1], "{host}{path}");
        assert_eq!(answers[0].0, 404, "{host}{path}");
    }
    let calls = take();
    assert!(
        calls
            .iter()
            .all(|(w, c)| c.is_empty() || (w.contains("/api/") && c == "Bearer public-token")),
        "{calls:?}"
    );

    // Nothing that writes, and no other part of GitHub: nothing goes out.
    for (m, host, path) in [
        ("POST", web, "/lib/tool.git/git-receive-pack"),
        (
            "GET",
            web,
            "/lib/tool.git/info/refs?service=git-receive-pack",
        ),
        ("POST", api, "/repos/lib/tool/issues"),
        ("PUT", api, "/repos/lib/tool/contents/a"),
        ("PATCH", api, "/repos/lib/tool"),
        ("DELETE", api, "/repos/lib/tool"),
        ("POST", api, "/graphql"),
        ("GET", api, "/user/repos"),
        ("GET", api, "/repositories/42"),
        ("GET", api, "/repos/lib/tool/%2e%2e/%2e%2e/%2e%2e/user"),
        ("DELETE", raw, "/lib/tool/main/TOOL.md"),
    ] {
        let (h, _) = send(m, host, path).await;
        assert_eq!(h.status, 403, "{m} {host}{path}");
    }
    assert!(take().is_empty());

    // A list opens only what it names; off closes it all, the hosts too.
    let list = gw(EgressConfig {
        github: PublicGithub::parse("other,lib/tool").unwrap(),
        ..Default::default()
    });
    let (h, _) = send_to(&list, "GET", api, "/repos/lib/tool").await;
    assert_eq!(h.status, 200);
    take();
    let off = gw(EgressConfig {
        github: PublicGithub::Off,
        ..Default::default()
    });
    for (gw, host, path) in [
        (&list, api, "/repos/lib/toolbox"),
        (
            &list,
            web,
            "/lib/secret.git/info/refs?service=git-upload-pack",
        ),
        (&off, api, "/repos/lib/tool"),
        (&off, web, "/lib/tool.git/info/refs?service=git-upload-pack"),
        (&off, web, "/lib/tool/releases/download/v1/a.bin"),
        (&off, raw, "/lib/tool/main/TOOL.md"),
    ] {
        let (h, _) = send_to(gw, "GET", host, path).await;
        assert_eq!(h.status, 403, "{host}{path}");
    }
    let (h, _) = send_to(&off, "GET", api, "/repos/acme/app").await;
    assert_eq!(h.status, 200);
    assert_eq!(take().len(), 1);
}

/// The real `git` through the proxy: it clones and fetches a public
/// repository that is not the run's own, cannot push to it, and a private one
/// is not found. The reads are in the audit of the run.
#[tokio::test(flavor = "multi_thread")]
async fn git_clones_another_public_repository_and_cannot_push_to_it() {
    if !has_git() {
        eprintln!("skipped: no git");
        return;
    }
    let tmp = TempDir::new().unwrap();
    let (hosts, seen) = fake_github(&tmp).await;
    let node = start_with(&tmp, hosts).await;
    let up = fake_host(&tmp).await;
    let (token, run, sandbox) = ("egress-test-token-6", "run-egress-6", "sb-egress-6");
    open_run(&node, token, run, &up);
    let key = egress_gw::new_key();
    assert!(run_tokens::bind_egress(token, &key, sandbox));
    let cfg = EgressConfig::default();
    let egress = ether::egress::gateway(node.app(), "dep-1", cfg.clone());
    let proxy = EgressProxy::new();
    assert!(proxy.set_hooks(egress.clone()));
    let policy = EgressPolicy::deny_all().with_ruled(
        ether_egress::settings::ruled::ruled_hosts(&cfg),
        vec![],
        Secret::new(key),
    );
    let addr = proxy
        .open(sandbox, policy, [127, 0, 0, 1].into())
        .await
        .unwrap();
    let sb = tmp.path().join("sandbox");
    std::fs::create_dir_all(&sb).unwrap();
    let ca_file = sb.join("egress-ca.pem");
    std::fs::write(&ca_file, egress.ca().await.unwrap().cert_pem()).unwrap();
    let mut extra = vec![
        format!("http.proxy=http://{addr}"),
        format!(
            "http.sslCAInfo={}",
            ca_file.to_string_lossy().replace('\\', "/")
        ),
    ];
    if ether_os::Os::current() == ether_os::Os::Windows {
        extra.push("http.sslBackend=openssl".into());
    }

    ok(
        &sb,
        &extra,
        &["clone", "-q", "https://github.com/lib/tool", "tool"],
    )
    .await;
    let tool = sb.join("tool");
    let text = std::fs::read_to_string(tool.join("TOOL.md")).unwrap();
    assert_eq!(text.trim(), "a tool");
    ok(&tool, &extra, &["fetch", "-q", "origin"]).await;
    assert!(seen.lock().unwrap().iter().all(|(_, c)| c.is_empty()));

    let n = seen.lock().unwrap().len();
    let (good, text) = git(&tool, &extra, &["push", "origin", "HEAD:refs/heads/x"]).await;
    assert!(!good && text.contains("403"), "{text}");
    assert_eq!(seen.lock().unwrap().len(), n, "the push reached the host");

    for repo in ["secret", "none"] {
        let url = format!("https://github.com/lib/{repo}.git");
        let (good, text) = git(&sb, &extra, &["ls-remote", &url]).await;
        assert!(!good && text.contains("not found"), "{text}");
    }

    // The run's own repository, as before.
    ok(&sb, &extra, &["clone", "-q", PUBLIC, "work"]).await;
    assert!(up.calls().iter().all(|(_, a)| a == &cred()));

    run_tokens::finish(token).await;
    let calls = node
        .app()
        .spaces
        .first::<GitCall>("default", Some(run))
        .await
        .unwrap();
    let of = |repo: &str| calls.iter().filter(|c| c.repo == repo).count();
    assert!(of("github.com/lib/tool") >= 4, "{calls:?}");
    assert_eq!(of("github.com/lib/secret"), 1);
    assert!(of("git.example/acme/app") >= 2);
}

/// For the proof: a token for the REST reads of public repositories, as a
/// GitHub App connection gives one (`ETHER_PROOF_GITHUB_TOKEN`).
struct ProofToken(Option<String>);

impl AdoIdentity for ProofToken {}

#[async_trait::async_trait]
impl CredentialSource for ProofToken {
    async fn credential(
        &self,
        _: &RuledSandbox,
        _: &str,
        _: Purpose,
    ) -> Result<Option<Credential>, String> {
        Ok(None)
    }
    async fn public_read(&self, _: &RuledSandbox) -> Option<String> {
        self.0.clone()
    }
}

/// Runs a command with the proxy of a sandbox that may reach only the feeds
/// of `ETHER_FEEDS_PROOF_LIST` (default: every preset) and public GitHub,
/// against the real hosts. It needs the network, so it runs only when asked:
/// the sandbox image workflow builds real projects with it
/// (sandbox/proof/toolchains.sh).
///
/// The command is `ETHER_FEEDS_PROOF` (for `sh -c`); it gets the proxy and
/// the CA as a runner does (`ETHER_EGRESS_PROXY`, `ETHER_EGRESS_CA`).
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs the network and a command in ETHER_FEEDS_PROOF"]
async fn a_command_reaches_the_package_hosts_through_the_presets() {
    let command = std::env::var("ETHER_FEEDS_PROOF").expect("ETHER_FEEDS_PROOF is set");
    let list = std::env::var("ETHER_FEEDS_PROOF_LIST").unwrap_or_else(|_| {
        let names: Vec<_> = ether_egress::settings::feeds::PRESETS
            .iter()
            .map(|p| p.name)
            .collect();
        names.join(",")
    });
    let cfg = EgressConfig {
        feeds: ether_egress::settings::feeds::parse(&list).unwrap(),
        ..Default::default()
    };
    let tmp = TempDir::new().unwrap();
    let node = start(&tmp).await;
    let (token, run, sandbox) = ("egress-test-token-4", "run-egress-4", "sb-egress-4");
    let none = Upstream {
        base: "http://127.0.0.1:9".into(),
        root: tmp.path().into(),
        calls: Calls::default(),
    };
    let conn = GitCred::Conn {
        host: GitHost::Github,
        sandbox: sandbox.into(),
        repo: "acme/app".into(),
    };
    open_run_as(&node, token, run, &none, conn);
    let key = egress_gw::new_key();
    assert!(run_tokens::bind_egress(token, &key, sandbox));
    let github = std::env::var("ETHER_PROOF_GITHUB_TOKEN").ok();
    let egress = NodeEgress::with_source(
        ether::egress::parts(node.app(), &cfg),
        "dep-1",
        cfg.clone(),
        Arc::new(ProofToken(github.filter(|t| !t.is_empty()))),
    );
    let (tx, mut rx) = mpsc::unbounded_channel();
    let proxy = EgressProxy::new();
    assert!(proxy.set_hooks(Arc::new(Tap {
        inner: egress.clone(),
        tx,
    })));
    let policy = EgressPolicy::deny_all().with_ruled(
        ether_egress::settings::ruled::ruled_hosts(&cfg),
        vec![],
        Secret::new(key),
    );
    let addr = proxy
        .open(sandbox, policy, [127, 0, 0, 1].into())
        .await
        .unwrap();
    let ca = egress.ca().await.unwrap();
    let status = tokio::process::Command::new("sh")
        .args(["-c", &command])
        .env("ETHER_EGRESS_PROXY", format!("http://{addr}"))
        .env("ETHER_EGRESS_CA", egress_gw::ca_env(ca.cert_pem()))
        .status()
        .await
        .unwrap();
    // The hosts it used, and the ones it was refused.
    let mut hosts = std::collections::BTreeMap::<String, usize>::new();
    while let Ok(r) = rx.try_recv() {
        let how = if r.result.starts_with("refused") {
            r.result.as_str()
        } else {
            r.mode
        };
        *hosts.entry(format!("{} ({how})", r.host)).or_default() += 1;
    }
    for (h, n) in hosts {
        println!("egress: {n} x {h}");
    }
    assert!(status.success(), "the command failed: {status}");
}
