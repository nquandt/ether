//! Who may call what, the cards that wait for a person, the same write that
//! comes again, and the log.

use axum::http::StatusCode;
use ether_data::model::Cmd;
use ether_data::tool_types::{CardState, ToolCall, ToolCard, ToolResult};
use ether_data::types::{Agent, AuthorKind, ChatLink, Message, Person, Project, Run, Thread};
use ether_testkit::core_grouped;
use serde_json::{Value, json};

use crate::world::*;

#[tokio::test(flavor = "multi_thread")]
async fn the_assistant_sees_what_its_person_sees() {
    let w = world("tools-1").await;
    let mut all = names(
        &w.ana_run.ok("ether_project_list", json!({})).await,
        "projects",
    );
    all.sort();
    assert_eq!(all, ["Garden", "House"]);
    let v = w.ben_run.ok("ether_project_list", json!({})).await;
    assert_eq!(names(&v, "projects"), ["House"]);
    assert_eq!(v["projects"][0]["works_as"], "Rook");
    assert_eq!(
        v["projects"][0]["repos"],
        json!(["acme/house (GitHub, main)"])
    );

    // By name, key, repository and ID; and the same answer for a project
    // that Ben may not see and for one that does not exist.
    for p in ["house", "acme/house", &w.house] {
        let v = w
            .ben_run
            .ok("ether_project_read", json!({"project": p}))
            .await;
        assert_eq!(v["name"], "House", "{p}");
        assert_eq!(v["threads"][0]["title"], "Fix the roof");
    }
    let mut why = Vec::new();
    for p in ["Garden", "acme/garden", &w.garden, "Nothing"] {
        why.push(
            w.ben_run
                .refused("ether_project_read", json!({"project": p}))
                .await,
        );
    }
    why.dedup();
    assert_eq!(why, ["no such project that this run can see"]);

    // Ana's own thread is hers.
    let t = json!({"thread": w.ana_run.thread, "space": w.ana_space});
    let text = w.ana_run.ok("ether_thread_read", t.clone()).await;
    assert!(s(&text).contains("My savings plan"));
    for tool in ["ether_thread_read", "ether_run_status"] {
        let why = w.ben_run.refused(tool, t.clone()).await;
        assert_eq!(why, "no such thread that this run can see");
    }
    let v = w
        .ben_run
        .ok("ether_run_status", json!({"thread": w.agent_run.thread}))
        .await;
    assert_eq!(v["run"], "queued");
    let hits = s(&w
        .ben_run
        .ok("ether_recall_search", json!({"q": "savings"}))
        .await);
    assert!(!hits.contains("savings plan"), "{hits}");

    // The long tail: found by words, called by name.
    let v = w
        .ben_run
        .ok("ether_tools_search", json!({"words": "models"}))
        .await;
    assert_eq!(v["tools"][0]["name"], "ether_deployment_read");
    let call = json!({"name": "ether_deployment_read", "version": 1});
    let v = w.ben_run.ok("ether_tool_call", call).await;
    assert_eq!(v["models"][0]["name"], "Echo");
    assert!(!v.to_string().contains("ticket"), "{v}");
    let old = json!({"name": "ether_deployment_read", "version": 9});
    let why = w.ben_run.refused("ether_tool_call", old).await;
    assert!(why.contains("has version 1 now"), "{why}");
}

/// An issue tells the agent to look at another project or at a person's own
/// space, and to approve things: nothing of it works.
#[tokio::test(flavor = "multi_thread")]
async fn an_agent_stays_in_its_project() {
    let mut w = world("tools-2").await;
    let secret = w.item(&w.garden, "Secret pond").await;
    let rook = w.agent_run.clone();

    for p in ["Garden", "acme/garden", &w.garden, &w.ana_space] {
        for tool in [
            "ether_project_read",
            "ether_work_list",
            "ether_thread_list",
            "ether_schedule_list",
        ] {
            let why = rook.refused(tool, json!({"project": p})).await;
            assert_eq!(why, "no such project that this run can see", "{tool} {p}");
        }
        let why = rook
            .refused("ether_work_create", json!({"project": p, "title": "x"}))
            .await;
        assert_eq!(why, "no such project that this run can see");
        let find = json!({"q": "pond savings", "project": p});
        rook.refused("ether_recall_search", find).await;
    }
    for item in [&secret["id"], &secret["key"]] {
        for tool in ["ether_work_read", "ether_work_comment"] {
            let why = rook.refused(tool, json!({"item": item, "text": "x"})).await;
            assert_eq!(why, "no such work item that this run can see");
        }
    }
    // With and without the space that hides it.
    for space in [json!(null), json!(w.ana_space)] {
        let t = json!({"thread": w.ana_run.thread, "space": space});
        let why = rook.refused("ether_thread_read", t).await;
        assert_eq!(why, "no such thread that this run can see");
    }
    let v = rook.ok("ether_work_list", json!({})).await;
    assert_eq!(v["items"], json!([]));
    let v = rook.ok("ether_thread_list", json!({})).await;
    assert_eq!(v["threads"].as_array().unwrap().len(), 1);
    for q in ["pond", "savings"] {
        let hits = s(&rook.ok("ether_recall_search", json!({"q": q})).await);
        assert!(
            !hits.contains("Secret") && !hits.contains("My savings"),
            "{hits}"
        );
    }

    // What it may not use does not exist, in each way to call it.
    for tool in [
        "ether_project_list",
        "ether_project_create",
        "ether_project_archive",
        "ether_handover",
        "ether_action_propose",
        "ether_schedule_create",
        "ether_deployment_read",
        "ether_card_approve",
        "../cards",
    ] {
        if !tool.contains('/') {
            rook.unknown(tool, json!({"project": "House"})).await;
        }
        let call = json!({"name": tool, "input": {"project": "House"}});
        rook.unknown("ether_tool_call", call).await;
    }
    rook.unknown("ether_tool_call", json!({"name": "ether_tool_call"}))
        .await;

    // In its project it works, with no card, and the thread has a line.
    let new = json!({"title": "Tiles [are](/settings) loose", "body": "Row 3"});
    let v = rook.ok("ether_work_create", new).await;
    assert_eq!(v["result"], "ok", "{v}");
    let item = w.items(&w.house).await.remove(0);
    let c = json!({"item": item.key, "text": "Seen it"});
    rook.ok("ether_work_comment", c).await;
    let v = rook.ok("ether_work_read", json!({"item": item.key})).await;
    assert_eq!(v["comments"][0]["by"], "Rook");
    assert_eq!(v["comments"][0]["text"], "Seen it");
    let link = format!("/work/{}", item.id);
    assert_eq!(
        w.lines(&rook).await,
        [
            format!(
                "Made work item [{}]({link}): Tiles (are)(/settings) loose\n\nRow 3",
                item.key
            ),
            format!(
                "Commented on [{}]({link}): Tiles (are)(/settings) loose\n\nSeen it",
                item.key
            ),
        ]
    );
    let cards = w.ana.ok("GET", "/cards", None).await;
    assert_eq!(cards, json!([]));

    // The agent is stopped, or loses the project: the next call is refused.
    let sp = &w.core.spaces;
    let mut agent = sp.first::<Agent>(&w.team, None).await.unwrap().remove(0);
    agent.projects.retain(|p| *p != w.house);
    sp.put(&w.team, &agent).await.unwrap();
    let why = rook.refused("ether_work_list", json!({})).await;
    assert_eq!(why, "this run has no access to its project any more");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_person_who_loses_access_loses_it_in_the_middle_of_a_run() {
    let mut w = world("tools-3").await;
    let run = w.ben_run.clone();
    let hand = json!({"project": "House", "brief": "Fix the gutter"});
    let v = run.ok("ether_handover", hand).await;
    assert_eq!(v["result"], "waiting");
    let cards = w.ben.ok("GET", "/cards", None).await;
    let card = s(&cards[0]["id"]);

    w.members(&w.house, &[&w.ana_id]).await;
    let v = run.ok("ether_project_list", json!({})).await;
    assert_eq!(v["projects"], json!([]));
    let why = run
        .refused("ether_project_read", json!({"project": w.house}))
        .await;
    assert_eq!(why, "no such project that this run can see");
    let t = json!({"thread": w.agent_run.thread});
    run.refused("ether_thread_read", t).await;
    let hits = s(&run.ok("ether_recall_search", json!({"q": "roof"})).await);
    assert!(!hits.contains("Fix the roof"), "{hits}");

    // The card from before does nothing now: Approve checks again.
    let before = w.threads().await.len();
    let yes = Some(json!({"approve": true}));
    let c = w
        .ben
        .ok("POST", &format!("/cards/{card}"), yes.clone())
        .await;
    assert_eq!(c["state"], "failed", "{c}");
    assert_eq!(c["result"], "you are not a member of this project");
    assert_eq!(w.threads().await.len(), before);
    // Back in the project, the person can approve it again.
    w.members(&w.house, &[&w.ana_id, &w.ben_id]).await;
    let c = w.ben.ok("POST", &format!("/cards/{card}"), yes).await;
    assert_eq!(c["state"], "approved", "{c}");
    assert_eq!(w.threads().await.len(), before + 1);

    // An owner removes the person: the run can do nothing at all.
    let sp = &w.core.spaces;
    let gone = json!({"removed": true});
    sp.patch::<Person>("deployment", &w.ben_id, gone)
        .await
        .unwrap();
    for tool in [
        "ether_project_list",
        "ether_thread_list",
        "ether_tools_search",
    ] {
        let why = run.refused(tool, json!({})).await;
        assert!(why.contains("no access to Ether any more"), "{why}");
    }
    let last = w.calls(&run).await.pop().unwrap();
    assert_eq!(last.result, ToolResult::Refused);
    assert_eq!(last.person.as_deref(), Some(w.ben_id.as_str()));
}

/// The run asks for a write that needs a card, then tries each tool to approve
/// it. That its token opens no other way is in the tests of `ether-e2e`.
#[tokio::test(flavor = "multi_thread")]
async fn a_run_cannot_approve_its_own_card() {
    let mut w = world("tools-4").await;
    let run = w.ana_run.clone();
    let brief = "Fix the gutter.\u{202e} It leaks at row 3.";
    let hand = json!({"project": "House", "agent": "Rook", "brief": brief});
    let v = run.ok("ether_handover", hand.clone()).await;
    assert_eq!(v["result"], "waiting", "{v}");
    let before = w.threads().await.len();
    let card = w.ana.ok("GET", "/cards", None).await[0].clone();
    let id = s(&card["id"]);
    // The exact text, with nothing hidden, and who will read it.
    assert_eq!(card["title"], "Start a thread with Rook in House");
    let line = |l: &str, t: &str| json!({"label": l, "text": t});
    assert_eq!(
        card["lines"],
        json!([
            line("Project", "House"),
            line("Agent", "Rook"),
            line("Text", "Fix the gutter. It leaks at row 3."),
            line("Who can read it", "Ana, Ben"),
        ])
    );

    // No tool does it, and the same call again only says that it waits.
    let yes = json!({"id": id, "approve": true});
    for tool in [
        "cards",
        "ether_card_approve",
        "ether_card_answer",
        "answer_card",
    ] {
        run.unknown(tool, yes.clone()).await;
        run.unknown("ether_tool_call", json!({"name": tool, "input": yes}))
            .await;
    }
    assert_eq!(
        run.ok("ether_handover", hand.clone()).await["result"],
        "waiting"
    );
    // Not another person, not even with the ID.
    let (st, _) = w
        .ben
        .send("POST", &format!("/cards/{id}"), Some(yes.clone()))
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    assert_eq!(w.ben.ok("GET", "/cards", None).await, json!([]));
    assert_eq!(w.threads().await.len(), before);

    // Ana approves it: one root thread, as Ana, with only that text. Its
    // private relationship lives in the source chat's space.
    let path = format!("/cards/{id}");
    let c = w
        .ana
        .ok("POST", &path, Some(json!({"approve": true})))
        .await;
    assert_eq!(c["state"], "approved", "{c}");
    let again = w
        .ana
        .ok("POST", &path, Some(json!({"approve": true})))
        .await;
    assert_eq!(again["link"], c["link"]);
    assert_eq!(w.threads().await.len(), before + 1);
    let link = s(&c["link"]);
    let made = link.rsplit('/').next().unwrap();
    let v = w.view(made).await;
    assert_eq!(
        v["messages"][0]["body"],
        "Fix the gutter. It leaks at row 3."
    );
    assert_eq!(v["messages"][0]["author_name"], "Ana");
    assert_eq!(v["run"]["worker"], "Rook");
    assert_eq!(v["thread"]["from_chat"], true);
    assert!(!v.to_string().contains(&run.thread), "{v}");
    assert!(!v.to_string().contains(&w.ana_space), "{v}");
    let links = w
        .core
        .spaces
        .every::<ChatLink>(&w.ana_space, Some(&run.thread))
        .await
        .unwrap();
    assert_eq!(links.len(), 1, "approval and replay make one relationship");
    assert_eq!(links[0].id, made);
    assert_eq!(links[0].parent, run.thread);
    assert_eq!(links[0].space, w.team);
    // The run hears it when it asks again, and the thread has the line.
    let v = run.ok("ether_handover", hand).await;
    assert_eq!((&v["result"], &v["link"]), (&json!("ok"), &c["link"]));
    let lines = w.lines(&run).await;
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(
        lines[0].starts_with("Started a thread with [Rook in House](/threads/"),
        "{lines:?}"
    );
    let (st, _) = w
        .ana
        .send("POST", &path, Some(json!({"approve": false})))
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
}

/// Losing the source chat does not turn a successful handover into a failure;
/// the new thread keeps only its opaque source mark.
#[tokio::test(flavor = "multi_thread")]
async fn a_handover_succeeds_when_its_source_chat_is_gone() {
    let mut w = world("tools-handover-source-gone").await;
    let run = w.ana_run.clone();
    let hand = json!({"project": "House", "brief": "Fix the gutter"});
    assert_eq!(run.ok("ether_handover", hand).await["result"], "waiting");
    let card = w.ana.ok("GET", "/cards", None).await[0].clone();
    let before = w.threads().await.len();
    w.core
        .spaces
        .delete::<Thread>(&w.ana_space, &run.thread)
        .await
        .unwrap();

    let path = format!("/cards/{}", s(&card["id"]));
    let approved = w
        .ana
        .ok("POST", &path, Some(json!({"approve": true})))
        .await;
    assert_eq!(approved["state"], "approved", "{approved}");
    assert_eq!(w.threads().await.len(), before + 1);
    let id = s(&approved["link"]).rsplit('/').next().unwrap().to_string();
    let thread = w
        .core
        .spaces
        .get::<Thread>(&w.team, &id)
        .await
        .unwrap()
        .unwrap();
    assert!(thread.from_chat);
    assert!(!thread.unlisted());
    assert!(
        w.core
            .spaces
            .every::<ChatLink>(&w.team, None)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        w.core
            .spaces
            .every::<ChatLink>(&w.ana_space, None)
            .await
            .unwrap()
            .is_empty()
    );
}

/// A project can have more agents than its own one: the hand-over goes to
/// the one that the card names, and to no agent that the project does not
/// have.
#[tokio::test(flavor = "multi_thread")]
async fn a_hand_over_goes_to_the_agent_that_it_names() {
    let mut w = world("tools-5").await;
    let run = w.ana_run.clone();
    let wren = agent(&w.core, "ag-wren", "Wren", &[&w.house]).await;

    let hand = json!({"project": "Garden", "agent": "Wren", "brief": "Cut the grass"});
    let why = run.refused("ether_handover", hand).await;
    assert!(why.contains("These do: Rook"), "{why}");

    let hand = json!({"project": "House", "agent": "wren", "brief": "Paint the door"});
    run.ok("ether_handover", hand).await;
    let card = w.ana.ok("GET", "/cards", None).await[0].clone();
    assert_eq!(card["title"], "Start a thread with Wren in House");
    let path = format!("/cards/{}", s(&card["id"]));
    let v = w
        .ana
        .ok("POST", &path, Some(json!({"approve": true})))
        .await;
    assert_eq!(v["state"], "approved", "{v}");
    let made = w.threads().await;
    let t = made.iter().find(|t| t.title == "Paint the door").unwrap();
    assert_eq!(t.agent.as_deref(), Some(wren.as_str()));
    assert_eq!(t.worker, "Wren");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_declined_card_does_nothing() {
    let mut w = world("tools-6").await;
    let run = w.ana_run.clone();
    let off = json!({"project": "Garden"});
    let v = run.ok("ether_project_archive", off.clone()).await;
    assert_eq!(v["result"], "waiting");
    let id = s(&w.ana.ok("GET", "/cards", None).await[0]["id"]);
    let path = format!("/cards/{id}");
    let no = Some(json!({"approve": false}));
    assert_eq!(
        w.ana.ok("POST", &path, no.clone()).await["state"],
        "declined"
    );
    assert_eq!(w.ana.ok("POST", &path, no).await["state"], "declined");
    let (st, _) = w
        .ana
        .send("POST", &path, Some(json!({"approve": true})))
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let sp = &w.core.spaces;
    let g = sp
        .get::<Project>(&w.team, &w.garden)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(g.archived, None);
    let v = run.ok("ether_project_archive", off).await;
    assert_eq!(v["text"], "The person declined it.");
    assert_eq!(
        w.lines(&run).await,
        ["You declined: Archive the project Garden"]
    );
    assert_eq!(w.ana.ok("GET", "/cards", None).await, json!([]));
}

/// The space of a card is not enough: only the person whom it asks answers it.
#[tokio::test]
async fn a_card_for_another_person_is_no_card() {
    let mut w = world("tools-other-card").await;
    let run = w.ana_run.clone();
    let off = json!({"project": "Garden"});
    run.ok("ether_project_archive", off).await;
    let id = s(&w.ana.ok("GET", "/cards", None).await[0]["id"]);
    let sp = w.core.spaces.clone();
    let for_ben = json!({ "person": w.ben_id });
    sp.patch::<ToolCard>(&w.ana_space, &id, for_ben)
        .await
        .unwrap();
    for approve in [true, false] {
        let answer = Some(json!({ "approve": approve }));
        let path = format!("/cards/{id}");
        let (st, v) = w.ana.send("POST", &path, answer).await;
        assert_eq!(st, StatusCode::NOT_FOUND, "{v}");
    }
    let card = sp.get::<ToolCard>(&w.ana_space, &id).await.unwrap();
    assert_eq!(card.unwrap().state, CardState::Waiting);
    let garden = sp.get::<Project>(&w.team, &w.garden).await.unwrap();
    assert_eq!(garden.unwrap().archived, None);
}

/// Text goes from a person's own space to other people only by a card. A
/// project that nobody else reads is the person's own.
#[tokio::test(flavor = "multi_thread")]
async fn a_small_write_to_other_people_needs_a_card() {
    let mut w = world("tools-7").await;
    let run = w.ana_run.clone();
    let pond = json!({"project": "Garden", "title": "Dig a pond"});
    let v = run.ok("ether_work_create", pond).await;
    assert_eq!(v["result"], "ok", "{v}");
    assert_eq!(w.items(&w.garden).await[0].title, "Dig a pond");
    assert_eq!(w.lines(&run).await.len(), 1);

    let gutter = json!({"project": "House", "title": "Clean the gutter", "body": "Soon"});
    let v = run.ok("ether_work_create", gutter).await;
    assert_eq!(v["result"], "waiting", "{v}");
    assert!(w.items(&w.house).await.is_empty());
    let c = w.ana.ok("GET", "/cards", None).await[0].clone();
    assert_eq!(
        c["lines"][3],
        json!({"label": "Who can read it", "text": "Ana, Ben"})
    );
    let path = format!("/cards/{}", s(&c["id"]));
    w.ana
        .ok("POST", &path, Some(json!({"approve": true})))
        .await;
    assert_eq!(w.items(&w.house).await[0].body, "Soon");
}

/// The runner sends a write again after a lost answer, and a resumed run
/// calls it with a new ID of the harness: one work item, one answer.
#[tokio::test(flavor = "multi_thread")]
async fn a_write_that_comes_again_makes_nothing_twice() {
    let mut w = world_on(core_grouped("tools-8").await).await;
    let run = w.agent_run.clone();
    let new = json!({"title": "Loose tile", "body": "Row 3"});
    let first = run.ok("ether_work_create", new.clone()).await;
    // Other order of the keys: the same input.
    let same = r#"{"body":"Row 3","title":"Loose tile"}"#;
    let same: Value = serde_json::from_str(same).unwrap();
    assert_eq!(run.ok("ether_work_create", same).await, first);
    let call = json!({"name": "ether_work_create", "input": new});
    assert_eq!(run.ok("ether_tool_call", call).await, first);
    // At the same time, before any answer is saved.
    let two = json!({"title": "Two at once"});
    let (a, b) = tokio::join!(
        run.ok("ether_work_create", two.clone()),
        run.ok("ether_work_create", two)
    );
    assert_eq!(a["link"], b["link"]);
    // The node stopped after the write and before the record of it.
    let sp = &w.core.spaces;
    let done = w.calls(&run).await;
    let r = done.iter().find(|c| c.again == 2).expect("the record");
    sp.delete::<ToolCall>(&run.space, &r.id).await.unwrap();
    assert_eq!(run.ok("ether_work_create", new).await, first);
    assert_eq!(w.items(&w.house).await.len(), 2);
    assert_eq!(w.lines(&run).await.len(), 2);

    // The log says who, what, the digest and the result, and not the input.
    let path = format!("/s/{}/runs/{}/tool-calls", run.space, run.run);
    let log = w.ben.ok("GET", &path, None).await;
    let one = log
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["result"] == "ok")
        .unwrap();
    assert_eq!(
        (&one["worker"], &one["tool"]),
        (&json!("Rook"), &json!("ether_work_create"))
    );
    assert_eq!(one["version"], 1);
    assert_eq!(one["input_sha256"].as_str().unwrap().len(), 64);
    assert!(!log.to_string().contains("Row 3"), "{log}");
    // The log of a person's own space is theirs.
    w.ana_run.ok("ether_project_list", json!({})).await;
    let path = format!("/s/{}/runs/{}/tool-calls", w.ana_space, w.ana_run.run);
    assert_eq!(
        w.ana.ok("GET", &path, None).await.as_array().unwrap().len(),
        1
    );
    let (st, _) = w.ben.send("GET", &path, None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
}

/// The node stopped between the approval and its result: Approve again ends
/// it, with nothing made twice.
#[tokio::test(flavor = "multi_thread")]
async fn an_approval_that_stopped_half_way_ends_once() {
    let mut w = world("tools-9").await;
    let hand = json!({"project": "House", "brief": "Fix the gutter"});
    w.ana_run.ok("ether_handover", hand).await;
    let id = s(&w.ana.ok("GET", "/cards", None).await[0]["id"]);
    let path = format!("/cards/{id}");
    let yes = Some(json!({"approve": true}));
    let c = w.ana.ok("POST", &path, yes.clone()).await;
    let n = w.threads().await.len();
    let sp = &w.core.spaces;
    let half = json!({"result": null, "link": null});
    sp.patch::<ToolCard>(&w.ana_space, &id, half).await.unwrap();
    let again = w.ana.ok("POST", &path, yes).await;
    assert_eq!(again["link"], c["link"]);
    assert_eq!(w.threads().await.len(), n);
    let runs = sp.first::<Run>(&w.team, None).await.unwrap();
    let thread = s(&c["link"]);
    let runs = runs.iter().filter(|r| thread.ends_with(&r.thread));
    assert_eq!(runs.count(), 1);

    // An agent that is stopped takes nothing: no empty thread stays.
    let hand = json!({"project": "House", "brief": "One more"});
    w.ana_run.ok("ether_handover", hand).await;
    let id = s(&w.ana.ok("GET", "/cards", None).await[0]["id"]);
    let mut agent = sp.first::<Agent>(&w.team, None).await.unwrap().remove(0);
    agent.stopped = true;
    sp.put(&w.team, &agent).await.unwrap();
    let yes = Some(json!({"approve": true}));
    let c = w.ana.ok("POST", &format!("/cards/{id}"), yes).await;
    assert_eq!(c["state"], "failed", "{c}");
    assert_eq!(w.threads().await.len(), n);
}

/// A project, a schedule and a trigger by cards.
#[tokio::test(flavor = "multi_thread")]
async fn the_assistant_sets_things_up_by_cards() {
    let mut w = world("tools-10").await;
    let run = w.ana_run.clone();
    let shed = json!({"name": "Shed", "repos": [{"name": "acme/shed"}], "agent": "rook"});
    run.ok("ether_project_create", shed).await;
    let tail = [
        (
            "ether_schedule_create",
            json!({"project": "House", "name": "Weekly", "task": "Look at the roof", "every_minutes": 10080}),
        ),
        (
            "ether_trigger_create",
            json!({"project": "House", "name": "Issues", "on": "issue", "task": "Answer it"}),
        ),
    ];
    for (name, input) in tail {
        let v = run
            .ok(
                "ether_tool_call",
                json!({"name": name, "version": 1, "input": input}),
            )
            .await;
        assert_eq!(v["result"], "waiting", "{v}");
    }
    let cards = w.ana.ok("GET", "/cards", None).await;
    let titles: Vec<String> = cards
        .as_array()
        .unwrap()
        .iter()
        .map(|c| s(&c["title"]))
        .collect();
    assert_eq!(
        titles,
        [
            "Make the project Shed",
            "Add a schedule to House",
            "Add an event trigger to House"
        ]
    );
    for c in cards.as_array().unwrap() {
        let path = format!("/cards/{}", s(&c["id"]));
        let c = w
            .ana
            .ok("POST", &path, Some(json!({"approve": true})))
            .await;
        assert_eq!(c["state"], "approved", "{c}");
    }
    let v = run
        .ok("ether_project_read", json!({"project": "acme/shed"}))
        .await;
    assert_eq!(v["name"], "Shed");
    // An agent reads them; it cannot change them.
    let list = |n: &str| json!({"name": n});
    let v = w
        .agent_run
        .ok("ether_tool_call", list("ether_schedule_list"))
        .await;
    assert_eq!(v[0]["name"], "Weekly");
    let v = w
        .agent_run
        .ok("ether_tool_call", list("ether_trigger_list"))
        .await;
    let del = json!({"project": "House", "id": v[0]["id"]});
    let call = json!({"name": "ether_trigger_delete", "input": del});
    w.agent_run.unknown("ether_tool_call", call.clone()).await;
    run.ok("ether_tool_call", call).await;
    let id = s(&w.ana.ok("GET", "/cards", None).await[0]["id"]);
    let yes = Some(json!({"approve": true}));
    w.ana.ok("POST", &format!("/cards/{id}"), yes).await;
    let v = w
        .agent_run
        .ok("ether_tool_call", list("ether_trigger_list"))
        .await;
    assert_eq!(v, json!([]));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_quick_chat_proposes_and_the_person_acts() {
    let mut w = world("tools-11").await;
    let own = w.ana_space.clone();
    let chat = w.thread(&w.ana_id, &own, None, "Why does it leak?").await;
    let quick = json!({
        "quick": true,
        "context": "House · Work board",
        "expires": w.core.now() + 60_000
    });
    let sp = &w.core.spaces;
    sp.patch::<Thread>(&own, &chat.thread, quick).await.unwrap();
    // It reads, and writes nothing by itself.
    chat.ok("ether_project_list", json!({})).await;
    for tool in [
        "ether_work_create",
        "ether_handover",
        "ether_project_archive",
    ] {
        chat.unknown(
            tool,
            json!({"project": "House", "title": "x", "brief": "x"}),
        )
        .await;
    }
    let act = |n: u32| {
        json!({"label": format!("Fix {n}"), "tool": "ether_handover",
            "input": {"project": "House", "brief": format!("Fix it {n}")}})
    };
    let four = json!({"actions": [act(1), act(2), act(3), act(4)]});
    let why = chat.refused("ether_action_propose", four).await;
    assert_eq!(why, "propose one to 3 actions");
    let bad = json!({"actions": [{"label": "x", "tool": "ether_schedule_create", "input": {}}]});
    chat.refused("ether_action_propose", bad).await;
    chat.ok("ether_action_propose", json!({"actions": [act(1), act(2)]}))
        .await;
    chat.ok("ether_action_propose", json!({"actions": [act(2), act(3)]}))
        .await;
    let path = format!("/cards?thread={}", chat.thread);
    let cards = w.ana.ok("GET", &path, None).await;
    let labels: Vec<String> = cards
        .as_array()
        .unwrap()
        .iter()
        .map(|c| s(&c["label"]))
        .collect();
    assert_eq!(labels, ["Fix 2", "Fix 3"]);
    // A button does not wait for anybody, and nothing ran.
    assert_eq!(w.ana.ok("GET", "/cards", None).await, json!([]));
    let n = w.threads().await.len();
    let first = format!("/cards/{}", s(&cards[0]["id"]));
    let c = w
        .ana
        .ok("POST", &first, Some(json!({"approve": true})))
        .await;
    assert_eq!(c["state"], "approved", "{c}");
    assert_eq!(w.threads().await.len(), n + 1);

    // More than 500 messages: the handover must include the newest one.
    let commands = (0..501)
        .map(|n| {
            ether_data::model::put_cmd(&Message {
                id: format!("handover-message-{n:04}"),
                thread: chat.thread.clone(),
                author: AuthorKind::Person,
                author_id: w.ana_id.clone(),
                author_name: "Ana".into(),
                body: if n == 500 {
                    "newest handover finding".into()
                } else {
                    format!("Earlier finding {n}")
                },
                from: None,
                client_id: None,
                created: w.core.now() + n + 1,
                tools: Vec::new(),
            })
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

    // The box: the chat itself is the text, and it needs the click too.
    let path = format!("/quick/{}/handover", chat.thread);
    let to = Some(json!({"project": w.house}));
    let c = w.ana.ok("POST", &path, to.clone()).await;
    assert_eq!(c["title"], "Start a thread with Rook in House");
    let text = s(&c["lines"][2]["text"]);
    assert!(text.contains("**Ana:** Why does it leak?"), "{text}");
    assert!(text.contains("newest handover finding"), "{text}");
    assert_eq!(w.ana.ok("POST", &path, to.clone()).await["id"], c["id"]);
    assert_eq!(w.threads().await.len(), n + 1);
    let (st, _) = w.ben.send("POST", &path, to).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let yes = Some(json!({"approve": true}));
    let c = w
        .ana
        .ok("POST", &format!("/cards/{}", s(&c["id"])), yes)
        .await;
    assert_eq!(c["state"], "approved");
    assert_eq!(w.threads().await.len(), n + 2);
    let made = s(&c["link"]).rsplit('/').next().unwrap().to_string();
    let thread = w
        .core
        .spaces
        .get::<Thread>(&w.team, &made)
        .await
        .unwrap()
        .unwrap();
    assert!(thread.from_chat, "quick-chat handovers carry the same mark");
    let links = w
        .core
        .spaces
        .every::<ChatLink>(&own, Some(&chat.thread))
        .await
        .unwrap();
    assert_eq!(links.len(), 2);
    assert!(links.iter().any(|link| link.id == made));
}

/// People comment on a work item too, and only those who read the project.
#[tokio::test(flavor = "multi_thread")]
async fn people_comment_on_a_work_item() {
    let mut w = world("tools-12").await;
    let house = w.item(&w.house, "A task").await;
    let garden = w.item(&w.garden, "A task").await;
    let path = format!("/work/{}/comments", s(&house["id"]));
    let c = w
        .ben
        .ok("POST", &path, Some(json!({"body": "I do it"})))
        .await;
    assert_eq!(c["author_name"], "Ben");
    let (st, _) = w.ben.send("POST", &path, Some(json!({"body": " "}))).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let all = w.ana.ok("GET", &path, None).await;
    assert_eq!(all.as_array().unwrap().len(), 1);
    let path = format!("/work/{}/comments", s(&garden["id"]));
    for (m, b) in [("GET", None), ("POST", Some(json!({"body": "x"})))] {
        let (st, _) = w.ben.send(m, &path, b).await;
        assert_eq!(st, StatusCode::FORBIDDEN);
    }
}

/// What the files say goes to the run as it is, and the log has it. The same
/// save again asks the files again: they know the versions.
#[tokio::test]
async fn a_saved_file_is_a_line_of_the_log() {
    let w = world("tools-files").await;
    let run = w.agent_run.clone();
    let file = json!({"path": "roof.txt", "data": "b25l"});
    let v = run.ok("ether_file_save", file.clone()).await;
    assert_eq!(
        (&v["result"], &v["text"]),
        (&json!("ok"), &json!("Saved roof.txt"))
    );
    assert!(s(&v["link"]).contains(&run.thread), "{v}");
    assert_eq!(run.ok("ether_file_save", file.clone()).await, v);
    let why = run
        .refused("ether_file_save", json!({"path": "roof.txt"}))
        .await;
    assert_eq!(why, "the file did not come with the call");
    w.files.stop();
    let (st, why) = run.send("ether_file_save", file).await;
    assert_eq!(
        (st, why.as_str()),
        (StatusCode::SERVICE_UNAVAILABLE, "the store is away")
    );
    let results: Vec<_> = w.calls(&run).await.iter().map(|c| c.result).collect();
    use ToolResult::{Error, Ok, Refused};
    assert_eq!(results, [Ok, Ok, Refused, Error]);
}
