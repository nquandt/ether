//! An owner removes a person in one step: who may, in which order, and a
//! removal that did not come to its end goes on. The test calls `resume` where
//! the order matters, so no test waits for a timer. A whole removal in a node
//! with real runs is in `crates/ether-e2e/tests/people.rs`.

use ether_data::model::{DEFAULT_SPACE, DEPLOYMENT};
use ether_data::types::*;
use ether_lease::Role;
use ether_people::testing::add_run;
use ether_people::{No, remove, resume};
use ether_testkit::{Someone, person};
use reqwest::StatusCode;
use serde_json::{Value, json};

use crate::leaving::ask_to_join;
use crate::world::Site;

/// Ana, the owner, and Ben.
async fn people(site: &Site) -> (Someone, Someone) {
    let ana = person(&site.core, "Ana", true).await;
    (ana, person(&site.core, "Ben", false).await)
}

async fn read(site: &Site, id: &str) -> Person {
    let p = site.core.spaces.get::<Person>(DEPLOYMENT, id).await;
    p.unwrap().expect("the person")
}

/// A project of the team with these members, which acts as an agent.
async fn add_project(site: &Site, id: &str, members: &[&str]) {
    let p: Project = serde_json::from_value(json!({
        "id": id, "space": DEFAULT_SPACE, "name": id, "key": "DOC", "repos": [],
        "acts_as": {"kind": "agent", "agent": "ag-rook"}, "members": members,
        "next_item": 1, "created": 1,
    }))
    .unwrap();
    site.core.spaces.insert(DEFAULT_SPACE, &p).await.unwrap();
}

/// A model, a Git account and a Microsoft account of `person`, as the
/// sign-ins keep them.
async fn accounts(site: &Site, person: &str) {
    let sp = &site.core.spaces;
    let secret = |id: &str| Secret {
        id: id.into(),
        value: "a-secret".into(),
        created: 1,
    };
    let b: Backend = serde_json::from_value(json!({
        "id": "be-ben", "name": "Mine", "kind": "echo", "models": ["echo"],
        "default_model": "echo", "person": person, "base_url": null,
        "provider": null, "has_secret": true, "created": 1,
    }))
    .unwrap();
    sp.insert(DEPLOYMENT, &b).await.unwrap();
    sp.insert(DEPLOYMENT, &secret("be-ben")).await.unwrap();
    let g: GitConn = serde_json::from_value(json!({
        "id": "git-ben", "host": "github", "auth": "pat", "login": "ben",
        "org": null, "person": person, "created": 1,
    }))
    .unwrap();
    sp.insert(DEPLOYMENT, &g).await.unwrap();
    sp.insert(DEPLOYMENT, &secret("git-ben")).await.unwrap();
    let m = MsAccount {
        id: person.into(),
        person: person.into(),
        sealed: "sealed".into(),
        account: None,
        updated: 1,
    };
    sp.insert(DEPLOYMENT, &m).await.unwrap();
}

async fn accounts_left(site: &Site, person: &str) -> Vec<&'static str> {
    let sp = &site.core.spaces;
    let d = DEPLOYMENT;
    let mut left = Vec::new();
    if sp.get::<Backend>(d, "be-ben").await.unwrap().is_some() {
        left.push("backend");
    }
    if sp.get::<Secret>(d, "be-ben").await.unwrap().is_some() {
        left.push("backend secret");
    }
    if sp.get::<GitConn>(d, "git-ben").await.unwrap().is_some() {
        left.push("git");
    }
    if sp.get::<Secret>(d, "git-ben").await.unwrap().is_some() {
        left.push("git secret");
    }
    if sp.get::<MsAccount>(d, person).await.unwrap().is_some() {
        left.push("microsoft");
    }
    left
}

#[tokio::test(flavor = "multi_thread")]
async fn only_an_owner_removes_and_never_the_last_one_or_themselves() {
    let site = Site::new("removal-owners").await;
    let (ana, ben) = people(&site).await;
    let (ana_id, ben_id) = (ana.id.clone(), ben.id.clone());
    let mut ana = site.client().signed_in(&ana);
    let mut ben = site.client().signed_in(&ben);
    let access = |id: &str| format!("/people/{id}/access");

    for (method, path) in [
        ("GET", format!("/people/{ana_id}/removal")),
        ("DELETE", access(&ana_id)),
        ("DELETE", access(&ben_id)),
        ("PUT", access(&ben_id)),
    ] {
        let (s, v) = ben.send(method, &path, None).await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{method} {path}: {v}");
    }
    let (s, v) = ana.send("DELETE", &access(&ana_id), None).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert!(v.to_string().contains("yourself"), "{v}");
    let plan = ana
        .ok("GET", &format!("/people/{ana_id}/removal"), None)
        .await;
    assert_eq!(plan["last_owner"], true);
    for (method, path) in [
        ("GET", "/people/p-none/removal".to_string()),
        ("DELETE", access("p-none")),
        ("PUT", access("p-none")),
    ] {
        let (s, _) = ana.send(method, &path, None).await;
        assert_eq!(s, StatusCode::NOT_FOUND, "{method} {path}");
    }

    // Two owners remove each other at the same moment: one of them stays.
    let sp = &site.core.spaces;
    sp.patch::<Person>(DEPLOYMENT, &ben_id, json!({"owner": true}))
        .await
        .unwrap();
    let (a, b) = (read(&site, &ana_id).await, read(&site, &ben_id).await);
    // A store that moves lets reads through and no write: so each removal has
    // read the people, if it may, before the other one writes.
    let moves = sp.gate.write().await;
    let mut both = std::pin::pin!(async {
        tokio::join!(
            remove(&site.people, &a, &ben_id),
            remove(&site.people, &b, &ana_id)
        )
    });
    assert!(futures_util::poll!(both.as_mut()).is_pending());
    drop(moves);
    let (x, y) = both.await;
    assert_eq!(
        usize::from(x.is_ok()) + usize::from(y.is_ok()),
        1,
        "{x:?} {y:?}"
    );
    let no = if x.is_ok() { y } else { x };
    assert!(matches!(no, Err(No::NotOwner)), "{no:?}");
}

/// The node stopped after the first write: the person is out at once, and
/// the next look finishes the rest. A person whom an older version removed
/// stays as they are until an owner removes them again.
#[tokio::test(flavor = "multi_thread")]
async fn a_removal_that_stopped_in_the_middle_goes_on() {
    let site = Site::new("removal-resumes").await;
    let (ana, ben) = people(&site).await;
    let (ana_id, ben_id) = (ana.id.clone(), ben.id.clone());
    let mut ben = site.client().signed_in(&ben);
    accounts(&site, &ben_id).await;
    let docs = "pr-docs";
    add_project(&site, docs, &[&ben_id]).await;
    let sp = &site.core.spaces;

    // Removed by a version before this one: the background job leaves it.
    let old = json!({"removed": true, "inactive": true});
    sp.patch::<Person>(DEPLOYMENT, &ben_id, old).await.unwrap();
    resume(&site.people).await;
    assert_eq!(accounts_left(&site, &ben_id).await.len(), 5);
    assert!(read(&site, &ben_id).await.cleared.is_none());
    // His session is still there, but it opens nothing.
    let (s, _) = ben.send("GET", "/people", None).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);

    let first = json!({"owner": false, "removed_at": 5, "removed_by": ana_id});
    sp.patch::<Person>(DEPLOYMENT, &ben_id, first)
        .await
        .unwrap();
    resume(&site.people).await;
    assert_eq!(accounts_left(&site, &ben_id).await, Vec::<&str>::new());
    let p = sp
        .get::<Project>(DEFAULT_SPACE, docs)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(p.members, [ana_id]);
    let p = read(&site, &ben_id).await;
    assert!(p.cleared.is_some());
    assert_eq!(p.removed_at, Some(5));
}

/// Each step ends what it finds, and a space that no node leads holds up only
/// the step that needs it: the removal is complete once that space is back.
#[tokio::test(flavor = "multi_thread")]
async fn a_space_without_a_node_holds_up_only_its_own_step() {
    let site = Site::new("removal-space").await;
    let (ana, ben) = people(&site).await;
    let mut ana_c = site.client().signed_in(&ana);
    let mut ben_c = site.client().signed_in(&ben);
    let here = format!("/me/space-nodes/{}", site.core.node_id);
    ben_c.ok("PUT", &here, None).await;
    accounts(&site, &ben.id).await;
    site.leaving.sign_in(&ben.id);
    add_project(&site, "pr-both", &[&ana.id, &ben.id]).await;
    add_project(&site, "pr-hers", &[&ana.id]).await;
    let asks = ask_to_join(&site.core, "pr-hers", &ben.id).await;
    let own = ben.space.as_str();
    for (space, id) in [(DEFAULT_SPACE, "run-team"), (own, "run-own")] {
        add_run(&site.core, space, id, &ben.id, RunState::Queued).await;
    }
    let sp = &site.core.spaces;

    sp.forget(own);
    let access = format!("/people/{}/access", ben.id);
    let p = ana_c.ok("DELETE", &access, None).await;
    assert_eq!(p["removed"], true);
    assert_eq!(p["removed_by"], ana.id.as_str());
    assert!(p.get("cleared").is_none_or(Value::is_null), "{p}");
    let (s, _) = ben_c.send("GET", "/me", None).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    assert_eq!(accounts_left(&site, &ben.id).await, Vec::<&str>::new());
    assert!(!site.leaving.signs_in(&ben.id), "no sign-in waits");
    let run = sp.get::<Run>(DEFAULT_SPACE, "run-team").await.unwrap();
    assert_eq!(run.unwrap().state, RunState::Stopped);
    let both = sp.get::<Project>(DEFAULT_SPACE, "pr-both").await.unwrap();
    assert_eq!(both.unwrap().members, [ana.id.as_str()]);
    let asks = sp.get::<InboxItem>(DEFAULT_SPACE, &asks).await.unwrap();
    assert!(asks.unwrap().resolved.is_some(), "the request is closed");

    // Nobody leads it yet: the next look changes nothing. Then it does.
    resume(&site.people).await;
    assert_eq!(read(&site, &ben.id).await.cleared, None);
    sp.set_role(own, Role::Leader { epoch: 1 << 40 }).await;
    resume(&site.people).await;
    let run = sp.get::<Run>(own, "run-own").await.unwrap();
    assert_eq!(run.unwrap().state, RunState::Stopped);
    assert!(read(&site, &ben.id).await.cleared.is_some());
}
