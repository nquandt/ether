//! The Ether tools of a run with the rest of the node: what a run token can
//! reach, a member that a project loses in the middle of a run, and the end of
//! a quick chat. Who may call what, the cards, the writes that come again and
//! the log are in the tests of `ether-tools`.

use ether::tools::Computers;
use ether_data::tool_types::{CardState, ToolCall, ToolCard, ToolResult};
use ether_data::types::{Run, Thread};
use ether_tools::testing::computers_contract;
use reqwest::StatusCode;
use serde_json::{Value, json};
use tempfile::TempDir;

use crate::files::Call;
use crate::import::{World, s, world};

impl Call {
    async fn told(&self, tool: &str, input: Value) -> Value {
        let (st, t) = self.send(tool, input).await;
        assert_eq!(st, StatusCode::OK, "{tool}: {t}");
        serde_json::from_str(&t).unwrap()
    }
}

async fn threads(w: &World) -> usize {
    let all = w.node.app().spaces.first::<Thread>("default", None).await;
    all.unwrap().len()
}

/// The run asks for a write that needs a card, then tries all that its token
/// opens to approve it.
#[tokio::test(flavor = "multi_thread")]
async fn a_run_token_approves_no_card() {
    let tmp = TempDir::new().unwrap();
    let mut w = world(&tmp).await;
    let run = Call::new(&mut w, json!({"text": "A card, please"})).await;
    let hand = json!({"project": "House", "brief": "Fix the gutter"});
    let v = run.told("ether_handover", hand).await;
    assert_eq!(v["result"], "waiting", "{v}");
    let before = threads(&w).await;
    let card = w.ana.ok("GET", "/cards", None).await[0].clone();
    let id = s(&card["id"]);

    // Not through the listener that the sandbox reaches, and not with the run
    // token on the API.
    let yes = json!({"id": id, "approve": true});
    let http = reqwest::Client::new();
    let gw = format!("http://{}", w.node.gateway());
    let token = run.url.rsplit('/').next().unwrap();
    for url in [
        format!("{gw}/api/v1/cards/{id}"),
        format!("{gw}/cards/{id}"),
        format!("{}/cards/{id}", run.url),
        format!("{}/api/v1/cards/{id}", run.url),
        format!("{}/ether/../../../api/v1/cards/{id}", run.url),
        format!("http://{}/api/v1/cards/{id}", w.node.http()),
    ] {
        let req = http.post(&url).bearer_auth(token).json(&yes);
        let st = req.send().await.unwrap().status();
        assert!(st.is_client_error(), "{url}: {st}");
    }
    assert_eq!(w.ana.ok("GET", "/cards", None).await, json!([card]));
    assert_eq!(threads(&w).await, before);

    // The person approves it with their session: the run hears it.
    let yes = Some(json!({"approve": true}));
    let c = w.ana.ok("POST", &format!("/cards/{id}"), yes).await;
    assert_eq!(c["state"], "approved", "{c}");
    assert_eq!(threads(&w).await, before + 1);

    // The older recall routes are not for an agent.
    let task = json!({"text": "Fix the roof", "project": w.house});
    let agent = Call::new(&mut w, task).await;
    let (st, _) = agent.send("recall", json!({"q": "savings"})).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    w.node.stop().await;
}

/// The person leaves the project over the API: the next call of the run and
/// the card from before know it.
#[tokio::test(flavor = "multi_thread")]
async fn a_member_who_leaves_a_project_loses_it_in_the_middle_of_a_run() {
    let tmp = TempDir::new().unwrap();
    let mut w = world(&tmp).await;
    let ben_id = s(&w.ben.ok("GET", "/me", None).await["person"]["id"]);
    // Ben lets this node hold his own space.
    let here = w.node.app().node_id.clone();
    let path = format!("/me/space-nodes/{here}");
    w.ben.ok("PUT", &path, None).await;
    w.node.sync_people().await.unwrap();
    let run = Call::of_ben(&mut w, json!({"text": "Ben asks"})).await;
    let hand = json!({"project": "House", "brief": "Fix the gutter"});
    let v = run.told("ether_handover", hand).await;
    assert_eq!(v["result"], "waiting");
    let card = s(&w.ben.ok("GET", "/cards", None).await[0]["id"]);
    let v = run.told("ether_project_list", json!({})).await;
    assert_eq!(v["projects"][0]["name"], "House");

    let path = format!("/projects/{}", w.house);
    let leave = json!({"remove_member": ben_id});
    w.ana.ok("PATCH", &path, Some(leave)).await;
    let v = run.told("ether_project_list", json!({})).await;
    assert_eq!(v["projects"], json!([]));
    let before = threads(&w).await;
    let yes = Some(json!({"approve": true}));
    let card = format!("/cards/{card}");
    let c = w.ben.ok("POST", &card, yes.clone()).await;
    assert_eq!(c["state"], "failed", "{c}");
    assert_eq!(c["result"], "you are not a member of this project");
    assert_eq!(threads(&w).await, before);

    let back = json!({"add_member": ben_id});
    w.ana.ok("PATCH", &path, Some(back)).await;
    let c = w.ben.ok("POST", &card, yes).await;
    assert_eq!(c["state"], "approved", "{c}");
    assert_eq!(threads(&w).await, before + 1);
    w.node.stop().await;
}

/// A quick chat of the API reads and proposes; it closes with its cards and its
/// log.
#[tokio::test(flavor = "multi_thread")]
async fn a_quick_chat_closes_with_its_cards_and_its_log() {
    let tmp = TempDir::new().unwrap();
    let mut w = world(&tmp).await;
    let ask = json!({"text": "Why does it leak?", "context": "House · Work board"});
    let v = w.ana.ok("POST", "/quick", Some(ask)).await;
    let chat = Call::open(&w, &v);
    let (st, _) = chat
        .send(
            "ether_work_create",
            json!({"project": "House", "title": "x"}),
        )
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND, "it writes nothing by itself");
    let fix = json!({"label": "Fix it", "tool": "ether_handover",
        "input": {"project": "House", "brief": "Fix it"}});
    let v = chat
        .told("ether_action_propose", json!({"actions": [fix]}))
        .await;
    assert_eq!(v["result"], json!(ToolResult::Ok));
    let app = w.node.app();
    let sp = &app.spaces;
    let cards = async || sp.first::<ToolCard>(&chat.space, None).await.unwrap();
    let calls = async || {
        let all = sp.first::<ToolCall>(&chat.space, Some(&chat.run)).await;
        all.unwrap()
    };
    assert_eq!(cards().await[0].state, CardState::Proposed);
    assert_eq!(calls().await.len(), 2);

    let done = json!({"state": "done"});
    sp.patch::<Run>(&chat.space, &chat.run, done).await.unwrap();
    let late = app.now() + 48 * 3600 * 1000;
    let closed = ether_threads::quick::sweep(app, late).await.unwrap();
    assert_eq!(closed, std::slice::from_ref(&chat.thread));
    assert!(cards().await.is_empty());
    assert!(calls().await.is_empty());
    w.node.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_computers_of_a_node_keep_their_promises() {
    let tmp = TempDir::new().unwrap();
    let w = world(&tmp).await;
    let computers = Computers(w.node.app().operations.clone());
    computers_contract(&computers, Some("node-1")).await;
    w.node.stop().await;
}
