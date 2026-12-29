use axum::http::StatusCode;
use ether_data::model::DEFAULT_SPACE as TEAM;
use ether_data::types::InboxItem;
use ether_testkit::Client;
use ether_work::join::{ADD, DECLINE, answered};
use serde_json::{Value, json};

use crate::world::*;

/// How the directory shows the project `id` to `c`; null if it does not.
async fn found(c: &mut Client, id: &str) -> Value {
    let all = c.ok("GET", "/projects/directory", None).await;
    let one = all.as_array().unwrap().iter().find(|e| e["id"] == id);
    one.cloned().unwrap_or(Value::Null)
}

#[tokio::test]
async fn a_request_waits_for_its_answer() {
    let mut w = world("directory-1").await;
    let p = w.project("Billing").await;
    let join = format!("/projects/{p}/join");
    assert_eq!(
        found(&mut w.ben, &p).await,
        json!({"id": p, "name": "Billing", "key": "BIL", "description": "",
            "members": 1, "admin": "Ana", "standing": "closed"})
    );
    assert_eq!(found(&mut w.ana, &p).await["standing"], "open");
    gets(
        &mut w.ana,
        StatusCode::BAD_REQUEST,
        "POST",
        &join,
        json!({}),
    )
    .await;
    let long = json!({"note": "x".repeat(501)});
    gets(&mut w.ben, StatusCode::BAD_REQUEST, "POST", &join, long).await;

    // Asked two times, there is one request, and it gives no access.
    let i = w
        .ben
        .ok("POST", &join, Some(json!({"note": " Tax "})))
        .await;
    let again = w.ben.ok("POST", &join, Some(json!({"note": "New"}))).await;
    assert_eq!(i, again);
    assert_eq!((&i["body"], &i["person"]), (&json!("Tax"), &Value::Null));
    assert_eq!(found(&mut w.ben, &p).await["standing"], "asked");
    assert_eq!(found(&mut w.cy, &p).await["standing"], "closed");
    assert_eq!(w.stored(&p).await.members, [w.ana_id.clone()]);

    // Only the one who asked takes it back.
    let (st, _) = w.cy.send("DELETE", &join, None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    w.ben.ok("DELETE", &join, None).await;
    assert_eq!(found(&mut w.ben, &p).await["standing"], "closed");

    // Declined: not again on the same day.
    let id = s(&w.ben.ok("POST", &join, Some(json!({}))).await["id"]);
    let item = w.request(&id).await;
    assert!(answered(&w.core, &item, Some("Maybe")).await.is_err());
    answered(&w.core, &item, Some(DECLINE)).await.unwrap();
    let closed = json!({"resolved": ether_data::util::now_ms(), "answer": DECLINE});
    let spaces = &w.core.spaces;
    spaces.patch::<InboxItem>(TEAM, &id, closed).await.unwrap();
    assert_eq!(found(&mut w.ben, &p).await["standing"], "declined");
    gets(
        &mut w.ben,
        StatusCode::BAD_REQUEST,
        "POST",
        &join,
        json!({}),
    )
    .await;
    assert_eq!(w.stored(&p).await.members, [w.ana_id.clone()]);

    // A day later he asks again, and is added.
    spaces
        .patch::<InboxItem>(TEAM, &id, json!({"resolved": 1}))
        .await
        .unwrap();
    w.ben.ok("POST", &join, Some(json!({}))).await;
    let item = w.request(&id).await;
    answered(&w.core, &item, Some(ADD)).await.unwrap();
    let e = found(&mut w.ben, &p).await;
    assert_eq!((&e["standing"], &e["members"]), (&json!("open"), &json!(2)));
}

#[tokio::test]
async fn a_hidden_or_personal_project_looks_like_no_project() {
    let mut w = world("directory-2").await;
    let p = w.project("Billing").await;
    let at = format!("/projects/{p}");
    let join = format!("{at}/join");
    for (there, back) in [
        (json!({"hidden": true}), json!({"hidden": false})),
        (json!({"acts_as_owner": true}), json!({"agent": w.rook})),
    ] {
        w.ana.ok("PATCH", &at, Some(there)).await;
        assert_eq!(found(&mut w.ben, &p).await, Value::Null);
        assert_eq!(found(&mut w.ana, &p).await["standing"], "open");
        let hidden = w.ben.send("POST", &join, Some(json!({}))).await;
        let none = "/projects/prj_none/join";
        let none = w.ben.send("POST", none, Some(json!({}))).await;
        assert_eq!(hidden, none);
        assert_eq!(hidden.0, StatusCode::NOT_FOUND);
        w.ana.ok("PATCH", &at, Some(back)).await;
        assert_eq!(found(&mut w.ben, &p).await["standing"], "closed");
    }

    // An open request closes when a member adds the person in the settings.
    let id = s(&w.ben.ok("POST", &join, Some(json!({}))).await["id"]);
    let add = json!({"add_member": w.ben_id});
    w.ana.ok("PATCH", &at, Some(add)).await;
    assert!(w.request(&id).await.resolved.is_some());

    w.ana.ok("POST", &format!("{at}/archive"), None).await;
    assert_eq!(found(&mut w.ana, &p).await, Value::Null);
}
