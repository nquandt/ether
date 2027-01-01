//! The notifications with what writes a notice: a local session (`ether chat`)
//! and a run. And with what a node does around them: its loop, the list of the
//! devices, a sign-out. The rest is in the tests of `ether-notifications`, which
//! gives the fake push service too.

use std::time::Duration;

use ether::Node;
use ether_data::model::DEPLOYMENT;
use ether_data::notice::Notice;
use ether_data::tool_types::{CardState, ToolCard};
use ether_data::types::{InboxItem, Person, Run, Thread};
use ether_notifications::DELAY_MS;
use ether_notifications::testing::{FakeService, item};
use ether_runs::start_run_once;
use ether_testkit::{Client, membership, person, until};
use ether_trust::{ManualWall, OwnerKey};
use serde_json::{Value, json};
use tempfile::TempDir;

use crate::test_node;

const T0: u64 = 1_800_000_000;

struct World {
    _tmp: TempDir,
    node: Node,
    service: FakeService,
    ana: Client,
    ben: Client,
    ana_id: String,
    team: String,
}

impl World {
    /// The leader looks only when the test wants it.
    async fn new(name: &str) -> World {
        World::with(name, false).await
    }

    /// `name`: one that no other test has. `sends`: the node sends by itself.
    async fn with(name: &str, sends: bool) -> World {
        let tmp = TempDir::new().unwrap();
        let dir = tmp.path().join(name);
        let member = membership(&OwnerKey::generate(), &dir, "dep-notifications", name);
        let mut cfg = test_node::config(tmp.path().join("referee"), vec!["default".into()]);
        cfg.slots = 0;
        cfg.scheduler = sends;
        // The loop of the node goes round this often.
        cfg.pr_poll_ms = 50;
        let node = Node::start(&dir, &cfg, Some(member), ManualWall::new(T0))
            .await
            .expect("node starts");
        let ana = person(&node.app().core, "Ana", true).await;
        let ben = person(&node.app().core, "Ben", false).await;
        let base = format!("http://{}/api/v1", node.http());
        node.app().notifications.allow_any_service();
        World {
            _tmp: tmp,
            service: FakeService::start().await,
            team: node.app().deployment().await.unwrap().unwrap().team_space,
            node,
            ana_id: ana.id.clone(),
            ana: Client::new(&base).signed_in(&ana),
            ben: Client::new(&base).signed_in(&ben),
        }
    }

    /// Both people turn the notifications on, also for the end of a turn.
    async fn on_with_ends(&mut self) {
        let yes = json!({"finished": true});
        for (c, name) in [(&mut self.ana, "ana"), (&mut self.ben, "ben")] {
            let on = self.service.phone(name);
            c.ok("PUT", "/me/push", Some(on)).await;
            c.ok("PATCH", "/me/push", Some(yes.clone())).await;
        }
    }

    /// The leader looks at `now`.
    async fn tick(&self, now: u64) {
        self.node.app().notifications.tick(now).await.unwrap();
    }

    fn got(&self, name: &str) -> Vec<String> {
        self.service.tags(name)
    }

    /// The notices that wait in a space.
    async fn waiting(&self, space: &str) -> Vec<Notice> {
        self.node.app().spaces.first(space, None).await.unwrap()
    }
}

/// The loop of the node calls the sender: an item goes out with no more help.
#[tokio::test(flavor = "multi_thread")]
async fn a_node_sends_by_itself() {
    let mut w = World::with("notifications-loop", true).await;
    w.on_with_ends().await;
    let now = w.node.app().now();
    let i = item(&w.team, "by-itself", None, now);
    w.node.app().inbox(i).await.unwrap();
    // The item is due at once.
    w.node.app().set_clock(move || now + DELAY_MS);
    until("both people have it", async || {
        w.got("ana") == ["by-itself"] && w.got("ben") == ["by-itself"]
    })
    .await;
    w.node.stop().await;
}

/// A wake of the runs sends what is due: nobody waits for the next turn of the
/// interval, which is an hour here.
#[tokio::test(flavor = "multi_thread")]
async fn a_wake_of_the_runs_sends_what_is_due() {
    let mut w = World::new("notifications-wake").await;
    w.on_with_ends().await;
    let app = w.node.app().clone();
    let now = app.now();
    app.set_clock(move || now + DELAY_MS);
    app.inbox(item(&w.team, "first", None, now)).await.unwrap();
    let hour = Duration::from_secs(3600);
    let mut ticks = ether::ticks::of(&app, true, hour);
    ticks.retain(|t| t.name == "notifications");
    ticks[0].every = hour;
    let (stop, stopped) = tokio::sync::watch::channel(false);
    let running = tokio::spawn(ether::ticks::run(ticks, stopped));
    until("the turn of the start", async || {
        w.got("ana") == ["first"] && w.got("ben") == ["first"]
    })
    .await;
    app.inbox(item(&w.team, "second", None, now)).await.unwrap();
    app.wake_runs.notify_one();
    until("the turn of the wake", async || {
        w.got("ana") == ["first", "second"] && w.got("ben") == ["first", "second"]
    })
    .await;
    stop.send_replace(true);
    running.await.unwrap();
    w.node.stop().await;
}

/// A node that stops while a push service has not answered yet waits for the
/// answer, and writes that the item went out. So nobody gets it again after the
/// next start.
#[tokio::test(flavor = "multi_thread")]
async fn a_stop_during_a_send_marks_what_went_out() {
    let mut w = World::new("notifications-stop").await;
    w.on_with_ends().await;
    let app = w.node.app().clone();
    let now = app.now();
    app.set_clock(move || now + DELAY_MS);
    w.service.holds("ana", true);
    app.inbox(item(&w.team, "at-the-stop", None, now))
        .await
        .unwrap();
    let mut ticks = ether::ticks::of(&app, true, Duration::from_secs(3600));
    ticks.retain(|t| t.name == "notifications");
    let (stop, stopped) = tokio::sync::watch::channel(false);
    let running = tokio::spawn(ether::ticks::run(ticks, stopped));
    until("the item is on its way", async || {
        w.got("ana") == ["at-the-stop"] && w.got("ben") == ["at-the-stop"]
    })
    .await;
    stop.send_replace(true);
    w.service.holds("ana", false);
    running.await.unwrap();
    let i: InboxItem = app
        .spaces
        .get(&w.team, "at-the-stop")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(i.pushed, Some(now + DELAY_MS));
    w.node.stop().await;
}

/// The list of the devices says which one takes notifications, and a sign-out
/// ends them.
#[tokio::test(flavor = "multi_thread")]
async fn the_devices_and_a_sign_out_know_the_notifications() {
    let mut w = World::new("notifications-devices").await;
    let devices = w.ana.ok("GET", "/me/devices", None).await;
    assert_eq!(devices[0]["notifications"], false);
    w.on_with_ends().await;
    let devices = w.ana.ok("GET", "/me/devices", None).await;
    assert_eq!(devices[0]["notifications"], true);

    w.ben.ok("POST", "/sign-out", None).await;
    let now = w.node.app().now();
    let i = item(&w.team, "a", None, now);
    w.node.app().inbox(i).await.unwrap();
    w.tick(now + DELAY_MS).await;
    assert_eq!(w.got("ana"), ["a"]);
    assert!(w.got("ben").is_empty());
    w.node.stop().await;
}

/// Only a message of a person starts a turn that has a notice.
#[tokio::test(flavor = "multi_thread")]
async fn a_schedule_a_trigger_and_a_helper_tell_nobody() {
    let mut w = World::new("notifications-schedule").await;
    let be = json!({"name": "Echo", "kind": "echo", "models": ["echo"], "default_model": "echo"});
    let be = w.ana.ok("POST", "/backends", Some(be)).await;
    let new = json!({"text": "Hello", "backend": be["id"]});
    let v = w.ana.ok("POST", "/threads", Some(new)).await;
    let (space, id) = (
        v["thread"]["space"].as_str().unwrap().to_string(),
        v["thread"]["id"].as_str().unwrap().to_string(),
    );
    let app = w.node.app();
    let sp = &app.spaces;
    let first = v["run"]["id"].as_str().map(String::from);
    let first = match first {
        Some(r) => r,
        None => {
            let t = sp.get::<Thread>(&space, &id).await.unwrap().unwrap();
            t.run.unwrap()
        }
    };
    let mut run = sp.get::<Run>(&space, &first).await.unwrap().unwrap();
    assert_eq!(run.starter.as_ref(), Some(&w.ana_id));
    assert!(Notice::of_run(&run, 1).is_some());
    run.helper = Some("th-parent".into());
    assert_eq!(Notice::of_run(&run, 1), None);

    // As a schedule and a trigger start it.
    let ana = sp.get::<Person>(DEPLOYMENT, &w.ana_id).await.unwrap();
    let key = "run-fired".to_string();
    let run = start_run_once(app, ana.as_ref(), &space, &id, key)
        .await
        .unwrap();
    assert_eq!(run.starter, None);
    assert_eq!(Notice::of_run(&run, 1), None);
    w.node.stop().await;
}

fn card(space: &str, thread: &str, run: &str, person: &str, created: u64) -> ToolCard {
    ToolCard {
        id: "card".into(),
        space: space.into(),
        thread: thread.into(),
        run: Some(run.into()),
        person: person.into(),
        tool: "make_thread".into(),
        tool_version: 1,
        label: None,
        title: "Make a thread".into(),
        lines: vec![],
        action: Value::Null,
        state: CardState::Waiting,
        result: None,
        link: None,
        created,
        decided: None,
        version: 0,
        pushed: None,
    }
}

// ---- A local session (`ether chat`) ----

/// The terminal of Ana's local session.
struct Terminal {
    space: String,
    thread: String,
    conn: u64,
}

impl World {
    /// The notifications are on, and there is a model for a session. Gives
    /// Ana's own space.
    async fn live(&mut self) -> String {
        self.on_with_ends().await;
        let be =
            json!({"name": "Echo", "kind": "echo", "models": ["echo"], "default_model": "echo"});
        self.ana.ok("POST", "/backends", Some(be)).await;
        // The node holds the space all the time.
        let here = self.node.app().node_id.clone();
        let path = format!("/me/space-nodes/{here}");
        self.ana.ok("PUT", &path, None).await;
        self.node.sync_people().await.unwrap();
        let me = self.ana.ok("GET", "/me", None).await;
        me["person"]["space"].as_str().unwrap().into()
    }

    async fn terminal(&mut self, key: &str, control: bool) -> Terminal {
        let me = self.ana.ok("GET", "/me", None).await;
        let space = me["person"]["space"].as_str().unwrap().to_string();
        let b = json!({"key": key, "text": "Look at the printer", "computer": "box",
            "folder": "/w", "control": control});
        let v = self
            .ana
            .ok("POST", &format!("/s/{space}/local"), Some(b))
            .await;
        Terminal {
            space,
            thread: v["thread"].as_str().unwrap().into(),
            conn: v["conn"].as_u64().unwrap(),
        }
    }

    async fn tells(&mut self, t: &Terminal, mut b: Value) {
        b["conn"] = t.conn.into();
        let path = format!("/s/{}/local/{}/events", t.space, t.thread);
        self.ana.ok("POST", &path, Some(b)).await;
    }

    /// The leader looks when the newest notice of the space is due. Returns
    /// what Ana's phone got since `had`.
    async fn due(&self, space: &str, had: usize) -> Vec<Value> {
        let at = self.waiting(space).await.iter().map(|n| n.at).max();
        let at = at.expect("a notice waits");
        self.tick(at + DELAY_MS - 1).await;
        assert_eq!(self.got("ana").len(), had, "it waits a moment");
        self.tick(at + DELAY_MS).await;
        self.service.got("ana")[had..].to_vec()
    }
}

fn question(id: &str) -> Value {
    json!({"working": true, "question": {"id": id,
        "text": "The agent wants to run a command:\nmake", "options": ["Yes", "No"]}})
}

#[tokio::test(flavor = "multi_thread")]
async fn a_question_in_a_terminal_goes_out_once() {
    let mut w = World::new("notifications-question").await;
    let space = w.live().await;
    // Without the switch: the agent waits for the person.
    w.ana
        .ok("PATCH", "/me/push", Some(json!({"finished": false})))
        .await;
    let t = w.terminal("s-1", true).await;
    w.tells(&t, question("q-1")).await;
    let got = w.due(&space, 0).await;
    assert_eq!(got.len(), 1);
    assert_eq!(got[0]["title"], "Asks you · Look at the printer");
    assert_eq!(got[0]["body"], "The agent wants to run a command:\nmake");
    let page = format!("https://ether.example/threads/{space}/{}", t.thread);
    assert_eq!(got[0]["navigate"], page);
    assert_eq!(got[0].get("app_badge"), None);
    assert!(w.got("ben").is_empty());

    // The same request again, and the same question after a reconnect.
    w.tells(&t, question("q-1")).await;
    assert_eq!(w.waiting(&space).await, []);
    let t = w.terminal("s-1", true).await;
    w.tells(&t, question("q-1")).await;
    assert_eq!(w.waiting(&space).await, []);

    // Answered in time.
    w.tells(&t, question("q-2")).await;
    w.tells(&t, json!({"working": true, "question": null}))
        .await;
    assert_eq!(w.due(&space, 1).await, [Value::Null; 0]);
    assert_eq!(w.waiting(&space).await, []);

    // The terminal ended the session.
    w.tells(&t, question("q-3")).await;
    w.tells(&t, json!({"closed": true})).await;
    assert_eq!(w.due(&space, 1).await, [Value::Null; 0]);
    assert_eq!(w.waiting(&space).await, []);

    // A session that takes nothing from the web app: its agent waits too.
    let t = w.terminal("s-2", false).await;
    w.tells(&t, question("q-4")).await;
    assert_eq!(w.due(&space, 1).await.len(), 1);
    w.node.stop().await;
}

/// A terminal that is lost cannot take the answer: its question waits until
/// it is back.
#[tokio::test(flavor = "multi_thread")]
async fn a_question_of_a_lost_terminal_waits() {
    let mut w = World::new("notifications-lost").await;
    let space = w.live().await;
    let t = w.terminal("s-1", true).await;
    w.tells(&t, question("q-1")).await;
    let at = w.waiting(&space).await[0].at;
    let lost = at + 10 * 60_000;
    w.tick(lost).await;
    assert!(w.got("ana").is_empty());
    assert_eq!(w.waiting(&space).await.len(), 1);
    // The terminal tells the same again.
    w.tells(&t, question("q-1")).await;
    let seen = w.waiting(&space).await;
    assert_eq!(seen.len(), 1, "no second one");
    w.tick(at + DELAY_MS).await;
    assert_eq!(w.got("ana"), [seen[0].id.clone()]);
    w.node.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_turn_in_a_terminal_ends_with_one_notification() {
    let mut w = World::new("notifications-turn").await;
    let space = w.live().await;
    let t = w.terminal("s-1", true).await;
    let says = |id: &str, role: &str, text: &str| json!({"id": id, "role": role, "text": text});
    let end = |turn: &str, messages: Value| json!({"messages": messages, "ended": turn});
    let turn = json!([
        says("1", "person", "Look at the printer"),
        says("2", "agent", "- The **driver** is wrong")
    ]);
    w.tells(&t, json!({"working": true})).await;
    w.tells(&t, end("e-1", turn)).await;
    let got = w.due(&space, 0).await;
    assert_eq!(got.len(), 1);
    assert_eq!(got[0]["title"], "Look at the printer");
    assert_eq!(got[0]["body"], "The driver is wrong");
    let inbox = w.ana.ok("GET", "/inbox", None).await;
    assert_eq!(inbox, json!([]), "it makes no item");
    // The sign of life says the same end again.
    w.tells(&t, end("e-1", json!([]))).await;
    assert_eq!(w.waiting(&space).await, []);
    // The person stopped it: the terminal tells no new end.
    w.tells(&t, json!({"working": true, "ended": "e-1"})).await;
    w.tells(&t, json!({"working": false, "ended": "e-1"})).await;
    assert_eq!(w.waiting(&space).await, []);

    // What came in the 10 seconds after the end.
    for (turn, after) in [
        ("e-2", json!({"working": true})),
        ("e-3", question("q-1")),
        ("e-4", json!({"messages": [says("9", "person", "Thanks")]})),
        ("e-5", json!({"closed": true})),
    ] {
        w.tells(&t, end(turn, json!([]))).await;
        w.tells(&t, after).await;
        let had = w.got("ana").len();
        let got = w.due(&space, had).await;
        // The question itself goes out.
        assert_eq!(got.len(), usize::from(turn == "e-3"), "{turn}: {got:?}");
        assert_eq!(w.waiting(&space).await, [], "{turn}");
    }

    // A card of this turn that waits: only that goes out. In a later turn it
    // holds nothing back.
    let t = w.terminal("s-1", true).await;
    let said = json!([says("20", "person", "Add a project")]);
    w.tells(&t, json!({"working": true, "messages": said}))
        .await;
    let sp = &w.node.app().spaces;
    let thread = sp.get::<Thread>(&space, &t.thread).await.unwrap().unwrap();
    let now = ether_data::util::now_ms();
    let c = card(&space, &t.thread, &thread.run.unwrap(), &w.ana_id, now);
    sp.put(&space, &c).await.unwrap();
    w.tells(&t, end("e-6", json!([]))).await;
    let had = w.got("ana").len();
    let at = w.waiting(&space).await[0].at;
    w.tick(at + DELAY_MS).await;
    assert_eq!(w.got("ana")[had..], ["card"]);
    assert_eq!(w.waiting(&space).await, []);
    let said = json!([says("21", "person", "Hello"), says("22", "agent", "Hi")]);
    w.tells(&t, end("e-7", said)).await;
    assert_eq!(w.due(&space, had + 1).await[0]["body"], "Hi");

    // The switch is off.
    w.ana
        .ok("PATCH", "/me/push", Some(json!({"finished": false})))
        .await;
    w.tells(&t, end("e-8", json!([]))).await;
    let had = w.got("ana").len();
    assert_eq!(w.due(&space, had).await, [Value::Null; 0]);
    w.node.stop().await;
}
