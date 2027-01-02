use axum::http::StatusCode;
use ether_data::types::{InboxItem, InboxKind, KeptSandbox, Run, Thread, ThreadState};
use serde_json::{Value, json};

use crate::world::{World, s, world};

async fn helper(w: &World, parent: &Thread, id: &str) -> Thread {
    let mut child = parent.clone();
    child.id = id.into();
    child.title = format!("Subagent {id}");
    child.state = ThreadState::Done;
    child.run = None;
    child.updated = parent.updated + 1;
    child.helper = Some(ether_data::types::HelperOf {
        parent: parent.id.clone(),
        parent_run: parent.run.clone().unwrap_or_default(),
        spent_before: 0,
    });
    w.core.spaces.put(&child.space, &child).await.unwrap();
    child
}

#[tokio::test(flavor = "multi_thread")]
async fn move_projects_the_tree_and_search_and_access_follow_the_new_project() {
    let mut w = world("threads-move").await;
    let old = w.project("Old", &[&w.ben_id]).await;
    let new = w.project("New", &[&w.cy_id]).await;
    w.assign(&w.rook, &[&old, &new]).await;
    let (path, initial) = w.thread(Some(&old), "Move-onlyneedle session").await;
    w.end_run(&initial, 17).await;
    let root_id = s(&initial["thread"]["id"]);
    let team = s(&initial["thread"]["space"]);
    let root: Thread = serde_json::from_value(initial["thread"].clone()).unwrap();
    let child = helper(&w, &root, "move-child").await;
    let grandchild = helper(&w, &child, "move-grandchild").await;
    assert_eq!(grandchild.helper.as_ref().unwrap().parent, child.id);

    let mut child_run = w
        .core
        .spaces
        .get::<Run>(&team, &s(&initial["run"]["id"]))
        .await
        .unwrap()
        .unwrap();
    child_run.id = "move-child-run".into();
    child_run.thread = "move-child".into();
    child_run.number = Some(41);
    w.core.spaces.put(&team, &child_run).await.unwrap();

    let kept = KeptSandbox {
        id: "move-kept-sandbox".into(),
        space: team.clone(),
        thread: "move-child".into(),
        project: Some(old.clone()),
        agent: None,
        person: w.ana_id.clone(),
        origin: child_run.id.clone(),
        since: 1,
        born: 1,
        print: "print".into(),
        node: String::new(),
        run: None,
        ready: false,
        acked: 0,
        warm_until: 0,
        until: 99,
        idle: 1,
        version: 0,
    };
    w.core.spaces.put(&team, &kept).await.unwrap();
    let inbox = InboxItem {
        id: "move-inbox".into(),
        space: team.clone(),
        kind: InboxKind::Question,
        project: Some(old.clone()),
        thread: Some(root_id.clone()),
        run: initial["run"]["id"].as_str().map(str::to_string),
        agent: None,
        person: Some(w.ana_id.clone()),
        title: "A question".into(),
        body: "Question body".into(),
        options: vec![],
        answer: None,
        resolved: None,
        snoozed_until: None,
        created: 1,
        effect: None,
        about: None,
        asker: None,
        pushed: None,
        resolved_by_pr: None,
    };
    w.core.spaces.put(&team, &inbox).await.unwrap();

    let preview = w
        .ana
        .ok("GET", &format!("{path}/move?to={new}"), None)
        .await;
    assert_eq!(preview["to"], new);
    assert_eq!(preview["to_name"], "New");
    assert_eq!(preview["subagents"], 2);
    assert_eq!(preview["readers"], json!(["Ana", "Cy"]));
    assert_eq!(preview["missing_repositories"][0]["name"], "acme/Old");
    assert_eq!(preview["reasons"], json!([]));

    let moved = w
        .ana
        .ok("POST", &format!("{path}/move"), Some(json!({"to":new})))
        .await;
    assert_eq!(moved["thread"]["project"], new);
    assert_eq!(moved["run"]["project"], new);
    assert_eq!(moved["run"]["number"], Value::Null);
    assert!(!moved.to_string().contains("\"name\":\"Old\""));
    assert_eq!(
        moved["events"].as_array().unwrap().last().unwrap()["field"],
        "project"
    );

    for id in [
        &root_id,
        &"move-child".to_string(),
        &"move-grandchild".to_string(),
    ] {
        let saved = w
            .core
            .spaces
            .get::<Thread>(&team, id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(saved.project.as_deref(), Some(new.as_str()));
    }
    let moved_run = w
        .core
        .spaces
        .get::<Run>(&team, "move-child-run")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(moved_run.project.as_deref(), Some(new.as_str()));
    assert_eq!(moved_run.number, None);
    let moved_inbox = w
        .core
        .spaces
        .get::<InboxItem>(&team, "move-inbox")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(moved_inbox.project.as_deref(), Some(new.as_str()));
    assert!(
        w.core
            .spaces
            .get::<KeptSandbox>(&team, &kept.id)
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(*w.moved_sandboxes.destroyed.lock().unwrap(), [kept.id]);

    let (status, _) = w.ben.send("GET", &path, None).await;
    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "the former member cannot read the moved thread"
    );
    w.cy.ok("GET", &path, None).await;
    let old_search = w.ben.ok("GET", "/search?q=Move-onlyneedle", None).await;
    assert!(old_search["hits"].as_array().unwrap().is_empty());
    let new_search = w.cy.ok("GET", "/search?q=Move-onlyneedle", None).await;
    assert!(
        new_search["hits"]
            .as_array()
            .unwrap()
            .iter()
            .any(|hit| hit["thread"] == root_id)
    );
    let next =
        w.cy.ok(
            "POST",
            &format!("{path}/messages"),
            Some(json!({"text":"Work under the new project settings"})),
        )
        .await;
    assert_eq!(next["run"]["project"], new);
}

#[tokio::test(flavor = "multi_thread")]
async fn move_preview_hides_projects_the_person_cannot_read_and_reports_refusals() {
    let mut w = world("threads-move-private").await;
    let old = w.project("Old", &[&w.ben_id]).await;
    let new = w.project("New", &[&w.cy_id]).await;
    w.assign(&w.rook, &[&old, &new]).await;
    let (path, _thread) = w.thread(Some(&old), "A pending session").await;

    let hidden = format!("{path}/move?to={new}");
    let missing = format!("{path}/move?to=no-such-project");
    let (hidden_status, hidden_body) = w.ben.send("GET", &hidden, None).await;
    let (missing_status, missing_body) = w.ben.send("GET", &missing, None).await;
    assert_eq!(hidden_status, StatusCode::NOT_FOUND);
    assert_eq!(missing_status, hidden_status);
    assert_eq!(hidden_body, missing_body);
    assert!(!hidden_body.to_string().contains(&new));

    let preview = w
        .ana
        .ok("GET", &format!("{path}/move?to={new}"), None)
        .await;
    assert!(
        preview["reasons"]
            .as_array()
            .unwrap()
            .iter()
            .any(|reason| reason.as_str().unwrap().contains("every run and subagent"))
    );
    let (status, refused) = w
        .ana
        .send("POST", &format!("{path}/move"), Some(json!({"to":new})))
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(refused["reasons"], preview["reasons"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_run_does_not_start_again_after_a_move() {
    let mut w = world("threads-move-retry").await;
    let old = w.project("Old", &[]).await;
    let new = w.project("New", &[]).await;
    w.assign(&w.rook, &[&old, &new]).await;
    let (path, view) = w.thread(Some(&old), "A session that failed").await;
    let (team, run) = (s(&view["thread"]["space"]), s(&view["run"]["id"]));
    w.end_run(&view, 0).await;
    let failed = json!({"state": "failed"});
    let sp = &w.core.spaces;
    sp.patch::<Run>(&team, &run, failed).await.unwrap();
    let to = Some(json!({"to": new}));
    w.ana.ok("POST", &format!("{path}/move"), to).await;

    let ana = w.core.spaces.get(ether_data::model::DEPLOYMENT, &w.ana_id);
    let ana: ether_data::types::Person = ana.await.unwrap().unwrap();
    let again = ether_runs::retry(&w.core, &ana, &team, &run, false).await;
    let why = again.expect_err("it has the old repositories").to_string();
    assert!(why.contains("moved to another project"), "{why}");
    let text = Some(json!({"text": "Go on"}));
    let next = w.ana.ok("POST", &format!("{path}/messages"), text).await;
    assert_eq!(next["run"]["repos"][0]["name"], "acme/New");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_archived_destination_is_explained_by_the_preview() {
    let mut w = world("threads-move-archived").await;
    let old = w.project("Old", &[&w.ben_id]).await;
    let new = w.project("New", &[&w.cy_id]).await;
    w.assign(&w.rook, &[&old, &new]).await;
    w.archive(&new).await;
    let (path, initial) = w.thread(Some(&old), "Archived destination session").await;
    w.end_run(&initial, 0).await;
    let preview = w
        .ana
        .ok("GET", &format!("{path}/move?to={new}"), None)
        .await;
    assert!(
        preview["reasons"]
            .as_array()
            .unwrap()
            .iter()
            .any(|reason| reason.as_str().unwrap().contains("Unarchive both projects"))
    );
    let (status, refused) = w
        .ana
        .send("POST", &format!("{path}/move"), Some(json!({"to":new})))
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(refused["reasons"], preview["reasons"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_existing_project_thread_in_a_personal_space_cannot_move() {
    let mut w = world("threads-move-personal").await;
    let destination = w.project("New", &[&w.cy_id]).await;
    let (path, _) = w.thread(None, "Personal session").await;
    let preview = w
        .ana
        .ok("GET", &format!("{path}/move?to={destination}"), None)
        .await;
    assert!(
        preview["reasons"]
            .as_array()
            .unwrap()
            .iter()
            .any(|reason| reason.as_str().unwrap().contains("person's own space"))
    );
    let (status, _) = w
        .ana
        .send(
            "POST",
            &format!("{path}/move"),
            Some(json!({"to":destination})),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
}
