//! The calls of the model and of the tools of a session.

use std::sync::atomic::Ordering;

use axum::http::StatusCode;
use ether_data::model::DEPLOYMENT;
use ether_data::types::Backend;
use ether_local_sessions::Limits;
use ether_local_sessions::testing::{HelperCall, TOKENS};
use serde_json::{Value, json};

use crate::{Lines, Session, World};

type Refusal = (StatusCode, Value);

/// A call of the terminal of `s` to `path`.
async fn call(
    w: &World,
    s: &Session,
    path: &str,
    headers: &[(&str, &str)],
    body: Value,
) -> Result<Lines, Refusal> {
    let path = format!("{}/call/{}/{path}", s.at, s.conn);
    w.request(&w.ben, "POST", &path, headers, body.to_string())
        .await
}

/// A model call to its end: the status in its head, and the answer.
async fn model(w: &World, s: &Session, chosen: Option<(&str, &str)>) -> (u64, String) {
    let ask = json!({"model": "small", "messages": [{"role": "user", "content": "Hello"}]});
    let headers: Vec<_> = match chosen {
        Some((b, m)) => vec![("x-ether-backend", b), ("x-ether-model", m)],
        None => Vec::new(),
    };
    let lines = call(w, s, "chat/completions", &headers, ask).await;
    let mut lines = lines.expect("a stream");
    let head = lines.line().await;
    (head["status"].as_u64().unwrap(), lines.end().await)
}

async fn tokens(w: &World, s: &Session) -> u64 {
    w.events(s, json!({})).await;
    w.run(s).await.tokens
}

#[tokio::test]
async fn a_model_call_has_a_token_that_stays_here() {
    let w = World::new("local-call").await;
    let s = w.start("s-1").await;
    w.core.set_secret("local-call-one", "k-1").await.unwrap();
    let ask = json!({"messages": [{"role": "user", "content": "Hello"}]});
    let lines = call(&w, &s, "v1/messages?beta=true", &[], ask.clone()).await;
    let mut lines = lines.expect("a stream");
    assert_eq!(
        lines.line().await,
        json!({"status": 200, "content_type": "text/event-stream", "retry_after": null})
    );
    assert_eq!(lines.end().await, "I read: Hello");
    let heard = w.gateway.heard().remove(0);
    assert_eq!(heard.path, "/v1/messages?beta=true");
    assert_eq!(heard.body, ask.to_string());
    // The sign-in of the person does not go to the model.
    assert!(!heard.headers.contains_key("cookie"));

    // The next one has the same token, for the run and the history of Ben.
    assert_eq!(model(&w, &s, None).await.0, 200);
    let opened = w.gateway.opened();
    assert_eq!(opened.len(), 1);
    assert_eq!(opened[0].token, heard.token);
    assert_eq!(opened[0].secret.as_deref(), Some("k-1"));
    let run = w.run(&s).await;
    assert_eq!((&opened[0].person, &opened[0].run), (&w.ben.id, &run.id));

    // Each call is in the books once, and the end closes the token.
    assert_eq!(tokens(&w, &s).await, 2 * TOKENS);
    assert_eq!(tokens(&w, &s).await, 2 * TOKENS);
    w.events(&s, json!({"closed": true})).await;
    assert_eq!(w.gateway.open_tokens(), 0);
}

/// The check of the model comes before a read that can fail and before a token.
#[tokio::test]
async fn a_model_that_the_run_cannot_use_opens_no_token() {
    let w = World::new("local-refused-model").await;
    let s = w.start("s-1").await;
    w.gateway.refuses("not this model");
    let refused = call(&w, &s, "chat/completions", &[], json!({})).await;
    let (status, why) = refused.err().expect("a refusal");
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(why["message"], "not this model");
    assert!(w.gateway.opened().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn the_person_changes_the_model() {
    let w = World::new("local-model").await;
    let s = w.start("s-1").await;
    assert_eq!(model(&w, &s, None).await.0, 200);
    let one = "local-model-one";
    assert_eq!(model(&w, &s, Some((one, "vendor%2Fbig"))).await.0, 200);
    assert_eq!(w.run(&s).await.model, "vendor/big");
    let heard = w.gateway.heard();
    assert_ne!(heard[0].token, heard[1].token);
    for h in ["x-ether-backend", "x-ether-model"] {
        assert!(!heard[1].headers.contains_key(h), "{h}");
    }
    let opened = w.gateway.opened();
    assert_eq!(
        (opened[1].backend.as_str(), opened[1].model.as_str()),
        (one, "vendor/big")
    );
    assert_eq!(w.gateway.open_tokens(), 1, "the first one is closed");
    // The same model again keeps its token.
    assert_eq!(model(&w, &s, Some((one, "vendor%2Fbig"))).await.0, 200);
    assert_eq!(w.gateway.opened().len(), 2);
    assert_eq!(tokens(&w, &s).await, 3 * TOKENS);

    let ask = json!({});
    let wrong = [("x-ether-backend", "none"), ("x-ether-model", "small")];
    let (st, _) = call(&w, &s, "chat/completions", &wrong, ask)
        .await
        .err()
        .expect("a refusal");
    assert_eq!(st, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn a_model_that_the_person_lost_is_called_no_more() {
    let w = World::new("local-lost").await;
    let s = w.start("s-1").await;
    assert_eq!(model(&w, &s, None).await.0, 200);
    let gone = json!({"person": w.ana.id});
    let spaces = &w.core.spaces;
    spaces
        .patch::<Backend>(DEPLOYMENT, "local-lost-one", gone)
        .await
        .unwrap();
    let (st, v) = call(&w, &s, "chat/completions", &[], json!({}))
        .await
        .err()
        .expect("a refusal");
    assert_eq!(st, StatusCode::CONFLICT, "{v}");
    assert_eq!(w.gateway.open_tokens(), 0);
    assert_eq!(w.gateway.heard().len(), 1);
}

/// The limit of the calls is for one connection, and the one of a request for
/// each.
#[tokio::test]
async fn a_connection_has_its_limits() {
    let limits = Limits {
        calls: 2,
        request_bytes: 1_000,
    };
    let w = World::with("local-limits", limits).await;
    let s = w.start("s-1").await;
    for status in [200, 200, 429] {
        assert_eq!(model(&w, &s, None).await.0, status);
    }
    let s = w.start("s-1").await;
    for status in [200, 200, 429] {
        assert_eq!(model(&w, &s, None).await.0, status);
    }
    let most: Vec<_> = w.gateway.opened().iter().map(|o| o.most).collect();
    assert_eq!(most, [2, 4]);

    let large = json!({"text": "x".repeat(1_000)});
    let (st, _) = call(&w, &s, "chat/completions", &[], large)
        .await
        .err()
        .expect("a refusal");
    assert_eq!(st, StatusCode::PAYLOAD_TOO_LARGE);
}

#[tokio::test]
async fn a_model_call_ends_when_the_person_stops_the_agent() {
    let w = World::new("local-stop").await;
    let b = json!({"key": "s-1", "text": "Hi", "computer": "c", "folder": "f",
        "backend": "local-stop-slow"});
    let s = w.start_as(b).await;
    let lines = call(&w, &s, "chat/completions", &[], json!({})).await;
    let mut lines = lines.expect("a stream");
    // It says at once that it goes on.
    assert_eq!(lines.part().await.unwrap(), b"\n");
    drop(lines);
    w.gateway.left(1).await;
}

// ---- The helper tools ----

#[tokio::test]
async fn a_helper_tool_is_answered_with_the_id_of_its_call() {
    let w = World::new("local-helpers").await;
    let s = w.start("s-1").await;
    let args = json!({"title": "Read", "task": "Read the logs"});
    // Without the ID it could do its work twice.
    let start = "ether/ether_helper_start";
    let (st, _) = call(&w, &s, start, &[], args.clone())
        .await
        .err()
        .expect("a refusal");
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let id = [("x-ether-call", "c-1")];
    let mut lines = call(&w, &s, start, &id, args.clone())
        .await
        .expect("a stream");
    assert_eq!(lines.line().await["status"], 200);
    assert_eq!(lines.end().await, "The helper of c-1");
    let want = HelperCall {
        call: "c-1".into(),
        tool: "ether_subagent_start".into(),
        args,
    };
    assert_eq!(w.helpers.calls(), [want]);
    // A refusal has its status in the head.
    let take = json!({"helper": "th_other"});
    let lines = call(&w, &s, "ether/ether_helper_take", &id, take).await;
    let mut lines = lines.expect("a stream");
    assert_eq!(lines.line().await["status"], 400);
    assert_eq!(lines.end().await, "no helper with this ID");
    // It is no call of a model.
    assert!(w.gateway.opened().is_empty());
}

#[tokio::test]
async fn only_the_end_of_the_session_ends_its_helpers() {
    let w = World::new("local-helpers-end").await;
    let s = w.start("s-1").await;
    let id = [("x-ether-call", "c-1")];
    let start = "ether/ether_helper_start";
    let lines = call(&w, &s, start, &id, json!({})).await;
    lines.expect("a stream").end().await;
    w.events(&s, json!({"asleep": true})).await;
    w.events(&s, json!({})).await;
    let s = w.start("s-1").await;
    assert_eq!(w.helpers.working(), 1);
    w.events(&s, json!({"closed": true})).await;
    assert_eq!(w.helpers.working(), 0);
    assert_eq!(w.helpers.ended(), [w.run(&s).await.id]);
    // A late call starts no work, and one that only reads is answered.
    let before = w.helpers.calls().len();
    for tool in [start, "ether/ether_helper_message"] {
        let (st, v) = call(&w, &s, tool, &id, json!({}))
            .await
            .err()
            .expect("a refusal");
        assert_eq!(st, StatusCode::BAD_REQUEST);
        assert_eq!(v["message"], "this session is closed");
    }
    assert_eq!(w.helpers.calls().len(), before);
    let take = call(&w, &s, "ether/ether_helper_take", &id, json!({})).await;
    assert!(take.is_ok());
}

#[tokio::test]
async fn a_wait_ends_when_the_person_stops_the_agent() {
    let w = World::new("local-helpers-wait").await;
    let s = w.start("s-1").await;
    w.helpers.hold.store(true, Ordering::Relaxed);
    let id = [("x-ether-call", "c-1")];
    let lines = call(&w, &s, "ether/ether_helper_wait", &id, json!({})).await;
    let mut lines = lines.expect("a stream");
    assert_eq!(lines.part().await.unwrap(), b"\n");
    w.helpers.waits(1, 0).await;
    drop(lines);
    w.helpers.waits(1, 1).await;
}
