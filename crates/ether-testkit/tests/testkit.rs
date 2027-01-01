//! The testkit does what it says.

use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, header};
use axum::routing::{get, post};
use axum::{Json, Router};
use ether_bucket::Bucket;
use ether_core::people::SESSION_LIFE_MS;
use ether_data::model::{DEFAULT_SPACE, DEPLOYMENT};
use ether_data::types::{Person, Secret, Session};
use ether_data::util::sha256_hex;
use ether_lease::MemStore;
use ether_testkit::{Client, core, core_on, person, serve, until};
use futures_util::FutureExt;
use serde_json::{Value, json};

fn secret(id: &str) -> Secret {
    Secret {
        id: id.into(),
        value: "a value".into(),
        created: 1,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_core_leads_its_spaces_and_reads_a_write_back() {
    let core = core("kit-write").await;
    let mut led = core.spaces.leading();
    led.sort();
    assert_eq!(led, [DEFAULT_SPACE, DEPLOYMENT]);
    core.set_secret("kit", "one").await.unwrap();
    assert_eq!(core.secret("kit").await.unwrap().as_deref(), Some("one"));
    // It is in the bucket too: the answer came after the ship.
    let (seq, shipped) = core.spaces.shipped(DEPLOYMENT).await.unwrap();
    assert_eq!((seq, shipped), (1, 1));
    // A space that nobody named before.
    core.spaces.insert("me-kit", &secret("own")).await.unwrap();
    assert!(core.spaces.leads("me-kit"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_second_core_on_the_bucket_takes_over() {
    let folder = tempfile::TempDir::new().unwrap();
    let folder = ether_lease::FolderStore::new(folder.path().join("bucket")).unwrap();
    for bucket in [Bucket::Memory(MemStore::new()), Bucket::Folder(folder)] {
        let first = core_on("kit-first", bucket.clone()).await;
        first.set_secret("kept", "yes").await.unwrap();
        let second = core_on("kit-second", bucket).await;
        assert_eq!(second.secret("kept").await.unwrap().unwrap(), "yes");
        // The first one is no leader any more: it saves nothing.
        first.set_secret("late", "no").await.unwrap_err();
        second.set_secret("next", "yes").await.unwrap();
        assert_eq!(second.secret("late").await.unwrap(), None);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_clock_can_be_set() {
    let core = core("kit-clock").await;
    core.set_clock(|| 5_000);
    assert_eq!(core.now(), 5_000);
    let ana = person(&core, "Ana", true).await;
    let list = core.spaces.every::<Session>(DEPLOYMENT, Some(&ana.id));
    let sessions = list.await.unwrap();
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].expires, 5_000 + SESSION_LIFE_MS);
}

/// Who calls, from the session cookie: a small copy of what a node does.
async fn who(State(core): State<std::sync::Arc<ether_core::Core>>, h: HeaderMap) -> Json<Value> {
    let cookie = h.get(header::COOKIE).and_then(|c| c.to_str().ok());
    let token = cookie.and_then(|c| c.strip_prefix("ether_session="));
    let id = sha256_hex(token.unwrap_or_default());
    let get = core.spaces.get::<Session>(DEPLOYMENT, &id);
    let Some(s) = get.await.unwrap() else {
        return Json(Value::Null);
    };
    let p = core.spaces.get::<Person>(DEPLOYMENT, &s.person);
    Json(json!(p.await.unwrap().unwrap().name))
}

#[tokio::test(flavor = "multi_thread")]
async fn a_person_is_stored_and_signed_in() {
    let core = core("kit-person").await;
    let ana = person(&core, "Ana", true).await;
    let ben = person(&core, "Ben", false).await;
    assert!(ana.owner && !ben.owner);
    let deployment = core.deployment().await.unwrap().unwrap();
    assert_eq!(deployment.team_space, DEFAULT_SPACE);
    let router = Router::new()
        .route("/who", get(who))
        .with_state(core.clone());
    for (someone, name) in [(&ana, "Ana"), (&ben, "Ben")] {
        let mut c = Client::direct(router.clone()).signed_in(someone);
        assert_eq!(c.ok("GET", "/who", None).await, json!(name));
    }
    let v = Client::direct(router).ok("GET", "/who", None).await;
    assert_eq!(v, Value::Null);
}

fn tiny() -> Router {
    let cookies = |h: HeaderMap| async move {
        let c = h
            .get(header::COOKIE)
            .map(|c| c.to_str().unwrap().to_string());
        Json(json!(c))
    };
    let set = |v: &'static str| move || async move { [(header::SET_COOKIE, v)] };
    Router::new()
        .route("/echo", post(|Json(v): Json<Value>| async move { Json(v) }))
        .route("/cookies", get(cookies))
        .route("/in", post(set("kit=1; Path=/; HttpOnly")))
        .route("/out", post(set("kit=; Max-Age=0")))
}

#[tokio::test]
async fn the_client_calls_a_router_with_and_without_a_socket() {
    let base = serve(tiny()).await;
    for mut c in [Client::new(&base), Client::direct(tiny())] {
        let body = json!({"a": [1, 2]});
        assert_eq!(c.ok("POST", "/echo", Some(body.clone())).await, body);
        let none = c.send("GET", "/nothing", None).await;
        assert_eq!(none, (StatusCode::NOT_FOUND, Value::Null));
        assert_eq!(c.ok("GET", "/cookies", None).await, Value::Null);
        c.ok("POST", "/in", None).await;
        assert_eq!(c.ok("GET", "/cookies", None).await, json!("kit=1"));
        c.ok("POST", "/out", None).await;
        assert_eq!(c.ok("GET", "/cookies", None).await, Value::Null);
    }
}

#[tokio::test(start_paused = true)]
async fn until_waits_for_the_state_and_names_it_when_it_gives_up() {
    let mut looks = 0;
    until("three looks", || {
        looks += 1;
        let done = looks == 3;
        async move { done }
    })
    .await;
    assert_eq!(looks, 3);

    let never = until("the door is open", || async { false });
    let why = std::panic::AssertUnwindSafe(never).catch_unwind().await;
    let why = why.unwrap_err().downcast::<String>().unwrap();
    assert_eq!(*why, "after 60 s this is still not so: the door is open");
}
