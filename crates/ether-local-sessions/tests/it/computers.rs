//! The computers of a person, and a start from the web app.

use axum::http::StatusCode;
use ether_testkit::{Client, Someone, forwarded};
use serde_json::{Value, json};

use crate::{Lines, World, remove, sign_out};

fn start(id: &str, folder: &str, text: &str) -> Value {
    json!({"id": id, "folder": folder, "text": text})
}

fn base(who: &Someone) -> String {
    format!("/s/{}/computers", who.space)
}

/// The request that keeps a computer in the list of `who`.
async fn listens(w: &World, who: &Someone, id: &str) -> Lines {
    let here = json!({"name": "STUDIO", "folders": ["/work/shop"]});
    let path = format!("{}/{id}/orders", base(who));
    let mut lines = w.stream(who, "POST", &path, here).await;
    assert_eq!(lines.part().await.unwrap(), b"\n");
    lines
}

#[tokio::test]
async fn only_the_person_has_their_computers() {
    let w = World::new("local-computers-who").await;
    let (mut ana, mut ben) = (w.client(&w.ana), w.client(&w.ben));
    let base_of_ben = base(&w.ben);
    let starts = format!("{base_of_ben}/studio-1/starts");
    let one = start("start-01", "/work/shop", "Hello");
    // It has to say itself that it is there.
    let (s, _) = ben.send("POST", &starts, Some(one.clone())).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let _open = listens(&w, &w.ben, "studio-1").await;
    let there = json!([{"id": "studio-1", "name": "STUDIO", "folders": ["/work/shop"],
        "below": [], "connected": true}]);
    assert_eq!(ben.ok("GET", &base_of_ben, None).await, there);

    // Not the owner of the deployment, and nobody without a sign-in.
    assert_eq!(ana.ok("GET", &base(&w.ana), None).await, json!([]));
    let mut nobody = Client::direct(w.router.clone());
    for (method, path, body) in [
        ("GET", base_of_ben.clone(), None),
        ("POST", starts.clone(), Some(one.clone())),
        ("GET", format!("{starts}/start-01"), None),
        ("POST", format!("{starts}/start-01/take"), None),
        (
            "POST",
            format!("{starts}/start-01/failed"),
            Some(json!({"problem": "x"})),
        ),
        (
            "POST",
            format!("{base_of_ben}/studio-1/orders"),
            Some(json!({"name": "X", "folders": []})),
        ),
        ("DELETE", format!("{base_of_ben}/studio-1"), None),
    ] {
        let (s, v) = ana.send(method, &path, body.clone()).await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{method} {path}: {v}");
        let (s, _) = nobody.send(method, &path, body).await;
        assert_eq!(s, StatusCode::UNAUTHORIZED, "{method} {path}");
    }
    assert_eq!(ben.ok("GET", &base_of_ben, None).await, there);
    // Her own space has no such computer.
    let path = format!("{}/studio-1/starts", base(&w.ana));
    let (s, _) = ana.send("POST", &path, Some(one)).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_start_goes_to_the_computer_once() {
    let w = World::new("local-computers-start").await;
    let mut ben = w.client(&w.ben);
    let starts = format!("{}/studio-1/starts", base(&w.ben));
    let mut lines = listens(&w, &w.ben, "studio-1").await;

    let wrong = [
        ("start-00", "/work", "Hello", 409),
        ("start-00", "/work/shop/src", "Hello", 409),
        ("--auto-x", "/work/shop", "Hello", 400),
        ("start-00", "", "Hello", 400),
        ("start-00", "/work/shop", " ", 400),
    ];
    for (id, folder, text, status) in wrong {
        let body = start(id, folder, text);
        let (s, v) = ben.send("POST", &starts, Some(body)).await;
        assert_eq!(s.as_u16(), status, "{id} {folder} {text}: {v}");
    }

    // The same start twice is one line for the computer.
    let one = start("start-01", "/work/shop", "Hello");
    for _ in 0..2 {
        let v = ben.ok("POST", &starts, Some(one.clone())).await;
        assert_eq!(v["stage"], "waiting");
    }
    let two = start("start-02", "/work/shop", "Hello again");
    assert_eq!(lines.line().await, json!({"start": "start-01"}));
    ben.ok("POST", &starts, Some(two)).await;
    assert_eq!(lines.line().await, json!({"start": "start-02"}));

    let take = format!("{starts}/start-01/take");
    let what = ben.ok("POST", &take, None).await;
    assert_eq!(
        (&what["folder"], &what["text"]),
        (&json!("/work/shop"), &json!("Hello"))
    );
    let v = ben.ok("POST", &starts, Some(one)).await;
    assert_eq!(v["stage"], "starting");
    let why = Some(json!({"problem": "no Node"}));
    ben.ok("POST", &format!("{starts}/start-01/failed"), why)
        .await;
    let v = ben.ok("GET", &format!("{starts}/start-01"), None).await;
    assert_eq!(
        (&v["stage"], &v["problem"]),
        (&json!("failed"), &json!("no Node"))
    );
    let (s, _) = ben.send("POST", &take, None).await;
    assert_eq!(s, StatusCode::CONFLICT);
    // One that nobody knows, as after a change of the leader.
    let v = ben.ok("GET", &format!("{starts}/start-99"), None).await;
    assert_eq!(v["stage"], "failed");
    let (s, _) = ben
        .send("POST", &format!("{starts}/start-99/take"), None)
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

/// The thread of a session is the proof that it started, also when its start is
/// not in the memory of the leader.
#[tokio::test]
async fn a_start_with_a_thread_is_started() {
    let w = World::new("local-computers-thread").await;
    let s = w.start("start-01").await;
    let mut ben = w.client(&w.ben);
    let starts = format!("{}/studio-1/starts", base(&w.ben));
    let want = json!({"stage": "started", "thread": s.thread, "problem": null});
    let v = ben.ok("GET", &format!("{starts}/start-01"), None).await;
    assert_eq!(v, want);
    let again = start("start-01", "/work/shop", "Hello");
    assert_eq!(ben.ok("POST", &starts, Some(again)).await, want);
}

#[tokio::test]
async fn a_person_has_at_most_20_computers_with_50_folders() {
    let w = World::new("local-computers-most").await;
    let mut ben = w.client(&w.ben);
    let at = |id: &str| format!("{}/{id}/orders", base(&w.ben));
    let long = "x".repeat(401);
    let found = vec!["/a"; 301];
    for (id, body) in [
        ("ID-1-ABCD", json!({"name": "X", "folders": []})),
        ("studio-1", json!({"name": "X", "folders": vec!["/a"; 51]})),
        ("studio-1", json!({"name": "X", "folders": [long]})),
        (
            "studio-1",
            json!({"name": "X", "folders": [], "below": [{"folder": "/a", "found": found}]}),
        ),
    ] {
        let (s, v) = ben.send("POST", &at(id), Some(body)).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{id}: {v}");
    }
    let mut open = Vec::new();
    for n in 0..20 {
        open.push(listens(&w, &w.ben, &format!("studio-{n:02}")).await);
    }
    let here = json!({"name": "STUDIO", "folders": []});
    let (s, _) = ben.send("POST", &at("studio-20"), Some(here)).await;
    assert_eq!(s, StatusCode::CONFLICT);
    // Those of another person do not count, and one of the 20 comes back.
    listens(&w, &w.ana, "studio-20").await;
    listens(&w, &w.ben, "studio-00").await;
    let all = ben.ok("GET", &base(&w.ben), None).await;
    assert_eq!(all.as_array().unwrap().len(), 20);
}

#[tokio::test]
async fn a_computer_that_is_turned_off_goes_from_the_list() {
    let w = World::new("local-computers-off").await;
    let mut ben = w.client(&w.ben);
    let lines = listens(&w, &w.ben, "studio-1").await;
    ben.ok("DELETE", &format!("{}/studio-1", base(&w.ben)), None)
        .await;
    assert_eq!(ben.ok("GET", &base(&w.ben), None).await, json!([]));
    lines.end().await;
}

/// Also when the request came through another node.
#[tokio::test]
async fn the_stream_of_a_computer_ends_with_the_sign_in() {
    let mut w = World::new("local-computers-end").await;
    let one = listens(&w, &w.ben, "studio-1").await;
    let direct = w.router.clone();
    w.router = forwarded(direct, w.ben.token());
    let two = listens(&w, &w.ben, "studio-2").await;
    sign_out(&w.core, &w.ben).await;
    one.end().await;
    two.end().await;

    let mut w = World::new("local-computers-removed").await;
    let one = listens(&w, &w.ben, "studio-1").await;
    w.router = forwarded(w.router.clone(), w.ben.token());
    let two = listens(&w, &w.ben, "studio-2").await;
    remove(&w.core, &w.ben).await;
    one.end().await;
    two.end().await;
}
