use axum::http::StatusCode;
use ether_data::model::DEPLOYMENT;
use ether_data::types::Deployment;
use ether_projects::assign_agents;
use serde_json::{Value, json};

use crate::world::*;

#[tokio::test]
async fn only_an_owner_changes_an_agent() {
    let mut w = world("agents-1").await;
    let at = format!("/agents/{}", w.rook);
    let new = json!({"name": "Wren", "backend": "be-echo", "projects": []});
    for (method, path, body) in [
        ("POST", "/agents".to_string(), new),
        ("PATCH", at.clone(), json!({"stopped": true})),
        ("POST", format!("{at}/check"), json!({})),
    ] {
        gets(&mut w.ben, StatusCode::FORBIDDEN, method, &path, body).await;
    }
    let all = w.ana.ok("GET", "/agents", None).await;
    assert_eq!(ids(&all), [w.rook.clone()]);
    assert_eq!(all[0]["stopped"], false);
    let stopped = w.ana.ok("PATCH", &at, Some(json!({"stopped": true}))).await;
    assert_eq!(stopped["stopped"], true);

    // The model of a person is for that person only.
    let new = json!({"name": "Wren", "backend": "be-ana", "projects": []});
    gets(
        &mut w.ana,
        StatusCode::BAD_REQUEST,
        "POST",
        "/agents",
        new.clone(),
    )
    .await;
    gets(&mut w.ana, StatusCode::BAD_REQUEST, "PATCH", &at, new).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_agent_shows_its_work_only_to_the_members_of_the_project() {
    let mut w = world("agents-2").await;
    let p = w.project("Billing").await;
    w.run("r1", &p, "running", false).await;
    w.run("r2", &p, "running", true).await;
    let runs = format!("/agents/{}/runs", w.rook);

    let a = w.ana.ok("GET", "/agents", None).await[0].clone();
    assert_eq!(a["projects"], json!([p]));
    assert_eq!(a["working"]["project"], json!(p), "{a}");
    assert_eq!(a["working"]["run_number"], 1);
    // A helper is a part of the run that started it.
    assert_eq!(ids(&w.ana.ok("GET", &runs, None).await), ["r1"]);

    let a = w.ben.ok("GET", "/agents", None).await[0].clone();
    assert_eq!(a["working"], Value::Null, "{a}");
    assert_eq!(a["last_run"], Value::Null);
    assert!(ids(&w.ben.ok("GET", &runs, None).await).is_empty());
}

/// Data from before the access checks: a project whose agent does not list
/// it. The upgrade adds it once, so what an owner takes off later stays off.
#[tokio::test]
async fn the_upgrade_gives_an_agent_its_projects_once() {
    let mut w = world("agents-3").await;
    let p = json!({"name": "Docs", "host": "github", "repo": "acme/docs", "agent": w.rook});
    let p = s(&w.ben.ok("POST", "/projects", Some(p)).await["id"]);
    let at = format!("/agents/{}", w.rook);
    let upgraded = |yes: bool| json!({ "agents_assigned": yes });
    let set = async |yes| {
        let spaces = &w.core.spaces;
        spaces
            .patch::<Deployment>(DEPLOYMENT, "deployment", upgraded(yes))
            .await
            .unwrap();
        assign_agents(&w.core).await.unwrap();
        let d = spaces
            .get::<Deployment>(DEPLOYMENT, "deployment")
            .await
            .unwrap()
            .unwrap();
        assert!(d.agents_assigned);
    };
    set(true).await;
    let listed = w.ana.ok("GET", "/agents", None).await[0]["projects"].clone();
    assert_eq!(listed, json!([]), "the upgrade ran already");
    set(false).await;
    let listed = w.ana.ok("GET", "/agents", None).await[0]["projects"].clone();
    assert_eq!(listed, json!([p]));

    let none = Some(json!({"projects": []}));
    w.ana.ok("PATCH", &at, none).await;
    assign_agents(&w.core).await.unwrap();
    let listed = w.ana.ok("GET", "/agents", None).await[0]["projects"].clone();
    assert_eq!(listed, json!([]), "once only");
}
