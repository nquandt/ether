//! Local sessions (`ether chat`) on a running node:
//!
//! - what is said in the terminal is a thread in the person's own space, and
//!   a later search finds it;
//! - model calls and Ether tools go through the API with the person's
//!   sign-in, and the tools are the ones of the Assistant in a sandbox;
//! - only the person who started a session reaches it;
//! - the web app reaches the terminal while that is open: a message, an
//!   answer and a stop; no node takes the run;
//! - a session goes on on another computer, with its history.
//!
//! The first tests talk to `ether chat` as its Pi extension does, so they
//! need no Node. The last three run the real program with the real Pi in a
//! terminal, only with `ETHER_TEST_PI=1` (and with `ETHER_CHAT_MODULES`, a
//! `node_modules` folder with Pi). The model is a fake in this process.
//!
//! Its helpers are in local_helpers.rs. What happens after a crash or a
//! restart of the computer is in local_restart.rs. A start from the web app is
//! in local_web.rs. What the crate of the sessions asks of the runs is in
//! local_seams.rs.
//!
//! A wait looks at what the node has, with an upper bound as a guard only.

#[path = "local_helpers.rs"]
mod helpers;
#[path = "local_restart.rs"]
mod restart;
#[path = "local_seams.rs"]
mod seams;
#[path = "local_web.rs"]
mod web;

use std::io::{Read, Write};
use std::num::NonZeroU16;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::http::header;
use axum::response::IntoResponse;
use ether::Node;
use ether_client::chat::{Chat, Options, Place, listen};
use ether_client::chat_session;
use ether_client::client::{Api, ClientFile, Login};
use ether_data::model::DEPLOYMENT;
use ether_data::types::Backend;
use ether_git::hosts::GitHosts;
use ether_mesh::node_id;
use ether_trust::{CertBody, ManualWall, Membership, OwnerKey, Spaces, TrustRoot};
use reqwest::StatusCode;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::sync::Semaphore;

use crate::test_node;

const T0: u64 = 1_800_000_000;
const GUARD: Duration = Duration::from_secs(40);
const ROWS: NonZeroU16 = NonZeroU16::new(40).unwrap();
const COLS: NonZeroU16 = NonZeroU16::new(120).unwrap();

struct Person {
    http: reqwest::Client,
    base: String,
    cookie: String,
    space: String,
}

impl Person {
    async fn send(&mut self, method: &str, path: &str, body: Value) -> (StatusCode, Value) {
        let url = format!("{}/api/v1{path}", self.base);
        let mut req = self.http.request(method.parse().unwrap(), url);
        if !self.cookie.is_empty() {
            req = req.header("cookie", &self.cookie);
        }
        if !body.is_null() {
            req = req.json(&body);
        }
        let resp = req.send().await.unwrap();
        if let Some(c) = resp.headers().get("set-cookie") {
            self.cookie = c.to_str().unwrap().split(';').next().unwrap().into();
        }
        let status = resp.status();
        let text = resp.text().await.unwrap();
        (status, serde_json::from_str(&text).unwrap_or(Value::Null))
    }

    async fn ok(&mut self, method: &str, path: &str, body: Value) -> Value {
        let (s, v) = self.send(method, path, body).await;
        assert!(s.is_success(), "{method} {path}: {s} {v}");
        v
    }

    async fn claim(base: &str, code: &str, name: &str) -> Person {
        let mut p = Person {
            http: reqwest::Client::new(),
            base: base.into(),
            cookie: String::new(),
            space: String::new(),
        };
        let me = p
            .ok("POST", "/claim", json!({"code": code, "name": name}))
            .await;
        p.space = me["space"].as_str().unwrap().into();
        p
    }

    /// The person's sign-in as the CLI keeps it.
    fn login(&self) -> Login {
        Login {
            url: self.base.clone(),
            token: self.cookie.split_once('=').unwrap().1.into(),
            person_id: String::new(),
            person: String::new(),
            owner: false,
            label: "CLI on test-box".into(),
        }
    }

    async fn threads(&mut self) -> Vec<Value> {
        let v = self.ok("GET", "/threads", Value::Null).await;
        v.as_array().unwrap().clone()
    }

    /// The person's only thread, when `good` says yes to it.
    async fn thread(&mut self, what: &str, good: impl Fn(&Value) -> bool) -> Value {
        let begun = Instant::now();
        loop {
            let mut v = Value::Null;
            if let Some(t) = self.threads().await.first() {
                let path = format!("/s/{}/threads/{}", self.space, t["id"].as_str().unwrap());
                v = self.ok("GET", &path, Value::Null).await;
                if good(&v) {
                    return v;
                }
            }
            assert!(begun.elapsed() < GUARD, "{what}: {v:#}");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
}

type Asked = Arc<Mutex<Vec<Value>>>;

/// A model that speaks the OpenAI chat API. The words of the last message
/// say what it does: `RUN <command>`, `SAVE <file>`, `CALL <tool> <input>`,
/// `WAIT` (it answers when `gate` lets it), else it answers. After a restart
/// it runs its last `RUN` again, if there was one. `STUCK` never gets an
/// answer, also not after a restart.
async fn model(gate: Arc<Semaphore>) -> (String, Asked) {
    let asked = Asked::default();
    let seen = asked.clone();
    let answer = move |axum::Json(b): axum::Json<Value>| {
        let (seen, gate) = (seen.clone(), gate.clone());
        async move {
            let all = b["messages"].as_array().unwrap().clone();
            seen.lock().unwrap().push(b);
            let text_of = |m: &Value| match &m["content"] {
                Value::String(s) => s.clone(),
                v => v[0]["text"].as_str().unwrap_or_default().into(),
            };
            let last = all.last().unwrap();
            let mut text: String = text_of(last);
            if text.starts_with(restart::NOTE) {
                let run = all
                    .iter()
                    .map(text_of)
                    .rfind(|t| t.starts_with("RUN ") || t == "STUCK");
                text = run.unwrap_or(text);
            }
            let tool = |name: &str, args: Value| {
                json!({"role": "assistant", "tool_calls": [{"index": 0, "id": "call-1", "type": "function",
                    "function": {"name": name, "arguments": args.to_string()}}]})
            };
            let user = last["role"] == "user";
            if user && text == "STUCK" {
                std::future::pending::<()>().await;
            }
            if user && text == "WAIT" {
                gate.acquire().await.unwrap().forget();
            }
            let (delta, end) = match (user, text.split_once(' ')) {
                (true, Some(("RUN", c))) => (tool("bash", json!({"command": c})), "tool_calls"),
                (true, Some(("CALL", c))) => {
                    let (name, args) = c.split_once(' ').unwrap();
                    let args = serde_json::from_str(args).unwrap();
                    (tool(name, args), "tool_calls")
                }
                (true, Some(("SAVE", p))) => {
                    (tool("ether_file_save", json!({"path": p})), "tool_calls")
                }
                _ => (
                    json!({"role": "assistant", "content": format!("I read: {text}")}),
                    "stop",
                ),
            };
            let chunk = |delta: Value, end: Value| {
                let c = json!({"id": "c", "object": "chat.completion.chunk", "created": 1, "model": "small",
                    "choices": [{"index": 0, "delta": delta, "finish_reason": end}],
                    "usage": {"prompt_tokens": 10, "completion_tokens": 5, "total_tokens": 15}});
                format!("data: {c}\n\n")
            };
            let body =
                chunk(delta, Value::Null) + &chunk(json!({}), json!(end)) + "data: [DONE]\n\n";
            ([(header::CONTENT_TYPE, "text/event-stream")], body).into_response()
        }
    };
    let app = axum::Router::new().route("/v1/chat/completions", axum::routing::post(answer));
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/v1", l.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    (base, asked)
}

struct World {
    tmp: TempDir,
    node: Node,
    /// The owner of the deployment.
    ana: Person,
    ben: Person,
    asked: Asked,
    /// What the model service of the connection "Other" got.
    other: Asked,
    /// Lets one answer to `WAIT` go.
    gate: Arc<Semaphore>,
}

async fn world() -> World {
    let tmp = TempDir::new().unwrap();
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
    // Free slots: a queued run would start.
    cfg.slots = 0;
    cfg.git_hosts = GitHosts {
        github_api: Some(helpers::github().await),
        ..Default::default()
    };
    let node = Node::start(&dir, &cfg, Some(member), ManualWall::new(T0))
        .await
        .expect("node starts");
    let base = format!("http://{}", node.http());
    let (code, _) = node.app().new_claim(true).await.unwrap();
    let mut ana = Person::claim(&base, &code, "Ana").await;
    ana.ok("PATCH", "/deployment", json!({"mode": "team"}))
        .await;
    let inv = ana.ok("POST", "/invites", Value::Null).await;
    let mut ben = Person::claim(&base, inv["code"].as_str().unwrap(), "Ben").await;
    let here = node.app().node_id.clone();
    ben.ok("PUT", &format!("/me/space-nodes/{here}"), Value::Null)
        .await;
    node.sync_people().await.unwrap();
    let gate = Arc::new(Semaphore::new(0));
    let (url, asked) = model(gate.clone()).await;
    let (other_url, other) = model(gate.clone()).await;
    // A personal chat uses a model of the person's own. The API takes a key of
    // a known service only, so the fake's address goes in behind it.
    for (name, url, models) in [
        ("Fake", url, json!(["small", "vendor/big"])),
        ("Other", other_url, json!(["small"])),
    ] {
        let be = json!({"name": name, "kind": "openai", "personal": true, "secret": "k-1",
            "models": models, "default_model": "small"});
        let be = ben.ok("POST", "/backends", be).await;
        let patch = json!({"kind": "openai_compatible", "base_url": url});
        let id = be["id"].as_str().unwrap();
        let spaces = &node.app().spaces;
        spaces
            .patch::<Backend>(DEPLOYMENT, id, patch)
            .await
            .unwrap();
    }
    World {
        tmp,
        node,
        ana,
        ben,
        asked,
        other,
        gate,
    }
}

/// `ether chat` without Pi: this test is the extension.
struct Terminal {
    chat: Arc<Chat>,
    url: String,
    http: reqwest::Client,
}

impl Terminal {
    async fn open(p: &Person, session: &str) -> Terminal {
        let t = Terminal::on(p, "test-box", &Options::default(), None).await;
        t.event(json!({"type": "session", "id": session})).await;
        t
    }

    /// A terminal on `computer`, before its session starts.
    async fn on(p: &Person, computer: &str, o: &Options, chosen: Option<String>) -> Terminal {
        Terminal::at(p, computer, o, chosen, None).await
    }

    /// `files`: the folder of the start. Without one it has no helpers.
    async fn at(
        p: &Person,
        computer: &str,
        o: &Options,
        chosen: Option<String>,
        files: Option<std::path::PathBuf>,
    ) -> Terminal {
        let api = Api::of(&p.login(), computer).unwrap();
        let place = Place {
            computer: computer.into(),
            folder: "/home/ben/tools".into(),
            files,
            ..Place::default()
        };
        let chat = Chat::open(api, place, o, chosen).await.unwrap();
        Terminal {
            url: listen(chat.clone()).await.unwrap(),
            chat,
            http: reqwest::Client::new(),
        }
    }

    /// The next orders from the web app.
    async fn orders(&self) -> Value {
        let r = self.http.get(format!("{}/orders", self.url)).send();
        let r = tokio::time::timeout(GUARD, r).await.expect("an order");
        r.unwrap().json().await.unwrap()
    }

    async fn post(&self, path: &str, body: Value) -> (StatusCode, String) {
        let r = self.http.post(format!("{}/{path}", self.url)).json(&body);
        let r = r.send().await.unwrap();
        (r.status(), r.text().await.unwrap())
    }

    async fn event(&self, e: Value) {
        let (s, t) = self.post("event", e).await;
        assert!(s.is_success(), "{t}");
    }

    async fn says(&self, role: &str, text: &str) {
        self.event(json!({"type": "message", "role": role, "text": text}))
            .await;
    }

    async fn tool(&self, name: &str, args: Value) -> Value {
        let (s, t) = self
            .post(&format!("tool/{name}"), json!({"id": "c1", "args": args}))
            .await;
        assert!(s.is_success(), "{t}");
        serde_json::from_str(&t).unwrap()
    }
}

fn bodies(v: &Value) -> Vec<(&str, &str)> {
    let m = v["messages"].as_array().unwrap().iter();
    m.map(|m| (m["author"].as_str().unwrap(), m["body"].as_str().unwrap()))
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_session_is_history_that_a_later_chat_finds() {
    let mut w = world().await;
    let t = Terminal::open(&w.ben, "s-1").await;
    // An open terminal with no word in it is no thread.
    assert!(w.ben.threads().await.is_empty());

    t.says("user", "Why does the label printer stop?").await;
    let ask = json!({"model": "small", "stream": true,
        "messages": [{"role": "user", "content": "Why does the label printer stop?"}]});
    let (s, answer) = t.post("model/0/chat/completions", ask).await;
    assert_eq!(s, StatusCode::OK, "{answer}");
    assert!(answer.starts_with("data: "), "{answer}");
    assert!(answer.contains("I read: Why does"), "{answer}");
    assert_eq!(w.asked.lock().unwrap().len(), 1);

    t.says("assistant", "The spooler service has the wrong driver.")
        .await;
    t.event(
        json!({"type": "tool", "name": "bash", "args": {"command": "sc query spooler"},
        "failed": false, "output": "STATE: STOPPED\npassword=hunter2hunter2"}),
    )
    .await;
    let (link, left) = t.chat.close(false).await;
    assert_eq!(left, 0);

    let v = w.ben.thread("the thread", |_| true).await;
    let id = v["thread"]["id"].as_str().unwrap().to_string();
    let (thread, page) = link.unwrap();
    assert_eq!(thread, id);
    assert!(page.ends_with(&id));
    assert_eq!(v["thread"]["title"], "Why does the label printer stop?");
    assert_eq!(v["thread"]["project"], Value::Null);
    let l = &v["thread"]["local"];
    assert_eq!(l["computer"], "test-box");
    assert_eq!(l["folder"], "/home/ben/tools");
    assert_eq!(l["open"], false);
    assert_eq!(
        bodies(&v),
        [
            ("person", "Why does the label printer stop?"),
            ("agent", "The spooler service has the wrong driver."),
        ]
    );
    let line = &v["messages"][1]["tools"][0];
    assert_eq!(line["failed"], false);
    assert!(
        line["output"].as_str().unwrap().contains("STOPPED"),
        "{line}"
    );
    // What the calls used is in the books, and no node takes the run.
    assert_eq!(v["run"]["state"], "done");
    assert_eq!(v["run"]["tokens"], 15);

    // The goal: a later session, in another folder, finds what was said.
    let later = Terminal::open(&w.ben, "s-2").await;
    later.says("user", "The printer again").await;
    let found = later
        .tool("ether_recall_search", json!({"q": "spooler"}))
        .await;
    assert_eq!(found["is_error"], false, "{found}");
    assert!(found["text"].as_str().unwrap().contains(&id), "{found}");
    let read = later.tool("ether_thread_read", json!({"thread": id})).await;
    assert!(
        read["text"].as_str().unwrap().contains("wrong driver"),
        "{read}"
    );
    // And so does the search of the web app, for this person only.
    let hits = async |p: &mut Person| {
        let v = p.ok("GET", "/search?q=spooler", Value::Null).await;
        v["hits"].as_array().unwrap().len()
    };
    assert_eq!(hits(&mut w.ben).await, 1);
    assert_eq!(hits(&mut w.ana).await, 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_person_changes_the_model() {
    let mut w = world().await;
    let t = Terminal::open(&w.ben, "s-1").await;
    let models = &t.chat.setup.models;
    let names: Vec<_> = models
        .iter()
        .map(|m| (m.backend_name.as_str(), m.model.as_str()))
        .collect();
    assert_eq!(
        names,
        [
            ("Fake", "small"),
            ("Fake", "vendor/big"),
            ("Other", "small")
        ]
    );
    t.says("user", "Hello").await;
    // The second connection has a model of the same name: the call must go
    // to its service, and later back.
    for (i, big, other) in [(0, 0, 0), (1, 1, 0), (2, 1, 1), (0, 1, 1)] {
        let m = &models[i];
        let ask = json!({"model": m.model, "stream": true,
            "messages": [{"role": "user", "content": "Hello"}]});
        let (s, answer) = t.post(&format!("model/{i}/chat/completions"), ask).await;
        assert_eq!(s, StatusCode::OK, "{answer}");
        assert!(answer.contains("I read: Hello"), "{answer}");
        let asked = w.asked.lock().unwrap().clone();
        assert_eq!(
            asked.iter().filter(|a| a["model"] == "vendor/big").count(),
            big
        );
        assert_eq!(w.other.lock().unwrap().len(), other);
        let v = w.ben.thread("the thread", |_| true).await;
        assert_eq!(v["run"]["backend"], m.backend);
        assert_eq!(v["run"]["model"], m.model);
    }
    // Each call counts once.
    t.says("assistant", "Hello").await;
    w.ben
        .thread("the count", |v| v["run"]["tokens"] == 60)
        .await;
    let (s, _) = t.post("model/9/chat/completions", json!({})).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_tools_are_the_ones_of_the_assistant_in_a_sandbox() {
    use ether_data::tool_types::Who;
    use ether_tools::registry::core;
    let mut w = world().await;
    let t = Terminal::open(&w.ben, "s-1").await;
    let names = |t: &[ether_api::tools::Tool]| t.iter().map(|t| t.name.clone()).collect::<Vec<_>>();
    assert_eq!(names(&t.chat.setup.tools), names(&core(Who::Assistant)));

    t.says("user", "Make a project for the label tool").await;
    // A change of the setup waits for a card, as from a sandbox.
    let args = json!({"name": "Labels", "repos": [{"host": "github", "name": "acme/labels"}]});
    let r = t.tool("ether_project_create", args).await;
    assert_eq!(r["is_error"], false, "{r}");
    assert!(r["text"].as_str().unwrap().contains("waits"), "{r}");
    let projects = w.ben.ok("GET", "/projects", Value::Null).await;
    assert_eq!(projects, json!([]));

    // A file that the agent shows is in the thread.
    let args = json!({"path": "report.md", "data": "IyBIZWxsbw==", "call": "c1"});
    let r = t.tool("ether_file_save", args).await;
    assert_eq!(r["is_error"], false, "{r}");
    let v = w.ben.thread("the thread", |_| true).await;
    let id = v["thread"]["id"].as_str().unwrap();
    let path = format!("/s/{}/threads/{id}/files", w.ben.space);
    let files = w.ben.ok("GET", &path, Value::Null).await;
    assert!(files.to_string().contains("report.md"), "{files}");
}

#[tokio::test(flavor = "multi_thread")]
async fn only_its_person_and_its_terminal_reach_a_session() {
    let mut w = world().await;
    let t = Terminal::open(&w.ben, "s-1").await;
    t.says("user", "Look at my disk").await;
    let v = w
        .ben
        .thread("the first message", |v| !bodies(v).is_empty())
        .await;
    let id = v["thread"]["id"].as_str().unwrap().to_string();
    let conn = v["thread"]["local"]["conn"].as_u64().unwrap();
    let at = format!("/s/{}/local", w.ben.space);
    let news = json!({"conn": conn, "messages": [{"id": "x", "role": "person", "text": "Hi"}]});
    let start = json!({"key": "s-9", "text": "Hi", "computer": "c", "folder": "f"});

    // Not the owner of the deployment.
    for (method, path, body) in [
        ("GET", at.clone(), Value::Null),
        ("POST", at.clone(), start.clone()),
        ("POST", format!("{at}/{id}/events"), news.clone()),
        (
            "POST",
            format!("{at}/{id}/call/{conn}/chat/completions"),
            json!({}),
        ),
        (
            "GET",
            format!("/s/{}/threads/{id}", w.ben.space),
            Value::Null,
        ),
    ] {
        let (s, v) = w.ana.send(method, &path, body).await;
        assert!(s.is_client_error(), "{method} {path}: {s} {v}");
    }

    // Nor its messages, orders and session file.
    for (method, path, body) in [
        ("GET", format!("{at}/{id}"), Value::Null),
        ("GET", format!("{at}/{id}/orders/{conn}"), Value::Null),
        ("POST", format!("{at}/{id}/session/{conn}"), json!({})),
        (
            "POST",
            format!("{at}/{id}/answer"),
            json!({"question": "q", "answer": "Yes"}),
        ),
        (
            "POST",
            format!("/s/{}/threads/{id}/messages", w.ben.space),
            json!({"text": "Go on"}),
        ),
        (
            "POST",
            format!("/s/{}/threads/{id}/stop", w.ben.space),
            Value::Null,
        ),
    ] {
        let (s, v) = w.ana.send(method, &path, body).await;
        assert!(s.is_client_error(), "{method} {path}: {s} {v}");
    }

    // A normal thread is no local session.
    let v = w.ben.ok("POST", "/threads", json!({"text": "Plain"})).await;
    let plain = v["thread"]["id"].as_str().unwrap();
    let path = format!("{at}/{plain}/events");
    let (s, _) = w.ben.send("POST", &path, news.clone()).await;
    assert_eq!(s, StatusCode::NOT_FOUND);

    // The same session in a second terminal ends the first one, and is the
    // same thread.
    let two = Terminal::open(&w.ben, "s-1").await;
    two.says("user", "And now the network").await;
    assert_eq!(two.chat.close(false).await.1, 0);
    let (s, e) = w.ben.send("POST", &format!("{at}/{id}/events"), news).await;
    assert_eq!(s, StatusCode::CONFLICT, "{e}");
    let v = w
        .ben
        .ok(
            "GET",
            &format!("/s/{}/threads/{id}", w.ben.space),
            Value::Null,
        )
        .await;
    assert_eq!(
        bodies(&v),
        [
            ("person", "Look at my disk"),
            ("person", "And now the network")
        ]
    );
}

/// Sends until the terminal of the thread listens.
async fn told(p: &mut Person, path: &str, body: Value) {
    let begun = Instant::now();
    loop {
        let (s, v) = p.send("POST", path, body.clone()).await;
        if s.is_success() {
            return;
        }
        assert_eq!(s, StatusCode::CONFLICT, "{v}");
        assert!(begun.elapsed() < GUARD, "{path}: {v}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// The end of a turn is news for the person (notifications.rs), but not when
/// they stopped it.
#[tokio::test(flavor = "multi_thread")]
async fn a_turn_that_the_person_stopped_has_no_end() {
    let mut w = world().await;
    let t = Terminal::open(&w.ben, "s-1").await;
    t.says("user", "Clean my disk").await;
    let working =
        |on: bool, stopped: bool| json!({"type": "working", "on": on, "stopped": stopped});
    t.event(working(true, false)).await;
    t.event(json!({"type": "working", "on": false})).await;
    let v = w
        .ben
        .thread("the end", |v| v["thread"]["local"]["ended"].is_string())
        .await;
    let first = v["thread"]["local"]["ended"].clone();
    t.event(working(true, false)).await;
    w.ben
        .thread("the next turn", |v| v["thread"]["local"]["working"] == true)
        .await;
    t.event(working(false, true)).await;
    let v = w
        .ben
        .thread("the stop", |v| v["thread"]["local"]["working"] == false)
        .await;
    assert_eq!(v["thread"]["local"]["ended"], first);
    // One more that ends by itself.
    t.event(working(true, false)).await;
    t.event(working(false, false)).await;
    w.ben
        .thread("the second end", |v| v["thread"]["local"]["ended"] != first)
        .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_web_app_writes_answers_and_stops() {
    let mut w = world().await;
    let t = Terminal::open(&w.ben, "s-1").await;
    t.says("user", "Clean my disk").await;
    let v = w.ben.thread("the thread", |_| true).await;
    let id = v["thread"]["id"].as_str().unwrap().to_string();
    let thread = format!("/s/{}/threads/{id}", w.ben.space);
    let local = format!("/s/{}/local/{id}", w.ben.space);

    let say = json!({"text": "Only the logs", "client_id": "c-1"});
    told(&mut w.ben, &format!("{thread}/messages"), say.clone()).await;
    assert_eq!(
        t.orders().await,
        json!([{"type": "say", "text": "Only the logs"}])
    );
    // The same message again (a lost answer) is no second order.
    w.ben
        .ok("POST", &format!("{thread}/messages"), say.clone())
        .await;

    let q = json!({"id": "q-1", "text": "Run `rm a.log`?", "options": ["Yes", "No"]});
    t.event(json!({"type": "question", "question": q})).await;
    w.ben
        .thread("the question", |v| {
            v["thread"]["local"]["question"]["id"] == "q-1"
        })
        .await;
    let answer = format!("{local}/answer");
    for wrong in [
        json!({"question": "q-0", "answer": "Yes"}),
        json!({"question": "q-1", "answer": "Perhaps"}),
    ] {
        let (s, v) = w.ben.send("POST", &answer, wrong).await;
        assert!(s.is_client_error(), "{v}");
    }
    let yes = json!({"question": "q-1", "answer": "Yes"});
    w.ben.ok("POST", &answer, yes.clone()).await;
    assert_eq!(
        t.orders().await,
        json!([{"type": "answer", "question": "q-1", "answer": "Yes"}])
    );
    t.event(json!({"type": "question", "question": null})).await;
    let v = w
        .ben
        .thread("no question", |v| {
            v["thread"]["local"].get("question").is_none()
        })
        .await;
    let (s, _) = w.ben.send("POST", &answer, yes).await;
    assert_eq!(s, StatusCode::CONFLICT);
    assert_eq!(
        bodies(&v),
        [("person", "Clean my disk"), ("person", "Only the logs")]
    );

    w.ben
        .ok("POST", &format!("{thread}/stop"), Value::Null)
        .await;
    assert_eq!(t.orders().await, json!([{"type": "stop"}]));

    // A closed session takes nothing, and nothing waits for it.
    assert_eq!(t.chat.close(false).await.1, 0);
    for path in ["messages", "stop"] {
        let (s, e) = w
            .ben
            .send(
                "POST",
                &format!("{thread}/{path}"),
                json!({"text": "Go on"}),
            )
            .await;
        assert_eq!(s, StatusCode::CONFLICT, "{e}");
        assert!(e.to_string().contains("ether chat"), "{e}");
    }
    let v = w.ben.ok("GET", &thread, Value::Null).await;
    assert_eq!(v["messages"].as_array().unwrap().len(), 2);

    // `--no-web-control`.
    let o = Options {
        no_web_control: true,
        ..Options::default()
    };
    let t = Terminal::on(&w.ben, "test-box", &o, None).await;
    t.event(json!({"type": "session", "id": "s-1"})).await;
    t.says("user", "Only here").await;
    w.ben
        .thread("the open session", |v| v["thread"]["local"]["open"] == true)
        .await;
    let (s, e) = w.ben.send("POST", &format!("{thread}/messages"), say).await;
    assert_eq!(s, StatusCode::OK, "the first message again: {e}");
    let (s, e) = w
        .ben
        .send("POST", &format!("{thread}/messages"), json!({"text": "Hi"}))
        .await;
    assert_eq!(s, StatusCode::CONFLICT, "{e}");
}

/// One computer with a folder for sessions, and Pi's file of a session.
struct Computer {
    name: &'static str,
    dir: TempDir,
}

impl Computer {
    fn new(name: &'static str) -> Computer {
        let dir = TempDir::new().unwrap();
        std::fs::create_dir(dir.path().join("sessions")).unwrap();
        std::fs::create_dir(dir.path().join("work")).unwrap();
        Computer { name, dir }
    }

    fn sessions(&self) -> std::path::PathBuf {
        self.dir.path().join("sessions")
    }

    fn work(&self) -> std::path::PathBuf {
        self.dir.path().join("work")
    }

    /// Pi writes `ids` at the end of the session file.
    fn write(&self, file: &std::path::Path, ids: &[&str]) {
        let mut s = std::fs::read_to_string(file).unwrap_or_else(|_| {
            format!(
                "{}\n",
                json!({"type": "session", "id": "s-1", "cwd": self.work()})
            )
        });
        for i in ids {
            s += &format!("{}\n", json!({"type": "message", "id": i}));
        }
        std::fs::write(file, s).unwrap();
    }

    async fn resume(
        &self,
        p: &Person,
        thread: &str,
        answer: Option<&str>,
    ) -> Result<chat_session::Resumed, String> {
        let api = Api::of(&p.login(), self.name).unwrap();
        let ask = |_: &str| answer.map(String::from);
        let (dir, cwd) = (self.sessions(), self.work());
        chat_session::resume(&api, &dir, self.name, &cwd, thread, false, &ask).await
    }

    /// A turn in a terminal here, which adds `ids`, and its end.
    async fn turn(&self, p: &Person, file: &std::path::Path, ids: &[&str], chosen: bool) {
        let chosen = chosen.then(|| "s-1".to_string());
        let t = Terminal::on(p, self.name, &Options::default(), chosen).await;
        t.event(json!({"type": "session", "id": "s-1", "file": file}))
            .await;
        t.says("user", ids[0]).await;
        self.write(file, ids);
        assert_eq!(t.chat.close(false).await.1, 0);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_session_goes_on_on_another_computer() {
    let mut w = world().await;
    let (one, two) = (Computer::new("one"), Computer::new("two"));
    let f1 = one.sessions().join("2026_s-1.jsonl");
    one.turn(&w.ben, &f1, &["a"], false).await;
    let v = w.ben.thread("the thread", |_| true).await;
    let id = v["thread"]["id"].as_str().unwrap().to_string();

    // The same computer: its own file, its folder, and nothing to say.
    let r = one.resume(&w.ben, &id, None).await.unwrap();
    assert_eq!((r.file, r.folder, r.note), (f1.clone(), one.work(), None));

    // Another one gets the file from Ether, in its folder, with a caution.
    let r = two.resume(&w.ben, &id, None).await.unwrap();
    assert_eq!((r.key.as_str(), &r.folder), ("s-1", &two.work()));
    let note = r.note.unwrap();
    assert!(note.contains("was on one"), "{note}");
    let f2 = r.file;
    let text = std::fs::read_to_string(&f2).unwrap();
    assert_eq!(chat_session::entries(&text).len(), 1);
    let head: Value = serde_json::from_str(text.lines().next().unwrap()).unwrap();
    assert_eq!(head["cwd"], json!(two.work()));
    two.turn(&w.ben, &f2, &["b"], true).await;

    // The first one, by Pi's own list: it lacks `b`, so Ether keeps its file.
    let files = async |p: &mut Person| {
        let path = format!("/s/{}/local/{id}", p.space);
        let v = p.ok("GET", &path, Value::Null).await;
        chat_session::entries(v["session"].as_str().unwrap())
            .into_iter()
            .collect::<String>()
    };
    one.turn(&w.ben, &f1, &["c"], false).await;
    assert_eq!(files(&mut w.ben).await, "ab");

    // Now both have something of their own: the person chooses.
    let e = one.resume(&w.ben, &id, None).await.unwrap_err();
    assert!(e.contains("1 or 2"), "{e}");
    let r = one.resume(&w.ben, &id, Some("1\n")).await.unwrap();
    let text = std::fs::read_to_string(&r.file).unwrap();
    assert!(chat_session::entries(&text).contains("c"));
    let r = one.resume(&w.ben, &id, Some("2")).await.unwrap();
    assert_eq!(r.file, f1);
    let text = std::fs::read_to_string(&f1).unwrap();
    assert!(chat_session::entries(&text).contains("b"));
    // The other file stays, under a name that Pi does not list.
    let old = std::fs::read_dir(one.sessions()).unwrap();
    let old = old.filter(|f| f.as_ref().unwrap().path().extension().unwrap() == "old");
    assert_eq!(old.count(), 1);

    // An open session goes on elsewhere only when the person says so.
    let t = Terminal::on(&w.ben, "one", &Options::default(), Some("s-1".into())).await;
    t.event(json!({"type": "session", "id": "s-1", "file": f1}))
        .await;
    t.says("user", "still here").await;
    w.ben
        .thread("the open session", |v| v["thread"]["local"]["open"] == true)
        .await;
    let e = two.resume(&w.ben, &id, Some("")).await.unwrap_err();
    assert!(e.contains("stays on one"), "{e}");
    two.resume(&w.ben, &id, Some("y")).await.unwrap();
    // Not somebody else's.
    let e = two.resume(&w.ana, &id, Some("y")).await.unwrap_err();
    assert!(e.contains("no session"), "{e}");
}

type Keys = Box<dyn Write + Send>;

/// A computer with the real `ether`, signed in. `home` is the user's folder
/// there, and `work` the start folder.
struct Machine {
    name: &'static str,
    /// The program.
    ether: std::path::PathBuf,
    home: std::path::PathBuf,
    work: std::path::PathBuf,
}

impl Machine {
    fn new(p: &Person, name: &'static str, dir: &std::path::Path) -> Machine {
        let m = Machine {
            name,
            ether: env!("CARGO_BIN_EXE_ether-e2e").into(),
            home: dir.join("home"),
            work: dir.join("work folder"),
        };
        for d in [&m.work, &m.startup()] {
            std::fs::create_dir_all(d).unwrap();
        }
        std::fs::create_dir_all(m.home.join("Library/Application Support")).unwrap();
        let mut file = ClientFile::default();
        file.put(p.login());
        file.save(&m.home.join("config/ether/client.json")).unwrap();
        m
    }

    fn env(&self) -> Vec<(&'static str, std::ffi::OsString)> {
        let (config, data) = (self.home.join("config"), self.home.join("data"));
        vec![
            ("HOME", self.home.clone().into()),
            ("COMPUTERNAME", self.name.into()),
            ("HOSTNAME", self.name.into()),
            ("APPDATA", config.clone().into()),
            ("XDG_CONFIG_HOME", config.into()),
            ("LOCALAPPDATA", data.clone().into()),
            ("XDG_DATA_HOME", data.into()),
            // Never the sign-in of the computer that runs the tests.
            ("ETHER_CHAT_STARTUP", self.startup().into()),
            ("PI_OFFLINE", "1".into()),
            ("TERM", "xterm-256color".into()),
        ]
    }

    /// `ether chat <args>` in a terminal.
    fn chat(&self, args: &[&str]) -> Tui {
        let pty = portable_pty::native_pty_system()
            .openpty(size(COLS))
            .unwrap();
        let mut cmd = portable_pty::CommandBuilder::new(&self.ether);
        cmd.arg("chat");
        cmd.args(args);
        cmd.cwd(&self.work);
        for (k, v) in self.env() {
            cmd.env(k, v);
        }
        cmd.env_remove("ETHER_URL");
        let child = pty.slave.spawn_command(cmd).unwrap();
        drop(pty.slave);
        Tui::new(child, pty.master)
    }

    fn program(&self) -> std::process::Command {
        let mut cmd = std::process::Command::new(&self.ether);
        cmd.current_dir(&self.work)
            .envs(self.env())
            .env_remove("ETHER_URL")
            .stdin(std::process::Stdio::null());
        cmd
    }

    /// The output of `ether chat <args>` without a terminal.
    fn run(&self, args: &[&str]) -> String {
        let out = self.program().arg("chat").args(args).output().unwrap();
        assert!(out.status.success(), "{args:?}: {out:?}");
        String::from_utf8(out.stdout).unwrap()
    }

    /// The one line of `ether chat list`, when it has all of `words`.
    async fn listed(&self, words: &[&str]) -> String {
        let begun = Instant::now();
        loop {
            let list = tokio::task::block_in_place(|| self.run(&["list"]));
            let lines: Vec<_> = list.lines().skip(1).collect();
            if let [line] = lines[..]
                && words.iter().all(|w| line.contains(w))
            {
                return line.into();
            }
            assert!(begun.elapsed() < GUARD, "no {words:?} in:\n{list}");
        }
    }

    fn records(&self) -> usize {
        std::fs::read_dir(self.chat_folder().join("running"))
            .unwrap()
            .count()
    }

    /// The folder that stands for the sign-in of the computer.
    fn startup(&self) -> std::path::PathBuf {
        self.home.join("startup")
    }

    fn chat_folder(&self) -> std::path::PathBuf {
        let data = match cfg!(target_vendor = "apple") {
            true => self.home.join("Library/Application Support"),
            false => self.home.join("data"),
        };
        data.join("ether").join("chat")
    }
}

/// A test that fails leaves no background process behind.
impl Drop for Machine {
    fn drop(&mut self) {
        // First: it would start the others again.
        if let Some(pid) = self.pid_in("starter.json") {
            end_hard(pid);
        }
        for dir in ["running", "kept"] {
            for f in self.records_in(dir) {
                if let Some(id) = f["id"].as_str() {
                    let _ = self.program().args(["chat", "kill", id]).output();
                }
            }
        }
    }
}

/// Ends a process of a test at once, as a crash does.
fn end_hard(pid: u64) -> bool {
    let pid = pid.to_string();
    let mut kill = match std::env::consts::OS {
        "windows" => std::process::Command::new("taskkill"),
        _ => std::process::Command::new("kill"),
    };
    kill.args(match std::env::consts::OS {
        "windows" => ["/F", "/PID", &pid],
        _ => ["-s", "KILL", &pid],
    });
    kill.output().unwrap().status.success()
}

fn size(cols: NonZeroU16) -> portable_pty::PtySize {
    portable_pty::PtySize {
        rows: ROWS.get(),
        cols: cols.get(),
        ..Default::default()
    }
}

/// The real `ether chat` in a terminal of a computer.
struct Tui {
    child: Box<dyn portable_pty::Child + Send + Sync>,
    keys: Keys,
    screen: Arc<Mutex<vt100::Parser>>,
    asks: std::sync::mpsc::Receiver<()>,
    master: Box<dyn portable_pty::MasterPty + Send>,
}

impl Tui {
    fn new(
        child: Box<dyn portable_pty::Child + Send + Sync>,
        master: Box<dyn portable_pty::MasterPty + Send>,
    ) -> Tui {
        let keys = master.take_writer().unwrap();
        let mut out = master.try_clone_reader().unwrap();
        // A terminal that says where its cursor is: Windows asks for it first.
        let screen = Arc::new(Mutex::new(vt100::Parser::new(ROWS, COLS, 0)));
        let shown = screen.clone();
        let (ask, asks) = std::sync::mpsc::channel::<()>();
        std::thread::spawn(move || {
            let mut b = [0u8; 8192];
            while let Ok(n @ 1..) = out.read(&mut b) {
                shown.lock().unwrap().process(&b[..n]);
                if b[..n].windows(4).any(|w| w == b"\x1b[6n") {
                    let _ = ask.send(());
                }
            }
        });
        Tui {
            child,
            keys,
            screen,
            asks,
            master,
        }
    }

    async fn see(&mut self, what: &str) {
        self.shows(what, |s| s.contains(what)).await;
    }

    async fn shows(&mut self, what: &str, good: impl Fn(&str) -> bool) {
        let begun = Instant::now();
        loop {
            if self.asks.try_recv().is_ok() {
                self.keys.write_all(b"\x1b[1;1R").unwrap();
            }
            let now = self.screen.lock().unwrap().screen().contents();
            // Some systems keep the spaces that Pi writes to the end of a line.
            let now: String = now
                .lines()
                .map(|l| l.trim_end().to_string() + "\n")
                .collect();
            if good(&now) {
                return;
            }
            assert!(begun.elapsed() < GUARD, "no {what:?} on:\n{now}");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// Pi's screen is as wide as the terminal: the lines of its editor are.
    async fn is_wide(&mut self, cols: NonZeroU16) {
        let line = "─".repeat(cols.get().into());
        self.shows("a line of the full width", |s| s.lines().any(|l| l == line))
            .await;
    }

    fn resize(&mut self, cols: NonZeroU16) {
        self.master.resize(size(cols)).unwrap();
        let mut s = self.screen.lock().unwrap();
        s.screen_mut().set_size(ROWS, cols);
    }

    /// The terminal closes, as when the person closes its window.
    async fn close(self) {
        let mut child = self.child;
        let master = self.master;
        tokio::task::spawn_blocking(move || {
            // Windows ends the programs of a terminal that closes. Elsewhere
            // they get SIGHUP; the reader keeps this terminal open, so this
            // sends it.
            drop(master);
            if std::env::consts::OS != "windows" {
                child.kill().unwrap();
            }
            child.wait().unwrap();
        })
        .await
        .unwrap();
    }

    /// `ether chat` ends by itself after it wrote `what`, and leaves the
    /// terminal as it was.
    async fn ends(self, what: &str) {
        assert!(self.end(what).await, "no error");
    }

    /// The same. True: it ended with no error.
    async fn end(mut self, what: &str) -> bool {
        self.see(what).await;
        let mut child = self.child;
        let status = tokio::task::spawn_blocking(move || child.wait().unwrap())
            .await
            .unwrap();
        let s = self.screen.lock().unwrap();
        let s = s.screen();
        assert!(!s.alternate_screen() && !s.hide_cursor() && !s.bracketed_paste());
        assert_eq!(s.mouse_protocol_mode(), vt100::MouseProtocolMode::None);
        status.success()
    }

    fn press(&mut self, keys: &str) {
        self.keys.write_all(keys.as_bytes()).unwrap();
    }

    async fn write(&mut self, text: &str) {
        self.press(text);
        self.see(text).await;
        self.press("\r");
    }

    /// Ctrl+D on an empty line ends Pi, and Pi ends `ether chat`.
    async fn leave(mut self) {
        self.press("\x04");
        self.ends("ether chat --resume th_").await;
    }
}

fn with_pi() -> bool {
    let on = std::env::var_os("ETHER_TEST_PI").is_some_and(|v| !v.is_empty() && v != "0");
    let on = on && std::env::var_os("ETHER_CHAT_MODULES").is_some();
    if !on {
        eprintln!("skipped: set ETHER_TEST_PI=1 and ETHER_CHAT_MODULES to run Pi in a terminal");
    }
    on
}

/// The real `ether chat` with the real Pi in a terminal.
#[tokio::test(flavor = "multi_thread")]
async fn the_terminal_works_with_pi() {
    if !with_pi() {
        return;
    }
    let mut w = world().await;
    w.ben.ok("PATCH", "/me", json!({"helpers": true})).await;
    // Not a Git repository.
    let one = Machine::new(&w.ben, "one", &w.tmp.path().join("one"));
    let work = &one.work;
    let mut tui = one.chat(&[]);

    tui.see("the thread starts with your first message").await;
    tui.write("RUN echo hi > made.txt").await;
    tui.see("The agent wants to run a command").await;
    assert!(!work.join("made.txt").exists(), "it asks first");
    tui.press("\r");
    let v = w
        .ben
        .thread("the answer after the command", |v| {
            bodies(v)
                .last()
                .is_some_and(|m| m.0 == "agent" && m.1.starts_with("I read"))
                && v["thread"]["local"]["working"] == false
        })
        .await;
    assert!(work.join("made.txt").exists());
    assert_eq!(bodies(&v)[0], ("person", "RUN echo hi > made.txt"));
    assert_eq!(v["messages"][1]["tools"][0]["failed"], false, "{v:#}");
    assert_eq!(v["thread"]["local"]["open"], true);

    // The code of the sandbox runner takes the file from this folder.
    tui.write("SAVE made.txt").await;
    let id = v["thread"]["id"].as_str().unwrap().to_string();
    w.ben
        .thread("the saved file", |v| {
            bodies(v)
                .last()
                .unwrap()
                .1
                .contains("Saved made.txt as version 1")
        })
        .await;
    let path = format!("/s/{}/threads/{id}/files", w.ben.space);
    let files = w.ben.ok("GET", &path, Value::Null).await;
    assert!(files.to_string().contains("made.txt"), "{files}");
    {
        // The model gets the Ether tools and the rules.
        let asked = w.asked.lock().unwrap();
        let first = asked[0].to_string();
        assert!(first.contains("ether_recall_search"));
        assert!(first.contains("There is no sandbox"));
    }

    // The same from the web app: a message, and the answer to a question.
    let thread = format!("/s/{}/threads/{id}", w.ben.space);
    let run = json!({"text": "RUN echo web > web.txt"});
    told(&mut w.ben, &format!("{thread}/messages"), run).await;
    tui.see("RUN echo web > web.txt").await;
    let v = w
        .ben
        .thread("the question", |v| {
            v["thread"]["local"]["question"]["id"].is_string()
        })
        .await;
    let q = &v["thread"]["local"]["question"];
    assert!(q["text"].as_str().unwrap().contains("echo web > web.txt"));
    assert!(!work.join("web.txt").exists(), "it asks first");
    let yes = json!({"question": q["id"], "answer": "Yes"});
    let path = format!("/s/{}/local/{id}/answer", w.ben.space);
    w.ben.ok("POST", &path, yes).await;
    let v = w
        .ben
        .thread("the answer after the command from the web", |v| {
            let done = v["thread"]["local"]["working"] == false;
            let all = v["messages"].as_array().unwrap();
            done && work.join("web.txt").exists()
                && all.last().unwrap()["author"] == "agent"
                && all.last().unwrap()["body"]
                    .as_str()
                    .unwrap()
                    .starts_with("I read")
        })
        .await;
    let sent = bodies(&v);
    let sent = sent.iter().filter(|m| m.1.contains("echo web"));
    assert_eq!(sent.count(), 1, "Pi's report of it is no second message");
    // The end of the turn is news for the person's phone; that of a turn that
    // they stop is not.
    let ended = v["thread"]["local"]["ended"].clone();
    assert!(ended.is_string(), "{v:#}");
    // A stop while it asks: no command, and the terminal is free again.
    let run = json!({"text": "RUN echo no > no.txt"});
    w.ben.ok("POST", &format!("{thread}/messages"), run).await;
    w.ben
        .thread("the second question", |v| {
            v["thread"]["local"]["question"]["id"].is_string()
        })
        .await;
    w.ben
        .ok("POST", &format!("{thread}/stop"), Value::Null)
        .await;
    let v = w
        .ben
        .thread("the stop", |v| {
            let l = &v["thread"]["local"];
            l["working"] == false && l.get("question").is_none()
        })
        .await;
    assert_eq!(v["thread"]["local"]["ended"], ended);
    assert!(!work.join("no.txt").exists());

    tui.leave().await;
    let v = w
        .ben
        .thread("the end", |v| v["thread"]["local"]["open"] == false)
        .await;
    assert_eq!(v["thread"]["id"], id.as_str());
    // Ether has the session for another computer.
    let path = format!("/s/{}/local/{id}", w.ben.space);
    let saved = w.ben.ok("GET", &path, Value::Null).await;
    let session = saved["session"].as_str().unwrap();
    assert!(session.contains("echo web > web.txt"), "{session}");

    // Another computer: Pi shows the conversation, and it goes on.
    let two = Machine::new(&w.ben, "two", &w.tmp.path().join("two"));
    let mut tui = two.chat(&["--resume", &id]);
    tui.see("echo web > web.txt").await;
    // With another model, of the second connection.
    tui.press("/model");
    tui.see("/model").await;
    tui.press("\r");
    tui.see("vendor/big").await;
    tui.see("[ether: Other]").await;
    tui.press("other");
    tui.see("→   small [ether: Other]").await;
    tui.press("\r");
    tui.see("(ether: Other) small").await;
    tui.write("And now here").await;
    let v = w
        .ben
        .thread("the answer on the other computer", |v| {
            bodies(v).last().unwrap().1 == "I read: And now here"
        })
        .await;
    assert_eq!(v["thread"]["local"]["computer"], "two");
    {
        // The model gets what was said before, and the caution.
        let asked = w.other.lock().unwrap();
        let last = asked.last().unwrap().to_string();
        assert!(last.contains("RUN echo hi > made.txt"));
        assert!(last.contains("This session was on one"));
    }

    // `/auto` from the web app is a message to the agent, never the command.
    let work = &two.work;
    let last = |v: &Value, text: &str| {
        bodies(v).last().unwrap().1 == text && v["thread"]["local"]["working"] == false
    };
    let auto = json!({"text": "/auto on"});
    w.ben.ok("POST", &format!("{thread}/messages"), auto).await;
    w.ben
        .thread("the answer to the message", |v| last(v, "I read: /auto on"))
        .await;
    tui.write("RUN echo a > a.txt").await;
    tui.see("The agent wants to run a command").await;
    assert!(!work.join("a.txt").exists(), "it still asks");
    tui.press("\r");
    w.ben
        .thread("the first command", |v| last(v, "I read: (no output)"))
        .await;
    // In the terminal it stops the questions.
    tui.write("/auto on").await;
    tui.see("Auto: no questions").await;
    tui.write("RUN echo b > b.txt").await;
    let begun = Instant::now();
    while !work.join("b.txt").exists() {
        assert!(begun.elapsed() < GUARD, "it runs without a question");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    w.ben
        .thread("the command without a question", |v| {
            bodies(v).iter().any(|m| m.1.contains("echo b > b.txt"))
                && last(v, "I read: (no output)")
        })
        .await;

    // A subagent starts with no question. No node takes it here, so the wait
    // for it ends with the message of the person, which the agent reads.
    let start = r#"CALL ether_subagent_start {"title":"One","task":"Look"}"#;
    let text = json!({"text": start});
    w.ben.ok("POST", &format!("{thread}/messages"), text).await;
    let v = w
        .ben
        .thread("the subagent", |v| {
            let said = bodies(v).last().unwrap().1;
            said.starts_with("I read: The subagent") && v["thread"]["local"]["working"] == false
        })
        .await;
    assert_eq!(v["helpers"][0]["state"], "queued", "{v:#}");
    tui.write("CALL ether_subagent_wait {}").await;
    // The tool is on the screen while it runs. Text that names it can end a
    // line with its name, so look for a line with the name only.
    tui.shows("the wait", |s| {
        s.lines().any(|l| l.trim() == "ether_subagent_wait")
    })
    .await;
    tui.write("Never mind").await;
    w.ben
        .thread("the end of the wait", |v| last(v, "I read: Never mind"))
        .await;
    let helper = v["helpers"][0]["id"].as_str().unwrap();
    let helper = format!("/s/{}/threads/{helper}", w.ben.space);
    let h = w.ben.ok("GET", &helper, Value::Null).await;
    assert_eq!(h["run"]["state"], "queued", "{h:#}");
    tui.leave().await;
    let h = w.ben.ok("GET", &helper, Value::Null).await;
    assert_eq!(h["run"]["state"], "stopped", "{h:#}");
    assert_eq!(w.ben.threads().await.len(), 1);
    drop(w.node);
}

/// The window comes and goes, and the session goes on.
#[tokio::test(flavor = "multi_thread")]
async fn a_session_goes_on_without_its_terminal() {
    if !with_pi() {
        return;
    }
    let mut w = world().await;
    let m = Machine::new(&w.ben, "one", &w.tmp.path().join("one"));
    assert!(m.run(&["list"]).starts_with("No session"));

    // The terminal closes in the middle of a turn.
    let mut tui = m.chat(&[]);
    tui.see("the thread starts with your first message").await;
    m.listed(&["idle", "open", "(no message yet)"]).await;
    tui.write("WAIT").await;
    m.listed(&["working", "open", "WAIT"]).await;
    let begun = Instant::now();
    while w.asked.lock().unwrap().is_empty() {
        assert!(begun.elapsed() < GUARD, "no model call");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    tui.close().await;
    m.listed(&["working", "none", "WAIT"]).await;
    w.gate.add_permits(1);
    let v = w
        .ben
        .thread("the answer with no window", |v| {
            bodies(v).last().is_some_and(|b| b.1 == "I read: WAIT")
                && v["thread"]["local"]["working"] == false
        })
        .await;
    assert_eq!(v["thread"]["local"]["open"], true);
    let id = v["thread"]["id"].as_str().unwrap().to_string();
    let line = m.listed(&["idle", "none"]).await;
    let run = line.split_whitespace().next().unwrap().to_string();

    // A new terminal has the whole screen, and each key counts once.
    let mut tui = m.chat(&["attach"]);
    tui.see("I read: WAIT").await;
    tui.is_wide(COLS).await;
    let small = NonZeroU16::new(90).unwrap();
    tui.resize(small);
    tui.is_wide(small).await;
    tui.write("RUN echo once > once.txt").await;
    tui.see("The agent wants to run a command").await;
    tui.close().await;

    // The question is still there, and the answer goes to the agent.
    m.listed(&["asks you", "none"]).await;
    let mut tui = m.chat(&["attach", &run]);
    tui.see("The agent wants to run a command").await;
    assert!(!m.work.join("once.txt").exists());
    tui.press("\r");
    let v = w
        .ben
        .thread("the answer after the command", |v| {
            m.work.join("once.txt").exists()
                && v["thread"]["local"]["working"] == false
                && bodies(v).len() == 5
        })
        .await;
    assert_eq!(bodies(&v)[2], ("person", "RUN echo once > once.txt"));

    // What the person typed and did not send.
    tui.press("a draft");
    tui.see("a draft").await;
    tui.close().await;
    m.listed(&["idle", "none"]).await;
    // Its thread also names it, and then it is no second start of it.
    let mut tui = m.chat(&["--resume", &id]);
    tui.see("a draft").await;
    tui.press(" goes on");
    // A key in the form that Pi or the pseudo-terminal asked for: a new line,
    // which sends nothing. On Windows that is Ctrl+J, elsewhere Shift+Enter.
    tui.press(match std::env::consts::OS {
        "windows" => "\x1b[74;36;10;1;8;1_\x1b[74;36;10;0;8;1_",
        _ => "\x1b[13;2u",
    });
    tui.press("and on");
    tui.see("a draft goes on\nand on").await;
    tui.press("\r");
    let v = w
        .ben
        .thread("the draft", |v| {
            bodies(v).last().unwrap().1 == "I read: a draft goes on\nand on"
                && v["thread"]["local"]["working"] == false
        })
        .await;
    assert_eq!(bodies(&v)[5], ("person", "a draft goes on\nand on"));

    // One window at a time.
    let mut second = m.chat(&["attach", &run]);
    second.see("a draft goes on").await;
    tui.ends("Another window has this session now").await;
    second.press("/detach");
    second.see("/detach").await;
    second.press("\r");
    let back = format!("ether chat attach {run}");
    second.ends(&back).await;
    m.listed(&["idle", "none"]).await;

    // The end, also in the middle of a turn: its messages reach the thread.
    let mut tui = m.chat(&["attach"]);
    tui.see("a draft goes on").await;
    tui.write("WAIT").await;
    m.listed(&["working"]).await;
    let out = tokio::task::block_in_place(|| m.run(&["kill", &run]));
    assert!(out.contains(&format!("ether chat --resume {id}")), "{out}");
    tui.ends("ether chat --resume th_").await;
    let v = w
        .ben
        .thread("the end", |v| v["thread"]["local"]["open"] == false)
        .await;
    assert!(bodies(&v).iter().filter(|b| b.1 == "WAIT").count() == 2);
    assert!(m.run(&["list"]).starts_with("No session"));
    assert_eq!(m.records(), 0);
    let starts = std::fs::read_dir(m.chat_folder()).unwrap();
    let starts = starts.filter(|f| {
        let name = f.as_ref().unwrap().file_name();
        name.to_string_lossy().starts_with("start-")
    });
    assert_eq!(starts.count(), 0, "the files of the start are gone");
}

/// Without its background process a window ends, says so, and gives the
/// terminal back.
#[tokio::test(flavor = "multi_thread")]
async fn a_window_ends_with_its_background_process() {
    if !with_pi() {
        return;
    }
    let w = world().await;
    let m = Machine::new(&w.ben, "one", &w.tmp.path().join("one"));
    let mut tui = m.chat(&[]);
    tui.see("the thread starts with your first message").await;
    let running = m.chat_folder().join("running");
    let record = std::fs::read_dir(running)
        .unwrap()
        .map(|f| f.unwrap().path())
        .find(|p| p.extension().is_some_and(|e| e == "json"))
        .unwrap();
    let record: Value = serde_json::from_slice(&std::fs::read(record).unwrap()).unwrap();
    assert!(end_hard(record["pid"].as_u64().unwrap()));
    let what = "the background process of this session is gone";
    assert!(!tui.end(what).await, "it is an error");
    let list = tokio::task::block_in_place(|| m.run(&["list"]));
    assert!(list.starts_with("No session"), "{list}");
    // Pi ends itself a moment later.
    let begun = Instant::now();
    while m.records() > 0 {
        assert!(begun.elapsed() < GUARD, "Pi did not end");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}
