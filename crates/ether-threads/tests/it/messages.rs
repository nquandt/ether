//! A message in a thread: once, only where the person may write, and it starts
//! the next run.

use axum::http::StatusCode;
use ether_data::model::{Cmd, DEFAULT_SPACE as TEAM};
use ether_data::types::{Run, Thread};
use serde_json::{Value, json};

use crate::world::*;

/// A message sent again with the same client ID (the client lost the answer)
/// is saved one time; another ID, or no ID, adds a message.
#[tokio::test(flavor = "multi_thread")]
async fn a_repeated_client_id_adds_no_second_message() {
    let mut w = world("threads-client-id").await;
    let (at, _) = w.thread(None, "Tidy the README").await;
    let path = format!("{at}/messages");
    let bodies = |v: &Value| -> Vec<String> {
        let all = v["messages"].as_array().unwrap().iter();
        all.map(|m| s(&m["body"])).collect()
    };

    let msg = json!({"text": "Also log each retry", "client_id": "c-1"});
    let first = w.ana.ok("POST", &path, Some(msg.clone())).await;
    let again = w.ana.ok("POST", &path, Some(msg)).await;
    assert_eq!(bodies(&again), ["Tidy the README", "Also log each retry"]);
    let mine = &again["messages"][1];
    assert_eq!(mine["client_id"], "c-1");
    assert_eq!(mine["id"], first["messages"][1]["id"]);

    let msg = json!({"text": "Also log each retry", "client_id": "c-2"});
    w.ana.ok("POST", &path, Some(msg)).await;
    let msg = json!({"text": "Also log each retry"});
    let v = w.ana.ok("POST", &path, Some(msg)).await;
    assert_eq!(bodies(&v).len(), 4);

    let long = json!({"text": "Hi", "client_id": "x".repeat(65)});
    gets(&mut w.ana, StatusCode::BAD_REQUEST, "POST", &path, long).await;

    // The thread is gone: the client gets an answer, not a lost call.
    let gone = format!("/s/{}/threads/th-none/messages", w.ana_space);
    let msg = json!({"text": "Hi", "client_id": "c-3"});
    gets(&mut w.ana, StatusCode::NOT_FOUND, "POST", &gone, msg).await;
}

#[tokio::test]
async fn a_message_where_nobody_may_write_is_not_kept() {
    let mut w = world("threads-no-message").await;
    let p = w.project("Billing", &[]).await;
    let (at, v) = w.thread(Some(&p), "Fix the totals").await;
    let id = s(&v["thread"]["id"]);
    let path = format!("{at}/messages");
    let hi = json!({"text": "Hi"});

    // Not a member.
    gets(&mut w.ben, StatusCode::FORBIDDEN, "POST", &path, hi.clone()).await;
    let empty = json!({"text": "  "});
    gets(&mut w.ana, StatusCode::BAD_REQUEST, "POST", &path, empty).await;

    // The run ships the PR and has no turn: nothing would read it.
    let run = s(&v["run"]["id"]);
    let ship = |on: bool| json!({ "ship_only": on });
    let sp = w.core.spaces.clone();
    sp.patch::<Run>(TEAM, &run, ship(true)).await.unwrap();
    gets(&mut w.ana, StatusCode::CONFLICT, "POST", &path, hi.clone()).await;
    sp.patch::<Run>(TEAM, &run, ship(false)).await.unwrap();

    // Imported threads are history.
    let from = json!({"imported": {"kind": "Another tool", "source": "s-1", "at": 1}});
    sp.patch::<Thread>(TEAM, &id, from).await.unwrap();
    gets(&mut w.ana, StatusCode::CONFLICT, "POST", &path, hi.clone()).await;
    let none = json!({"imported": null});
    sp.patch::<Thread>(TEAM, &id, none).await.unwrap();

    // An archived project is read-only.
    w.archive(&p).await;
    let v = gets(&mut w.ana, StatusCode::CONFLICT, "POST", &path, hi).await;
    assert_eq!(v["code"], "archived");
    assert_eq!(w.messages(TEAM, &id).await, ["Fix the totals"]);
}

/// The answer of a person to a question, in the thread.
#[tokio::test]
async fn a_message_answers_the_question_of_the_run() {
    let mut w = world("threads-answer").await;
    let (at, v) = w.thread(None, "Seed the tests").await;
    let run = s(&v["run"]["id"]);
    let sp = w.core.spaces.clone();
    let space = w.ana_space.clone();
    let asks = json!({"state": "needs_input",
        "question": {"text": "Which seed?", "options": []}});
    sp.patch::<Run>(&space, &run, asks).await.unwrap();
    let b = json!({"text": "The first one"});
    let v = w.ana.ok("POST", &format!("{at}/messages"), Some(b)).await;
    // The same run goes on: no second one starts.
    assert_eq!(v["run"]["id"], run.as_str());
    let stored = sp.get::<Run>(&space, &run).await.unwrap().unwrap();
    assert_eq!(stored.answer.as_deref(), Some("The first one"));
}

#[tokio::test]
async fn a_message_wakes_a_run_that_waits_for_its_helpers() {
    let mut w = world("threads-wake").await;
    let (at, v) = w.thread(None, "Compare them").await;
    let run = s(&v["run"]["id"]);
    let waits = json!({"state": "needs_input", "waits_on": {"helpers": ["th-helper"]}});
    let cmd = Cmd::Touch {
        kind: "run".into(),
        id: run,
        parent: None,
        patch: waits,
    };
    let space = w.ana_space.clone();
    w.core.spaces.write(&space, cmd).await.unwrap();
    let b = json!({"text": "Only the first"});
    w.ana.ok("POST", &format!("{at}/messages"), Some(b)).await;
    let heard = tokio::time::timeout(ether_testkit::GUARD, w.wake_runs.notified());
    heard.await.expect("the loop of the runs looks at once");
}
