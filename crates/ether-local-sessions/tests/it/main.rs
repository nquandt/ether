//! The tests of the local sessions, as one program. They start no node: the
//! router has a `Core` of `ether-testkit`, and the model gateway and the helpers
//! are fakes. The tests with the real program `ether chat` on a real node are in
//! `crates/ether-e2e/tests/local_session.rs`.

mod calls;
mod computers;
mod orders;
mod seams;
mod sessions;

use std::sync::Arc;

use axum::Router;
use axum::body::{Body, BodyDataStream};
use axum::http::{Request, StatusCode, header};
use ether_core::Core;
use ether_data::model::{Cmd, DEPLOYMENT};
use ether_data::types::{Mode, Person, Run, Thread};
use ether_data::util::sha256_hex;
use ether_local_sessions::testing::{FakeGateway, FakeHelpers, backend};
use ether_local_sessions::{Limits, LocalSessions, Tools, routes};
use ether_testkit::{Client, GUARD, Someone, TestCore, core, gate, person};
use futures_util::StreamExt;
use serde_json::{Value, json};
use tower::ServiceExt;

/// What a node makes for the routes, an owner of a team and a member. Ben has
/// the models `<name>-one`, which answers at once, and `<name>-slow`, which never
/// does.
struct World {
    name: &'static str,
    core: TestCore,
    state: Arc<LocalSessions>,
    gateway: Arc<FakeGateway>,
    helpers: Arc<FakeHelpers>,
    router: Router,
    ana: Someone,
    ben: Someone,
}

/// A session of a terminal that started.
struct Session {
    thread: String,
    conn: u64,
    /// The path of its requests.
    at: String,
}

impl World {
    /// `name`: one that no other test has.
    async fn new(name: &'static str) -> World {
        let limits = Limits {
            calls: 2_000,
            request_bytes: 32 << 20,
        };
        World::with(name, limits).await
    }

    async fn with(name: &'static str, limits: Limits) -> World {
        let core = core(name).await;
        let gateway = FakeGateway::new(core.clone());
        let helpers = Arc::new(FakeHelpers::default());
        let tools = Tools {
            list: vec![],
            rules: "\nThe rules of the tools.\n".into(),
        };
        let state = LocalSessions::new(
            core.clone(),
            gate(&core),
            gateway.clone(),
            helpers.clone(),
            tools,
            limits,
        );
        let ana = person(&core, "Ana", true).await;
        let ben = person(&core, "Ben", false).await;
        // The node leads a space from the first request for it. A stream that was
        // open before then ends.
        for p in [&ana, &ben] {
            core.spaces.first::<Thread>(&p.space, None).await.unwrap();
        }
        let mut d = core.deployment().await.unwrap().unwrap();
        d.mode = Some(Mode::Team);
        core.spaces.put(DEPLOYMENT, &d).await.unwrap();
        for (n, (id, kind)) in [("one", "echo"), ("slow", "openai_compatible")]
            .into_iter()
            .enumerate()
        {
            let mut b = backend(&format!("{name}-{id}"), kind, Some(&ben.id));
            b.created = n as u64;
            core.spaces.put(DEPLOYMENT, &b).await.unwrap();
        }
        World {
            name,
            router: routes().with_state(state.clone()).split_for_parts().0,
            core,
            state,
            gateway,
            helpers,
            ana,
            ben,
        }
    }

    fn client(&self, who: &Someone) -> Client {
        Client::direct(self.router.clone()).signed_in(who)
    }

    /// Ben's session `key` starts in a terminal, which the web app may control.
    async fn start(&self, key: &str) -> Session {
        let b = json!({"key": key, "text": "Look at my disk", "computer": "studio",
            "folder": "/work/shop", "control": true, "backend": format!("{}-one", self.name)});
        self.start_as(b).await
    }

    async fn start_as(&self, body: Value) -> Session {
        let at = format!("/s/{}/local", self.ben.space);
        let v = self.client(&self.ben).ok("POST", &at, Some(body)).await;
        let thread = v["thread"].as_str().unwrap().to_string();
        Session {
            at: format!("{at}/{thread}"),
            conn: v["conn"].as_u64().unwrap(),
            thread,
        }
    }

    /// The thread of a session of Ben.
    async fn thread(&self, s: &Session) -> Thread {
        let t = self.core.spaces.get(&self.ben.space, &s.thread).await;
        t.unwrap().expect("the thread")
    }

    async fn run(&self, s: &Session) -> Run {
        let id = self.thread(s).await.run.expect("a run");
        let r = self.core.spaces.get(&self.ben.space, &id).await;
        r.unwrap().expect("the run")
    }

    /// Reports of the terminal of `s`: `more` than its connection.
    async fn events(&self, s: &Session, more: Value) -> (StatusCode, Value) {
        let mut b = json!({ "conn": s.conn });
        b.as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        let path = format!("{}/events", s.at);
        self.client(&self.ben).send("POST", &path, Some(b)).await
    }

    /// Opens a stream for `who`. It is there when this returns.
    async fn stream(&self, who: &Someone, method: &str, path: &str, body: Value) -> Lines {
        self.request(who, method, path, &[], body.to_string())
            .await
            .unwrap_or_else(|(s, v)| panic!("{method} {path}: {s} {v}"))
    }

    /// One request whose answer comes in parts, or its refusal.
    async fn request(
        &self,
        who: &Someone,
        method: &str,
        path: &str,
        headers: &[(&str, &str)],
        body: String,
    ) -> Result<Lines, (StatusCode, Value)> {
        let mut req = Request::builder()
            .method(method)
            .uri(path)
            .header(header::COOKIE, &who.cookie)
            .header(header::CONTENT_TYPE, "application/json");
        for (k, v) in headers {
            req = req.header(*k, *v);
        }
        let req = req.body(Body::from(body)).unwrap();
        let r = self.router.clone().oneshot(req).await.unwrap();
        let status = r.status();
        if status.is_success() {
            assert_eq!(r.headers()[header::CONTENT_TYPE], "text/event-stream");
            return Ok(Lines {
                parts: r.into_body().into_data_stream(),
                rest: Vec::new(),
            });
        }
        let body = axum::body::to_bytes(r.into_body(), usize::MAX).await;
        let v = serde_json::from_slice(&body.unwrap()).unwrap_or(Value::Null);
        Err((status, v))
    }
}

/// An answer that comes line by line. An empty one only says that it goes on.
struct Lines {
    parts: BodyDataStream,
    rest: Vec<u8>,
}

/// A stream sends an empty line every few seconds, so each wait has one limit
/// for all the parts that it reads.
async fn in_time<T>(what: &str, f: impl Future<Output = T>) -> T {
    let end = tokio::time::timeout(GUARD, f).await;
    end.unwrap_or_else(|_| panic!("in time: {what}"))
}

impl Lines {
    /// The next part, also an empty line. None: the stream ended.
    async fn part(&mut self) -> Option<Vec<u8>> {
        let part = in_time("a part", self.parts.next()).await?;
        Some(part.expect("a whole answer").to_vec())
    }

    /// The next line that says something.
    async fn line(&mut self) -> Value {
        in_time("a line", async {
            loop {
                if let Some(end) = self.rest.iter().position(|b| *b == b'\n') {
                    let line: Vec<u8> = self.rest.drain(..=end).collect();
                    if line.len() > 1 {
                        return serde_json::from_slice(&line).expect("a line of JSON");
                    }
                    continue;
                }
                let part = self.part().await.expect("one more line");
                self.rest.extend(part);
            }
        })
        .await
    }

    /// Reads to the end: what comes after the lines before.
    async fn end(mut self) -> String {
        in_time("the end", async {
            while let Some(part) = self.part().await {
                self.rest.extend(part);
            }
        })
        .await;
        String::from_utf8(self.rest).expect("text")
    }
}

async fn sign_out(core: &Core, who: &Someone) {
    let gone = Cmd::Delete {
        kind: "session".into(),
        id: sha256_hex(who.token()),
    };
    core.spaces.write(DEPLOYMENT, gone).await.unwrap();
}

async fn remove(core: &Core, who: &Someone) {
    let removed = json!({"removed": true});
    let spaces = &core.spaces;
    spaces
        .patch::<Person>(DEPLOYMENT, &who.id, removed)
        .await
        .unwrap();
}
