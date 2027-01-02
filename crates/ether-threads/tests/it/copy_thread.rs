use axum::http::StatusCode;
use ether_core::pieces;
use ether_data::file_kind::{FileKind, kind_of};
use ether_data::saved_files::{MAX_THREAD, SavedFile, ThreadFile};
use ether_data::types::{AuthorKind, ChatLink, Message, Run, Thread, ThreadEvent, ThreadState};
use ether_data::util::{key_id, sha};
use ether_lease::ObjectStore;
use serde_json::{Value, json};

use crate::world::{World, s, world};

async fn source(w: &mut World, text: &str) -> (String, String, Value) {
    let (path, view) = w.thread(None, text).await;
    let space = s(&view["thread"]["space"]);
    let thread = s(&view["thread"]["id"]);
    let run = s(&view["run"]["id"]);
    w.core
        .spaces
        .patch::<Run>(&space, &run, json!({"state":"done"}))
        .await
        .unwrap();
    w.core
        .spaces
        .patch::<Thread>(&space, &thread, json!({"state":"done"}))
        .await
        .unwrap();
    (path, space, view)
}

async fn saved_file(w: &World, space: &str, thread: &str, id: &str, version: u32, bytes: &[u8]) {
    let pieces = pieces::save_out(&w.core, space, thread, bytes)
        .await
        .unwrap();
    let (kind, content_type) = kind_of("notes.txt", bytes);
    let file = SavedFile {
        file: ThreadFile {
            id: id.into(),
            thread: thread.into(),
            run: "private-run-id".into(),
            worker: "Private worker".into(),
            name: "notes.txt".into(),
            version,
            kind,
            content_type: content_type.into(),
            size: bytes.len() as u64,
            sha256: sha(bytes),
            created: u64::from(version),
        },
        pieces,
        call: Some("private-tool-call".into()),
    };
    w.core.spaces.put(space, &file).await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn preview_and_copy_only_expose_the_approved_content_and_copy_file_bytes() {
    let mut w = world("threads-copy-content").await;
    let project = w.project("Shared", &[&w.ben_id]).await;
    let (path, space, initial) = source(&mut w, "First message in the private chat").await;
    let thread_id = s(&initial["thread"]["id"]);
    let mut messages = w
        .core
        .spaces
        .every::<Message>(&space, Some(&thread_id))
        .await
        .unwrap();
    let message = messages.pop().unwrap();
    let mut private = message.clone();
    private.id = "copy-tool-message".into();
    private.author = AuthorKind::Agent;
    private.author_name = "Assistant".into();
    private.body = "The assistant's visible answer".into();
    private.from = Some("private-device".into());
    private.client_id = Some("private-client-id".into());
    private.tools = vec![ether_data::parts::ToolLine {
        title: "Ran a private command".into(),
        command: Some("print-private-command".into()),
        failed: false,
        size: 23,
        output: Some("private command output".into()),
        thread: None,
    }];
    w.core.spaces.put(&space, &private).await.unwrap();
    w.core
        .spaces
        .patch::<Thread>(
            &space,
            &thread_id,
            json!({
                "note":"A private note copied on purpose",
                "tags":["visible"],
                "agent_tags":["suggested", "VISIBLE"],
                "past_titles":["private previous title"],
                "rejected_agent_tags":["private rejected tag"],
                "links":[{"url":"https://example.com/doc","text":"Reference"}]
            }),
        )
        .await
        .unwrap();
    saved_file(&w, &space, &thread_id, "file-old", 1, b"old version").await;
    saved_file(&w, &space, &thread_id, "file-new", 2, b"newest bytes").await;

    let preview_path = format!("{path}/copy?to={project}");
    let preview = w.ana.ok("GET", &preview_path, None).await;
    assert_eq!(w.ana.header("cache-control"), Some("no-store"));
    assert_eq!(preview["content"]["title"], initial["thread"]["title"]);
    assert_eq!(
        preview["content"]["note"],
        "A private note copied on purpose"
    );
    assert_eq!(preview["content"]["tags"], json!(["visible", "suggested"]));
    assert_eq!(preview["content"]["links"][0]["text"], "Reference");
    assert_eq!(preview["content"]["messages"].as_array().unwrap().len(), 2);
    assert!(
        preview["content"]
            .to_string()
            .contains("The assistant's visible answer")
    );
    assert_eq!(preview["content"]["files"].as_array().unwrap().len(), 1);
    assert_eq!(preview["content"]["files"][0]["name"], "notes.txt");
    assert_eq!(preview["content"]["files"][0]["size"], 12);
    assert_eq!(preview["readers"], json!(["Ana", "Ben"]));
    assert!(preview["kept_changes"].as_bool() == Some(false));
    let public_preview = preview.to_string();
    for private_part in [
        "private command output",
        "print-private-command",
        "private-device",
        "private-client-id",
        "private previous title",
        "private rejected tag",
        "private-run-id",
        "private-tool-call",
    ] {
        assert!(
            !public_preview.contains(private_part),
            "leaked {private_part}"
        );
    }

    let copied = w
        .ana
        .ok(
            "POST",
            &format!("{path}/copy"),
            Some(json!({"to":project,"print":preview["print"],"key":"one-open-copy-form"})),
        )
        .await;
    assert_eq!(w.ana.header("cache-control"), Some("no-store"));
    let copied_id = s(&copied["thread"]["id"]);
    let copied_thread: Thread = serde_json::from_value(copied["thread"].clone()).unwrap();
    assert_eq!(copied_thread.project.as_deref(), Some(project.as_str()));
    assert_eq!(copied_thread.space, "default");
    assert_eq!(copied_thread.state, ThreadState::Idle);
    assert!(copied_thread.run.is_none());
    assert!(copied_thread.repos.is_empty());
    assert!(copied_thread.agent.is_none());
    assert!(copied_thread.past_titles.is_empty());
    assert!(copied_thread.rejected_agent_tags.is_empty());
    assert!(copied_thread.agent_tags.is_empty());
    assert_eq!(copied["started_from"]["copy"], true);
    assert_eq!(copied["started_from"]["private"], false);
    assert_eq!(copied["started_from"]["id"], thread_id);
    assert_eq!(copied["events"].as_array().unwrap()[0]["field"], "copied");
    assert!(!copied.to_string().contains("private command output"));
    assert!(!copied.to_string().contains("print-private-command"));
    assert!(
        w.core
            .spaces
            .get::<Message>("default", "copy-tool-message")
            .await
            .unwrap()
            .is_none()
    );
    let copied_messages = w
        .core
        .spaces
        .every::<Message>("default", Some(&copied_id))
        .await
        .unwrap();
    assert_eq!(copied_messages.len(), 2);
    assert!(copied_messages.iter().all(|message| {
        message.from.is_none() && message.client_id.is_none() && message.tools.is_empty()
    }));
    let source_messages = w
        .core
        .spaces
        .every::<Message>(&space, Some(&thread_id))
        .await
        .unwrap();
    for source_message in &source_messages {
        let copy_id = key_id("msg", &["copy", &copied_id, &source_message.id]);
        let copy_message = copied_messages
            .iter()
            .find(|message| message.id == copy_id)
            .expect("the source message has a new copy ID");
        assert_eq!(copy_message.author, source_message.author);
        assert_eq!(copy_message.author_name, source_message.author_name);
        assert_eq!(copy_message.body, source_message.body);
        assert_eq!(copy_message.created, source_message.created);
        assert_ne!(copy_message.id, source_message.id);
    }

    let copied_files = w
        .core
        .spaces
        .every::<SavedFile>("default", Some(&copied_id))
        .await
        .unwrap();
    assert_eq!(copied_files.len(), 1);
    assert_eq!(copied_files[0].file.version, 1);
    assert_eq!(copied_files[0].file.run, "");
    assert_eq!(copied_files[0].file.worker, "Assistant");
    assert!(copied_files[0].call.is_none());
    assert_eq!(
        pieces::read_out(&w.core, "default", &copied_id, &copied_files[0].pieces)
            .await
            .unwrap()
            .unwrap(),
        b"newest bytes"
    );
    let link = w
        .core
        .spaces
        .get::<ChatLink>(&space, &copied_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(link.parent, thread_id);
    assert!(link.copy);

    let source_again = w.ana.ok("GET", &path, None).await;
    assert_eq!(source_again["started"][0]["copy"], true);
    assert_eq!(source_again["started"][0]["project_name"], "Shared");

    let first_run = w
        .ana
        .ok(
            "POST",
            &format!("/s/default/threads/{copied_id}/messages"),
            Some(json!({"text":"The first new project message"})),
        )
        .await;
    assert_eq!(first_run["messages"].as_array().unwrap().len(), 3);
    let run: Run = serde_json::from_value(first_run["run"].clone()).unwrap();
    assert_eq!(run.seen_message, 0, "a copy starts with no saved session");
    assert!(
        first_run["messages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|message| { message["body"] == "First message in the private chat" })
    );
    assert!(
        first_run["messages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|message| { message["body"] == "The assistant's visible answer" })
    );
    assert!(
        first_run["messages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|message| { message["body"] == "The first new project message" })
    );

    let member_copy = w
        .ben
        .ok("GET", &format!("/s/default/threads/{copied_id}"), None)
        .await;
    assert_eq!(
        member_copy["started_from"],
        json!({"private":true,"copy":true})
    );
    let relation = member_copy["started_from"].to_string();
    assert!(!relation.contains(&thread_id));
    assert!(!relation.contains(&space));

    let ana_hits = w
        .ana
        .ok(
            "GET",
            "/search?q=First%20message%20in%20the%20private%20chat",
            None,
        )
        .await;
    assert!(
        ana_hits["hits"]
            .as_array()
            .unwrap()
            .iter()
            .any(|hit| hit["thread"] == thread_id)
    );
    assert!(
        ana_hits["hits"]
            .as_array()
            .unwrap()
            .iter()
            .any(|hit| hit["thread"] == copied_id)
    );
    let ben_hits = w
        .ben
        .ok(
            "GET",
            "/search?q=First%20message%20in%20the%20private%20chat",
            None,
        )
        .await;
    assert!(
        ben_hits["hits"]
            .as_array()
            .unwrap()
            .iter()
            .any(|hit| hit["thread"] == copied_id)
    );
    assert!(
        !ben_hits["hits"]
            .as_array()
            .unwrap()
            .iter()
            .any(|hit| hit["thread"] == thread_id)
    );

    let same = w
        .ana
        .ok(
            "POST",
            &format!("{path}/copy"),
            Some(json!({"to":project,"print":preview["print"],"key":"one-open-copy-form"})),
        )
        .await;
    assert_eq!(same["thread"]["id"], copied_id);
    assert_eq!(
        w.core
            .spaces
            .every::<ThreadEvent>("default", Some(&copied_id))
            .await
            .unwrap()
            .len(),
        1
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn source_and_destination_access_are_opaque_and_archived_projects_are_refused() {
    let mut w = world("threads-copy-access").await;
    let shared = w.project("Shared", &[]).await;
    let (_path, ben_space, ben_source) = {
        let result = w
            .ben
            .ok(
                "POST",
                "/threads",
                Some(json!({"text":"Ben private source"})),
            )
            .await;
        let space = s(&result["thread"]["space"]);
        let thread_id = s(&result["thread"]["id"]);
        let run = s(&result["run"]["id"]);
        w.core
            .spaces
            .patch::<Run>(&space, &run, json!({"state":"done"}))
            .await
            .unwrap();
        let path = format!("/s/{space}/threads/{thread_id}");
        (path, space, result)
    };
    let source_id = s(&ben_source["thread"]["id"]);
    let private = format!("/s/{ben_space}/threads/{source_id}/copy?to={shared}");
    let missing = format!("/s/{ben_space}/threads/no-such-thread/copy?to={shared}");
    let (private_status, private_body) = w.ana.send("GET", &private, None).await;
    let (other_status, other_body) = w.cy.send("GET", &private, None).await;
    let (missing_status, missing_body) = w.ana.send("GET", &missing, None).await;
    assert_eq!(private_status, StatusCode::NOT_FOUND);
    assert_eq!(private_status, other_status);
    assert_eq!(private_body, other_body);
    assert_eq!(private_status, missing_status);
    assert_eq!(private_body, missing_body);
    assert!(!private_body.to_string().contains(&source_id));

    let (_own_path, own_space, own) = source(&mut w, "Readable source").await;
    let own_path = format!("/s/{own_space}/threads/{}/copy", s(&own["thread"]["id"]));
    let unknown = format!("{own_path}?to=no-such-project");
    let unreadable = format!("{own_path}?to={shared}");
    let (unknown_status, unknown_body) = w.ben.send("GET", &unknown, None).await;
    let (unreadable_status, unreadable_body) = w.ben.send("GET", &unreadable, None).await;
    assert_eq!(unknown_status, StatusCode::NOT_FOUND);
    assert_eq!(unknown_status, unreadable_status);
    assert_eq!(unknown_body, unreadable_body);

    let archived = w.project("Archived", &[]).await;
    w.archive(&archived).await;
    let path = format!(
        "/s/{own_space}/threads/{}/copy?to={archived}",
        s(&own["thread"]["id"])
    );
    let preview = w.ana.ok("GET", &path, None).await;
    assert_eq!(
        preview["reasons"],
        json!(["The destination project is archived."])
    );
    let (status, refused) = w
        .ana
        .send(
            "POST",
            path.split('?').next().unwrap(),
            Some(json!({"to":archived,"print":preview["print"],"key":"archived-copy"})),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(refused["code"], "archived");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_changed_print_and_refused_atomic_batch_leave_no_copy_or_file_bytes() {
    let mut w = world("threads-copy-atomic").await;
    let project = w.project("Target", &[&w.ben_id]).await;
    let (path, space, source_view) = source(&mut w, "First stable message").await;
    let source_id = s(&source_view["thread"]["id"]);
    saved_file(&w, &space, &source_id, "atomic-file", 1, b"file bytes").await;
    let preview_path = format!("{path}/copy?to={project}");
    let preview = w.ana.ok("GET", &preview_path, None).await;
    let mut source_messages = w
        .core
        .spaces
        .every::<Message>(&space, Some(&source_id))
        .await
        .unwrap();
    let mut added = source_messages.pop().unwrap();
    added.id = "copy-after-preview".into();
    added.body = "A message added after the preview".into();
    added.created += 100;
    w.core.spaces.put(&space, &added).await.unwrap();
    let (status, changed) = w
        .ana
        .send(
            "POST",
            &format!("{path}/copy"),
            Some(json!({"to":project,"print":preview["print"],"key":"changed-copy"})),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(changed["code"], "changed");
    let thread_id = key_id("th", &[&w.ana_id, &source_id, "changed-copy"]);
    assert!(
        w.core
            .spaces
            .get::<Thread>("default", &thread_id)
            .await
            .unwrap()
            .is_none()
    );

    let before_member = w.ana.ok("GET", &preview_path, None).await;
    w.members(&project, &[&w.ana_id, &w.ben_id, &w.cy_id]).await;
    let (status, changed) = w
        .ana
        .send(
            "POST",
            &format!("{path}/copy"),
            Some(json!({"to":project,"print":before_member["print"],"key":"member-changed-copy"})),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(changed["code"], "changed");

    // A conflicting message insert rejects the whole batch after the file
    // bytes were staged. The thread and file records roll back, and the bytes
    // of this attempt are removed.
    let refused_key = "refused-copy";
    let refused_id = key_id("th", &[&w.ana_id, &source_id, refused_key]);
    let source_message = w
        .core
        .spaces
        .every::<Message>(&space, Some(&source_id))
        .await
        .unwrap()
        .into_iter()
        .min_by_key(|message| message.created)
        .unwrap();
    let conflicting_message = Message {
        id: key_id("msg", &["copy", &refused_id, &source_message.id]),
        thread: "unrelated-thread".into(),
        author: AuthorKind::Person,
        author_id: w.ana_id.clone(),
        author_name: "Ana".into(),
        body: "collision".into(),
        from: None,
        client_id: None,
        created: 1,
        tools: Vec::new(),
    };
    w.core
        .spaces
        .put("default", &conflicting_message)
        .await
        .unwrap();
    let fresh = w.ana.ok("GET", &preview_path, None).await;
    let (status, _) = w
        .ana
        .send(
            "POST",
            &format!("{path}/copy"),
            Some(json!({"to":project,"print":fresh["print"],"key":refused_key})),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(
        w.core
            .spaces
            .get::<Thread>("default", &refused_id)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        w.core
            .spaces
            .every::<SavedFile>("default", Some(&refused_id))
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        w.core
            .spaces
            .bucket()
            .list(&pieces::prefix("default", &refused_id).unwrap())
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn copy_refusals_cover_queued_runs_subagents_quick_chats_empty_threads_and_file_limits() {
    let mut w = world("threads-copy-refusals").await;
    let project = w.project("Target", &[&w.ben_id]).await;
    let (path, initial) = w.thread(None, "A queued private session").await;
    let space = s(&initial["thread"]["space"]);
    let preview = w
        .ana
        .ok("GET", &format!("{path}/copy?to={project}"), None)
        .await;
    assert!(
        preview["reasons"]
            .as_array()
            .unwrap()
            .iter()
            .any(|reason| reason == "Wait for the run to finish before copying.")
    );

    let waiting_run = s(&initial["run"]["id"]);
    w.core
        .spaces
        .patch::<Run>(&space, &waiting_run, json!({"state":"needs_input"}))
        .await
        .unwrap();
    let waiting = w
        .ana
        .ok("GET", &format!("{path}/copy?to={project}"), None)
        .await;
    assert!(
        !waiting["reasons"]
            .as_array()
            .unwrap()
            .iter()
            .any(|reason| reason == "Wait for the run to finish before copying.")
    );

    let thread_id = s(&initial["thread"]["id"]);
    w.core
        .spaces
        .patch::<Thread>(&space, &thread_id, json!({"quick":true}))
        .await
        .unwrap();
    let preview = w
        .ana
        .ok("GET", &format!("{path}/copy?to={project}"), None)
        .await;
    assert!(
        preview["reasons"]
            .as_array()
            .unwrap()
            .iter()
            .any(|reason| reason == "A quick chat cannot be copied.")
    );

    w.core
        .spaces
        .patch::<Thread>(
            &space,
            &thread_id,
            json!({"quick":false,"helper":{"parent":"parent","parent_run":"run","spent_before":0}}),
        )
        .await
        .unwrap();
    let preview = w
        .ana
        .ok("GET", &format!("{path}/copy?to={project}"), None)
        .await;
    assert!(
        preview["reasons"]
            .as_array()
            .unwrap()
            .iter()
            .any(|reason| reason == "A subagent session cannot be copied.")
    );

    let (empty_path, empty_space, empty) = source(&mut w, "Delete this message").await;
    let empty_id = s(&empty["thread"]["id"]);
    for message in w
        .core
        .spaces
        .every::<Message>(&empty_space, Some(&empty_id))
        .await
        .unwrap()
    {
        w.core
            .spaces
            .delete::<Message>(&empty_space, &message.id)
            .await
            .unwrap();
    }
    let preview = w
        .ana
        .ok("GET", &format!("{empty_path}/copy?to={project}"), None)
        .await;
    assert!(
        preview["reasons"]
            .as_array()
            .unwrap()
            .iter()
            .any(|reason| reason == "A session with no messages cannot be copied.")
    );

    let (large_path, large_space, large) = source(&mut w, "Large saved file").await;
    let large_id = s(&large["thread"]["id"]);
    let too_large = SavedFile {
        file: ThreadFile {
            id: "oversized-file".into(),
            thread: large_id,
            run: String::new(),
            worker: "Assistant".into(),
            name: "large.bin".into(),
            version: 1,
            kind: FileKind::Other,
            content_type: "application/octet-stream".into(),
            size: MAX_THREAD + 1,
            sha256: "00".repeat(32),
            created: 1,
        },
        pieces: Vec::new(),
        call: None,
    };
    w.core.spaces.put(&large_space, &too_large).await.unwrap();
    let preview = w
        .ana
        .ok("GET", &format!("{large_path}/copy?to={project}"), None)
        .await;
    assert!(
        preview["reasons"]
            .as_array()
            .unwrap()
            .iter()
            .any(|reason| reason == "The saved files are too large to copy together.")
    );
    assert_eq!(preview["content"]["files"][0]["name"], "large.bin");

    let (long_path, long_space, long) = source(&mut w, "Long session").await;
    let mut message = w
        .core
        .spaces
        .every::<Message>(&long_space, Some(&s(&long["thread"]["id"])))
        .await
        .unwrap()
        .remove(0);
    message.body = "x".repeat((6 << 20) + 1);
    w.core.spaces.put(&long_space, &message).await.unwrap();
    let preview = w
        .ana
        .ok("GET", &format!("{long_path}/copy?to={project}"), None)
        .await;
    assert_eq!(
        preview["reasons"],
        json!(["The messages are too long to copy together."])
    );

    // A file whose bytes are gone or changed: no copy, and nothing stays.
    let (bad_path, bad_space, bad) = source(&mut w, "Lost file").await;
    let bad_id = s(&bad["thread"]["id"]);
    saved_file(&w, &bad_space, &bad_id, "lost-file", 1, b"bytes").await;
    w.core
        .spaces
        .patch::<SavedFile>(&bad_space, "lost-file", json!({"sha256":"00".repeat(32)}))
        .await
        .unwrap();
    let preview = w
        .ana
        .ok("GET", &format!("{bad_path}/copy?to={project}"), None)
        .await;
    let (status, _) = w
        .ana
        .send(
            "POST",
            &format!("{bad_path}/copy"),
            Some(json!({"to":project,"print":preview["print"],"key":"lost-file-copy"})),
        )
        .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    let none = key_id("th", &[&w.ana_id, &bad_id, "lost-file-copy"]);
    assert!(
        w.core
            .spaces
            .get::<Thread>("default", &none)
            .await
            .unwrap()
            .is_none()
    );

    let (local_path, local_space, local) = source(&mut w, "Local session").await;
    w.core
        .spaces
        .patch::<Thread>(
            &local_space,
            &s(&local["thread"]["id"]),
            json!({"local":{"open":true,"computer":"pc","folder":"/private","conn":1,"seen":1,"working":false,"control":false}}),
        )
        .await
        .unwrap();
    let preview = w
        .ana
        .ok("GET", &format!("{local_path}/copy?to={project}"), None)
        .await;
    assert!(
        preview["reasons"]
            .as_array()
            .unwrap()
            .iter()
            .any(|reason| reason == "End the local session before copying.")
    );

    let (project_path, project_space, project_source) =
        source(&mut w, "Project-thread impostor").await;
    w.core
        .spaces
        .patch::<Thread>(
            &project_space,
            &s(&project_source["thread"]["id"]),
            json!({"project":project}),
        )
        .await
        .unwrap();
    let preview = w
        .ana
        .ok("GET", &format!("{project_path}/copy?to={project}"), None)
        .await;
    assert!(
        preview["reasons"]
            .as_array()
            .unwrap()
            .iter()
            .any(|reason| reason == "A session in a project can be moved instead.")
    );

    let (kept_path, _, kept_view) = source(&mut w, "Kept changes").await;
    let kept_run = s(&kept_view["run"]["id"]);
    let kept_space = s(&kept_view["thread"]["space"]);
    w.core
        .spaces
        .patch::<Run>(
            &kept_space,
            &kept_run,
            json!({"kept":{"reason":"private reason"}}),
        )
        .await
        .unwrap();
    let kept = w
        .ana
        .ok("GET", &format!("{kept_path}/copy?to={project}"), None)
        .await;
    assert_eq!(kept["kept_changes"], true);
    assert!(!kept.to_string().contains("private reason"));
}
