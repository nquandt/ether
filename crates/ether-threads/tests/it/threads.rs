//! Who sees a thread, which agent works in it, and the numbers of its runs.

use axum::http::StatusCode;
use ether_data::model::{Cmd, DEFAULT_SPACE as TEAM};
use ether_data::types::{ChatLink, EgressCall, Run, Step, StepKind, Thread, ThreadState};
use ether_testkit::{Client, core_grouped};
use serde_json::{Value, json};

use crate::world::*;

async fn add_subagent(w: &World, parent: &ether_data::types::Thread, id: &str) {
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
}

#[tokio::test]
async fn get_threads_keeps_the_newest_200_threads() {
    let mut w = world("threads-keeps-newest-200").await;
    let commands = (0..250)
        .map(|n| {
            let thread = ether_data::types::Thread {
                id: format!("thread-{n:03}"),
                space: w.ana_space.clone(),
                project: None,
                repos: Vec::new(),
                title: format!("Thread {n}"),
                past_titles: Vec::new(),
                note: String::new(),
                tags: Vec::new(),
                agent_tags: Vec::new(),
                rejected_agent_tags: Vec::new(),
                links: Vec::new(),
                created_by: w.ana_id.clone(),
                worker: "Assistant".into(),
                state: ThreadState::Idle,
                run: None,
                work_item: None,
                prs: Vec::new(),
                created: n + 1,
                updated: n + 1,
                source: None,
                quick: false,
                expires: None,
                context: None,
                agent: None,
                imported: None,
                local: None,
                from_chat: false,
                helper: None,
            };
            ether_data::model::put_cmd(&thread)
        })
        .collect();
    w.core
        .spaces
        .write(
            &w.ana_space,
            Cmd::Batch {
                cmds: commands,
                effects: Vec::new(),
            },
        )
        .await
        .unwrap();

    let listed = w.ana.ok("GET", "/threads", None).await;
    let ids: Vec<&str> = listed
        .as_array()
        .unwrap()
        .iter()
        .map(|thread| thread["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids.len(), 200);
    assert!(ids.contains(&"thread-249"));
    assert!(!ids.contains(&"thread-000"));

    let newest = w
        .core
        .spaces
        .get::<ether_data::types::Thread>(&w.ana_space, "thread-249")
        .await
        .unwrap()
        .unwrap();
    let oldest = w
        .core
        .spaces
        .get::<ether_data::types::Thread>(&w.ana_space, "thread-000")
        .await
        .unwrap()
        .unwrap();
    add_subagent(&w, &newest, "subagent-newest").await;
    add_subagent(&w, &oldest, "subagent-oldest").await;
    let listed = w.ana.ok("GET", "/threads?subagents=true", None).await;
    assert_eq!(
        listed.as_array().unwrap().len(),
        201,
        "subagents do not use root slots"
    );
    assert!(
        listed
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["id"] == "subagent-newest")
    );
    assert!(
        !listed
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["id"] == "subagent-oldest"),
        "an absent parent hides its child"
    );
    assert_eq!(
        listed
            .as_array()
            .unwrap()
            .iter()
            .filter(|t| t["helper"].is_null())
            .count(),
        200,
        "the root limit stays at 200"
    );

    // More subagents than the store reads at one time, newer than each thread
    // and older than each thread: they push no thread out, and all those of a
    // listed thread are there.
    let many = |parent: &ether_data::types::Thread, name: &str, updated: u64| {
        (0..600)
            .map(|n| {
                let mut child = parent.clone();
                child.id = format!("{name}-{n}");
                child.updated = updated;
                child.helper = Some(ether_data::types::HelperOf {
                    parent: parent.id.clone(),
                    parent_run: String::new(),
                    spent_before: 0,
                });
                ether_data::model::put_cmd(&child)
            })
            .collect::<Vec<_>>()
    };
    let cmds = [many(&newest, "new", 1000), many(&oldest, "old", 0)].concat();
    w.core
        .spaces
        .write(
            &w.ana_space,
            Cmd::Batch {
                cmds,
                effects: Vec::new(),
            },
        )
        .await
        .unwrap();
    let plain = w.ana.ok("GET", "/threads", None).await;
    assert_eq!(plain.as_array().unwrap().len(), 200);
    let listed = w.ana.ok("GET", "/threads?subagents=true", None).await;
    let of = |parent: &str| {
        let rows = listed.as_array().unwrap().iter();
        rows.filter(|t| t["helper"]["parent"] == parent).count()
    };
    assert_eq!(of("thread-249"), 601);
    assert_eq!(of("thread-000"), 0);
    assert_eq!(listed.as_array().unwrap().len(), 801);
}

#[tokio::test]
async fn get_threads_includes_subagents_only_when_asked() {
    let mut w = world("threads-subagents-flag").await;
    let project = w.project("Subagents", &[]).await;
    let (_, view) = w.thread(Some(&project), "Parent thread").await;
    let parent: ether_data::types::Thread = serde_json::from_value(view["thread"].clone()).unwrap();
    add_subagent(&w, &parent, "subagent-1").await;

    let default = w.ana.ok("GET", "/threads", None).await;
    assert_eq!(default.as_array().unwrap().len(), 1);
    assert_eq!(default[0]["id"], parent.id);
    assert!(!default.to_string().contains("subagent-1"));

    let asked = w.ana.ok("GET", "/threads?subagents=true", None).await;
    assert_eq!(asked.as_array().unwrap().len(), 2);
    let child = row(&asked, &json!("subagent-1"));
    assert_eq!(child["helper"]["parent"], parent.id);
    assert_eq!(child["project"].as_str(), parent.project.as_deref());
    assert_eq!(child["archived"], false);

    let scoped = w
        .ana
        .ok(
            "GET",
            &format!("/threads?project={project}&subagents=true"),
            None,
        )
        .await;
    assert_eq!(scoped.as_array().unwrap().len(), 2);

    w.end_run(&view, 0).await;
    let path = format!("/s/{}/threads/{}", parent.space, parent.id);
    w.ana.ok("POST", &format!("{path}/archive"), None).await;
    let archived = w.ana.ok("GET", "/threads?subagents=true", None).await;
    assert!(
        row(&archived, &json!(parent.id))["archived"]
            .as_bool()
            .unwrap()
    );
    assert!(
        row(&archived, &json!("subagent-1"))["archived"]
            .as_bool()
            .unwrap()
    );
}

#[tokio::test]
async fn a_reader_who_cannot_read_the_parent_never_gets_its_subagent() {
    let mut w = world("threads-subagents-access").await;
    let project = w.project("Private", &[]).await;
    let (_, view) = w.thread(Some(&project), "Private parent").await;
    let parent: ether_data::types::Thread = serde_json::from_value(view["thread"].clone()).unwrap();
    add_subagent(&w, &parent, "secret-subagent").await;

    for path in [
        "/threads?subagents=true",
        &format!("/threads?project={project}&subagents=true"),
    ] {
        let response = w.ben.ok("GET", path, None).await;
        assert_eq!(response, json!([]), "{path}");
        assert!(!response.to_string().contains("secret-subagent"));
    }
}

#[tokio::test]
async fn refused_hosts_come_from_node_records_and_only_an_owner_can_allow_them() {
    let mut w = world("threads-refused-hosts").await;
    let (path, created) = w.thread(None, "Install package").await;
    let run = s(&created["run"]["id"]);
    let space = s(&created["thread"]["space"]);
    let host = "refused.example.com";
    let mut commands = Vec::new();
    for seq in 1..=500 {
        let record = EgressCall {
            id: format!("{run}-egress-{seq}"),
            run: run.clone(),
            seq,
            host: if seq == 1 {
                "command-only.example.invalid".into()
            } else {
                format!("noise-{seq}.example.com")
            },
            port: 443,
            mode: "ruled".into(),
            result: if seq == 1 {
                "refused: host".into()
            } else {
                "ok".into()
            },
            bytes_up: 0,
            bytes_down: 0,
            created: seq,
        };
        commands.push(ether_data::model::put_cmd(&record));
        let step = Step {
            id: format!("{run}-step-{seq}"),
            run: run.clone(),
            seq,
            kind: StepKind::Setup,
            title: format!("Setup {seq}"),
            detail: None,
            command: None,
            node: "node-1".into(),
            created: seq,
        };
        commands.push(ether_data::model::put_cmd(&step));
    }
    let last = EgressCall {
        id: format!("{run}-egress-501"),
        run: run.clone(),
        seq: 501,
        host: host.into(),
        port: 443,
        mode: "ruled".into(),
        result: "refused: public host".into(),
        bytes_up: 0,
        bytes_down: 0,
        created: 501,
    };
    commands.push(ether_data::model::put_cmd(&last));
    w.core
        .spaces
        .write(
            &space,
            Cmd::Batch {
                cmds: commands,
                effects: vec![],
            },
        )
        .await
        .unwrap();
    let before_failure = w.ana.ok("GET", &path, None).await;
    assert_eq!(before_failure["refused_public_hosts"], json!([]));
    w.core
        .spaces
        .put(
            &space,
            &Step {
                id: format!("{run}-failed-command"),
                run: run.clone(),
                seq: 502,
                kind: StepKind::Error,
                title: "Command failed".into(),
                detail: None,
                command: Some("curl command-only.example.invalid".into()),
                node: "node-1".into(),
                created: 502,
            },
        )
        .await
        .unwrap();
    w.core
        .spaces
        .patch::<Run>(
            &space,
            &run,
            json!({"start": {"at": 1, "steps": [], "ready": null}}),
        )
        .await
        .unwrap();
    let owner = w.ana.ok("GET", &path, None).await;
    let steps = owner["steps"].as_array().unwrap();
    assert_eq!(steps.len(), 500);
    assert_eq!(owner["older_steps"], 1);
    assert_eq!(steps[0]["seq"], 2);
    assert_eq!(steps.last().unwrap()["id"], format!("{run}-failed-command"));
    assert_eq!(owner["previous_step_created"], 1);
    assert_eq!(owner["setup_location"], "Setup 1");
    assert_eq!(owner["refused_public_hosts"][0]["host"], host);
    let calls = w.refused_hosts.calls.lock().unwrap().clone();
    assert_eq!(calls.len(), 1, "settings are requested once for the batch");
    assert_eq!(calls[0], [host]);
    assert_eq!(owner["refused_public_hosts"][0]["can_allow"], true);
    assert!(
        !owner["refused_public_hosts"]
            .to_string()
            .contains("command-only.example.invalid")
    );
    let member = w.ben.send("GET", &path, None).await;
    assert_eq!(member.0, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn settings_failure_does_not_fail_a_thread_read() {
    let mut w = world("threads-refused-host-settings-failure").await;
    let (path, created) = w.thread(None, "Install package").await;
    let run = s(&created["run"]["id"]);
    let space = s(&created["thread"]["space"]);
    w.core
        .spaces
        .put(
            &space,
            &EgressCall {
                id: format!("{run}-egress-1"),
                run: run.clone(),
                seq: 1,
                host: "refused.example.com".into(),
                port: 443,
                mode: "ruled".into(),
                result: "refused: public host".into(),
                bytes_up: 0,
                bytes_down: 0,
                created: 1,
            },
        )
        .await
        .unwrap();
    w.core
        .spaces
        .put(
            &space,
            &Step {
                id: format!("{run}-failed-command"),
                run,
                seq: 1,
                kind: StepKind::Error,
                title: "Command failed".into(),
                detail: None,
                command: Some("npm install".into()),
                node: "node-1".into(),
                created: 1,
            },
        )
        .await
        .unwrap();
    w.refused_hosts
        .fail
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let view = w.ana.send("GET", &path, None).await;
    assert_eq!(view.0, StatusCode::OK);
    assert_eq!(view.1["refused_public_hosts"], json!([]));
}

#[tokio::test]
async fn hosts_that_no_owner_can_allow_are_not_shown() {
    let mut w = world("threads-refused-host-ineligible").await;
    let (path, created) = w.thread(None, "Install package").await;
    let run = s(&created["run"]["id"]);
    let space = s(&created["thread"]["space"]);
    let hosts = ["github.com", "private.example.com"];
    let mut commands = Vec::new();
    for (seq, host) in hosts.iter().enumerate() {
        let record = EgressCall {
            id: format!("{run}-egress-{seq}"),
            run: run.clone(),
            seq: seq as u64 + 1,
            host: (*host).into(),
            port: 443,
            mode: "ruled".into(),
            result: "refused: public host".into(),
            bytes_up: 0,
            bytes_down: 0,
            created: seq as u64 + 1,
        };
        commands.push(ether_data::model::put_cmd(&record));
    }
    let failed = Step {
        id: format!("{run}-failed-command"),
        run,
        seq: 1,
        kind: StepKind::Error,
        title: "Command failed".into(),
        detail: None,
        command: Some("install".into()),
        node: "node-1".into(),
        created: 1,
    };
    commands.push(ether_data::model::put_cmd(&failed));
    w.core
        .spaces
        .write(
            &space,
            Cmd::Batch {
                cmds: commands,
                effects: vec![],
            },
        )
        .await
        .unwrap();
    *w.refused_hosts.ineligible.lock().unwrap() = hosts.iter().map(|host| (*host).into()).collect();
    let view = w.ana.ok("GET", &path, None).await;
    assert_eq!(view["refused_public_hosts"], json!([]));
}

#[tokio::test]
async fn a_reader_who_is_not_an_owner_sees_no_allow_action() {
    let mut w = world("threads-refused-host-reader").await;
    let project = w.project("Network", &[&w.ben_id]).await;
    let (path, created) = w.thread(Some(&project), "Install package").await;
    let run = s(&created["run"]["id"]);
    let space = s(&created["thread"]["space"]);
    w.core
        .spaces
        .put(
            &space,
            &EgressCall {
                id: format!("{run}-egress-1"),
                run: run.clone(),
                seq: 1,
                host: "refused.example.com".into(),
                port: 443,
                mode: "ruled".into(),
                result: "refused: public host".into(),
                bytes_up: 0,
                bytes_down: 0,
                created: 1,
            },
        )
        .await
        .unwrap();
    w.core
        .spaces
        .put(
            &space,
            &Step {
                id: format!("{run}-failed-command"),
                run,
                seq: 1,
                kind: StepKind::Error,
                title: "Command failed".into(),
                detail: None,
                command: Some("npm install".into()),
                node: "node-1".into(),
                created: 1,
            },
        )
        .await
        .unwrap();
    let member = w.ben.ok("GET", &path, None).await;
    assert_eq!(
        member["refused_public_hosts"][0]["host"],
        "refused.example.com"
    );
    assert_eq!(member["refused_public_hosts"][0]["can_allow"], false);
}

/// The source is in Ana's private space. Ben may read the project thread, but
/// its complete answer reveals no private-chat identifiers.
#[tokio::test]
async fn a_handover_link_is_private_and_resolved_from_both_sides() {
    let mut w = world("threads-chat-link").await;
    let project = w.project("House", &[&w.ben_id]).await;
    let source = w
        .ana
        .ok(
            "POST",
            "/threads",
            Some(json!({"text": "Private chat title"})),
        )
        .await;
    let source_id = s(&source["thread"]["id"]);
    let source_path = format!("/s/{}/threads/{source_id}", w.ana_space);
    let destination = w
        .ana
        .ok(
            "POST",
            "/threads",
            Some(json!({"project": project, "text": "Start from findings"})),
        )
        .await;
    let destination_id = s(&destination["thread"]["id"]);
    w.core
        .spaces
        .patch::<ether_data::types::Thread>(TEAM, &destination_id, json!({"from_chat": true}))
        .await
        .unwrap();
    w.core
        .spaces
        .put(
            &w.ana_space,
            &ChatLink {
                id: destination_id.clone(),
                parent: source_id.clone(),
                space: TEAM.into(),
                created: 5,
                copy: false,
            },
        )
        .await
        .unwrap();
    let newer = w
        .ana
        .ok(
            "POST",
            "/threads",
            Some(json!({"project": project, "text": "Newest related thread"})),
        )
        .await;
    let newer_id = s(&newer["thread"]["id"]);
    w.core
        .spaces
        .patch::<ether_data::types::Thread>(TEAM, &newer_id, json!({"from_chat": true}))
        .await
        .unwrap();
    w.core
        .spaces
        .put(
            &w.ana_space,
            &ChatLink {
                id: newer_id.clone(),
                parent: source_id.clone(),
                space: TEAM.into(),
                created: 9,
                copy: false,
            },
        )
        .await
        .unwrap();
    let destination_path = format!("/s/{TEAM}/threads/{destination_id}");

    let source_view = w.ana.ok("GET", &source_path, None).await;
    assert_eq!(source_view["started"].as_array().unwrap().len(), 2);
    assert_eq!(source_view["started"][0]["id"], newer_id);
    assert_eq!(source_view["started"][0]["title"], "Newest related thread");
    assert_eq!(source_view["started"][1]["id"], destination_id);
    assert_eq!(source_view["started"][1]["space"], TEAM);
    assert_eq!(source_view["started"][1]["title"], "Start from findings");
    assert_eq!(
        source_view["started"][1]["state"],
        destination["thread"]["state"]
    );

    let destination_view = w.ana.ok("GET", &destination_path, None).await;
    assert_eq!(destination_view["started_from"]["private"], false);
    assert_eq!(destination_view["started_from"]["space"], w.ana_space);
    assert_eq!(destination_view["started_from"]["id"], source_id);
    assert_eq!(
        destination_view["started_from"]["title"],
        "Private chat title"
    );

    assert!(
        w.core
            .spaces
            .every::<ChatLink>(TEAM, None)
            .await
            .unwrap()
            .is_empty(),
        "private-chat links stay out of the team store"
    );
    let member_view = w.ben.ok("GET", &destination_path, None).await;
    assert_eq!(member_view["started_from"], json!({"private": true}));
    let answer = member_view.to_string();
    assert!(!answer.contains(&source_id), "{answer}");
    assert!(!answer.contains("Private chat title"), "{answer}");
    assert!(!answer.contains(&w.ana_space), "{answer}");

    // A deleted or closed source is indistinguishable from an unreadable one.
    w.core
        .spaces
        .delete::<ether_data::types::Thread>(&w.ana_space, &source_id)
        .await
        .unwrap();
    let after_delete = w.ana.ok("GET", &destination_path, None).await;
    assert_eq!(after_delete["started_from"], json!({"private": true}));

    let closed = w
        .ana
        .ok(
            "POST",
            "/threads",
            Some(json!({"text": "Closed quick chat"})),
        )
        .await;
    let closed_id = s(&closed["thread"]["id"]);
    w.core
        .spaces
        .patch::<ether_data::types::Thread>(
            &w.ana_space,
            &closed_id,
            json!({"quick": true, "expires": w.core.now().saturating_sub(1)}),
        )
        .await
        .unwrap();
    let closed_destination = w
        .ana
        .ok(
            "POST",
            "/threads",
            Some(json!({"project": project.clone(), "text": "Closed source"})),
        )
        .await;
    let closed_destination_id = s(&closed_destination["thread"]["id"]);
    w.core
        .spaces
        .patch::<ether_data::types::Thread>(
            TEAM,
            &closed_destination_id,
            json!({"from_chat": true}),
        )
        .await
        .unwrap();
    w.core
        .spaces
        .put(
            &w.ana_space,
            &ChatLink {
                id: closed_destination_id.clone(),
                parent: closed_id,
                space: TEAM.into(),
                created: 6,
                copy: false,
            },
        )
        .await
        .unwrap();
    let closed_path = format!("/s/{TEAM}/threads/{closed_destination_id}");
    assert_eq!(
        w.ana.ok("GET", &closed_path, None).await["started_from"],
        json!({"private": true})
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_started_thread_disappears_when_its_reader_loses_access() {
    let mut w = world("threads-chat-link-revoked").await;
    let project = w.project("Access", &[&w.ben_id]).await;
    let source = w
        .ben
        .ok(
            "POST",
            "/threads",
            Some(json!({"text": "Ben's private chat"})),
        )
        .await;
    let source_id = s(&source["thread"]["id"]);
    let destination = w
        .ana
        .ok(
            "POST",
            "/threads",
            Some(json!({"project": project.clone(), "text": "Accessible destination"})),
        )
        .await;
    let destination_id = s(&destination["thread"]["id"]);
    w.core
        .spaces
        .patch::<ether_data::types::Thread>(TEAM, &destination_id, json!({"from_chat": true}))
        .await
        .unwrap();
    w.core
        .spaces
        .put(
            &s(&source["thread"]["space"]),
            &ChatLink {
                id: destination_id,
                parent: source_id.clone(),
                space: TEAM.into(),
                created: 5,
                copy: false,
            },
        )
        .await
        .unwrap();
    let source_path = format!("/s/{}/threads/{source_id}", s(&source["thread"]["space"]));
    assert_eq!(
        w.ben.ok("GET", &source_path, None).await["started"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    w.members(&project, &[&w.ana_id]).await;
    assert_eq!(
        w.ben.ok("GET", &source_path, None).await["started"],
        json!([])
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_handover_from_an_unreadable_project_chat_is_private() {
    let mut w = world("threads-chat-link-project").await;
    let source_project = w.project("Private", &[]).await;
    let target_project = w.project("Shared", &[&w.ben_id]).await;
    w.assign(&w.rook, &[&source_project, &target_project]).await;
    let source = w
        .ana
        .ok(
            "POST",
            "/threads",
            Some(json!({"project": source_project, "text": "Hidden project chat"})),
        )
        .await;
    let source_id = s(&source["thread"]["id"]);
    let destination = w
        .ana
        .ok(
            "POST",
            "/threads",
            Some(json!({"project": target_project, "text": "Shared thread"})),
        )
        .await;
    let destination_id = s(&destination["thread"]["id"]);
    w.core
        .spaces
        .patch::<ether_data::types::Thread>(TEAM, &destination_id, json!({"from_chat": true}))
        .await
        .unwrap();
    w.core
        .spaces
        .put(
            TEAM,
            &ChatLink {
                id: destination_id.clone(),
                parent: source_id.clone(),
                space: TEAM.into(),
                created: 5,
                copy: false,
            },
        )
        .await
        .unwrap();

    let path = format!("/s/{TEAM}/threads/{destination_id}");
    let answer = w.ben.ok("GET", &path, None).await;
    assert_eq!(answer["started_from"], json!({"private": true}));
    let answer = answer.to_string();
    assert!(!answer.contains(&source_id), "{answer}");
    assert!(!answer.contains("Hidden project chat"), "{answer}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_thread_is_only_for_those_who_may_read_its_project() {
    let mut w = world("threads-access").await;
    let p = w.project("Billing", &[]).await;
    let (at, v) = w.thread(Some(&p), "Fix the totals").await;
    let (own, _) = w.thread(None, "Plan my week").await;
    let th = s(&v["thread"]["id"]);
    let run = format!("/s/{TEAM}/runs/{}", s(&v["run"]["id"]));
    let item = json!({"project": p, "title": "Round the cents"});
    let item = w.ana.ok("POST", "/work", Some(item)).await;
    let item = format!("/work/{}", s(&item["id"]));

    for list in ["/threads", "/work", &format!("/threads?project={p}")] {
        assert_eq!(w.ben.ok("GET", list, None).await, json!([]), "{list}");
    }
    for (method, path, body) in [
        ("GET", own, json!({})),
        ("GET", at.clone(), json!({})),
        ("POST", format!("{at}/messages"), json!({"text": "Hi"})),
        ("POST", format!("{at}/stop"), json!({})),
        ("POST", format!("{at}/pr"), json!({})),
        ("POST", format!("{at}/archive"), json!({})),
        ("GET", format!("{run}/diff"), json!({})),
        ("GET", format!("{run}/gateway"), json!({})),
        ("POST", format!("{run}/auto-fix"), json!({"auto_fix": true})),
        (
            "POST",
            "/threads".into(),
            json!({"project": p, "text": "Run as me"}),
        ),
        (
            "POST",
            "/work".into(),
            json!({"project": p, "title": "Mine"}),
        ),
        ("POST", format!("{item}/start"), json!({})),
        ("PATCH", item.clone(), json!({"title": "Mine"})),
    ] {
        gets(&mut w.ben, StatusCode::FORBIDDEN, method, &path, body).await;
    }
    assert_eq!(
        w.ana.ok("GET", "/work", None).await[0]["title"],
        "Round the cents"
    );
    let v = w.ana.ok("GET", &at, None).await;
    assert_eq!(v["run"]["state"], "queued", "nobody stopped it");

    // Ana adds Ben: now he sees it.
    w.members(&p, &[&w.ana_id, &w.ben_id]).await;
    assert_eq!(ids(&w.ben.ok("GET", "/threads", None).await), [th]);
    w.ben.ok("GET", &at, None).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_person_archives_a_thread_for_themselves_until_it_changes() {
    async fn archived(c: &mut Client, id: &str) -> bool {
        let list = c.ok("GET", "/threads", None).await;
        row(&list, &json!(id))["archived"].as_bool().unwrap()
    }

    let mut w = world("threads-archive").await;
    let p = w.project("House", &[&w.ben_id]).await;
    let (path, v) = w.thread(Some(&p), "The roofer quoted 12400").await;
    let id = s(&v["thread"]["id"]);
    let archive = format!("{path}/archive");

    // Not while it works, and not by a person who may not read it.
    gets(
        &mut w.ana,
        StatusCode::CONFLICT,
        "POST",
        &archive,
        json!({}),
    )
    .await;
    gets(
        &mut w.cy,
        StatusCode::FORBIDDEN,
        "POST",
        &archive,
        json!({}),
    )
    .await;

    w.ana.ok("POST", &format!("{path}/stop"), None).await;
    assert!(!archived(&mut w.ana, &id).await);
    let v = w.ana.ok("POST", &archive, None).await;
    assert_eq!(v["archived"], true, "{v}");
    assert!(archived(&mut w.ana, &id).await);
    assert_eq!(w.ana.ok("GET", &path, None).await["archived"], true);
    // Only for her: Ben keeps it. The search still finds it for both.
    assert!(!archived(&mut w.ben, &id).await);
    assert_eq!(w.ben.ok("GET", &path, None).await["archived"], false);
    for c in [&mut w.ana, &mut w.ben] {
        let found = c.ok("GET", "/search?q=roofer", None).await;
        assert_eq!(found["hits"].as_array().unwrap().len(), 2, "{found}");
    }

    // Back by hand; a second time changes nothing.
    for _ in 0..2 {
        let v = w.ana.ok("POST", &format!("{path}/unarchive"), None).await;
        assert_eq!(v["archived"], false, "{v}");
    }
    assert!(!archived(&mut w.ana, &id).await);

    // Back by itself when something happens in it, and it stays back.
    w.ana.ok("POST", &archive, None).await;
    let text = json!({"text": "And the gutters?"});
    let post = format!("{path}/messages");
    w.ben.ok("POST", &post, Some(text)).await;
    assert!(!archived(&mut w.ana, &id).await);
    w.ana.ok("POST", &format!("{path}/stop"), None).await;
    assert!(!archived(&mut w.ana, &id).await);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_starts_only_for_a_project_of_the_agent() {
    let mut w = world("threads-assigned").await;
    let p = w.project("Docs", &[&w.ben_id]).await;
    w.assign(&w.rook, &[]).await;
    let ask = json!({"project": p, "text": "Write the guide"});
    let no = StatusCode::BAD_REQUEST;
    let v = gets(&mut w.ben, no, "POST", "/threads", ask.clone()).await;
    let why = s(&v["message"]);
    assert!(why.contains("Rook is not assigned to project Docs"), "{v}");

    // The owner adds the project on the agent: the run starts.
    w.assign(&w.rook, &[&p]).await;
    let view = w.ben.ok("POST", "/threads", Some(ask)).await;
    assert_eq!(view["run"]["state"], "queued");
    assert_eq!(view["run"]["acts_as"]["agent"], w.rook);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_thread_uses_the_agent_that_the_person_chose() {
    let mut w = world("threads-agent").await;
    let p = w.project("Billing", &[]).await;
    let wren = w.agent("Wren").await;
    let ask = |agent: Value| json!({"project": p, "text": "Fix the totals", "agent": agent});
    let no = StatusCode::BAD_REQUEST;

    // Wren does not have the project yet, and an agent needs a project.
    let v = gets(&mut w.ana, no, "POST", "/threads", ask(json!(wren))).await;
    let why = s(&v["message"]);
    assert!(
        why.contains("Wren is not assigned to project Billing"),
        "{v}"
    );
    gets(&mut w.ana, no, "POST", "/threads", ask(json!("ag-nobody"))).await;
    let own = json!({"text": "Fix the totals", "agent": wren});
    gets(&mut w.ana, no, "POST", "/threads", own).await;

    w.assign(&wren, &[&p]).await;
    let view = w.ana.ok("POST", "/threads", Some(ask(json!(wren)))).await;
    assert_eq!(view["run"]["acts_as"]["agent"], wren);
    assert_eq!(view["thread"]["worker"], "Wren");

    // The next run of the thread is by the same agent.
    w.end_run(&view, 0).await;
    let at = format!("/s/{TEAM}/threads/{}", s(&view["thread"]["id"]));
    let more = json!({"text": "And the cents"});
    w.ana
        .ok("POST", &format!("{at}/messages"), Some(more))
        .await;
    let next = w.ana.ok("GET", &at, None).await;
    assert_ne!(next["run"]["id"], view["run"]["id"]);
    assert_eq!(next["run"]["acts_as"]["agent"], wren);

    // With no choice, the project's own agent works.
    let view = w.ana.ok("POST", "/threads", Some(ask(Value::Null))).await;
    assert_eq!(view["run"]["acts_as"]["agent"], w.rook);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_runs_of_a_project_have_their_own_numbers() {
    // The writes wait for each other as on a real node: two runs that start at
    // the same time meet.
    let mut w = world_on(core_grouped("threads-numbers").await).await;
    let p = w.project("Billing", &[&w.ben_id]).await;
    let ask = json!({"project": p, "text": "Fix the totals"});
    let first = w.ana.ok("POST", "/threads", Some(ask.clone())).await;
    assert_eq!(first["run"]["number"], 1);
    let second = w.ana.ok("POST", "/threads", Some(ask.clone())).await;
    assert_eq!(second["run"]["number"], 2);

    // Two that start at the same time have two numbers.
    let (x, y) = tokio::join!(
        w.ana.ok("POST", "/threads", Some(ask.clone())),
        w.ben.ok("POST", "/threads", Some(ask.clone())),
    );
    let mut two = [&x, &y].map(|v| v["run"]["number"].as_u64().unwrap());
    two.sort();
    assert_eq!(two, [3, 4]);

    // Another project starts at 1.
    let docs = w.project("Docs", &[]).await;
    let b = json!({"project": docs, "text": "Write the guide"});
    let v = w.ana.ok("POST", "/threads", Some(b)).await;
    assert_eq!(v["run"]["number"], 1);

    // The list says the number, and the step while the run works.
    let run = s(&second["run"]["id"]);
    let works = json!({"state": "running", "step": 6, "plan": [
        {"text": "Read", "state": "done"},
        {"text": "Change", "state": "doing"},
        {"text": "Test", "state": "todo"},
    ]});
    let sp = &w.core.spaces;
    sp.patch::<Run>(TEAM, &run, works).await.unwrap();
    let all = w.ana.ok("GET", "/threads", None).await;
    let r = row(&all, &second["thread"]["id"]);
    assert_eq!(
        (
            &r["run_number"],
            &r["step"],
            &r["plan_size"],
            &r["plan_done"]
        ),
        (&json!(2), &json!(6), &json!(3), &json!(1)),
        "{r}"
    );
}

#[tokio::test]
async fn people_edit_thread_details_without_moving_or_unarchiving_it() {
    let mut w = world("thread-details-edit").await;
    let project = w.project("Details", &[]).await;
    let (path, view) = w.thread(Some(&project), "Original title").await;
    let id = s(&view["thread"]["id"]);
    w.core
        .spaces
        .patch::<Thread>(TEAM, &id, json!({"state": "done", "run": null}))
        .await
        .unwrap();
    let _ = w.ana.ok("POST", &format!("{path}/archive"), None).await;
    let before = w
        .core
        .spaces
        .get::<Thread>(TEAM, &id)
        .await
        .unwrap()
        .unwrap();
    let edited = w
        .ana
        .ok(
            "PATCH",
            &path,
            Some(json!({
                "title": "Updated title",
                "note": "Remember this\nplain text",
                "tags": [" Home ", "Review"],
                "links": [{"url": "https://example.com/pr/4", "text": "Pull request"}]
            })),
        )
        .await;
    assert_eq!(edited["thread"]["title"], "Updated title");
    assert_eq!(edited["thread"]["past_titles"], json!(["Original title"]));
    assert_eq!(edited["thread"]["note"], "Remember this\nplain text");
    assert_eq!(edited["thread"]["tags"], json!(["Home", "Review"]));
    assert_eq!(
        edited["thread"]["links"][0]["url"],
        "https://example.com/pr/4"
    );
    assert_eq!(edited["thread"]["updated"], before.updated);
    let events = edited["events"].as_array().unwrap();
    assert_eq!(events.len(), 4);
    let fields: std::collections::BTreeSet<_> = events
        .iter()
        .map(|event| event["field"].as_str().unwrap())
        .collect();
    assert_eq!(fields, ["links", "note", "tags", "title"].into());
    assert!(events.iter().all(|event| event["who"] == w.ana_id));
    assert!(
        events
            .iter()
            .all(|event| !event.to_string().contains("Remember this"))
    );

    // If a person removes a tag that an agent added, another run must not
    // silently restore it. Adding it back makes it a person's tag.
    w.core
        .spaces
        .patch::<Thread>(TEAM, &id, json!({"agent_tags": ["Review"]}))
        .await
        .unwrap();
    let removed = w
        .ana
        .ok("PATCH", &path, Some(json!({"tags": ["Home"]})))
        .await;
    assert!(removed["thread"]["agent_tags"].is_null());
    assert_eq!(removed["thread"]["rejected_agent_tags"], json!(["Review"]));
    let removed_state = w
        .core
        .spaces
        .get::<Thread>(TEAM, &id)
        .await
        .unwrap()
        .unwrap();
    assert!(removed_state.agent_tags.is_empty());
    assert_eq!(removed_state.rejected_agent_tags, ["Review"]);
    let added_back = w
        .ana
        .ok("PATCH", &path, Some(json!({"tags": ["Review", "Home"]})))
        .await;
    assert!(added_back["thread"]["agent_tags"].is_null());
    assert!(added_back["thread"]["rejected_agent_tags"].is_null());
    let added_back_state = w
        .core
        .spaces
        .get::<Thread>(TEAM, &id)
        .await
        .unwrap()
        .unwrap();
    assert!(added_back_state.agent_tags.is_empty());
    assert!(added_back_state.rejected_agent_tags.is_empty());

    let listed = w.ana.ok("GET", "/threads?tag=home&tag=REVIEW", None).await;
    assert!(
        listed
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["id"] == id && row["archived"] == true)
    );
    let tags = w
        .ana
        .ok("GET", &format!("/projects/{project}/tags"), None)
        .await;
    assert_eq!(
        tags,
        json!([{"tag": "Home", "count": 1}, {"tag": "Review", "count": 1}])
    );

    for body in [
        json!({"title": "two\nlines"}),
        json!({"title": "x".repeat(201)}),
        json!({"note": "x".repeat(4001)}),
        json!({"tags": ["same", " SAME "]}),
        json!({"tags": [" "]}),
        json!({"links": [{"url": "javascript:alert(1)"}]}),
        json!({"links": [{"url": "data:text/html,no"}]}),
        json!({"tags": ["two\nlines"]}),
        json!({"links": [{"url": format!("https://example.com/{}", "x".repeat(2000))}]}),
        json!({"links": [{"url": "https://example.com", "text": "x".repeat(201)}]}),
        json!({"links": vec![json!({"url": "https://example.com"}); 21]}),
    ] {
        let (status, answer) = w.ana.send("PATCH", &path, Some(body)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    }

    let (status, _) = w
        .ben
        .send("PATCH", &path, Some(json!({"note": "not allowed"})))
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    w.archive(&project).await;
    let (status, _) = w
        .ana
        .send("PATCH", &path, Some(json!({"tags": ["blocked"]})))
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
}

#[tokio::test]
async fn a_thread_details_patch_keeps_a_concurrent_run_write() {
    let mut w = world("thread-details-run-race").await;
    let (path, view) = w.thread(None, "Concurrent thread").await;
    let id = s(&view["thread"]["id"]);
    let (patch, run) = tokio::join!(
        w.ana.ok("PATCH", &path, Some(json!({"note": "kept"}))),
        w.core.spaces.patch::<Thread>(
            &w.ana_space,
            &id,
            json!({"state": "done", "worker": "Rook"})
        )
    );
    run.unwrap();
    let got = w
        .core
        .spaces
        .get::<Thread>(&w.ana_space, &id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(got.note, "kept");
    assert_eq!(got.worker, "Rook");
    assert_eq!(patch["thread"]["note"], "kept");
}

/// A run of an older version has no number. The numbers start after such
/// runs, so that a new run does not look like the first one.
#[tokio::test(flavor = "multi_thread")]
async fn the_numbers_start_after_the_runs_of_an_older_version() {
    let mut w = world("threads-old-runs").await;
    let p = w.project("Billing", &[]).await;
    for id in ["run-old-1", "run-old-2"] {
        let old = json!({
            "id": id, "space": TEAM, "thread": "th-old", "project": p,
            "acts_as": {"kind": "agent", "agent": w.rook}, "worker": "Rook", "backend": "b",
            "model": "echo", "state": "done", "step": 7, "plan": [], "holder": "", "holder_name": "",
            "lease_epoch": 0, "lease_until": 0, "repos": [], "spent_cents": 5, "tokens": 0,
            "question": null, "error": null, "activity": null, "started": 1, "updated": 2,
        });
        let old: Run = serde_json::from_value(old).unwrap();
        w.core.spaces.put(TEAM, &old).await.unwrap();
    }
    let (_, v) = w.thread(Some(&p), "Fix the totals").await;
    assert_eq!(v["run"]["number"], 3);
}

#[tokio::test]
async fn an_old_form_keeps_a_tag_that_came_after_it_opened() {
    let mut w = world("thread-tag-old-form").await;
    let (path, view) = w.thread(None, "Old form").await;
    let id = s(&view["thread"]["id"]);
    let now = json!({"tags": ["Home", "New", "Same"], "agent_tags": ["New", "Same"]});
    let space = w.ana_space.clone();
    w.core
        .spaces
        .patch::<Thread>(&space, &id, now)
        .await
        .unwrap();
    // The form opened with "Home" only. The person removes it and adds "Same".
    let body = json!({"tags": ["Same"], "tags_before": ["Home"]});
    let v = w.ana.ok("PATCH", &path, Some(body)).await;
    assert_eq!(v["thread"]["tags"], json!(["Same", "New"]));
    assert_eq!(v["thread"]["agent_tags"], json!(["New"]));
    assert!(v["thread"]["rejected_agent_tags"].is_null(), "{v}");
}

#[tokio::test]
async fn a_person_removing_a_tag_at_the_same_time_as_an_agent_is_not_overwritten() {
    let mut w = world("thread-agent-tag-race").await;
    let project = w.project("Tags", &[]).await;
    let (path, view) = w.thread(Some(&project), "Tag race").await;
    let id = s(&view["thread"]["id"]);
    w.core
        .spaces
        .patch::<Thread>(
            TEAM,
            &id,
            json!({"tags": ["Review"], "agent_tags": ["Review"]}),
        )
        .await
        .unwrap();
    let agent = Cmd::ThreadTags {
        id: id.clone(),
        expected: vec!["Review".into()],
        tags: vec!["Review".into(), "Other".into()],
        editor: ether_data::model::ThreadTagEditor::Agent {
            run: "run-agent-race".into(),
            worker: "Rook".into(),
        },
        at: 5,
        event_id: "agent-tag-race-event".into(),
        patch: json!({}),
        events: Vec::new(),
    };
    let (person, agent) = tokio::join!(
        w.ana.send("PATCH", &path, Some(json!({"tags": []}))),
        w.core.spaces.write(TEAM, agent),
    );
    assert_eq!(person.0, StatusCode::OK, "{}", person.1);
    assert!(agent.is_ok(), "{agent:?}");
    let thread = w
        .core
        .spaces
        .get::<Thread>(TEAM, &id)
        .await
        .unwrap()
        .unwrap();
    assert!(thread.tags.is_empty(), "{:?}", thread.tags);
    assert!(thread.agent_tags.is_empty());
    assert!(thread.rejected_agent_tags.iter().any(|tag| tag == "Review"));
}
