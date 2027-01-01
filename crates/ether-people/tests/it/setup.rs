//! The first start and the person themselves: a claim code is checked before it
//! is used, the cookie of a session, the model step of the setup, and the name,
//! the theme and the nodes of a person.

use ether_data::model::DEPLOYMENT;
use ether_data::types::{Backend, BackendKind};
use ether_http::{Runs, rule};
use ether_people::FORWARD;
use ether_testkit::Client;
use reqwest::{Method, StatusCode};
use serde_json::{Value, json};

use crate::world::Site;

/// Ana claims the deployment (owner); Ben comes in with an invite.
async fn ana_and_ben(site: &Site) -> (Client, String, Client, String) {
    let mut ana = site.client();
    let (code, _) = site.people.new_claim(true).await.unwrap();
    let a = ana
        .ok("POST", "/claim", Some(json!({"code": code, "name": "Ana"})))
        .await;
    let inv = ana.ok("POST", "/invites", None).await;
    let mut ben = site.client();
    let b = ben
        .ok(
            "POST",
            "/claim",
            Some(json!({"code": inv["code"], "name": "Ben"})),
        )
        .await;
    (
        ana,
        a["id"].as_str().unwrap().to_string(),
        ben,
        b["id"].as_str().unwrap().to_string(),
    )
}

fn personal(id: &str, kind: BackendKind, person: &str) -> Backend {
    Backend {
        version: 0,
        id: id.into(),
        name: "login".into(),
        kind,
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
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_claim_code_is_checked_before_it_is_used() {
    let site = Site::new("setup-claim").await;
    let mut ana = site.client();

    let (s, _) = ana
        .send("POST", "/claim/check", Some(json!({"code": "WRONG-CODE"})))
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);

    // The first owner code makes the owner; a check does not use it.
    let (code, _) = site.people.new_claim(true).await.unwrap();
    for _ in 0..2 {
        let v = ana
            .ok("POST", "/claim/check", Some(json!({"code": code})))
            .await;
        assert_eq!(v, json!({"kind": "new_owner"}));
    }
    let (s, v) = ana
        .send("POST", "/claim", Some(json!({"code": code, "name": " "})))
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "a new person needs a name: {v}");
    let me = ana
        .ok(
            "POST",
            "/claim",
            Some(json!({"code": code.to_lowercase(), "name": "Ana"})),
        )
        .await;
    assert_eq!(me["owner"], true);
    let (s, v) = ana
        .send("POST", "/claim/check", Some(json!({"code": code})))
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    assert_eq!(v["message"], "this code was used");

    // A later owner code signs Ana in again, with no name.
    let (code, _) = site.people.new_claim(true).await.unwrap();
    let v = ana
        .ok("POST", "/claim/check", Some(json!({"code": code})))
        .await;
    assert_eq!(v["kind"], "owner_sign_in");
    let mut other = site.client();
    let again = other
        .ok("POST", "/claim", Some(json!({"code": code})))
        .await;
    assert_eq!(again["id"], me["id"]);
    assert_eq!(again["name"], "Ana");

    // An invite makes a member and needs a name.
    let inv = ana.ok("POST", "/invites", None).await;
    let v = ana
        .ok("POST", "/claim/check", Some(json!({"code": inv["code"]})))
        .await;
    assert_eq!(v["kind"], "invite");
    let mut ben = site.client();
    let (s, _) = ben
        .send("POST", "/claim", Some(json!({"code": inv["code"]})))
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let b = ben
        .ok(
            "POST",
            "/claim",
            Some(json!({"code": inv["code"], "name": "Ben"})),
        )
        .await;
    assert_eq!(b["owner"], false);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_person_can_choose_whether_subagents_appear_in_their_lists() {
    let site = Site::new("setup-list-subagents").await;
    let (_ana, _ana_id, mut ben, _) = ana_and_ben(&site).await;

    let person = ben.ok("GET", "/me", None).await["person"].clone();
    assert_eq!(person["list_subagents"], false);
    let person = ben
        .ok("PATCH", "/me", Some(json!({"list_subagents": true})))
        .await;
    assert_eq!(person["list_subagents"], true);
    let person = ben
        .ok("PATCH", "/me", Some(json!({"list_subagents": false})))
        .await;
    assert_eq!(person["list_subagents"], false);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_person_changes_their_own_name_and_email() {
    let site = Site::new("setup-name").await;
    let (mut ana, ana_id, mut ben, ben_id) = ana_and_ben(&site).await;

    let v = ben
        .ok(
            "PATCH",
            "/me",
            Some(json!({"name": "  Ben Q ", "email": "ben@example.test"})),
        )
        .await;
    assert_eq!(v["id"], ben_id.as_str());
    assert_eq!(v["name"], "Ben Q");
    assert_eq!(v["email"], "ben@example.test");
    let me = ben.ok("GET", "/me", None).await;
    assert_eq!(me["person"]["name"], "Ben Q");
    assert_eq!(me["person"]["owner"], false);

    let (s, _) = ben.send("PATCH", "/me", Some(json!({"name": " "}))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let v = ben.ok("PATCH", "/me", Some(json!({"email": ""}))).await;
    assert_eq!(v["name"], "Ben Q");
    assert_eq!(v["email"], Value::Null);

    // Only the signed-in person changes.
    let people = ana.ok("GET", "/people", None).await;
    let ana_now = people
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == ana_id.as_str())
        .unwrap();
    assert_eq!(ana_now["name"], "Ana");
    assert_eq!(ana_now["owner"], true);

    let mut nobody = site.client();
    let (s, _) = nobody
        .send("PATCH", "/me", Some(json!({"name": "Eve"})))
        .await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_model_step_counts_a_personal_login_only_for_just_me() {
    let site = Site::new("setup-model").await;
    let (mut ana, ana_id, _ben, _) = ana_and_ben(&site).await;
    site.core
        .spaces
        .put(
            DEPLOYMENT,
            &personal("be-ana", BackendKind::GithubCopilot, &ana_id),
        )
        .await
        .unwrap();

    let has_model = |v: &Value| v["has_model"].as_bool().unwrap();
    ana.ok("PATCH", "/deployment", Some(json!({"mode": "just_me"})))
        .await;
    assert!(has_model(&ana.ok("GET", "/setup", None).await));
    ana.ok("PATCH", "/deployment", Some(json!({"mode": "team"})))
        .await;
    assert!(!has_model(&ana.ok("GET", "/setup", None).await));
    let shared = Backend {
        person: None,
        ..personal("be-all", BackendKind::Echo, &ana_id)
    };
    site.core.spaces.put(DEPLOYMENT, &shared).await.unwrap();
    assert!(has_model(&ana.ok("GET", "/setup", None).await));
}

/// A form sends the `version` it opened at: a save over a newer change is
/// refused with 409 `changed` and the current object; a form without a
/// version (an older client) saves over it.
#[tokio::test(flavor = "multi_thread")]
async fn a_stale_form_gets_409_changed_with_the_current_object() {
    let site = Site::new("setup-stale").await;
    let (mut ana, _, _, _) = ana_and_ben(&site).await;

    let opened = ana.ok("GET", "/me", None).await["person"].clone();
    let v0 = opened["version"].as_u64().unwrap();
    // Another tab saves first.
    let v = ana
        .ok(
            "PATCH",
            "/me",
            Some(json!({"name": "Ana B", "version": v0})),
        )
        .await;
    assert_eq!(v["version"], v0 + 1);
    // The first form saves with the version it opened at.
    let (s, body) = ana
        .send(
            "PATCH",
            "/me",
            Some(json!({"name": "Ana C", "version": v0})),
        )
        .await;
    assert_eq!(s, StatusCode::CONFLICT);
    assert_eq!(body["code"], "changed");
    assert_eq!(body["current"]["name"], "Ana B");
    assert_eq!(body["current"]["version"], v0 + 1);
    assert_eq!(ana.ok("GET", "/me", None).await["person"]["name"], "Ana B");
    // "Save mine anyway": the form sends the current version.
    let v = ana
        .ok(
            "PATCH",
            "/me",
            Some(json!({"name": "Ana C", "version": v0 + 1})),
        )
        .await;
    assert_eq!(v["name"], "Ana C");
    assert_eq!(v["version"], v0 + 2);
    // An older client sends no version: the last write wins.
    let v = ana.ok("PATCH", "/me", Some(json!({"name": "Ana D"}))).await;
    assert_eq!(v["name"], "Ana D");
    assert_eq!(v["version"], v0 + 3);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_session_cookie_is_secure_behind_https() {
    for (name, address, secure) in [
        ("setup-https", "https://ether.example.test", true),
        ("setup-http", "http://ether.example.test", false),
    ] {
        let site = Site::behind(name, address).await;
        let (code, _) = site.people.new_claim(true).await.unwrap();
        let mut ana = site.client();
        let body = json!({"code": code, "name": "Ana"});
        ana.ok("POST", "/claim", Some(body)).await;
        let cookie = ana.header("set-cookie").unwrap();
        assert_eq!(cookie.contains("; Secure"), secure, "{cookie}");
        assert!(cookie.contains("; HttpOnly"), "{cookie}");
        assert!(cookie.contains("; SameSite=Lax"), "{cookie}");
        assert!(cookie.contains("; Path=/"), "{cookie}");
    }
}

/// The theme is a setting of each person: the system setting until the
/// person picks light or dark, kept on the server, not shared with others.
#[tokio::test(flavor = "multi_thread")]
async fn the_theme_is_kept_per_person() {
    let site = Site::new("setup-theme").await;
    let mut ana = site.client();
    let (code, _) = site.people.new_claim(true).await.unwrap();
    let (s, me) = ana
        .send("POST", "/claim", Some(json!({"code": code, "name": "Ana"})))
        .await;
    assert_eq!(s, StatusCode::OK, "{me}");
    assert_eq!(me["theme"], "system");

    let (s, p) = ana
        .send("PATCH", "/me", Some(json!({"theme": "dark"})))
        .await;
    assert_eq!(s, StatusCode::OK, "{p}");
    assert_eq!(p["theme"], "dark");
    let (_, info) = ana.send("GET", "/me", None).await;
    assert_eq!(info["person"]["theme"], "dark");
    assert_eq!(info["person"]["name"], "Ana", "other fields stay");

    let (s, _) = ana
        .send("PATCH", "/me", Some(json!({"theme": "sepia"})))
        .await;
    assert!(s.is_client_error(), "an unknown theme is refused: {s}");

    let (_, inv) = ana.send("POST", "/invites", None).await;
    let mut ben = site.client();
    let (s, b) = ben
        .send(
            "POST",
            "/claim",
            Some(json!({"code": inv["code"], "name": "Ben"})),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["theme"], "system", "Ana's choice is hers only");
}

/// Which nodes hold a personal space is the choice of its person. What the
/// nodes do then is in `crates/ether-e2e/tests/people.rs`.
#[tokio::test(flavor = "multi_thread")]
async fn a_person_chooses_the_nodes_of_their_own_space() {
    let site = Site::new("setup-nodes").await;
    let (mut ana, _, mut ben, _) = ana_and_ben(&site).await;
    let here = format!("/me/space-nodes/{}", site.core.node_id);
    let mine = json!([site.core.node_id]);
    // The first owner claimed on this node: it holds her space. His has none.
    let me = ana.ok("GET", "/me", None).await;
    assert_eq!(me["person"]["space_nodes"], mine);
    let me = ben.ok("GET", "/me", None).await;
    assert_eq!(me["person"]["space_nodes"], json!([]));

    let p = ben.ok("PUT", &here, None).await;
    assert_eq!(p["space_nodes"], mine);
    let (s, _) = ben.send("PUT", "/me/space-nodes/n-unknown", None).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (s, _) = ben.send("DELETE", &here, None).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "the last node stays");
    let me = ben.ok("GET", "/me", None).await;
    assert_eq!(me["person"]["space_nodes"], mine);
}

#[tokio::test(flavor = "multi_thread")]
async fn only_an_owner_changes_the_deployment() {
    let site = Site::new("setup-deployment").await;
    let (mut ana, _, mut ben, _) = ana_and_ben(&site).await;
    let red = json!({"logo": {"background": "#CC0033", "mark": "#ffffff"}});
    let (s, _) = ben.send("PATCH", "/deployment", Some(red.clone())).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let (s, _) = ben.send("POST", "/invites", None).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    for bad in [
        json!({"logo": {"background": "red", "mark": "#ffffff"}}),
        json!({"helpers_max": 4}),
    ] {
        let (s, v) = ana.send("PATCH", "/deployment", Some(bad)).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    }
    let d = ana.ok("PATCH", "/deployment", Some(red)).await;
    assert_eq!(d["logo"]["background"], "#cc0033");
    let setup = site.client().ok("GET", "/setup", None).await;
    assert_eq!(setup["logo"]["mark"], "#ffffff");
}

/// The leader of the deployment answers for a person. What needs the cookie of
/// the browser runs on the node that gets it.
#[test]
fn a_change_of_a_person_goes_to_the_leader_and_a_sign_in_stays() {
    let runs = |method: &Method, path: &str| rule(FORWARD, method, path).map(|r| r.runs);
    for (method, path) in [
        (Method::GET, "/me"),
        (Method::PATCH, "/me"),
        (Method::PUT, "/me/space-nodes/n-1"),
        (Method::DELETE, "/me/space-nodes/n-1"),
        (Method::GET, "/people"),
        (Method::GET, "/people/p-1/removal"),
        (Method::DELETE, "/people/p-1/access"),
        (Method::PUT, "/people/p-1/access"),
    ] {
        let leader = matches!(runs(&method, path), Some(Runs::Leader { cap: None }));
        assert!(leader, "{method} {path}");
    }
    for (method, path) in [
        (Method::GET, "/setup"),
        (Method::POST, "/claim"),
        (Method::POST, "/claim/check"),
        (Method::PATCH, "/deployment"),
        (Method::POST, "/invites"),
        (Method::POST, "/sign-out"),
        (Method::DELETE, "/me/microsoft"),
        (Method::GET, "/me/devices"),
        (Method::DELETE, "/me/devices/d-1"),
        (Method::POST, "/me/devices/sign-out-others"),
        (Method::POST, "/pair"),
        (Method::POST, "/pair/status"),
        (Method::POST, "/pairings/pa-1"),
        (Method::PUT, "/oidc"),
        (Method::GET, "/oidc/start"),
        (Method::GET, "/oidc/callback"),
    ] {
        assert!(runs(&method, path).is_none(), "{method} {path}");
    }
}
