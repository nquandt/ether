//! Helpers of a local session (docs/design/helpers.md, step 3): this is a
//! part of local_session.rs. No node takes a run here (no slots), so a test
//! writes what a helper does into the store, and nothing depends on who is
//! faster. The change of a real helper is in helpers.rs.

use super::*;

use axum::body::Body;
use axum::extract::Request;
use ether_api::helpers::{MESSAGE, START, STOP, TAKE, WAIT};
use ether_data::types::{Message, Run, RunState, Thread};
use ether_helpers::{self as helpers, wait_here};
use futures_util::StreamExt;
use tokio::sync::mpsc;

/// GitHub with one repository, `acme/tools`, with the branches `trunk` (the
/// default one) and `fix/a`.
pub async fn github() -> String {
    let app = axum::Router::new().fallback(|req: Request| async move {
        let found = |v: Value| axum::Json(v).into_response();
        match req.uri().path() {
            "/user" => found(json!({"login": "ben-dev", "id": 8, "name": "Ben"})),
            "/repos/acme/tools" => found(json!({"default_branch": "trunk"})),
            "/repos/acme/tools/branches/fix/a" => found(json!({"name": "fix/a"})),
            _ => (StatusCode::NOT_FOUND, axum::Json(json!({}))).into_response(),
        }
    });
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    base
}

pub async fn turn(p: &mut Person, on: bool) {
    p.ok("PATCH", "/me", json!({"helpers": on})).await;
}

/// A terminal with helpers on, and its session `s-1` with one message.
async fn session(w: &mut World) -> Terminal {
    turn(&mut w.ben, true).await;
    let t = with_files(&w.ben, w.tmp.path()).await;
    t.event(json!({"type": "session", "id": "s-1"})).await;
    t.says("user", "Look at the tools").await;
    w.ben.thread("the thread", |_| true).await;
    t
}

async fn with_files(p: &Person, tmp: &std::path::Path) -> Terminal {
    let files = tmp.join("start");
    std::fs::create_dir_all(&files).unwrap();
    let files = Some(files);
    Terminal::at(p, "test-box", &Options::default(), None, files).await
}

fn names(t: &Terminal) -> Vec<&str> {
    let all = t.chat.setup.tools.iter().map(|t| t.name.as_str());
    all.filter(|n| ether_api::helpers::is_tool(n)).collect()
}

fn text(r: &Value) -> &str {
    r["text"].as_str().unwrap()
}

/// The answer of a tool that did its work.
async fn good(t: &Terminal, name: &str, args: Value) -> String {
    let r = t.tool(name, args).await;
    assert_eq!(r["is_error"], false, "{r}");
    text(&r).into()
}

/// The answer of a tool that did not.
async fn bad(t: &Terminal, name: &str, args: Value) -> String {
    let r = t.tool(name, args).await;
    assert_eq!(r["is_error"], true, "{r}");
    text(&r).into()
}

async fn start(t: &Terminal, more: Value) -> String {
    let mut args = json!({"title": "Reader", "task": "Read all of it"});
    let more = more.as_object().unwrap().clone();
    args.as_object_mut().unwrap().extend(more);
    let said = good(t, START, args).await;
    let (_, id) = said.split_once("Its ID is ").unwrap();
    id.split_once('.').unwrap().0.into()
}

impl World {
    async fn helper(&self, id: &str) -> (Thread, Run) {
        let s = &self.node.app().spaces;
        let t = s.get::<Thread>(&self.ben.space, id).await.unwrap();
        let t = t.expect("the helper");
        let r = s.get::<Run>(&self.ben.space, t.run.as_ref().unwrap());
        let r = r.await.unwrap().unwrap();
        (t, r)
    }

    /// The run of the session.
    async fn run(&mut self) -> Run {
        let v = self.ben.thread("the thread", |_| true).await;
        let id = v["thread"]["run"].as_str().unwrap();
        let r = self.node.app().spaces.get::<Run>(&self.ben.space, id);
        r.await.unwrap().unwrap()
    }

    async fn set(&self, helper: &str, patch: Value) {
        let (_, r) = self.helper(helper).await;
        let s = &self.node.app().spaces;
        s.patch::<Run>(&self.ben.space, &r.id, patch).await.unwrap();
    }

    /// The helper finishes with `report`.
    async fn finish(&self, helper: &str, report: &str) {
        let m: Message = serde_json::from_value(json!({
            "id": format!("msg-{helper}"), "thread": helper, "author": "agent", "author_id": "assistant",
            "author_name": "Assistant", "body": report, "created": ether_data::util::now_ms()
        }))
        .unwrap();
        let s = &self.node.app().spaces;
        s.put(&self.ben.space, &m).await.unwrap();
        self.set(helper, json!({"state": RunState::Done})).await;
    }

    async fn state(&self, helper: &str) -> RunState {
        self.helper(helper).await.1.state
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn stored_off_stays_off_and_new_person_settings_allow_subagents() {
    let mut w = world().await;
    // A person's new setting is on; saving off remains a deliberate choice.
    let fresh = with_files(&w.ben, w.tmp.path()).await;
    assert_eq!(names(&fresh), [START, WAIT, MESSAGE, TAKE, STOP]);
    assert!(fresh.chat.setup.rules.contains("to a subagent"));
    turn(&mut w.ben, false).await;
    let off = with_files(&w.ben, w.tmp.path()).await;
    assert_eq!(names(&off), [""; 0]);
    assert!(!off.chat.setup.rules.contains("subagent"));
    // The node refuses, whatever tools the terminal has.
    off.event(json!({"type": "session", "id": "s-1"})).await;
    off.says("user", "Hello").await;
    let one = json!({"title": "One", "task": "Read"});
    let said = bad(&off, START, one.clone()).await;
    assert!(said.contains("off"), "{said}");

    turn(&mut w.ben, true).await;
    let on = with_files(&w.ben, w.tmp.path()).await;
    assert_eq!(names(&on), [START, WAIT, MESSAGE, TAKE, STOP]);
    assert!(
        on.chat
            .setup
            .rules
            .contains("You can give a part of your work to a subagent")
    );
    // A terminal of an earlier version does not ask for them.
    let old = Terminal::on(&w.ben, "test-box", &Options::default(), None).await;
    assert_eq!(names(&old), [""; 0]);
    assert!(!old.chat.setup.rules.contains("subagent"));

    // The deployment has the last word, also for a terminal that has the tools.
    w.ana
        .ok("PATCH", "/deployment", json!({"helpers_max": 0}))
        .await;
    let none = with_files(&w.ben, w.tmp.path()).await;
    assert_eq!(names(&none), [""; 0]);
    bad(&off, START, one).await;
    assert_eq!(w.ben.threads().await.len(), 1);
    w.node.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_helper_starts_with_a_repository_that_the_person_can_use() {
    let mut w = world().await;
    let t = session(&mut w).await;

    // With no repository: the task text only.
    let (thread, run) = w.helper(&start(&t, json!({})).await).await;
    assert!(thread.repos.is_empty() && run.repos.is_empty());
    assert!(thread.local.is_none());
    assert_eq!(run.state, RunState::Queued);
    let mine = w.run().await;
    let of = thread.helper.unwrap();
    assert_eq!((of.parent, of.parent_run), (mine.thread.clone(), mine.id));
    assert_eq!(run.acts_as, mine.acts_as);

    let with = |more: Value| {
        let mut a = json!({"title": "R", "task": "Read"});
        let more = more.as_object().unwrap().clone();
        a.as_object_mut().unwrap().extend(more);
        a
    };
    let tools = json!({"repository": "acme/tools"});
    let said = bad(&t, START, with(tools.clone())).await;
    assert!(said.contains("connect GitHub first"), "{said}");
    let mine = json!({"host": "github", "token": "t-1", "personal": true});
    w.ben.ok("POST", "/git", mine).await;

    let (thread, run) = w.helper(&start(&t, tools.clone()).await).await;
    assert_eq!(thread.repos[0].name, "acme/tools");
    assert_eq!(run.repos.len(), 1);
    assert_eq!(run.repos[0].base.as_deref(), Some("trunk"));
    let fix = json!({"repository": "acme/tools.git", "branch": "fix/a"});
    let (_, run) = w.helper(&start(&t, fix).await).await;
    assert_eq!(run.repos[0].base.as_deref(), Some("fix/a"));

    for (more, why) in [
        (json!({"repository": "acme/secret"}), "acme/secret"),
        (json!({"repository": "../tools"}), ""),
        (json!({"repository": "acme/tools", "host": "other"}), "host"),
        (json!({"branch": "fix/a"}), "name the repository"),
        (
            json!({"repository": "acme/tools", "branch": "local"}),
            "only what is pushed",
        ),
        (
            json!({"repository": "acme/tools", "branch": "../../secret"}),
            "not the name of a branch",
        ),
        (
            json!({"repository": "proj/app", "host": "azure_devops"}),
            "connect Azure DevOps first",
        ),
    ] {
        let said = bad(&t, START, with(more)).await;
        assert!(said.contains(why), "{said}");
    }

    // The three that work are in the page of the session, and in no list.
    let said = bad(&t, START, with(tools)).await;
    assert!(said.contains("3 subagents work already"), "{said}");
    let v = w.ben.thread("the helpers", |_| true).await;
    assert_eq!(v["helpers"].as_array().unwrap().len(), 3, "{v:#}");
    assert_eq!(w.ben.threads().await.len(), 1);
    w.node.stop().await;
}

/// The node refuses a second level, and a call without an ID.
#[tokio::test(flavor = "multi_thread")]
async fn a_helper_of_a_session_starts_no_helper() {
    let mut w = world().await;
    let t = session(&mut w).await;
    let (_, run) = w.helper(&start(&t, json!({})).await).await;
    assert_eq!(
        helpers::limit(w.node.app(), &run).await.unwrap(),
        Err("a subagent cannot start another subagent".to_string())
    );
    let id = w.run().await.thread;
    let path = format!("/s/{}/local/{id}/call/1/ether/{START}", w.ben.space);
    let (s, v) = w.ben.send("POST", &path, json!({"title": "a"})).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    w.node.stop().await;
}

/// A thread of the same person, in the same space, cannot read, steer, take
/// or stop the helper of another thread.
#[tokio::test(flavor = "multi_thread")]
async fn a_helper_is_only_for_the_thread_that_started_it() {
    let mut w = world().await;
    let t = session(&mut w).await;
    let one = start(&t, json!({})).await;
    let other = with_files(&w.ben, w.tmp.path()).await;
    other.event(json!({"type": "session", "id": "s-2"})).await;
    other.says("user", "Look at something else").await;
    let args = |name: &str| match name {
        WAIT => json!({"helpers": [one]}),
        MESSAGE => json!({"helper": one, "message": "Read more"}),
        _ => json!({"helper": one}),
    };
    for name in [WAIT, MESSAGE, TAKE, STOP] {
        let said = bad(&other, name, args(name)).await;
        assert!(
            said.contains("this thread has no subagent"),
            "{name}: {said}"
        );
    }
    assert_eq!(w.state(&one).await, RunState::Queued);
    // The thread that started it can.
    let said = good(&t, STOP, args(STOP)).await;
    assert!(said.contains("stops"), "{said}");
    w.node.stop().await;
}

/// A wait ends when a helper finishes or asks, and after its time.
#[tokio::test(flavor = "multi_thread")]
async fn a_wait_ends_with_a_report_a_question_or_its_time() {
    let mut w = world().await;
    let t = session(&mut w).await;
    let said = bad(&t, WAIT, json!({})).await;
    assert!(said.contains("no subagent works"), "{said}");
    let (one, two) = (start(&t, json!({})).await, start(&t, json!({})).await);

    // The time of the wait is over at once here.
    let run = w.run().await;
    let now = |args: Value| {
        let (app, run) = (w.node.app(), &run);
        async move {
            let r = wait_here(app, run, "c-now", &args, Duration::ZERO).await;
            r.map_err(|e| format!("{e:?}")).unwrap()
        }
    };
    let said = now(json!({})).await;
    assert!(said.contains("still works."), "{said}");
    assert!(said.contains("Call ether_subagent_wait again"), "{said}");

    // The node hears of the end while the call is open, or before it.
    let wait = async {
        let r = good(&t, WAIT, json!({"helpers": [one, two]})).await;
        assert!(r.contains("Its report:\n\nIt is blue."), "{r}");
        assert!(r.contains("still works."), "{r}");
    };
    tokio::join!(wait, w.finish(&one, "It is blue."));

    let ask = json!({"state": "needs_input", "question": {"text": "Which one?", "options": []}});
    let wait = async {
        let r = good(&t, WAIT, json!({"helpers": [two], "all": true})).await;
        assert!(r.contains("asks you:\n\nWhich one?"), "{r}");
    };
    tokio::join!(wait, w.set(&two, ask));
    good(&t, MESSAGE, json!({"helper": two, "message": "The first"})).await;
    let answer = w.helper(&two).await.1.answer;
    assert_eq!(answer.as_deref(), Some("The first"));
    let said = now(json!({"helpers": [one, two], "all": true})).await;
    assert!(said.contains("Call ether_subagent_wait again"), "{said}");

    // The questions of helpers are not for the person.
    let inbox = w.ben.ok("GET", "/inbox", Value::Null).await;
    assert!(!inbox.to_string().contains("Which one?"), "{inbox}");
    // The parent heard of the first one, not of the second one.
    w.finish(&two, "The first it is.").await;
    let r = good(&t, WAIT, json!({})).await;
    assert!(r.contains("The first it is."), "{r}");
    assert!(!r.contains("It is blue."), "{r}");
    // It heard of both: the answer has the last reports.
    let r = good(&t, WAIT, json!({})).await;
    assert!(
        r.contains("It is blue.") && r.contains("The first it is."),
        "{r}"
    );
    w.node.stop().await;
}

/// One helper finishes before the call, and another one still works.
#[tokio::test(flavor = "multi_thread")]
async fn a_wait_with_no_names_tells_each_end_once() {
    let mut w = world().await;
    let t = session(&mut w).await;
    let (one, _two) = (start(&t, json!({})).await, start(&t, json!({})).await);
    w.finish(&one, "It is blue.").await;
    let run = w.run().await;
    let now = |call: &'static str| {
        let (app, run) = (w.node.app(), &run);
        async move {
            let r = wait_here(app, run, call, &json!({}), Duration::ZERO).await;
            r.map_err(|e| format!("{e:?}")).unwrap()
        }
    };
    // The connection was lost, and the same call comes again.
    for _ in 0..2 {
        let said = now("c-first").await;
        assert!(said.contains("It is blue."), "{said}");
        assert!(!said.contains("Call ether_subagent_wait again"), "{said}");
    }
    let said = now("c-second").await;
    assert!(!said.contains("It is blue."), "{said}");
    assert!(said.contains("Call ether_subagent_wait again"), "{said}");

    // More work for the first one: its next end is new.
    good(&t, MESSAGE, json!({"helper": one, "message": "And now?"})).await;
    w.set(&one, json!({"state": RunState::Done})).await;
    let said = now("c-third").await;
    assert!(!said.contains("Call ether_subagent_wait again"), "{said}");
    w.node.stop().await;
}

/// A helper with a command that gives no output: each such command ends one
/// wait, and the next wait goes on.
#[tokio::test(flavor = "multi_thread")]
async fn a_command_with_no_output_ends_one_wait() {
    let mut w = world().await;
    let t = session(&mut w).await;
    let one = start(&t, json!({})).await;
    let run = w.run().await;
    let now = |call: &'static str| {
        let (app, run) = (w.node.app(), &run);
        async move {
            let r = wait_here(app, run, call, &json!({"all": true}), Duration::ZERO).await;
            r.map_err(|e| format!("{e:?}")).unwrap()
        }
    };
    let again = "Call ether_subagent_wait again";
    let since = ether_data::util::now_ms() - 600_000;
    let hangs = |call: &str| {
        let quiet = json!({"call": call, "command": "npm run dev", "since": since});
        json!({"state": RunState::Running, "quiet": quiet})
    };
    let wait = async {
        let r = good(&t, WAIT, json!({"helpers": [one]})).await;
        assert!(
            r.contains("no output for 10 minutes:\n\nnpm run dev"),
            "{r}"
        );
        assert!(!r.contains(again), "{r}");
    };
    tokio::join!(wait, w.set(&one, hangs("c1")));
    let said = now("c-second").await;
    assert!(said.contains(again), "{said}");

    // Another command. The same call after a lost connection hears it too.
    w.set(&one, hangs("c2")).await;
    for _ in 0..2 {
        let said = now("c-third").await;
        assert!(!said.contains(again), "{said}");
    }
    assert!(now("c-fourth").await.contains(again));

    // Its end is still news.
    w.finish(&one, "It is blue.").await;
    let said = now("c-fifth").await;
    assert!(said.contains("It is blue."), "{said}");
    assert!(!said.contains("no output"), "{said}");
    w.node.stop().await;
}

/// What stands between a terminal and its node does to a call of a tool.
enum Line {
    /// The answer stops after its first bytes.
    Cut,
    Ok,
}

/// A way to `base` that does what `lines` say to each call of a helper tool,
/// in order, and tells the ID of the call, and `gone` when the terminal left
/// it before its end.
async fn between(base: &str, mut lines: Vec<Line>) -> (String, mpsc::UnboundedReceiver<String>) {
    struct Left(mpsc::UnboundedSender<String>, bool);
    impl Drop for Left {
        fn drop(&mut self) {
            if !self.1 {
                let _ = self.0.send("gone".into());
            }
        }
    }
    lines.reverse();
    let (tell, told) = mpsc::unbounded_channel();
    let (base, http) = (base.to_string(), reqwest::Client::new());
    let lines = Arc::new(Mutex::new(lines));
    let app = axum::Router::new().fallback(move |req: Request| {
        let (base, http, lines, tell) = (base.clone(), http.clone(), lines.clone(), tell.clone());
        async move {
            let (parts, body) = req.into_parts();
            let body = axum::body::to_bytes(body, usize::MAX).await.unwrap();
            let tool = parts.uri.path().contains("/ether/ether_helper_")
                || parts.uri.path().contains("/ether/ether_subagent_");
            let line = tool.then(|| lines.lock().unwrap().pop().expect("a line"));
            if tool {
                let id = parts.headers["x-ether-call"].to_str().unwrap();
                tell.send(id.into()).unwrap();
            }
            let left = Left(tell, !matches!(line, Some(Line::Ok)));
            let url = format!("{base}{}", parts.uri);
            let mut headers = parts.headers;
            headers.remove(header::HOST);
            let req = http.request(parts.method, url).headers(headers).body(body);
            let r = req.send().await.unwrap();
            let status = r.status();
            let mut from = r.bytes_stream();
            let body = answer(
                move |to: mpsc::Sender<Result<_, std::io::Error>>| async move {
                    let mut left = left;
                    loop {
                        let c = tokio::select! {
                            c = from.next() => c,
                            _ = to.closed() => return,
                        };
                        let Some(Ok(c)) = c else { break };
                        if to.send(Ok(c)).await.is_err() {
                            return;
                        }
                        if matches!(line, Some(Line::Cut)) {
                            let _ = to.send(Err(std::io::Error::other("cut"))).await;
                            break;
                        }
                    }
                    left.1 = true;
                },
            );
            (status, body).into_response()
        }
    });
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    (url, told)
}

fn answer<F: Future<Output = ()> + Send + 'static>(
    f: impl FnOnce(mpsc::Sender<Result<axum::body::Bytes, std::io::Error>>) -> F,
) -> Body {
    let (tx, rx) = mpsc::channel(1);
    tokio::spawn(f(tx));
    Body::from_stream(tokio_stream::wrappers::ReceiverStream::new(rx))
}

/// The connection ends in a call: the call goes again with its ID, so a start
/// starts one helper, and a wait still hears of the end. The person stops the
/// agent: the wait ends at once, and the helper works on.
#[tokio::test(flavor = "multi_thread")]
async fn a_call_outlives_its_connection_but_not_a_stop() {
    let mut w = world().await;
    session(&mut w).await.chat.close(false).await;
    let (base, mut told) = between(
        &w.ben.base,
        vec![Line::Cut, Line::Ok, Line::Cut, Line::Ok, Line::Ok, Line::Ok],
    )
    .await;
    let far = Person {
        http: reqwest::Client::new(),
        base,
        cookie: w.ben.cookie.clone(),
        space: w.ben.space.clone(),
    };
    let t = with_files(&far, w.tmp.path()).await;
    t.event(json!({"type": "session", "id": "s-1"})).await;
    t.says("user", "Again").await;
    let mut next = async || {
        let r = tokio::time::timeout(GUARD, told.recv()).await;
        r.expect("a call").unwrap()
    };

    let one = start(&t, json!({})).await;
    assert_eq!(next().await, next().await);
    let v = w.ben.thread("the helper", |_| true).await;
    assert_eq!(v["helpers"].as_array().unwrap().len(), 1, "{v:#}");

    let end = async {
        // The second try is on its way: the first one is over.
        let first = next().await;
        assert_eq!(first, next().await);
        w.finish(&one, "It is red.").await;
    };
    let (said, ()) = tokio::join!(good(&t, WAIT, json!({})), end);
    assert!(said.contains("It is red."), "{said}");

    // Pi ends its request when the person stops the agent.
    let two = start(&t, json!({})).await;
    next().await;
    tokio::select! {
        r = t.tool(WAIT, json!({})) => panic!("no end of the helper: {r}"),
        _ = next() => {}
    }
    assert_eq!(next().await, "gone");
    assert_eq!(w.state(&two).await, RunState::Queued);
    w.node.stop().await;
}

/// A terminal that says nothing stops no helper. The end of the session does.
#[tokio::test(flavor = "multi_thread")]
async fn only_the_end_of_the_session_stops_its_helpers() {
    let mut w = world().await;
    let t = session(&mut w).await;
    let (one, two) = (start(&t, json!({})).await, start(&t, json!({})).await);
    let run = w.run().await;
    assert_eq!(run.state, RunState::Done);
    let spaces = [w.ben.space.clone()];
    // The last sign of life was long ago.
    let v = w.ben.thread("the thread", |_| true).await;
    let mut local = v["thread"]["local"].clone();
    local["seen"] = json!(1);
    let app = w.node.app();
    app.spaces
        .patch::<Thread>(&spaces[0], &run.thread, json!({"local": local}))
        .await
        .unwrap();
    helpers::tick(&app.helpers, &spaces).await.unwrap();
    assert_eq!(w.state(&one).await, RunState::Queued);
    // Its report is there for the next wait.
    w.finish(&one, "It is green.").await;

    t.chat.close(false).await;
    assert_eq!(w.state(&one).await, RunState::Done);
    assert_eq!(w.state(&two).await, RunState::Stopped);

    // One that a node did not stop at the end is found.
    w.set(&two, json!({"state": RunState::Queued})).await;
    helpers::tick(&app.helpers, &spaces).await.unwrap();
    assert_eq!(w.state(&two).await, RunState::Stopped);
    // A call that comes late starts nothing.
    let (space, id) = (&w.ben.space, &run.thread);
    let url = format!(
        "{}/api/v1/s/{space}/local/{id}/call/1/ether/{START}",
        w.ben.base
    );
    let late = w.ben.http.post(url).header("cookie", &w.ben.cookie);
    let late = late.header("x-ether-call", "c-late");
    let args = json!({"title": "Late", "task": "Read"});
    let r = late.json(&args).send().await.unwrap();
    assert_eq!(r.status(), StatusCode::BAD_REQUEST);
    assert!(r.text().await.unwrap().contains("this session is closed"));

    // A resumed session has its helpers, and can start more.
    let t = with_files(&w.ben, w.tmp.path()).await;
    t.event(json!({"type": "session", "id": "s-1"})).await;
    t.says("user", "Again").await;
    let said = good(&t, WAIT, json!({"helpers": [one]})).await;
    assert!(said.contains("It is green."), "{said}");
    let three = start(&t, json!({})).await;
    assert_eq!(w.state(&three).await, RunState::Queued);
    w.node.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_take_waits_for_the_end_and_can_be_empty() {
    let mut w = world().await;
    let t = session(&mut w).await;
    let one = start(&t, json!({})).await;
    let said = bad(&t, TAKE, json!({"helper": one})).await;
    assert!(said.contains("still works"), "{said}");
    w.finish(&one, "It is blue.").await;
    let said = good(&t, TAKE, json!({"helper": one})).await;
    assert!(said.contains("changed no file"), "{said}");
    let said = bad(&t, TAKE, json!({"helper": "th_other"})).await;
    assert!(said.contains("no subagent th_other"), "{said}");
    let two = start(&t, json!({})).await;
    good(&t, STOP, json!({"helper": two})).await;
    assert_eq!(w.state(&two).await, RunState::Stopped);
    let files = std::fs::read_dir(w.tmp.path().join("start")).unwrap();
    assert_eq!(files.count(), 0);
    w.node.stop().await;
}
