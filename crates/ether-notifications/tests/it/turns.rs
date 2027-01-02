//! The end of a turn, and a command with no output. No item of the Inbox is
//! there: what ends the turn writes a notice.

use axum::http::StatusCode;
use ether_api::local::LATE_MS;
use ether_data::model::DEPLOYMENT;
use ether_data::notice::Notice;
use ether_data::tool_types::{CardState, ToolCard};
use ether_data::types::{
    ActsAs, AuthorKind, InboxItem, InboxKind, Message, QuietCommand, Run, RunState, Session,
    Thread, ThreadState,
};
use ether_notifications::DELAY_MS;
use ether_notifications::testing::item as an_item;
use serde_json::{Value, json};

use crate::world::World;

/// The end of a turn in the team space, as the runner leaves it. A test
/// changes a part of it.
struct Turn {
    thread: Thread,
    run: Run,
    said: Vec<Message>,
}

fn message(thread: &str, author: AuthorKind, who: &str, body: &str, created: u64) -> Message {
    Message {
        id: format!("m-{created}"),
        thread: thread.into(),
        author,
        author_id: who.into(),
        author_name: who.into(),
        body: body.into(),
        from: None,
        client_id: None,
        created,
        tools: vec![],
    }
}

impl World {
    fn turn(&self, name: &str) -> Turn {
        let id = format!("th-{name}");
        let thread = Thread {
            id: id.clone(),
            space: self.team.clone(),
            project: None,
            repos: vec![],
            title: format!("Work {name}"),
            past_titles: Vec::new(),
            note: String::new(),
            tags: vec![],
            agent_tags: vec![],
            rejected_agent_tags: vec![],
            links: vec![],
            created_by: self.ana_is.id.clone(),
            worker: "Assistant".into(),
            state: ThreadState::Done,
            run: Some(format!("run-{name}")),
            work_item: None,
            prs: vec![],
            created: self.now - 9000,
            updated: self.now,
            source: None,
            quick: false,
            expires: None,
            context: None,
            agent: None,
            imported: None,
            local: None,
            from_chat: false,
            helper: None,
        };
        let acts_as = ActsAs::Owner {
            person: self.ana_is.id.clone(),
        };
        let run = Run {
            state: RunState::Done,
            starter: Some(self.ana_is.id.clone()),
            ..Run::queued(
                format!("run-{name}"),
                &thread,
                acts_as,
                "Assistant".into(),
                "be".into(),
                "m".into(),
                self.now - 9000,
            )
        };
        let said = vec![
            message(
                &id,
                AuthorKind::Person,
                &self.ana_is.id,
                "Fix it",
                self.now - 9000,
            ),
            message(
                &id,
                AuthorKind::Agent,
                "a",
                "I look at it.",
                self.now - 5000,
            ),
            message(
                &id,
                AuthorKind::Agent,
                "a",
                "\n## The **fix** is in `app.rs`\n\nMore words.",
                self.now - 10,
            ),
        ];
        Turn { thread, run, said }
    }

    /// Writes the turn and its notice. Returns the tag of the notification.
    async fn ends(&self, t: &Turn) -> String {
        let sp = &self.core.spaces;
        sp.put(&self.team, &t.thread).await.unwrap();
        sp.put(&self.team, &t.run).await.unwrap();
        for m in &t.said {
            sp.put(&self.team, m).await.unwrap();
        }
        let n = Notice::of_run(&t.run, self.now).unwrap();
        sp.put(&self.team, &n).await.unwrap();
        n.id
    }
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

#[tokio::test(flavor = "multi_thread")]
async fn a_device_says_whether_it_wants_the_end_of_a_turn() {
    let mut w = World::new("notifications-switch").await;
    let yes = json!({"finished": true});
    let (s, _) = w.ana.send("PATCH", "/me/push", Some(yes.clone())).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "the notifications are off");
    w.on().await;
    // Off by default, also for a device from before the switch.
    let me = w.ana.ok("GET", "/me/push", None).await;
    assert_eq!(me["finished"], false);
    let sp = &w.core.spaces;
    let mut old = sp.every::<Session>(DEPLOYMENT, None).await.unwrap();
    let old = old.pop().unwrap().push.unwrap();
    let mut old = serde_json::to_value(old).unwrap();
    old.as_object_mut().unwrap().remove("finished");
    let old: ether_data::types::PushTo = serde_json::from_value(old).unwrap();
    assert!(!old.finished);
    w.ends(&w.turn("a")).await;
    w.tick(DELAY_MS).await;
    assert!(w.got("ana").is_empty());
    assert_eq!(w.waiting().await, [], "nothing stays behind");

    // It needs no new address, and a new address keeps it.
    w.ana.ok("PATCH", "/me/push", Some(yes)).await;
    let new = w.service.phone("ana2");
    w.ana.ok("PUT", "/me/push", Some(new)).await;
    let me = w.ana.ok("GET", "/me/push", None).await;
    assert_eq!(me["finished"], true);
    let tag = w.ends(&w.turn("b")).await;
    w.tick(DELAY_MS).await;
    assert_eq!(w.got("ana2"), [tag]);

    w.ana
        .ok("PATCH", "/me/push", Some(json!({"finished": false})))
        .await;
    w.ends(&w.turn("c")).await;
    w.tick(DELAY_MS).await;
    assert_eq!(w.got("ana2").len(), 1);
    // The things that need the person still come.
    w.item("i", Some(&w.ana_is.id), w.now).await;
    w.tick(DELAY_MS).await;
    assert_eq!(w.got("ana2").len(), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_end_of_a_turn_goes_once_to_the_person_who_started_it() {
    let mut w = World::new("notifications-end").await;
    w.on_with_ends().await;
    let tag = w.ends(&w.turn("a")).await;
    w.tick(DELAY_MS - 1).await;
    assert!(w.got("ana").is_empty());
    w.service.answers("ana", 503);
    w.tick(DELAY_MS).await;
    w.service.answers("ana", 201);
    w.tick(DELAY_MS + 60_000).await;
    w.tick(DELAY_MS + 120_000).await;
    assert_eq!(w.got("ana"), [tag]);
    assert!(w.got("ben").is_empty());
    // The mark is in the space: a new leader finds nothing to send.
    assert_eq!(w.waiting().await, []);

    let n = w.service.got("ana")[0].clone();
    assert_eq!(n["title"], "Work a");
    assert_eq!(n["body"], "The fix is in app.rs");
    let page = format!("https://ether.example/threads/{}/th-a", w.team);
    assert_eq!(n["navigate"], page);
    assert_eq!(n.get("app_badge"), None);
    let sp = &w.core.spaces;
    let inbox = sp.first::<InboxItem>(&w.team, None).await.unwrap();
    assert!(inbox.is_empty());

    // Ben wrote in Ana's thread: this turn is his.
    let mut t = w.turn("b");
    t.run.starter = Some(w.ben_is.id.clone());
    let tag = w.ends(&t).await;
    // One that is too old never goes.
    let mut late = w.turn("late");
    late.thread.updated -= 1;
    w.ends(&late).await;
    let mut n = Notice::of_run(&late.run, w.now - LATE_MS).unwrap();
    n.at = w.now - LATE_MS;
    sp.put(&w.team, &n).await.unwrap();
    w.tick(DELAY_MS).await;
    assert_eq!(w.got("ben"), [tag]);
    assert_eq!(w.got("ana").len(), 1);
    assert_eq!(w.waiting().await, []);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_end_that_is_no_news_goes_to_nobody() {
    let mut w = World::new("notifications-no-news").await;
    w.on_with_ends().await;
    let (now, ana) = (w.now, w.ana_is.id.clone());

    let mut t = w.turn("answered");
    t.said.push(message(
        "th-answered",
        AuthorKind::Person,
        &ana,
        "Thanks",
        now + 1,
    ));
    w.ends(&t).await;
    let mut t = w.turn("new-run");
    t.thread.run = Some("run-2".into());
    w.ends(&t).await;
    for (name, state) in [
        ("stopped", RunState::Stopped),
        ("failed", RunState::Failed),
        ("again", RunState::Queued),
    ] {
        let mut t = w.turn(name);
        t.run.state = state;
        w.ends(&t).await;
    }
    let mut t = w.turn("stop-asked");
    t.run.stop_requested = true;
    w.ends(&t).await;
    // A project that is gone, or that the person left.
    let mut t = w.turn("no-project");
    t.thread.project = Some("p-gone".into());
    w.ends(&t).await;
    w.ends(&w.turn("deleted")).await;
    let sp = &w.core.spaces;
    sp.delete::<Thread>(&w.team, "th-deleted").await.unwrap();

    w.tick(DELAY_MS).await;
    assert_eq!(w.got("ana"), [""; 0]);
    assert_eq!(w.waiting().await, []);
}

/// Something that already tells the person: one notification, not two.
#[tokio::test(flavor = "multi_thread")]
async fn an_end_with_another_notification_is_not_told_twice() {
    let mut w = World::new("notifications-twice").await;
    w.on_with_ends().await;
    let (now, ana, team) = (w.now, w.ana_is.id.clone(), w.team.clone());
    let item = |id: &str, kind, run: &str, resolved| InboxItem {
        kind,
        run: Some(run.into()),
        resolved,
        ..an_item(&team, id, Some(&ana), now)
    };
    w.ends(&w.turn("review")).await;
    w.put(&item("review", InboxKind::Review, "run-review", None))
        .await;
    w.ends(&w.turn("asks")).await;
    w.put(&item("asks", InboxKind::Question, "run-asks", None))
        .await;
    w.ends(&w.turn("problem")).await;
    w.put(&item("problem", InboxKind::Problem, "run-problem", None))
        .await;
    w.ends(&w.turn("card")).await;
    w.put(&card(&team, "th-card", "run-card", &ana, now)).await;
    // A question that was answered in the turn holds nothing back, and so
    // does the warning of a budget.
    let one = w.ends(&w.turn("answered")).await;
    w.put(&item(
        "answered",
        InboxKind::Question,
        "run-answered",
        Some(now - 50),
    ))
    .await;
    w.put(&item("budget", InboxKind::Budget, "run-answered", None))
        .await;
    // The PR opens later: the end waits for its item.
    w.ends(&w.turn("ships")).await;
    w.inbox.ask_pr(&team, "run-ships", Some(&ana));

    w.tick(DELAY_MS).await;
    let mut got = w.got("ana");
    got.sort();
    let mut want = vec!["asks", "budget", "card", "problem", "review", one.as_str()];
    want.sort();
    assert_eq!(got, want);
    let left = w.waiting().await;
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].thread, "th-ships");
    w.inbox.open_pr(&team, "run-ships");
    w.put(&item("pr", InboxKind::Review, "run-ships", None))
        .await;
    w.tick(DELAY_MS + 1).await;
    assert_eq!(w.got("ana").len(), 7);
    assert_eq!(w.got("ana")[6], "pr");
    assert_eq!(w.waiting().await, []);
}

/// A command with no output, also for a device that does not want the end of
/// a turn.
#[tokio::test(flavor = "multi_thread")]
async fn a_command_with_no_output_goes_out_while_it_still_runs() {
    let mut w = World::new("notifications-quiet").await;
    w.on().await;
    for id in ["a", "ended", "stopped"] {
        let mut t = w.turn(id);
        t.run.state = RunState::Running;
        t.run.quiet = Some(QuietCommand {
            call: "c1".into(),
            command: "npm run dev".into(),
            since: w.now - 600_000,
        });
        w.put(&Notice::of_quiet(&t.run, w.ana_is.id.clone(), "c1", w.now))
            .await;
        match id {
            "ended" => t.run.quiet = None,
            "stopped" => t.run.stop_requested = true,
            _ => {}
        }
        w.put(&t.thread).await;
        w.put(&t.run).await;
        w.tick(DELAY_MS).await;
        // Only the first one is news.
        assert_eq!(w.got("ana").len(), 1, "{id}");
        assert_eq!(w.waiting().await, []);
    }
    let n = w.service.got("ana")[0].clone();
    assert_eq!(n["title"], "Still runs · Work a");
    assert_eq!(n["body"], "No output for 10 minutes: npm run dev");
}
