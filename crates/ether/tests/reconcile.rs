//! The PR loop reads the PR of a finished run again and follows what
//! happened on the Git host: merged, closed, reopened, a push from outside
//! (force-push), a deleted branch. A later run in the thread goes on with
//! the PR only while it is open on a branch that is still there.
//!
//! The node has no run slots and a PR loop that never comes round by
//! itself: the test sets the run as a finished run with a PR, changes the
//! fake GitHub, and calls the check of the PR, so every step is
//! deterministic. No Pi is needed.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::extract::{Json, Path as UrlPath, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use ether::harness::SandboxKind;
use ether::runner::{Runner, continues_pr};
use ether::types::{Run, Thread};
use ether::{GitHosts, NetworkKind, Node, NodeConfig};
use ether_mesh::node_id;
use ether_trust::{CertBody, ManualWall, Membership, OwnerKey, Spaces, TrustRoot};
use serde_json::{Value, json};
use tempfile::TempDir;

const T0: u64 = 1_800_000_000;
const BRANCH: &str = "ether/notes-abc123";

/// The PR on the fake GitHub.
struct Gh {
    state: &'static str,
    merged: bool,
    head: String,
    branch: bool,
}

type GhS = Arc<Mutex<Gh>>;

fn fake_github(s: GhS) -> Router {
    async fn user() -> Json<Value> {
        Json(json!({"login": "ether-bot", "id": 7, "name": "Ether Bot"}))
    }
    async fn repo() -> Json<Value> {
        Json(json!({"default_branch": "main"}))
    }
    async fn pull(State(s): State<GhS>) -> Json<Value> {
        let g = s.lock().unwrap();
        Json(json!({
            "number": 1,
            "html_url": "https://github.example/team/app/pull/1",
            "title": "Notes",
            "state": g.state,
            "merged_at": g.merged.then_some("2027-01-01T00:00:00Z"),
            "head": {"sha": g.head, "ref": BRANCH},
        }))
    }
    async fn none() -> Json<Value> {
        Json(json!([]))
    }
    async fn checks() -> Json<Value> {
        Json(json!({"total_count": 0, "check_runs": []}))
    }
    async fn branch(
        State(s): State<GhS>,
        UrlPath((_, _, b)): UrlPath<(String, String, String)>,
    ) -> Response {
        let g = s.lock().unwrap();
        if b == BRANCH && g.branch {
            Json(json!({"name": b, "commit": {"sha": g.head}})).into_response()
        } else {
            (
                StatusCode::NOT_FOUND,
                Json(json!({"message": "Branch not found"})),
            )
                .into_response()
        }
    }
    Router::new()
        .route("/user", get(user))
        .route("/repos/{o}/{r}", get(repo))
        .route("/repos/{o}/{r}/pulls/{n}", get(pull))
        .route("/repos/{o}/{r}/pulls/{n}/comments", get(none))
        .route("/repos/{o}/{r}/pulls/{n}/reviews", get(none))
        .route("/repos/{o}/{r}/issues/{n}/comments", get(none))
        .route("/repos/{o}/{r}/commits/{sha}/check-runs", get(checks))
        .route("/repos/{o}/{r}/branches/{*b}", get(branch))
        .with_state(s)
}

async fn serve(router: Router) -> String {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(l, router).await.unwrap() });
    format!("http://{addr}")
}

struct Client {
    http: reqwest::Client,
    base: String,
    cookie: Option<String>,
}

impl Client {
    async fn ok(&mut self, method: &str, path: &str, body: Value) -> Value {
        let mut req = self
            .http
            .request(
                method.parse().unwrap(),
                format!("{}/api/v1{path}", self.base),
            )
            .json(&body);
        if let Some(c) = &self.cookie {
            req = req.header("cookie", c);
        }
        let resp = req.send().await.unwrap();
        if let Some(c) = resp.headers().get("set-cookie") {
            let c = c.to_str().unwrap();
            self.cookie = Some(c.split(';').next().unwrap().to_string());
        }
        let status = resp.status();
        let v: Value = resp.json().await.unwrap_or(Value::Null);
        assert!(status.is_success(), "{method} {path}: {status} {v}");
        v
    }
}

struct World {
    _tmp: TempDir,
    node: Node,
    runner: Runner,
    gh: GhS,
    c: Client,
    space: String,
    thread: String,
}

impl World {
    async fn start() -> World {
        let tmp = TempDir::new().unwrap();
        let gh: GhS = Arc::new(Mutex::new(Gh {
            state: "open",
            merged: false,
            head: "sha-1".into(),
            branch: true,
        }));
        let api = serve(fake_github(gh.clone())).await;
        let owner = OwnerKey::generate();
        let trust = TrustRoot {
            deployment: "dep-1".into(),
            owners: vec![owner.id()],
        };
        let dir = tmp.path().join("node-1");
        let id = node_id(&dir).unwrap().to_string();
        let body = CertBody::new("dep-1", &id, "node-1", Spaces::All, T0);
        let m = Membership {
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
        cfg.outbox = false;
        // The loop never comes round by itself: the test checks the PR.
        cfg.pr_poll_ms = 24 * 3_600_000;
        cfg.git_hosts = GitHosts {
            github_api: Some(api),
            github_git: None,
            ado_git: None,
            ..Default::default()
        };
        let node = Node::start(&dir, &cfg, Some(m), ManualWall::new(T0))
            .await
            .expect("node starts");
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
        c.ok(
            "POST",
            "/git",
            json!({"host": "github", "token": "gh-test-token"}),
        )
        .await;
        let p = c
            .ok(
                "POST",
                "/projects",
                json!({"name": "App", "host": "github", "repo": "team/app"}),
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
        let runner = Runner {
            app: node.app().clone(),
            sandbox: SandboxKind::Host,
            gateway: String::new(),
            run_lease: Duration::from_secs(60),
            scheduler: false,
            pr_poll: Duration::from_secs(3600),
            msb_home: None,
            gateway_limits: Default::default(),
            bind_docker_source: false,
            git_limits: Default::default(),
            git_mirror: None,
            idle: Duration::from_secs(600),
            idle_runs: Default::default(),
            group: None,
            deployment: String::new(),
            node_id: String::new(),
            listener: ([127, 0, 0, 1], 0).into(),
            aca_runs: None,
            egress: None,
            egress_local: false,
        };
        let w = World {
            _tmp: tmp,
            node,
            runner,
            gh,
            c,
            space,
            thread,
        };
        // The run finished: it pushed the branch and its PR is open.
        let pr = json!({"number": 1, "url": "https://github.example/team/app/pull/1",
            "title": "Notes", "branch": BRANCH, "state": "open", "checks": "none",
            "failed_checks": [], "review_comments": 0, "auto_fix": true, "head": "sha-1"});
        let run = w.run().await;
        w.patch(
            "run",
            &run.id,
            json!({"state": "done", "branch": BRANCH, "pr": pr}),
        )
        .await;
        w.patch("thread", &w.thread, json!({"pr": pr})).await;
        w
    }

    async fn patch(&self, kind: &str, id: &str, patch: Value) {
        let app = self.node.app();
        match kind {
            "run" => app.spaces.patch::<Run>(&self.space, id, patch).await,
            _ => app.spaces.patch::<Thread>(&self.space, id, patch).await,
        }
        .unwrap();
    }

    async fn thread(&self) -> Thread {
        self.node
            .app()
            .spaces
            .get::<Thread>(&self.space, &self.thread)
            .await
            .unwrap()
            .unwrap()
    }

    async fn run(&self) -> Run {
        let id = self.thread().await.run.unwrap();
        self.node
            .app()
            .spaces
            .get::<Run>(&self.space, &id)
            .await
            .unwrap()
            .unwrap()
    }

    /// The PR loop reads the PR now; returns the PR of the run and checks
    /// that the thread shows the same.
    async fn check(&self) -> ether::types::PrRef {
        self.runner
            .check_pr(&self.space, &self.thread)
            .await
            .unwrap();
        let pr = self.run().await.pr.unwrap();
        let shown = self.thread().await.pr.unwrap();
        assert_eq!(
            serde_json::to_value(&pr).unwrap(),
            serde_json::to_value(&shown).unwrap()
        );
        pr
    }

    fn set(&self, f: impl FnOnce(&mut Gh)) {
        f(&mut self.gh.lock().unwrap());
    }

    /// A person writes in the thread: a new run.
    async fn follow_up(&mut self) -> Run {
        let path = format!("/s/{}/threads/{}/messages", self.space, self.thread);
        self.c.ok("POST", &path, json!({"text": "And more"})).await;
        self.run().await
    }
}

#[tokio::test]
async fn a_merged_pr_ends_the_branch_and_the_next_run_starts_a_new_one() {
    let mut w = World::start().await;
    let first = w.run().await;
    // Nothing changed: the PR stays as it is.
    let pr = w.check().await;
    assert_eq!(pr.state, "open");
    assert!(!pr.outside_push && !pr.branch_deleted);

    w.set(|g| {
        g.state = "closed";
        g.merged = true;
    });
    let pr = w.check().await;
    assert_eq!(pr.state, "merged");
    assert!(!continues_pr(&w.run().await));
    // A merged PR is not read again.
    w.set(|g| g.branch = false);
    assert!(!w.check().await.branch_deleted);

    let next = w.follow_up().await;
    assert_ne!(next.id, first.id);
    assert_eq!(next.branch, None, "a new branch");
    assert!(next.pr.is_none(), "a new PR");
    assert_eq!(next.base.as_deref(), Some("main"));
    w.node.stop().await;
}

#[tokio::test]
async fn a_closed_pr_is_read_until_it_is_reopened() {
    let mut w = World::start().await;
    w.set(|g| g.state = "closed");
    let pr = w.check().await;
    assert_eq!(pr.state, "closed");
    assert!(!continues_pr(&w.run().await));

    w.set(|g| g.state = "open");
    let pr = w.check().await;
    assert_eq!(pr.state, "open");
    let run = w.run().await;
    assert!(continues_pr(&run));
    let next = w.follow_up().await;
    assert_ne!(next.id, run.id);
    assert_eq!(next.branch.as_deref(), Some(BRANCH), "the same branch");
    assert_eq!(next.pr.unwrap().number, 1, "the same PR");
    w.node.stop().await;
}

#[tokio::test]
async fn a_push_from_outside_is_seen_and_the_next_run_goes_on_from_it() {
    let mut w = World::start().await;
    w.set(|g| g.head = "sha-forced".into());
    let pr = w.check().await;
    assert_eq!(pr.head.as_deref(), Some("sha-forced"));
    assert!(pr.outside_push);
    assert_eq!(pr.state, "open");
    // Read again with no change: it stays seen, nothing else moves.
    let again = w.check().await;
    assert!(again.outside_push);
    assert_eq!(again.head.as_deref(), Some("sha-forced"));
    let next = w.follow_up().await;
    assert_eq!(next.branch.as_deref(), Some(BRANCH));
    assert!(next.pr.unwrap().outside_push);
    w.node.stop().await;
}

#[tokio::test]
async fn a_deleted_branch_ends_the_pr_for_later_runs() {
    let mut w = World::start().await;
    w.set(|g| g.branch = false);
    let pr = w.check().await;
    assert!(pr.branch_deleted);
    assert_eq!(pr.state, "open");
    assert!(!continues_pr(&w.run().await));
    // Closed with the branch gone: the loop stops reading it.
    w.set(|g| g.state = "closed");
    assert_eq!(w.check().await.state, "closed");
    w.set(|g| g.state = "open");
    assert_eq!(w.check().await.state, "closed");

    let next = w.follow_up().await;
    assert_eq!(next.branch, None);
    assert!(next.pr.is_none());
    w.node.stop().await;
}
