//! V1 durability proof: a run resumes on another node at the exact step.
//!
//! Two nodes of one deployment share one referee and bucket folder. Node A
//! leads the person's space and runs a thread with the `echo` backend until
//! the run asks the person a question (it waits in `needs_input`, with its Pi
//! session committed). Node A then stops: cleanly (it hands the run over) or
//! hard (it vanishes, and B waits for the leases to expire). Node B restores
//! the space from the bucket, keeps the run at the question, takes the
//! answer, and finishes the run. The steps go on from the saved step, with no
//! step repeated, and the model sees the answer as the result of its question.
//!
//! These tests need Pi (the harness) on the machine, so they run only when
//! `ETHER_TEST_PI` is set: `ETHER_TEST_PI=1 cargo test --test resume`. Pi is
//! `pi` from the PATH, or the program in `ETHER_PI`. Without it they pass at
//! once and say that they were skipped. They need no Docker, no model
//! account and no network: Pi runs on the host and the model is `echo`.
//!
//! The waits poll observable state with an upper bound as a guard only; the
//! leases are short (6 s) through the node config, so a hard stop takes
//! about 8 s to fail over.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use ether::Node;
use ether_config::config::{NetworkKind, NodeConfig};
use ether_data::model::{DEPLOYMENT, Query};
use ether_mesh::node_id;
use ether_sandbox::harness::SandboxKind;
use ether_trust::{CertBody, ManualWall, Membership, OwnerKey, Spaces, TrustRoot};
use reqwest::StatusCode;
use serde_json::{Value, json};
use tempfile::TempDir;

const T0: u64 = 1_800_000_000;
/// A guard only: no wait in these tests should come near it.
const GUARD: Duration = Duration::from_secs(120);
const ANSWER: &str = "Keep as redirect";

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

struct World {
    tmp: TempDir,
    owner: OwnerKey,
    trust: TrustRoot,
}

impl World {
    fn new() -> Self {
        let owner = OwnerKey::generate();
        let trust = TrustRoot {
            deployment: "dep-1".into(),
            owners: vec![owner.id()],
        };
        World {
            tmp: TempDir::new().unwrap(),
            owner,
            trust,
        }
    }

    fn dir(&self, name: &str) -> PathBuf {
        self.tmp.path().join(name)
    }

    async fn start(&self, name: &str) -> Node {
        let id = node_id(&self.dir(name)).unwrap().to_string();
        let body = CertBody::new("dep-1", &id, name, Spaces::All, T0);
        let m = Membership {
            trust: self.trust.clone(),
            cert: self.owner.certify(&body),
        };
        // One referee folder, which is also the bucket of both nodes.
        let mut cfg = NodeConfig::new(
            self.tmp.path().join("referee"),
            vec!["default".into()],
            NetworkKind::Direct,
        );
        cfg.http = "127.0.0.1:0".into();
        cfg.slots = 1;
        cfg.sandbox = SandboxKind::Host;
        cfg.space_lease_ms = 6_000;
        cfg.run_lease_ms = 6_000;
        Node::start(&self.dir(name), &cfg, Some(m), ManualWall::new(T0))
            .await
            .expect("node starts")
    }
}

#[derive(Clone, Copy, PartialEq)]
enum StopKind {
    Clean,
    Hard,
}

fn pi_enabled() -> bool {
    let on = std::env::var_os("ETHER_TEST_PI").is_some_and(|v| !v.is_empty() && v != "0");
    if !on {
        eprintln!("skipped: set ETHER_TEST_PI=1 to run the resume proof (it needs Pi)");
    }
    on
}

/// The steps of a run as (seq, kind, node, title).
fn steps(v: &Value) -> Vec<(u64, String, String, String)> {
    v["steps"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| {
            (
                s["seq"].as_u64().unwrap(),
                s["kind"].as_str().unwrap().to_string(),
                s["node"].as_str().unwrap().to_string(),
                s["title"].as_str().unwrap().to_string(),
            )
        })
        .collect()
}

fn kinds(v: &Value) -> Vec<(String, String)> {
    steps(v).into_iter().map(|(_, k, n, _)| (k, n)).collect()
}

fn pairs(list: &[(&str, &str)]) -> Vec<(String, String)> {
    list.iter()
        .map(|(k, n)| (k.to_string(), n.to_string()))
        .collect()
}

/// The saved Pi session of a run, as JSON entries.
async fn session(node: &Node, space: &str, run: &str) -> Vec<Value> {
    let st = node
        .app()
        .spaces
        .query(
            space,
            Query::Get {
                kind: "runstate".into(),
                id: run.into(),
            },
        )
        .await
        .unwrap();
    st["session"]
        .as_str()
        .expect("a saved session")
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

/// Waits until the bucket has every write of `space` up to now.
async fn shipped(node: &Node, space: &str) {
    let (now, _) = node.app().spaces.shipped(space).await.expect("led here");
    let end = Instant::now() + GUARD;
    loop {
        let (_, done) = node.app().spaces.shipped(space).await.expect("led here");
        if done >= now {
            return;
        }
        assert!(Instant::now() < end, "space {space} was not shipped");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

async fn resume_on_another_node(stop: StopKind) {
    let w = World::new();
    let a = w.start("node-a").await;
    let mut c = Client {
        http: reqwest::Client::new(),
        base: format!("http://{}", a.http()),
        cookie: None,
    };
    let (code, _) = a.app().new_claim(true).await.unwrap();
    let (s, me) = c
        .send("POST", "/claim", Some(json!({"code": code, "name": "Ana"})))
        .await;
    assert_eq!(s, StatusCode::OK, "{me}");
    let (s, be) = c
        .send(
            "POST",
            "/backends",
            Some(json!({"name": "Echo", "kind": "echo", "models": ["echo"], "default_model": "echo"})),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{be}");
    // "ask me" makes the echo model ask a question before it writes.
    let (s, t) = c
        .send(
            "POST",
            "/threads",
            Some(json!({"text": "Write the notes, ask me first", "backend": be["id"]})),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{t}");
    let space = t["thread"]["space"].as_str().unwrap().to_string();
    let thread = t["thread"]["id"].as_str().unwrap().to_string();
    let path = format!("/s/{space}/threads/{thread}");

    // 1. On node A the run reaches a saved step: the question. The thread
    // state is a later write than the run's (each is answered after its
    // ship), so wait for both.
    let before = c
        .wait("question on node A", &path, |v| {
            v["run"]["state"] == "needs_input" && v["thread"]["state"] == "needs_you"
        })
        .await;
    let run = before["run"]["id"].as_str().unwrap().to_string();
    assert_eq!(before["run"]["holder_name"], "node-a");
    assert_eq!(before["run"]["lease_epoch"], 1);
    assert_eq!(before["run"]["step"], 3);
    assert_eq!(
        kinds(&before),
        pairs(&[
            ("setup", "node-a"),
            ("model", "node-a"),
            ("question", "node-a")
        ])
    );
    let question = before["run"]["question"].clone();
    assert_eq!(question["text"], "Keep the old route as a redirect?");
    // The committed session waits on the question: one ask_person call,
    // no result yet.
    let saved = session(&a, &space, &run).await;
    let last = saved.last().unwrap();
    assert_eq!(last["message"]["role"], "assistant");
    assert_eq!(last["message"]["content"][0]["name"], "ask_person");

    // 2. Node B joins the deployment, then node A stops.
    let b = w.start("node-b").await;
    // Ana opts B in to hold her personal space, so that B follows it. She
    // asks through B: B always knows itself, and A knows B once B calls.
    let b_id = b.app().node_id.clone();
    let mut via_b = Client {
        http: reqwest::Client::new(),
        base: format!("http://{}", b.http()),
        cookie: c.cookie.clone(),
    };
    let (s, v) = via_b
        .send("PUT", &format!("/me/space-nodes/{b_id}"), None)
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    b.sync_people().await.unwrap();
    match stop {
        StopKind::Clean => a.stop().await,
        StopKind::Hard => {
            // A crash loses what was not shipped yet (up to about a second
            // of writes). Wait for the ship, so that the test is exact.
            shipped(&a, DEPLOYMENT).await;
            shipped(&a, &space).await;
            a.abort().await;
        }
    }

    // 3. Node B leads, restores the space from the bucket and takes the run
    // at the same step, still waiting on the same question. With no answer
    // yet it parks the run at once: no slot is held while it waits.
    c.base = format!("http://{}", b.http());
    let moved = c
        .wait("run parked by node B", &path, |v| {
            v["run"]["holder_name"] == "node-b" && v["run"]["parked"] == true
        })
        .await;
    assert_eq!(moved["run"]["state"], "needs_input", "{:#}", moved["run"]);
    assert_eq!(moved["run"]["lease_epoch"], 2);
    assert_eq!(moved["run"]["step"], 3);
    assert_eq!(moved["run"]["question"], question);
    assert_eq!(moved["thread"]["state"], "needs_you");
    assert_eq!(steps(&moved), steps(&before));

    // 4. The person answers on node B; node B takes the parked run again
    // (epoch 3) and it goes on and finishes there.
    let (s, v) = c
        .send(
            "POST",
            &format!("{path}/messages"),
            Some(json!({"text": ANSWER})),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    // The end of a run is two writes: the run, then its thread. Wait for
    // both, or a read between them sees a done run in a running thread.
    let done = c
        .wait("end of the run", &path, |v| {
            matches!(v["run"]["state"].as_str(), Some("done" | "failed"))
                && v["thread"]["state"] != "running"
        })
        .await;
    assert_eq!(done["run"]["state"], "done", "{:#}", done["run"]);
    assert_eq!(done["thread"]["state"], "done");
    assert_eq!(done["run"]["lease_epoch"], 3);

    // The steps go on from step 3, each once, in order.
    let all = steps(&done);
    let seqs: Vec<u64> = all.iter().map(|s| s.0).collect();
    assert_eq!(seqs, (1..=8).collect::<Vec<u64>>(), "{all:#?}");
    assert_eq!(&all[..3], &steps(&before)[..]);
    assert_eq!(
        kinds(&done),
        pairs(&[
            ("setup", "node-a"),
            ("model", "node-a"),
            ("question", "node-a"),
            ("answer", "node-b"),
            ("setup", "node-b"),
            ("model", "node-b"),
            ("tool", "node-b"),
            ("model", "node-b"),
        ]),
        "{all:#?}"
    );
    assert_eq!(all[3].3, format!("You answered: {ANSWER}"));
    assert_eq!(all[6].3, "Wrote ether-notes.md");
    assert!(all[7].3.starts_with("I wrote `ether-notes.md`"), "{all:#?}");

    // The model saw one question, the answer as its result, and wrote once.
    let saved = session(&b, &space, &run).await;
    let calls: Vec<&Value> = saved
        .iter()
        .filter(|e| e["message"]["role"] == "assistant")
        .flat_map(|e| e["message"]["content"].as_array().unwrap())
        .filter(|c| c["type"] == "toolCall")
        .collect();
    let names: Vec<&str> = calls.iter().map(|c| c["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["ask_person", "write"]);
    let results: Vec<&Value> = saved
        .iter()
        .filter(|e| e["message"]["role"] == "toolResult")
        .map(|e| &e["message"])
        .collect();
    assert_eq!(results.len(), 2);
    assert_eq!(results[0]["toolCallId"], calls[0]["id"]);
    assert_eq!(results[0]["content"][0]["text"], ANSWER);
    let notes = calls[1]["arguments"]["content"].as_str().unwrap();
    assert!(
        notes.contains(&format!("Answer from the person: {ANSWER}")),
        "{notes}"
    );

    b.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_resumes_at_the_exact_step_after_a_clean_stop() {
    if pi_enabled() {
        resume_on_another_node(StopKind::Clean).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_resumes_at_the_exact_step_after_a_hard_stop() {
    if pi_enabled() {
        resume_on_another_node(StopKind::Hard).await;
    }
}
