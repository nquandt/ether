//! Local sessions (`ether chat`) on a running node:
//!
//! - what is said in the terminal is a thread in the person's own space, and
//!   a later search finds it;
//! - model calls and Ether tools go through the API with the person's
//!   sign-in, and the tools are the ones of the Assistant in a sandbox;
//! - only the person who started a session reaches it;
//! - nothing but its terminal can go on with it: no message from the web,
//!   and no node takes its run.
//!
//! The first tests talk to `ether chat` as its Pi extension does, so they
//! need no Node. The last one runs the real program with the real Pi in a
//! terminal, only with `ETHER_TEST_PI=1` (and with `ETHER_CHAT_MODULES`, a
//! `node_modules` folder with Pi). The model is a fake in this process.
//!
//! A wait looks at what the node has, with an upper bound as a guard only.

use std::io::{Read, Write};
use std::num::NonZeroU16;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::http::header;
use axum::response::IntoResponse;
use ether::chat::{Chat, Options, Place, listen};
use ether::client::{Api, ClientFile, Login};
use ether::model::DEPLOYMENT;
use ether::types::Backend;
use ether::{NetworkKind, Node, NodeConfig};
use ether_mesh::node_id;
use ether_trust::{CertBody, ManualWall, Membership, OwnerKey, Spaces, TrustRoot};
use reqwest::StatusCode;
use serde_json::{Value, json};
use tempfile::TempDir;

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
/// say what it does: `RUN <command>`, `SAVE <file>`, else it answers.
async fn model() -> (String, Asked) {
    let asked = Asked::default();
    let seen = asked.clone();
    let answer = move |axum::Json(b): axum::Json<Value>| {
        let seen = seen.clone();
        async move {
            let last = b["messages"].as_array().unwrap().last().unwrap().clone();
            seen.lock().unwrap().push(b);
            let text = match &last["content"] {
                Value::String(s) => s.clone(),
                v => v[0]["text"].as_str().unwrap_or_default().into(),
            };
            let tool = |name: &str, args: Value| {
                json!({"role": "assistant", "tool_calls": [{"index": 0, "id": "call-1", "type": "function",
                    "function": {"name": name, "arguments": args.to_string()}}]})
            };
            let user = last["role"] == "user";
            let (delta, end) = match (user, text.split_once(' ')) {
                (true, Some(("RUN", c))) => (tool("bash", json!({"command": c})), "tool_calls"),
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
    let mut cfg = NodeConfig::new(
        tmp.path().join("referee"),
        vec!["default".into()],
        NetworkKind::Direct,
    );
    cfg.http = "127.0.0.1:0".into();
    // Free slots: a queued run would start.
    cfg.slots = 0;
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
    let (url, asked) = model().await;
    // A personal chat uses a model of the person's own. The API takes a key of
    // a known service only, so the fake's address goes in behind it.
    let be = json!({"name": "Fake", "kind": "openai", "personal": true, "secret": "k-1",
        "models": ["small"], "default_model": "small"});
    let be = ben.ok("POST", "/backends", be).await;
    let patch = json!({"kind": "openai_compatible", "base_url": url});
    let id = be["id"].as_str().unwrap();
    let spaces = &node.app().spaces;
    spaces
        .patch::<Backend>(DEPLOYMENT, id, patch)
        .await
        .unwrap();
    World {
        tmp,
        node,
        ana,
        ben,
        asked,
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
        let api = Api::of(&p.login(), "test-box").unwrap();
        let place = Place {
            computer: "test-box".into(),
            folder: "/home/ben/tools".into(),
            ..Place::default()
        };
        let chat = Chat::open(api, place, &Options::default()).await.unwrap();
        let t = Terminal {
            url: listen(chat.clone()).await.unwrap(),
            chat,
            http: reqwest::Client::new(),
        };
        t.event(json!({"type": "session", "id": session})).await;
        t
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
    let (s, answer) = t.post("model/chat/completions", ask).await;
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
    let (link, left) = t.chat.close().await;
    assert_eq!(left, 0);

    let v = w.ben.thread("the thread", |_| true).await;
    let id = v["thread"]["id"].as_str().unwrap().to_string();
    assert!(link.unwrap().ends_with(&id));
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
async fn the_tools_are_the_ones_of_the_assistant_in_a_sandbox() {
    use ether::tools::registry::{Who, core};
    let mut w = world().await;
    let t = Terminal::open(&w.ben, "s-1").await;
    let names =
        |t: &[ether::runner_protocol::Tool]| t.iter().map(|t| t.name.clone()).collect::<Vec<_>>();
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

    // Not a message from the web.
    let path = format!("/s/{}/threads/{id}/messages", w.ben.space);
    let (s, e) = w.ben.send("POST", &path, json!({"text": "Go on"})).await;
    assert_eq!(s, StatusCode::CONFLICT, "{e}");
    assert!(e.to_string().contains("ether chat"), "{e}");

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
    assert_eq!(two.chat.close().await.1, 0);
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

/// The real `ether chat` with the real Pi in a terminal.
#[tokio::test(flavor = "multi_thread")]
async fn the_terminal_works_with_pi() {
    let on = std::env::var_os("ETHER_TEST_PI").is_some_and(|v| !v.is_empty() && v != "0");
    let modules = std::env::var_os("ETHER_CHAT_MODULES");
    let (true, Some(modules)) = (on, modules) else {
        eprintln!("skipped: set ETHER_TEST_PI=1 and ETHER_CHAT_MODULES to run Pi in a terminal");
        return;
    };
    let mut w = world().await;
    let home = w.tmp.path().join("home");
    // Not a Git repository.
    let work = w.tmp.path().join("work folder");
    std::fs::create_dir_all(&work).unwrap();
    let mut file = ClientFile::default();
    file.put(w.ben.login());
    let config = home.join("config");
    let mac = home.join("Library/Application Support");
    std::fs::create_dir_all(&mac).unwrap();
    file.save(&config.join("ether").join("client.json"))
        .unwrap();

    let pty = portable_pty::native_pty_system()
        .openpty(portable_pty::PtySize {
            rows: ROWS.get(),
            cols: COLS.get(),
            ..Default::default()
        })
        .unwrap();
    let mut cmd = portable_pty::CommandBuilder::new(env!("CARGO_BIN_EXE_ether"));
    cmd.arg("chat");
    cmd.cwd(&work);
    cmd.env("HOME", &home);
    for k in ["APPDATA", "XDG_CONFIG_HOME"] {
        cmd.env(k, &config);
    }
    for k in ["LOCALAPPDATA", "XDG_DATA_HOME"] {
        cmd.env(k, home.join("data"));
    }
    cmd.env("ETHER_CHAT_MODULES", modules);
    cmd.env("PI_OFFLINE", "1");
    cmd.env("TERM", "xterm-256color");
    cmd.env_remove("ETHER_URL");
    let mut child = pty.slave.spawn_command(cmd).unwrap();
    drop(pty.slave);
    let mut keys = pty.master.take_writer().unwrap();
    let mut out = pty.master.try_clone_reader().unwrap();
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
    let see = async |keys: &mut Box<dyn Write + Send>, what: &str| {
        let begun = Instant::now();
        loop {
            if asks.try_recv().is_ok() {
                keys.write_all(b"\x1b[1;1R").unwrap();
            }
            let now = screen.lock().unwrap().screen().contents();
            if now.contains(what) {
                return;
            }
            assert!(begun.elapsed() < GUARD, "no {what:?} on:\n{now}");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    let enter = |keys: &mut Box<dyn Write + Send>| keys.write_all(b"\r").unwrap();

    see(&mut keys, "the thread starts with your first message").await;
    keys.write_all(b"RUN echo hi > made.txt").unwrap();
    see(&mut keys, "RUN echo hi > made.txt").await;
    enter(&mut keys);
    see(&mut keys, "The agent wants to run a command").await;
    assert!(!work.join("made.txt").exists(), "it asks first");
    enter(&mut keys);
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
    keys.write_all(b"SAVE made.txt").unwrap();
    see(&mut keys, "SAVE made.txt").await;
    enter(&mut keys);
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

    // Ctrl+D on an empty line ends Pi, and Pi ends `ether chat`.
    keys.write_all(b"\x04").unwrap();
    see(&mut keys, "ether chat --resume").await;
    let v = w
        .ben
        .thread("the end", |v| v["thread"]["local"]["open"] == false)
        .await;
    assert_eq!(v["thread"]["id"], id.as_str());
    let status = tokio::task::spawn_blocking(move || child.wait().unwrap())
        .await
        .unwrap();
    assert!(status.success());
    drop(w.node);
}
