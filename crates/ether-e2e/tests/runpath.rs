//! The run path through a sandbox group, end to end: a node with a host
//! group starts `ether-runner` (`runner/`) as the sandbox's command, and the
//! runner drives a fake Pi (`runner/test/fake-pi.ts`) with the `echo` model.
//! The runner reaches the node only through the sandbox's egress proxy,
//! which adds its runner token; it clones and pushes through the node's Git
//! route over its connection, so the sandbox holds no Git credential. The
//! fake Git host is `git http-backend` over a bare repository, next to a
//! small fake GitHub API for the PR.
//!
//! - A run starts, the runner connects, a file changes, the branch is pushed
//!   through the Git route and the run opens its PR; the sandbox is gone.
//! - Stop while the run waits on a question: the run stops, the sandbox is
//!   gone.
//! - The runner dies in the middle of a turn: the run fails with a clear
//!   error once the node sees that the sandbox stopped.
//! - A node dies in the middle of a turn, after a tool call that wrote an
//!   ignored file, a `.env` and a local commit: the run goes on on another
//!   node, in a new sandbox, with all three. The secret is in no diff, step
//!   or pushed commit, and only sealed in the bucket.
//! - The Assistant (a thread with no project) runs through the runner too:
//!   its recall tools go to the node's gateway tool route on the runner
//!   connection, acting as the run. A search finds the person's own history
//!   and not another person's; reading another person's thread is refused.
//! - A project with repositories of two owners: each takes the connection
//!   that covers its owner.
//! - The same run on Azure DevOps, in a project that acts as a team agent
//!   with Agent ID: the sandbox is bound to the agent, the node gets the
//!   agent user's token from a fake Entra (support/fake_entra.rs), and the
//!   Azure DevOps REST calls and Git at `<project>/_git/<repo>` take only
//!   that token (or a person's delegated one); the PR is the agent user's.
//!
//! The runs clone and push the real URL (`https://github.com/team/app.git`,
//! `https://dev.azure.com/org/proj/_git/app`) through the egress layer: the
//! node's egress proxy ends TLS with the deployment's CA, whose certificate
//! the runner puts in the CA variables, and the node adds the credential.
//!
//! It needs Node 22.18 or newer and Git, so it runs only with
//! `ETHER_TEST_RUNNER=1` (the `runner` CI job sets it). The waits poll the
//! thread through the API; their time limit is a guard only.

#[path = "helpers.rs"]
mod helpers;

use crate::fake_entra;
use crate::test_node;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::Router;
use axum::extract::{Json, Path as UrlPath, Request, State};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use data_encoding::BASE64;
use ether::Node;
use ether_checkpoints::Scope;
use ether_config::config::NodeConfig;
use ether_core::checkpoint::CheckpointKey;
use ether_data::effects::OPEN_PR;
use ether_data::model::Query;
use ether_data::notice::{About, Notice};
use ether_data::types::{AuthorKind, EgressCall, GatewayCall, GitCall, Run, Thread, ThreadState};
use ether_git::hosts::GitHosts;
use ether_lease::ObjectStore;
use ether_mesh::node_id;
use ether_runner_protocol::Down;
use ether_sandbox::harness::SandboxKind;
use ether_trust::{CertBody, ManualWall, Membership, OwnerKey, Spaces, TrustRoot};
use reqwest::StatusCode;
use serde_json::{Value, json};
use tempfile::TempDir;

const T0: u64 = 1_800_000_000;
/// A guard only: no wait in these tests should come near it.
const GUARD: Duration = Duration::from_secs(120);

fn enabled() -> bool {
    let on = std::env::var_os("ETHER_TEST_RUNNER").is_some_and(|v| !v.is_empty() && v != "0");
    if !on {
        eprintln!("skipped: set ETHER_TEST_RUNNER=1 to run the run path tests (they need Node)");
    }
    on
}

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// The host kind's runner command for a node in `data`: the test launcher
/// of the runner, which runs it with the fake Pi.
fn host_runner(data: &Path) {
    let launcher = root().join("runner/test/host-runner.ts");
    let cmd = serde_json::to_string(&["node".to_string(), launcher.to_string_lossy().into_owned()])
        .unwrap();
    std::fs::create_dir_all(data).unwrap();
    std::fs::write(data.join("host-runner.json"), cmd).unwrap();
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

    /// Polls `path` until `ok` holds. A failed run that `ok` does not take
    /// ends the wait at once: it would not change any more. The time limit
    /// is only a guard.
    async fn wait(&mut self, what: &str, path: &str, ok: impl Fn(&Value) -> bool) -> Value {
        let end = Instant::now() + GUARD;
        loop {
            let (s, v) = self.send("GET", path, None).await;
            if s == StatusCode::OK && ok(&v) {
                return v;
            }
            assert!(
                v["run"]["state"] != "failed",
                "no {what}, the run failed: {v:#}"
            );
            assert!(Instant::now() < end, "no {what}: {s} {v:#}");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
}

/// The run got where it is in one go: no failed step (such as a runner
/// that died) and so no retry, which would hide the failure.
fn in_one_go(v: &Value) {
    let errors: Vec<&Value> = v["steps"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|s| s["kind"] == "error")
        .collect();
    assert!(errors.is_empty(), "failed steps: {errors:#?}");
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

/// A bare repository at `bare` with one commit on `main`.
fn bare_repo(tmp: &Path, bare: &Path) {
    std::fs::create_dir_all(bare).unwrap();
    git(bare, &["init", "-q", "--bare"]);
    git(bare, &["symbolic-ref", "HEAD", "refs/heads/main"]);
    let seed = tmp.join("seed").join(bare.file_name().unwrap());
    std::fs::create_dir_all(&seed).unwrap();
    git(&seed, &["init", "-q"]);
    std::fs::write(seed.join("README.md"), "# App\n").unwrap();
    // A tool that the runner's setup step installs (runner/test/fake-mise.ts).
    std::fs::write(seed.join(".tool-versions"), "widget 1.2.3\n").unwrap();
    std::fs::write(seed.join(".gitignore"), "/local/\n").unwrap();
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
    let url = bare.to_string_lossy().into_owned();
    git(&seed, &["push", "-q", &url, "HEAD:refs/heads/main"]);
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

// ---- The fake Git host: GitHub's API and Git over HTTP ----

#[derive(Default)]
struct Gh {
    /// The bare repository `team/app`; the others are next to it.
    bare: PathBuf,
    /// (number, head branch, base branch, title, repository)
    pulls: Vec<Pull>,
    /// Descriptions on PRs: (repository, number) -> body.
    descriptions: HashMap<(String, u64), String>,
    /// Comments on PRs: (repository, number, body).
    comments: Vec<(String, u64, String)>,
    /// Repositories (by path) that take no push now.
    no_push: Vec<String>,
    /// The public repositories; the others are private.
    public: Vec<String>,
    /// The tokens that the host takes, each for the repositories of one
    /// owner. None: it takes any token.
    tokens: Vec<(String, String)>,
}

impl Gh {
    /// The folder of a repository, whoever owns it (each has a name of its
    /// own).
    fn bare(&self, name: &str) -> PathBuf {
        let file = format!("{name}.git");
        let root = self.bare.parent().unwrap().parent().unwrap();
        let owners = std::fs::read_dir(root).unwrap();
        owners
            .map(|o| o.unwrap().path().join(&file))
            .find(|p| p.is_dir())
            .unwrap_or_else(|| self.bare.with_file_name(&file))
    }

    /// The owner of `token`, when the host takes only some.
    fn owner(&self, token: &str) -> Option<&str> {
        let t = self.tokens.iter().find(|(t, _)| t == token);
        t.map(|(_, owner)| owner.as_str())
    }
}

type Pull = (u64, String, String, String, String);

type GhS = Arc<Mutex<Gh>>;

fn gh_pull(g: &Gh, p: &Pull) -> Value {
    let bare = g.bare(&p.4);
    json!({
        "number": p.0,
        "html_url": format!("https://github.example/team/{}/pull/{}", p.4, p.0),
        "title": p.3,
        "body": g.descriptions.get(&(p.4.clone(), p.0)),
        "state": "open",
        "merged_at": null,
        "head": {"sha": head_of(&bare, &p.1).unwrap_or_default(), "ref": p.1},
        "base": {"ref": p.2, "repo": {"private": !g.public.contains(&p.4)}},
    })
}

/// GitHub hides what a token does not reach: 404.
async fn only_its_owner(
    State(s): State<GhS>,
    req: Request,
    next: axum::middleware::Next,
) -> Response {
    let auth = req.headers().get("authorization");
    let token = auth
        .and_then(|v| v.to_str().ok()?.strip_prefix("Bearer "))
        .unwrap_or_default();
    let path = req.uri().path().to_string();
    let answer = {
        let g = s.lock().unwrap();
        let owner = g.owner(token);
        match path.strip_prefix("/repos/") {
            _ if g.tokens.is_empty() => None,
            Some(rest) if rest.split('/').next() == owner => None,
            Some(_) => Some(StatusCode::NOT_FOUND.into_response()),
            None if path == "/user/repos" => Some(
                Json(json!([{"full_name": format!("{}/any", owner.unwrap_or("none"))}]))
                    .into_response(),
            ),
            None => None,
        }
    };
    match answer {
        Some(a) => a,
        None => next.run(req).await,
    }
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
        UrlPath((_, r)): UrlPath<(String, String)>,
        axum::extract::Query(q): axum::extract::Query<HashMap<String, String>>,
    ) -> Json<Value> {
        let g = s.lock().unwrap();
        let head = q
            .get("head")
            .and_then(|h| h.split_once(':'))
            .map(|(_, b)| b.to_string())
            .unwrap_or_default();
        let list: Vec<Value> = g
            .pulls
            .iter()
            .filter(|p| p.1 == head && p.4 == r)
            .map(|p| gh_pull(&g, p))
            .collect();
        Json(json!(list))
    }
    async fn open_pull(
        State(s): State<GhS>,
        UrlPath((_, r)): UrlPath<(String, String)>,
        Json(b): Json<Value>,
    ) -> Json<Value> {
        let mut g = s.lock().unwrap();
        let p = (
            g.pulls.iter().filter(|p| p.4 == r).count() as u64 + 1,
            b["head"].as_str().unwrap().to_string(),
            b["base"].as_str().unwrap().to_string(),
            b["title"].as_str().unwrap().to_string(),
            r.clone(),
        );
        g.pulls.push(p.clone());
        g.descriptions.insert(
            (r.clone(), p.0),
            b["body"].as_str().unwrap_or_default().into(),
        );
        Json(gh_pull(&g, &p))
    }
    async fn pull(
        State(s): State<GhS>,
        UrlPath((_, r, n)): UrlPath<(String, String, u64)>,
    ) -> Json<Value> {
        let g = s.lock().unwrap();
        let p = g.pulls.iter().find(|p| p.0 == n && p.4 == r).unwrap();
        Json(gh_pull(&g, p))
    }
    async fn update_pull(
        State(s): State<GhS>,
        UrlPath((_, r, n)): UrlPath<(String, String, u64)>,
        Json(b): Json<Value>,
    ) -> Json<Value> {
        let mut g = s.lock().unwrap();
        let i = g.pulls.iter().position(|p| p.0 == n && p.4 == r).unwrap();
        if let Some(title) = b["title"].as_str() {
            g.pulls[i].3 = title.into();
        }
        if let Some(body) = b["body"].as_str() {
            g.descriptions.insert((r, n), body.into());
        }
        let p = g.pulls[i].clone();
        Json(gh_pull(&g, &p))
    }
    async fn comment(
        State(s): State<GhS>,
        UrlPath((_, r, n)): UrlPath<(String, String, u64)>,
        Json(b): Json<Value>,
    ) -> Response {
        let mut g = s.lock().unwrap();
        let body = b["body"].as_str().unwrap().to_string();
        g.comments.push((r, n, body.clone()));
        let id = g.comments.len();
        (StatusCode::CREATED, Json(json!({"id": id, "body": body}))).into_response()
    }
    async fn empty_checks() -> Json<Value> {
        Json(json!({"total_count": 0, "check_runs": []}))
    }
    async fn empty() -> Json<Value> {
        Json(json!([]))
    }
    async fn branch(
        State(s): State<GhS>,
        UrlPath((_, r, b)): UrlPath<(String, String, String)>,
    ) -> Response {
        let g = s.lock().unwrap();
        match head_of(&g.bare(&r), &b) {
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
        .route("/repos/{o}/{r}", get(repo))
        .route("/repos/{o}/{r}/pulls", get(list_pulls).post(open_pull))
        .route("/repos/{o}/{r}/pulls/{n}", get(pull).patch(update_pull))
        .route("/repos/{o}/{r}/commits/{sha}/check-runs", get(empty_checks))
        .route("/repos/{o}/{r}/pulls/{n}/comments", get(empty))
        .route("/repos/{o}/{r}/pulls/{n}/reviews", get(empty))
        .route(
            "/repos/{o}/{r}/issues/{n}/comments",
            get(empty).post(comment),
        )
        // The protected branches, for the push policy: none.
        .route("/repos/{o}/{r}/branches", get(empty))
        .route("/repos/{o}/{r}/branches/{*b}", get(branch))
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            only_its_owner,
        ))
        .with_state(state)
}

/// Git over HTTP: `git http-backend` over the bare repositories in `root`.
fn git_host(gh: GhS, root: PathBuf) -> Router {
    Router::new().fallback(move |req: Request| {
        let (gh, root) = (gh.clone(), root.clone());
        async move {
            let path = req.uri().path().to_string();
            let basic = req.headers().get("authorization");
            let token = basic
                .and_then(|v| v.to_str().ok()?.strip_prefix("Basic "))
                .and_then(|v| BASE64.decode(v.as_bytes()).ok())
                .and_then(|v| String::from_utf8(v).ok())
                .and_then(|v| v.strip_prefix("x-access-token:").map(String::from))
                .unwrap_or_default();
            let refused = {
                let g = gh.lock().unwrap();
                !g.tokens.is_empty() && path.split('/').nth(1) != g.owner(&token)
            };
            if refused {
                return StatusCode::NOT_FOUND.into_response();
            }
            let closed = |r: &String| path.starts_with(&format!("/{r}.git/"));
            if path.ends_with("/git-receive-pack") && gh.lock().unwrap().no_push.iter().any(closed)
            {
                return (StatusCode::FORBIDDEN, "read only").into_response();
            }
            ether_egress::testing::serve_bare(&root, req, true).await
        }
    })
}

async fn serve(router: Router) -> String {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(l, router).await.unwrap() });
    format!("http://{addr}")
}

// ---- The fake Azure DevOps: REST and Git, Entra tokens only ----

const FIXER_ID: &str = "00000000-0000-0000-0000-00000000f001";
const FIXER_USER: &str = "00000000-0000-0000-0000-00000000f0a1";
const ANA_OID: &str = "00000000-0000-0000-0000-0000000000aa";

#[derive(Default)]
struct Ado {
    bare: PathBuf,
    /// (number, head branch, base branch, title, who opened it)
    pulls: Vec<(u64, String, String, String, String)>,
    /// Who each REST and Git call acted as (None: refused), and the
    /// authorization header.
    calls: Vec<(Option<String>, String)>,
    /// The node's sandboxes folder, and the files in it that held the token
    /// while the runner pushed.
    sandboxes: PathBuf,
    leaked: Option<Vec<PathBuf>>,
}

type AdoS = Arc<Mutex<Ado>>;

const ADO_PROJECT_ID: &str = "6ce954b1-ce1f-45d1-b94d-e6bf2464ba2c";

fn ado_pull(a: &Ado, p: &(u64, String, String, String, String)) -> Value {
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

/// Takes a call only with an agent user token or a person's delegated
/// token; the answer is who it acts as.
fn ado_bearer(s: &AdoS, headers: &axum::http::HeaderMap) -> Result<String, Response> {
    let a = headers
        .get("authorization")
        .map(|v| v.to_str().unwrap().to_string())
        .unwrap_or_default();
    let who = fake_entra::ado_who(&a);
    s.lock().unwrap().calls.push((who.clone(), a));
    who.ok_or_else(|| (StatusCode::UNAUTHORIZED, "no").into_response())
}

fn fake_ado(state: AdoS) -> Router {
    use axum::http::HeaderMap;
    use axum::routing::post;
    macro_rules! guard {
        ($s:expr, $h:expr) => {
            match ado_bearer(&$s, &$h) {
                Ok(who) => who,
                Err(r) => return r,
            }
        };
    }
    async fn connection(State(s): State<AdoS>, h: HeaderMap) -> Response {
        let who = guard!(s, h);
        Json(json!({"authenticatedUser": {"providerDisplayName": who}})).into_response()
    }
    async fn repo(State(s): State<AdoS>, h: HeaderMap) -> Response {
        let _ = guard!(s, h);
        Json(json!({"id": "repo-1", "name": "app", "defaultBranch": "refs/heads/main"}))
            .into_response()
    }
    async fn list_pulls(
        State(s): State<AdoS>,
        h: HeaderMap,
        axum::extract::Query(q): axum::extract::Query<HashMap<String, String>>,
    ) -> Response {
        let _ = guard!(s, h);
        let a = s.lock().unwrap();
        let source = q
            .get("searchCriteria.sourceRefName")
            .cloned()
            .unwrap_or_default();
        let list: Vec<Value> = a
            .pulls
            .iter()
            .filter(|p| format!("refs/heads/{}", p.1) == source)
            .map(|p| ado_pull(&a, p))
            .collect();
        Json(json!({"count": list.len(), "value": list})).into_response()
    }
    async fn open_pull(State(s): State<AdoS>, h: HeaderMap, Json(b): Json<Value>) -> Response {
        let who = guard!(s, h);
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
            who,
        );
        a.pulls.push(p.clone());
        Json(ado_pull(&a, &p)).into_response()
    }
    async fn pull(
        State(s): State<AdoS>,
        h: HeaderMap,
        UrlPath((_, _, n)): UrlPath<(String, String, u64)>,
    ) -> Response {
        let _ = guard!(s, h);
        let a = s.lock().unwrap();
        let p = a.pulls.iter().find(|p| p.0 == n).unwrap();
        Json(ado_pull(&a, p)).into_response()
    }
    async fn empty(State(s): State<AdoS>, h: HeaderMap) -> Response {
        let _ = guard!(s, h);
        Json(json!({"count": 0, "value": []})).into_response()
    }
    const REPO: &str = "/org/{p}/_apis/git/repositories/{r}";
    const PRS: &str = "/org/{p}/_apis/git/repositories/{r}/pullrequests";
    Router::new()
        .route("/org/_apis/connectionData", get(connection))
        .route(REPO, get(repo))
        .route(PRS, get(list_pulls).post(open_pull))
        .route(&format!("{PRS}/{{n}}"), get(pull))
        .route(&format!("{PRS}/{{n}}/iterations"), get(empty))
        .route(&format!("{PRS}/{{n}}/statuses"), get(empty))
        .route(&format!("{PRS}/{{n}}/threads"), get(empty).post(empty))
        .route(&format!("{PRS}/{{n}}/reviewers"), get(empty))
        .route(&format!("{REPO}/refs"), get(empty))
        .route("/org/{p}/_apis/policy/evaluations", get(empty))
        .route("/org/{p}/_apis/policy/configurations", get(empty))
        .route("/org/{p}/_apis/wit/wiql", post(empty))
        .with_state(state)
}

/// Git over HTTP at `/<project>/_git/<repo>`, with an Entra token only.
/// At the push, while the runner's sandbox is there, it looks for the token
/// in every file of the sandboxes.
fn ado_git_host(s: AdoS, root: PathBuf) -> Router {
    Router::new().fallback(move |req: Request| {
        let (s, root) = (s.clone(), root.clone());
        async move {
            if let Err(r) = ado_bearer(&s, req.headers()) {
                return r;
            }
            if req.uri().path().ends_with("/git-receive-pack") {
                let dir = s.lock().unwrap().sandboxes.clone();
                // The very token of this push, anywhere in the sandboxes.
                let token = req.headers()["authorization"]
                    .to_str()
                    .unwrap()
                    .trim_start_matches("Bearer ")
                    .to_string();
                let found = files_with(&dir, &token);
                let mut a = s.lock().unwrap();
                assert!(
                    std::fs::read_dir(&dir).is_ok_and(|mut d| d.next().is_some()),
                    "the sandbox is there at the push"
                );
                a.leaked.get_or_insert_with(Vec::new).extend(found);
            }
            ether_egress::testing::serve_bare(&root, req, true).await
        }
    })
}

/// The run has the tokens that the provider told in its answers (Echo: 150
/// for each call), not those of the runner's report (the fake Pi says 1000
/// times as many).
async fn counted_by_the_gateway(w: &World, run: &str) {
    let sp = &w.node.app().spaces;
    let calls = sp
        .first::<GatewayCall>(&w.space, Some(run))
        .await
        .unwrap()
        .into_iter()
        .filter(|c| c.path == "chat/completions" && c.status == 200)
        .collect::<Vec<_>>();
    assert!(!calls.is_empty());
    let sum: u64 = calls.iter().map(GatewayCall::tokens).sum();
    assert_eq!(sum, 150 * calls.len() as u64, "{calls:?}");
    let r = sp.get::<Run>(&w.space, run).await.unwrap().unwrap();
    assert_eq!(r.tokens, sum);
}

/// The run's Git went to `host` at its real URL through the egress layer:
/// each connection there was ruled (TLS ended at the proxy) and none was
/// refused, and no connection passed undecrypted.
async fn assert_egress(w: &World, run: &str, host: &str) {
    let recs = w
        .node
        .app()
        .spaces
        .first::<EgressCall>(&w.space, Some(run))
        .await
        .unwrap();
    let git: Vec<_> = recs.iter().filter(|r| r.host == host).collect();
    assert!(!git.is_empty(), "{recs:?}");
    assert!(
        git.iter()
            .all(|r| r.mode == "ruled" && r.port == 443 && !r.result.starts_with("refused")),
        "{recs:?}"
    );
    assert!(recs.iter().all(|r| r.mode != "pass"), "{recs:?}");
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

// ---- The node ----

struct World {
    _tmp: TempDir,
    node: Node,
    owner: OwnerKey,
    trust: TrustRoot,
    cfg: NodeConfig,
    c: Client,
    bare: PathBuf,
    gh: GhS,
    ado: AdoS,
    space: String,
    project: String,
    backend: String,
    /// The person who claimed the node, and the person's own space.
    ana: (String, String),
}

impl World {
    fn sandbox_dir(&self, name: &str) -> PathBuf {
        self._tmp.path().join("node").join("sandboxes").join(name)
    }

    fn sandboxes(&self) -> Vec<String> {
        let dir = self._tmp.path().join("node").join("sandboxes");
        std::fs::read_dir(dir)
            .map(|d| {
                d.filter_map(|e| e.ok())
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Sends `text` in the thread at `path`, and waits for the end of its
    /// run.
    async fn message(&mut self, path: &str, text: &str) -> Value {
        let to = format!("{path}/messages");
        let v = self.c.ok("POST", &to, json!({"text": text})).await;
        self.done(path, v["run"]["id"].as_str().unwrap()).await
    }

    /// The thread when `run` is done, in one go, and its PRs are open.
    async fn done(&mut self, path: &str, run: &str) -> Value {
        let v = self
            .c
            .wait("the end of the run", path, |v| {
                // The thread's own state is the write after the run's.
                v["run"]["id"] == run
                    && v["run"]["state"] == "done"
                    && v["thread"]["state"] != "running"
            })
            .await;
        in_one_go(&v);
        // The outbox opens the PRs after the end of the run.
        let end = Instant::now() + GUARD;
        while self.opens_prs(run).await {
            assert!(Instant::now() < end, "the PRs of {run} do not open");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        self.c.ok("GET", path, Value::Null).await
    }

    async fn opens_prs(&self, run: &str) -> bool {
        let q = Query::Outbox {
            due: None,
            state: Some("to_do".into()),
            key: None,
            limit: None,
        };
        let rows = self.node.app().spaces.query(&self.space, q).await.unwrap();
        let mut rows = rows.as_array().unwrap().iter();
        rows.any(|e| e["kind"] == OPEN_PR && e["payload"]["run"] == run)
    }

    /// The branches of the repository on the host.
    fn branches(&self) -> Vec<String> {
        git(&self.bare, &["branch", "--format=%(refname:short)"])
            .lines()
            .map(String::from)
            .collect()
    }

    /// The model calls of a run.
    async fn model_calls(&self, run: &str) -> usize {
        let spaces = &self.node.app().spaces;
        let calls = spaces.first::<GatewayCall>(&self.space, Some(run)).await;
        calls.unwrap().len()
    }

    /// A thread of the project with `text`; its path.
    async fn thread(&mut self, text: &str) -> String {
        let t = self
            .c
            .ok(
                "POST",
                "/threads",
                json!({"project": self.project, "text": text, "backend": self.backend}),
            )
            .await;
        self.space = t["thread"]["space"].as_str().unwrap().to_string();
        let thread = t["thread"]["id"].as_str().unwrap();
        format!("/s/{}/threads/{thread}", self.space)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum On {
    Github,
    /// Azure DevOps with Microsoft Entra: the project acts as an agent
    /// with Agent ID.
    Ado,
}

/// A node of the deployment, with a folder and sandboxes of its own.
async fn start_node(
    tmp: &Path,
    name: &str,
    owner: &OwnerKey,
    trust: &TrustRoot,
    cfg: &NodeConfig,
) -> Node {
    let dir = tmp.join(name);
    host_runner(&dir);
    let id = node_id(&dir).unwrap().to_string();
    let m = Membership {
        trust: trust.clone(),
        cert: owner.certify(&CertBody::new("dep-1", &id, name, Spaces::All, T0)),
    };
    Node::start(&dir, cfg, Some(m), ManualWall::new(T0))
        .await
        .expect("node starts")
}

async fn world() -> World {
    world_on(On::Github).await
}

async fn world_on(on: On) -> World {
    world_with(on, |_| {}).await
}

async fn world_with(on: On, set: impl FnOnce(&mut NodeConfig)) -> World {
    let tmp = TempDir::new().unwrap();
    let repos = tmp.path().join("git");
    let bare = match on {
        On::Github => repos.join("team").join("app.git"),
        On::Ado => repos.join("proj").join("_git").join("app"),
    };
    bare_repo(tmp.path(), &bare);
    let gh: GhS = Arc::new(Mutex::new(Gh {
        bare: bare.clone(),
        ..Default::default()
    }));
    let ado: AdoS = Arc::new(Mutex::new(Ado {
        bare: bare.clone(),
        sandboxes: tmp.path().join("node").join("sandboxes"),
        ..Default::default()
    }));
    let hosts = match on {
        On::Github => GitHosts {
            github_api: Some(serve(fake_github(gh.clone())).await),
            github_git: Some(serve(git_host(gh.clone(), repos)).await),
            ..Default::default()
        },
        On::Ado => GitHosts {
            ado_git: Some(serve(ado_git_host(ado.clone(), repos)).await),
            ..Default::default()
        },
    };
    let entra = match on {
        On::Github => None,
        On::Ado => {
            let f = fake_entra::start().await;
            fake_entra::add_agent(&f, FIXER_ID, FIXER_USER, "fixer-agent@example.test");
            fake_entra::next_person(&f, "sub-ana", "Ana", ANA_OID, fake_entra::ADMIN);
            Some(f)
        }
    };
    let ado_rest = serve(fake_ado(ado.clone())).await;

    let owner = OwnerKey::generate();
    let trust = TrustRoot {
        deployment: "dep-1".into(),
        owners: vec![owner.id()],
    };
    let mut cfg = test_node::config(tmp.path().join("referee"), vec!["default".into()]);
    cfg.slots = 1;
    cfg.sandbox = SandboxKind::Host;
    cfg.pr_poll_ms = 100;
    cfg.git_hosts = hosts;
    cfg.entra = entra.as_ref().map(fake_entra::config);
    cfg.checkpoint_key = Some(CheckpointKey::try_from(BASE64.encode(&[7u8; 32])).unwrap());
    set(&mut cfg);
    let node = start_node(tmp.path(), "node", &owner, &trust, &cfg).await;

    let mut c = Client {
        http: reqwest::Client::new(),
        base: format!("http://{}", node.http()),
        cookie: None,
    };
    let me = match &entra {
        // With Entra there are no claims: Ana signs in with Microsoft (the
        // admin group makes her an owner).
        Some(_) => {
            let mut b = fake_entra::Browser::new(&c.base);
            b.sign_in().await.unwrap();
            c.cookie = Some(format!("ether_session={}", b.session().unwrap()));
            let (s, me) = c.send("GET", "/me", None).await;
            assert_eq!(s, StatusCode::OK, "{me}");
            me["person"].clone()
        }
        None => {
            let (code, _) = node.app().new_claim(true).await.unwrap();
            c.ok("POST", "/claim", json!({"code": code, "name": "Ana"}))
                .await
        }
    };
    let be = c
        .ok(
            "POST",
            "/backends",
            json!({"name": "Echo", "kind": "echo", "models": ["echo"], "default_model": "echo"}),
        )
        .await;
    let p = match on {
        On::Github => {
            c.ok(
                "POST",
                "/git",
                json!({"host": "github", "token": "gh-test-token"}),
            )
            .await;
            c.ok(
                "POST",
                "/projects",
                json!({"name": "App", "host": "github", "repo": "team/app"}),
            )
            .await
        }
        On::Ado => {
            c.ok(
                "POST",
                "/git",
                json!({"host": "azure_devops", "auth": "entra", "org": format!("{ado_rest}/org")}),
            )
            .await;
            // A team agent with Agent ID; the project acts as it.
            let a = c
                .ok(
                    "POST",
                    "/agents",
                    json!({"name": "Fixer", "backend": be["id"], "projects": []}),
                )
                .await;
            let agent = a["id"].as_str().unwrap();
            c.ok(
                "PATCH",
                &format!("/agents/{agent}"),
                json!({"agent_id": {"identity_client_id": FIXER_ID, "user": FIXER_USER}}),
            )
            .await;
            c.ok(
                "POST",
                "/projects",
                json!({"name": "App", "host": "azure_devops", "repo": "proj/app", "agent": agent}),
            )
            .await
        }
    };
    World {
        _tmp: tmp,
        node,
        owner,
        trust,
        cfg,
        c,
        bare,
        gh,
        ado,
        space: String::new(),
        project: p["id"].as_str().unwrap().to_string(),
        backend: be["id"].as_str().unwrap().to_string(),
        ana: (
            me["id"].as_str().unwrap().to_string(),
            me["space"].as_str().unwrap().to_string(),
        ),
    }
}

/// A past thread with one message from `person`, written straight into
/// `space` (no run starts for it): history for recall.
async fn past_thread(node: &Node, space: &str, id: &str, person: &str, text: &str) {
    let app = node.app();
    let now = ether_data::util::now_ms();
    let t: Thread = serde_json::from_value(json!({
        "id": id, "space": space, "project": null, "repo": null, "title": text,
        "created_by": person, "worker": "Assistant", "state": "done", "run": null,
        "work_item": null, "pr": null, "created": now, "updated": now,
    }))
    .unwrap();
    assert_eq!(t.state, ThreadState::Done);
    app.spaces.put(space, &t).await.unwrap();
    app.add_message(space, id, AuthorKind::Person, person, "Someone", text, None)
        .await
        .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_through_the_runner_pushes_through_the_git_route() {
    if !enabled() {
        return;
    }
    let mut w = world().await;
    let path = w.thread("Write the notes").await;
    let v =
        w.c.wait("the run with a PR", &path, |v| {
            v["run"]["state"] == "done" && v["thread"]["prs"][0]["number"] == 1
        })
        .await;
    in_one_go(&v);
    let run = v["run"]["id"].as_str().unwrap().to_string();
    let branch = v["thread"]["prs"][0]["branch"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(branch.starts_with("ether/write-the-notes-"), "{branch}");

    // The branch reached the host with the file that the agent wrote.
    let head = head_of(&w.bare, &branch).expect("the branch is pushed");
    let notes = git(&w.bare, &["show", &format!("{head}:ether-notes.md")]);
    assert!(notes.contains("Task: Write the notes"), "{notes}");
    let log = git(&w.bare, &["log", "--format=%an <%ae>|%s", "-1", &head]);
    assert!(log.ends_with("|Write the notes"), "{log}");
    assert_eq!(w.gh.lock().unwrap().pulls.len(), 1);

    counted_by_the_gateway(&w, &run).await;

    // It went through the Git route: the clone and the push are in the
    // run's Git audit.
    let calls = w
        .node
        .app()
        .spaces
        .first::<GitCall>(&w.space, Some(&run))
        .await
        .unwrap();
    let text = serde_json::to_string(&calls).unwrap();
    assert!(text.contains("receive-pack"), "{text}");
    assert!(text.contains("upload-pack"), "{text}");
    // The runner used the real URL through the egress layer: TLS ended at
    // the node's egress proxy with the deployment's CA, the credential added
    // there, one `egresscall` record per connection.
    assert_egress(&w, &run, "github.com").await;

    // The run's changes came from the runner's checkpoints.
    assert_eq!(
        v["run"]["repos"][0]["changes"]["files"][0]["path"],
        "ether-notes.md"
    );
    // The steps: set up, the push and the PR.
    let titles: Vec<String> = v["steps"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["title"].as_str().unwrap().to_string())
        .collect();
    // The project's tools: installed before the first message, a setup step.
    assert!(titles[0].starts_with("Set up on "), "{titles:?}");
    assert!(
        titles[1].starts_with("Installed widget 1.2.3 ("),
        "{titles:?}"
    );
    assert_eq!(v["steps"][1]["kind"], "setup");
    assert_eq!(v["steps"][1]["detail"], "From .tool-versions");
    assert!(titles.contains(&format!("Pushed {branch}")), "{titles:?}");
    assert!(titles.contains(&"Opened PR #1".to_string()), "{titles:?}");

    // The sandbox stays for the next message. In the meantime something the
    // agent started writes a file there.
    let kept = w.sandboxes();
    assert_eq!(kept.len(), 1);
    let notes = files_with(&w.sandbox_dir(&kept[0]), "Task: Write the notes");
    let work = notes
        .iter()
        .find(|p| p.ends_with("ether-notes.md"))
        .expect("the work folder")
        .parent()
        .unwrap()
        .to_path_buf();
    std::fs::create_dir_all(work.join("local")).unwrap();
    std::fs::write(work.join("local/late.txt"), "written while idle\n").unwrap();

    // The next message goes on there, with the real runner: no new clone, no
    // install, the file is still there, and the push goes on the same PR.
    w.c.ok(
        "POST",
        &format!("{path}/messages"),
        json!({"text": "Write the notes once more"}),
    )
    .await;
    let v =
        w.c.wait("the second run", &path, |v| {
            v["run"]["id"] != *run && v["run"]["state"] == "done"
        })
        .await;
    in_one_go(&v);
    let steps = v["steps"].to_string();
    assert!(
        steps.contains("Continued in the same sandbox on "),
        "{steps}"
    );
    assert_eq!(w.sandboxes(), kept);
    let late = std::fs::read_to_string(work.join("local/late.txt")).unwrap();
    assert_eq!(late, "written while idle\n");
    let head2 = head_of(&w.bare, &branch).expect("the branch is there");
    assert_ne!(head2, head);
    assert_eq!(git(&w.bare, &["rev-parse", &format!("{head2}^")]), head);
    assert_eq!(w.gh.lock().unwrap().pulls.len(), 1);
    // The run's first checkpoint saved that file: it is in the store.
    let id = v["run"]["id"].as_str().unwrap();
    let query = ether_data::model::Query::Get {
        kind: "runstate".into(),
        id: id.into(),
    };
    let spaces = &w.node.app().spaces;
    let st = spaces.query(&w.space, query).await.unwrap();
    let thread = v["thread"]["id"].as_str().unwrap();
    // The person's own run: the owner counts only for secret files.
    let scope = Scope {
        deployment: "dep-1".into(),
        space: w.space.clone(),
        thread: thread.into(),
        owner: String::new(),
        meter: Default::default(),
    };
    let mut manifest = Vec::new();
    for r in st["files"]["manifest"].as_array().expect("a manifest") {
        let piece = scope.on_get(&w.node.app().step_files, String::new(), r.as_str().unwrap());
        let Down::FileData { data: Some(d), .. } = piece.await else {
            panic!("the piece is not stored");
        };
        manifest.extend(BASE64.decode(d.as_bytes()).unwrap());
    }
    let manifest = String::from_utf8(manifest).unwrap();
    assert!(manifest.contains("local/late.txt"), "{manifest}");

    // The node stops: its own machine's sandboxes end with it.
    let dir = w.sandbox_dir(&kept[0]);
    w.node.stop().await;
    assert!(!dir.exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn an_agent_sets_the_pr_title_and_description_for_its_repository() {
    if !enabled() {
        return;
    }
    let mut w = world().await;
    let pr_title = "Chosen title from the project agent";
    let pr_description = "A description with a false marker: <!-- ether:not-the-marker -->";
    let task = format!(
        "Write the notes\nthen tool write {}\nthen tool ether_pr_describe {}\n",
        json!({"path": "app/ether-notes.md", "content": "Task: Write the notes\n"}),
        json!({"repository": "team/app", "title": pr_title, "description": pr_description})
    );
    let path = w.thread(&task).await;
    let v =
        w.c.wait("the run with the agent-described PR", &path, |v| {
            v["run"]["state"] == "done" && v["thread"]["prs"][0]["number"] == 1
        })
        .await;
    in_one_go(&v);
    let branch = v["thread"]["prs"][0]["branch"].as_str().unwrap();
    let head = head_of(&w.bare, branch).expect("the branch is pushed");
    let log = git(&w.bare, &["log", "--format=%s", "-1", &head]);
    assert_eq!(log, pr_title);

    {
        let gh = w.gh.lock().unwrap();
        assert_eq!(gh.pulls.len(), 1);
        assert_eq!(gh.pulls[0].3, pr_title);
        let body = &gh.descriptions[&(String::from("app"), 1)];
        assert!(body.contains(pr_description), "{body}");
        assert!(body.contains("Opened by"), "{body}");
        assert!(
            body.ends_with("-->"),
            "the hidden marker is at the end: {body}"
        );
        assert!(body.rfind("<!-- ether:").unwrap() > body.find(pr_description).unwrap());
    }

    let previous_run = v["run"]["id"].as_str().unwrap().to_string();
    let revised_title = "Revised title from the project agent";
    let revised_description = "Updated description for the existing PR";
    let update = format!(
        "Write the notes again\nthen tool write {}\nthen tool ether_pr_describe {}\n",
        json!({"path": "app/ether-notes.md", "content": "Task: Revised notes\n"}),
        json!({"repository": "team/app", "title": revised_title, "description": revised_description})
    );
    w.c.ok("POST", &format!("{path}/messages"), json!({"text": update}))
        .await;
    let v =
        w.c.wait("the updated PR title and description", &path, |v| {
            let gh = w.gh.lock().unwrap();
            v["run"]["id"] != previous_run
                && v["run"]["state"] == "done"
                && v["thread"]["prs"][0]["title"] == revised_title
                && gh.pulls.iter().any(|p| p.3 == revised_title)
                && gh.descriptions[&(String::from("app"), 1)].contains(revised_description)
        })
        .await;
    in_one_go(&v);
    assert_eq!(v["thread"]["prs"][0]["title"], revised_title);
    let branch = v["thread"]["prs"][0]["branch"].as_str().unwrap();
    let head = head_of(&w.bare, branch).expect("the updated branch is pushed");
    assert_eq!(
        git(&w.bare, &["log", "--format=%s", "-1", &head]),
        revised_title
    );
    let gh = w.gh.lock().unwrap();
    assert_eq!(gh.pulls.len(), 1);
    assert_eq!(gh.pulls[0].3, revised_title);
    let body = &gh.descriptions[&(String::from("app"), 1)];
    assert!(body.contains(revised_description), "{body}");
    assert!(body.contains("Opened by"), "the Ether footer stays: {body}");
    assert!(body.ends_with("-->"), "the hidden marker stays: {body}");
}

/// The same run on Azure DevOps in a project that acts as a team agent
/// with Agent ID: the run's sandbox is bound to the agent, the runner
/// clones and pushes through the Git route as `<org host>/org/proj/app`,
/// the node adds the agent user's token, the PR opens through the Azure
/// DevOps API as the agent user, and the sandbox never holds the token.
#[tokio::test(flavor = "multi_thread")]
async fn a_run_on_azure_devops_pushes_and_opens_its_pr_as_the_agent_user() {
    if !enabled() {
        return;
    }
    let mut w = world_on(On::Ado).await;
    let path = w.thread("Write the notes").await;
    let v =
        w.c.wait("the run with a PR", &path, |v| {
            v["run"]["state"] == "done" && v["thread"]["prs"][0]["number"] == 1
        })
        .await;
    in_one_go(&v);
    let run = v["run"]["id"].as_str().unwrap().to_string();
    let branch = v["thread"]["prs"][0]["branch"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(branch.starts_with("ether/write-the-notes-"), "{branch}");
    assert!(
        v["thread"]["prs"][0]["url"]
            .as_str()
            .unwrap_or_default()
            .ends_with("/org/proj/_git/app/pullrequest/1"),
        "{v:#}"
    );

    // The branch reached the host with the agent's file; the PR is on the
    // default branch.
    let head = head_of(&w.bare, &branch).expect("the branch is pushed");
    let notes = git(&w.bare, &["show", &format!("{head}:ether-notes.md")]);
    assert!(notes.contains("Task: Write the notes"), "{notes}");
    let agent_user = format!("agent-user:{FIXER_USER}");
    let tokens: Vec<String> = {
        let a = w.ado.lock().unwrap();
        assert_eq!(a.pulls.len(), 1);
        assert_eq!(a.pulls[0].2, "main");
        // The agent user opened the PR.
        assert_eq!(a.pulls[0].4, agent_user);
        // Every call to Azure DevOps had an Entra token: Ana's own when she
        // connected Azure DevOps, then the agent user's for the whole run.
        // Never the deployment's own identity.
        let whos: Vec<Option<String>> = a.calls.iter().map(|c| c.0.clone()).collect();
        let first_agent = whos
            .iter()
            .position(|w| w.as_deref() == Some(&*agent_user))
            .expect("calls as the agent user");
        assert!(
            whos[..first_agent]
                .iter()
                .all(|w| *w == Some(format!("person:{ANA_OID}"))),
            "{whos:?}"
        );
        assert!(
            whos[first_agent..]
                .iter()
                .all(|w| w.as_deref() == Some(&*agent_user)),
            "{whos:?}"
        );
        // The sandbox was there at the push, and no file in it held the token.
        assert_eq!(a.leaked, Some(Vec::new()), "the token was in the sandbox");
        a.calls.iter().map(|c| c.1.clone()).collect()
    };
    // The run's sandbox was bound to the agent, in the deployment's records.
    let bound: Vec<ether_data::types::SandboxIdentity> = w
        .node
        .app()
        .spaces
        .first(ether_data::model::DEPLOYMENT, None)
        .await
        .unwrap();
    let b = bound
        .iter()
        .find(|b| b.run == run)
        .expect("the sandbox's binding");
    assert!(
        matches!(&b.acts_as, ether_data::types::ActsAs::Agent { .. }),
        "{:?}",
        b.acts_as
    );

    // Through the Git route, named for the Azure DevOps repository.
    let calls = w
        .node
        .app()
        .spaces
        .first::<GitCall>(&w.space, Some(&run))
        .await
        .unwrap();
    assert!(
        calls.iter().all(|c| c.repo.ends_with("/org/proj/app")),
        "{calls:?}"
    );
    let text = serde_json::to_string(&calls).unwrap();
    assert!(text.contains("receive-pack"), "{text}");
    // No token is in the audit, nor anywhere in the thread.
    for t in &tokens {
        let t = t.trim_start_matches("Bearer ");
        assert!(!text.contains(t), "{text}");
        assert!(!v.to_string().contains(t));
    }
    assert_egress(&w, &run, "dev.azure.com").await;
    assert_eq!(w.sandboxes().len(), 1, "kept for the next message");
    w.node.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn stop_while_the_runner_waits_on_a_question() {
    if !enabled() {
        return;
    }
    let mut w = world().await;
    let path = w.thread("Move the route, ask me first").await;
    let v =
        w.c.wait("the question", &path, |v| {
            v["run"]["state"] == "needs_input"
        })
        .await;
    assert_eq!(
        v["run"]["question"]["text"], "Keep the old route as a redirect?",
        "{v:#}"
    );
    in_one_go(&v);
    assert_eq!(w.sandboxes().len(), 1, "the sandbox runs");
    w.c.ok("POST", &format!("{path}/stop"), json!({})).await;
    w.c.wait("the stop", &path, |v| v["run"]["state"] == "stopped")
        .await;
    assert_eq!(w.sandboxes(), Vec::<String>::new());
    // Nothing was pushed.
    assert_eq!(
        git(&w.bare, &["for-each-ref", "--format=%(refname)"]),
        "refs/heads/main"
    );
    w.node.stop().await;
}

/// A turn that ends well leaves a notice for the person who started it (see
/// notifications.rs for what comes of it), a turn that they stopped leaves none.
#[tokio::test(flavor = "multi_thread")]
async fn only_a_turn_that_ends_well_leaves_a_notice() {
    if !enabled() {
        return;
    }
    // No leader sends and removes it here.
    let mut w = world_with(On::Github, |c| c.scheduler = false).await;
    let path = w.thread("Say hello").await;
    let v = w.c.ok("GET", &path, Value::Null).await;
    let first = v["run"]["id"].as_str().unwrap().to_string();
    let space = w.space.clone();
    let app = w.node.app().clone();
    let notices = async || app.spaces.every::<Notice>(&space, None).await.unwrap();
    w.done(&path, &first).await;
    let got = notices().await;
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].person, w.ana.0);
    assert_eq!(got[0].about, About::Finished { run: Some(first) });

    // The next turn, in the sandbox that stayed.
    w.message(&path, "Say it again").await;
    assert_eq!(notices().await.len(), 2);

    let path = w.thread("Move the route, ask me first").await;
    w.c.wait("the question", &path, |v| {
        v["run"]["state"] == "needs_input"
    })
    .await;
    w.c.ok("POST", &format!("{path}/stop"), json!({})).await;
    w.c.wait("the stop", &path, |v| {
        v["run"]["state"] == "stopped" && v["thread"]["state"] != "running"
    })
    .await;
    assert_eq!(notices().await.len(), 2);
    w.node.stop().await;
}

/// What the fake Pi writes into `.env` (runner/test/fake-pi.ts).
const ENV_SECRET: &str = "only-in-the-env-file";

/// What the space has now is in the bucket; then node A dies with its
/// sandbox, and node B, which is there already, takes its runs.
async fn move_to_node_b(w: &mut World) {
    let b = start_node(w._tmp.path(), "node-b", &w.owner, &w.trust, &w.cfg).await;
    for s in [ether_data::model::DEPLOYMENT, w.space.as_str()] {
        let app = w.node.app();
        let (now, _) = app.spaces.shipped(s).await.expect("led by node A");
        let end = Instant::now() + GUARD;
        while app.spaces.shipped(s).await.expect("led by node A").1 < now {
            assert!(Instant::now() < end, "no ship of {s}");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
    let a = std::mem::replace(&mut w.node, b);
    a.abort().await;
    let skew = w.cfg.run_lease_ms + 60_000;
    w.node
        .app()
        .set_clock(move || ether_data::util::now_ms() + skew);
    w.c.base = format!("http://{}", w.node.http());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_stopped_in_a_turn_goes_on_elsewhere_with_its_files_and_commits() {
    if !enabled() {
        return;
    }
    let mut w = world().await;
    let path = w.thread("Write the notes, keep the state").await;
    let space = w.space.clone();
    // The tool call is committed, with the checkpoint before it. The fake Pi
    // waits then for ever: the turn does not end. The view reads the run
    // before the steps, so the step can show one answer before the changes.
    let v =
        w.c.wait("the tool call and the changes", &path, |v| {
            v["steps"]
                .as_array()
                .is_some_and(|s| s.iter().any(|s| s["kind"] == "tool"))
                && !v["run"]["repos"][0]["changes"].is_null()
        })
        .await;
    assert_eq!(v["run"]["state"], "running", "{v:#}");
    let run = v["run"]["id"].as_str().unwrap().to_string();
    let changes = v["run"]["repos"][0]["changes"].to_string();
    assert!(changes.contains("ether-notes.md"), "{changes}");
    assert!(!changes.contains(".env"), "{changes}");

    move_to_node_b(&mut w).await;

    let v =
        w.c.wait("the run with a PR on node B", &path, |v| {
            v["run"]["state"] == "done" && v["thread"]["prs"][0]["number"] == 1
        })
        .await;
    in_one_go(&v);
    assert_eq!(v["run"]["id"], *run);
    // Each call once, those of the lost node too.
    counted_by_the_gateway(&w, v["run"]["id"].as_str().unwrap()).await;
    let branch = v["thread"]["prs"][0]["branch"].as_str().unwrap();
    let head = head_of(&w.bare, branch).expect("the branch is pushed");

    // What the agent had at its next step, as the fake Pi wrote it down.
    let found = git(&w.bare, &["show", &format!("{head}:resumed.json")]);
    let found: Value = serde_json::from_str(&found).unwrap();
    assert_eq!(found["ignored"], "an ignored file\n", "{found:#}");
    assert_eq!(found["env"], true, "{found:#}");
    assert_eq!(found["kept"], "from the keep folder\n", "{found:#}");
    assert_eq!(found["log"][0], "A local step", "{found:#}");
    assert_eq!(found["branch"], branch, "{found:#}");
    assert_eq!(
        found["status"],
        json!(["A  staged.txt", "?? .env", "?? ether-notes.md"]),
        "{found:#}"
    );
    // The agent is told of the file that was too large, and of the cache.
    let told = found["told"].as_str().unwrap();
    assert!(
        told.contains("- app/local/big.bin (20 MiB, too large)"),
        "{told}"
    );
    assert!(told.contains("local/node_modules"), "{told}");
    // Not in the system prompt: a change there makes newer Claude models
    // refuse the conversation so far.
    let system = found["system"].as_str().unwrap();
    assert!(!system.contains("big.bin"), "{system}");

    // The local commit is pushed as a commit; the secret file is in none.
    let log = git(&w.bare, &["log", "--format=%s", &format!("main..{head}")]);
    assert_eq!(log, "Write the notes, keep the state\nA local step");
    let names = git(&w.bare, &["log", "--format=", "--name-only", &head]);
    assert!(!names.contains(".env"), "{names}");
    assert_eq!(files_with(&w.bare, ENV_SECRET), Vec::<PathBuf>::new());
    // The run says that it kept the file out, by its path only.
    let steps = v["steps"].to_string();
    assert!(
        steps.contains("Kept secret files out of the commit"),
        "{steps}"
    );
    assert!(steps.contains(".env"), "{steps}");
    assert!(!v.to_string().contains(ENV_SECRET), "{v:#}");
    // No object of the bucket and no file of a node has it in the clear.
    assert_eq!(
        files_with(w._tmp.path(), ENV_SECRET)
            .into_iter()
            .filter(|p| !p.components().any(|c| c.as_os_str() == "sandboxes"))
            .collect::<Vec<_>>(),
        Vec::<PathBuf>::new()
    );
    assert!(
        !w.node
            .app()
            .spaces
            .bucket()
            .list(&format!("files/{space}/"))
            .await
            .unwrap()
            .is_empty()
    );
    w.node.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_lost_runner_fails_the_run_clearly() {
    if !enabled() {
        return;
    }
    let mut w = world().await;
    let path = w.thread("Please lose the runner").await;
    let v =
        w.c.wait("the failed run", &path, |v| v["run"]["state"] == "failed")
            .await;
    let error = v["run"]["error"].as_str().unwrap_or_default();
    assert!(
        error.contains("the runner's sandbox stopped"),
        "the error: {error}"
    );
    assert_eq!(w.sandboxes(), Vec::<String>::new());
    w.node.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_assistant_recalls_through_the_runner_within_its_scope() {
    if !enabled() {
        return;
    }
    let mut w = world().await;
    let (ana, ana_space) = w.ana.clone();
    // Ben joins and keeps his personal space on this node: his history is
    // here, but not Ana's to read.
    let (st, inv) = w.c.send("POST", "/invites", None).await;
    assert_eq!(st, StatusCode::OK, "{inv}");
    let mut ben = Client {
        http: reqwest::Client::new(),
        base: w.c.base.clone(),
        cookie: None,
    };
    let b = ben
        .ok(
            "POST",
            "/claim",
            json!({"code": inv["code"], "name": "Ben"}),
        )
        .await;
    let (ben_id, ben_space) = (
        b["id"].as_str().unwrap().to_string(),
        b["space"].as_str().unwrap().to_string(),
    );
    let here = w.node.app().node_id.clone();
    let (st, v) = ben
        .send("PUT", &format!("/me/space-nodes/{here}"), None)
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    w.node.sync_people().await.unwrap();
    past_thread(
        &w.node,
        &ana_space,
        "th-ana-roof",
        &ana,
        "The roofer quoted 12400 for slate tiles",
    )
    .await;
    past_thread(
        &w.node,
        &ben_space,
        "th-ben-roof",
        &ben_id,
        "Secret roofer budget of 9900",
    )
    .await;

    // An Assistant thread (no project) that searches: it runs through the
    // runner (a host node with no Pi on it has no stdio path to take) and
    // answers with Ana's history, not Ben's.
    let t =
        w.c.ok(
            "POST",
            "/threads",
            json!({"text": "recall roofer", "backend": w.backend}),
        )
        .await;
    assert_eq!(t["thread"]["space"], ana_space.as_str());
    assert!(t["thread"]["project"].is_null(), "{t}");
    let path = format!(
        "/s/{ana_space}/threads/{}",
        t["thread"]["id"].as_str().unwrap()
    );
    let v =
        w.c.wait("the recall answer", &path, |v| v["run"]["state"] == "done")
            .await;
    in_one_go(&v);
    let answer = last_agent_message(&v);
    assert!(answer.starts_with("From your history:"), "{answer}");
    assert!(answer.contains("12400"), "{answer}");
    assert!(!answer.contains("9900"), "{answer}");
    // The call went to the gateway's tool route, in the run's audit.
    let run = v["run"]["id"].as_str().unwrap().to_string();
    let calls = w
        .node
        .app()
        .spaces
        .first::<GatewayCall>(&ana_space, Some(&run))
        .await
        .unwrap();
    let recall: Vec<&GatewayCall> = calls
        .iter()
        .filter(|c| c.path == "ether/ether_recall_search")
        .collect();
    assert_eq!(recall.len(), 1, "{calls:?}");
    assert_eq!(recall[0].status, 200);
    // Kept, and the node has one slot: the next thread does not wait for it.
    assert_eq!(w.sandboxes().len(), 1);

    // Reading Ben's thread from Ana's run: refused by the node, and the
    // refusal is the tool's error; nothing of the thread comes back.
    let t =
        w.c.ok(
            "POST",
            "/threads",
            json!({"text": format!("read thread {ben_space} th-ben-roof"), "backend": w.backend}),
        )
        .await;
    let path = format!(
        "/s/{ana_space}/threads/{}",
        t["thread"]["id"].as_str().unwrap()
    );
    let v =
        w.c.wait("the refused read", &path, |v| v["run"]["state"] == "done")
            .await;
    let errors: Vec<&Value> = v["steps"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|s| s["kind"] == "error")
        .collect();
    assert_eq!(errors.len(), 1, "{:#?}", v["steps"]);
    let detail = errors[0]["detail"].as_str().unwrap_or_default();
    assert!(
        detail.contains("the node refused the call (400)")
            && detail.contains("no such thread that this run can see"),
        "{detail}"
    );
    let answer = last_agent_message(&v);
    assert!(!answer.contains("9900"), "{answer}");
    let run = v["run"]["id"].as_str().unwrap().to_string();
    let calls = w
        .node
        .app()
        .spaces
        .first::<GatewayCall>(&ana_space, Some(&run))
        .await
        .unwrap();
    let read: Vec<&GatewayCall> = calls
        .iter()
        .filter(|c| c.path == "ether/ether_thread_read")
        .collect();
    assert_eq!(read.len(), 1, "{calls:?}");
    assert_eq!(read[0].status, 400);
    w.node.stop().await;
}

/// The tools of the registry through a real runner: an agent adds a work
/// item in its project, and the hand-over of the Assistant waits for Ana.
#[tokio::test(flavor = "multi_thread")]
async fn a_run_works_with_ether_through_the_runner() {
    if !enabled() {
        return;
    }
    let mut w = world().await;
    let path = w
        .thread("Note it\nuse tool ether_work_create {\"title\": \"Loose tile\"}")
        .await;
    let v =
        w.c.wait("the agent's work item", &path, |v| {
            v["run"]["state"] == "done"
        })
        .await;
    let answer = last_agent_message(&v);
    assert!(answer.contains("Made work item"), "{answer}");
    let steps = v["steps"].as_array().unwrap();
    assert!(
        steps
            .iter()
            .any(|s| s["title"] == "Added a work item Loose tile"),
        "{steps:#?}"
    );
    let line = v["messages"].as_array().unwrap();
    let line = line.iter().find(|m| m["author"] == "system");
    let line = line.expect("the line in the thread")["body"].as_str();
    assert!(line.unwrap().starts_with("Made work item ["), "{line:?}");
    let project = v["thread"]["project"].as_str().unwrap().to_string();

    // The same tool for another place, and a tool that is not for an agent.
    let path = w
        .thread("Look\nuse tool ether_project_read {\"project\": \"Private\"}")
        .await;
    let v =
        w.c.wait("the refused read", &path, |v| v["run"]["state"] == "done")
            .await;
    let answer = last_agent_message(&v);
    assert!(
        answer.contains("no such project that this run can see"),
        "{answer}"
    );

    let text = format!(
        "Hand it over\nuse tool ether_handover {}",
        json!({"project": project, "brief": "Fix the loose tile"})
    );
    let t =
        w.c.ok(
            "POST",
            "/threads",
            json!({"text": text, "backend": w.backend}),
        )
        .await;
    let path = format!(
        "/s/{}/threads/{}",
        t["thread"]["space"].as_str().unwrap(),
        t["thread"]["id"].as_str().unwrap()
    );
    let v =
        w.c.wait("the waiting card", &path, |v| v["run"]["state"] == "done")
            .await;
    let answer = last_agent_message(&v);
    assert!(answer.contains("This waits for the person"), "{answer}");
    let (st, cards) = w.c.send("GET", "/cards", None).await;
    assert_eq!(st, StatusCode::OK);
    let id = cards[0]["id"].as_str().expect("one card").to_string();
    let c =
        w.c.ok("POST", &format!("/cards/{id}"), json!({"approve": true}))
            .await;
    assert_eq!(c["state"], "approved", "{c}");
    let made = c["link"].as_str().unwrap().rsplit('/').next().unwrap();
    let path = format!("/s/{}/threads/{made}", w.space);
    let v =
        w.c.wait("the new thread", &path, |v| v["run"]["state"] == "done")
            .await;
    assert_eq!(v["messages"][0]["body"], "Fix the loose tile");
    w.node.stop().await;
}

/// The changes of the message at `v` stay in the thread: nothing about it
/// looks broken, and the diff is there.
async fn assert_kept(w: &mut World, v: &Value, title: &str, reason: Value) {
    assert_eq!(v["run"]["kept"], json!({"reason": reason}), "{v:#}");
    assert_eq!(v["thread"]["state"], "done", "{v:#}");
    let steps = v["steps"].as_array().unwrap();
    let note = steps.iter().find(|s| s["title"] == title);
    let note = note.unwrap_or_else(|| panic!("no step {title}: {steps:#?}"));
    assert_eq!(note["detail"], reason);
    assert!(!steps.iter().any(|s| s["kind"] == "push"), "{steps:#?}");
    let run = v["run"]["id"].as_str().unwrap();
    let (s, d) =
        w.c.send("GET", &format!("/s/{}/runs/{run}/diff", w.space), None)
            .await;
    assert_eq!(s, StatusCode::OK);
    let d = d["text"].as_str().unwrap();
    assert!(d.contains("ether-notes.md"), "{d}");
}

const NO_PR: &str = "Kept the changes: no push, no PR";
const ASKED: &str = "You asked for no push";

/// The agent calls `keep_changes`: no push and no PR, message after message.
/// "Open PR" then ships it all with no model call. A PR that is open gets no
/// push from a message that keeps its changes.
#[tokio::test(flavor = "multi_thread")]
async fn a_message_keeps_its_changes_until_a_person_opens_the_pr() {
    if !enabled() {
        return;
    }
    let mut w = world().await;
    let text = "Write the notes in two files, keep the changes";
    let path = w.thread(text).await;
    let v = w.c.ok("GET", &path, Value::Null).await;
    let first = v["run"]["id"].as_str().unwrap().to_string();
    let v = w.done(&path, &first).await;
    assert_kept(&mut w, &v, NO_PR, json!(ASKED)).await;
    let files = v["run"]["repos"][0]["changes"]["files"].as_array().unwrap();
    assert_eq!(files.len(), 2, "{files:?}");
    assert_eq!(
        (w.branches(), w.pulls().len()),
        (vec!["main".to_string()], 0)
    );

    // The next message goes on in the same sandbox, with the changes.
    let v = w
        .message(&path, "Write the notes again, keep the changes")
        .await;
    let steps = v["steps"].to_string();
    assert!(
        steps.contains("Continued in the same sandbox on "),
        "{steps}"
    );
    assert_kept(&mut w, &v, NO_PR, json!(ASKED)).await;
    let files = v["run"]["repos"][0]["changes"]["files"].as_array().unwrap();
    assert_eq!(files.len(), 2, "{files:?}");
    assert_eq!(
        (w.branches(), w.pulls().len()),
        (vec!["main".to_string()], 0)
    );

    // A message that changes nothing, with no word about the push, does not
    // ship what an earlier one kept.
    let v = w.message(&path, "What is in it? Change nothing").await;
    assert_eq!(v["run"]["end_choice"], Value::Null);
    assert_kept(&mut w, &v, NO_PR, json!(ASKED)).await;
    assert_eq!(
        (w.branches(), w.pulls().len()),
        (vec!["main".to_string()], 0)
    );

    // Ben is in the team, but not in the project.
    let (_, inv) = w.c.send("POST", "/invites", None).await;
    let mut ben = Client {
        http: reqwest::Client::new(),
        base: w.c.base.clone(),
        cookie: None,
    };
    let claim = json!({"code": inv["code"], "name": "Ben"});
    ben.ok("POST", "/claim", claim).await;
    let open = format!("{path}/pr");
    let (s, e) = ben.send("POST", &open, None).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{e}");
    ben.cookie = None;
    let (s, e) = ben.send("POST", &open, None).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED, "{e}");
    assert_eq!(w.pulls().len(), 0);

    // Ana opens the PR: a run with no turn, in the same sandbox.
    let v = w.c.ok("POST", &open, Value::Null).await;
    let run = v["run"]["id"].as_str().unwrap().to_string();
    assert_eq!(v["run"]["ship_only"], true);
    let v = w.done(&path, &run).await;
    assert_eq!(v["thread"]["prs"][0]["number"], 1, "{v:#}");
    assert_eq!(v["run"]["kept"], Value::Null);
    assert_eq!(w.model_calls(&run).await, 0);
    assert!(w.model_calls(&first).await > 0);
    let branch = v["thread"]["prs"][0]["branch"]
        .as_str()
        .unwrap()
        .to_string();
    let head = head_of(&w.bare, &branch).expect("the branch is pushed");
    let names = git(&w.bare, &["diff", "--name-only", &format!("main..{head}")]);
    assert_eq!(names, "ether-notes.md\nsecond.txt");
    let notes = git(&w.bare, &["show", &format!("{head}:ether-notes.md")]);
    assert!(notes.contains("Task: Write the notes again"), "{notes}");
    // Nothing is left to ship.
    let (s, e) = w.c.send("POST", &open, None).await;
    assert_eq!((s, &e["code"]), (StatusCode::CONFLICT, &json!("refused")));

    // With the PR open, a message that keeps its changes does not push.
    let v = w
        .message(&path, "Write the notes anew, keep the changes")
        .await;
    let title = "Kept the changes: no push to PR #1";
    assert_kept(&mut w, &v, title, json!(ASKED)).await;
    assert_eq!(head_of(&w.bare, &branch).as_ref(), Some(&head));
    // Asked for in a message that changes nothing, the push comes.
    let v = w.message(&path, "Change nothing, but ship it").await;
    assert_eq!(v["run"]["kept"], Value::Null);
    let old = head;
    let head = head_of(&w.bare, &branch).unwrap();
    assert_eq!(git(&w.bare, &["rev-parse", &format!("{head}^")]), old);
    let v = w
        .message(&path, "Write the notes once more, keep the changes")
        .await;
    assert_kept(&mut w, &v, title, json!(ASKED)).await;
    // The choice was for that message only: the next one ships.
    let v = w.message(&path, "Write the notes at last").await;
    assert_eq!(v["run"]["kept"], Value::Null);
    let head2 = head_of(&w.bare, &branch).unwrap();
    assert_eq!(git(&w.bare, &["rev-parse", &format!("{head2}^")]), head);
    assert_eq!(w.pulls().len(), 1);
    w.node.stop().await;
}

/// A project that keeps changes until a person asks, with no sandbox that
/// stays: each run restores the checkpoint, also after the base moved on.
/// `open_pr` ships when the person asks in the message.
#[tokio::test(flavor = "multi_thread")]
async fn a_project_can_keep_changes_until_a_person_asks() {
    if !enabled() {
        return;
    }
    let mut w = world_with(On::Github, |c| {
        c.sandbox_warm_ms = 0;
        c.sandbox_keep_ms = 0;
    })
    .await;
    let project = format!("/projects/{}", w.project);
    let p =
        w.c.ok("PATCH", &project, json!({"when_done": "keep"}))
            .await;
    assert_eq!(p["when_done"], "keep");
    let path = w.thread("Write the notes in two files").await;
    let v = w.c.ok("GET", &path, Value::Null).await;
    let first = v["run"]["id"].as_str().unwrap().to_string();
    let v = w.done(&path, &first).await;
    assert_kept(&mut w, &v, NO_PR, Value::Null).await;
    assert_eq!(
        (w.branches(), w.pulls().len()),
        (vec!["main".to_string()], 0)
    );

    // Someone pushes to the base.
    let seed = w._tmp.path().join("seed").join(w.bare.file_name().unwrap());
    std::fs::write(seed.join("other.txt"), "other\n").unwrap();
    git(&seed, &["add", "-A"]);
    let who = ["-c", "user.name=T", "-c", "user.email=t@example.invalid"];
    git(&seed, &[&who[..], &["commit", "-qm", "Other"]].concat());
    let url = w.bare.to_string_lossy().into_owned();
    git(&seed, &["push", "-q", &url, "HEAD:refs/heads/main"]);

    // A new sandbox has the changes; then the PR, from one more sandbox.
    let v = w.message(&path, "Write the notes again").await;
    let steps = v["steps"].to_string();
    assert!(!steps.contains("Continued in the same sandbox"), "{steps}");
    assert_kept(&mut w, &v, NO_PR, Value::Null).await;
    let files = v["run"]["repos"][0]["changes"]["files"].to_string();
    assert!(files.contains("second.txt"), "{files}");
    assert!(!files.contains("other.txt"), "{files}");
    assert_eq!(w.sandboxes(), Vec::<String>::new());
    let v = w.c.ok("POST", &format!("{path}/pr"), Value::Null).await;
    let run = v["run"]["id"].as_str().unwrap().to_string();
    let v = w.done(&path, &run).await;
    assert_eq!(v["thread"]["prs"][0]["number"], 1, "{v:#}");
    assert_eq!(w.model_calls(&run).await, 0);
    let branch = v["thread"]["prs"][0]["branch"]
        .as_str()
        .unwrap()
        .to_string();
    let head = head_of(&w.bare, &branch).expect("the branch is pushed");
    let second = git(&w.bare, &["show", &format!("{head}:second.txt")]);
    assert_eq!(second, "from the first message");
    let names = git(&w.bare, &["diff", "--name-only", &format!("main...{head}")]);
    assert_eq!(names, "ether-notes.md\nsecond.txt");

    // Kept again by default, and shipped when the message asks for it.
    let v = w.message(&path, "Write the notes anew").await;
    let title = "Kept the changes: no push to PR #1";
    assert_kept(&mut w, &v, title, Value::Null).await;
    assert_eq!(head_of(&w.bare, &branch).as_ref(), Some(&head));
    let v = w.message(&path, "Write the notes at last, ship it").await;
    assert_eq!(v["run"]["kept"], Value::Null);
    assert_eq!(v["run"]["end_choice"]["what"], "open_pr");
    let head2 = head_of(&w.bare, &branch).unwrap();
    assert_eq!(git(&w.bare, &["rev-parse", &format!("{head2}^")]), head);
    assert_eq!(w.pulls().len(), 1);

    // While Ether opens the PR, no turn would read a message, so it is
    // refused. (The run stands still here: it is parked.)
    let run = v["run"]["id"].as_str().unwrap();
    let still = json!({"state": "needs_input", "parked": true, "ship_only": true});
    let spaces = &w.node.app().spaces;
    spaces.patch::<Run>(&w.space, run, still).await.unwrap();
    let to = format!("{path}/messages");
    let text = json!({"text": "One more thing"});
    let (s, e) = w.c.send("POST", &to, Some(text)).await;
    assert_eq!(s, StatusCode::CONFLICT, "{e}");
    let (s, e) = w.c.send("POST", &format!("{path}/pr"), None).await;
    assert_eq!(s, StatusCode::CONFLICT, "{e}");
    let v = w.c.ok("GET", &path, Value::Null).await;
    assert!(!v["messages"].to_string().contains("One more thing"));
    w.node.stop().await;
}

/// The body of the thread's last message from the agent.
fn last_agent_message(v: &Value) -> String {
    v["messages"]
        .as_array()
        .unwrap()
        .iter()
        .rev()
        .find(|m| m["author"] == "agent")
        .and_then(|m| m["body"].as_str())
        .unwrap_or_default()
        .to_string()
}

// ---- Several repositories ----

impl World {
    fn bare_of(&self, name: &str) -> PathBuf {
        self.bare.with_file_name(format!("{name}.git"))
    }

    /// The project gets the repositories `team/<name>`; each of `there` but
    /// `app` is made on the host first.
    async fn set_repos(&mut self, there: &[&str], names: &[&str]) {
        for n in there.iter().filter(|n| **n != "app") {
            bare_repo(self._tmp.path(), &self.bare_of(n));
        }
        let list: Vec<Value> = names
            .iter()
            .map(|n| json!({"host": "github", "name": format!("team/{n}")}))
            .collect();
        let path = format!("/projects/{}", self.project);
        self.c.ok("PATCH", &path, json!({"repos": list})).await;
    }

    /// The instructions of the agent in its sandbox.
    fn system(&self) -> String {
        let all = files_with(
            &self._tmp.path().join("node").join("sandboxes"),
            "You work inside Ether",
        );
        let p = all
            .iter()
            .find(|p| p.ends_with("ETHER.md"))
            .expect("a file");
        std::fs::read_to_string(p).unwrap()
    }

    /// The PRs as (repository, number).
    fn pulls(&self) -> Vec<(String, u64)> {
        let g = self.gh.lock().unwrap();
        let mut l: Vec<_> = g.pulls.iter().map(|p| (p.4.clone(), p.0)).collect();
        l.sort();
        l
    }
}

fn titles(v: &Value) -> Vec<String> {
    let steps = v["steps"].as_array().unwrap();
    steps
        .iter()
        .map(|s| s["title"].as_str().unwrap().to_string())
        .collect()
}

fn one_each(names: &[&str]) -> Vec<(String, u64)> {
    names.iter().map(|n| (n.to_string(), 1)).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn two_changed_repositories_get_two_pushes_and_two_linked_prs() {
    if !enabled() {
        return;
    }
    let mut w = world().await;
    w.set_repos(&["site"], &["app", "site"]).await;
    let path = w.thread("Write the notes").await;
    let v =
        w.c.wait("two PRs", &path, |v| {
            v["run"]["state"] == "done" && v["thread"]["prs"].as_array().unwrap().len() == 2
        })
        .await;
    in_one_go(&v);
    let first = v["run"]["id"].clone();
    // The same branch name in both, each with its own folder's change.
    let branch = v["run"]["repos"][0]["branch"].as_str().unwrap().to_string();
    let mut heads = Vec::new();
    for (i, n) in ["app", "site"].iter().enumerate() {
        let r = &v["run"]["repos"][i];
        assert_eq!(r["name"], format!("team/{n}"));
        assert_eq!(r["folder"], *n);
        assert_eq!(r["branch"], branch.as_str());
        assert_eq!(r["pr"]["number"], 1, "{r}");
        assert_eq!(r["changes"]["files"][0]["path"], "ether-notes.md", "{r}");
        let head = head_of(&w.bare_of(n), &branch).expect("pushed");
        let notes = git(&w.bare_of(n), &["show", &format!("{head}:ether-notes.md")]);
        assert!(notes.contains("Task: Write the notes"), "{notes}");
        let t = titles(&v);
        assert!(t.contains(&format!("Pushed {branch} to team/{n}")), "{t:?}");
        assert!(t.contains(&format!("Opened PR #1 in team/{n}")), "{t:?}");
        heads.push(head);
    }
    assert_eq!(w.pulls(), one_each(&["app", "site"]));
    // The diff is by repository.
    let run_path = path.split("/threads/").next().unwrap().to_string();
    let run_path = format!("{run_path}/runs/{}", first.as_str().unwrap());
    let d =
        w.c.wait("the diff", &format!("{run_path}/diff"), |_| true)
            .await;
    let folders: Vec<&Value> = d["repos"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| &r["folder"])
        .collect();
    assert_eq!(folders, ["app", "site"], "{d}");

    // One comment on each PR names the other. The outbox posts them after
    // the PRs.
    let end = Instant::now() + GUARD;
    while w.gh.lock().unwrap().comments.len() < 2 {
        assert!(Instant::now() < end, "no links");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let mut links = w.gh.lock().unwrap().comments.clone();
    links.sort();
    assert_eq!((links[0].0.as_str(), links[0].1), ("app", 1));
    assert!(links[0].2.contains("team/site/pull/1") && !links[0].2.contains("team/app/pull"));
    assert_eq!((links[1].0.as_str(), links[1].1), ("site", 1));
    assert!(links[1].2.contains("team/app/pull/1") && !links[1].2.contains("team/site/pull"));

    // The next message changes one of them: one push, no new PR, and the
    // same instructions (a change there breaks the model's cache).
    let system = w.system();
    assert!(
        system.contains("- /work/app: team/app on GitHub, base branch main"),
        "{system}"
    );
    assert!(
        system.contains("- /work/site: team/site on GitHub, base branch main"),
        "{system}"
    );
    w.c.ok(
        "POST",
        &format!("{path}/messages"),
        json!({"text": "More, only in site please"}),
    )
    .await;
    let v =
        w.c.wait("the second run", &path, |v| {
            v["run"]["state"] == "done" && v["run"]["id"] != first
        })
        .await;
    in_one_go(&v);
    assert_eq!(w.system(), system);
    assert_eq!(head_of(&w.bare_of("app"), &branch), Some(heads[0].clone()));
    assert_ne!(head_of(&w.bare_of("site"), &branch), Some(heads[1].clone()));
    assert_eq!(w.pulls(), one_each(&["app", "site"]));
    let t = titles(&v);
    assert!(
        t.contains(&"Updated PR #1 in team/site".to_string()),
        "{t:?}"
    );
    assert!(!t.iter().any(|t| t.contains("team/app")), "{t:?}");
    w.node.stop().await;
}

/// One project with repositories of two owners, each with a connection of its
/// own. The host answers each token only for its owner, so the clone, the
/// push, the PR and the comment of each repository prove which one was used.
/// A third owner has none: the run says so and does the rest.
#[tokio::test(flavor = "multi_thread")]
async fn repositories_of_two_owners_each_use_their_connection() {
    if !enabled() {
        return;
    }
    let mut w = world().await;
    let of = |t: &str, o: &str| (t.to_string(), o.to_string());
    w.gh.lock().unwrap().tokens = vec![of("gh-test-token", "team"), of("gh-second-token", "other")];
    let site = w._tmp.path().join("git").join("other").join("site.git");
    bare_repo(w._tmp.path(), &site);
    let second = json!({"host": "github", "token": "gh-second-token"});
    let second = w.c.ok("POST", "/git", second).await;
    assert_eq!(second["owners"][1]["name"], "other");
    let repo = |n: &str| json!({"host": "github", "name": n});
    let repos = [repo("team/app"), repo("other/site"), repo("nobody/lib")];
    let path = format!("/projects/{}", w.project);
    w.c.ok("PATCH", &path, json!({"repos": repos})).await;

    let path = w.thread("Write the notes").await;
    let v =
        w.c.wait("two PRs", &path, |v| {
            v["run"]["state"] == "done" && v["thread"]["prs"].as_array().unwrap().len() == 2
        })
        .await;
    let branch = v["run"]["repos"][0]["branch"].as_str().unwrap().to_string();
    assert!(head_of(&w.bare, &branch).is_some());
    assert!(head_of(&site, &branch).is_some());
    assert_eq!(w.pulls(), one_each(&["app", "site"]));
    assert!(
        v.to_string().contains("the owner of nobody/lib"),
        "no text about nobody: {v:#}"
    );
    // The comment on each PR that links the other.
    let end = Instant::now() + GUARD;
    while w.gh.lock().unwrap().comments.len() < 2 {
        assert!(Instant::now() < end, "no links");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let mut on: Vec<_> = w.gh.lock().unwrap().comments.clone();
    on.sort();
    assert_eq!((on[0].0.as_str(), on[1].0.as_str()), ("app", "site"));
    w.node.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_repository_that_does_not_clone_does_not_stop_the_others() {
    if !enabled() {
        return;
    }
    let mut w = world().await;
    w.set_repos(&["site"], &["app", "gone", "site"]).await;
    let path = w.thread("Write the notes").await;
    let v =
        w.c.wait("two PRs", &path, |v| {
            v["run"]["state"] == "done" && v["thread"]["prs"].as_array().unwrap().len() == 2
        })
        .await;
    let t = titles(&v);
    assert!(
        t.contains(&"Could not clone team/gone".to_string()),
        "{t:?}"
    );
    assert_eq!(w.pulls(), one_each(&["app", "site"]));
    w.node.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_with_no_repository_that_clones_fails_clearly() {
    if !enabled() {
        return;
    }
    let mut w = world().await;
    w.set_repos(&[], &["gone", "lost"]).await;
    let path = w.thread("Write the notes").await;
    let v =
        w.c.wait("the failed run", &path, |v| v["run"]["state"] == "failed")
            .await;
    let error = v["run"]["error"].as_str().unwrap_or_default();
    assert!(
        error.contains("team/gone") && error.contains("team/lost"),
        "{error}"
    );
    assert_eq!(w.pulls(), []);
    w.node.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_empty_repository_is_said_in_plain_words_with_no_retry() {
    if !enabled() {
        return;
    }
    let mut w = world().await;
    let bare = w.bare_of("blank");
    std::fs::create_dir_all(&bare).unwrap();
    git(&bare, &["init", "-q", "--bare"]);
    w.set_repos(&[], &["blank"]).await;
    let path = w.thread("Write the notes").await;
    let v =
        w.c.wait("the failed run", &path, |v| v["run"]["state"] == "failed")
            .await;
    let run = &v["run"];
    assert_eq!(run["error"], ether_data::failure::empty_repo("team/blank"));
    assert_eq!(run["failure"]["kind"], "empty_repo");
    assert_eq!(run["retries"], 0, "a second try changes nothing");
    w.node.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_setup_command_runs_after_the_clone_and_the_commits_are_counted() {
    if !enabled() {
        return;
    }
    let mut w = world().await;
    let project = format!("/projects/{}", w.project);
    let set = json!({"sandbox": {"setup": "cat README.md && echo is-set-up"}});
    w.c.ok("PATCH", &project, set).await;
    let path = w.thread("Write the notes").await;
    let v =
        w.c.wait("a PR", &path, |v| {
            v["run"]["state"] == "done" && !v["thread"]["prs"].as_array().unwrap().is_empty()
        })
        .await;
    in_one_go(&v);
    let start = &v["run"]["start"];
    let what: Vec<&str> = start["steps"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| {
            assert_eq!(s["state"], "done", "{s}");
            s["what"].as_str().unwrap()
        })
        .collect();
    assert_eq!(what, ["create", "connect", "clone", "tools", "command"]);
    let said = start["steps"][4]["detail"].as_str().unwrap();
    assert!(
        said.contains("# App") && said.contains("is-set-up"),
        "{said}"
    );
    assert!(start["ready"].is_u64());
    let repo = &v["run"]["repos"][0];
    assert_eq!(
        (&repo["commits"], &repo["unpushed"]),
        (&json!(1), &json!(false))
    );
    w.node.stop().await;
}

/// The real runner waits with no stage, and works when the message comes.
#[tokio::test(flavor = "multi_thread")]
async fn a_sandbox_that_started_before_the_message_does_its_run() {
    if !enabled() {
        return;
    }
    let mut w = world().await;
    let here = json!({"project": w.project});
    let (s, v) = w.c.send("POST", "/typing", Some(here)).await;
    assert_eq!(s, StatusCode::NO_CONTENT, "{v}");
    let end = Instant::now() + GUARD;
    while w.sandboxes().is_empty() {
        assert!(Instant::now() < end, "no sandbox");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let one = w.sandboxes();
    let path = w.thread("Write the notes").await;
    let v =
        w.c.wait("a PR", &path, |v| {
            v["run"]["state"] == "done" && !v["thread"]["prs"].as_array().unwrap().is_empty()
        })
        .await;
    in_one_go(&v);
    assert_eq!(v["run"]["runner_sandbox"], one[0]);
    assert_eq!(w.sandboxes(), one, "no second sandbox");
    let steps = v["run"]["start"]["steps"].as_array().unwrap();
    let what: Vec<_> = steps.iter().map(|s| (&s["what"], &s["state"])).collect();
    let done = json!("done");
    let names = ["create", "connect", "clone", "tools"].map(|n| json!(n));
    assert_eq!(what, names.iter().map(|n| (n, &done)).collect::<Vec<_>>());

    // The next message goes on in it.
    let v = w.message(&path, "What is in it? Change nothing").await;
    assert_eq!(v["run"]["runner_sandbox"], one[0]);
    w.node.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refused_push_loses_nothing_and_a_replay_makes_no_second_pr() {
    if !enabled() {
        return;
    }
    let mut w = world().await;
    w.set_repos(&["site"], &["app", "site"]).await;
    w.gh.lock().unwrap().no_push = vec!["team/app".into()];
    let path = w.thread("Write the notes").await;
    // The first repository is refused; the second is pushed and has its PR.
    let v =
        w.c.wait("the failed run", &path, |v| {
            v["run"]["state"] == "failed" && v["thread"]["prs"].as_array().unwrap().len() == 1
        })
        .await;
    let error = v["run"]["error"].as_str().unwrap_or_default();
    assert!(
        error.contains("team/app") && !error.contains("team/site"),
        "{error}"
    );
    let t = titles(&v);
    assert!(
        t.contains(&"Could not push to team/app".to_string()),
        "{t:?}"
    );
    assert_eq!(w.pulls(), one_each(&["site"]));
    let failed = v["run"]["id"].clone();
    let branch = v["run"]["repos"][1]["branch"].as_str().unwrap().to_string();
    assert_eq!(head_of(&w.bare, &branch), None);
    let site = head_of(&w.bare_of("site"), &branch).unwrap();

    // The host takes pushes again. The next run changes only `site`; the
    // work in `app` from before is still there and is pushed too.
    w.gh.lock().unwrap().no_push.clear();
    w.c.ok(
        "POST",
        &format!("{path}/messages"),
        json!({"text": "Go on, only in site please"}),
    )
    .await;
    let v =
        w.c.wait("both PRs", &path, |v| {
            v["run"]["state"] == "done"
                && v["run"]["id"] != failed
                && v["thread"]["prs"].as_array().unwrap().len() == 2
        })
        .await;
    let head = head_of(&w.bare, &branch).expect("pushed");
    let notes = git(&w.bare, &["show", &format!("{head}:ether-notes.md")]);
    assert!(notes.starts_with("# Notes from Ether"), "{notes}");
    assert_ne!(head_of(&w.bare_of("site"), &branch), Some(site));
    assert_eq!(w.pulls(), one_each(&["app", "site"]), "{:?}", titles(&v));
    w.node.stop().await;
}

fn kept_in(v: &Value) -> Vec<bool> {
    let repos = v["run"]["repos"].as_array().unwrap();
    repos.iter().map(|r| r["kept"] == true).collect()
}

/// A message that keeps its changes pushes to no repository. "Open PR" then
/// ships each one with its own PR, and the next message goes on with all.
#[tokio::test(flavor = "multi_thread")]
async fn a_message_keeps_the_changes_of_every_repository() {
    if !enabled() {
        return;
    }
    let mut w = world().await;
    w.set_repos(&["site"], &["app", "site"]).await;
    w.gh.lock().unwrap().public = vec!["app".into()];
    let path = w.thread("Write the notes, keep the changes").await;
    let v = w.c.ok("GET", &path, Value::Null).await;
    let first = v["run"]["id"].as_str().unwrap().to_string();
    let v = w.done(&path, &first).await;
    assert_eq!(v["run"]["kept"], json!({"reason": ASKED}), "{v:#}");
    assert_eq!(kept_in(&v), [true, true]);
    assert!(titles(&v).contains(&NO_PR.to_string()), "{:?}", titles(&v));

    // The next message changes one; the change in the other one stays.
    let text = "Go on, only in site please, keep the changes";
    let v = w.message(&path, text).await;
    assert_eq!(kept_in(&v), [true, true], "{v:#}");
    let branch = v["run"]["repos"][0]["branch"].as_str().unwrap().to_string();
    assert_eq!(w.pulls(), []);
    for n in ["app", "site"] {
        assert_eq!(head_of(&w.bare_of(n), &branch), None, "{n}");
    }

    let v = w.c.ok("POST", &format!("{path}/pr"), Value::Null).await;
    let run = v["run"]["id"].as_str().unwrap().to_string();
    let v = w.done(&path, &run).await;
    assert_eq!(w.model_calls(&run).await, 0);
    assert_eq!(w.pulls(), one_each(&["app", "site"]));
    assert_eq!(v["run"]["kept"], Value::Null);
    assert_eq!(kept_in(&v), [false, false]);
    let mut heads = Vec::new();
    for (n, task) in [("app", "Write the notes"), ("site", "Go on")] {
        let head = head_of(&w.bare_of(n), &branch).expect("pushed");
        let notes = git(&w.bare_of(n), &["show", &format!("{head}:ether-notes.md")]);
        assert!(notes.contains(&format!("Task: {task}")), "{n}: {notes}");
        heads.push(head);
    }

    // `app` is public: the comment there would name the private `site`. The
    // comments are made in one commit, so one on `app` would be in the
    // outbox too.
    let all = ether_data::model::Query::Outbox {
        due: None,
        state: None,
        key: None,
        limit: None,
    };
    let end = Instant::now() + GUARD;
    while w.gh.lock().unwrap().comments.is_empty() {
        assert!(Instant::now() < end, "no link");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let rows = w.node.app().spaces.query(&w.space, all).await.unwrap();
    let links: Vec<&Value> = rows
        .as_array()
        .unwrap()
        .iter()
        .map(|e| &e["payload"])
        .filter(|p| {
            p["body"]
                .as_str()
                .unwrap_or_default()
                .contains("one change")
        })
        .collect();
    assert_eq!(links.len(), 1, "{links:#?}");
    assert_eq!(links[0]["repo"], "team/site");
    assert!(
        links[0]["body"]
            .as_str()
            .unwrap()
            .contains("team/app/pull/1")
    );

    // With PRs open, a message that keeps its changes pushes to none.
    let text = "Late notes, only in site please, keep the changes";
    let v = w.message(&path, text).await;
    let title = "Kept the changes: no push to PR #1 in team/site".to_string();
    assert!(titles(&v).contains(&title), "{:?}", titles(&v));
    assert_eq!(kept_in(&v), [false, true]);
    let v = w.message(&path, "Tell me more, change nothing").await;
    assert!(titles(&v).contains(&title), "{:?}", titles(&v));
    assert_eq!(kept_in(&v), [false, true]);
    let now = |w: &World| -> Vec<String> {
        let of = |n: &&str| head_of(&w.bare_of(n), &branch).unwrap();
        ["app", "site"].iter().map(of).collect()
    };
    assert_eq!(now(&w), heads);
    // The next one ships it with its own change.
    let v = w.message(&path, "At last, only in app please").await;
    assert_eq!(kept_in(&v), [false, false]);
    let last = now(&w);
    assert!(last[0] != heads[0] && last[1] != heads[1], "{last:?}");
    assert_eq!(w.pulls(), one_each(&["app", "site"]));
    w.node.stop().await;
}

/// "Open PR" while one host repository takes no push: the other one gets its
/// PR, and the changes that were not pushed are still kept for a second try.
#[tokio::test(flavor = "multi_thread")]
async fn kept_changes_that_a_host_refuses_stay_kept() {
    if !enabled() {
        return;
    }
    let mut w = world().await;
    w.set_repos(&["site"], &["app", "site"]).await;
    let path = w.thread("Write the notes, keep the changes").await;
    let v = w.c.ok("GET", &path, Value::Null).await;
    let first = v["run"]["id"].as_str().unwrap().to_string();
    w.done(&path, &first).await;

    w.gh.lock().unwrap().no_push = vec!["team/app".into()];
    let open = format!("{path}/pr");
    w.c.ok("POST", &open, Value::Null).await;
    let v =
        w.c.wait("the failed run", &path, |v| {
            v["run"]["state"] == "failed" && v["thread"]["prs"].as_array().unwrap().len() == 1
        })
        .await;
    assert_eq!(w.pulls(), one_each(&["site"]));
    assert_eq!(kept_in(&v), [true, false], "{v:#}");
    assert_eq!(v["run"]["kept"], json!({"reason": ASKED}));

    w.gh.lock().unwrap().no_push.clear();
    let v = w.c.ok("POST", &open, Value::Null).await;
    let run = v["run"]["id"].as_str().unwrap().to_string();
    let v = w.done(&path, &run).await;
    assert_eq!(w.pulls(), one_each(&["app", "site"]));
    assert_eq!(v["run"]["kept"], Value::Null);
    assert_eq!(kept_in(&v), [false, false]);
    w.node.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_lost_node_brings_back_the_work_of_both_repositories() {
    if !enabled() {
        return;
    }
    let mut w = world().await;
    w.set_repos(&["site"], &["app", "site"]).await;
    let path = w.thread("Write the notes, keep the state").await;
    // The tool call in each folder is committed; then the turn never ends.
    let v =
        w.c.wait("both tool calls", &path, |v| {
            let steps = v["steps"].as_array().unwrap();
            steps.iter().filter(|s| s["kind"] == "tool").count() == 2
        })
        .await;
    let run = v["run"]["id"].clone();
    move_to_node_b(&mut w).await;
    let v =
        w.c.wait("two PRs from node B", &path, |v| {
            v["run"]["state"] == "done" && v["thread"]["prs"].as_array().unwrap().len() == 2
        })
        .await;
    in_one_go(&v);
    assert_eq!(v["run"]["id"], run);
    let branch = v["run"]["repos"][0]["branch"].as_str().unwrap().to_string();
    for n in ["app", "site"] {
        let bare = w.bare_of(n);
        let head = head_of(&bare, &branch).expect("pushed");
        let found = git(&bare, &["show", &format!("{head}:resumed.json")]);
        let found: Value = serde_json::from_str(&found).unwrap();
        assert_eq!(found["ignored"], "an ignored file\n", "{n}: {found:#}");
        assert_eq!(found["env"], true, "{n}: {found:#}");
        assert_eq!(found["log"][0], "A local step", "{n}: {found:#}");
        assert_eq!(found["branch"], branch.as_str(), "{n}: {found:#}");
        let status = json!(["A  staged.txt", "?? .env", "?? ether-notes.md"]);
        assert_eq!(found["status"], status, "{n}: {found:#}");
        assert_eq!(files_with(&bare, ENV_SECRET), Vec::<PathBuf>::new());
    }
    assert_eq!(w.pulls(), one_each(&["app", "site"]));
    w.node.stop().await;
}
