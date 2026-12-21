//! Azure DevOps for a deployment on Azure: the node's managed identity signs
//! in (no stored secret), and the Git route serves Azure DevOps
//! repositories as `<org URL without the scheme>/<project>/<repo>`.
//!
//! - The managed identity token: asked of the identity endpoint for the
//!   Azure DevOps resource with the configured client ID, kept, and fetched
//!   again shortly before it expires. A refusal says what is missing.
//! - A managed identity connection through the API (owner only, no token),
//!   its repositories with the bearer token, and a project on one of them.
//! - The Git route on an Azure DevOps path: a clone and a push of the run
//!   branch with the node's bearer token; the default branch, a branch under
//!   a prefix branch policy and a push over the size cap are refused; the
//!   sandbox's clone holds no token.
//!
//! Against fakes on loopback: an IMDS-form identity endpoint, the Azure
//! DevOps REST calls, and `git http-backend` over a bare repository at
//! `<project>/_git/<repo>`. The client is the real `git`; the Git parts are
//! skipped when `git` is missing.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::extract::{Json, Query, Request, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use ether::GitHosts;
use ether::ado::{ADO_RESOURCE, Ado, managed_token_at};
use ether::gateway::{self, GatewayLimits, Route, RunAudit};
use ether::git_route::{GitCred, GitLimits, GitRoute};
use ether::types::{ActsAs, BackendKind, GitCall, GitHost};
use ether::{NetworkKind, Node, NodeConfig};
use ether_bucket::token::Clock;
use ether_mesh::node_id;
use ether_trust::{CertBody, ManualWall, Membership, OwnerKey, Spaces, TrustRoot};
use serde_json::{Value, json};
use tempfile::TempDir;

const T0: u64 = 1_800_000_000;
const CLIENT_ID: &str = "11111111-2222-3333-4444-555555555555";
const PROJECT: &str = "Web App";
/// The project's folder in the fake host: `git http-backend` takes the path
/// as sent, so the encoded name is the folder name.
const PROJECT_DIR: &str = "Web%20App";
const REPO_ID: &str = "0c6b4f63-5b0e-4f39-9d0e-2a3f6d1c7a11";
const BRANCH: &str = "ether/fix-1";

fn has_git() -> bool {
    std::process::Command::new("git")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
}

async fn serve(router: Router) -> String {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(l, router).await.unwrap() });
    format!("http://{addr}")
}

// ---- The fake identity endpoint (IMDS form) ----

#[derive(Default)]
struct Imds {
    /// How many tokens it gave.
    issued: AtomicU64,
    /// The `expires_on` of the next token: `now + life`.
    now: AtomicU64,
    life: AtomicU64,
    /// Refuse every request (no identity on the resource).
    refuse: std::sync::atomic::AtomicBool,
}

fn fake_imds(s: Arc<Imds>) -> Router {
    async fn token(
        State(s): State<Arc<Imds>>,
        headers: HeaderMap,
        Query(q): Query<HashMap<String, String>>,
    ) -> Response {
        assert_eq!(headers.get("metadata").unwrap(), "true");
        assert_eq!(q["api-version"], "2018-02-01");
        assert_eq!(q["resource"], ADO_RESOURCE);
        assert_eq!(q["client_id"], CLIENT_ID);
        if s.refuse.load(Ordering::SeqCst) {
            return (
                StatusCode::BAD_REQUEST,
                Json(
                    json!({"error": "invalid_request", "error_description": "Identity not found"}),
                ),
            )
                .into_response();
        }
        let n = s.issued.fetch_add(1, Ordering::SeqCst) + 1;
        let expires = s.now.load(Ordering::SeqCst) + s.life.load(Ordering::SeqCst);
        // IMDS gives `expires_on` as a string.
        Json(json!({
            "access_token": format!("mi-token-{n}"),
            "expires_on": expires.to_string(),
            "resource": ADO_RESOURCE,
            "token_type": "Bearer",
        }))
        .into_response()
    }
    Router::new().route("/token", get(token)).with_state(s)
}

fn hosts(imds: &str) -> GitHosts {
    GitHosts {
        ado_identity: Some(format!("{imds}/token")),
        ado_client_id: Some(CLIENT_ID.into()),
        ..Default::default()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_managed_identity_token_is_kept_and_fetched_again_before_it_expires() {
    let imds = Arc::new(Imds::default());
    imds.now.store(T0, Ordering::SeqCst);
    imds.life.store(3600, Ordering::SeqCst);
    let url = serve(fake_imds(imds.clone())).await;
    let h = hosts(&url);
    let now = Arc::new(AtomicU64::new(T0));
    let n = now.clone();
    let clock: Clock = Arc::new(move || n.load(Ordering::SeqCst));

    assert_eq!(
        managed_token_at(&h, clock.clone()).await.unwrap(),
        "mi-token-1"
    );
    // Kept until 300 s before it expires (T0 + 3600).
    now.store(T0 + 3299, Ordering::SeqCst);
    assert_eq!(
        managed_token_at(&h, clock.clone()).await.unwrap(),
        "mi-token-1"
    );
    assert_eq!(imds.issued.load(Ordering::SeqCst), 1);
    // Then fetched again.
    now.store(T0 + 3300, Ordering::SeqCst);
    imds.now.store(T0 + 3300, Ordering::SeqCst);
    assert_eq!(
        managed_token_at(&h, clock.clone()).await.unwrap(),
        "mi-token-2"
    );
    assert_eq!(
        managed_token_at(&h, clock.clone()).await.unwrap(),
        "mi-token-2"
    );
    assert_eq!(imds.issued.load(Ordering::SeqCst), 2);

    // An endpoint that refuses: the error says what is wrong and what to set.
    let refusing = Arc::new(Imds::default());
    refusing.refuse.store(true, Ordering::SeqCst);
    let url = serve(fake_imds(refusing)).await;
    let e = managed_token_at(&hosts(&url), clock).await.unwrap_err();
    assert!(e.contains("Identity not found"), "{e}");
    assert!(e.contains("ETHER_ADO_CLIENT_ID"), "{e}");
}

// ---- The fake Azure DevOps: REST and Git ----

#[derive(Default)]
struct FakeAdo {
    /// The authorization header of each REST and Git call.
    auth: Mutex<Vec<String>>,
}

type AdoS = Arc<FakeAdo>;

/// Takes the call only with a managed identity token, as a bearer token.
fn bearer(s: &FakeAdo, headers: &HeaderMap) -> Result<(), Response> {
    let a = headers
        .get("authorization")
        .map(|v| v.to_str().unwrap().to_string())
        .unwrap_or_default();
    s.auth.lock().unwrap().push(a.clone());
    if a.starts_with("Bearer mi-token-") {
        Ok(())
    } else {
        Err((StatusCode::UNAUTHORIZED, "no").into_response())
    }
}

fn fake_ado_rest(s: AdoS) -> Router {
    async fn connection(State(s): State<AdoS>, h: HeaderMap) -> Response {
        if let Err(r) = bearer(&s, &h) {
            return r;
        }
        Json(json!({"authenticatedUser": {"providerDisplayName": "ether-node"}})).into_response()
    }
    async fn repos(State(s): State<AdoS>, h: HeaderMap) -> Response {
        if let Err(r) = bearer(&s, &h) {
            return r;
        }
        Json(json!({"count": 1, "value": [{
            "id": REPO_ID, "name": "app", "defaultBranch": "refs/heads/main",
            "project": {"name": PROJECT},
        }]}))
        .into_response()
    }
    async fn repo(State(s): State<AdoS>, h: HeaderMap) -> Response {
        if let Err(r) = bearer(&s, &h) {
            return r;
        }
        Json(json!({"id": REPO_ID, "name": "app", "defaultBranch": "refs/heads/main"}))
            .into_response()
    }
    /// Branch policies: a prefix policy on `release/` for this repository,
    /// one on `other` for another repository, and a disabled one.
    async fn policies(State(s): State<AdoS>, h: HeaderMap) -> Response {
        if let Err(r) = bearer(&s, &h) {
            return r;
        }
        let policy = |enabled: bool, repo: &str, r: &str, kind: &str| {
            json!({"isEnabled": enabled, "isBlocking": true, "settings": {"scope": [
                {"repositoryId": repo, "refName": r, "matchKind": kind}
            ]}})
        };
        Json(json!({"count": 3, "value": [
            policy(true, REPO_ID, "refs/heads/release/", "Prefix"),
            policy(true, "another-repo", "refs/heads/other", "Exact"),
            policy(false, REPO_ID, "refs/heads/disabled", "Exact"),
        ]}))
        .into_response()
    }
    Router::new()
        .route("/acme/_apis/connectionData", get(connection))
        .route("/acme/_apis/git/repositories", get(repos))
        .route("/acme/{p}/_apis/git/repositories/{r}", get(repo))
        .route("/acme/{p}/_apis/policy/configurations", get(policies))
        .with_state(s)
}

/// Git over HTTP at `/<project>/_git/<repo>`, with the bearer token only.
fn fake_ado_git(s: AdoS, root: PathBuf) -> Router {
    Router::new().fallback(move |req: Request| {
        let (s, root) = (s.clone(), root.clone());
        async move {
            if let Err(r) = bearer(&s, req.headers()) {
                return r;
            }
            ether::git_route::serve_bare(&root, req, true).await
        }
    })
}

// ---- The node and Git ----

async fn git(dir: &Path, args: &[&str]) -> (bool, String) {
    let empty = std::env::temp_dir().join("ether-ado-enterprise-test.gitconfig");
    if !empty.exists() {
        let _ = std::fs::write(&empty, "");
    }
    let out = tokio::process::Command::new("git")
        .args([
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "-c",
            "init.defaultBranch=main",
            "-c",
            "credential.helper=",
        ])
        .args(args)
        .current_dir(dir)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", &empty)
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

async fn ok(dir: &Path, args: &[&str]) -> String {
    let (good, text) = git(dir, args).await;
    assert!(good, "git {args:?}: {text}");
    text
}

/// A bare repository at `<root>/<project dir>/_git/app` with `main`.
async fn bare_repo(tmp: &Path, root: &Path) -> PathBuf {
    let bare = root.join(PROJECT_DIR).join("_git").join("app");
    std::fs::create_dir_all(&bare).unwrap();
    ok(&bare, &["init", "--bare", "-q", "."]).await;
    let seed = tmp.join("seed");
    std::fs::create_dir_all(&seed).unwrap();
    ok(&seed, &["init", "-q", "."]).await;
    std::fs::write(seed.join("README.md"), "# app\n").unwrap();
    ok(&seed, &["add", "-A"]).await;
    ok(&seed, &["commit", "-q", "-m", "first"]).await;
    let url = bare.to_string_lossy().into_owned();
    ok(&seed, &["push", "-q", &url, "HEAD:refs/heads/main"]).await;
    bare
}

struct Client {
    http: reqwest::Client,
    base: String,
    cookie: Option<String>,
}

impl Client {
    async fn send(&mut self, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
        let url = format!("{}/api/v1{path}", self.base);
        let mut req = self.http.request(method.parse().unwrap(), url);
        if let Some(c) = &self.cookie {
            req = req.header("cookie", c);
        }
        if let Some(b) = body {
            req = req.json(&b);
        }
        let resp = req.send().await.unwrap();
        if let Some(c) = resp.headers().get("set-cookie") {
            self.cookie = Some(c.to_str().unwrap().split(';').next().unwrap().to_string());
        }
        let status = resp.status().as_u16();
        let text = resp.text().await.unwrap();
        (status, serde_json::from_str(&text).unwrap_or(Value::Null))
    }
}

async fn start(tmp: &TempDir, hosts: GitHosts) -> (Node, Client) {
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
    cfg.git_hosts = hosts;
    let node = Node::start(&dir, &cfg, Some(member), ManualWall::new(T0))
        .await
        .expect("node starts");
    let mut c = Client {
        http: reqwest::Client::new(),
        base: format!("http://{}", node.http()),
        cookie: None,
    };
    let (code, _) = node.app().new_claim(true).await.unwrap();
    let (s, v) = c
        .send("POST", "/claim", Some(json!({"code": code, "name": "Ana"})))
        .await;
    assert_eq!(s, 200, "{v}");
    (node, c)
}

fn echo_route() -> Route {
    Route {
        kind: BackendKind::Echo,
        upstream: String::new(),
        secret: None,
        provider: None,
        backend: "be-test".into(),
        person: None,
        recall: None,
    }
}

/// Opens a run token with the Git route of the Azure DevOps repository, as
/// the runner path makes it: the connection's credential, looked up at each
/// call, and the branch policy asked of the host.
fn open(
    node: &Node,
    token: &str,
    run: &str,
    name: &str,
    upstream: &str,
    branch: &str,
    limits: GitLimits,
) {
    gateway::open_run(
        token,
        echo_route(),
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
        name: name.into(),
        upstream: upstream.into(),
        branch: branch.into(),
        cred: GitCred::Conn {
            host: GitHost::AzureDevops,
            acts_as: ActsAs::Owner {
                person: "p-owner".into(),
            },
            repo: format!("{PROJECT}/app"),
        },
        guard: None,
        protected: vec![],
        limits,
        mirror: None,
    };
    assert!(gateway::open_git(token, route, 0));
}

/// Every file under `dir` that holds `needle`.
fn files_with(dir: &Path, needle: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let Ok(rd) = std::fs::read_dir(dir) else {
        return out;
    };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            out.extend(files_with(&p, needle));
        } else if std::fs::read(&p)
            .map(|b| b.windows(needle.len()).any(|w| w == needle.as_bytes()))
            .unwrap_or(false)
        {
            out.push(p);
        }
    }
    out
}

#[tokio::test(flavor = "multi_thread")]
async fn an_azure_devops_repository_goes_through_the_git_route_with_the_managed_identity() {
    if !has_git() {
        eprintln!("skipped: no git");
        return;
    }
    let tmp = TempDir::new().unwrap();
    let imds = Arc::new(Imds::default());
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    imds.now.store(now, Ordering::SeqCst);
    imds.life.store(3600, Ordering::SeqCst);
    let imds_url = serve(fake_imds(imds.clone())).await;
    let ado = Arc::new(FakeAdo::default());
    let rest = serve(fake_ado_rest(ado.clone())).await;
    let root = tmp.path().join("ado");
    let bare = bare_repo(tmp.path(), &root).await;
    let git_base = serve(fake_ado_git(ado.clone(), root)).await;
    let org = format!("{rest}/acme");
    let h = GitHosts {
        ado_git: Some(git_base.clone()),
        ..hosts(&imds_url)
    };
    let (node, mut c) = start(&tmp, h.clone()).await;

    // ---- The connection: the managed identity, no token ----
    let (s, v) = c
        .send(
            "POST",
            "/git",
            Some(json!({"host": "github", "auth": "managed"})),
        )
        .await;
    assert_eq!(s, 400, "{v}");
    let (s, conn) = c
        .send(
            "POST",
            "/git",
            Some(json!({"host": "azure_devops", "auth": "managed", "org": org})),
        )
        .await;
    assert_eq!(s, 200, "{conn}");
    assert_eq!(conn["auth"], "managed");
    assert_eq!(conn["login"], "ether-node");
    assert_eq!(conn["person"], Value::Null, "a shared connection");
    let (_, list) = c.send("GET", "/git", None).await;
    assert_eq!(list[0]["auth"], "managed");
    assert!(!list.to_string().contains("mi-token"), "{list}");
    // No secret was stored for it.
    let id = conn["id"].as_str().unwrap();
    assert_eq!(node.app().secret(id).await.unwrap(), None);
    // The repositories for New project, with the bearer token.
    let (s, repos) = c.send("GET", &format!("/git/{id}/repos"), None).await;
    assert_eq!(s, 200, "{repos}");
    assert_eq!(repos[0]["full_name"], format!("{PROJECT}/app"));
    let (s, p) = c
        .send(
            "POST",
            "/projects",
            Some(
                json!({"name": "App", "host": "azure_devops", "repo": format!("{PROJECT}/app"),
                "default_branch": "main"}),
            ),
        )
        .await;
    assert_eq!(s, 200, "{p}");
    assert_eq!(p["host"], "azure_devops");

    // ---- The Git route ----
    let a = Ado::bearer(&h, &org, "");
    let name = a.route_name(&format!("{PROJECT}/app"));
    let host = rest.strip_prefix("http://").unwrap();
    assert_eq!(name, format!("{host}/acme/Web%20App/app"));
    let (upstream, _) = a.git_auth(&format!("{PROJECT}/app"), "");
    assert_eq!(upstream, format!("{git_base}/Web%20App/_git/app"));

    let token = "ado-route-test-token";
    let run = "run-ado-1";
    open(
        &node,
        token,
        run,
        &name,
        &upstream,
        BRANCH,
        GitLimits::default(),
    );
    let gw = node.gateway();
    let url = format!("http://{gw}/git/{token}/{name}.git");
    let sandbox = tmp.path().join("sandbox");
    std::fs::create_dir_all(&sandbox).unwrap();
    ok(&sandbox, &["clone", "-q", &url, "work"]).await;
    let work = sandbox.join("work");
    assert_eq!(
        std::fs::read_to_string(work.join("README.md")).unwrap(),
        "# app\n"
    );

    // Push the run branch: it reaches the host.
    std::fs::write(work.join("fix.txt"), "one\n").unwrap();
    ok(&work, &["add", "-A"]).await;
    ok(&work, &["commit", "-q", "-m", "fix"]).await;
    ok(
        &work,
        &["push", "-q", "origin", &format!("HEAD:refs/heads/{BRANCH}")],
    )
    .await;
    let head = ok(&work, &["rev-parse", "HEAD"]).await.trim().to_string();
    let (_, pushed) = git(&bare, &["rev-parse", BRANCH]).await;
    assert_eq!(pushed.trim(), head);

    // The default branch is refused with Git's report, and never sent.
    let (good, text) = git(&work, &["push", "origin", "HEAD:refs/heads/main"]).await;
    assert!(!good && text.contains("only its run branch"), "{text}");

    // Another repository of the organization is not this run's.
    let other = format!("http://{gw}/git/{token}/{host}/acme/Web%20App/other.git");
    let (good, text) = git(&sandbox, &["clone", "-q", &other, "other"]).await;
    assert!(!good, "{text}");
    // Another encoding of the same name is refused, not decoded.
    let odd = format!("http://{gw}/git/{token}/{host}/acme/Web%2520App/app.git");
    let (good, text) = git(&sandbox, &["clone", "-q", &odd, "odd"]).await;
    assert!(!good, "{text}");

    // The sandbox's clone holds no token, and no real remote.
    assert_eq!(files_with(&sandbox, "mi-token-"), Vec::<PathBuf>::new());
    let config = std::fs::read_to_string(work.join(".git").join("config")).unwrap();
    assert!(
        !config.contains(&git_base) && !config.contains("Bearer"),
        "{config}"
    );

    // A run branch under a prefix branch policy (`release/*`) is protected.
    let token2 = "ado-route-test-token-2";
    open(
        &node,
        token2,
        "run-ado-2",
        &name,
        &upstream,
        "release/2.0",
        GitLimits::default(),
    );
    let url2 = format!("http://{gw}/git/{token2}/{name}.git");
    let (good, text) = git(&work, &["push", &url2, "HEAD:refs/heads/release/2.0"]).await;
    assert!(!good && text.contains("protected branch"), "{text}");
    let (has, _) = git(&bare, &["rev-parse", "--verify", "-q", "release/2.0"]).await;
    assert!(!has, "the protected branch never reached the host");

    // A push over the size cap.
    let token3 = "ado-route-test-token-3";
    let small = GitLimits {
        max_push_bytes: 200,
        ..GitLimits::default()
    };
    open(&node, token3, "run-ado-3", &name, &upstream, BRANCH, small);
    let url3 = format!("http://{gw}/git/{token3}/{name}.git");
    std::fs::write(work.join("big.txt"), "x".repeat(10_000)).unwrap();
    ok(&work, &["add", "-A"]).await;
    ok(&work, &["commit", "-q", "-m", "big"]).await;
    let (good, text) = git(
        &work,
        &["push", &url3, &format!("HEAD:refs/heads/{BRANCH}")],
    )
    .await;
    assert!(!good, "{text}");
    gateway::finish(token3).await;
    let cap = node
        .app()
        .spaces
        .list::<GitCall>("default", Some("run-ado-3"))
        .await
        .unwrap();
    let push = cap.iter().find(|r| r.op == "push").expect("a push record");
    assert_eq!(push.status, 413, "{push:?}");
    let (_, still) = git(&bare, &["rev-parse", BRANCH]).await;
    assert_eq!(still.trim(), head, "the big push never reached the host");

    // Every call to Azure DevOps carried the managed identity token; one
    // token served them all.
    let auth = ado.auth.lock().unwrap().clone();
    assert!(!auth.is_empty());
    assert!(auth.iter().all(|a| a == "Bearer mi-token-1"), "{auth:?}");
    assert_eq!(imds.issued.load(Ordering::SeqCst), 1);

    // The audit names the calls, never the token.
    for t in [token, token2] {
        gateway::finish(t).await;
    }
    let calls = node
        .app()
        .spaces
        .list::<GitCall>("default", Some(run))
        .await
        .unwrap();
    let text = serde_json::to_string(&calls).unwrap();
    assert!(text.contains("receive-pack"), "{text}");
    assert!(!text.contains("mi-token"), "{text}");
    node.stop().await;
}
