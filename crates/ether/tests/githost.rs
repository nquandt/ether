//! V1 Git host proof: the PR loop on GitHub and on Azure DevOps.
//!
//! Each test starts one node with a fake Git host: a small HTTP server in the
//! test with the REST calls that the adapter makes, and a bare repository
//! that the node clones and pushes to over `file://`. A thread of a project
//! runs with the `echo` model, which writes `ether-notes.md` with the first
//! line of its prompt. Then the loop, step by step:
//!
//! 1. The run pushes a branch and opens one PR.
//! 2. A failed check (GitHub) or build status (Azure DevOps) starts a fix
//!    run in the same thread; it pushes a second commit to the same PR.
//! 3. A passed check shows `passed` on the PR card.
//! 4. A review comment (a PR thread on Azure DevOps) reaches a new run in
//!    the same thread, which pushes a third commit. Comments of bots, of
//!    Ether's own account and system comments do not.
//! 5. The review decision (reviews on GitHub, votes on Azure DevOps) shows
//!    on the PR card: changes requested, then approved.
//!
//! The runs need Pi (the harness), so the tests run only when
//! `ETHER_TEST_PI` is set: `ETHER_TEST_PI=1 cargo test --test githost`.
//! They need no Docker, no model account and no network. The waits poll the
//! thread through the API; their time limit is a guard only.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::Router;
use axum::extract::{Json, Path as UrlPath, Query, State};
use axum::routing::get;
use ether::harness::SandboxKind;
use ether::{GitHosts, NetworkKind, Node, NodeConfig};
use ether_mesh::node_id;
use ether_trust::{CertBody, ManualWall, Membership, OwnerKey, Spaces, TrustRoot};
use reqwest::StatusCode;
use serde_json::{Value, json};
use tempfile::TempDir;

const T0: u64 = 1_800_000_000;
/// A guard only: no wait in these tests should come near it.
const GUARD: Duration = Duration::from_secs(180);
const REVIEW: &str = "Say which round this is.";

fn pi_enabled() -> bool {
    let on = std::env::var_os("ETHER_TEST_PI").is_some_and(|v| !v.is_empty() && v != "0");
    if !on {
        eprintln!("skipped: set ETHER_TEST_PI=1 to run the Git host proof (it needs Pi)");
    }
    on
}

// ---- The API client ----

struct Client {
    http: reqwest::Client,
    base: String,
    cookie: Option<String>,
}

impl Client {
    async fn send(&mut self, method: &str, path: &str, body: Option<Value>) -> (StatusCode, Value) {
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
            let c = c.to_str().unwrap();
            self.cookie = Some(c.split(';').next().unwrap().to_string());
        }
        let status = resp.status();
        let text = resp.text().await.unwrap();
        (status, serde_json::from_str(&text).unwrap_or(Value::Null))
    }

    async fn ok(&mut self, method: &str, path: &str, body: Value) -> Value {
        let (s, v) = self.send(method, path, Some(body)).await;
        assert_eq!(s, StatusCode::OK, "{method} {path}: {v}");
        v
    }

    /// Polls `path` until `ok` holds. The time limit is only a guard.
    async fn wait(&mut self, what: &str, path: &str, ok: impl Fn(&Value) -> bool) -> Value {
        let end = Instant::now() + GUARD;
        loop {
            let (s, v) = self.send("GET", path, None).await;
            if s == StatusCode::OK && ok(&v) {
                return v;
            }
            assert!(Instant::now() < end, "no {what}: {s} {v:#}");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
}

// ---- Git ----

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .expect("git runs");
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn file_url(p: &Path) -> String {
    let s = p.to_string_lossy().replace('\\', "/");
    if s.starts_with('/') {
        format!("file://{s}")
    } else {
        format!("file:///{s}")
    }
}

/// A bare repository at `bare` with one commit on `main`.
fn bare_repo(tmp: &Path, bare: &Path) {
    std::fs::create_dir_all(bare).unwrap();
    git(bare, &["init", "-q", "--bare"]);
    git(bare, &["symbolic-ref", "HEAD", "refs/heads/main"]);
    let seed = tmp.join("seed");
    std::fs::create_dir_all(&seed).unwrap();
    git(&seed, &["init", "-q"]);
    std::fs::write(seed.join("README.md"), "# App\n").unwrap();
    git(&seed, &["add", "-A"]);
    git(
        &seed,
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "-q",
            "-m",
            "First",
        ],
    );
    git(
        &seed,
        &["push", "-q", &file_url(bare), "HEAD:refs/heads/main"],
    );
}

/// The head of a branch, or none.
fn head_of(bare: &Path, branch: &str) -> Option<String> {
    let out = Command::new("git")
        .args([
            "rev-parse",
            "--verify",
            "-q",
            &format!("refs/heads/{branch}"),
        ])
        .current_dir(bare)
        .output()
        .unwrap();
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// The commits of a branch over `main`, oldest first.
fn commits(bare: &Path, branch: &str) -> Vec<String> {
    let out = git(
        bare,
        &[
            "rev-list",
            "--reverse",
            &format!("refs/heads/main..refs/heads/{branch}"),
        ],
    );
    out.lines().map(String::from).collect()
}

// ---- Fake GitHub ----

/// A PR of a fake host: (number, head branch, base branch, title).
type Pr = (u64, String, String, String);

#[derive(Default)]
struct Gh {
    bare: PathBuf,
    pulls: Vec<Pr>,
    checks: HashMap<String, Vec<Value>>,
    comments: Vec<Value>,
    reviews: Vec<Value>,
    issue_comments: Vec<Value>,
}

type GhS = Arc<Mutex<Gh>>;

fn gh_pull(g: &Gh, p: &Pr) -> Value {
    json!({
        "number": p.0,
        "html_url": format!("https://github.example/team/app/pull/{}", p.0),
        "title": p.3,
        "state": "open",
        "merged_at": null,
        "head": {"sha": head_of(&g.bare, &p.1).unwrap_or_default(), "ref": p.1},
        "base": {"ref": p.2},
    })
}

fn fake_github(state: GhS) -> Router {
    async fn user() -> Json<Value> {
        Json(json!({"login": "ether-bot", "id": 7, "name": "Ether Bot"}))
    }
    async fn repo() -> Json<Value> {
        Json(json!({"default_branch": "main"}))
    }
    async fn list_pulls(
        State(s): State<GhS>,
        Query(q): Query<HashMap<String, String>>,
    ) -> Json<Value> {
        let g = s.lock().unwrap();
        assert_eq!(q["state"], "all");
        let (owner, head) = q["head"].split_once(':').unwrap();
        assert_eq!(owner, "team");
        let list: Vec<Value> = g
            .pulls
            .iter()
            .filter(|p| p.1 == head)
            .map(|p| gh_pull(&g, p))
            .collect();
        Json(json!(list))
    }
    async fn open_pull(State(s): State<GhS>, Json(b): Json<Value>) -> Json<Value> {
        let mut g = s.lock().unwrap();
        let p = (
            g.pulls.len() as u64 + 1,
            b["head"].as_str().unwrap().to_string(),
            b["base"].as_str().unwrap().to_string(),
            b["title"].as_str().unwrap().to_string(),
        );
        g.pulls.push(p.clone());
        Json(gh_pull(&g, &p))
    }
    async fn pull(
        State(s): State<GhS>,
        UrlPath((_, _, n)): UrlPath<(String, String, u64)>,
    ) -> Json<Value> {
        let g = s.lock().unwrap();
        let p = g.pulls.iter().find(|p| p.0 == n).unwrap();
        Json(gh_pull(&g, p))
    }
    async fn check_runs(
        State(s): State<GhS>,
        UrlPath((_, _, sha)): UrlPath<(String, String, String)>,
    ) -> Json<Value> {
        let g = s.lock().unwrap();
        let list = g.checks.get(&sha).cloned().unwrap_or_default();
        Json(json!({"total_count": list.len(), "check_runs": list}))
    }
    async fn comments(State(s): State<GhS>) -> Json<Value> {
        Json(json!(s.lock().unwrap().comments))
    }
    async fn reviews(State(s): State<GhS>) -> Json<Value> {
        Json(json!(s.lock().unwrap().reviews))
    }
    async fn issue_comments(State(s): State<GhS>) -> Json<Value> {
        Json(json!(s.lock().unwrap().issue_comments))
    }
    Router::new()
        .route("/user", get(user))
        .route("/repos/{o}/{r}", get(repo))
        .route("/repos/{o}/{r}/pulls", get(list_pulls).post(open_pull))
        .route("/repos/{o}/{r}/pulls/{n}", get(pull))
        .route("/repos/{o}/{r}/commits/{sha}/check-runs", get(check_runs))
        .route("/repos/{o}/{r}/pulls/{n}/comments", get(comments))
        .route("/repos/{o}/{r}/pulls/{n}/reviews", get(reviews))
        .route("/repos/{o}/{r}/issues/{n}/comments", get(issue_comments))
        .with_state(state)
}

// ---- Fake Azure DevOps ----

#[derive(Default)]
struct Ado {
    bare: PathBuf,
    pulls: Vec<Pr>,
    statuses: Vec<Value>,
    threads: Vec<Value>,
    reviewers: Vec<Value>,
}

type AdoS = Arc<Mutex<Ado>>;

fn ado_pull(a: &Ado, p: &Pr) -> Value {
    json!({
        "pullRequestId": p.0,
        "title": p.3,
        "status": "active",
        "sourceRefName": format!("refs/heads/{}", p.1),
        "targetRefName": format!("refs/heads/{}", p.2),
        "lastMergeSourceCommit": {"commitId": head_of(&a.bare, &p.1).unwrap_or_default()},
    })
}

fn fake_ado(state: AdoS) -> Router {
    async fn connection() -> Json<Value> {
        Json(json!({"authenticatedUser": {"providerDisplayName": "Ether Bot"}}))
    }
    async fn list_pulls(
        State(s): State<AdoS>,
        Query(q): Query<HashMap<String, String>>,
    ) -> Json<Value> {
        let a = s.lock().unwrap();
        assert_eq!(q["searchCriteria.status"], "all");
        assert_eq!(q["api-version"], "7.1");
        let source = q["searchCriteria.sourceRefName"].clone();
        let list: Vec<Value> = a
            .pulls
            .iter()
            .filter(|p| format!("refs/heads/{}", p.1) == source)
            .map(|p| ado_pull(&a, p))
            .collect();
        Json(json!({"count": list.len(), "value": list}))
    }
    async fn open_pull(State(s): State<AdoS>, Json(b): Json<Value>) -> Json<Value> {
        let mut a = s.lock().unwrap();
        let strip = |v: &Value| {
            v.as_str()
                .unwrap()
                .strip_prefix("refs/heads/")
                .unwrap()
                .to_string()
        };
        let p = (
            a.pulls.len() as u64 + 1,
            strip(&b["sourceRefName"]),
            strip(&b["targetRefName"]),
            b["title"].as_str().unwrap().to_string(),
        );
        a.pulls.push(p.clone());
        Json(ado_pull(&a, &p))
    }
    async fn pull(
        State(s): State<AdoS>,
        UrlPath((_, _, n)): UrlPath<(String, String, u64)>,
    ) -> Json<Value> {
        let a = s.lock().unwrap();
        let p = a.pulls.iter().find(|p| p.0 == n).unwrap();
        Json(ado_pull(&a, p))
    }
    /// One iteration per push: here, per commit over `main`.
    async fn iterations(
        State(s): State<AdoS>,
        UrlPath((_, _, n)): UrlPath<(String, String, u64)>,
    ) -> Json<Value> {
        let a = s.lock().unwrap();
        let p = a.pulls.iter().find(|p| p.0 == n).unwrap();
        let list: Vec<Value> = (1..=commits(&a.bare, &p.1).len())
            .map(|i| json!({"id": i}))
            .collect();
        Json(json!({"count": list.len(), "value": list}))
    }
    async fn statuses(State(s): State<AdoS>) -> Json<Value> {
        let a = s.lock().unwrap();
        Json(json!({"count": a.statuses.len(), "value": a.statuses}))
    }
    async fn threads(State(s): State<AdoS>) -> Json<Value> {
        let a = s.lock().unwrap();
        Json(json!({"count": a.threads.len(), "value": a.threads}))
    }
    async fn reviewers(State(s): State<AdoS>) -> Json<Value> {
        let a = s.lock().unwrap();
        Json(json!({"count": a.reviewers.len(), "value": a.reviewers}))
    }
    const PRS: &str = "/org/{p}/_apis/git/repositories/{r}/pullrequests";
    Router::new()
        .route("/org/_apis/connectionData", get(connection))
        .route(PRS, get(list_pulls).post(open_pull))
        .route(&format!("{PRS}/{{n}}"), get(pull))
        .route(&format!("{PRS}/{{n}}/iterations"), get(iterations))
        .route(&format!("{PRS}/{{n}}/statuses"), get(statuses))
        .route(&format!("{PRS}/{{n}}/threads"), get(threads))
        .route(&format!("{PRS}/{{n}}/reviewers"), get(reviewers))
        .with_state(state)
}

// ---- The host under test ----

enum Fake {
    Github(GhS),
    Ado(AdoS),
}

impl Fake {
    fn bare(&self) -> PathBuf {
        match self {
            Fake::Github(s) => s.lock().unwrap().bare.clone(),
            Fake::Ado(s) => s.lock().unwrap().bare.clone(),
        }
    }

    /// The PRs as (number, head branch, base branch).
    fn pulls(&self) -> Vec<(u64, String, String)> {
        let list = match self {
            Fake::Github(s) => s.lock().unwrap().pulls.clone(),
            Fake::Ado(s) => s.lock().unwrap().pulls.clone(),
        };
        list.into_iter().map(|p| (p.0, p.1, p.2)).collect()
    }

    /// CI fails on the head of the branch.
    fn fail_ci(&self, branch: &str) {
        match self {
            Fake::Github(s) => {
                let mut g = s.lock().unwrap();
                let sha = head_of(&g.bare, branch).unwrap();
                g.checks.insert(
                    sha,
                    vec![
                        json!({"name": "lint", "status": "completed", "conclusion": "success"}),
                        json!({"name": "build", "status": "completed", "conclusion": "failure",
                               "html_url": "https://github.example/team/app/runs/1",
                               "output": {"summary": "2 tests failed", "text": "test notes ... FAILED"}}),
                    ],
                );
            }
            Fake::Ado(s) => {
                let mut a = s.lock().unwrap();
                let it = commits(&a.bare, branch).len();
                let id = a.statuses.len() + 1;
                // The pipeline posts pending, then failed.
                a.statuses
                    .push(json!({"id": id, "iterationId": it, "state": "pending",
                    "context": {"genre": "ci", "name": "build"}}));
                a.statuses
                    .push(json!({"id": id + 1, "iterationId": it, "state": "failed",
                    "description": "2 tests failed", "targetUrl": "https://ado.example/build/1",
                    "context": {"genre": "ci", "name": "build"}}));
            }
        }
    }

    /// CI passes on the head of the branch.
    fn pass_ci(&self, branch: &str) {
        match self {
            Fake::Github(s) => {
                let mut g = s.lock().unwrap();
                let sha = head_of(&g.bare, branch).unwrap();
                g.checks.insert(
                    sha,
                    vec![
                        json!({"name": "lint", "status": "completed", "conclusion": "success"}),
                        json!({"name": "build", "status": "completed", "conclusion": "success"}),
                    ],
                );
            }
            Fake::Ado(s) => {
                let mut a = s.lock().unwrap();
                let it = commits(&a.bare, branch).len();
                let id = a.statuses.len() + 1;
                a.statuses
                    .push(json!({"id": id, "iterationId": it, "state": "succeeded",
                    "context": {"genre": "ci", "name": "build"}}));
            }
        }
    }

    /// A reviewer comments on a line; a bot, Ether's own account and the
    /// host itself comment too.
    fn review_comment(&self) {
        match self {
            Fake::Github(s) => {
                let mut g = s.lock().unwrap();
                g.comments
                    .push(json!({"id": 101, "body": REVIEW, "path": "ether-notes.md",
                    "line": 1, "user": {"login": "rev", "type": "User"}}));
                g.issue_comments
                    .push(json!({"id": 102, "body": "Coverage: 80%",
                    "user": {"login": "coverage-bot", "type": "Bot"}}));
                g.issue_comments
                    .push(json!({"id": 103, "body": "Ether's own note",
                    "user": {"login": "ether-bot", "type": "User"}}));
            }
            Fake::Ado(s) => {
                let mut a = s.lock().unwrap();
                a.threads.push(json!({"id": 1, "comments": [
                    {"id": 1, "commentType": "system", "content": "Policy status changed",
                     "author": {"displayName": "Azure Pipelines"}}]}));
                a.threads.push(json!({"id": 2,
                    "threadContext": {"filePath": "/ether-notes.md", "rightFileStart": {"line": 1, "offset": 1}},
                    "comments": [
                        {"id": 1, "commentType": "text", "content": REVIEW, "author": {"displayName": "rev"}},
                        {"id": 2, "commentType": "text", "content": "Removed", "isDeleted": true,
                         "author": {"displayName": "rev"}}]}));
                a.threads.push(json!({"id": 3, "comments": [
                    {"id": 1, "commentType": "text", "content": "Ether's own note",
                     "author": {"displayName": "Ether Bot"}}]}));
            }
        }
    }

    /// The reviewer asks for changes, with no comment.
    fn request_changes(&self) {
        match self {
            Fake::Github(s) => s.lock().unwrap().reviews.push(
                json!({"id": 201, "body": "", "state": "CHANGES_REQUESTED", "user": {"login": "rev"}}),
            ),
            Fake::Ado(s) => {
                s.lock().unwrap().reviewers = vec![
                    json!({"displayName": "rev", "vote": -5}),
                    json!({"displayName": "other", "vote": 0}),
                ]
            }
        }
    }

    /// The reviewer approves, with no comment.
    fn approve(&self) {
        match self {
            Fake::Github(s) => s.lock().unwrap().reviews.push(
                json!({"id": 202, "body": "", "state": "APPROVED", "user": {"login": "rev"}}),
            ),
            Fake::Ado(s) => {
                s.lock().unwrap().reviewers = vec![
                    json!({"displayName": "rev", "vote": 10}),
                    json!({"displayName": "other", "vote": 0}),
                ]
            }
        }
    }
}

// ---- The proof ----

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Github,
    Ado,
}

async fn serve(router: Router) -> String {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(l, router).await.unwrap() });
    format!("http://{addr}")
}

async fn start_node(tmp: &Path, hosts: GitHosts) -> Node {
    let owner = OwnerKey::generate();
    let trust = TrustRoot {
        deployment: "dep-1".into(),
        owners: vec![owner.id()],
    };
    let dir = tmp.join("node");
    let id = node_id(&dir).unwrap().to_string();
    let body = CertBody::new("dep-1", &id, "node", Spaces::All, T0);
    let m = Membership {
        trust,
        cert: owner.certify(&body),
    };
    let mut cfg = NodeConfig::new(
        tmp.join("referee"),
        vec!["default".into()],
        NetworkKind::Direct,
    );
    cfg.http = "127.0.0.1:0".into();
    cfg.slots = 1;
    cfg.sandbox = SandboxKind::Host;
    cfg.pr_poll_ms = 100;
    cfg.git_hosts = hosts;
    Node::start(&dir, &cfg, Some(m), ManualWall::new(T0))
        .await
        .expect("node starts")
}

fn run_id(v: &Value) -> String {
    v["run"]["id"].as_str().unwrap_or_default().to_string()
}

fn notes_at(bare: &Path, sha: &str) -> String {
    git(bare, &["show", &format!("{sha}:ether-notes.md")])
}

fn step_titles(v: &Value) -> Vec<String> {
    v["steps"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["title"].as_str().unwrap().to_string())
        .collect()
}

fn system_messages(v: &Value) -> Vec<String> {
    v["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["author"] == "system")
        .map(|m| m["body"].as_str().unwrap().to_string())
        .collect()
}

async fn pr_loop(kind: Kind) {
    let tmp = TempDir::new().unwrap();
    let (fake, hosts, conn, repo, pr_url) = match kind {
        Kind::Github => {
            let bare = tmp.path().join("git").join("team").join("app.git");
            bare_repo(tmp.path(), &bare);
            let state: GhS = Arc::new(Mutex::new(Gh {
                bare,
                ..Default::default()
            }));
            let api = serve(fake_github(state.clone())).await;
            let hosts = GitHosts {
                github_api: Some(api),
                github_git: Some(file_url(&tmp.path().join("git"))),
                ado_git: None,
            };
            let conn = json!({"host": "github", "token": "gh-test-token"});
            let url = "https://github.example/team/app/pull/1".to_string();
            (Fake::Github(state), hosts, conn, "team/app", url)
        }
        Kind::Ado => {
            let bare = tmp.path().join("ado").join("proj").join("_git").join("app");
            bare_repo(tmp.path(), &bare);
            let state: AdoS = Arc::new(Mutex::new(Ado {
                bare,
                ..Default::default()
            }));
            let org = format!("{}/org", serve(fake_ado(state.clone())).await);
            let hosts = GitHosts {
                github_api: None,
                github_git: None,
                ado_git: Some(file_url(&tmp.path().join("ado"))),
            };
            let conn = json!({"host": "azure_devops", "token": "ado-test-token", "org": org});
            let url = format!("{org}/proj/_git/app/pullrequest/1");
            (Fake::Ado(state), hosts, conn, "proj/app", url)
        }
    };
    let bare = fake.bare();
    let node = start_node(tmp.path(), hosts).await;
    let mut c = Client {
        http: reqwest::Client::new(),
        base: format!("http://{}", node.http()),
        cookie: None,
    };
    let (code, _) = node.app().new_claim(true).await.unwrap();
    c.ok("POST", "/claim", json!({"code": code, "name": "Ana"}))
        .await;
    let be = c
        .ok(
            "POST",
            "/backends",
            json!({"name": "Echo", "kind": "echo", "models": ["echo"], "default_model": "echo"}),
        )
        .await;
    let g = c.ok("POST", "/git", conn).await;
    let (login, host) = match kind {
        Kind::Github => ("ether-bot", "github"),
        Kind::Ado => ("Ether Bot", "azure_devops"),
    };
    assert_eq!(g["login"], login);
    let p = c
        .ok(
            "POST",
            "/projects",
            json!({"name": "App", "host": host, "repo": repo}),
        )
        .await;
    let t = c
        .ok(
            "POST",
            "/threads",
            json!({"project": p["id"], "text": "Write the notes", "backend": be["id"]}),
        )
        .await;
    let space = t["thread"]["space"].as_str().unwrap().to_string();
    let thread = t["thread"]["id"].as_str().unwrap().to_string();
    let path = format!("/s/{space}/threads/{thread}");

    // 1. The run pushes a branch and opens a PR. The PR loop then reads the
    // PR: no checks yet.
    let v = c
        .wait("the first run with a PR", &path, |v| {
            v["run"]["state"] == "done" && v["thread"]["pr"]["checks"] == "none"
        })
        .await;
    let run1 = run_id(&v);
    let pr = v["thread"]["pr"].clone();
    let branch = pr["branch"].as_str().unwrap().to_string();
    assert!(branch.starts_with("ether/write-the-notes-"), "{branch}");
    assert_eq!(pr["number"], 1);
    assert_eq!(pr["url"], pr_url);
    assert_eq!(pr["state"], "open");
    assert_eq!(pr["review"], "none");
    assert_eq!(pr["auto_fix"], true);
    assert_eq!(fake.pulls(), vec![(1, branch.clone(), "main".to_string())]);
    let shas = commits(&bare, &branch);
    assert_eq!(shas.len(), 1);
    assert!(notes_at(&bare, &shas[0]).contains("Task: Write the notes"));
    let titles = step_titles(&v);
    assert!(titles.contains(&format!("Pushed {branch}")), "{titles:?}");
    assert!(titles.contains(&"Opened PR #1".to_string()), "{titles:?}");

    // 2. CI fails: a fix run in the same thread pushes a second commit to
    // the same PR. The failure of the first commit starts no other run.
    fake.fail_ci(&branch);
    let v = c
        .wait("the fix run", &path, |v| {
            run_id(v) != run1
                && v["run"]["state"] == "done"
                && v["thread"]["pr"]["checks"] == "none"
        })
        .await;
    let run2 = run_id(&v);
    assert_eq!(v["run"]["fix_runs"], 1);
    let titles = step_titles(&v);
    assert!(titles.contains(&"Updated PR #1".to_string()), "{titles:?}");
    let system = system_messages(&v);
    assert_eq!(system.len(), 1, "{system:#?}");
    assert!(
        system[0].starts_with("CI failed on the PR (build). Fix it and push to the same branch."),
        "{}",
        system[0]
    );
    assert!(system[0].contains("2 tests failed"), "{}", system[0]);
    assert_eq!(fake.pulls().len(), 1);
    let shas = commits(&bare, &branch);
    assert_eq!(shas.len(), 2);
    // The model got the failure as its prompt.
    let notes = notes_at(&bare, &shas[1]);
    assert!(
        notes.contains("Task: CI failed on the PR (build)."),
        "{notes}"
    );

    // 3. CI passes on the fix: the PR card shows it, and no run starts.
    fake.pass_ci(&branch);
    let v = c
        .wait("passed checks", &path, |v| {
            v["thread"]["pr"]["checks"] == "passed"
        })
        .await;
    assert_eq!(run_id(&v), run2);
    assert_eq!(v["thread"]["pr"]["failed_checks"], json!([]));

    // 4. A review comment reaches a new run in the same thread.
    fake.review_comment();
    let v = c
        .wait("the review run", &path, |v| {
            let r = run_id(v);
            r != run1
                && r != run2
                && v["run"]["state"] == "done"
                && v["thread"]["pr"]["checks"] == "none"
        })
        .await;
    let run3 = run_id(&v);
    assert_eq!(v["run"]["fix_runs"], 2);
    let system = system_messages(&v);
    assert_eq!(system.len(), 2, "{system:#?}");
    assert_eq!(
        system[1],
        format!(
            "New review comments on the PR. Answer them with a fix on the same branch.\n\n- rev on ether-notes.md:1: {REVIEW}"
        )
    );
    let shas = commits(&bare, &branch);
    assert_eq!(shas.len(), 3);
    let notes = notes_at(&bare, &shas[2]);
    assert!(
        notes.contains("Task: New review comments on the PR."),
        "{notes}"
    );
    assert_eq!(fake.pulls().len(), 1);

    // 5. The review decision shows on the PR card.
    fake.request_changes();
    c.wait("changes requested", &path, |v| {
        v["thread"]["pr"]["review"] == "changes_requested"
    })
    .await;
    fake.approve();
    let v = c
        .wait("approval", &path, |v| {
            v["thread"]["pr"]["review"] == "approved"
        })
        .await;
    // A decision with no comment starts no run.
    assert_eq!(run_id(&v), run3);
    assert_eq!(v["run"]["pr"]["review"], "approved");
    assert_eq!(fake.pulls().len(), 1);
    assert_eq!(commits(&bare, &branch).len(), 3);

    node.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_pr_loop_works_on_github() {
    if pi_enabled() {
        pr_loop(Kind::Github).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_pr_loop_works_on_azure_devops() {
    if pi_enabled() {
        pr_loop(Kind::Ado).await;
    }
}
