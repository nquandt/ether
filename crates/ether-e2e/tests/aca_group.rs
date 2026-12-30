//! The ACA sandbox group's own logic against a fake data plane on loopback
//! (no call leaves the computer, no sleeps): create is idempotent by name
//! and settles a race on the oldest sandbox, a create with no clear answer
//! is found by its label, destroy of a gone sandbox passes, the 409 codes of
//! stop, resume and exec, and the 429 and quota mapping. Then the
//! conformance suite runs against the fake through the driver.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use ether_aca::auth::StaticToken;
use ether_aca::{AcaClient, GroupId, RetryPolicy};
use ether_bucket::CachedToken;
use ether_bucket::token::system_clock;
use ether_sandbox::sandbox::aca::{AcaGroup, AcaOpts, LABEL_NAME};
use ether_sandbox::sandbox::conformance::{self, Env};
use ether_sandbox::sandbox::{
    EgressPolicy, GroupError, LABEL_DEPLOYMENT, Route, SandboxGroup, SandboxKind, SandboxRef,
    SandboxSpec, SandboxState, Secret, Size, labels, sandbox_name,
};
use serde_json::{Value, json};

const GROUP: &str =
    "/subscriptions/sub-1/resourceGroups/rg-1/providers/Microsoft.App/sandboxGroups/g1";
const PREFIX: &str = "/subscriptions/sub-1/resourceGroups/rg-1/sandboxGroups/g1";

#[derive(Clone)]
struct Box_ {
    labels: BTreeMap<String, String>,
    state: &'static str,
    created: String,
    files: HashMap<String, Vec<u8>>,
    resources: Value,
    sources: Value,
}

/// What the next create does.
/// The service's limit for a label value [seen live, 2026-12-21].
fn labels_ok(l: &Value) -> bool {
    l.as_object()
        .is_none_or(|l| l.values().all(|v| v.as_str().unwrap().len() <= 63))
}

/// The service's rule for `Partial` inspection [seen live, 2026-12-21]: only
/// with a default Allow, and with no Allow rule.
fn policy_ok(p: &Value) -> bool {
    let allow_rule = p["rules"]
        .as_array()
        .is_some_and(|r| r.iter().any(|r| r["action"]["type"] == "Allow"));
    p["trafficInspection"] != "Partial" || (p["defaultAction"] == "Allow" && !allow_rule)
}

#[derive(Clone, Copy, Default, PartialEq)]
enum OnCreate {
    #[default]
    Normal,
    /// Another node's create of the same name lands first (older).
    Twin,
    /// The sandbox is made, but the answer is a 500.
    MadeThen500,
    /// Nothing is made; the answer is a 500.
    Fail500,
    /// A 429 with `Retry-After: 7`.
    RateLimited,
    /// A 400 with a quota code.
    Quota,
}

#[derive(Default)]
struct Fake {
    boxes: Mutex<BTreeMap<String, Box_>>,
    seq: Mutex<u64>,
    clock: Mutex<u64>,
    on_create: Mutex<OnCreate>,
    calls: Mutex<Vec<String>>,
    /// The next delete is a 409 `ResourceLocked`: another node's delete of
    /// the same sandbox, which then completes.
    locked_delete: Mutex<bool>,
    bodies: Mutex<Vec<(String, Value)>>,
    /// The group's disk images: ID, name, and the reads left until ready.
    disks: Mutex<Vec<(String, String, u32)>>,
}

impl Fake {
    fn next(&self) -> u64 {
        let mut s = self.seq.lock().unwrap();
        *s += 1;
        *s
    }

    fn make(&self, body: &Value, created: String) -> String {
        let id = format!("sb-{}", self.next());
        let labels: BTreeMap<String, String> =
            serde_json::from_value(body["labels"].clone()).unwrap_or_default();
        self.boxes.lock().unwrap().insert(
            id.clone(),
            Box_ {
                labels,
                state: "Running",
                created,
                files: HashMap::new(),
                resources: body["resources"].clone(),
                sources: body["sourcesRef"].clone(),
            },
        );
        id
    }

    fn view(id: &str, b: &Box_) -> Value {
        json!({
            "id": id, "labels": b.labels, "state": b.state, "createdAt": b.created,
            "resources": b.resources, "sourcesRef": b.sources
        })
    }

    fn calls(&self, prefix: &str) -> usize {
        self.calls
            .lock()
            .unwrap()
            .iter()
            .filter(|c| c.starts_with(prefix))
            .count()
    }
}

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

fn answer(status: u16, body: Value) -> Response {
    let code = StatusCode::from_u16(status).unwrap();
    if body.is_null() {
        code.into_response()
    } else {
        (
            code,
            [("content-type", "application/json")],
            body.to_string(),
        )
            .into_response()
    }
}

fn error(status: u16, code: &str) -> Response {
    answer(status, json!({"error": {"code": code, "message": code}}))
}

async fn handle(State(f): State<Arc<Fake>>, method: Method, uri: Uri, body: Bytes) -> Response {
    let Some(path) = uri.path().strip_prefix(PREFIX) else {
        return error(404, "NoGroup");
    };
    let query: HashMap<String, String> = uri
        .query()
        .unwrap_or("")
        .split('&')
        .filter_map(|kv| kv.split_once('='))
        .map(|(k, v)| (k.to_string(), unhex(v)))
        .collect();
    let parts: Vec<&str> = path.trim_start_matches('/').split('/').collect();
    let route = format!("{method} {}", parts.join("/"));
    f.calls.lock().unwrap().push(route.clone());
    let json_body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    if !json_body.is_null() {
        f.bodies
            .lock()
            .unwrap()
            .push((route.clone(), json_body.clone()));
    }
    match (method.as_str(), parts.as_slice()) {
        ("POST", ["sandboxes"])
            if !policy_ok(&json_body["egressPolicy"]) || !labels_ok(&json_body["labels"]) =>
        {
            error(400, "InvalidRequest")
        }
        ("POST", ["sandboxes"]) => {
            let created = {
                let mut c = f.clock.lock().unwrap();
                *c += 1;
                format!("2026-12-21T00:00:{:02}Z", *c)
            };
            let on = std::mem::take(&mut *f.on_create.lock().unwrap());
            match on {
                OnCreate::RateLimited => {
                    return (StatusCode::TOO_MANY_REQUESTS, [("retry-after", "7")], "{}")
                        .into_response();
                }
                OnCreate::Quota => return error(400, "SandboxQuotaExceeded"),
                OnCreate::Fail500 => return error(500, "Internal"),
                OnCreate::Twin => {
                    // The twin is older: made "before" this one.
                    f.make(&json_body, "2026-12-21T00:00:00Z".into());
                }
                _ => {}
            }
            let id = f.make(&json_body, created);
            if on == OnCreate::MadeThen500 {
                return error(500, "Internal");
            }
            let b = f.boxes.lock().unwrap()[&id].clone();
            answer(201, Fake::view(&id, &b))
        }
        ("GET", ["diskimages"]) => {
            let value: Vec<Value> = f
                .disks
                .lock()
                .unwrap()
                .iter()
                .map(|(id, name, left)| {
                    json!({"id": id, "name": name,
                           "status": {"state": if *left == 0 { "Ready" } else { "Building" }}})
                })
                .collect();
            answer(200, json!({"value": value}))
        }
        ("POST", ["diskimages"]) => {
            let id = format!("img-{}", f.next());
            let name = json_body["name"].as_str().unwrap_or_default().to_string();
            f.disks.lock().unwrap().push((id.clone(), name.clone(), 2));
            answer(
                201,
                json!({"id": id, "name": name, "status": {"state": "Building"}}),
            )
        }
        ("GET", ["diskimages", id]) => {
            let mut disks = f.disks.lock().unwrap();
            let Some(d) = disks.iter_mut().find(|d| d.0 == *id) else {
                return error(404, "NotFound");
            };
            d.2 = d.2.saturating_sub(1);
            let state = if d.2 == 0 { "Ready" } else { "Building" };
            answer(
                200,
                json!({"id": d.0, "name": d.1, "status": {"state": state}}),
            )
        }
        ("GET", ["sandboxes"]) => {
            let want: Vec<(String, String)> = query
                .get("labels")
                .map(|l| {
                    l.split(',')
                        .filter_map(|kv| kv.split_once('='))
                        .map(|(k, v)| (k.to_string(), v.to_string()))
                        .collect()
                })
                .unwrap_or_default();
            let boxes = f.boxes.lock().unwrap();
            let value: Vec<Value> = boxes
                .iter()
                .filter(|(_, b)| want.iter().all(|(k, v)| b.labels.get(k) == Some(v)))
                .map(|(id, b)| Fake::view(id, b))
                .collect();
            answer(200, json!({"value": value}))
        }
        (m, ["sandboxes", id, rest @ ..]) => {
            let mut boxes = f.boxes.lock().unwrap();
            // The service's IDs have one form; any other is a 400.
            if !id.starts_with("sb-") {
                return error(400, "InvalidRequest");
            }
            if m == "DELETE" && rest.is_empty() {
                boxes.remove(*id);
                if std::mem::take(&mut *f.locked_delete.lock().unwrap()) {
                    return error(409, "ResourceLocked");
                }
                return answer(204, Value::Null);
            }
            let Some(b) = boxes.get_mut(*id) else {
                return error(404, "SandboxNotFound");
            };
            match (m, rest) {
                ("GET", []) => answer(200, Fake::view(id, b)),
                ("POST", ["stop"]) => {
                    if b.state != "Running" {
                        return error(409, "SandboxNotRunning");
                    }
                    b.state = "Stopped";
                    answer(200, json!({"sandboxId": id}))
                }
                ("POST", ["resume"]) => {
                    if b.state != "Stopped" {
                        return error(409, "InvalidSandboxState");
                    }
                    b.state = "Running";
                    answer(200, Fake::view(id, b))
                }
                ("POST", ["executeCommand" | "executeShellCommand"]) => {
                    if b.state != "Running" {
                        return error(409, "SandboxNotRunning");
                    }
                    let cmd = json_body["command"].as_str().unwrap_or_default();
                    let args: Vec<String> =
                        serde_json::from_value(json_body["args"].clone()).unwrap_or_default();
                    let (code, out) = match (cmd, args.as_slice()) {
                        ("cat", [p]) => match b.files.get(p) {
                            Some(d) => (0, String::from_utf8_lossy(d).into_owned()),
                            None => (1, String::new()),
                        },
                        ("echo", a) => (0, a.join(" ") + "\n"),
                        ("true", _) => (0, String::new()),
                        _ => (127, String::new()),
                    };
                    answer(
                        200,
                        json!({"exitCode": code, "stdout": out, "stderr": "", "executionTimeMs": 1}),
                    )
                }
                ("POST", ["egresspolicy"]) if !policy_ok(&json_body) => {
                    error(400, "InvalidRequest")
                }
                ("POST", ["egresspolicy"]) => answer(200, json!({"validationWarnings": []})),
                ("POST", ["files"]) => {
                    let p = query.get("path").cloned().unwrap_or_default();
                    b.files.insert(p, body.to_vec());
                    answer(201, json!({"success": true, "bytesWritten": body.len()}))
                }
                _ => error(404, "NoRoute"),
            }
        }
        _ => error(404, "NoRoute"),
    }
}

async fn start() -> (Arc<Fake>, AcaGroup) {
    let fake = Arc::new(Fake::default());
    let app = axum::Router::new()
        .fallback(handle)
        .with_state(fake.clone());
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    let clock = system_clock();
    let client = AcaClient::new(
        &base,
        &GroupId::parse(GROUP).unwrap(),
        CachedToken::new(StaticToken("t".into()), clock),
    )
    .unwrap()
    .with_retry(RetryPolicy {
        attempts: 1,
        base: Duration::ZERO,
        max_wait: Duration::ZERO,
    });
    let g = AcaGroup::new(
        client,
        AcaOpts {
            poll: Duration::from_millis(1),
            // What the node sets for the default keep window of 48 h.
            delete_after: ether_sandbox::names::delete_after(48 * 3_600_000),
            ..AcaOpts::default()
        },
    );
    (fake, g)
}

fn spec(run: &str) -> SandboxSpec {
    SandboxSpec {
        name: sandbox_name("dep1", run, 1),
        image: "public:ubuntu".into(),
        labels: labels("dep1", "space1", run, 1, "node1", SandboxKind::Aca),
        size: Size {
            cpu_milli: 1000,
            memory_mib: 2048,
            disk_mib: None,
            pids: None,
        },
        egress: EgressPolicy::deny_all(),
        env: BTreeMap::new(),
        command: Vec::new(),
        reference: None,
        data_disk: None,
    }
}

fn mine() -> BTreeMap<String, String> {
    BTreeMap::from([(LABEL_DEPLOYMENT.to_string(), "dep1".to_string())])
}

#[tokio::test]
async fn create_is_idempotent_by_name() {
    let (f, g) = start().await;
    let s = spec("run_a");
    let a = g.create(&s).await.unwrap();
    let b = g.create(&s).await.unwrap();
    assert_eq!(a, b);
    assert_eq!(a.kind, SandboxKind::Aca);
    assert_eq!(f.calls("POST sandboxes"), 1, "one create call");
    let l = g.list(&mine()).await.unwrap();
    assert_eq!(l.len(), 1);
    assert_eq!(l[0].label(LABEL_NAME), Some(s.name.as_str()));
    assert_eq!(l[0].label("ether.kind"), Some("aca"));
    assert_eq!(l[0].state, SandboxState::Running);
    assert_eq!(l[0].image.as_deref(), Some("public:ubuntu"));
    assert_eq!(
        l[0].size.map(|z| (z.cpu_milli, z.memory_mib)),
        Some((1000, 2048))
    );
    // The create body: resources, the name label, identity blocked, and a
    // deny-all policy.
    let bodies = f.bodies.lock().unwrap();
    let (_, body) = bodies.iter().find(|(r, _)| r == "POST sandboxes").unwrap();
    assert_eq!(
        body["resources"],
        json!({"cpu": "1000m", "memory": "2048Mi"})
    );
    assert_eq!(body["sourcesRef"]["diskImage"]["name"], "ubuntu");
    assert_eq!(body["labels"][LABEL_NAME], s.name.as_str());
    assert_eq!(
        body["identitySettings"],
        json!([{"identity": "system", "lifecycle": "None"}])
    );
    assert_eq!(body["egressPolicy"], json!({"defaultAction": "Deny"}));
    // The auto-suspend is explicit: the service's default, which the
    // keepalive period of a run is a third of.
    assert_eq!(
        body["lifecycle"],
        json!({
            "autoSuspendPolicy": {"enabled": true, "interval": 300, "mode": "Memory"},
            // Later than the node's own window, and only once suspended.
            "autoDeletePolicy": {"enabled": true, "deleteIntervalInSeconds": 49 * 3600,
                "trigger": "AfterSuspend"},
        })
    );
    assert_eq!(
        g.keepalive_every(SandboxKind::Aca),
        Some(std::time::Duration::from_secs(100))
    );
}

/// A node ID has 64 characters, one more than a label value may have: the
/// create goes through, and the list by the whole node ID finds the sandbox.
#[tokio::test]
async fn a_long_node_id_is_a_label_the_service_takes() {
    let (_f, g) = start().await;
    let node = "a1".repeat(32);
    let mut s = spec("run_node");
    s.labels.insert("ether.node".into(), node.clone());
    g.create(&s).await.unwrap();
    let mut want = mine();
    want.insert("ether.node".into(), node);
    assert_eq!(g.list(&want).await.unwrap().len(), 1);
    want.insert("ether.node".into(), "a2".repeat(32));
    assert_eq!(g.list(&want).await.unwrap().len(), 0);
}

#[tokio::test]
async fn a_create_race_keeps_the_oldest() {
    let (f, g) = start().await;
    *f.on_create.lock().unwrap() = OnCreate::Twin;
    let s = spec("run_race");
    let sb = g.create(&s).await.unwrap();
    let left = g.list(&mine()).await.unwrap();
    assert_eq!(left.len(), 1, "the younger one is deleted: {left:?}");
    // The kept one is the twin, the older (sb-1); ours (sb-2) is deleted.
    let ids: Vec<String> = f.boxes.lock().unwrap().keys().cloned().collect();
    assert_eq!(ids, vec!["sb-1".to_string()]);
    assert_eq!(f.calls("DELETE sandboxes/sb-2"), 1);
    // Calls by name reach the kept one.
    let out = g.exec(&sb, &["echo", "hi"]).await.unwrap();
    assert_eq!(out.stdout, b"hi\n");
    assert!(f.calls("POST sandboxes/sb-1/executeCommand") >= 1);
}

#[tokio::test]
async fn a_create_with_no_clear_answer_is_found_by_its_label() {
    let (f, g) = start().await;
    *f.on_create.lock().unwrap() = OnCreate::MadeThen500;
    let sb = g.create(&spec("run_lost")).await.unwrap();
    assert_eq!(f.calls("POST sandboxes"), 1, "a create is never sent twice");
    assert!(g.inspect(&sb).await.unwrap().is_some());

    *f.on_create.lock().unwrap() = OnCreate::Fail500;
    let e = g.create(&spec("run_failed")).await.unwrap_err();
    assert!(matches!(e, GroupError::Other(_)), "{e:?}");
    assert_eq!(g.list(&mine()).await.unwrap().len(), 1);
}

#[tokio::test]
async fn rate_limits_and_quotas_map_to_the_trait() {
    let (f, g) = start().await;
    *f.on_create.lock().unwrap() = OnCreate::RateLimited;
    assert_eq!(
        g.create(&spec("run_r")).await.unwrap_err(),
        GroupError::RateLimited {
            retry_after: Duration::from_secs(7)
        }
    );
    *f.on_create.lock().unwrap() = OnCreate::Quota;
    assert!(matches!(
        g.create(&spec("run_q")).await.unwrap_err(),
        GroupError::Quota(_)
    ));
    assert!(g.list(&mine()).await.unwrap().is_empty());
    // An image in no form the group knows is refused before any call.
    let mut s = spec("run_img");
    s.image = "ghcr.io/x/y@sha256:short".into();
    assert!(g.create(&s).await.is_err());
    assert_eq!(f.calls("POST sandboxes"), 2);
    assert_eq!(f.calls("GET diskimages"), 0);
}

#[tokio::test]
async fn destroy_and_calls_on_a_gone_sandbox() {
    let (f, g) = start().await;
    let gone = SandboxRef {
        name: "ether-dep1-never-e1".into(),
        kind: SandboxKind::Aca,
    };
    g.destroy(&gone).await.unwrap();
    assert_eq!(g.inspect(&gone).await.unwrap(), None);
    assert_eq!(
        g.exec(&gone, &["true"]).await.unwrap_err(),
        GroupError::Gone
    );
    assert_eq!(g.stop(&gone).await.unwrap_err(), GroupError::Gone);

    let sb = g.create(&spec("run_d")).await.unwrap();
    g.destroy(&sb).await.unwrap();
    g.destroy(&sb).await.unwrap();
    assert_eq!(g.inspect(&sb).await.unwrap(), None);
    assert!(f.boxes.lock().unwrap().is_empty());
    // A delete that meets another one in flight (409 ResourceLocked) waits
    // until the sandbox is gone.
    let sb = g.create(&spec("run_lock")).await.unwrap();
    *f.locked_delete.lock().unwrap() = true;
    g.destroy(&sb).await.unwrap();
    assert!(f.boxes.lock().unwrap().is_empty());
    // A sandbox deleted behind the driver's back: the remembered ID is
    // gone, so it looks again by name and finds none.
    let sb = g.create(&spec("run_e")).await.unwrap();
    f.boxes.lock().unwrap().clear();
    assert_eq!(g.keepalive(&sb).await.unwrap_err(), GroupError::Gone);
    assert_eq!(
        g.stage_file(&sb, "/tmp/x", b"x").await.unwrap_err(),
        GroupError::Gone
    );
}

#[tokio::test]
async fn the_409_codes_of_stop_resume_and_exec() {
    let (f, g) = start().await;
    let sb = g.create(&spec("run_s")).await.unwrap();
    // Resume of a running sandbox: 409 InvalidSandboxState, done already.
    g.resume(&sb).await.unwrap();
    g.stop(&sb).await.unwrap();
    assert_eq!(
        g.inspect(&sb).await.unwrap().unwrap().state,
        SandboxState::Suspended
    );
    // Stop of a stopped sandbox: 409 SandboxNotRunning, done already.
    g.stop(&sb).await.unwrap();
    assert_eq!(f.calls("POST sandboxes/sb-1/stop"), 2);
    // Exec and keepalive on a suspended sandbox resume it first.
    let out = g.exec(&sb, &["echo", "up"]).await.unwrap();
    assert_eq!(out.stdout, b"up\n");
    assert_eq!(
        g.inspect(&sb).await.unwrap().unwrap().state,
        SandboxState::Running
    );
    g.stop(&sb).await.unwrap();
    g.keepalive(&sb).await.unwrap();
    assert_eq!(f.calls("POST sandboxes/sb-1/resume"), 3);
    // A create of a name whose sandbox suspended resumes it.
    g.stop(&sb).await.unwrap();
    g.create(&spec("run_s")).await.unwrap();
    assert_eq!(
        g.inspect(&sb).await.unwrap().unwrap().state,
        SandboxState::Running
    );
}

#[tokio::test]
async fn set_egress_and_stage_file_send_what_the_service_reads() {
    let (f, g) = start().await;
    let sb = g.create(&spec("run_x")).await.unwrap();
    let node = Route::http("10.0.0.4", 80);
    let p = EgressPolicy::only(node.clone()).with_header(node, "X-Ether-Runner", Secret::new("v"));
    g.set_egress(&sb, &p).await.unwrap();
    let bodies = f.bodies.lock().unwrap().clone();
    let (_, body) = bodies
        .iter()
        .find(|(r, _)| r.ends_with("/egresspolicy"))
        .unwrap();
    assert_eq!(
        body["rules"][0]["match"],
        json!({"host": "10.0.0.4", "scheme": "http"})
    );
    assert_eq!(body["rules"][0]["action"]["type"], "Transform");
    // Another port is a TCP transport rule to the address.
    g.set_egress(&sb, &EgressPolicy::only(Route::http("10.0.0.4", 4748)))
        .await
        .unwrap();
    let bodies = f.bodies.lock().unwrap().clone();
    let (_, body) = bodies
        .iter()
        .rfind(|(r, _)| r.ends_with("/egresspolicy"))
        .unwrap();
    assert_eq!(
        body["transportRules"]["rules"][0],
        json!({"action": "Allow", "protocol": "Tcp", "destination": "10.0.0.4/32", "port": 4748})
    );
    // A host name on another port cannot be one, and is refused before any call.
    let e = g
        .set_egress(&sb, &EgressPolicy::only(Route::http("node.internal", 4748)))
        .await
        .unwrap_err();
    assert!(matches!(e, GroupError::Unsupported(_)), "{e:?}");

    // The egress layer: a Rewrite rule per ruled host to the gateway's host
    // name in the VNet, with the sandbox's key and the host set and the
    // sandbox's Authorization removed; full inspection; a bypassed host
    // gets no rule; the node's own route stays an allow rule after them.
    let node = Route::http("10.0.0.4", 80);
    let mut p = EgressPolicy::only(node.clone()).with_ruled(
        vec![
            "github.com".into(),
            "*.visualstudio.com".into(),
            "pkgs.example".into(),
        ],
        vec!["pkgs.example".into()],
        Secret::new("egk_test"),
    );
    p.ruled_to = Some(Route::https("gateway.internal.example", 443));
    g.set_egress(&sb, &p).await.unwrap();
    let bodies = f.bodies.lock().unwrap().clone();
    let (_, body) = bodies
        .iter()
        .rfind(|(r, _)| r.ends_with("/egresspolicy"))
        .unwrap();
    assert_eq!(body["defaultAction"], "Deny");
    assert_eq!(body["trafficInspection"], "Full");
    let rules = body["rules"].as_array().unwrap();
    assert_eq!(rules.len(), 3, "{body:#}");
    assert_eq!(
        rules[0],
        json!({
            "name": "ether-ruled-0",
            "match": {"host": "github.com", "scheme": "https"},
            "action": {
                "type": "Rewrite",
                "host": "gateway.internal.example",
                "scheme": "https",
                "routingMode": "Vnet",
                "headers": [
                    {"operation": "Set", "name": "x-ether-egress", "value": "egk_test"},
                    {"operation": "Set", "name": "x-ether-host", "value": "github.com"},
                    {"operation": "Remove", "name": "Authorization"}
                ]
            }
        })
    );
    assert_eq!(rules[1]["match"]["host"], "*.visualstudio.com");
    assert_eq!(
        rules[1]["action"]["headers"][1]["value"],
        "*.visualstudio.com"
    );
    assert_eq!(
        rules[2]["match"],
        json!({"host": "10.0.0.4", "scheme": "http"})
    );
    assert_eq!(rules[2]["action"]["type"], "Allow");
    // The rewrite goes to a host name on the scheme's own port: never an
    // IP address and port (a Rewrite rule has no port).
    for to in [
        Route::http("10.0.0.4", 4748),
        Route::http("10.0.0.4", 80),
        Route::https("gateway.internal.example", 8443),
    ] {
        let mut p = EgressPolicy::only(Route::http("10.0.0.4", 4748)).with_ruled(
            vec!["github.com".into()],
            vec![],
            Secret::new("egk_test"),
        );
        p.ruled_to = Some(to.clone());
        let e = g.set_egress(&sb, &p).await.unwrap_err();
        assert!(matches!(e, GroupError::Unsupported(_)), "{to:?}: {e:?}");
    }

    g.stage_file(&sb, "/tmp/a.txt", b"bytes").await.unwrap();
    let out = g.exec(&sb, &["cat", "/tmp/a.txt"]).await.unwrap();
    assert_eq!(out.stdout, b"bytes");
    let calls = f.calls.lock().unwrap().clone();
    assert!(
        calls.iter().any(|c| c == "POST sandboxes/sb-1/files"),
        "{calls:?}"
    );
}

#[tokio::test]
async fn the_driver_passes_the_conformance_suite_on_the_fake() {
    let (_, g) = start().await;
    let e = Env {
        deployment: format!("conf{}", ether_data::util::random_hex(6)),
        node: "node_conformance".into(),
        kind: SandboxKind::Aca,
        image: "public:ubuntu".into(),
        command: Vec::new(),
        faults: None,
        host_alias: None,
        egress_skip: Some("the fake data plane has no network".into()),
        read_file: vec!["cat".into()],
    };
    let r = conformance::run(&g, &e).await.expect("conformance");
    assert!(r.passed.contains(&"create is idempotent and running"));
    assert!(r.passed.contains(&"stop and resume"));
    assert!(r.passed.contains(&"stage_file"));
}

#[tokio::test]
async fn an_oci_image_becomes_one_disk_image_of_the_group() {
    let (fake, g) = start().await;
    let oci = format!("ghcr.io/o/ether-sandbox@sha256:{}", "ab".repeat(32));
    let mut a = spec("run-a");
    a.image = oci.clone();
    g.create(&a).await.unwrap();
    // Made once, read until ready, then used by its ID.
    assert_eq!(fake.calls("POST diskimages"), 1);
    let disks = fake.disks.lock().unwrap().clone();
    assert_eq!(disks.len(), 1);
    assert_eq!(disks[0].1, "ether-sandbox-abababababab");
    let created = fake
        .bodies
        .lock()
        .unwrap()
        .iter()
        .find(|(r, _)| r == "POST sandboxes")
        .unwrap()
        .1
        .clone();
    assert_eq!(created["sourcesRef"]["diskImage"]["id"], disks[0].0);
    // A second run finds it by its name.
    let mut b = spec("run-b");
    b.image = oci;
    g.create(&b).await.unwrap();
    assert_eq!(fake.calls("POST diskimages"), 1);
    // A disk image that the service deleted is made again.
    fake.disks.lock().unwrap().clear();
    let mut c = spec("run-c");
    c.image = format!("ghcr.io/o/ether-sandbox@sha256:{}", "ab".repeat(32));
    g.create(&c).await.unwrap();
    assert_eq!(fake.calls("POST diskimages"), 2);
}
