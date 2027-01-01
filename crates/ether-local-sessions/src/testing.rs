//! The fakes of [`Gateway`] and [`Helpers`], and the check of what each
//! implementation of them promises. For tests, also those of `ether-e2e`.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Body;
use axum::extract::Request;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use ether_api::helpers;
use ether_api::local::LocalModel;
use ether_api::tools::Tool;
use ether_core::Core;
use ether_core::spaces::Res;
use ether_data::parts::Counted;
use ether_data::types::{ActsAs, Backend, BackendKind, GatewayCall, Person, Run, Thread};
use ether_data::util::now_ms;
use ether_http::{Fail, bad, not_found};
use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use tokio::sync::watch;

use crate::{Calls, Gateway, Helpers, Tools, Used};

/// A model of `person`, or a shared one. One of the kind `echo` answers at once,
/// one of the kind `openai_compatible` never does.
pub fn backend(id: &str, kind: &str, person: Option<&str>) -> Backend {
    serde_json::from_value(json!({"id": id, "name": id, "kind": kind, "person": person,
        "base_url": "http://127.0.0.1:9/v1", "models": ["small", "big"],
        "default_model": "small", "has_secret": false, "created": 1}))
    .expect("a backend")
}

/// A call of `model` on the path of the model.
pub fn ask(model: &str, words: &str) -> Request {
    let body = json!({"model": model, "messages": [{"role": "user", "content": words}]});
    Request::post("/chat/completions")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))
        .expect("a request")
}

// ---- The model gateway ----

/// What a fake heard when a token was opened.
#[derive(Clone, Debug)]
pub struct Opened {
    pub token: String,
    pub person: String,
    pub run: String,
    pub backend: String,
    pub model: String,
    pub secret: Option<String>,
    pub most: u64,
}

/// One call as the fake got it.
#[derive(Clone, Debug)]
pub struct Heard {
    pub token: String,
    /// With its query.
    pub path: String,
    pub headers: HeaderMap,
    pub body: String,
}

struct Live {
    run: Run,
    kind: BackendKind,
    calls: u64,
    most: u64,
    tokens: u64,
    open: watch::Sender<()>,
}

/// Models with no network. Each call uses 15 tokens.
pub struct FakeGateway {
    core: Arc<Core>,
    live: Mutex<HashMap<String, Live>>,
    opened: Mutex<Vec<Opened>>,
    heard: Mutex<Vec<Heard>>,
    /// The calls that nobody waits for any more.
    left: watch::Sender<usize>,
    /// Why each model is refused.
    refused: Mutex<Option<String>>,
}

/// The tokens of one call of the fake.
pub const TOKENS: u64 = 15;

impl FakeGateway {
    pub fn new(core: Arc<Core>) -> Arc<FakeGateway> {
        Arc::new(FakeGateway {
            core,
            live: Default::default(),
            opened: Default::default(),
            heard: Default::default(),
            left: watch::Sender::new(0),
            refused: Default::default(),
        })
    }

    /// From now on it refuses each model that it is asked for. A token still
    /// opens, so a test sees who does not ask first.
    pub fn refuses(&self, why: &str) {
        *self.refused.lock().expect("lock") = Some(why.into());
    }

    pub fn opened(&self) -> Vec<Opened> {
        self.opened.lock().expect("lock").clone()
    }

    pub fn heard(&self) -> Vec<Heard> {
        self.heard.lock().expect("lock").clone()
    }

    /// The tokens that are open now.
    pub fn open_tokens(&self) -> usize {
        self.live.lock().expect("lock").len()
    }

    /// Waits until nobody waits for the answer of `n` calls.
    pub async fn left(&self, n: usize) {
        let mut left = self.left.subscribe();
        left.wait_for(|l| *l >= n).await.expect("the fake is there");
    }
}

/// A personal model serves only its own person.
fn serves(backend: &Backend, acts_as: &ActsAs) -> Result<(), String> {
    let own =
        matches!(acts_as, ActsAs::Owner { person } if backend.person.as_ref() == Some(person));
    if backend.is_personal() && !own {
        return Err("a personal model serves only its own person".into());
    }
    Ok(())
}

impl Gateway for FakeGateway {
    fn model(
        &self,
        backend: &Backend,
        acts_as: &ActsAs,
        model: &str,
    ) -> Result<LocalModel, String> {
        if let Some(why) = &*self.refused.lock().expect("lock") {
            return Err(why.clone());
        }
        serves(backend, acts_as)?;
        Ok(LocalModel {
            backend: backend.id.clone(),
            backend_name: backend.name.clone(),
            model: model.into(),
            api: "openai-completions".into(),
            entry: json!({ "id": model }),
        })
    }

    fn open(&self, c: Calls<'_>) -> Result<(), String> {
        serves(c.backend, &c.run.acts_as)?;
        self.opened.lock().expect("lock").push(Opened {
            token: c.token.into(),
            person: c.person.into(),
            run: c.run.id.clone(),
            backend: c.backend.id.clone(),
            model: c.run.model.clone(),
            secret: c.secret,
            most: c.most,
        });
        let live = Live {
            run: c.run.clone(),
            kind: c.backend.kind,
            calls: c.earlier.last().map_or(0, |e| e.seq),
            most: c.most,
            tokens: c.earlier.iter().map(GatewayCall::tokens).sum(),
            open: watch::Sender::new(()),
        };
        self.live.lock().expect("lock").insert(c.token.into(), live);
        Ok(())
    }

    fn call<'a>(
        &'a self,
        token: &'a str,
        req: Request,
        gone: BoxFuture<'a, ()>,
    ) -> BoxFuture<'a, Response> {
        Box::pin(async move {
            let (run, kind, seq, mut open) = {
                let mut live = self.live.lock().expect("lock");
                let Some(l) = live.get_mut(token) else {
                    return (StatusCode::UNAUTHORIZED, "unknown run token").into_response();
                };
                if l.calls >= l.most {
                    return StatusCode::TOO_MANY_REQUESTS.into_response();
                }
                l.calls += 1;
                (l.run.clone(), l.kind, l.calls, l.open.subscribe())
            };
            let path = req.uri().to_string();
            let headers = req.headers().clone();
            let body = axum::body::to_bytes(req.into_body(), usize::MAX).await;
            let body = String::from_utf8_lossy(&body.expect("a body")).into_owned();
            self.heard.lock().expect("lock").push(Heard {
                token: token.into(),
                path: path.clone(),
                headers,
                body: body.clone(),
            });
            let asked: Value = serde_json::from_str(&body).unwrap_or_default();
            let answers = kind == BackendKind::Echo;
            if !answers {
                tokio::select! {
                    _ = gone => self.left.send_modify(|n| *n += 1),
                    _ = open.changed() => {}
                }
            }
            let call: GatewayCall = serde_json::from_value(json!({
                "id": format!("{}-gw-{seq:06}", run.id), "run": run.id, "seq": seq, "kind": kind,
                "path": path, "request_bytes": body.len(), "status": if answers { 200 } else { 503 },
                "ms": 0, "model": asked["model"], "created": now_ms(),
                "input_tokens": answers.then_some(TOKENS)}))
            .expect("a call");
            let saved = self.core.spaces.put(&run.space, &call).await;
            saved.expect("the record is saved");
            if !answers {
                return StatusCode::SERVICE_UNAVAILABLE.into_response();
            }
            if let Some(l) = self.live.lock().expect("lock").get_mut(token) {
                l.tokens += TOKENS;
            }
            let said = asked["messages"][0]["content"].as_str().unwrap_or_default();
            let kind = [(header::CONTENT_TYPE, "text/event-stream")];
            (kind, format!("I read: {said}")).into_response()
        })
    }

    fn used(&self, token: &str, run: &Run) -> Used {
        let live = self.live.lock().expect("lock");
        let tokens = live.get(token).map_or(run.counted.tokens, |l| l.tokens);
        let new = tokens - run.counted.tokens;
        Used {
            tokens: new,
            cents: 0,
            counted: Counted {
                tokens,
                micros: 0,
                run_tokens: run.tokens + new,
            },
        }
    }

    fn close<'a>(&'a self, token: &'a str) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            self.live.lock().expect("lock").remove(token);
        })
    }
}

/// Checks what [`Gateway`] promises. `run` is a stored run of `me` in their own
/// space with no call yet. Nothing listens where `backend` says: a model that
/// never answers is on a port of this function.
pub async fn gateway_contract(core: &Core, gateway: &dyn Gateway, me: &Person, run: &Run) {
    let echo = backend("contract-echo", "echo", None);
    let own = Backend {
        kind: BackendKind::Openai,
        ..backend("contract-own", "echo", Some(&me.id))
    };
    // A connection comes in and stays, with no answer.
    let hangs = std::net::TcpListener::bind("127.0.0.1:0").expect("a free port");
    let port = hangs.local_addr().expect("the port").port();
    let slow = Backend {
        base_url: Some(format!("http://127.0.0.1:{port}/v1")),
        ..backend("contract-slow", "openai_compatible", Some(&me.id))
    };

    for b in [&echo, &own] {
        let m = gateway.model(b, &run.acts_as, "big").expect("a model");
        assert_eq!((&m.backend, &m.backend_name), (&b.id, &b.name));
        assert_eq!((m.model.as_str(), &m.entry["id"]), ("big", &json!("big")));
        assert!(!m.api.is_empty());
    }
    let another = ActsAs::Owner {
        person: "p-another".into(),
    };
    assert!(gateway.model(&own, &another, "big").is_err());

    let never = || Box::pin(std::future::pending());
    let call = async |token: &str| {
        let r = gateway.call(token, ask("small", "Hello"), never()).await;
        let status = r.status();
        // The count is there when the whole answer is.
        let body = axum::body::to_bytes(r.into_body(), usize::MAX).await;
        (status, body.expect("the answer"))
    };
    let records = async || {
        let all = core.spaces.every::<GatewayCall>(&run.space, Some(&run.id));
        all.await.expect("the records")
    };
    let calls = |token, backend, earlier, most| Calls {
        token,
        person: &me.id,
        run,
        backend,
        secret: None,
        earlier,
        most,
    };

    assert_eq!(call("contract-none").await.0, StatusCode::UNAUTHORIZED);
    gateway
        .open(calls("contract-1", &echo, &[], 2))
        .expect("it opens");
    assert_eq!(gateway.used("contract-1", run).counted, run.counted);
    let (status, answer) = call("contract-1").await;
    assert_eq!(status, StatusCode::OK);
    assert!(!answer.is_empty());
    let one = gateway.used("contract-1", run);
    assert!(one.tokens > 0 && one.counted.tokens > 0, "{one:?}");
    assert_eq!(call("contract-1").await.0, StatusCode::OK);
    let two = gateway.used("contract-1", run);
    assert!(two.tokens > one.tokens, "{two:?}");
    // The run has them in its books: they count once.
    let booked = Run {
        tokens: run.tokens + two.tokens,
        counted: two.counted,
        ..run.clone()
    };
    let none = gateway.used("contract-1", &booked);
    assert_eq!((none.tokens, none.counted), (0, two.counted));
    assert_eq!(call("contract-1").await.0, StatusCode::TOO_MANY_REQUESTS);

    gateway.close("contract-1").await;
    let earlier = records().await;
    let numbers = |all: &[GatewayCall]| all.iter().map(|c| c.seq).collect::<Vec<_>>();
    assert_eq!(numbers(&earlier), [1, 2]);
    assert_eq!(call("contract-1").await.0, StatusCode::UNAUTHORIZED);
    gateway.close("contract-1").await;

    // The next token of the run goes on.
    gateway
        .open(calls("contract-2", &echo, &earlier, 3))
        .expect("it opens");
    assert_eq!(call("contract-2").await.0, StatusCode::OK);
    assert_eq!(call("contract-2").await.0, StatusCode::TOO_MANY_REQUESTS);
    gateway.close("contract-2").await;
    assert_eq!(numbers(&records().await), [1, 2, 3]);

    // A call that waits ends with the one who waits for it, and with its token.
    gateway
        .open(calls("contract-3", &slow, &[], 9))
        .expect("it opens");
    let gone = Box::pin(std::future::ready(()));
    let r = gateway.call("contract-3", ask("small", "Hello"), gone);
    assert!(r.await.status().is_server_error());
    let (r, ()) = tokio::join!(call("contract-3"), gateway.close("contract-3"));
    assert!(r.0.is_server_error(), "{}", r.0);
}

// ---- The helpers ----

/// One call of a helper tool as the fake got it.
#[derive(Clone, Debug, PartialEq)]
pub struct HelperCall {
    pub call: String,
    pub tool: String,
    pub args: Value,
}

/// Helpers that work until somebody ends them.
#[derive(Default)]
pub struct FakeHelpers {
    /// The person has helpers on.
    pub on: AtomicBool,
    /// A wait does not end by itself.
    pub hold: AtomicBool,
    /// The calls that started a helper that works.
    works: Mutex<Vec<String>>,
    calls: Mutex<Vec<HelperCall>>,
    ended: Mutex<Vec<String>>,
    /// The waits that came in, and the ones that nobody waits for any more.
    waits: watch::Sender<(usize, usize)>,
}

impl FakeHelpers {
    pub fn working(&self) -> usize {
        self.works.lock().expect("lock").len()
    }

    pub fn calls(&self) -> Vec<HelperCall> {
        self.calls.lock().expect("lock").clone()
    }

    /// The runs whose session was closed.
    pub fn ended(&self) -> Vec<String> {
        self.ended.lock().expect("lock").clone()
    }

    /// Waits until `came` waits came in and `left` of them were given up.
    pub async fn waits(&self, came: usize, left: usize) {
        let mut waits = self.waits.subscribe();
        let there = waits.wait_for(|w| w.0 >= came && w.1 >= left).await;
        there.expect("the fake is there");
    }
}

/// Says that a wait ended before its answer.
struct Left<'a>(&'a FakeHelpers);

impl Drop for Left<'_> {
    fn drop(&mut self) {
        self.0.waits.send_modify(|w| w.1 += 1);
    }
}

impl Helpers for FakeHelpers {
    fn offer<'a>(&'a self, _: &'a ActsAs) -> BoxFuture<'a, Res<Option<Tools>>> {
        let tool = |name: &str| Tool {
            name: name.into(),
            description: format!("A fake, as {}", helpers::WAIT),
            parameters: json!({}),
            route: None,
        };
        let on = self.on.load(Ordering::Relaxed);
        let tools = on.then(|| Tools {
            list: [helpers::START, helpers::WAIT].map(tool).into(),
            rules: format!("\nThe rules of the fake helpers: {}.\n", helpers::START),
        });
        Box::pin(std::future::ready(Ok(tools)))
    }

    fn wait<'a>(
        &'a self,
        _: &'a Run,
        call: &'a str,
        args: &'a Value,
        _: Duration,
    ) -> BoxFuture<'a, Result<String, Fail>> {
        Box::pin(async move {
            self.calls.lock().expect("lock").push(HelperCall {
                call: call.into(),
                tool: helpers::WAIT.into(),
                args: args.clone(),
            });
            self.waits.send_modify(|w| w.0 += 1);
            if self.hold.load(Ordering::Relaxed) {
                let _left = Left(self);
                std::future::pending::<()>().await;
            }
            match self.working() {
                0 => Err(bad("no helper works")),
                n => Ok(format!("{n} still work")),
            }
        })
    }

    fn call<'a>(
        &'a self,
        _: &'a Run,
        call: &'a str,
        tool: &'a str,
        args: &'a Value,
    ) -> BoxFuture<'a, Result<String, Fail>> {
        self.calls.lock().expect("lock").push(HelperCall {
            call: call.into(),
            tool: tool.into(),
            args: args.clone(),
        });
        let mut works = self.works.lock().expect("lock");
        Box::pin(std::future::ready(match tool {
            helpers::START => {
                if !works.iter().any(|w| w == call) {
                    works.push(call.into());
                }
                Ok(format!("The helper of {call}"))
            }
            helpers::TAKE => Err(bad("no helper with this ID")),
            helpers::MESSAGE | helpers::STOP => Ok("Done".into()),
            _ => Err(not_found("tool")),
        }))
    }

    fn ended<'a>(&'a self, run: &'a Run) -> BoxFuture<'a, Res<()>> {
        self.works.lock().expect("lock").clear();
        self.ended.lock().expect("lock").push(run.id.clone());
        Box::pin(std::future::ready(Ok(())))
    }
}

/// Checks what [`Helpers`] promises. `run` is the one of an open local session
/// that has no subagent, `set_on` changes its person's setting, and `working`
/// counts the subagents of the session that work.
pub async fn helpers_contract(
    helpers: &dyn Helpers,
    run: &Run,
    mut set_on: impl AsyncFnMut(bool),
    working: impl AsyncFn() -> usize,
) {
    let offer = async || helpers.offer(&run.acts_as).await.expect("an answer");
    let default = offer().await.expect("default subagent tools");
    assert!(!default.list.is_empty() && !default.rules.is_empty());
    set_on(false).await;
    assert!(offer().await.is_none());
    set_on(true).await;
    let tools = offer().await.expect("the tools");
    assert!(!tools.list.is_empty() && !tools.rules.is_empty());
    for t in &tools.list {
        assert!(helpers::is_tool(&t.name), "{}", t.name);
    }

    let call = async |id: &str, tool: &str, args: Value| helpers.call(run, id, tool, &args).await;
    let refused = |r: Result<String, Fail>| {
        let (status, why) = r.expect_err("a refusal").parts();
        assert!(
            status.is_client_error() && !why.is_empty(),
            "{status} {why}"
        );
    };
    refused(call("contract-1", "ether_helper_none", json!({})).await);
    let task = json!({"title": "Read", "task": "Read the logs"});
    let first = call("contract-2", helpers::START, task.clone()).await;
    let again = call("contract-2", helpers::START, task).await;
    assert_eq!(first.expect("a helper"), again.expect("the same one"));
    assert_eq!(working().await, 1);
    let none = json!({"helper": "th_none"});
    refused(call("contract-3", helpers::TAKE, none).await);
    let wait = helpers.wait(run, "contract-4", &Value::Null, Duration::ZERO);
    assert!(!wait.await.expect("it still works").is_empty());

    for _ in 0..2 {
        helpers.ended(run).await.expect("they stop");
        assert_eq!(working().await, 0);
    }
}

/// The run of a new session of `person`, stored in their own space, with its
/// thread.
pub async fn stored_run(core: &Core, person: &Person, id: &str) -> Run {
    let thread: Thread = serde_json::from_value(json!({"id": format!("th-{id}"),
        "space": person.space, "title": "A session", "created_by": person.id,
        "worker": "Assistant", "state": "done", "created": 1, "updated": 1}))
    .expect("a thread");
    let acts_as = ActsAs::Owner {
        person: person.id.clone(),
    };
    let (name, model) = ("Assistant".into(), "small".into());
    let run = Run {
        state: ether_data::types::RunState::Done,
        ..Run::queued(id.into(), &thread, acts_as, name, "b-1".into(), model, 1)
    };
    let spaces = &core.spaces;
    spaces.put(&person.space, &thread).await.expect("a thread");
    spaces.put(&person.space, &run).await.expect("a run");
    run
}
