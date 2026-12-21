//! The data-plane client against a fake sandbox group on loopback, built
//! from the documented request and answer shapes (no call leaves the
//! computer, no sleeps: retries run with a zero wait).

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ether_aca::auth::StaticToken;
use ether_aca::model::{
    CreateSandbox, Decision, EgressPolicy, ExecResult, SandboxSource, SandboxState, ShellCommand,
};
use ether_aca::{AcaClient, AcaError, DATA_OWNER_ROLE, DATA_PLANE_SCOPE, GroupId, RetryPolicy};
use ether_bucket::CachedToken;
use ether_bucket::token::{BoxFut, Token, TokenSource, system_clock};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

const GROUP: &str =
    "/subscriptions/sub-1/resourceGroups/rg-1/providers/Microsoft.App/sandboxGroups/g1";
const PREFIX: &str = "/subscriptions/sub-1/resourceGroups/rg-1/sandboxGroups/g1";
const TOKEN: &str = "fake-token-value";

/// One request as the fake saw it.
#[derive(Clone, Debug)]
struct Seen {
    method: String,
    path: String,
    query: Vec<(String, String)>,
    head: String,
    body: Vec<u8>,
}

impl Seen {
    fn header(&self, name: &str) -> Option<String> {
        self.head.lines().skip(1).find_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.trim()
                .eq_ignore_ascii_case(name)
                .then(|| v.trim().to_string())
        })
    }

    fn q(&self, k: &str) -> Option<&str> {
        self.query
            .iter()
            .find(|(a, _)| a == k)
            .map(|(_, v)| v.as_str())
    }

    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap()
    }

    /// The path after the group prefix.
    fn route(&self) -> String {
        format!(
            "{} {}",
            self.method,
            self.path.strip_prefix(PREFIX).unwrap_or(&self.path)
        )
    }
}

struct Reply {
    status: u16,
    headers: Vec<(&'static str, String)>,
    body: Vec<u8>,
}

fn reply(status: u16, body: Value) -> Reply {
    Reply {
        status,
        headers: vec![("content-type", "application/json".into())],
        body: if body.is_null() {
            Vec::new()
        } else {
            body.to_string().into_bytes()
        },
    }
}

fn error(status: u16, code: &str, message: &str) -> Reply {
    reply(status, json!({"error": {"code": code, "message": message}}))
}

type Answer = Arc<dyn Fn(&Seen, &str) -> Reply + Send + Sync>;

fn unhex(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            out.push(u8::from_str_radix(&s[i + 1..i + 3], 16).unwrap());
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).unwrap()
}

/// An HTTP fake. `answer` gets the request and the fake's own base URL.
async fn fake(answer: Answer) -> (String, Arc<Mutex<Vec<Seen>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let log = Arc::new(Mutex::new(Vec::new()));
    let (seen, b) = (log.clone(), base.clone());
    tokio::spawn(async move {
        loop {
            let (mut conn, _) = listener.accept().await.unwrap();
            let (seen, answer, base) = (seen.clone(), answer.clone(), b.clone());
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let (head, end) = loop {
                    let mut chunk = [0u8; 4096];
                    let n = conn.read(&mut chunk).await.unwrap();
                    if n == 0 {
                        return;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                    if let Some(end) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        break (String::from_utf8_lossy(&buf[..end]).to_string(), end + 4);
                    }
                };
                let len: usize = head
                    .lines()
                    .find_map(|l| {
                        let (k, v) = l.split_once(':')?;
                        k.eq_ignore_ascii_case("content-length")
                            .then(|| v.trim().parse().ok())?
                    })
                    .unwrap_or(0);
                while buf.len() < end + len {
                    let mut chunk = [0u8; 4096];
                    let n = conn.read(&mut chunk).await.unwrap();
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                }
                let mut first = head.lines().next().unwrap_or_default().split(' ');
                let method = first.next().unwrap_or_default().to_string();
                let target = first.next().unwrap_or_default();
                let (path, qs) = target.split_once('?').unwrap_or((target, ""));
                let query = qs
                    .split('&')
                    .filter(|p| !p.is_empty())
                    .map(|p| {
                        let (k, v) = p.split_once('=').unwrap_or((p, ""));
                        (unhex(k), unhex(v))
                    })
                    .collect();
                let s = Seen {
                    method,
                    path: path.to_string(),
                    query,
                    head,
                    body: buf[end..].to_vec(),
                };
                let r = answer(&s, &base);
                seen.lock().unwrap().push(s);
                let mut out = format!("HTTP/1.1 {} X\r\n", r.status).into_bytes();
                for (k, v) in r.headers {
                    out.extend_from_slice(format!("{k}: {v}\r\n").as_bytes());
                }
                out.extend_from_slice(
                    format!(
                        "content-length: {}\r\nconnection: close\r\n\r\n",
                        r.body.len()
                    )
                    .as_bytes(),
                );
                out.extend_from_slice(&r.body);
                let _ = conn.write_all(&out).await;
            });
        }
    });
    (base, log)
}

fn client(base: &str) -> AcaClient {
    let group = GroupId::parse(GROUP).unwrap();
    let token = CachedToken::new(StaticToken(TOKEN.into()), system_clock());
    AcaClient::new(base, &group, token)
        .unwrap()
        .with_retry(RetryPolicy {
            attempts: 3,
            base: Duration::ZERO,
            max_wait: Duration::ZERO,
        })
}

fn sandbox(id: &str, state: &str, labels: Value) -> Value {
    json!({
        "id": id,
        "state": state,
        "labels": labels,
        "sourcesRef": {"diskImage": {"name": "ubuntu", "isPublic": true}},
        "resources": {"cpu": "1000m", "memory": "2048Mi"},
        "region": "centralus"
    })
}

#[tokio::test]
async fn create_list_get_and_delete_follow_the_documented_routes() {
    let (base, log) = fake(Arc::new(|s: &Seen, base: &str| {
        match s.route().as_str() {
            "POST /sandboxes" => reply(201, sandbox("sb-1", "Creating", s.json()["labels"].clone())),
            "GET /sandboxes" if s.q("skipToken").is_none() => reply(
                200,
                json!({
                    "value": [sandbox("sb-1", "Running", json!({"ether-run": "r1"}))],
                    "nextLink": format!("{base}{PREFIX}/sandboxes?api-version=2026-09-01-preview&skipToken=p2")
                }),
            ),
            "GET /sandboxes" => reply(
                200,
                json!({"value": [sandbox("sb-2", "Idle", json!({"ether-run": "r1"}))]}),
            ),
            "GET /sandboxes/sb-1" => reply(200, sandbox("sb-1", "Running", json!({}))),
            "DELETE /sandboxes/sb-1" => reply(204, Value::Null),
            "DELETE /sandboxes/gone" => error(404, "SandboxNotFound", "No such sandbox."),
            r => panic!("unexpected {r}"),
        }
    }))
    .await;
    let c = client(&base);

    let mut req = CreateSandbox::new(SandboxSource::public_image("ubuntu"));
    req.labels.insert("ether-run".into(), "r1".into());
    let sb = c.create(&req).await.unwrap();
    assert_eq!((sb.id.as_str(), sb.state), ("sb-1", SandboxState::Creating));

    let all = c.list(&[("ether-run", "r1")]).await.unwrap();
    let ids: Vec<_> = all.iter().map(|s| s.id.as_str()).collect();
    assert_eq!(ids, ["sb-1", "sb-2"]);
    assert_eq!(all[1].state, SandboxState::Idle);

    assert_eq!(
        c.get("sb-1").await.unwrap().region.as_deref(),
        Some("centralus")
    );
    c.delete("sb-1").await.unwrap();
    assert!(c.delete("gone").await.unwrap_err().is_not_found());

    let seen = log.lock().unwrap().clone();
    for s in &seen {
        assert_eq!(
            s.q("api-version"),
            Some("2026-09-01-preview"),
            "{}",
            s.route()
        );
        assert_eq!(s.header("authorization"), Some(format!("Bearer {TOKEN}")));
        assert!(
            s.path.starts_with(PREFIX),
            "no providers segment: {}",
            s.path
        );
    }
    let create = &seen[0];
    assert_eq!(
        create.header("content-type").as_deref(),
        Some("application/json")
    );
    assert_eq!(
        create.json(),
        json!({
            "sourcesRef": {"diskImage": {"name": "ubuntu", "isPublic": true}},
            "resources": {"cpu": "1000m", "memory": "2048Mi"},
            "labels": {"ether-run": "r1"}
        })
    );
    assert_eq!(seen[1].q("labels"), Some("ether-run=r1"));
    assert_eq!(seen[2].q("skipToken"), Some("p2"));
}

#[tokio::test]
async fn several_labels_are_one_selector_and_bad_ones_are_refused() {
    let (base, log) = fake(Arc::new(|_: &Seen, _: &str| {
        reply(200, json!({"value": []}))
    }))
    .await;
    let c = client(&base);
    assert!(c.list(&[("a", "1"), ("b", "2")]).await.unwrap().is_empty());
    assert_eq!(log.lock().unwrap()[0].q("labels"), Some("a=1,b=2"));
    for bad in [("a,b", "1"), ("a", "1=2"), ("", "1")] {
        assert!(matches!(c.list(&[bad]).await, Err(AcaError::Invalid(_))));
    }
    assert_eq!(log.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn a_next_page_on_another_host_is_not_followed() {
    let (base, log) = fake(Arc::new(|_: &Seen, _: &str| {
        reply(
            200,
            json!({"value": [], "nextLink": "https://elsewhere.invalid/x?skipToken=1"}),
        )
    }))
    .await;
    let e = client(&base).list(&[]).await.unwrap_err();
    assert!(matches!(e, AcaError::Decode { .. }), "{e}");
    assert_eq!(log.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn forbidden_names_the_role_and_unauthorized_the_audience() {
    let (base, log) = fake(Arc::new(|s: &Seen, _: &str| match s.route().as_str() {
        "GET /sandboxes/sb-1" => error(
            403,
            "AuthorizationFailed",
            "The client has no access.\nmore",
        ),
        _ => error(401, "InvalidAuthenticationToken", "Bad audience."),
    }))
    .await;
    let c = client(&base);
    let e = c.get("sb-1").await.unwrap_err();
    let text = e.to_string();
    assert!(matches!(e, AcaError::Forbidden { .. }));
    assert!(text.contains(DATA_OWNER_ROLE), "{text}");
    assert!(
        text.contains("AuthorizationFailed: The client has no access."),
        "{text}"
    );
    assert!(!text.contains("more") && !text.contains(TOKEN), "{text}");

    let e = c
        .create(&CreateSandbox::new(SandboxSource::public_image("ubuntu")))
        .await
        .unwrap_err();
    assert!(matches!(e, AcaError::Unauthorized { .. }));
    assert!(e.to_string().contains(DATA_PLANE_SCOPE), "{e}");
    // 401 and 403 are not tried again, not even for a read.
    assert_eq!(log.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn a_401_with_no_body_says_why_from_the_header() {
    // The service's answer to an api-version it does not serve on the data
    // plane (seen with `2026-07-01`).
    let (base, _log) = fake(Arc::new(|_: &Seen, _: &str| Reply {
        status: 401,
        headers: vec![(
            "www-authenticate",
            r#"Bearer authorization_uri="https://login.example/tenant-x", error="invalid_token", error_description="The audience '(null)' is invalid""#.into(),
        )],
        body: Vec::new(),
    }))
    .await;
    let text = client(&base).list(&[]).await.unwrap_err().to_string();
    assert!(
        text.contains("401: The audience '(null)' is invalid"),
        "{text}"
    );
    assert!(!text.contains("tenant-x"), "{text}");
}

#[tokio::test]
async fn a_create_from_an_image_needs_resources_and_a_400_says_why() {
    let (base, log) = fake(Arc::new(|s: &Seen, _: &str| {
        match s.route().as_str() {
            "POST /sandboxes" if s.json()["sourcesRef"]["snapshot"].is_object() => {
                assert!(s.json().get("resources").is_none());
                reply(201, sandbox("sb-1", "Running", json!({})))
            }
            "POST /sandboxes" => reply(
                400,
                json!({"error": {"code": "InvalidRequest", "message": "The request is invalid or malformed.",
                    "details": [{"code": "InvalidRequest", "message": "'resources' is required when creating a sandbox from a disk image, pod, or artifact version", "target": "Resources"}]}}),
            ),
            r => panic!("unexpected {r}"),
        }
    }))
    .await;
    let c = client(&base);
    let bare = CreateSandbox {
        sources_ref: Some(SandboxSource::public_image("ubuntu")),
        ..Default::default()
    };
    assert!(matches!(c.create(&bare).await, Err(AcaError::Invalid(_))));
    assert!(matches!(
        c.create(&CreateSandbox::default()).await,
        Err(AcaError::Invalid(_))
    ));
    assert!(log.lock().unwrap().is_empty(), "refused before any call");

    // A snapshot brings its own resources.
    c.create(&CreateSandbox::new(SandboxSource::snapshot("snap-1")))
        .await
        .unwrap();

    // A service that still refuses: the reason in `details` is kept.
    let mut odd = CreateSandbox::new(SandboxSource::public_image("ubuntu"));
    odd.resources = Some(Default::default());
    let e = c.create(&odd).await.unwrap_err();
    assert!(matches!(e, AcaError::BadRequest { .. }), "{e}");
    assert_eq!(e.code(), Some("InvalidRequest"));
    assert!(e.to_string().contains("'resources' is required"), "{e}");
}

#[tokio::test]
async fn a_bare_array_list_is_read_too() {
    // `2026-02-01-preview` answers a list with an array, not a page.
    let (base, _log) = fake(Arc::new(|_: &Seen, _: &str| {
        reply(200, json!([sandbox("sb-1", "Running", json!({}))]))
    }))
    .await;
    let c = client(&base).with_api_version("2026-02-01-preview");
    let all = c.list(&[]).await.unwrap();
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].id, "sb-1");
}

#[tokio::test]
async fn reads_are_tried_again_and_writes_are_not() {
    let n = Arc::new(AtomicUsize::new(0));
    let k = n.clone();
    let (base, log) = fake(Arc::new(move |s: &Seen, _: &str| {
        match s.route().as_str() {
            "GET /sandboxes/sb-1" => match k.fetch_add(1, Ordering::SeqCst) {
                0 => error(503, "ServiceUnavailable", "Try later."),
                1 => {
                    let mut r = error(429, "TooManyRequests", "Slow down.");
                    r.headers.push(("retry-after", "7".into()));
                    r
                }
                _ => reply(200, sandbox("sb-1", "Running", json!({}))),
            },
            "DELETE /sandboxes/sb-1" => match k.fetch_add(1, Ordering::SeqCst) {
                3 => error(503, "ServiceUnavailable", "Try later."),
                _ => reply(204, Value::Null),
            },
            "POST /sandboxes" => {
                let mut r = error(429, "TooManyRequests", "Slow down.");
                r.headers.push(("retry-after", "7".into()));
                r
            }
            "POST /sandboxes/sb-1/executeShellCommand" => error(503, "ServiceUnavailable", "x"),
            "GET /sandboxes/sb-2" => error(500, "InternalError", "x"),
            r => panic!("unexpected {r}"),
        }
    }))
    .await;
    let c = client(&base);
    assert_eq!(c.get("sb-1").await.unwrap().state, SandboxState::Running);
    assert_eq!(n.load(Ordering::SeqCst), 3);

    // A delete of a gone sandbox is a 204 on the service, so a delete is
    // tried again like a read.
    c.delete("sb-1").await.unwrap();

    match c
        .create(&CreateSandbox::new(SandboxSource::public_image("ubuntu")))
        .await
        .unwrap_err()
    {
        AcaError::RateLimited { retry_after, .. } => {
            assert_eq!(retry_after, Some(Duration::from_secs(7)))
        }
        e => panic!("{e}"),
    }
    let e = c
        .exec_shell("sb-1", &ShellCommand::new("echo hi"))
        .await
        .unwrap_err();
    assert!(matches!(e, AcaError::Status { status: 503, .. }), "{e}");
    let e = c.get("sb-2").await.unwrap_err();
    assert!(matches!(e, AcaError::Status { status: 500, .. }), "{e}");

    let routes: Vec<String> = log.lock().unwrap().iter().map(Seen::route).collect();
    let count = |r: &str| routes.iter().filter(|x| *x == r).count();
    assert_eq!(count("GET /sandboxes/sb-1"), 3);
    assert_eq!(count("DELETE /sandboxes/sb-1"), 2);
    assert_eq!(count("POST /sandboxes"), 1);
    assert_eq!(count("POST /sandboxes/sb-1/executeShellCommand"), 1);
    assert_eq!(count("GET /sandboxes/sb-2"), 3, "three tries in all");
}

#[tokio::test]
async fn exec_and_keepalive() {
    let (base, log) = fake(Arc::new(|s: &Seen, _: &str| match s.route().as_str() {
        "POST /sandboxes/sb-1/executeShellCommand" => {
            let cmd = s.json()["command"].as_str().unwrap().to_string();
            let code = if cmd == "true" { 0 } else { 3 };
            reply(
                200,
                json!({"exitCode": code, "stdout": format!("{cmd}\n"), "stderr": "", "executionTimeMs": 12}),
            )
        }
        "POST /sandboxes/sb-2/executeShellCommand" => {
            reply(200, json!({"exitCode": 1, "stdout": "", "stderr": "no", "executionTimeMs": 1}))
        }
        "POST /sandboxes/sb-1/executeCommand" => reply(
            200,
            json!({"exitCode": 0, "stdout": "a b\n", "stderr": "", "executionTimeMs": 2}),
        ),
        r => panic!("unexpected {r}"),
    }))
    .await;
    let c = client(&base);
    let mut cmd = ShellCommand::new("echo hello");
    cmd.environment
        .insert("RUN_TOKEN".into(), "rt-secret".into());
    cmd.working_directory = Some("/work".into());
    let r = c.exec_shell("sb-1", &cmd).await.unwrap();
    assert_eq!(
        (r.exit_code, r.stdout.as_str(), r.execution_time_ms),
        (3, "echo hello\n", 12)
    );

    let r = c
        .exec(
            "sb-1",
            &ether_aca::model::Command {
                command: "echo".into(),
                args: vec!["a".into(), "b".into()],
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(r.stdout, "a b\n");

    c.keepalive("sb-1").await.unwrap();
    let e = c.keepalive("sb-2").await.unwrap_err();
    assert!(matches!(e, AcaError::Failed { .. }), "{e}");

    let seen = log.lock().unwrap().clone();
    assert_eq!(
        seen[0].json(),
        json!({"command": "echo hello", "environment": {"RUN_TOKEN": "rt-secret"}, "workingDirectory": "/work"})
    );
    assert_eq!(
        seen[1].json(),
        json!({"command": "echo", "args": ["a", "b"]})
    );
    assert_eq!(seen[2].json(), json!({"command": "true"}));
}

#[tokio::test]
async fn files_are_written_as_octets_and_read_back() {
    let (base, log) = fake(Arc::new(|s: &Seen, _: &str| {
        match (s.route().as_str(), s.q("path")) {
            ("POST /sandboxes/sb-1/files", Some("/work/a b.txt")) => {
                reply(201, json!({"success": true, "bytesWritten": s.body.len()}))
            }
            ("POST /sandboxes/sb-1/files", _) => reply(
                201,
                json!({"success": false, "error": "read-only file system"}),
            ),
            ("GET /sandboxes/sb-1/files", Some("/work/a b.txt")) => Reply {
                status: 200,
                headers: vec![("content-type", "application/octet-stream".into())],
                body: vec![0, 1, 2, 255],
            },
            (r, _) => panic!("unexpected {r}"),
        }
    }))
    .await;
    let c = client(&base);
    let n = c
        .write_file("sb-1", "/work/a b.txt", vec![0, 1, 2, 255], Some(0o644))
        .await
        .unwrap();
    assert_eq!(n, 4);
    let e = c
        .write_file("sb-1", "/ro/x", vec![1], None)
        .await
        .unwrap_err();
    assert!(e.to_string().contains("read-only file system"), "{e}");
    assert_eq!(
        c.read_file("sb-1", "/work/a b.txt").await.unwrap(),
        vec![0, 1, 2, 255]
    );
    assert!(matches!(
        c.write_file("sb-1", "relative", vec![], None).await,
        Err(AcaError::Invalid(_))
    ));

    let seen = log.lock().unwrap().clone();
    assert_eq!(
        seen[0].header("content-type").as_deref(),
        Some("application/octet-stream")
    );
    assert_eq!(seen[0].body, vec![0, 1, 2, 255]);
    assert_eq!(seen[0].q("createDirs"), Some("true"));
    assert_eq!(seen[0].q("mode"), Some("420"));
    assert_eq!(seen.len(), 3);
}

#[tokio::test]
async fn stop_resume_egress_and_waiting_for_a_state() {
    let reads = Arc::new(AtomicUsize::new(0));
    let r2 = reads.clone();
    let (base, log) = fake(Arc::new(move |s: &Seen, _: &str| match s.route().as_str() {
        "POST /sandboxes/sb-1/stop" => reply(200, json!({"id": "snap-1"})),
        "POST /sandboxes/sb-1/resume" => reply(200, sandbox("sb-1", "Creating", json!({}))),
        "POST /sandboxes/sb-1/egresspolicy" => reply(
            200,
            json!({"defaultAction": "Deny", "validationWarnings": [{"code": "W1", "message": "plain http"}]}),
        ),
        "GET /sandboxes/sb-1" => {
            let state = match r2.fetch_add(1, Ordering::SeqCst) {
                0 | 1 => "Creating",
                _ => "Running",
            };
            reply(200, sandbox("sb-1", state, json!({})))
        }
        "GET /sandboxes/sb-9" => reply(200, sandbox("sb-9", "Failed", json!({}))),
        "GET /sandboxes/sb-gone" => error(404, "SandboxNotFound", "gone"),
        r => panic!("unexpected {r}"),
    }))
    .await;
    let c = client(&base);
    c.stop("sb-1").await.unwrap();
    c.resume("sb-1").await.unwrap();
    let w = c
        .set_egress_policy(
            "sb-1",
            &EgressPolicy {
                default_action: Some(Decision::Deny),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(w[0].code, "W1");

    let s = c
        .wait_for_state(
            "sb-1",
            &[SandboxState::Running],
            Duration::from_secs(5),
            Duration::ZERO,
        )
        .await
        .unwrap();
    assert_eq!(s.state, SandboxState::Running);
    assert_eq!(reads.load(Ordering::SeqCst), 3);

    let e = c
        .wait_for_state(
            "sb-9",
            &[SandboxState::Running],
            Duration::from_secs(5),
            Duration::ZERO,
        )
        .await
        .unwrap_err();
    assert!(e.to_string().contains("Failed"), "{e}");
    c.wait_deleted("sb-gone", Duration::from_secs(5), Duration::ZERO)
        .await
        .unwrap();

    let seen = log.lock().unwrap().clone();
    assert_eq!(seen[2].json(), json!({"defaultAction": "Deny"}));
    assert!(seen[0].body.is_empty());
}

#[tokio::test]
async fn waiting_gives_up_after_the_timeout() {
    let (base, _log) = fake(Arc::new(|_: &Seen, _: &str| {
        reply(200, sandbox("sb-1", "Creating", json!({})))
    }))
    .await;
    let e = client(&base)
        .wait_for_state(
            "sb-1",
            &[SandboxState::Running],
            Duration::ZERO,
            Duration::ZERO,
        )
        .await
        .unwrap_err();
    assert!(e.to_string().contains("still Creating"), "{e}");
}

struct Failing(Arc<AtomicUsize>);

impl TokenSource for Failing {
    fn fetch(&self) -> BoxFut<'_, Result<Token, String>> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Err("managed identity: 400 invalid_resource".to_string()) })
    }
}

#[tokio::test]
async fn no_token_means_no_call() {
    let (base, log) = fake(Arc::new(|_: &Seen, _: &str| reply(200, json!({})))).await;
    let tries = Arc::new(AtomicUsize::new(0));
    let c = AcaClient::new(
        &base,
        &GroupId::parse(GROUP).unwrap(),
        CachedToken::new(Failing(tries.clone()), system_clock()),
    )
    .unwrap();
    let e = c
        .create(&CreateSandbox::new(SandboxSource::public_image("ubuntu")))
        .await
        .unwrap_err();
    assert!(matches!(e, AcaError::Token(_)), "{e}");
    assert!(log.lock().unwrap().is_empty());
}

#[test]
fn the_endpoint_is_https_or_loopback() {
    let g = GroupId::parse(GROUP).unwrap();
    let t = || CachedToken::new(StaticToken(TOKEN.into()), system_clock());
    assert!(AcaClient::new(&ether_aca::regional_endpoint("centralus"), &g, t()).is_ok());
    assert!(AcaClient::new("http://127.0.0.1:9", &g, t()).is_ok());
    assert!(AcaClient::new("http://example.invalid", &g, t()).is_err());
    assert!(AcaClient::new("https://h.invalid/path", &g, t()).is_err());
    assert!(AcaClient::new("https://user@h.invalid", &g, t()).is_err());
    // The Debug of the client shows no token.
    let c = AcaClient::new("https://h.invalid", &g, t()).unwrap();
    assert!(!format!("{c:?}").contains(TOKEN));
}

#[test]
fn an_exec_killed_at_the_limit_is_told_apart() {
    // Seen on the service: `sleep 660` came back 200 with this.
    let killed: ExecResult = serde_json::from_value(
        json!({"exitCode": 137, "stdout": "", "stderr": "", "executionTimeMs": 600002}),
    )
    .unwrap();
    assert!(killed.was_cut_off());
    let oom = ExecResult {
        exit_code: 137,
        execution_time_ms: 1200,
        ..Default::default()
    };
    assert!(!oom.was_cut_off());
    assert_eq!(ether_aca::EXEC_LIMIT, Duration::from_secs(600));
}

#[tokio::test]
async fn disk_images_are_listed_made_and_read() {
    let (base, log) = fake(Arc::new(|s: &Seen, _: &str| match s.route().as_str() {
        "GET /diskimages" => reply(
            200,
            json!({"value": [{"id": "img-1", "name": "ether-sandbox-1", "status": {"state": "Ready"}}]}),
        ),
        "POST /diskimages" => reply(
            201,
            json!({"id": "img-2", "name": "ether-sandbox-2", "status": {"state": "Building"}}),
        ),
        "GET /diskimages/img-2" => reply(
            200,
            json!({"id": "img-2", "name": "ether-sandbox-2", "status": {"state": "Ready"}}),
        ),
        other => panic!("unexpected {other}"),
    }))
    .await;
    let c = client(&base);
    let all = c.list_disk_images().await.unwrap();
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].name.as_deref(), Some("ether-sandbox-1"));
    let mut req =
        ether_aca::model::CreateDiskImage::from_registry("ghcr.io/o/ether-sandbox@sha256:ab");
    req.name = Some("ether-sandbox-2".into());
    let made = c.create_disk_image(&req).await.unwrap();
    assert_eq!(made.id, "img-2");
    let got = c.get_disk_image("img-2").await.unwrap();
    assert_eq!(got.status.unwrap().state, "Ready");
    let log = log.lock().unwrap();
    let post = log.iter().find(|s| s.method == "POST").unwrap();
    assert_eq!(
        post.json(),
        json!({"source": {"kind": "registry", "imageUrl": "ghcr.io/o/ether-sandbox@sha256:ab"}, "name": "ether-sandbox-2"})
    );
}
