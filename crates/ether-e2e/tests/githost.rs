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
//! The GitHub App variant connects a GitHub App instead of a token. The fake
//! GitHub checks the app JWT with the app's public key and gives an
//! installation token; the test checks that the agent's run opens the PR and
//! the PR loop reads the PR with that token, never with the person's token.
//! On Azure DevOps, the build is a build validation policy (a policy
//! evaluation of the PR) next to the statuses: it fails, then passes.
//!
//! The runs need Pi (the harness), so the tests run only when
//! `ETHER_TEST_PI` is set:
//! `ETHER_TEST_PI=1 cargo test -p ether-e2e --test e2e githost::`. They need no Docker, no model account and no network. The waits poll the
//! thread through the API; their time limit is a guard only.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use aws_lc_rs::encoding::AsDer;
use aws_lc_rs::rsa::{KeyPair, KeySize};
use aws_lc_rs::signature::{KeyPair as _, RSA_PKCS1_2048_8192_SHA256, UnparsedPublicKey};
use axum::Router;
use axum::extract::{Json, Path as UrlPath, Query, Request, State};
use axum::http::HeaderMap;
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use data_encoding::{BASE64, BASE64URL_NOPAD};
use ether::Node;
use ether_git::hosts::GitHosts;
use ether_mesh::node_id;
use ether_sandbox::harness::SandboxKind;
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

use crate::fake_azure::Trouble;
use crate::test_node;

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
    // Like GitHub and Azure DevOps: the host honours a partial clone.
    git(bare, &["config", "uploadpack.allowFilter", "true"]);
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
    /// The account that Ether acts as: (login, type).
    own: (String, String),
    /// A GitHub App: its ID and its public key (PKCS#1 DER).
    app: Option<(String, Vec<u8>)>,
    /// The installation tokens given out: (installation, request body).
    minted: Vec<(u64, Value)>,
    /// Every call: (method, path, Authorization header).
    calls: Vec<(String, String, String)>,
}

const INSTALLATION: u64 = 42;

/// The app JWT of a request, checked like GitHub does: RS256, signed with
/// the app's key, `iss` the app ID, valid now, at most 10 minutes long.
fn check_jwt(g: &Gh, headers: &HeaderMap) -> Result<(), Response> {
    let refuse = |why: &str| Err((StatusCode::UNAUTHORIZED, why.to_string()).into_response());
    let Some((app_id, public)) = &g.app else {
        return refuse("no app");
    };
    let auth = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    let Some(jwt) = auth.strip_prefix("Bearer ") else {
        return refuse("no bearer");
    };
    let Some((msg, sig)) = jwt.rsplit_once('.') else {
        return refuse("not a JWT");
    };
    let Some((h, c)) = msg.split_once('.') else {
        return refuse("not a JWT");
    };
    let part = |s: &str| -> Value {
        serde_json::from_slice(&BASE64URL_NOPAD.decode(s.as_bytes()).unwrap_or_default())
            .unwrap_or(Value::Null)
    };
    let (h, c) = (part(h), part(c));
    if h["alg"] != "RS256" {
        return refuse("not RS256");
    }
    let sig = BASE64URL_NOPAD.decode(sig.as_bytes()).unwrap_or_default();
    if UnparsedPublicKey::new(&RSA_PKCS1_2048_8192_SHA256, public)
        .verify(msg.as_bytes(), &sig)
        .is_err()
    {
        return refuse("bad signature");
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let (iat, exp) = (
        c["iat"].as_u64().unwrap_or(0),
        c["exp"].as_u64().unwrap_or(0),
    );
    if c["iss"] != json!(app_id.parse::<u64>().unwrap())
        || iat > now
        || exp <= now
        || exp - iat > 600
    {
        return refuse("bad claims");
    }
    Ok(())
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
    /// Records the Authorization header of every call.
    async fn record(State(s): State<GhS>, req: Request, next: Next) -> Response {
        let auth = req
            .headers()
            .get("authorization")
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_string();
        s.lock().unwrap().calls.push((
            req.method().to_string(),
            req.uri().path().to_string(),
            auth,
        ));
        next.run(req).await
    }
    async fn user(headers: HeaderMap) -> Response {
        // An installation token is not a user.
        let auth = headers.get("authorization").unwrap().to_str().unwrap();
        if auth.starts_with("Bearer ghs_") {
            return (StatusCode::FORBIDDEN, "not a user").into_response();
        }
        Json(json!({"login": "ether-bot", "id": 7, "name": "Ether Bot"})).into_response()
    }
    /// The reviewer can write to the repository.
    async fn permission(UrlPath((_, _, login)): UrlPath<(String, String, String)>) -> Json<Value> {
        Json(json!({"permission": if login == "rev" { "write" } else { "read" }}))
    }
    async fn app_info(State(s): State<GhS>, headers: HeaderMap) -> Response {
        if let Err(r) = check_jwt(&s.lock().unwrap(), &headers) {
            return r;
        }
        Json(json!({"id": 4242, "slug": "ether-test"})).into_response()
    }
    async fn repo_installation(
        State(s): State<GhS>,
        UrlPath((o, r)): UrlPath<(String, String)>,
        headers: HeaderMap,
    ) -> Response {
        if let Err(r) = check_jwt(&s.lock().unwrap(), &headers) {
            return r;
        }
        assert_eq!((o.as_str(), r.as_str()), ("team", "app"));
        Json(json!({"id": INSTALLATION})).into_response()
    }
    async fn access_token(
        State(s): State<GhS>,
        UrlPath(id): UrlPath<u64>,
        headers: HeaderMap,
        Json(b): Json<Value>,
    ) -> Response {
        let mut g = s.lock().unwrap();
        if let Err(r) = check_jwt(&g, &headers) {
            return r;
        }
        assert_eq!(id, INSTALLATION);
        g.minted.push((id, b));
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64;
        let token = format!("ghs_installation_{}", g.minted.len());
        (
            StatusCode::CREATED,
            Json(
                json!({"token": token, "expires_at": ether_data::util::iso_of(now_ms + 3_600_000)}),
            ),
        )
            .into_response()
    }
    async fn installation_repos() -> Json<Value> {
        Json(json!({"total_count": 1, "repositories": [
            {"full_name": "team/app", "default_branch": "main", "private": true}]}))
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
    /// Ether's comment on the PR after a fix push.
    async fn add_comment(State(s): State<GhS>, Json(b): Json<Value>) -> Json<Value> {
        let mut g = s.lock().unwrap();
        let (login, kind) = g.own.clone();
        let c = json!({"id": 1000 + g.issue_comments.len(), "body": b["body"],
            "user": {"login": login, "type": kind}});
        g.issue_comments.push(c.clone());
        Json(c)
    }
    async fn branch(
        State(s): State<GhS>,
        UrlPath((_, _, b)): UrlPath<(String, String, String)>,
    ) -> Response {
        let g = s.lock().unwrap();
        match head_of(&g.bare, &b) {
            Some(sha) => Json(json!({"name": b, "commit": {"sha": sha}})).into_response(),
            None => (
                StatusCode::NOT_FOUND,
                Json(json!({"message": "Branch not found"})),
            )
                .into_response(),
        }
    }
    Router::new()
        .route("/user", get(user))
        .route("/app", get(app_info))
        .route("/app/installations/{id}/access_tokens", post(access_token))
        .route("/installation/repositories", get(installation_repos))
        .route("/repos/{o}/{r}/installation", get(repo_installation))
        .route("/repos/{o}/{r}", get(repo))
        .route("/repos/{o}/{r}/pulls", get(list_pulls).post(open_pull))
        .route("/repos/{o}/{r}/pulls/{n}", get(pull))
        .route("/repos/{o}/{r}/commits/{sha}/check-runs", get(check_runs))
        .route("/repos/{o}/{r}/pulls/{n}/comments", get(comments))
        .route("/repos/{o}/{r}/pulls/{n}/reviews", get(reviews))
        .route(
            "/repos/{o}/{r}/issues/{n}/comments",
            get(issue_comments).post(add_comment),
        )
        .route("/repos/{o}/{r}/branches/{*b}", get(branch))
        .route(
            "/repos/{o}/{r}/collaborators/{login}/permission",
            get(permission),
        )
        .layer(axum::middleware::from_fn_with_state(state.clone(), record))
        .with_state(state)
}

// ---- Fake Azure DevOps ----

#[derive(Default)]
struct Ado {
    bare: PathBuf,
    pulls: Vec<Pr>,
    statuses: Vec<Value>,
    /// The policy evaluations of PR 1: one per policy, updated in place.
    evaluations: Vec<Value>,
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
        "repository": {"name": "app", "project": {"id": ADO_PROJECT_ID, "name": "proj"}},
    })
}

const ADO_PROJECT_ID: &str = "6ce954b1-ce1f-45d1-b94d-e6bf2464ba2c";
const BUILD_POLICY: &str = "0609b952-1397-4640-95ec-e00a01b2c241";

/// A build validation policy evaluation of PR 1 for `sha`.
fn build_eval(status: &str, sha: &str, build: u64) -> Value {
    json!({
        "evaluationId": "eval-1",
        "artifactId": format!("vstfs:///CodeReview/CodeReviewId/{ADO_PROJECT_ID}/1"),
        "status": status,
        "configuration": {"id": 3, "isEnabled": true, "isBlocking": true,
            "type": {"id": BUILD_POLICY, "displayName": "Build"},
            "settings": {"buildDefinitionId": 5, "displayName": null}},
        "context": {"buildId": build, "buildDefinitionId": 5, "buildDefinitionName": "build",
            "lastMergeSourceCommitId": sha, "isExpired": false, "buildIsNotCurrent": false},
    })
}

fn fake_ado(state: AdoS) -> Router {
    async fn teams() -> Json<Value> {
        Json(json!({"count": 1, "value": [{"id": "team-1", "name": "App Team"}]}))
    }
    /// The reviewer is in the project's team.
    async fn members() -> Json<Value> {
        Json(json!({"count": 1, "value": [{"identity": {"id": "ID-rev", "displayName": "rev"}}]}))
    }
    async fn connection() -> Json<Value> {
        Json(json!({"authenticatedUser": {"id": "id-ether", "providerDisplayName": "Ether Bot"}}))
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
    /// Ether's comment on the PR after a fix push: a thread.
    async fn add_thread(State(s): State<AdoS>, Json(b): Json<Value>) -> Json<Value> {
        let mut a = s.lock().unwrap();
        let mut t = b.clone();
        t["id"] = json!(100 + a.threads.len());
        t["comments"][0]["id"] = json!(1);
        t["comments"][0]["author"] = json!({"displayName": "Ether Bot", "id": "id-ether"});
        a.threads.push(t.clone());
        Json(t)
    }
    async fn refs(State(s): State<AdoS>, Query(q): Query<HashMap<String, String>>) -> Json<Value> {
        let a = s.lock().unwrap();
        let b = q["filter"].strip_prefix("heads/").unwrap().to_string();
        let list: Vec<Value> = head_of(&a.bare, &b)
            .map(|sha| json!({"name": format!("refs/heads/{b}"), "objectId": sha}))
            .into_iter()
            .collect();
        Json(json!({"count": list.len(), "value": list}))
    }
    async fn evaluations(
        State(s): State<AdoS>,
        Query(q): Query<HashMap<String, String>>,
    ) -> Json<Value> {
        let a = s.lock().unwrap();
        assert_eq!(q["api-version"], "7.1-preview.1");
        assert_eq!(
            q["artifactId"],
            format!("vstfs:///CodeReview/CodeReviewId/{ADO_PROJECT_ID}/1")
        );
        Json(json!({"count": a.evaluations.len(), "value": a.evaluations}))
    }
    async fn reviewers(State(s): State<AdoS>) -> Json<Value> {
        let a = s.lock().unwrap();
        Json(json!({"count": a.reviewers.len(), "value": a.reviewers}))
    }
    const PRS: &str = "/org/{p}/_apis/git/repositories/{r}/pullrequests";
    Router::new()
        .route("/org/_apis/connectionData", get(connection))
        .route("/org/_apis/projects/{p}/teams", get(teams))
        .route("/org/_apis/projects/{p}/teams/{t}/members", get(members))
        .route(PRS, get(list_pulls).post(open_pull))
        .route(&format!("{PRS}/{{n}}"), get(pull))
        .route(&format!("{PRS}/{{n}}/iterations"), get(iterations))
        .route(&format!("{PRS}/{{n}}/statuses"), get(statuses))
        .route(
            &format!("{PRS}/{{n}}/threads"),
            get(threads).post(add_thread),
        )
        .route("/org/{p}/_apis/git/repositories/{r}/refs", get(refs))
        .route(&format!("{PRS}/{{n}}/reviewers"), get(reviewers))
        .route("/org/{p}/_apis/policy/evaluations", get(evaluations))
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
                let sha = head_of(&a.bare, branch).unwrap();
                let id = a.statuses.len() + 1;
                // A pipeline posts a status: pending, then succeeded.
                a.statuses
                    .push(json!({"id": id, "iterationId": it, "state": "pending",
                    "context": {"genre": "ci", "name": "lint"}}));
                a.statuses.push(
                    json!({"id": id + 1, "iterationId": it, "state": "succeeded",
                    "context": {"genre": "ci", "name": "lint"}}),
                );
                // The build validation policy rejects the head.
                a.evaluations = vec![build_eval("rejected", &sha, 101)];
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
                let sha = head_of(&a.bare, branch).unwrap();
                let id = a.statuses.len() + 1;
                a.statuses
                    .push(json!({"id": id, "iterationId": it, "state": "succeeded",
                    "context": {"genre": "ci", "name": "lint"}}));
                // The policy builds the fix and approves it.
                a.evaluations = vec![build_eval("approved", &sha, 102)];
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
                let (login, kind) = g.own.clone();
                g.issue_comments
                    .push(json!({"id": 103, "body": "Ether's own note",
                    "user": {"login": login, "type": kind}}));
            }
            Fake::Ado(s) => {
                let mut a = s.lock().unwrap();
                a.threads.push(json!({"id": 1, "comments": [
                    {"id": 1, "commentType": "system", "content": "Policy status changed",
                     "author": {"displayName": "Azure Pipelines"}}]}));
                a.threads.push(json!({"id": 2,
                    "threadContext": {"filePath": "/ether-notes.md", "rightFileStart": {"line": 1, "offset": 1}},
                    "comments": [
                        {"id": 1, "commentType": "text", "content": REVIEW, "author": {"displayName": "rev", "id": "id-rev"}},
                        {"id": 2, "commentType": "text", "content": "Removed", "isDeleted": true,
                         "author": {"displayName": "rev", "id": "id-rev"}}]}));
                a.threads.push(json!({"id": 3, "comments": [
                    {"id": 1, "commentType": "text", "content": "Ether's own note",
                     "author": {"displayName": "Ether Bot", "id": "id-ether"}}]}));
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
                    json!({"displayName": "rev", "id": "id-rev", "vote": -5}),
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
                    json!({"displayName": "rev", "id": "id-rev", "vote": 10}),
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
    /// GitHub through a GitHub App: the run acts as an agent.
    GithubApp,
    Ado,
}

/// A PEM block.
fn pem(label: &str, der: &[u8]) -> String {
    let b64 = BASE64.encode(der);
    let lines: Vec<&str> = b64
        .as_bytes()
        .chunks(64)
        .map(|c| std::str::from_utf8(c).unwrap())
        .collect();
    format!(
        "-----BEGIN {label}-----\n{}\n-----END {label}-----\n",
        lines.join("\n")
    )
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
    let mut cfg = test_node::config(tmp.join("referee"), vec!["default".into()]);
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
        Kind::Github | Kind::GithubApp => {
            let bare = tmp.path().join("git").join("team").join("app.git");
            bare_repo(tmp.path(), &bare);
            // A test key of the app, made for this test only.
            let key =
                (kind == Kind::GithubApp).then(|| KeyPair::generate(KeySize::Rsa2048).unwrap());
            let state: GhS = Arc::new(Mutex::new(Gh {
                bare,
                own: match kind {
                    Kind::GithubApp => ("ether-test[bot]".into(), "Bot".into()),
                    _ => ("ether-bot".into(), "User".into()),
                },
                app: key
                    .as_ref()
                    .map(|k| ("4242".to_string(), k.public_key().as_ref().to_vec())),
                ..Default::default()
            }));
            let api = serve(fake_github(state.clone())).await;
            let hosts = GitHosts {
                github_api: Some(api),
                github_git: Some(file_url(&tmp.path().join("git"))),
                ado_git: None,
                ..Default::default()
            };
            let conn = match &key {
                // The installation is found from the repository.
                Some(k) => json!({"host": "github", "auth": "app", "app_id": "4242",
                    "private_key": pem("PRIVATE KEY", k.as_der().unwrap().as_ref()),
                    "repo": "team/app"}),
                None => json!({"host": "github", "token": "gh-test-token"}),
            };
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
                ..Default::default()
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
        Kind::GithubApp => ("ether-test[bot]", "github"),
        Kind::Ado => ("Ether Bot", "azure_devops"),
    };
    assert_eq!(g["login"], login);
    let mut project = json!({"name": "App", "host": host, "repo": repo});
    if kind == Kind::GithubApp {
        assert_eq!(g["auth"], "app");
        assert_eq!(g["installation_id"], INSTALLATION);
        assert_eq!(g["person"], Value::Null);
        // Ana's own token stays for her own runs; the agent's runs use the
        // app.
        let mine = c
            .ok(
                "POST",
                "/git",
                json!({"host": "github", "token": "gh-personal-token", "personal": true}),
            )
            .await;
        assert_eq!(mine["auth"], "pat");
        let repos = c
            .send(
                "GET",
                &format!("/git/{}/repos", g["id"].as_str().unwrap()),
                None,
            )
            .await;
        assert_eq!(repos.1[0]["full_name"], "team/app", "{:?}", repos);
        let agent = c
            .ok(
                "POST",
                "/agents",
                json!({"name": "Rook", "backend": be["id"], "projects": []}),
            )
            .await;
        project["agent"] = agent["id"].clone();
    }
    let p = c.ok("POST", "/projects", project).await;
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
            v["run"]["state"] == "done" && v["thread"]["prs"][0]["checks"] == "none"
        })
        .await;
    let run1 = run_id(&v);
    let pr = v["thread"]["prs"][0].clone();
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
                && v["thread"]["prs"][0]["checks"] == "none"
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
    match kind {
        Kind::Ado => assert!(
            system[0].contains("/proj/_build/results?buildId=101"),
            "{}",
            system[0]
        ),
        _ => assert!(system[0].contains("2 tests failed"), "{}", system[0]),
    }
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
            v["thread"]["prs"][0]["checks"] == "passed"
        })
        .await;
    assert_eq!(run_id(&v), run2);
    assert_eq!(v["thread"]["prs"][0]["failed_checks"], json!([]));
    let fixed = v["thread"]["prs"][0]["ci_fixed"].clone();
    assert_eq!(fixed["tries"], 1, "Ether says that it corrected CI: {v}");
    assert_eq!(v["run"]["repos"][0]["pr"]["ci_fixed"], fixed);

    // 4. A review comment reaches a new run in the same thread.
    fake.review_comment();
    let v = c
        .wait("the review run", &path, |v| {
            let r = run_id(v);
            r != run1
                && r != run2
                && v["run"]["state"] == "done"
                && v["thread"]["prs"][0]["checks"] == "none"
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
        v["thread"]["prs"][0]["review"] == "changes_requested"
    })
    .await;
    fake.approve();
    let v = c
        .wait("approval", &path, |v| {
            v["thread"]["prs"][0]["review"] == "approved"
        })
        .await;
    // A decision with no comment starts no run.
    assert_eq!(run_id(&v), run3);
    assert_eq!(v["run"]["repos"][0]["pr"]["review"], "approved");
    assert_eq!(fake.pulls().len(), 1);
    assert_eq!(commits(&bare, &branch).len(), 3);

    if let (Kind::GithubApp, Fake::Github(s)) = (kind, &fake) {
        let g = s.lock().unwrap();
        // One token when the app was connected, one for the runs on the
        // repository (narrowed to it); the cache served every other call.
        assert_eq!(
            g.minted,
            vec![
                (INSTALLATION, json!({})),
                (INSTALLATION, json!({"repositories": ["app"]}))
            ]
        );
        // The PR was opened, and the PR loop read it, with the installation
        // token only.
        let repo_calls: Vec<_> = g
            .calls
            .iter()
            .filter(|(_, path, _)| path.starts_with("/repos/team/app/"))
            .collect();
        assert!(
            repo_calls
                .iter()
                .any(|(m, path, _)| m == "POST" && path == "/repos/team/app/pulls")
        );
        for (m, path, auth) in &repo_calls {
            if path == "/repos/team/app/installation" {
                continue;
            }
            assert_eq!(auth, "Bearer ghs_installation_2", "{m} {path}");
        }
    }

    // The token for reads of public repositories. From the app: made for the
    // run's repository and for its metadata only, so it opens no other
    // private one. From a person's connection: none.
    if kind != Kind::Ado {
        use ether_data::types::ActsAs;
        use ether_identity::sandbox::{bind, public_read_token};
        let app = node.app().clone();
        let person = app
            .spaces
            .first::<ether_data::types::Person>("deployment", None);
        let person = person.await.unwrap()[0].id.clone();
        bind(
            &app,
            "sb-ana",
            "default",
            "run-ana",
            &ActsAs::Owner { person },
        )
        .await
        .unwrap();
        assert_eq!(
            public_read_token(&app.credentials, "sb-ana", "team/app")
                .await
                .unwrap(),
            None
        );
        if let (Kind::GithubApp, Fake::Github(s)) = (kind, &fake) {
            let agents = app
                .spaces
                .first::<ether_data::types::Agent>("default", None);
            let agents = agents.await.unwrap();
            let agent = agents.iter().find(|a| a.name == "Rook").unwrap().id.clone();
            bind(
                &app,
                "sb-rook",
                "default",
                "run-rook",
                &ActsAs::Agent { agent },
            )
            .await
            .unwrap();
            let read = async || public_read_token(&app.credentials, "sb-rook", "team/app").await;
            let token = read().await.unwrap();
            assert_eq!(token.as_deref(), Some("ghs_installation_3"));
            // The cache keeps it apart from the token of the repository.
            assert_eq!(read().await.unwrap(), token);
            assert_eq!(
                s.lock().unwrap().minted[2..],
                [(
                    INSTALLATION,
                    json!({"repositories": ["app"], "permissions": {"metadata": "read"}})
                )]
            );
            // No repository, no token: GitHub would open all of them.
            assert!(
                public_read_token(&app.credentials, "sb-rook", "")
                    .await
                    .is_err()
            );
            assert_eq!(s.lock().unwrap().minted.len(), 3);
        }
    }

    node.stop().await;
}

/// Kept changes on the stdio path, with the real Pi and its `end.ts`: no
/// push, a clone that goes on with them, a PR with no turn, and no automatic
/// fix run that would push what a message kept.
#[tokio::test(flavor = "multi_thread")]
async fn kept_changes_on_the_stdio_path() {
    if !pi_enabled() {
        return;
    }
    let tmp = TempDir::new().unwrap();
    let bare = tmp.path().join("git").join("team").join("app.git");
    bare_repo(tmp.path(), &bare);
    let state: GhS = Arc::new(Mutex::new(Gh {
        bare: bare.clone(),
        own: ("ether-bot".into(), "User".into()),
        ..Default::default()
    }));
    let hosts = GitHosts {
        github_api: Some(serve(fake_github(state.clone())).await),
        github_git: Some(file_url(&tmp.path().join("git"))),
        ..Default::default()
    };
    let fake = Fake::Github(state);
    let node = start_node(tmp.path(), hosts).await;
    let mut c = Client {
        http: reqwest::Client::new(),
        base: format!("http://{}", node.http()),
        cookie: None,
    };
    let (code, _) = node.app().new_claim(true).await.unwrap();
    c.ok("POST", "/claim", json!({"code": code, "name": "Ana"}))
        .await;
    let be = json!({"name": "Echo", "kind": "echo", "models": ["echo"], "default_model": "echo"});
    let be = c.ok("POST", "/backends", be).await;
    let conn = json!({"host": "github", "token": "gh-test-token"});
    c.ok("POST", "/git", conn).await;
    let p = json!({"name": "App", "host": "github", "repo": "team/app"});
    let p = c.ok("POST", "/projects", p).await;
    let t =
        json!({"project": p["id"], "text": "First notes, keep the changes", "backend": be["id"]});
    let t = c.ok("POST", "/threads", t).await;
    let path = format!(
        "/s/{}/threads/{}",
        t["thread"]["space"].as_str().unwrap(),
        t["thread"]["id"].as_str().unwrap()
    );
    let to = format!("{path}/messages");
    // The thread's own state is the write after the run's.
    let done = |id: String| {
        move |v: &Value| {
            run_id(v) == id && v["run"]["state"] == "done" && v["thread"]["state"] != "running"
        }
    };

    let v = c.wait("the first run", &path, done(run_id(&t))).await;
    let kept = json!({"reason": "You asked for no push"});
    assert_eq!(v["run"]["kept"], kept, "{v:#}");
    let v = c
        .ok("POST", &to, json!({"text": "More notes, keep the changes"}))
        .await;
    let v = c.wait("the second run", &path, done(run_id(&v))).await;
    assert_eq!(v["run"]["kept"], kept, "{v:#}");
    assert_eq!(v["thread"]["state"], "done");
    assert!(fake.pulls().is_empty());
    assert_eq!(git(&bare, &["branch", "--format=%(refname:short)"]), "main");

    let v = c.ok("POST", &format!("{path}/pr"), Value::Null).await;
    // The outbox opens the PR, often after the end of the run.
    let ended = done(run_id(&v));
    let has_pr = |v: &Value| v["thread"]["prs"][0].is_object();
    let v = c.wait("the PR", &path, |v| ended(v) && has_pr(v)).await;
    assert_eq!(v["thread"]["prs"][0]["number"], 1, "{v:#}");
    assert_eq!(v["run"]["kept"], Value::Null);
    let branch = v["thread"]["prs"][0]["branch"]
        .as_str()
        .unwrap()
        .to_string();
    let shas = commits(&bare, &branch);
    assert_eq!(shas.len(), 1);
    let notes = notes_at(&bare, &shas[0]);
    assert!(notes.contains("Task: More notes"), "{notes}");

    // CI fails while the thread keeps changes: no fix run. Each state of
    // the checks is stored before the next read of the PR, so a run for the
    // failure would be there when the pass is.
    let v = c
        .ok("POST", &to, json!({"text": "Late notes, keep the changes"}))
        .await;
    let run = run_id(&v);
    c.wait("the kept run", &path, done(run.clone())).await;
    assert_eq!(commits(&bare, &branch), shas);
    fake.fail_ci(&branch);
    c.wait("failed checks", &path, |v| {
        v["thread"]["prs"][0]["checks"] == "failed"
    })
    .await;
    fake.pass_ci(&branch);
    let v = c
        .wait("passed checks", &path, |v| {
            v["thread"]["prs"][0]["checks"] == "passed"
        })
        .await;
    assert_eq!(run_id(&v), run);
    assert_eq!(v["run"]["kept"], kept);
    node.stop().await;
}

/// A scheduled run of a project with a shared Azure OpenAI model behind an
/// Azure AI Gateway, with the real Pi. Nobody is signed in. Each model call
/// takes an hour of the tokens' clock, so each call needs a new token. The
/// model thinks, calls a tool, and answers with the result.
///
/// With `trouble`, the service has it at the run's first calls, and the run
/// must come to `end` with no new start.
async fn azure_schedule(backend: Value, audience: &str, trouble: Vec<Trouble>, end: &str) {
    use crate::fake_azure::Azure;
    let troubles = trouble.len();
    let tmp = TempDir::new().unwrap();
    let bare = tmp.path().join("git").join("team").join("app.git");
    bare_repo(tmp.path(), &bare);
    let state: GhS = Arc::new(Mutex::new(Gh {
        bare: bare.clone(),
        own: ("ether-bot".into(), "User".into()),
        ..Default::default()
    }));
    let hosts = GitHosts {
        github_api: Some(serve(fake_github(state)).await),
        github_git: Some(file_url(&tmp.path().join("git"))),
        ..Default::default()
    };
    let node = start_node(tmp.path(), hosts).await;
    let az = Azure::start(|e, id, now, url| node.app().model_hosts.azure.set_fake(e, id, now, url))
        .await;
    let mut c = Client {
        http: reqwest::Client::new(),
        base: format!("http://{}", node.http()),
        cookie: None,
    };
    let (code, _) = node.app().new_claim(true).await.unwrap();
    c.ok("POST", "/claim", json!({"code": code, "name": "Ana"}))
        .await;
    let be = c.ok("POST", "/backends", backend.clone()).await;
    let conn = json!({"host": "github", "token": "gh-test-token"});
    c.ok("POST", "/git", conn).await;
    let rook = json!({"name": "Rook", "backend": be["id"], "projects": []});
    let rook = c.ok("POST", "/agents", rook).await;
    let p = json!({"name": "App", "host": "github", "repo": "team/app", "agent": rook["id"]});
    let p = c.ok("POST", "/projects", p).await;
    {
        let mut s = az.state.lock().unwrap();
        s.per_call = crate::fake_azure::LIFE;
        s.trouble = trouble.into();
    }
    let every = json!({"name": "Notes", "task": "Write the notes", "every_minutes": 1440,
        "first": 1, "missed": {"kind": "run_once"}});
    let at = format!("/projects/{}/schedules", p["id"].as_str().unwrap());
    c.ok("POST", &at, every).await;
    let (s, v) = c.send("POST", "/sign-out", None).await;
    assert!(s.is_success(), "{v}");
    assert_eq!(c.send("GET", "/me", None).await.0, StatusCode::UNAUTHORIZED);

    let space = p["space"].as_str().unwrap();
    let guard = Instant::now() + GUARD;
    let run = loop {
        let runs = node
            .app()
            .spaces
            .first::<ether_data::types::Run>(space, None);
        let run = runs.await.unwrap().into_iter().next();
        let run = run.map(|r| serde_json::to_value(r).unwrap());
        if let Some(r) = run.as_ref().filter(|r| r["state"] == end) {
            break r.clone();
        }
        let failed = run.as_ref().is_some_and(|r| r["state"] == "failed");
        assert!(
            !failed && Instant::now() < guard,
            "{run:#?} {:#?}",
            az.calls()
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    assert_eq!(run["model"], backend["default_model"]);
    assert_eq!(run["retries"], 0, "{run:#}");
    if end == "failed" {
        // One check of the model and one call: nobody asks again.
        assert_eq!(az.calls().len(), 1 + troubles, "{:#?}", az.calls());
        let e = run["error"].as_str().unwrap();
        for part in ["over its rate limit", "2 hours", "token rate limit"] {
            assert!(e.contains(part), "{part}: {e}");
        }
        node.stop().await;
        return;
    }

    // The tool ran, and its file is on the run's branch.
    let branch = git(&bare, &["branch", "--format=%(refname:short)"]);
    let branch = branch
        .lines()
        .find(|b| *b != "main")
        .unwrap_or_else(|| panic!("no branch: {run:#} {:#?}", az.calls()));
    let sha = head_of(&bare, branch).unwrap();
    assert_eq!(notes_at(&bare, &sha), "Notes from Azure");

    // The call that checked the model (its token still serves the run's
    // first call), then the run's two. The second needs a new token, and has
    // the result of the tool and the thinking.
    let calls = az.calls();
    assert_eq!(calls.len(), 3 + troubles, "{calls:#?}");
    assert!(az.asked().iter().all(|a| a == audience));
    if troubles == 0 {
        assert_eq!(az.asked().len(), 2);
    }
    let (first, last) = (&calls[1 + troubles], &calls[2 + troubles]);
    assert_ne!(
        first.headers["authorization"],
        last.headers["authorization"]
    );
    for call in [first, last] {
        assert_eq!(call.body["model"], backend["default_model"]);
        assert_eq!(call.body["stream"], true);
        assert_eq!(call.body["store"], false);
        // The alias has the thinking settings of the model behind it.
        assert!(call.body["reasoning"]["effort"].is_string(), "{call:#?}");
    }
    let kinds: Vec<&str> = last.body["input"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|i| i["type"].as_str())
        .filter(|k| *k != "message")
        .collect();
    assert_eq!(
        kinds,
        ["reasoning", "function_call", "function_call_output"]
    );
    node.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_schedule_runs_on_azure_through_a_gateway_with_nobody_signed_in() {
    if pi_enabled() {
        let b = json!({"name": "Luna", "kind": "azure_openai", "azure": "ai_gateway",
            "base_url": crate::fake_azure::GATEWAY, "models": ["support/assistant"],
            "default_model": "support/assistant",
            "catalog": {"support/assistant": "gpt-6-luna"}});
        azure_schedule(b, "https://ai.gateway.azure.com", vec![], "done").await;
    }
}

fn foundry() -> Value {
    json!({"name": "Luna", "kind": "azure_openai", "azure": "foundry",
        "base_url": crate::fake_azure::FOUNDRY, "models": ["gpt-6-luna"],
        "default_model": "gpt-6-luna"})
}

#[tokio::test(flavor = "multi_thread")]
async fn a_schedule_runs_on_foundry_with_nobody_signed_in() {
    if pi_enabled() {
        azure_schedule(
            foundry(),
            "https://cognitiveservices.azure.com",
            vec![],
            "done",
        )
        .await;
    }
}

/// The service is over its rate limit (as a status, and inside a stream),
/// has no capacity, and fails one time: the run waits and gets done.
#[tokio::test(flavor = "multi_thread")]
async fn a_run_waits_for_the_rate_limit_of_foundry() {
    if pi_enabled() {
        let trouble = vec![
            Trouble::Status(429, Some(5)),
            Trouble::InStream,
            Trouble::Status(503, Some(5)),
            // Pi tries this one again by itself.
            Trouble::Status(500, None),
        ];
        azure_schedule(
            foundry(),
            "https://cognitiveservices.azure.com",
            trouble,
            "done",
        )
        .await;
    }
}

/// The service says to wait for two hours, more than a call may wait: the
/// run fails one time, with the reason.
#[tokio::test(flavor = "multi_thread")]
async fn a_run_fails_when_the_rate_limit_lasts_too_long() {
    if pi_enabled() {
        let trouble = vec![Trouble::Status(429, Some(7_200_000))];
        azure_schedule(
            foundry(),
            "https://cognitiveservices.azure.com",
            trouble,
            "failed",
        )
        .await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_pr_loop_works_on_github() {
    if pi_enabled() {
        pr_loop(Kind::Github).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_pr_loop_works_with_a_github_app() {
    if pi_enabled() {
        pr_loop(Kind::GithubApp).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_pr_loop_works_on_azure_devops() {
    if pi_enabled() {
        pr_loop(Kind::Ado).await;
    }
}
