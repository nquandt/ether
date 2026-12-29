//! Who may see and change what starts work by itself.

use axum::http::{Method, StatusCode};
use ether_data::model::DEFAULT_SPACE as TEAM;
use ether_data::types::{EventKind, OutsideItem, Project, Schedule, Trigger, WorkItem};
use ether_testkit::{Client, person};
use serde_json::{Value, json};

use crate::world::{repo, world};

/// Ben is a member of the deployment, but not of the project of Ana: for him
/// it is not there. In an archived project, nobody adds or changes anything.
#[tokio::test]
async fn only_the_people_of_an_open_project_change_what_starts_by_itself() {
    let mut w = world("auto-access", repo("azure_devops", "Web App/app")).await;
    let ben = person(&w.core, "Ben", false).await;
    let mut ben = Client::direct(w.router.clone()).signed_in(&ben);
    let mut nobody = Client::direct(w.router.clone());
    let p = format!("/projects/{}", w.pid);
    let schedule = json!({"name": "Report", "task": "Write it", "every_minutes": 60});
    let trigger = json!({"name": "Triage", "on": "issue", "task": "Look at it"});
    let sch =
        w.c.ok("POST", &format!("{p}/schedules"), Some(schedule.clone()))
            .await;
    let trg =
        w.c.ok("POST", &format!("{p}/triggers"), Some(trigger.clone()))
            .await;
    let id = |v: &Value| v["id"].as_str().unwrap().to_string();
    let (sch, trg) = (id(&sch), id(&trg));
    let item: OutsideItem = serde_json::from_value(json!({
        "id": "out-1", "space": TEAM, "project": w.pid, "event": "ado:web app:workitem:1",
        "on": EventKind::Issue, "number": 1, "title": "Help", "body": "", "url": "",
        "author": "mallory", "author_id": "", "unchecked": false, "at": 1, "created": 1,
        "resolved": null, "threads": [],
    }))
    .unwrap();
    w.put(TEAM, &item).await;
    let copy: WorkItem = serde_json::from_value(json!({
        "id": "wi-1", "project": w.pid, "key": "AB#1", "title": "Help", "body": "",
        "state": "todo", "thread": null, "prs": [], "created": 1, "updated": 1,
    }))
    .unwrap();
    w.put(TEAM, &copy).await;

    let source = json!({"host": "azure_devops", "project": "Web App"});
    let reads = [
        format!("{p}/schedules"),
        format!("{p}/triggers"),
        format!("{p}/outside"),
        format!("{p}/work-source"),
        "/work/wi-1/source-comments".into(),
    ];
    let writes = [
        (Method::POST, format!("{p}/schedules"), Some(schedule)),
        (Method::DELETE, format!("{p}/schedules/{sch}"), None),
        (Method::POST, format!("{p}/triggers"), Some(trigger)),
        (Method::DELETE, format!("{p}/triggers/{trg}"), None),
        (
            Method::POST,
            format!("{p}/outside/out-1"),
            Some(json!({"start": false})),
        ),
        (Method::PUT, format!("{p}/work-source"), Some(source)),
        (Method::DELETE, format!("{p}/work-source"), None),
        (Method::POST, format!("{p}/work-source/sync"), None),
    ];
    let gets = reads.iter().map(|r| (Method::GET, r.clone(), None));
    for (m, path, body) in gets.chain(writes.clone()) {
        let (s, v) = nobody.send(m.as_str(), &path, body.clone()).await;
        assert_eq!(s, StatusCode::UNAUTHORIZED, "{m} {path}: {v}");
        let (s, v) = ben.send(m.as_str(), &path, body).await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{m} {path}: {v}");
    }

    let archived = json!({"archived": 1});
    w.patch::<Project>(&w.pid, archived).await;
    for path in &reads {
        w.c.ok("GET", path, None).await;
    }
    for (m, path, body) in writes {
        let (s, v) = w.c.send(m.as_str(), &path, body).await;
        assert!(s.is_client_error(), "{m} {path}: {s} {v}");
    }
    assert_eq!(w.all::<Schedule>().await.len(), 1);
    assert_eq!(w.all::<Trigger>().await.len(), 1);
    assert_eq!(w.all::<OutsideItem>().await[0].resolved, None);
}
