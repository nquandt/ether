use super::world::{World, world};
use axum::http::StatusCode;
use ether_data::model::{Cmd, DEFAULT_SPACE as TEAM, ThreadTagEditor};
use ether_data::types::{Agent, Project, Run, Thread, ThreadEvent};
use ether_data::util::{new_id, now_ms};
use serde_json::json;

async fn person_tags(w: &World, thread: &str, expected: &[&str], tags: &[&str], added: &[&str]) {
    w.core
        .spaces
        .write(
            TEAM,
            Cmd::ThreadTags {
                id: thread.into(),
                expected: expected.iter().map(|tag| (*tag).into()).collect(),
                tags: tags.iter().map(|tag| (*tag).into()).collect(),
                editor: ThreadTagEditor::Person {
                    person: w.ana_id.clone(),
                    added: added.iter().map(|tag| (*tag).into()).collect(),
                },
                at: now_ms(),
                event_id: new_id("the"),
                patch: json!({}),
                events: Vec::new(),
            },
        )
        .await
        .unwrap();
}

#[tokio::test]
async fn project_agents_add_tags_their_run_and_a_person_can_remove_them() {
    let w = world("thread-agent-tags").await;
    let tags = json!({"tags": ["Review", "Home"]});
    let answer = w.agent_run.ok("ether_thread_tag", tags.clone()).await;
    assert_eq!(answer["result"], "ok");
    assert_eq!(answer["text"], "Added tags: Review, Home.");
    // Replaying the same call does not add a second event.
    assert_eq!(w.agent_run.ok("ether_thread_tag", tags).await, answer);

    let sp = &w.core.spaces;
    let thread = sp
        .get::<Thread>(TEAM, &w.agent_run.thread)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(thread.tags, ["Review", "Home"]);
    assert_eq!(thread.agent_tags, ["Review", "Home"]);
    let events = sp
        .first::<ThreadEvent>(TEAM, Some(&w.agent_run.thread))
        .await
        .unwrap();
    let tag_event = events.iter().find(|event| event.worker.is_some()).unwrap();
    assert_eq!(tag_event.worker.as_deref(), Some("Rook"));
    assert_eq!(tag_event.run.as_deref(), Some(w.agent_run.run.as_str()));
    assert_eq!(tag_event.added, [json!("Review"), json!("Home")]);

    person_tags(&w, &w.agent_run.thread, &["Review", "Home"], &["Home"], &[]).await;
    let thread = sp
        .get::<Thread>(TEAM, &w.agent_run.thread)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(thread.agent_tags, ["Home"]);
    assert_eq!(thread.rejected_agent_tags, ["Review"]);
    let why = w
        .agent_run
        .refused("ether_thread_tag", json!({"tags": ["Review", "Other"]}))
        .await;
    assert!(why.contains("removed the tag 'Review'"), "{why}");

    // Explicitly adding the removed tag back makes it a person's tag; it is
    // no longer marked as proposed by the agent.
    person_tags(
        &w,
        &w.agent_run.thread,
        &["Home"],
        &["Review", "Home"],
        &["Review"],
    )
    .await;
    let saved = sp
        .get::<Thread>(TEAM, &w.agent_run.thread)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(saved.agent_tags, ["Home"]);
    assert!(saved.rejected_agent_tags.is_empty());
}

#[tokio::test]
async fn an_agent_tag_input_is_small_bounded_and_cannot_name_another_thread() {
    let w = world("thread-agent-tag-input").await;
    for tags in [
        json!([]),
        json!(["one", "two", "three", "four"]),
        json!([" "]),
        json!(["same", " SAME "]),
        json!(["two\nlines"]),
    ] {
        let why = w
            .agent_run
            .refused("ether_thread_tag", json!({"tags": tags}))
            .await;
        assert!(!why.is_empty());
    }
    let other = w
        .thread(&w.ana_id, &w.ana_space, None, "Other private thread")
        .await;
    let (status, why) = w
        .agent_run
        .send(
            "ether_thread_tag",
            json!({"tags": ["Review"], "thread": other.thread}),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(why.contains("input"), "{why}");
    let saved = w
        .core
        .spaces
        .get::<Thread>(TEAM, &w.agent_run.thread)
        .await
        .unwrap()
        .unwrap();
    assert!(saved.tags.is_empty());
    let saved = w
        .core
        .spaces
        .get::<Thread>(&w.ana_space, &other.thread)
        .await
        .unwrap()
        .unwrap();
    assert!(saved.tags.is_empty());
}

#[tokio::test]
async fn only_the_thread_run_can_add_tags_and_the_tool_respects_the_tag_limits() {
    let w = world("thread-agent-tag-limits").await;
    let t = w
        .agent_run
        .ok("ether_thread_tag", json!({"tags": ["one", "two", "three"]}))
        .await;
    assert_eq!(t["result"], "ok");
    let why = w
        .agent_run
        .refused("ether_thread_tag", json!({"tags": ["four"]}))
        .await;
    assert!(why.contains("three agent-added tags"), "{why}");

    let many: Vec<String> = (0..20).map(|i| format!("tag-{i}")).collect();
    w.core
        .spaces
        .patch::<Thread>(
            TEAM,
            &w.agent_run.thread,
            json!({"tags": many, "agent_tags": []}),
        )
        .await
        .unwrap();
    let why = w
        .agent_run
        .refused("ether_thread_tag", json!({"tags": ["twenty-one"]}))
        .await;
    assert!(why.contains("20 tags"), "{why}");
}

#[tokio::test]
async fn assistant_tags_only_its_own_thread_and_runs_do_not_expose_the_tool_to_helpers() {
    let w = world("thread-agent-tag-scopes").await;
    let personal = w
        .ana_run
        .ok("ether_thread_tag", json!({"tags": ["Plan"]}))
        .await;
    assert_eq!(personal["result"], "ok");
    let own = w
        .core
        .spaces
        .get::<Thread>(&w.ana_space, &w.ana_run.thread)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(own.agent_tags, ["Plan"]);

    let sp = &w.core.spaces;
    sp.patch::<Run>(TEAM, &w.agent_run.run, json!({"helper": "subagent-1"}))
        .await
        .unwrap();
    w.agent_run
        .unknown("ether_thread_tag", json!({"tags": ["No"]}))
        .await;
    sp.patch::<Thread>(&w.ana_space, &w.ana_run.thread, json!({"quick": true}))
        .await
        .unwrap();
    w.ana_run
        .unknown("ether_thread_tag", json!({"tags": ["No"]}))
        .await;
    sp.patch::<Run>(&w.ben_run.space, &w.ben_run.run, json!({"state": "done"}))
        .await
        .unwrap();
    let why = w
        .ben_run
        .refused("ether_thread_tag", json!({"tags": ["No"]}))
        .await;
    assert!(why.contains("run has ended"), "{why}");
    // The failed helper attempt made no write to its parent thread.
    let parent = sp
        .get::<Thread>(TEAM, &w.agent_run.thread)
        .await
        .unwrap()
        .unwrap();
    assert!(parent.tags.is_empty());
}

#[tokio::test]
async fn a_project_that_acts_as_its_owner_can_add_tags() {
    let w = world("thread-agent-tag-owner").await;
    let sp = &w.core.spaces;
    let owner = json!({"acts_as": {"kind": "owner", "person": w.ana_id}});
    sp.patch::<Project>(TEAM, &w.house, owner).await.unwrap();
    let run = w
        .thread(&w.ana_id, TEAM, Some(&w.house), "As the owner")
        .await;
    let answer = run
        .ok("ether_thread_tag", json!({"tags": ["Review"]}))
        .await;
    assert_eq!(answer["text"], "Added tags: Review.");
    let t = sp.get::<Thread>(TEAM, &run.thread).await.unwrap().unwrap();
    assert_eq!(t.agent_tags, ["Review"]);
}

#[tokio::test]
async fn a_project_agent_must_still_have_access_and_the_project_must_be_open() {
    let w = world("thread-agent-tag-access").await;
    let sp = &w.core.spaces;
    sp.patch::<Project>(TEAM, &w.house, json!({"archived": 5}))
        .await
        .unwrap();
    let why = w
        .agent_run
        .refused("ether_thread_tag", json!({"tags": ["Review"]}))
        .await;
    assert!(why.contains("project is archived"), "{why}");

    sp.patch::<Project>(TEAM, &w.house, json!({"archived": null}))
        .await
        .unwrap();
    sp.patch::<Agent>(TEAM, "ag-rook", json!({"projects": []}))
        .await
        .unwrap();
    let why = w
        .agent_run
        .refused("ether_thread_tag", json!({"tags": ["Review"]}))
        .await;
    assert!(why.contains("no access to its project"), "{why}");
}
