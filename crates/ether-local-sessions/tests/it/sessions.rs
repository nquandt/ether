//! The thread of a session: who reaches it, and what it keeps.

use std::io::Write;
use std::sync::atomic::Ordering;

use axum::http::StatusCode;
use ether_data::model::DEPLOYMENT;
use ether_data::notice::Notice;
use ether_data::types::{AuthorKind, Backend, Message, Person, RunState, Thread};
use ether_local_sessions::MAX_TEXT;
use ether_local_sessions::testing::backend;
use ether_testkit::Client;
use serde_json::{Value, json};

use crate::{Session, World};

async fn said(w: &World, s: &Session) -> Vec<Message> {
    let all = w
        .core
        .spaces
        .every::<Message>(&w.ben.space, Some(&s.thread));
    all.await.unwrap()
}

fn gzip(text: &[u8]) -> Vec<u8> {
    let mut z = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    z.write_all(text).unwrap();
    z.finish().unwrap()
}

#[tokio::test]
async fn a_start_is_a_thread_in_the_persons_own_space() {
    let w = World::new("local-start").await;
    let s = w.start("s-1").await;
    let t = w.thread(&s).await;
    assert_eq!((t.title.as_str(), &t.project), ("Look at my disk", &None));
    assert_eq!((&t.space, &t.created_by), (&w.ben.space, &w.ben.id));
    let l = t.local.unwrap();
    assert_eq!(
        (l.computer.as_str(), l.folder.as_str()),
        ("studio", "/work/shop")
    );
    assert!(l.open && l.control && !l.working);
    // No node takes the run.
    let r = w.run(&s).await;
    assert_eq!(r.state, RunState::Done);
    assert_eq!(
        (r.backend.as_str(), r.model.as_str()),
        ("local-start-one", "small")
    );

    // A key is needed, and has a limit.
    let at = format!("/s/{}/local", w.ben.space);
    for key in [String::new(), "k".repeat(101)] {
        let b = json!({"key": key, "text": "Hi", "computer": "c", "folder": "f"});
        let (s, _) = w.client(&w.ben).send("POST", &at, Some(b)).await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
    }
}

#[tokio::test]
async fn only_its_person_reaches_a_session() {
    let w = World::new("local-who").await;
    let s = w.start("s-1").await;
    w.events(
        &s,
        json!({"question": {"id": "q", "text": "?", "options": ["Yes"]}}),
    )
    .await;
    let at = format!("/s/{}/local", w.ben.space);
    let (at_s, conn) = (&s.at, s.conn);
    let start = json!({"key": "s-9", "text": "Hi", "computer": "c", "folder": "f"});
    let news = json!({"conn": conn, "messages": [{"id": "x", "role": "person", "text": "Hi"}]});
    let before = w.thread(&s).await;
    // Not the owner of the deployment, and nobody without a sign-in.
    let mut ana = w.client(&w.ana);
    let mut nobody = Client::direct(w.router.clone());
    for (method, path, body) in [
        ("GET", at.clone(), None),
        ("POST", at.clone(), Some(start)),
        ("POST", format!("{at_s}/events"), Some(news.clone())),
        (
            "POST",
            format!("{at_s}/call/{conn}/chat/completions"),
            Some(json!({})),
        ),
        ("GET", at_s.clone(), None),
        ("GET", format!("{at_s}/orders/{conn}"), None),
        ("POST", format!("{at_s}/session/{conn}"), Some(json!({}))),
        (
            "POST",
            format!("{at_s}/answer"),
            Some(json!({"question": "q", "answer": "Yes"})),
        ),
    ] {
        let (s, v) = ana.send(method, &path, body.clone()).await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{method} {path}: {v}");
        let (s, _) = nobody.send(method, &path, body).await;
        assert_eq!(s, StatusCode::UNAUTHORIZED, "{method} {path}");
    }
    assert_eq!(
        json!(w.thread(&s).await.local),
        json!(before.local),
        "nothing changed"
    );
    assert!(said(&w, &s).await.is_empty());
    assert!(w.gateway.opened().is_empty());

    // A thread that another person made is none in her space either.
    let mine = Thread {
        space: w.ana.space.clone(),
        ..before
    };
    w.core.spaces.put(&w.ana.space, &mine).await.unwrap();
    let path = format!("/s/{}/local/{}", w.ana.space, s.thread);
    assert_eq!(ana.send("GET", &path, None).await.0, StatusCode::NOT_FOUND);
    // A normal thread is no local session.
    let plain = Thread {
        id: "th-plain".into(),
        local: None,
        ..w.thread(&s).await
    };
    w.core.spaces.put(&w.ben.space, &plain).await.unwrap();
    let path = format!("{at}/th-plain/events");
    let (s, _) = w.client(&w.ben).send("POST", &path, Some(news)).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_second_terminal_ends_the_first_one() {
    let w = World::new("local-two").await;
    let one = w.start("s-1").await;
    let hello = |id| json!({"messages": [{"id": id, "role": "person", "text": id}]});
    w.events(&one, hello("first")).await;
    let two = w.start("s-1").await;
    assert_eq!((&two.thread, two.conn), (&one.thread, one.conn + 1));
    let (s, v) = w.events(&one, hello("late")).await;
    assert_eq!(
        (s, &v["code"]),
        (StatusCode::CONFLICT, &json!("taken_over"))
    );
    let path = format!("{}/session/{}", one.at, one.conn);
    let (s, _) = w.client(&w.ben).bytes("POST", &path, gzip(b"{}")).await;
    assert_eq!(s, StatusCode::CONFLICT);
    for path in ["orders/1", "call/1/chat/completions"] {
        let method = if path.starts_with('o') { "GET" } else { "POST" };
        let path = format!("{}/{path}", one.at);
        let (s, _) = w.client(&w.ben).send(method, &path, None).await;
        assert_eq!(s, StatusCode::CONFLICT, "{path}");
    }
    let (s, _) = w.events(&two, hello("second")).await;
    assert_eq!(s, StatusCode::OK);
    let all = said(&w, &two).await;
    let words: Vec<_> = all.iter().map(|m| m.body.as_str()).collect();
    assert_eq!(words, ["first", "second"]);
}

#[tokio::test]
async fn the_messages_are_kept_once_and_in_order() {
    let w = World::new("local-messages").await;
    let s = w.start("s-1").await;
    let long = "é".repeat(MAX_TEXT);
    let line = json!({"title": "Ran `sc query`", "failed": false, "output": "STOPPED"});
    let ask = json!({"id": "a", "role": "person", "text": "Why does it stop?"});
    let answer = json!({"id": "b", "role": "agent", "text": "The driver."});
    let mut with_tool = answer.clone();
    with_tool["tools"] = json!([line]);
    for messages in [
        json!([ask, answer]),
        // The same request again, and a tool call that came later.
        json!([ask, with_tool]),
        json!([{"id": "c", "role": "agent", "text": long}]),
    ] {
        let (st, v) = w.events(&s, json!({ "messages": messages })).await;
        assert_eq!(st, StatusCode::OK, "{v}");
    }
    let all = said(&w, &s).await;
    assert_eq!(all.len(), 3);
    assert_eq!(
        (
            &all[0].author,
            all[0].author_id.as_str(),
            all[0].body.as_str()
        ),
        (&AuthorKind::Person, w.ben.id.as_str(), "Why does it stop?")
    );
    assert_eq!(
        (&all[1].author, all[1].body.as_str()),
        (&AuthorKind::Agent, "The driver.")
    );
    assert_eq!(all[1].tools.len(), 1);
    assert!(all[2].body.ends_with("… (cut)") && all[2].body.len() < MAX_TEXT + 20);
    assert!(all.windows(2).all(|m| m[0].created < m[1].created));

    let many: Vec<_> = (0..51)
        .map(|n| json!({"id": n.to_string(), "role": "agent", "text": "x"}))
        .collect();
    let (st, _) = w.events(&s, json!({ "messages": many })).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(said(&w, &s).await.len(), 3);
}

/// A sign of life says what the agent does, and leaves the thread at its place
/// in the lists.
#[tokio::test]
async fn the_thread_shows_what_the_terminal_says() {
    let w = World::new("local-state").await;
    let s = w.start("s-1").await;
    let updated = w.thread(&s).await.updated;
    for (more, open, working, asleep) in [
        (json!({"working": true}), true, true, false),
        (json!({}), true, false, false),
        (json!({"working": true, "asleep": true}), true, false, true),
        (
            json!({"working": true, "asleep": true, "closed": true}),
            false,
            false,
            false,
        ),
    ] {
        w.events(&s, more.clone()).await;
        let t = w.thread(&s).await;
        assert_eq!(t.updated, updated);
        let l = t.local.unwrap();
        assert_eq!(
            (l.open, l.working, l.asleep),
            (open, working, asleep),
            "{more}"
        );
    }
    // The same key continues it.
    let again = w.start("s-1").await;
    assert_eq!(again.thread, s.thread);
    assert!(w.thread(&s).await.local.unwrap().open);
}

#[tokio::test]
async fn a_question_and_the_end_of_a_turn_are_told_once() {
    let w = World::new("local-notices").await;
    let s = w.start("s-1").await;
    let notices = async || {
        let all = w.core.spaces.every::<Notice>(&w.ben.space, None).await;
        all.unwrap().len()
    };
    let q = json!({"question": {"id": "q-1", "text": "Run it?", "options": ["Yes", "No"]}});
    for _ in 0..2 {
        w.events(&s, q.clone()).await;
        assert_eq!(notices().await, 1);
    }
    let l = w.thread(&s).await.local.unwrap();
    assert_eq!(l.question.unwrap().text, "Run it?");
    for (turn, all) in [("t-1", 2), ("t-1", 2), ("t-2", 3)] {
        w.events(&s, json!({ "ended": turn })).await;
        assert_eq!(notices().await, all);
        let l = w.thread(&s).await.local.unwrap();
        assert_eq!((l.ended.as_deref(), l.question), (Some(turn), None));
    }
    // A new terminal of the same session says the last one again.
    let again = w.start("s-1").await;
    w.events(&again, json!({"ended": "t-2"})).await;
    assert_eq!(notices().await, 3);
}

#[tokio::test]
async fn a_session_is_saved_to_go_on_elsewhere() {
    let w = World::new("local-saved").await;
    let s = w.start("s-1").await;
    let mut ben = w.client(&w.ben);
    let v = ben.ok("GET", &s.at, None).await;
    assert_eq!(v["session"], Value::Null);
    let path = format!("{}/session/{}", s.at, s.conn);
    let text = "{\"type\":\"session\"}\n";
    let (st, v) = ben.bytes("POST", &path, gzip(text.as_bytes())).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let v = ben.ok("GET", &s.at, None).await;
    assert_eq!(
        (&v["session"], &v["title"]),
        (&json!(text), &json!("Look at my disk"))
    );
    assert_eq!(v["local"]["computer"], "studio");
    // One that is no gzip, or too large when it is unpacked, changes nothing.
    let large = vec![b' '; ether_api::local::MAX_SESSION.1 + 1];
    for body in [b"plain".to_vec(), gzip(&large)] {
        let (st, _) = ben.bytes("POST", &path, body).await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
    }
    assert_eq!(ben.ok("GET", &s.at, None).await["session"], text);
}

#[tokio::test]
async fn the_set_up_has_each_model_that_the_person_can_use() {
    let w = World::new("local-set-up").await;
    let spaces = &w.core.spaces;
    for b in [
        backend("local-set-up-shared", "openai", None),
        backend("local-set-up-ana", "openai", Some(&w.ana.id)),
    ] {
        spaces.put(DEPLOYMENT, &b).await.unwrap();
    }
    let at = format!("/s/{}/local", w.ben.space);
    let mut ben = w.client(&w.ben);
    let v = ben.ok("GET", &at, None).await;
    let names = |v: &Value| {
        let all = v["models"].as_array().unwrap().iter();
        all.map(|m| {
            let b = m["backend"].as_str().unwrap();
            format!(
                "{} {}",
                &b["local-set-up-".len()..],
                m["model"].as_str().unwrap()
            )
        })
        .collect::<Vec<_>>()
    };
    assert_eq!(
        names(&v),
        ["one small", "one big", "slow small", "slow big"]
    );
    assert_eq!(
        (&v["model"], &v["api"]),
        (&json!("small"), &json!("openai-completions"))
    );
    // The one of the session is the first.
    let v = ben
        .ok(
            "GET",
            &format!("{at}?backend=local-set-up-slow&model=big"),
            None,
        )
        .await;
    assert_eq!(
        names(&v),
        ["slow big", "one small", "one big", "slow small"]
    );
    assert_eq!(v["entry"]["id"], "big");

    // In a team the shared models are for the agents.
    for other in ["shared", "ana"] {
        let path = format!("{at}?backend=local-set-up-{other}");
        let (s, v) = ben.send("GET", &path, None).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{other}: {v}");
    }
    for b in ["one", "slow"] {
        let id = format!("local-set-up-{b}");
        let gone = json!({"person": w.ana.id});
        spaces
            .patch::<Backend>(DEPLOYMENT, &id, gone)
            .await
            .unwrap();
    }
    let (s, v) = ben.send("GET", &at, None).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert!(
        v["message"]
            .as_str()
            .unwrap()
            .contains("add one in Settings"),
        "{v}"
    );
}

#[tokio::test]
async fn the_set_up_has_the_helpers_only_for_who_wants_them() {
    let w = World::new("local-set-up-helpers").await;
    let at = format!("/s/{}/local", w.ben.space);
    let mut ben = w.client(&w.ben);
    for (on, asks, there) in [
        (false, true, false),
        (true, true, true),
        // A terminal of an earlier version does not ask.
        (true, false, false),
    ] {
        w.helpers.on.store(on, Ordering::Relaxed);
        let v = ben.ok("GET", &format!("{at}?helpers={asks}"), None).await;
        assert_eq!(!v["tools"].as_array().unwrap().is_empty(), there);
        let rules = v["rules"].as_str().unwrap();
        assert!(rules.contains("The rules of the tools"), "{rules}");
        assert_eq!(rules.contains("fake helpers"), there, "{rules}");
    }
}

/// A terminal from before the tools were named `ether_subagent_*` knows only
/// the older names.
#[tokio::test]
async fn an_older_terminal_gets_the_names_that_it_knows() {
    use ether_api::helpers;
    let w = World::new("local-set-up-names").await;
    w.helpers.on.store(true, Ordering::Relaxed);
    let at = format!("/s/{}/local?helpers=true", w.ben.space);
    let mut ben = w.client(&w.ben);
    for (more, start, other) in [
        ("", helpers::LEGACY_START, "ether_subagent_"),
        ("&subagents=true", helpers::START, "ether_helper_"),
    ] {
        let v = ben.ok("GET", &format!("{at}{more}"), None).await;
        let all = format!("{}{}", v["tools"], v["rules"]);
        assert!(all.contains(start) && !all.contains(other), "{all}");
    }
}

/// Entra says that a person left, and their session is still there.
#[tokio::test]
async fn a_person_with_no_access_starts_nothing() {
    let w = World::new("local-inactive").await;
    let gone = json!({"inactive": true});
    let spaces = &w.core.spaces;
    spaces
        .patch::<Person>(DEPLOYMENT, &w.ben.id, gone)
        .await
        .unwrap();
    let b = json!({"key": "s-1", "text": "Hi", "computer": "c", "folder": "f"});
    let at = format!("/s/{}/local", w.ben.space);
    let (s, v) = w.client(&w.ben).send("POST", &at, Some(b)).await;
    assert!(s.is_client_error(), "{s} {v}");
    assert!(
        spaces
            .first::<Thread>(&w.ben.space, None)
            .await
            .unwrap()
            .is_empty()
    );
}
