use axum::http::StatusCode;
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

#[tokio::test]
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
