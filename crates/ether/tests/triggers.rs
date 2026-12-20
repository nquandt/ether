//! Schedules and event triggers on a running node, driven with a test clock:
//! a schedule fires on time, then misses five times while Ether is paused and
//! runs by its missed-run policy; a trigger catches up issues from a fake
//! GitHub from its watermark, delivers a late one and drops a too-old one;
//! a second tick at the same time starts nothing new. The node has no run
//! slots and its own scheduler is off, so only the test's ticks fire. The
//! events come through the GitHub adapter from a fake GitHub on this
//! computer.

use std::sync::{Arc, Mutex};

use axum::extract::{Query, State};
use axum::routing::get;
use ether::app::App;
use ether::github::Github;
use ether::triggers::{HostEvent, OVERLAP_MS, Source, iso_of, tick_with};
use ether::types::Project;
use ether::{NetworkKind, Node, NodeConfig};
use ether_mesh::node_id;
use ether_trust::{CertBody, ManualWall, Membership, OwnerKey, Spaces, TrustRoot};
use futures_util::future::BoxFuture;
use reqwest::StatusCode;
use serde_json::{Value, json};
use tempfile::TempDir;

const T0: u64 = 1_800_000_000;
/// 2100-01-01T00:00:00Z, in ms: after any wall clock time that the API puts
/// into the triggers, so the test times never depend on the wall clock.
const T: u64 = 4_102_444_800_000;
const MIN: u64 = 60_000;
const H: u64 = 60 * MIN;

#[derive(Default)]
struct Fake {
    issues: Vec<Value>,
    since: Vec<String>,
}

type Shared = Arc<Mutex<Fake>>;

async fn fake_github() -> (String, Shared) {
    let state: Shared = Arc::default();
    let app = axum::Router::new()
        .route(
            "/repos/acme/app/issues",
            get(
                |State(s): State<Shared>, Query(q): Query<Vec<(String, String)>>| async move {
                    let mut f = s.lock().unwrap();
                    if let Some((_, v)) = q.iter().find(|(k, _)| k == "since") {
                        f.since.push(v.clone());
                    }
                    axum::Json(Value::Array(f.issues.iter().rev().cloned().collect()))
                },
            ),
        )
        .with_state(state.clone());
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    (format!("http://{addr}"), state)
}

fn issue(number: u64, created: u64) -> Value {
    json!({"number": number, "title": format!("Issue {number}"), "body": "details",
           "html_url": format!("https://example.invalid/acme/app/issues/{number}"),
           "created_at": iso_of(created)})
}

/// The GitHub adapter, pointed at the fake.
struct FakeHost(String);

impl Source for FakeHost {
    fn events_since<'a>(
        &'a self,
        _app: &'a App,
        p: &'a Project,
        since: u64,
    ) -> BoxFuture<'a, Result<Vec<HostEvent>, String>> {
        Box::pin(async move {
            Github::with_base("test-token", &self.0)
                .events_since(&p.repo, since)
                .await
                .map_err(|e| e.0)
        })
    }
}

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
            self.cookie = Some(c.to_str().unwrap().split(';').next().unwrap().to_string());
        }
        let status = resp.status();
        let text = resp.text().await.unwrap();
        (status, serde_json::from_str(&text).unwrap_or(Value::Null))
    }

    async fn ok(&mut self, method: &str, path: &str, body: Option<Value>) -> Value {
        let (s, v) = self.send(method, path, body).await;
        assert!(s.is_success(), "{method} {path}: {s} {v}");
        v
    }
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
    cfg.scheduler = false;
    Node::start(&dir, &cfg, Some(member), ManualWall::new(T0))
        .await
        .expect("node starts")
}

#[tokio::test(flavor = "multi_thread")]
async fn schedules_and_triggers_follow_the_pause_rules() {
    let (gh, fake) = fake_github().await;
    let src = FakeHost(gh);
    let tmp = TempDir::new().unwrap();
    let node = start(&tmp).await;
    let app = node.app().clone();
    let mut c = Client {
        http: reqwest::Client::new(),
        base: format!("http://{}", node.http()),
        cookie: None,
    };
    let (code, _) = app.new_claim(true).await.unwrap();
    c.ok("POST", "/claim", Some(json!({"code": code, "name": "Ana"})))
        .await;
    c.ok(
        "POST",
        "/backends",
        Some(json!({"name": "Echo", "kind": "echo", "models": ["echo"], "default_model": "echo"})),
    )
    .await;
    let p = c
        .ok(
            "POST",
            "/projects",
            Some(json!({"name": "App", "host": "github", "repo": "acme/app"})),
        )
        .await;
    let pid = p["id"].as_str().unwrap().to_string();

    // A schedule every hour from T that runs each missed time, up to 3.
    let (s, v) = c
        .send(
            "POST",
            &format!("/projects/{pid}/schedules"),
            Some(json!({"name": "Hourly report", "task": "Write the report", "every_minutes": 0})),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    let sched = c
        .ok(
            "POST",
            &format!("/projects/{pid}/schedules"),
            Some(
                json!({"name": "Hourly report", "task": "Write the report", "every_minutes": 60,
                        "first": T, "missed": {"kind": "run_each", "cap": 3}}),
            ),
        )
        .await;
    assert_eq!(sched["next"], T);
    // A trigger on new issues that drops events older than an hour.
    c.ok(
        "POST",
        &format!("/projects/{pid}/triggers"),
        Some(
            json!({"name": "Triage", "on": "issue", "task": "Triage the issue",
                    "late": {"kind": "drop_older_than", "ms": H}}),
        ),
    )
    .await;
    let list = c
        .ok("GET", &format!("/projects/{pid}/triggers"), None)
        .await;
    assert_eq!(list.as_array().unwrap().len(), 1);

    // On time: the schedule's first time and a new issue (a PR is not an
    // issue, so the trigger ignores it).
    {
        let mut f = fake.lock().unwrap();
        f.issues.push(issue(1, T + 10_000));
        let mut pr = issue(2, T + 20_000);
        pr["pull_request"] = json!({"url": "x"});
        f.issues.push(pr);
    }
    let now = T + MIN;
    let first = tick_with(&app, now, &src).await.unwrap();
    assert_eq!(first.threads.len(), 2, "{first:?}");
    assert!(first.paused.is_empty(), "{first:?}");

    // The same tick again starts nothing: the thread IDs follow from the
    // schedule time and the event ID.
    let again = tick_with(&app, now, &src).await.unwrap();
    assert!(again.threads.is_empty(), "{again:?}");
    // The second catch-up asked from the watermark, less the overlap.
    assert_eq!(
        fake.lock().unwrap().since.last().unwrap(),
        &iso_of(now - OVERLAP_MS)
    );

    // Paused until T + 5.5 h. Meanwhile issue 3 (too old for the trigger)
    // and issue 4 (late, but within the hour) came.
    {
        let mut f = fake.lock().unwrap();
        f.issues.push(issue(3, T + 2 * H));
        f.issues.push(issue(4, T + 5 * H));
    }
    let back = T + 5 * H + 30 * MIN;
    let after = tick_with(&app, back, &src).await.unwrap();
    // Three schedule runs (T+3h, T+4h, T+5h) and issue 4.
    assert_eq!(after.threads.len(), 4, "{after:?}");
    assert_eq!(after.paused.len(), 3, "{after:?}");
    assert!(after.paused[0].contains("ran late: 3 run(s) for 5 missed times"));
    assert!(after.paused.iter().any(|l| l.contains("dropped #3")));
    assert!(after.paused.iter().any(|l| l.contains("ran late for #4")));

    let scheds = c
        .ok("GET", &format!("/projects/{pid}/schedules"), None)
        .await;
    assert_eq!(scheds[0]["next"], T + 6 * H);
    assert_eq!(scheds[0]["last_run"], T + 5 * H);

    // Every new thread has a queued run as Ana, and the first message says
    // when it was due and when it started.
    let threads = c.ok("GET", "/threads", None).await;
    let threads = threads.as_array().unwrap();
    assert_eq!(threads.len(), 6);
    let mut firsts = Vec::new();
    for t in threads {
        let view = c
            .ok(
                "GET",
                &format!("/s/default/threads/{}", t["id"].as_str().unwrap()),
                None,
            )
            .await;
        assert_eq!(view["run"]["state"], "queued", "{view}");
        assert_eq!(view["run"]["acts_as"]["kind"], "owner");
        firsts.push(view["messages"][0]["body"].as_str().unwrap().to_string());
    }
    assert!(firsts.iter().any(|m| m.starts_with("Write the report")
        && m.contains(
            "scheduled for 2100-01-01T03:00:00Z, started at 2100-01-01T05:30:00Z (late by 150 min)"
        )));
    assert!(
        firsts
            .iter()
            .any(|m| m.starts_with("Triage the issue") && m.contains("Issue #4"))
    );
    assert!(
        !firsts
            .iter()
            .any(|m| m.contains("Issue #3") || m.contains("#2 "))
    );

    // The Inbox says what happened while Ether was paused.
    let inbox = c.ok("GET", "/inbox", None).await;
    let paused: Vec<&Value> = inbox
        .as_array()
        .unwrap()
        .iter()
        .filter(|i| i["kind"] == "paused")
        .collect();
    assert_eq!(paused.len(), 1);
    assert_eq!(paused[0]["title"], "While Ether was paused");

    // A removed schedule fires no more.
    let sid = sched["id"].as_str().unwrap();
    let (s, _) = c
        .send("DELETE", &format!("/projects/{pid}/schedules/{sid}"), None)
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let later = tick_with(&app, T + 9 * H, &src).await.unwrap();
    assert!(later.threads.is_empty(), "{later:?}");

    node.stop().await;
}
