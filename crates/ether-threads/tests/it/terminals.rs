//! The terminal of a local session: it gets what its person writes in the web
//! app. The fake keeps the promises of the trait; the real one does it in
//! `seams.rs` of `ether`.

use std::sync::Arc;

use axum::http::StatusCode;
use ether_api::local::Order;
use ether_data::types::{LocalSession, Thread};
use ether_threads::Terminals;
use ether_threads::testing::*;
use futures_util::future::BoxFuture;
use serde_json::json;

use crate::world::*;

struct Fake(Arc<FakeTerminals>);

impl TerminalsWorld for Fake {
    fn terminals(&self) -> Arc<dyn Terminals> {
        self.0.clone()
    }

    fn thread(&self) -> &str {
        "th-fake"
    }

    fn listens(&self, conn: u64) -> BoxFuture<'_, ()> {
        Box::pin(async move { self.0.listens("th-fake", conn) })
    }

    fn got(&self, _: usize) -> BoxFuture<'_, Vec<Order>> {
        Box::pin(async { self.0.orders("th-fake") })
    }
}

#[tokio::test]
async fn the_fake_terminals_keep_the_promises() {
    terminals_contract(&Fake(Arc::default())).await;
}

/// Ana's thread whose agent works in her terminal: its path and its ID.
async fn in_a_terminal(w: &mut World, l: LocalSession) -> (String, String) {
    let (at, v) = w.thread(None, "Look at my disk").await;
    let id = s(&v["thread"]["id"]);
    let sp = &w.core.spaces;
    let local = json!({ "local": l });
    sp.patch::<Thread>(&w.ana_space, &id, local).await.unwrap();
    (at, id)
}

#[tokio::test]
async fn a_message_goes_to_the_terminal_and_is_in_the_thread() {
    let mut w = world("threads-terminal").await;
    let (at, id) = in_a_terminal(&mut w, session(3)).await;
    w.terminals.listens(&id, 3);
    let b = json!({"text": " Only the logs "});
    let v = w.ana.ok("POST", &format!("{at}/messages"), Some(b)).await;
    assert_eq!(v["messages"][1]["body"], "Only the logs");
    w.ana.ok("POST", &format!("{at}/stop"), None).await;
    let text = "Only the logs".to_string();
    assert_eq!(w.terminals.orders(&id), [Order::Say { text }, Order::Stop]);
    // The terminal says when it stopped: nothing changed here.
    let v = w.ana.ok("GET", &at, None).await;
    assert_eq!(v["run"]["state"], "queued");
}

/// A message must not act on the computer hours later.
#[tokio::test]
async fn a_message_that_no_terminal_takes_is_not_kept() {
    let mut w = world("threads-no-terminal").await;
    let (at, id) = in_a_terminal(&mut w, session(3)).await;
    let post = format!("{at}/messages");
    let b = json!({"text": "Delete the logs"});
    for conn in [None, Some(2)] {
        if let Some(c) = conn {
            w.terminals.listens(&id, c);
        }
        gets(&mut w.ana, StatusCode::CONFLICT, "POST", &post, b.clone()).await;
        let stop = format!("{at}/stop");
        gets(&mut w.ana, StatusCode::CONFLICT, "POST", &stop, json!({})).await;
    }
    assert_eq!(w.messages(&w.ana_space, &id).await, ["Look at my disk"]);
    assert!(w.terminals.orders(&id).is_empty());
}

/// The terminal shows only what the thread has.
#[tokio::test]
async fn a_message_that_ether_cannot_store_does_not_reach_the_terminal() {
    let mut w = world("threads-terminal-store").await;
    let (at, id) = in_a_terminal(&mut w, session(3)).await;
    w.terminals.listens(&id, 3);
    // The space loses its leader between the terminal and the message.
    let (core, space) = (w.core.clone(), w.ana_space.clone());
    w.terminals.when_found(move || core.spaces.forget(&space));
    let b = json!({"text": "Only the logs"});
    let post = format!("{at}/messages");
    let (status, v) = w.ana.send("POST", &post, Some(b)).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{v}");
    assert!(w.terminals.orders(&id).is_empty());
}
