//! What people do with the work, where two features meet: a request to join a
//! project and its answer in the Inbox. The rest is in the tests of
//! `ether-projects`.

use reqwest::StatusCode;
use serde_json::{Value, json};
use tempfile::TempDir;

use ether_testkit::Client;

use crate::import::{World, world};

/// The project Billing of Ana with the agent. Ben is a member of no project.
async fn billing(tmp: &TempDir) -> (World, String) {
    let mut w = world(tmp).await;
    let ben = w.ben.ok("GET", "/me", None).await["person"]["id"].clone();
    let house = format!("/projects/{}", w.house);
    let leaves = json!({"remove_member": ben});
    w.ana.ok("PATCH", &house, Some(leaves)).await;
    let rook = w.ana.ok("GET", "/agents", None).await[0]["id"].clone();
    let p = json!({"name": "Billing", "host": "github", "repo": "acme/billing", "agent": rook});
    let p = w.ana.ok("POST", "/projects", Some(p)).await;
    (w, p["id"].as_str().unwrap().into())
}

fn ids(v: &Value) -> Vec<String> {
    let all = v.as_array().unwrap().iter();
    all.map(|x| x["id"].as_str().unwrap().to_string()).collect()
}

/// How the directory shows the project `id` to `c`; null if it does not.
async fn found(c: &mut Client, id: &str) -> Value {
    let all = c.ok("GET", "/projects/directory", None).await;
    let one = all.as_array().unwrap().iter().find(|e| e["id"] == id);
    one.cloned().unwrap_or(Value::Null)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_person_finds_a_project_and_asks_to_join() {
    let tmp = TempDir::new().unwrap();
    let (w, p) = billing(&tmp).await;
    let (node, mut ana, mut ben) = (w.node, w.ana, w.ben);
    let at = format!("/projects/{p}");
    let join = format!("{at}/join");
    ana.ok(
        "PATCH",
        &at,
        Some(json!({"description": " Invoices and tax. "})),
    )
    .await;

    // Ben finds it, and nothing of its content: also not its repositories.
    let e = found(&mut ben, &p).await;
    assert_eq!(
        e,
        json!({"id": p, "name": "Billing", "key": "BIL", "description": "Invoices and tax.",
            "members": 1, "admin": "Ana", "standing": "closed"})
    );
    assert_eq!(found(&mut ana, &p).await["standing"], "open");
    let (s, v) = ana.send("POST", &join, Some(json!({}))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");

    // He asks two times: there is one request, and he has no access yet.
    let long = json!({"note": "x".repeat(501)});
    let (s, v) = ben.send("POST", &join, Some(long)).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    let asks = json!({"note": "I do the tax rules."});
    let i = ben.ok("POST", &join, Some(asks.clone())).await;
    ben.ok("POST", &join, Some(asks.clone())).await;
    assert_eq!(found(&mut ben, &p).await["standing"], "asked");
    assert_eq!(ben.ok("GET", "/projects", None).await, json!([]));
    assert_eq!(ben.ok("GET", "/inbox", None).await, json!([]));
    let answer = format!("/s/default/inbox/{}", i["id"].as_str().unwrap());
    let yes = json!({"answer": "Add to the project"});
    let (s, v) = ben.send("POST", &answer, Some(yes.clone())).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "nobody lets themselves in: {v}");

    // He takes it back, and asks again.
    ben.ok("DELETE", &join, None).await;
    assert_eq!(found(&mut ben, &p).await["standing"], "closed");
    assert_eq!(ana.ok("GET", "/inbox", None).await, json!([]));
    let (s, _) = ben.send("DELETE", &join, None).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    ben.ok("POST", &join, Some(asks.clone())).await;

    // Ana declines: he hears it, and does not ask again on the same day.
    let inbox = ana.ok("GET", "/inbox", None).await;
    assert_eq!(inbox[0]["kind"], "join");
    assert_eq!(inbox[0]["title"], "Ben asks to join Billing");
    assert_eq!(inbox[0]["body"], "I do the tax rules.");
    let (s, v) = ana
        .send("POST", &answer, Some(json!({"answer": "Maybe"})))
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    ana.ok("POST", &answer, Some(json!({"answer": "Decline"})))
        .await;
    assert_eq!(found(&mut ben, &p).await["standing"], "declined");
    let news = ben.ok("GET", "/inbox", None).await;
    assert_eq!(
        news[0]["title"],
        "Your request to join Billing was declined"
    );
    assert!(news[0]["resolved"].is_u64(), "{news}");
    let (s, v) = ben.send("POST", &join, Some(asks.clone())).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");

    // A day later he asks again, and Ana adds him.
    let id = i["id"].as_str().unwrap();
    node.app()
        .spaces
        .patch::<ether_data::types::InboxItem>("default", id, json!({"resolved": 1}))
        .await
        .unwrap();
    ben.ok("POST", &join, Some(asks)).await;
    ana.ok("POST", &answer, Some(yes)).await;
    assert_eq!(
        ids(&ben.ok("GET", "/projects", None).await),
        std::slice::from_ref(&p)
    );
    let e = found(&mut ben, &p).await;
    assert_eq!((&e["standing"], &e["members"]), (&json!("open"), &json!(2)));
    let news = ben.ok("GET", "/inbox", None).await;
    assert_eq!(news.as_array().unwrap().len(), 1, "{news}");
    assert_eq!(news[0]["title"], "You are now a member of Billing");
    node.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_directory_keeps_hidden_archived_and_personal_projects_to_their_members() {
    let tmp = TempDir::new().unwrap();
    let (w, p) = billing(&tmp).await;
    let (node, mut ana, mut ben) = (w.node, w.ana, w.ben);
    let at = format!("/projects/{p}");
    let join = format!("{at}/join");
    let ben_id = ben.ok("GET", "/me", None).await["person"]["id"].clone();
    let rook = ana.ok("GET", "/agents", None).await[0]["id"].clone();

    // Nobody but the members and the owner can tell these from no project.
    let changes = [
        (
            "PATCH",
            at.clone(),
            json!({"hidden": true}),
            json!({"hidden": false}),
        ),
        (
            "PATCH",
            at.clone(),
            json!({"acts_as_owner": true}),
            json!({"agent": rook}),
        ),
    ];
    for (method, path, there, back) in changes {
        ana.ok(method, &path, Some(there)).await;
        assert_eq!(found(&mut ben, &p).await, Value::Null);
        assert_eq!(found(&mut ana, &p).await["standing"], "open");
        let hidden = ben.send("POST", &join, Some(json!({}))).await;
        let none = ben
            .send("POST", "/projects/prj_none/join", Some(json!({})))
            .await;
        assert_eq!(hidden, none);
        assert_eq!(hidden.0, StatusCode::NOT_FOUND);
        ana.ok(method, &path, Some(back)).await;
        assert_eq!(found(&mut ben, &p).await["standing"], "closed");
    }

    // An open request closes when a member adds the person in the settings.
    ben.ok("POST", &join, Some(json!({}))).await;
    ana.ok("PATCH", &at, Some(json!({"add_member": ben_id})))
        .await;
    let inbox = ana.ok("GET", "/inbox", None).await;
    assert!(inbox[0]["resolved"].is_u64(), "{inbox}");

    // A member who did not make the project does not hide it.
    let (s, v) = ben.send("PATCH", &at, Some(json!({"hidden": true}))).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{v}");

    // A request of a person who is removed from this Ether closes too.
    ben.ok("PATCH", &at, Some(json!({"remove_member": ben_id})))
        .await;
    ben.ok("POST", &join, Some(json!({}))).await;
    ana.ok(
        "DELETE",
        &format!("/people/{}/access", ben_id.as_str().unwrap()),
        None,
    )
    .await;
    node.sync_people().await.unwrap();
    let inbox = ana.ok("GET", "/inbox", None).await;
    assert!(
        inbox
            .as_array()
            .unwrap()
            .iter()
            .all(|i| i["resolved"].is_u64()),
        "{inbox}"
    );

    ana.ok("POST", &format!("{at}/archive"), None).await;
    assert_eq!(found(&mut ana, &p).await, Value::Null);
    node.stop().await;
}
