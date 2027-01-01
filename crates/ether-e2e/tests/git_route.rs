//! The Git route: a sandbox clones and pushes through the node at
//! `/git/<run token>/<host>/<owner>/<repo>.git`, and the node adds the Git
//! credential on the way out.
//!
//! Against a fake Git host on loopback: `git http-backend` over a local bare
//! repository, which records each call and takes only the node's
//! credential. The client is the real `git`. Skipped when `git` is missing.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use axum::extract::{Request, State};
use ether::Node;
use ether_data::model::DEPLOYMENT;
use ether_data::parts::GatewayLimits;
use ether_data::parts::GitLimits;
use ether_data::types::{ActsAs, BackendKind, GitCall, GitConn, GitHost};
use ether_egress::{CredentialSource, GitConnections, Purpose, RuledSandbox};
use ether_git::hosts::GitHosts;
use ether_identity::Credentials;
use ether_mesh::node_id;
use ether_run_tokens::{self as run_tokens, Route, RunAudit};
use ether_run_tokens::{GitCred, GitRoute, Guard};
use ether_trust::{CertBody, ManualWall, Membership, OwnerKey, Spaces, TrustRoot};
use tempfile::TempDir;

use crate::test_node;

const T0: u64 = 1_800_000_000;
const SECRET: &str = "sekrit-git-token-5c1e";
const NAME: &str = "git.example/acme/app";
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
    let mut cfg = test_node::config(tmp.path().join("referee"), vec!["default".into()]);
    cfg.slots = 0;
    Node::start(&dir, &cfg, Some(member), ManualWall::new(T0))
        .await
        .expect("node starts")
}

/// `git` with no system or global config, so the computer's settings (a
/// credential helper, `insteadOf`) play no part.
async fn git(dir: &Path, args: &[&str]) -> (bool, String) {
    let empty = std::env::temp_dir().join("ether-git-route-test.gitconfig");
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

/// Bytes that do not compress, the same in every run.
fn noise(n: usize, seed: u64) -> Vec<u8> {
    let mut x = seed;
    (0..n)
        .map(|_| {
            x = x
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (x >> 33) as u8
        })
        .collect()
}

// ---- A fake Git host ----

#[derive(Default)]
struct Host {
    /// Method, path and query, and the authorization header of each call.
    calls: Mutex<Vec<(String, String)>>,
}

struct Upstream {
    /// `http://127.0.0.1:<port>`
    base: String,
    /// The bare repositories: `<root>/acme/app.git`.
    root: PathBuf,
    host: Arc<Host>,
}

impl Upstream {
    fn repo(&self) -> PathBuf {
        self.root.join("acme").join("app.git")
    }
    fn calls(&self) -> Vec<(String, String)> {
        self.host.calls.lock().unwrap().clone()
    }
    async fn head_of(&self, branch: &str) -> Option<String> {
        let (good, text) = git(&self.repo(), &["rev-parse", "--verify", "-q", branch]).await;
        good.then(|| text.trim().to_string())
    }
}

async fn fake_host(tmp: &TempDir) -> Upstream {
    let root = tmp.path().join("host");
    let bare = root.join("acme").join("app.git");
    std::fs::create_dir_all(&bare).unwrap();
    ok(&bare, &["init", "--bare", "-q", "."]).await;
    // So that a client sends push options, and the route must refuse them.
    ok(&bare, &["config", "receive.advertisePushOptions", "true"]).await;
    // The first commits: main with a file that does not compress, and a
    // protected branch.
    let seed = tmp.path().join("seed");
    std::fs::create_dir_all(&seed).unwrap();
    ok(&seed, &["init", "-q", "."]).await;
    std::fs::write(seed.join("README.md"), "# app\n").unwrap();
    std::fs::write(seed.join("blob.bin"), noise(50_000, 1)).unwrap();
    ok(&seed, &["add", "-A"]).await;
    ok(&seed, &["commit", "-q", "-m", "first"]).await;
    let url = bare.to_string_lossy().into_owned();
    ok(&seed, &["push", "-q", &url, "HEAD:refs/heads/main"]).await;
    ok(&seed, &["push", "-q", &url, "HEAD:refs/heads/release"]).await;

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let host = Arc::new(Host::default());
    let served = root.clone();
    let app = axum::Router::new()
        .fallback(move |State(host): State<Arc<Host>>, req: Request| {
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
                host.calls.lock().unwrap().push((what, auth.clone()));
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
        .with_state(host.clone());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    Upstream { base, root, host }
}

fn echo_route() -> Route {
    Route {
        kind: BackendKind::Echo,
        upstream: String::new(),
        secret: None,
        provider: None,
        backend: "be-test".into(),
        person: None,
        azure: None,
        recall: None,
    }
}

fn git_route(up: &Upstream, limits: GitLimits, mirror: Option<PathBuf>) -> GitRoute {
    GitRoute {
        epoch: 3,
        name: NAME.into(),
        upstream: format!("{}/acme/app.git", up.base),
        public: None,
        branch: BRANCH.into(),
        read_only: false,
        cred: GitCred::Header(cred()),
        guard: Some(Guard {
            default_branch: "main".into(),
            protected: vec!["release".into()],
        }),
        protected: vec![],
        limits,
        mirror,
    }
}

fn open(node: &Node, token: &str, run: &str, route: GitRoute) {
    run_tokens::open_run(
        token,
        echo_route(),
        GatewayLimits::default(),
        RunAudit {
            core: node.app().core.clone(),
            space: "default".into(),
            run: run.into(),
            calls: 0,
        },
    );
    assert!(run_tokens::open_git(token, route, 0));
}

async fn audit(node: &Node, run: &str) -> Vec<GitCall> {
    node.app()
        .spaces
        .first::<GitCall>("default", Some(run))
        .await
        .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_sandbox_clones_and_pushes_only_its_run_branch_through_the_node() {
    if !has_git() {
        eprintln!("skipped: no git");
        return;
    }
    let tmp = TempDir::new().unwrap();
    let node = start(&tmp).await;
    let up = fake_host(&tmp).await;
    let token = "git-route-test-token";
    let run = "run-git-1";
    open(
        &node,
        token,
        run,
        git_route(&up, GitLimits::default(), None),
    );
    let gw = node.gateway();
    let url = format!("http://{gw}/git/{token}/{NAME}.git");
    let sandbox = tmp.path().join("sandbox");
    std::fs::create_dir_all(&sandbox).unwrap();

    // The main listener has no Git route, with a live token too.
    let main = format!(
        "http://{}/git/{token}/{NAME}.git/info/refs?service=git-upload-pack",
        node.http()
    );
    assert_eq!(reqwest::get(&main).await.unwrap().status(), 404);

    // Clone through the route.
    ok(&sandbox, &["clone", "-q", &url, "work"]).await;
    let work = sandbox.join("work");
    assert_eq!(
        std::fs::read_to_string(work.join("README.md")).unwrap(),
        "# app\n"
    );
    // The sandbox holds no credential and no real remote.
    let config = std::fs::read_to_string(work.join(".git").join("config")).unwrap();
    assert!(config.contains(&url), "{config}");
    assert!(!config.contains(&up.base), "{config}");
    assert!(
        !config.contains("Basic") && !config.contains(SECRET),
        "{config}"
    );

    // Push the run branch: it reaches the host.
    std::fs::write(work.join("fix.txt"), "one\n").unwrap();
    ok(&work, &["add", "-A"]).await;
    ok(&work, &["commit", "-q", "-m", "fix"]).await;
    ok(&work, &["checkout", "-q", "-b", BRANCH]).await;
    ok(
        &work,
        &["push", "-q", "origin", &format!("HEAD:refs/heads/{BRANCH}")],
    )
    .await;
    let first = ok(&work, &["rev-parse", "HEAD"]).await.trim().to_string();
    assert_eq!(up.head_of(BRANCH).await.as_deref(), Some(first.as_str()));

    // A forced update of the run branch (an agent's rebase), with a lease.
    ok(&work, &["commit", "-q", "--amend", "-m", "fix, again"]).await;
    let second = ok(&work, &["rev-parse", "HEAD"]).await.trim().to_string();
    ok(
        &work,
        &[
            "push",
            "-q",
            &format!("--force-with-lease=refs/heads/{BRANCH}:{first}"),
            "origin",
            &format!("HEAD:refs/heads/{BRANCH}"),
        ],
    )
    .await;
    assert_eq!(up.head_of(BRANCH).await.as_deref(), Some(second.as_str()));

    // Refused, with Git's own report, and never sent to the host: the
    // default branch, a protected branch, another branch, a tag, a delete,
    // two refs at once, push options.
    let main_before = up.head_of("main").await;
    let pushes_before = up
        .calls()
        .iter()
        .filter(|c| c.0.starts_with("POST") && c.0.ends_with("git-receive-pack"))
        .count();
    ok(&work, &["tag", "v1"]).await;
    for (args, why) in [
        (
            vec!["push", "origin", "HEAD:refs/heads/main"],
            "only its run branch",
        ),
        (
            vec!["push", "--force", "origin", "HEAD:refs/heads/main"],
            "only its run branch",
        ),
        (
            vec!["push", "origin", "HEAD:refs/heads/release"],
            "only its run branch",
        ),
        (
            vec!["push", "origin", "HEAD:refs/heads/other"],
            "only its run branch",
        ),
        (vec!["push", "origin", "v1"], "tags"),
        (
            vec!["push", "origin", &format!(":refs/heads/{BRANCH}")],
            "delete",
        ),
        (
            vec!["push", "origin", "HEAD:refs/heads/a", "HEAD:refs/heads/b"],
            "one ref",
        ),
    ] {
        let (good, text) = git(&work, &args).await;
        assert!(!good, "{args:?} went through: {text}");
        assert!(text.contains("remote rejected"), "{args:?}: {text}");
        assert!(text.contains(why), "{args:?}: {text}");
    }
    // Push options, on a new commit (else Git has nothing to send).
    std::fs::write(work.join("fix.txt"), "two\n").unwrap();
    ok(&work, &["commit", "-q", "-am", "more"]).await;
    let (good, text) = git(
        &work,
        &[
            "push",
            "-o",
            "ci.skip",
            "origin",
            &format!("HEAD:refs/heads/{BRANCH}"),
        ],
    )
    .await;
    assert!(!good, "{text}");
    assert!(text.contains("push options"), "{text}");
    assert_eq!(up.head_of("main").await, main_before);
    assert_eq!(up.head_of("other").await, None);
    assert_eq!(up.head_of("v1").await, None);
    assert_eq!(up.head_of(BRANCH).await.as_deref(), Some(second.as_str()));
    let pushes_after = up
        .calls()
        .iter()
        .filter(|c| c.0.starts_with("POST") && c.0.ends_with("git-receive-pack"))
        .count();
    assert_eq!(pushes_before, pushes_after, "{:?}", up.calls());

    // Another repository of the same host: 404, nothing reaches the host.
    let other = format!("http://{gw}/git/{token}/git.example/acme/other.git");
    let (good, _) = git(&sandbox, &["ls-remote", &other]).await;
    assert!(!good);
    let other_host = format!("http://{gw}/git/{token}/elsewhere.example/acme/app.git");
    let (good, _) = git(&sandbox, &["ls-remote", &other_host]).await;
    assert!(!good);
    assert!(!up.calls().iter().any(|c| c.0.contains("other")));

    // The credential: every call that reached the host has the node's, and
    // the sandbox's own authorization is dropped. The answer carries no
    // credential back.
    let r = reqwest::Client::new()
        .get(format!("{url}/info/refs?service=git-upload-pack"))
        .header("authorization", "Basic c2FuZGJveDpqdW5r")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    for (k, v) in r.headers() {
        let v = v.to_str().unwrap_or_default();
        assert!(!v.contains(SECRET) && !v.contains(&cred()), "{k}: {v}");
        assert_ne!(k.as_str(), "www-authenticate");
    }
    let body = r.text().await.unwrap();
    assert!(!body.contains(SECRET));
    let calls = up.calls();
    assert!(calls.len() >= 6, "{calls:?}");
    for (what, auth) in &calls {
        assert_eq!(auth, &cred(), "{what}");
    }

    // An unknown token is a 404, not a credential prompt.
    let r = reqwest::get(format!(
        "http://{gw}/git/not-a-token/{NAME}.git/info/refs?service=git-upload-pack"
    ))
    .await
    .unwrap();
    assert_eq!(r.status(), 404);

    // One audit record per call, with the refs of a push, and no secret,
    // token or body.
    run_tokens::finish(token).await;
    let recs = audit(&node, run).await;
    let seqs: Vec<u64> = recs.iter().map(|r| r.seq).collect();
    assert_eq!(seqs, (1..=recs.len() as u64).collect::<Vec<_>>());
    assert!(recs.iter().all(|r| r.epoch == 3 && r.repo == NAME));
    let pushes: Vec<&GitCall> = recs.iter().filter(|r| r.op == "push").collect();
    let ok_pushes: Vec<&&GitCall> = pushes
        .iter()
        .filter(|r| r.result.contains(&format!("ok refs/heads/{BRANCH}")))
        .collect();
    assert_eq!(ok_pushes.len(), 2, "{pushes:#?}");
    assert_eq!(
        ok_pushes[1].refs,
        vec![format!("{first} {second} refs/heads/{BRANCH}")]
    );
    assert!(ok_pushes.iter().all(|r| r.bytes_in > 0 && r.bytes_out > 0));
    let refused: Vec<&&GitCall> = pushes
        .iter()
        .filter(|r| r.result.starts_with("refused:"))
        .collect();
    assert_eq!(refused.len(), 8, "{pushes:#?}");
    assert!(
        refused
            .iter()
            .any(|r| r.refs[0].ends_with(" refs/heads/main"))
    );
    assert!(recs.iter().any(|r| r.op == "fetch" && r.bytes_out > 50_000));
    assert!(recs.iter().any(|r| r.op == "other" && r.status == 404));
    let raw = serde_json::to_string(&recs).unwrap();
    for leak in [SECRET, token, "Basic", "authorization", &up.base] {
        assert!(!raw.contains(leak), "{leak} in {raw}");
    }
    // The audit API of the run shows them.
    // (`GET /s/{space}/runs/{id}/gateway`, field `git`, is checked by type.)

    // The token is gone.
    let (good, _) = git(&sandbox, &["ls-remote", &url]).await;
    assert!(!good);
    node.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_push_or_a_fetch_over_its_cap_fails() {
    if !has_git() {
        eprintln!("skipped: no git");
        return;
    }
    let tmp = TempDir::new().unwrap();
    let node = start(&tmp).await;
    let up = fake_host(&tmp).await;
    let gw = node.gateway();
    let sandbox = tmp.path().join("sandbox");
    std::fs::create_dir_all(&sandbox).unwrap();

    // A push over 20,000 bytes: 413, nothing reaches the host's branch.
    let token = "git-route-cap-token";
    open(
        &node,
        token,
        "run-git-cap",
        git_route(
            &up,
            GitLimits {
                max_push_bytes: 20_000,
                ..GitLimits::default()
            },
            None,
        ),
    );
    let url = format!("http://{gw}/git/{token}/{NAME}.git");
    ok(&sandbox, &["clone", "-q", &url, "work"]).await;
    let work = sandbox.join("work");
    std::fs::write(work.join("big.bin"), noise(100_000, 2)).unwrap();
    ok(&work, &["add", "-A"]).await;
    ok(&work, &["commit", "-q", "-m", "big"]).await;
    let (good, text) = git(
        &work,
        &["push", "origin", &format!("HEAD:refs/heads/{BRANCH}")],
    )
    .await;
    assert!(!good, "{text}");
    assert_eq!(up.head_of(BRANCH).await, None);
    run_tokens::finish(token).await;
    let recs = audit(&node, "run-git-cap").await;
    let push = recs.iter().find(|r| r.op == "push").expect("a push record");
    assert_eq!(push.status, 413, "{push:?}");
    assert!(push.result.contains("max_push_bytes"), "{push:?}");

    // A fetch answer over 10,000 bytes is cut: the clone fails.
    let token = "git-route-fetch-cap-token";
    open(
        &node,
        token,
        "run-git-fetch-cap",
        git_route(
            &up,
            GitLimits {
                max_fetch_bytes: 10_000,
                ..GitLimits::default()
            },
            None,
        ),
    );
    let url = format!("http://{gw}/git/{token}/{NAME}.git");
    let (good, text) = git(&sandbox, &["clone", "-q", &url, "cut"]).await;
    assert!(!good, "{text}");
    run_tokens::finish(token).await;
    let recs = audit(&node, "run-git-fetch-cap").await;
    assert!(
        recs.iter()
            .any(|r| r.op == "fetch" && r.result.contains("max_fetch_bytes")),
        "{recs:#?}"
    );
    node.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_helper_reads_its_repository_and_pushes_nothing() {
    if !has_git() {
        eprintln!("skipped: no git");
        return;
    }
    let tmp = TempDir::new().unwrap();
    let node = start(&tmp).await;
    let up = fake_host(&tmp).await;
    let sandbox = tmp.path().join("sandbox");
    std::fs::create_dir_all(&sandbox).unwrap();
    let token = "git-route-helper-token";
    let route = GitRoute {
        read_only: true,
        ..git_route(&up, GitLimits::default(), None)
    };
    open(&node, token, "run-helper", route);
    let url = format!("http://{}/git/{token}/{NAME}.git", node.gateway());
    ok(&sandbox, &["clone", "-q", &url, "work"]).await;
    let work = sandbox.join("work");
    std::fs::write(work.join("a.txt"), "a\n").unwrap();
    ok(&work, &["add", "-A"]).await;
    ok(&work, &["commit", "-q", "-m", "A change"]).await;
    // Not even the branch that its run names.
    let to = format!("HEAD:refs/heads/{BRANCH}");
    let (good, text) = git(&work, &["push", "origin", &to]).await;
    assert!(!good, "{text}");
    assert_eq!(up.head_of(BRANCH).await, None);
    run_tokens::finish(token).await;
    let recs = audit(&node, "run-helper").await;
    let push = recs.iter().find(|r| r.op == "push").expect("a push record");
    assert!(push.result.contains("helps another one"), "{push:?}");
    node.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn with_the_mirror_cache_fetches_come_from_the_node() {
    if !has_git() {
        eprintln!("skipped: no git");
        return;
    }
    let tmp = TempDir::new().unwrap();
    let node = start(&tmp).await;
    let up = fake_host(&tmp).await;
    let gw = node.gateway();
    let mirror = tmp.path().join("mirror");
    let sandbox = tmp.path().join("sandbox");
    std::fs::create_dir_all(&sandbox).unwrap();

    let token = "git-route-mirror-token";
    open(
        &node,
        token,
        "run-git-mirror",
        git_route(&up, GitLimits::default(), Some(mirror.clone())),
    );
    let url = format!("http://{gw}/git/{token}/{NAME}.git");
    ok(&sandbox, &["clone", "-q", &url, "work"]).await;
    let work = sandbox.join("work");
    assert_eq!(
        std::fs::read_to_string(work.join("README.md")).unwrap(),
        "# app\n"
    );
    // The mirror is a bare repository with the host's branches and HEAD.
    let dir = mirror.join(ether_egress::mirror_name(NAME));
    assert!(dir.join("HEAD").exists());
    let heads = ok(&dir, &["for-each-ref", "--format=%(refname)"]).await;
    assert!(
        heads.contains("refs/heads/main") && heads.contains("refs/heads/release"),
        "{heads}"
    );
    // The sandbox's own upload-pack went to the mirror: the host saw only
    // the node's fetch (with the node's credential), no call of the clone.
    for (what, auth) in up.calls() {
        assert_eq!(auth, cred(), "{what}");
    }

    // A partial clone from the mirror.
    ok(
        &sandbox,
        &["clone", "-q", "--filter=blob:none", &url, "partial"],
    )
    .await;
    assert!(sandbox.join("partial").join("blob.bin").exists());

    // A push still goes to the host, under the same policy.
    std::fs::write(work.join("fix.txt"), "one\n").unwrap();
    ok(&work, &["add", "-A"]).await;
    ok(&work, &["commit", "-q", "-m", "fix"]).await;
    ok(
        &work,
        &["push", "-q", "origin", &format!("HEAD:refs/heads/{BRANCH}")],
    )
    .await;
    let head = ok(&work, &["rev-parse", "HEAD"]).await.trim().to_string();
    assert_eq!(up.head_of(BRANCH).await.as_deref(), Some(head.as_str()));
    let (good, text) = git(&work, &["push", "origin", "HEAD:refs/heads/main"]).await;
    assert!(!good && text.contains("remote rejected"), "{text}");

    // The next fetch brings the new branch into the mirror.
    ok(&work, &["fetch", "-q", "origin"]).await;
    let heads = ok(&dir, &["for-each-ref", "--format=%(refname)"]).await;
    assert!(heads.contains(&format!("refs/heads/{BRANCH}")), "{heads}");
    run_tokens::finish(token).await;
    node.stop().await;
}

/// A run with two repositories: each push goes to its own, on the run branch
/// only; a repository outside the list is not there.
#[tokio::test(flavor = "multi_thread")]
async fn a_run_reaches_each_repository_of_its_list_and_no_other() {
    if !has_git() {
        eprintln!("skipped: no git");
        return;
    }
    let tmp = TempDir::new().unwrap();
    let node = start(&tmp).await;
    let up = fake_host(&tmp).await;
    let bare = |name: &str| up.root.join("acme").join(format!("{name}.git"));
    for name in ["site", "other"] {
        let (from, to) = (up.repo(), bare(name));
        let (from, to) = (from.to_string_lossy(), to.to_string_lossy());
        ok(tmp.path(), &["clone", "-q", "--bare", &from, &to]).await;
    }
    let token = "git-route-list-token";
    run_tokens::open_run(
        token,
        echo_route(),
        GatewayLimits::default(),
        RunAudit {
            core: node.app().core.clone(),
            space: "default".into(),
            run: "run-git-list".into(),
            calls: 0,
        },
    );
    let routes = ["app", "site"].map(|name| GitRoute {
        name: format!("git.example/acme/{name}"),
        upstream: format!("{}/acme/{name}.git", up.base),
        ..git_route(&up, GitLimits::default(), None)
    });
    assert!(run_tokens::open_gits(token, routes.into(), 0));

    let url = |name: &str| {
        let gw = node.gateway();
        format!("http://{gw}/git/{token}/git.example/acme/{name}.git")
    };
    let sandbox = tmp.path().join("sandbox");
    std::fs::create_dir_all(&sandbox).unwrap();
    let push = format!("HEAD:refs/heads/{BRANCH}");
    for name in ["app", "site"] {
        ok(&sandbox, &["clone", "-q", &url(name), name]).await;
        let work = sandbox.join(name);
        std::fs::write(work.join("fix.txt"), name).unwrap();
        ok(&work, &["add", "-A"]).await;
        ok(&work, &["commit", "-q", "-m", name]).await;
        ok(&work, &["push", "-q", "origin", &push]).await;
        let (good, text) = git(&work, &["push", "origin", "HEAD:refs/heads/main"]).await;
        assert!(!good && text.contains("only its run branch"), "{text}");
        let subject = ok(&bare(name), &["log", "-1", "--format=%s", BRANCH]).await;
        assert_eq!(subject.trim(), name);
    }
    // Outside the list: no read and no push, and nothing reaches the host.
    let work = sandbox.join("app");
    let (good, _) = git(&work, &["push", &url("other"), &push]).await;
    assert!(!good);
    let (good, _) = git(&work, &["ls-remote", &url("other")]).await;
    assert!(!good);
    assert!(!up.calls().iter().any(|c| c.0.contains("other")));
    let (there, _) = git(&bare("other"), &["rev-parse", "--verify", "-q", BRANCH]).await;
    assert!(!there);
    run_tokens::finish(token).await;
    node.stop().await;
}

/// The credential of a Git host is for the hosts of that service alone.
#[tokio::test]
async fn the_git_connections_give_no_credential_for_another_host() {
    let core = ether_testkit::core("git-route-hosts").await;
    let conn: GitConn = serde_json::from_value(serde_json::json!({
        "id": "conn-hosts", "host": "github", "auth": "pat", "login": "builder", "org": null,
        "person": null, "app_id": null, "installation_id": null, "account": null,
        "owners": [{"name": "acme"}], "ended": false, "created": 1,
    }))
    .unwrap();
    core.spaces.put(DEPLOYMENT, &conn).await.unwrap();
    core.set_secret("conn-hosts", "pat-hosts").await.unwrap();
    let who = ActsAs::Agent {
        agent: "ag-hosts".into(),
    };
    ether_identity::sandbox::bind(&core, "sb-hosts", "default", "run-hosts", &who)
        .await
        .unwrap();
    let credentials = Credentials::new(core.clone(), GitHosts::default(), None, true);
    let source = GitConnections { credentials };
    let own = RuledSandbox {
        sandbox: "sb-hosts".into(),
        git_host: GitHost::Github,
        repo: "acme/app".into(),
    };
    for purpose in [Purpose::Git, Purpose::Rest] {
        for (host, has) in [
            ("github.com", true),
            ("api.github.com", true),
            ("dev.azure.com", false),
            ("acme.visualstudio.com", false),
            ("github.com.example.com", false),
            ("packages.example.com", false),
        ] {
            let c = source.credential(&own, host, purpose).await.unwrap();
            assert_eq!(c.is_some(), has, "{host} {purpose:?}");
        }
    }
}
