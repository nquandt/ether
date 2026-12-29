//! Who sees, adds, changes and removes a model.

use axum::http::{Method, StatusCode};
use ether_data::model::DEPLOYMENT;
use ether_data::types::{Backend, BackendKind};
use ether_http::{Runs, rule};
use ether_models::FORWARD;
use ether_models::testing::{Around, refusals_contract};
use ether_testkit::{Client, GUARD};
use serde_json::{Value, json};

use crate::World;

/// A key of the person's own.
fn key(name: &str, k: &str) -> Option<Value> {
    Some(
        json!({"name": name, "kind": "anthropic", "secret": k, "personal": true,
        "models": ["m"], "default_model": "m"}),
    )
}

fn shared() -> Option<Value> {
    Some(
        json!({"name": "Endpoint", "kind": "openai_compatible", "base_url": "http://127.0.0.1:9",
        "models": ["big", "small"], "default_model": "big"}),
    )
}

fn to(model: &str) -> Option<Value> {
    Some(json!({"default_model": model}))
}

fn id(v: &Value) -> String {
    v["id"].as_str().unwrap().into()
}

/// The IDs of the models that `c` sees, in order.
async fn seen(c: &mut Client) -> Vec<String> {
    let list = c.ok("GET", "/backends", None).await;
    let mut ids: Vec<_> = list.as_array().unwrap().iter().map(id).collect();
    ids.sort();
    ids
}

fn sorted(ids: [&str; 2]) -> Vec<String> {
    let mut ids = ids.map(String::from).to_vec();
    ids.sort();
    ids
}

#[tokio::test]
async fn a_shared_model_is_the_owners_and_a_login_is_its_persons() {
    let w = World::new("backends-who").await;
    let (mut ana, mut ben) = (w.client(&w.ana), w.client(&w.ben));
    let all = id(&ana.ok("POST", "/backends", shared()).await);
    let login = |id: &str, person: &str| Backend {
        version: 0,
        id: id.into(),
        name: "login".into(),
        kind: BackendKind::PiLogin,
        base_url: None,
        azure: None,
        catalog: Default::default(),
        models: vec!["m-1".into(), "m-2".into()],
        default_model: "m-1".into(),
        provider: Some("anthropic".into()),
        person: Some(person.into()),
        account: Some(format!("octo-{id}")),
        has_secret: true,
        created: 1,
    };
    for be in [login("be-ana", &w.ana.id), login("be-ben", &w.ben.id)] {
        w.core.spaces.put(DEPLOYMENT, &be).await.unwrap();
    }
    assert_eq!(seen(&mut ana).await, sorted(["be-ana", &all]));
    assert_eq!(seen(&mut ben).await, sorted(["be-ben", &all]));

    // The owner cannot change or remove the login of another person.
    for (method, body) in [("PATCH", to("m-2")), ("DELETE", None)] {
        let (s, _) = ana.send(method, "/backends/be-ben", body).await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{method}");
    }
    let v = ben.ok("PATCH", "/backends/be-ben", to("m-2")).await;
    assert_eq!(v["default_model"], "m-2");
    // Only an owner changes a shared one.
    let path = format!("/backends/{all}");
    for (method, body) in [("PATCH", to("small")), ("DELETE", None)] {
        let (s, _) = ben.send(method, &path, body).await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{method}");
    }
    let v = ana.ok("PATCH", &path, to("small")).await;
    assert_eq!(v["default_model"], "small");
    // A form that opened before that change saves nothing.
    let old = json!({"default_model": "big", "version": 0});
    let (s, v) = ana.send("PATCH", &path, Some(old)).await;
    assert_eq!((s, &v["code"]), (StatusCode::CONFLICT, &json!("changed")));

    let (s, _) = ana.send("PATCH", "/backends/none", to("m")).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (s, _) = ben.send("DELETE", "/backends/none", None).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let (s, _) = ben.send("DELETE", "/backends/be-ben", None).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    assert_eq!(seen(&mut ben).await, [all]);
}

#[tokio::test]
async fn a_new_model_says_what_is_missing() {
    let w = World::new("backends-new").await;
    let (mut ana, mut ben) = (w.client(&w.ana), w.client(&w.ben));
    let with = |change: Value| {
        let mut b = json!({"name": "M", "models": ["m"], "default_model": "m"});
        b.as_object_mut()
            .unwrap()
            .extend(change.as_object().unwrap().clone());
        b
    };
    for (body, why) in [
        (json!({"kind": "anthropic"}), "enter the API key"),
        (
            json!({"kind": "openai", "secret": " "}),
            "enter the API key",
        ),
        (json!({"kind": "openai_compatible"}), "enter the endpoint"),
        (json!({"kind": "pi_login"}), "choose the Pi provider"),
        (
            json!({"kind": "openai_compatible", "base_url": "http://127.0.0.1:9", "personal": true}),
            "a model of your own",
        ),
    ] {
        let (s, v) = ana
            .send("POST", "/backends", Some(with(body.clone())))
            .await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{body}: {v}");
        assert!(v.to_string().contains(why), "{body}: {v}");
    }
    let (s, v) = ben.send("POST", "/backends", shared()).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{v}");
    assert!(seen(&mut ana).await.is_empty());

    // Each person may add their own key. It is stored, and never shown.
    let mine = ben.ok("POST", "/backends", key("Claude", " k-mine ")).await;
    assert_eq!(mine["person"], w.ben.id.as_str());
    assert_eq!(mine["has_secret"], true);
    assert!(!mine.to_string().contains("k-mine"));
    let stored = w.core.secret(&id(&mine)).await.unwrap();
    assert_eq!(stored.as_deref(), Some("k-mine"));
    let (s, _) = ben
        .send("DELETE", &format!("/backends/{}", id(&mine)), None)
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    assert_eq!(w.core.secret(&id(&mine)).await.unwrap(), None);
}

#[tokio::test]
async fn a_new_key_keeps_the_model_whose_key_was_refused() {
    let w = World::new("backends-key").await;
    let mut ben = w.client(&w.ben);
    let one = id(&ben.ok("POST", "/backends", key("Claude", "k-1")).await);
    // While the first key works, a second one is a second model.
    let two = id(&ben.ok("POST", "/backends", key("Work", "k-2")).await);
    assert_ne!(one, two);
    // One was refused: the new key is for it, under any name.
    w.refusals.refuse(&one);
    w.refusals.keep().await;
    let new = ben.ok("POST", "/backends", key("Claude 3", "k-3")).await;
    assert_eq!((id(&new), &new["name"]), (one.clone(), &json!("Claude 3")));
    let stored = w.core.secret(&one).await.unwrap();
    assert_eq!(stored.as_deref(), Some("k-3"));
    // Both were refused: the name says which one.
    for id in [&one, &two] {
        w.refusals.refuse(id);
    }
    w.refusals.keep().await;
    let other = ben.ok("POST", "/backends", key("Home", "k-4")).await;
    assert!(![&one, &two].contains(&&id(&other)), "{other}");
    let new = ben.ok("POST", "/backends", key("Work", "k-5")).await;
    assert_eq!(id(&new), two);
    // Never the model of another person.
    let mut ana = w.client(&w.ana);
    let hers = ana.ok("POST", "/backends", key("Claude 3", "k-6")).await;
    assert_ne!(id(&hers), one);
}

/// The Inbox does not wait for its next look.
#[tokio::test]
async fn the_inbox_hears_of_a_new_key_and_of_a_model_that_is_gone() {
    let w = World::new("backends-inbox").await;
    let mut ben = w.client(&w.ben);
    let woken = async |what: &str| {
        let looked = tokio::time::timeout(GUARD, w.refusals.woken()).await;
        looked.unwrap_or_else(|_| panic!("{what}"));
    };
    let one = id(&ben.ok("POST", "/backends", key("Claude", "k-1")).await);
    woken("a new key").await;
    let path = format!("/backends/{one}");
    ben.ok("DELETE", &path, None).await;
    woken("a model that is gone").await;
}

#[tokio::test]
async fn the_fake_keeps_the_promises_of_refusals() {
    let w = World::new("backends-contract").await;
    refusals_contract(&w.core, &*w.refusals, &*w.refusals).await;
}

#[tokio::test]
async fn each_route_needs_a_session() {
    let w = World::new("backends-session").await;
    let mut nobody = Client::direct(w.router.clone());
    for (method, path, body) in [
        ("GET", "/backends", None),
        ("POST", "/backends", shared()),
        ("PATCH", "/backends/be_1", to("m")),
        ("DELETE", "/backends/be_1", None),
        ("POST", "/copilot/sign-in", None),
        ("GET", "/copilot/sign-in", None),
        ("DELETE", "/copilot/sign-in", None),
        ("DELETE", "/copilot", None),
        ("GET", "/pi-logins", None),
        ("GET", "/azure-models", None),
    ] {
        let (s, _) = nobody.send(method, path, body).await;
        assert_eq!(s, StatusCode::UNAUTHORIZED, "{method} {path}");
    }
}

/// The leader answers for the stored models. A removal runs on the node that
/// gets it, because that node forgets its Copilot token.
#[test]
fn a_removal_runs_on_the_node_that_gets_it() {
    let runs = |method: Method, path: &str| rule(FORWARD, &method, path).map(|r| r.runs);
    let leader = |r: Option<Runs>| matches!(r, Some(Runs::Leader { cap: None }));
    assert!(matches!(
        runs(Method::DELETE, "/backends/be_1"),
        Some(Runs::Here)
    ));
    assert!(leader(runs(Method::PATCH, "/backends/be_1")));
    assert!(leader(runs(Method::GET, "/backends")));
    for path in [
        "/copilot/sign-in",
        "/copilot",
        "/pi-logins",
        "/azure-models",
    ] {
        assert!(runs(Method::GET, path).is_none(), "{path}");
    }
}
