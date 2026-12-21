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
//! - **The CA:** made once per deployment and kept; one leaf per host.
//!
//! The fake Git host is `git http-backend` over a bare repository; it takes
//! only the node's credential. Skipped when `git` is missing. No sleeps: each
//! wait is on an event (a record on a channel, a process that ends).

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use axum::extract::{Request, State};
use ether::config::{EgressConfig, FeedHost};
use ether::egress_gw::{self, NodeEgress};
use ether::gateway::{self, GatewayLimits, Route as GwRoute, RunAudit};
use ether::git_route::{GitCred, GitLimits, GitRoute, Guard};
use ether::sandbox::Secret;
use ether::sandbox::egress::{
    EgressHooks, EgressPolicy, EgressProxy, EgressRecord, Route, RuledCall,
};
use ether::types::{BackendKind, EgressCall, GitCall};
use ether::{NetworkKind, Node, NodeConfig};
use ether_mesh::node_id;
use ether_trust::{CertBody, ManualWall, Membership, OwnerKey, Spaces, TrustRoot};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::mpsc;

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
    let mut cfg = NodeConfig::new(
        tmp.path().join("referee"),
        vec!["default".into()],
        NetworkKind::Direct,
    );
    cfg.http = "127.0.0.1:0".into();
    cfg.slots = 0;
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
                ether::git_route::serve_bare(&root, req, true).await
            }
        })
        .with_state(calls.clone());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    Upstream { base, root, calls }
}

fn open_run(node: &Node, token: &str, run: &str, up: &Upstream) {
    gateway::open_run(
        token,
        GwRoute {
            kind: BackendKind::Echo,
            upstream: String::new(),
            secret: None,
            provider: None,
            backend: "be-test".into(),
            person: None,
            recall: None,
        },
        GatewayLimits::default(),
        RunAudit {
            app: node.app().clone(),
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
        cred: GitCred::Header(cred()),
        guard: Some(Guard {
            default_branch: "main".into(),
            protected: vec!["release".into()],
        }),
        protected: vec![],
        limits: GitLimits::default(),
        mirror: None,
    };
    assert!(gateway::open_git(token, route, 0));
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
    assert!(gateway::bind_egress(token, &key, sandbox));

    // The node's egress gateway and a proxy with it, as a local group has.
    let egress = NodeEgress::new(node.app().clone(), "dep-1", EgressConfig::default());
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
        egress_gw::ruled_hosts(&EgressConfig::default()),
        vec![],
        Secret::new(key.clone()),
    );
    let addr = proxy
        .open(sandbox, policy, [127, 0, 0, 1].into())
        .await
        .unwrap();

    // The CA: made once and kept; the sandbox gets only its certificate.
    let ca = egress.ca().await.unwrap();
    let again = NodeEgress::new(node.app().clone(), "dep-1", EgressConfig::default());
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
    if cfg!(windows) {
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
    gateway::finish(token).await;
    let recs = node
        .app()
        .spaces
        .list::<EgressCall>("default", Some(run))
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
        .list::<GitCall>("default", Some(run))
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
    assert!(gateway::bind_egress(token, &key, sandbox));
    let gw = node.gateway();

    // What the Rewrite rule makes of `https://github.com/acme/app.git/...`:
    // the same path on the gateway's listener over http, with the key and the
    // host set and the sandbox's Authorization removed. `git` here sends
    // those headers itself, as the platform would.
    let sb = tmp.path().join("sandbox");
    std::fs::create_dir_all(&sb).unwrap();
    let extra = vec![
        format!("http.extraHeader={}: {key}", egress_gw::KEY_HEADER),
        format!("http.extraHeader={}: github.com", egress_gw::HOST_HEADER),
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
        .header(egress_gw::KEY_HEADER, "egk_forged")
        .header(egress_gw::HOST_HEADER, "github.com")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 403);
    // A placeholder credential from the sandbox never reaches the host.
    let r = http
        .get(format!(
            "http://{gw}/acme/app.git/info/refs?service=git-upload-pack"
        ))
        .header(egress_gw::KEY_HEADER, &key)
        .header(egress_gw::HOST_HEADER, "github.com")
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
    assert!(gateway::bind_egress(token, &key, sandbox));
    let feed = |host: &str, path: Option<&str>| FeedHost {
        host: host.into(),
        path: path.map(String::from),
        upstream: Some(base.clone()),
    };
    let egress = NodeEgress::new(
        node.app().clone(),
        "dep-1",
        EgressConfig {
            feeds: vec![
                feed("packages.example.test", None),
                feed("shared.example.test", Some("/bucket/")),
            ],
            ..Default::default()
        },
    );
    let send = async |method: &str, host: &str, path: &str| {
        let req = Request::builder()
            .method(method)
            .uri(path)
            .header("authorization", "Bearer from-the-sandbox")
            .body(axum::body::Body::from("up"))
            .unwrap();
        let call = RuledCall {
            sandbox: sandbox.into(),
            key: Some(Secret::new(key.clone())),
            host: host.into(),
        };
        let r = egress.serve_ruled(call, req).await;
        let (head, body) = r.into_parts();
        let body = axum::body::to_bytes(body, 1 << 16).await.unwrap();
        (head, String::from_utf8_lossy(&body).into_owned())
    };

    // Reads pass, without the credential that the sandbox sent.
    let (h, body) = send("GET", "packages.example.test", "/a").await;
    assert_eq!((h.status.as_u16(), body.as_str()), (200, "a package"));
    let (h, _) = send("HEAD", "packages.example.test", "/a").await;
    assert_eq!(h.status, 200);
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

    let seen = calls.lock().unwrap().clone();
    let what: Vec<&str> = seen.iter().map(|(w, _)| w.as_str()).collect();
    assert_eq!(what, ["GET /a", "HEAD /a", "GET /moved", "GET /bucket/a"]);
    assert!(seen.iter().all(|(_, a)| a.is_empty()), "{seen:?}");
}

/// Runs a command with the proxy of a sandbox that may reach only the feeds
/// of `ETHER_FEEDS_PROOF_LIST` (default: every preset), against the real
/// package hosts. It needs the network, so it runs only when asked:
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
        let names: Vec<_> = ether::feeds::PRESETS.iter().map(|p| p.name).collect();
        names.join(",")
    });
    let cfg = EgressConfig {
        feeds: ether::feeds::parse(&list).unwrap(),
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
    open_run(&node, token, run, &none);
    let key = egress_gw::new_key();
    assert!(gateway::bind_egress(token, &key, sandbox));
    let egress = NodeEgress::new(node.app().clone(), "dep-1", cfg.clone());
    let (tx, mut rx) = mpsc::unbounded_channel();
    let proxy = EgressProxy::new();
    assert!(proxy.set_hooks(Arc::new(Tap {
        inner: egress.clone(),
        tx,
    })));
    let policy =
        EgressPolicy::deny_all().with_ruled(egress_gw::ruled_hosts(&cfg), vec![], Secret::new(key));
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
