//! A work item: who has it, who made it, and what it cost.

use axum::http::StatusCode;
use ether_data::model::DEFAULT_SPACE as TEAM;
use serde_json::{Value, json};

use crate::world::*;

#[tokio::test(flavor = "multi_thread")]
async fn a_work_item_has_an_assignee_a_creator_and_its_cost() {
    let mut w = world("threads-items").await;
    let p = w.project("Billing", &[]).await;
    let wren = w.agent("Wren").await;
    let item = json!({"project": p, "title": "Round the cents"});
    let item = w.ana.ok("POST", "/work", Some(item)).await;
    assert_eq!(item["created_by"], w.ana_id);
    assert_eq!(item["assignee"], Value::Null);
    let path = format!("/work/{}", s(&item["id"]));
    let to_ben = json!({"assignee": {"kind": "person", "person": w.ben_id}});
    let to_wren = json!({"assignee": {"kind": "agent", "agent": wren}});

    // It goes only to who may work in the project.
    let no = StatusCode::BAD_REQUEST;
    for (who, why) in [
        (&to_ben, "Ben is not a member of project Billing"),
        (&to_wren, "Wren is not assigned to project Billing"),
    ] {
        let v = gets(&mut w.ana, no, "PATCH", &path, who.clone()).await;
        assert!(s(&v["message"]).contains(why), "{v}");
        let mut new = who.clone();
        new["project"] = json!(p);
        new["title"] = json!("Mine");
        gets(&mut w.ana, no, "POST", "/work", new).await;
    }
    // And a person who is not a member changes nothing.
    for body in [to_ben.clone(), json!({"unassign": true})] {
        gets(&mut w.ben, StatusCode::FORBIDDEN, "PATCH", &path, body).await;
    }

    w.members(&p, &[&w.ana_id, &w.ben_id]).await;
    let v = w.ben.ok("PATCH", &path, Some(to_ben)).await;
    assert_eq!(v["assignee"]["person"], w.ben_id);
    let nobody = json!({"unassign": true});
    let v = w.ben.ok("PATCH", &path, Some(nobody)).await;
    assert_eq!(v["assignee"], Value::Null);

    // The agent that has the item works on it.
    w.assign(&wren, &[&p]).await;
    w.ben.ok("PATCH", &path, Some(to_wren)).await;
    let v = w.ben.ok("POST", &format!("{path}/start"), None).await;
    let at = format!("/s/{TEAM}/threads/{}", s(&v["thread"]["id"]));
    let view = w.ben.ok("GET", &at, None).await;
    assert_eq!(view["run"]["acts_as"]["agent"], wren);

    // The spend is of all its runs.
    w.end_run(&view, 120).await;
    let more = json!({"text": "And the tax"});
    w.ben
        .ok("POST", &format!("{at}/messages"), Some(more))
        .await;
    let view = w.ben.ok("GET", &at, None).await;
    w.end_run(&view, 45).await;
    let all = w.ana.ok("GET", "/work", None).await;
    let r = &all[0];
    assert_eq!(
        (&r["spent_cents"], &r["runs"], &r["run_number"]),
        (&json!(165), &json!(2), &json!(2)),
        "{all}"
    );

    // An item with no assignee goes to the project's agent when it starts.
    let new = json!({"project": p, "title": "Add the tax", "start": true});
    let v = w.ana.ok("POST", "/work", Some(new)).await;
    assert_eq!(v["assignee"]["agent"], w.rook);
    // It has a thread now, and gets no second one.
    let again = format!("/work/{}/start", s(&v["id"]));
    gets(&mut w.ana, no, "POST", &again, json!({})).await;
}
