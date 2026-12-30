use axum::http::StatusCode;
use ether_data::model::DEFAULT_SPACE as TEAM;
use ether_data::types::Watermark;
use serde_json::json;

use crate::world::*;

#[tokio::test]
async fn a_project_is_changed_only_by_those_who_may() {
    let mut w = world("projects-1").await;
    let p = w.project("Billing").await;
    let at = format!("/projects/{p}");

    // Not a member: not in the list, and no change. The owner sees all.
    assert!(ids(&w.ben.ok("GET", "/projects", None).await).is_empty());
    let name = json!({"name": "Mine"});
    gets(&mut w.ben, StatusCode::FORBIDDEN, "PATCH", &at, name).await;
    assert_eq!(w.stored(&p).await.name, "Billing");
    let add = json!({"add_member": "p-nobody"});
    gets(&mut w.ana, StatusCode::NOT_FOUND, "PATCH", &at, add).await;
    let add = json!({"add_member": w.ben_id});
    w.ana.ok("PATCH", &at, Some(add)).await;
    let his = ids(&w.ben.ok("GET", "/projects", None).await);
    assert_eq!(his, std::slice::from_ref(&p));

    // A member who did not make it: does not hide it, archive it or remove
    // others.
    for (method, path, body) in [
        ("PATCH", at.clone(), json!({"hidden": true})),
        ("PATCH", at.clone(), json!({"remove_member": w.ana_id})),
        ("POST", format!("{at}/archive"), json!({})),
        ("POST", format!("{at}/unarchive"), json!({})),
    ] {
        gets(&mut w.ben, StatusCode::FORBIDDEN, method, &path, body).await;
    }
    // Who is no member removes nobody either.
    let ana = json!({"remove_member": w.ana_id});
    gets(&mut w.cy, StatusCode::FORBIDDEN, "PATCH", &at, ana).await;
    let stays = w.stored(&p).await;
    assert_eq!((stays.members.len(), stays.archived), (2, None));

    // They can leave. The last member stays.
    let leave = json!({"remove_member": w.ben_id});
    w.ben.ok("PATCH", &at, Some(leave)).await;
    let last = json!({"remove_member": w.ana_id});
    gets(&mut w.ana, StatusCode::BAD_REQUEST, "PATCH", &at, last).await;

    // An archived project is read-only until it comes back.
    w.ana.ok("POST", &format!("{at}/archive"), None).await;
    let name = json!({"name": "Bills"});
    gets(&mut w.ana, StatusCode::CONFLICT, "PATCH", &at, name.clone()).await;
    w.ana.ok("POST", &format!("{at}/unarchive"), None).await;
    w.ana.ok("PATCH", &at, Some(name)).await;
}

/// A form sends the `version` it opened at: a save over a newer change is
/// refused with 409 `changed` and the current object; a form without a
/// version (an older client) saves over it.
#[tokio::test]
async fn a_stale_form_of_a_project_gets_409_changed() {
    let mut w = world("projects-2").await;
    let p = json!({"name": "App", "host": "github", "repo": "team/app"});
    let p = w.ana.ok("POST", "/projects", Some(p)).await;
    let path = format!("/projects/{}", s(&p["id"]));
    let pv = p["version"].as_u64().unwrap();
    let two = json!({"name": "App 2", "version": pv});
    w.ana.ok("PATCH", &path, Some(two)).await;
    let three = json!({"name": "App 3", "version": pv});
    let (st, body) = w.ana.send("PATCH", &path, Some(three)).await;
    assert_eq!(st, StatusCode::CONFLICT);
    assert_eq!(body["current"]["name"], "App 2");
}

/// With several Azure DevOps organizations a repository can have its
/// organization in front.
#[tokio::test(flavor = "multi_thread")]
async fn a_project_takes_both_forms_of_an_azure_devops_name() {
    let mut w = world("projects-3").await;
    let repo = |n: &str| json!({"host": "azure_devops", "name": n});
    let p = json!({"name": "Shop", "repos": [repo("shop/app"), repo("globex/shop/site")]});
    let p = w.ana.ok("POST", "/projects", Some(p)).await;
    assert_eq!(p["repos"][0]["name"], "shop/app");
    assert_eq!(p["repos"][1]["name"], "globex/shop/site");
}

/// The people whose events start work, and a repository that is added later:
/// it has events only from then on.
#[tokio::test]
async fn a_project_names_more_trusted_authors_and_repositories() {
    let mut w = world("projects-4").await;
    let p = json!({"name": "App", "host": "github", "repo": "acme/app"});
    let id = s(&w.ana.ok("POST", "/projects", Some(p)).await["id"]);
    let path = format!("/projects/{id}");

    let more = json!({"trusted_authors": [" @Ben ", "ben", "", "deps[bot]"]});
    let p = w.ana.ok("PATCH", &path, Some(more)).await;
    assert_eq!(p["trusted_authors"], json!(["Ben", "deps[bot]"]));
    let many: Vec<String> = (0..101).map(|i| format!("u{i}")).collect();
    let many = json!({"trusted_authors": many});
    gets(&mut w.ana, StatusCode::BAD_REQUEST, "PATCH", &path, many).await;

    let repos =
        json!([{"host": "github", "name": "acme/app"}, {"host": "github", "name": "acme/site"}]);
    w.ana
        .ok("PATCH", &path, Some(json!({"repos": repos})))
        .await;
    let wm = format!("wm_{id}_github:acme/site");
    let wm: Option<Watermark> = w.core.spaces.get(TEAM, &wm).await.unwrap();
    assert!(
        wm.is_some_and(|m| m.from > 0),
        "the change of the list sets it"
    );
}
