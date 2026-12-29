//! The runner protocol end to end: a node, ether-runner (`runner/`) as a
//! plain process, and a fake Pi (`runner/test/fake-pi.ts`) that speaks Pi's
//! RPC mode. One run: hello, stage, one turn with a question and a file
//! write, checkpoints, a drop of the connection in the middle of the turn
//! and the replay after it, park, supersede, and the fences.
//!
//! It needs Node 22.18 or newer and Git, so it runs only with
//! `ETHER_TEST_RUNNER=1` (the `runner` CI job sets it).
//!
//! Every wait is on a frame or a process exit; a guard timeout only turns a
//! hang into a failure.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use ether::Node;
use ether::gateway::{self, Route, RunAudit};
use ether::runner_conn::{self, Expect, Incoming, Pins, RunnerConn};
use ether::runner_protocol::{Checkpoint, CkptReason, Down, Stage, Up};
use ether_api::tools::Tool;
use ether_config::config::{GatewayLimits, NetworkKind, NodeConfig};
use ether_data::types::{BackendKind, GatewayCall};
use ether_mesh::node_id;
use ether_trust::{CertBody, ManualWall, Membership, OwnerKey, Spaces, TrustRoot};
use futures_util::{SinkExt, StreamExt};
use reqwest::StatusCode;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

const T0: u64 = 1_800_000_000;
const GUARD: Duration = Duration::from_secs(60);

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

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .expect("git runs");
    assert!(out.status.success(), "git {args:?}: {out:?}");
    String::from_utf8(out.stdout).unwrap()
}

async fn next(conn: &mut RunnerConn) -> Incoming {
    tokio::time::timeout(GUARD, conn.next())
        .await
        .expect("the runner answers in time")
        .expect("the handle is open")
}

/// The durable frames of the turn, as the run got them.
struct Turn {
    events: Vec<Up>,
    ckpts: Vec<(u64, Checkpoint)>,
}

fn ws_request(
    url: &str,
    token: &str,
) -> tokio_tungstenite::tungstenite::handshake::client::Request {
    let mut req = url.into_client_request().unwrap();
    req.headers_mut()
        .insert("authorization", format!("Bearer {token}").parse().unwrap());
    req
}

fn hello(run: &str, epoch: u64, ack: u64) -> String {
    json!({
        "type": "hello", "versions": [1], "run": run, "epoch": epoch,
        "runner": {"version": "test"}, "harness": {"name": "pi", "version": "1.5.2", "session_formats": [3]},
        "image": null, "ack": ack, "ops": [],
        "state": {"staged": false, "turn": null, "pending_tools": [], "parked": false}
    })
    .to_string()
}

type Ws =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

async fn recv(ws: &mut Ws) -> Option<Value> {
    loop {
        match tokio::time::timeout(GUARD, ws.next())
            .await
            .expect("a frame in time")
        {
            Some(Ok(Message::Text(t))) => return Some(serde_json::from_str(&t).unwrap()),
            Some(Ok(Message::Close(_))) | None | Some(Err(_)) => return None,
            Some(Ok(_)) => continue,
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_over_the_runner_connection() {
    if std::env::var("ETHER_TEST_RUNNER").as_deref() != Ok("1") {
        eprintln!("skipped: set ETHER_TEST_RUNNER=1 (needs Node 22.18+ and Git)");
        return;
    }
    let tmp = TempDir::new().unwrap();
    let node = start(&tmp).await;
    let gw = node.gateway();
    let run = "run-rnr-1";
    let gw_token = "runner-e2e-gateway-token";
    let runner_token = "runner-e2e-runner-token-1";

    gateway::open_run(
        gw_token,
        Route {
            kind: BackendKind::Echo,
            upstream: String::new(),
            secret: None,
            provider: None,
            backend: "be-test".into(),
            person: None,
            azure: None,
            recall: None,
        },
        GatewayLimits {
            max_wait_secs: 0,
            max_calls: 50,
            max_request_bytes: 1 << 20,
        },
        RunAudit {
            app: node.app().clone(),
            space: "default".into(),
            run: run.into(),
            calls: 0,
        },
    );
    let mut conn = runner_conn::expect(Expect {
        run: run.into(),
        epoch: 1,
        runner_token: runner_token.into(),
        gateway_token: Some(gw_token.into()),
        pins: Pins {
            runner: Some("0.1.0".into()),
            harness: Some("1.5.2".into()),
            image: None,
        },
        ..Default::default()
    });

    // The work folder: a Git repository with one commit.
    let work = tmp.path().join("work");
    std::fs::create_dir_all(&work).unwrap();
    git(&work, &["init", "-q", "-b", "main"]);
    std::fs::write(work.join("README.md"), "hello\n").unwrap();
    git(&work, &["add", "."]);
    git(
        &work,
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.invalid",
            "commit",
            "-q",
            "-m",
            "first",
        ],
    );

    // ether-runner, a plain process, with the fake Pi as its harness.
    let fake_pi = root().join("runner/test/fake-pi.ts");
    let mut runner = tokio::process::Command::new("node")
        .arg(root().join("runner/src/main.ts"))
        // Not the proxy of a sandbox that this test itself runs in.
        .env_remove(ether_sandbox::sandbox::EGRESS_ENV)
        .env("ETHER_RUNNER_URL", format!("ws://{gw}/runner"))
        .env("ETHER_RUNNER_TOKEN", runner_token)
        .env("ETHER_RUNNER_RUN", run)
        .env("ETHER_RUNNER_EPOCH", "1")
        .env("ETHER_RUNNER_STATE", tmp.path().join("state"))
        .env(
            "ETHER_RUNNER_PI",
            // ETHER_TEST_RUNNER_PI (a JSON array, for example ["pi"]) runs
            // the test against another harness command, such as the real Pi.
            std::env::var("ETHER_TEST_RUNNER_PI")
                .unwrap_or_else(|_| json!(["node", fake_pi.to_string_lossy()]).to_string()),
        )
        .env("ETHER_RUNNER_BACKOFF_MS", "20")
        .stdin(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .expect("node runs the runner");

    // Hello: the runner's versions and its empty state.
    let Incoming::Connected(h) = next(&mut conn).await else {
        panic!("first: connected")
    };
    assert_eq!(h.run, run);
    assert_eq!(h.epoch, 1);
    assert_eq!(h.ack, 0);
    assert_eq!(h.harness.name, "pi");
    assert_eq!(h.harness.version, "1.5.2");
    assert!(!h.state.staged);
    assert_eq!(conn.outdated(&h), None);

    // Stage and one turn that asks the person first, then writes a file.
    conn.send(&Down::Stage(Box::new(Stage {
        work: work.to_string_lossy().into(),
        instructions: "Be brief.".into(),
        model: "echo".into(),
        api: "openai-completions".into(),
        tools: vec![Tool {
            name: "ask_person".into(),
            description: "Ask the person a question.".into(),
            parameters: json!({"type": "object", "properties": {"question": {"type": "string"}}}),
            route: None,
        }],
        ..Stage::default()
    })));
    conn.send(&Down::Turn {
        id: "t1".into(),
        text: "Tidy the README, ask me first".into(),
    });

    // Up to the question. The node acks what came before the tool start,
    // and holds the acks of the tool start and the tool call.
    let mut t = Turn {
        events: vec![],
        ckpts: vec![],
    };
    let mut held = false;
    let call = loop {
        match next(&mut conn).await {
            Incoming::Checkpoint { seq, ckpt } => {
                if !held {
                    conn.ack(seq);
                }
                t.ckpts.push((seq, *ckpt));
            }
            Incoming::Event { seq, up } => {
                let up = *up;
                if matches!(up, Up::ToolStart { .. }) {
                    held = true;
                }
                if !held {
                    conn.ack(seq);
                }
                if let Up::ToolCall { call, name, .. } = &up {
                    assert_eq!(name, "ask_person");
                    let call = call.clone();
                    t.events.push(up);
                    break call;
                }
                t.events.push(up);
            }
            other => panic!("before the question: {other:?}"),
        }
    };
    // A checkpoint came before the model message that asks.
    assert!(!t.ckpts.is_empty(), "{:?}", t.events);
    assert_eq!(t.ckpts[0].1.reason, CkptReason::Message);
    let acked = conn.acked();
    assert!(acked >= 2, "acked {acked}");

    // The connection drops in the middle of the turn. The runner reconnects
    // by itself: its hello has the last ack and the open tool call, and it
    // replays the tool start and the tool call, which the node drops.
    conn.drop_connection();
    assert!(matches!(
        next(&mut conn).await,
        Incoming::Disconnected { .. }
    ));
    let Incoming::Connected(h) = next(&mut conn).await else {
        panic!("connected again")
    };
    // An ack is a live frame: the last one can be lost with the dropped
    // connection, so the runner's hello may be behind the node's ack. The
    // welcome then brings the runner's ack up to the node's (the replay
    // check below).
    assert!(
        h.ack <= acked,
        "hello ack {} after the node's {acked}",
        h.ack
    );
    assert!(h.state.staged);
    assert_eq!(h.state.turn.as_deref(), Some("t1"));
    assert_eq!(h.state.pending_tools, vec![call.clone()]);

    // The answer; the rest of the turn.
    conn.send(&Down::ToolResult {
        call: call.clone(),
        text: "Keep as redirect".into(),
        is_error: false,
        take: None,
    });
    let mut last = 0;
    let mut replay_checked = false;
    loop {
        let (seq, done) = match next(&mut conn).await {
            Incoming::Checkpoint { seq, ckpt } => {
                t.ckpts.push((seq, *ckpt));
                (seq, false)
            }
            Incoming::Event { seq, up } => {
                let done = matches!(*up, Up::Settled { .. });
                t.events.push(*up);
                (seq, done)
            }
            other => panic!("in the turn: {other:?}"),
        };
        if !replay_checked {
            // The replayed frames came on this connection before any new
            // one: the two held ones. Not those whose ack the drop lost:
            // the welcome carries the node's ack, and the runner replays
            // only what is after it.
            assert_eq!(
                conn.replayed(),
                2,
                "hello ack {}, the node's {acked}",
                h.ack
            );
            replay_checked = true;
        }
        assert!(seq > last, "in order: {seq} after {last}");
        last = seq;
        conn.ack(seq);
        if done {
            break;
        }
    }
    // Each durable frame came once, in order.
    let names: Vec<&str> = t
        .events
        .iter()
        .filter_map(|e| match e {
            Up::ToolStart { name, .. } => Some(name.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(names, ["ask_person", "write"]);
    let ends: Vec<(&str, &str)> = t
        .events
        .iter()
        .filter_map(|e| match e {
            Up::ToolEnd { name, result, .. } => Some((name.as_str(), result.as_str())),
            _ => None,
        })
        .collect();
    assert_eq!(ends[0], ("ask_person", "Keep as redirect"));
    assert_eq!(ends[1].0, "write");
    let Some(Up::Message { text, .. }) = t
        .events
        .iter()
        .rev()
        .find(|e| matches!(e, Up::Message { .. }))
    else {
        panic!("a final message")
    };
    assert!(text.contains("ether-notes.md"), "{text}");
    assert!(
        t.events
            .iter()
            .any(|e| matches!(e, Up::Text { delta, .. } if delta.contains("ether-notes.md")))
    );

    // The checkpoint before the write's end has the new file in both diffs
    // and the session; the repository's index is as it was.
    let (_, tool_ckpt) = t
        .ckpts
        .iter()
        .find(|(_, c)| c.reason == CkptReason::Tool)
        .expect("a checkpoint before the write's end");
    assert!(tool_ckpt.diff_base.contains("ether-notes.md"));
    assert!(
        tool_ckpt
            .diff_base
            .contains("Answer from the person: Keep as redirect")
    );
    assert_eq!(tool_ckpt.diff_start, tool_ckpt.diff_base);
    assert!(tool_ckpt.numstat.contains("ether-notes.md"));
    assert!(
        tool_ckpt
            .session
            .as_deref()
            .unwrap_or_default()
            .contains("Keep as redirect")
    );
    let head = git(&work, &["rev-parse", "HEAD"]).trim().to_string();
    assert_eq!(tool_ckpt.base.as_deref(), Some(head.as_str()));
    assert_eq!(
        git(&work, &["status", "--porcelain"]),
        "?? ether-notes.md\n"
    );

    // The model calls went through the gateway on the connection: the
    // gateway token works there and only there.
    let r = reqwest::Client::new()
        .post(format!("http://{gw}/gw/{gw_token}/chat/completions"))
        .json(&json!({"model": "echo", "messages": [{"role": "user", "content": "hi"}]}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::FORBIDDEN);

    // Park: a last checkpoint, then parked with its sequence.
    conn.send(&Down::Park);
    let Incoming::Checkpoint {
        seq: park_seq,
        ckpt,
    } = next(&mut conn).await
    else {
        panic!("the park checkpoint")
    };
    assert_eq!(ckpt.reason, CkptReason::Park);
    conn.ack(park_seq);
    let Incoming::Event { seq, up } = next(&mut conn).await else {
        panic!("parked")
    };
    assert_eq!(
        *up,
        Up::Parked {
            seq,
            ckpt: Some(park_seq)
        }
    );
    conn.ack(seq);

    // Supersede: a newer connection with the same token, run and epoch
    // replaces the runner's; the runner exits with 3.
    let url = format!("ws://{gw}/runner");
    let (mut ws, _) = tokio_tungstenite::connect_async(ws_request(&url, runner_token))
        .await
        .unwrap();
    ws.send(Message::Text(hello(run, 1, seq).into()))
        .await
        .unwrap();
    let w = recv(&mut ws).await.expect("welcome");
    assert_eq!(w["type"], "welcome");
    assert_eq!(w["ack"], seq);
    let status = tokio::time::timeout(GUARD, runner.wait())
        .await
        .expect("the runner exits")
        .unwrap();
    assert_eq!(status.code(), Some(3));
    let Incoming::Connected(h) = next(&mut conn).await else {
        panic!("the new connection")
    };
    assert_eq!(h.runner.version, "test");
    assert_eq!(
        conn.outdated(&h).unwrap(),
        "the runner is test, the node pins 0.1.0"
    );

    // A newer epoch of the run fences the older one: its connection is
    // refused and closed, and a new one with the old epoch is refused.
    let _newer = runner_conn::expect(Expect {
        run: run.into(),
        epoch: 2,
        runner_token: "runner-e2e-runner-token-2".into(),
        gateway_token: None,
        pins: Pins::default(),
        ..Default::default()
    });
    let f = recv(&mut ws).await.expect("refused");
    assert_eq!(f["type"], "refused");
    assert_eq!(f["code"], "fenced");
    assert!(recv(&mut ws).await.is_none());
    let (mut old, _) = tokio_tungstenite::connect_async(ws_request(&url, runner_token))
        .await
        .unwrap();
    old.send(Message::Text(hello(run, 1, 0).into()))
        .await
        .unwrap();
    let f = recv(&mut old).await.expect("refused");
    assert_eq!(f["code"], "fenced");

    // A wrong token gets 401; the main listener has no /runner.
    let e = tokio_tungstenite::connect_async(ws_request(&url, "not-a-runner-token"))
        .await
        .unwrap_err();
    let tokio_tungstenite::tungstenite::Error::Http(r) = e else {
        panic!("{e:?}")
    };
    assert_eq!(r.status(), 401);
    let main = reqwest::get(format!("http://{}/runner", node.http()))
        .await
        .unwrap();
    assert_eq!(main.status(), StatusCode::NOT_FOUND);

    // Each model call of the turn left an audit record.
    gateway::finish(gw_token).await;
    let recs: Vec<GatewayCall> = node
        .app()
        .spaces
        .list::<GatewayCall>("default", Some(run))
        .await
        .unwrap();
    assert_eq!(recs.len(), 3, "{recs:?}");
    assert!(
        recs.iter()
            .all(|r| r.path == "chat/completions" && r.status == 200)
    );

    drop(conn);
    node.stop().await;
}
