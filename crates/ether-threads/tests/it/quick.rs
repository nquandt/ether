//! Quick chats, with a clock that moves by hand:
//!
//! - a quick chat is a thread of the person's own space with the `quick`
//!   flag, the page context and an expiry 24 h after its last message;
//! - `GET /quick` lists the person's open quick chats only, and the thread
//!   list leaves them out;
//! - the leader's sweep closes a chat whose time is up (its messages and
//!   runs go too), but not while its run works;
//! - "Keep as thread" clears the flag and the expiry: the chat is a thread
//!   and never closes by itself.
//!
//! No run starts, so a run stays queued until it is stopped.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use axum::http::StatusCode;
use ether_data::model::Cmd;
use ether_data::types::{AuthorKind, InboxItem, InboxKind, Message, Run, ThreadEvent};
use ether_lease::{Cond, ObjectStore};
use ether_testkit::Client;
use serde_json::{Value, json};

use crate::world::{World, ids, s, world};

const T0: u64 = 1_800_000_000_000;
const HOUR: u64 = 3600 * 1000;

struct Clocked {
    w: World,
    clock: Arc<AtomicU64>,
}

impl Clocked {
    /// Moves the clock to `at` ms after the start.
    fn at(&self, at: u64) {
        self.clock.store(T0 + at, Ordering::SeqCst);
    }

    /// Runs the leader's sweep now and gives the IDs that it closed.
    async fn sweep(&self) -> Vec<String> {
        let now = self.clock.load(Ordering::SeqCst);
        ether_threads::quick::sweep(&self.w.core, now)
            .await
            .unwrap()
    }
}

async fn clocked(name: &str) -> Clocked {
    let w = world(name).await;
    let clock = Arc::new(AtomicU64::new(T0));
    let c = clock.clone();
    w.core.set_clock(move || c.load(Ordering::SeqCst));
    Clocked { w, clock }
}

async fn quick_ids(c: &mut Client) -> Vec<String> {
    ids(&c.ok("GET", "/quick", None).await)
}

async fn thread_ids(c: &mut Client) -> Vec<String> {
    ids(&c.ok("GET", "/threads", None).await)
}

async fn ask(c: &mut Client, text: &str, context: &str) -> Value {
    let b = json!({"text": text, "context": context});
    c.ok("POST", "/quick", Some(b)).await["thread"].clone()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_quick_chat_is_a_flagged_thread_with_its_page() {
    let Clocked { mut w, .. } = clocked("quick-page").await;
    let space = w.ana_space.clone();

    let empty = json!({"text": "  ", "context": "x"});
    let (st, v) = w.ana.send("POST", "/quick", Some(empty)).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{v}");

    let b = json!({"text": "What is stuck, and why?",
        "context": " Billing · Work board\n · 29 items "});
    let view = w.ana.ok("POST", "/quick", Some(b)).await;
    let t = &view["thread"];
    assert_eq!(t["quick"], true);
    assert_eq!(t["space"], space.as_str());
    assert_eq!(t["project"], Value::Null);
    assert_eq!(t["context"], "Billing · Work board · 29 items");
    // The first message moves the expiry to 24 h after it.
    assert_eq!(t["expires"], json!(T0 + 24 * HOUR));
    assert_eq!(view["messages"][0]["body"], "What is stuck, and why?");
    // It runs like any thread: the Assistant, as Ana.
    assert_eq!(view["run"]["worker"], "Assistant");
    assert_eq!(view["run"]["state"], "queued");

    // The same thread through the thread route.
    let path = format!("/s/{space}/threads/{}", s(&t["id"]));
    let again = w.ana.ok("GET", &path, None).await;
    assert_eq!(again["thread"]["quick"], true);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_list_has_the_persons_open_quick_chats_only() {
    let mut c = clocked("quick-list").await;
    let (_, plain) = c.w.thread(None, "Tidy the README").await;
    let first = ask(&mut c.w.ana, "What is stuck?", "Billing · Work board").await;
    c.at(HOUR);
    let second = ask(&mut c.w.ana, "Who leads Billing?", "Nodes · 3 online").await;
    let bens = ask(&mut c.w.ben, "What changed today?", "Inbox").await;

    // Newest first; Ben's chat and the plain thread are not in Ana's list.
    let both = [s(&second["id"]), s(&first["id"])];
    assert_eq!(quick_ids(&mut c.w.ana).await, both);
    assert_eq!(quick_ids(&mut c.w.ben).await, [s(&bens["id"])]);
    // The thread list leaves quick chats out.
    let plain = s(&plain["thread"]["id"]);
    assert_eq!(thread_ids(&mut c.w.ana).await, [plain]);

    // The first closes 24 h after its message: out of the list at once.
    c.at(24 * HOUR);
    assert_eq!(quick_ids(&mut c.w.ana).await, [s(&second["id"])]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_quick_chat_closes_24_h_after_its_last_message() {
    let mut c = clocked("quick-close").await;
    let t = ask(&mut c.w.ana, "What is stuck?", "Billing · Work board").await;
    let (space, id) = (s(&t["space"]), s(&t["id"]));
    let path = format!("/s/{space}/threads/{id}");

    // A follow-up at 10 h moves the expiry to 34 h.
    c.at(10 * HOUR);
    let more = json!({"text": "And BIL-220?"});
    let post = format!("{path}/messages");
    let v = c.w.ana.ok("POST", &post, Some(more)).await;
    assert_eq!(v["thread"]["expires"], json!(T0 + 34 * HOUR));

    // At 30 h it is open, and the sweep leaves it.
    c.at(30 * HOUR);
    assert!(c.sweep().await.is_empty());
    assert_eq!(quick_ids(&mut c.w.ana).await, std::slice::from_ref(&id));

    // At 34 h its time is up, but its run still waits: it stays until the
    // run ends.
    c.at(34 * HOUR);
    assert!(quick_ids(&mut c.w.ana).await.is_empty());
    assert!(c.sweep().await.is_empty());
    c.w.ana.ok("GET", &path, None).await;

    // Stopped, the sweep closes it, with its messages, its run and the files
    // of its checkpoints (docs/design/step-files.md).
    let spaces = c.w.core.spaces.clone();
    let bucket = spaces.bucket();
    let files = format!("files/{space}/{id}/");
    let other = format!("files/{space}/another/p1");
    for k in [&format!("{files}p1"), &other] {
        bucket.put(k, b"a piece", Cond::IfAbsent).await.unwrap();
    }
    let v = c.w.ana.ok("POST", &format!("{path}/stop"), None).await;
    assert_eq!(v["run"]["state"], "stopped");
    let run = s(&v["run"]["id"]);
    let mut commands: Vec<_> = (0..501)
        .map(|n| {
            ether_data::model::put_cmd(&Message {
                id: format!("extra-message-{n:04}"),
                thread: id.clone(),
                author: AuthorKind::Person,
                author_id: c.w.ana_id.clone(),
                author_name: "Ana".into(),
                body: format!("older chat message {n}"),
                from: None,
                client_id: None,
                created: 50,
                tools: Vec::new(),
            })
        })
        .collect();
    commands.push(ether_data::model::put_cmd(&ThreadEvent {
        id: "quick-event".into(),
        thread: id.clone(),
        who: c.w.ana_id.clone(),
        at: 50,
        field: "note".into(),
        run: None,
        worker: None,
        added: Vec::new(),
        removed: Vec::new(),
    }));
    commands.extend((0..501).map(|n| {
        ether_data::model::put_cmd(&InboxItem {
            id: format!("quick-inbox-{n:04}"),
            space: space.clone(),
            kind: InboxKind::Question,
            project: None,
            thread: Some(id.clone()),
            run: Some(run.clone()),
            agent: None,
            person: Some(c.w.ana_id.clone()),
            title: format!("Question {n}"),
            body: "Answer this".into(),
            options: Vec::new(),
            answer: None,
            resolved: None,
            snoozed_until: None,
            created: 50,
            effect: None,
            about: None,
            asker: None,
            pushed: None,
            resolved_by_pr: None,
        })
    }));
    spaces
        .write(
            &space,
            Cmd::Batch {
                cmds: commands,
                effects: Vec::new(),
            },
        )
        .await
        .unwrap();
    assert_eq!(c.sweep().await, std::slice::from_ref(&id));
    let (st, _) = c.w.ana.send("GET", &path, None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let events = spaces
        .every::<ThreadEvent>(&space, Some(&id))
        .await
        .unwrap();
    assert!(events.is_empty(), "{events:?}");
    let msgs = spaces.every::<Message>(&space, Some(&id)).await.unwrap();
    assert!(msgs.is_empty(), "{msgs:?}");
    let inbox = spaces
        .every::<InboxItem>(&space, None)
        .await
        .unwrap()
        .into_iter()
        .filter(|item| item.thread.as_deref() == Some(&id))
        .collect::<Vec<_>>();
    assert!(inbox.is_empty(), "{inbox:?}");
    let run = spaces.get::<Run>(&space, &run).await.unwrap();
    assert!(run.is_none());
    assert!(bucket.list(&files).await.unwrap().is_empty());
    assert!(bucket.get(&other).await.unwrap().is_some());
    // A sweep again finds nothing more.
    assert!(c.sweep().await.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn keep_as_thread_clears_the_flag_and_the_expiry() {
    let mut c = clocked("quick-keep").await;
    let page = "Billing · Work list · BIL-220 selected";
    let t = ask(&mut c.w.ana, "Why does the payouts test flake?", page).await;
    let (space, id) = (s(&t["space"]), s(&t["id"]));
    let keep = format!("/quick/{id}/keep");

    // Only its person keeps it: Ben does not find it in his space.
    let (st, v) = c.w.ben.send("POST", &keep, None).await;
    assert_eq!(st, StatusCode::NOT_FOUND, "{v}");

    let v = c.w.ana.ok("POST", &keep, None).await;
    assert_eq!(v["thread"]["quick"], false);
    assert_eq!(v["thread"]["expires"], Value::Null);
    // The page stays with it.
    assert_eq!(v["thread"]["context"], page);
    assert!(quick_ids(&mut c.w.ana).await.is_empty());
    assert_eq!(thread_ids(&mut c.w.ana).await, std::slice::from_ref(&id));
    // A second keep changes nothing.
    let again = c.w.ana.ok("POST", &keep, None).await;
    assert_eq!(again["thread"]["quick"], false);

    // A message later sets no expiry, and no sweep closes it.
    let path = format!("/s/{space}/threads/{id}");
    c.at(HOUR);
    let post = format!("{path}/messages");
    let thanks = json!({"text": "Thanks"});
    let v = c.w.ana.ok("POST", &post, Some(thanks)).await;
    assert_eq!(v["thread"]["expires"], Value::Null);
    c.w.ana.ok("POST", &format!("{path}/stop"), None).await;
    c.at(30 * 24 * HOUR - HOUR);
    assert!(c.sweep().await.is_empty());
    c.w.ana.ok("GET", &path, None).await;
}
