//! From the web app to the terminal.

use axum::http::StatusCode;
use ether_api::local::Order;
use ether_http::Fail;
use ether_testkit::forwarded;
use serde_json::{Value, json};

use crate::{Lines, Session, World, remove, sign_out};

/// The request that a terminal keeps open.
async fn listens(w: &World, s: &Session, after: u64) -> Lines {
    let path = format!("{}/orders/{}?after={after}", s.at, s.conn);
    let mut lines = w.stream(&w.ben, "GET", &path, Value::Null).await;
    let first = lines.part().await.unwrap();
    lines.rest.extend(first);
    lines
}

/// Sends `order` as the thread does it when the person writes in the web app.
async fn send(w: &World, s: &Session, order: Order) -> Result<(), Fail> {
    let local = w.thread(s).await.local.unwrap();
    w.state.terminal(&s.thread, &local)?.send(order);
    Ok(())
}

fn say(text: &str) -> Order {
    Order::Say { text: text.into() }
}

async fn refused(w: &World, s: &Session, why: &str) {
    let (status, words) = send(w, s, say("Hi")).await.unwrap_err().parts();
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(words.contains(why), "{words}");
}

#[tokio::test]
async fn an_order_goes_to_the_terminal_until_it_has_it() {
    let w = World::new("local-orders").await;
    let s = w.start("s-1").await;
    refused(&w, &s, "not connected").await;
    let mut lines = listens(&w, &s, 0).await;
    send(&w, &s, say("Only the logs")).await.unwrap();
    let one = lines.line().await;
    assert_eq!(
        one["order"],
        json!({"type": "say", "text": "Only the logs"})
    );
    send(&w, &s, Order::Stop).await.unwrap();
    let two = lines.line().await;
    assert_eq!(two["order"], json!({"type": "stop"}));
    let n = one["n"].as_u64().unwrap();
    assert!(two["n"].as_u64().unwrap() > n);

    // The connection ended: what the terminal does not name comes again.
    drop(lines);
    let mut lines = listens(&w, &s, n).await;
    assert_eq!(lines.line().await, two);
}

#[tokio::test]
async fn the_first_answer_to_a_question_counts() {
    let w = World::new("local-answer").await;
    let s = w.start("s-1").await;
    let mut lines = listens(&w, &s, 0).await;
    let q = json!({"id": "q-1", "text": "Run `rm a.log`?", "options": ["Yes", "No"]});
    w.events(&s, json!({ "question": q })).await;
    let mut ben = w.client(&w.ben);
    let path = format!("{}/answer", s.at);
    for (question, answer, status) in [("q-0", "Yes", 409), ("q-1", "Perhaps", 400)] {
        let b = json!({"question": question, "answer": answer});
        let (st, v) = ben.send("POST", &path, Some(b)).await;
        assert_eq!(st.as_u16(), status, "{v}");
    }
    let yes = json!({"question": "q-1", "answer": "Yes"});
    ben.ok("POST", &path, Some(yes.clone())).await;
    assert_eq!(
        lines.line().await["order"],
        json!({"type": "answer", "question": "q-1", "answer": "Yes"})
    );
    w.events(&s, json!({"question": null})).await;
    let (st, _) = ben.send("POST", &path, Some(yes)).await;
    assert_eq!(st, StatusCode::CONFLICT);
}

#[tokio::test]
async fn a_terminal_takes_nothing_when_it_is_closed_or_the_person_said_so() {
    let w = World::new("local-refused").await;
    let s = w.start("s-1").await;
    let lines = listens(&w, &s, 0).await;
    w.events(&s, json!({"closed": true})).await;
    refused(&w, &s, "ether chat").await;
    // Its request ends when it wakes, and nothing waits for the next terminal.
    drop(lines);
    // `--no-web-control`.
    let b = json!({"key": "s-1", "text": "Only here", "computer": "c", "folder": "f"});
    let s = w.start_as(b).await;
    let _lines = listens(&w, &s, 0).await;
    refused(&w, &s, "write in the terminal").await;
}

/// The second terminal gets the orders, and none of the first one.
#[tokio::test]
async fn a_second_terminal_takes_the_orders() {
    let w = World::new("local-orders-two").await;
    let one = w.start("s-1").await;
    let old = listens(&w, &one, 0).await;
    send(&w, &one, say("For the first")).await.unwrap();
    let two = w.start("s-1").await;
    refused(&w, &two, "not connected").await;
    let mut lines = listens(&w, &two, 0).await;
    old.end().await;
    send(&w, &two, say("For the second")).await.unwrap();
    assert_eq!(lines.line().await["order"]["text"], "For the second");
}

/// Also when the request came through another node.
#[tokio::test]
async fn the_orders_end_with_the_sign_in() {
    for (name, removed) in [("local-orders-out", false), ("local-orders-removed", true)] {
        let mut w = World::new(name).await;
        let (one, two) = (w.start("s-1").await, w.start("s-2").await);
        let first = listens(&w, &one, 0).await;
        w.router = forwarded(w.router.clone(), w.ben.token());
        let second = listens(&w, &two, 0).await;
        match removed {
            true => remove(&w.core, &w.ben).await,
            false => sign_out(&w.core, &w.ben).await,
        }
        first.end().await;
        second.end().await;
    }
}
