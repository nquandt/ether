//! The Inbox: each person sees what is for them, and an answer does what it
//! says one time.

use axum::http::StatusCode;
use ether_data::effects::{OpenPr, open_pr};
use ether_data::model::{Cmd, DEFAULT_SPACE as TEAM, Query};
use ether_data::types::*;
use serde_json::{Value, json};

use crate::world::*;

fn item(id: &str, kind: &str, more: Value) -> InboxItem {
    let mut v = json!({"id": id, "space": TEAM, "kind": kind, "project": null,
        "thread": null, "run": null, "person": null, "title": "Stopped", "body": "",
        "options": ["Retry"], "answer": null, "resolved": null, "snoozed_until": null,
        "created": 1});
    let more = more.as_object().unwrap().clone();
    v.as_object_mut().unwrap().extend(more);
    serde_json::from_value(v).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn retry_starts_only_the_newest_run_that_failed() {
    let mut w = world("threads-retry").await;
    let p = w.project("App", &[]).await;
    let (path, view) = w.thread(Some(&p), "Triage the issue").await;
    let (thread, run) = (s(&view["thread"]["id"]), s(&view["run"]["id"]));
    let sp = w.core.spaces.clone();
    for id in ["ib_a", "ib_b"] {
        let of = json!({"project": p, "thread": thread, "run": run});
        sp.put(TEAM, &item(id, "failed", of)).await.unwrap();
    }
    let (a, b) = (
        format!("/s/{TEAM}/inbox/ib_a"),
        format!("/s/{TEAM}/inbox/ib_b"),
    );
    let retry = Some(json!({"answer": "Retry"}));

    // The run waits for a node: it did not fail.
    let (st, v) = w.ana.send("POST", &a, retry.clone()).await;
    assert!(st.is_client_error(), "{st}: {v}");
    let inbox = w.ana.ok("GET", "/inbox", None).await;
    let open = |i: &&Value| i["resolved"].is_null();
    let open = inbox.as_array().unwrap().iter().filter(open).count();
    assert_eq!(open, 2, "the item stays open");

    let failed = json!({"state": "failed"});
    sp.patch::<Run>(TEAM, &run, failed.clone()).await.unwrap();
    let done = w.ana.ok("POST", &a, retry.clone()).await;
    assert_eq!(done["answer"], "Retry");
    let view = w.ana.ok("GET", &path, None).await;
    assert_eq!(view["run"]["state"], "queued", "{view}");

    // The same item again changes nothing, also when the run failed again.
    sp.patch::<Run>(TEAM, &run, failed).await.unwrap();
    let again = w.ana.ok("POST", &a, retry.clone()).await;
    assert_eq!(again["resolved"], done["resolved"]);
    let view = w.ana.ok("GET", &path, None).await;
    assert_eq!(view["run"]["state"], "failed", "{view}");

    // The thread has a newer run: the old one does not start.
    let newer = json!({"run": "rn_newer"});
    sp.patch::<Thread>(TEAM, &thread, newer).await.unwrap();
    let (st, v) = w.ana.send("POST", &b, retry).await;
    assert!(st.is_client_error(), "{st}: {v}");
}

#[tokio::test]
async fn an_item_is_only_for_its_person_and_its_project() {
    let mut w = world("threads-inbox").await;
    let p = w.project("Billing", &[]).await;
    let sp = w.core.spaces.clone();
    for i in [
        item("ib_all", "problem", json!({})),
        item("ib_ben", "problem", json!({"person": w.ben_id})),
        item("ib_ana", "problem", json!({"person": w.ana_id})),
        item("ib_bil", "problem", json!({ "project": p })),
    ] {
        sp.put(TEAM, &i).await.unwrap();
    }
    let mut his = ids(&w.ben.ok("GET", "/inbox", None).await);
    his.sort();
    assert_eq!(his, ["ib_all", "ib_ben"]);
    let yes = json!({"answer": "Fine"});
    for (id, want) in [
        ("ib_ana", StatusCode::NOT_FOUND),
        ("ib_bil", StatusCode::FORBIDDEN),
    ] {
        let at = format!("/s/{TEAM}/inbox/{id}");
        gets(&mut w.ben, want, "POST", &at, yes.clone()).await;
        let i = sp.get::<InboxItem>(TEAM, id).await.unwrap().unwrap();
        assert_eq!((i.answer, i.resolved), (None, None), "{id}");
    }
    let at = format!("/s/{}/inbox/ib_any", w.ana_space);
    gets(&mut w.ben, StatusCode::FORBIDDEN, "POST", &at, yes.clone()).await;

    // Later: it stays open. An archived project takes no answer.
    let at = format!("/s/{TEAM}/inbox/ib_bil");
    let later = json!({"snooze_until": 9_000});
    let v = w.ana.ok("POST", &at, Some(later)).await;
    assert_eq!(
        (&v["snoozed_until"], &v["resolved"]),
        (&json!(9_000), &Value::Null)
    );
    w.archive(&p).await;
    gets(&mut w.ana, StatusCode::CONFLICT, "POST", &at, yes).await;
}

/// Ether could not open a PR: "Retry" makes it due again, and the outbox hears
/// it at once.
#[tokio::test]
async fn a_retry_of_an_effect_makes_it_due_again() {
    let mut w = world("threads-effect").await;
    let pr = OpenPr {
        host: GitHost::Github,
        acts_as: ActsAs::Owner {
            person: w.ana_id.clone(),
        },
        repo: "acme/app".into(),
        branch: "ether/one".into(),
        base: "main".into(),
        title: "A change".into(),
        body: String::new(),
        run: "run-one".into(),
        thread: "th-one".into(),
        worker: "Assistant".into(),
        project: None,
        agent: None,
        person: None,
        team: None,
        work_item: None,
        source: None,
    };
    let e = open_pr(&pr, TEAM, 1);
    let key = e.key.clone();
    let sp = w.core.spaces.clone();
    let failed = Cmd::OutboxFailed {
        key: key.clone(),
        error: "no".into(),
        now: 2,
        next_try: None,
    };
    let cmds = Cmd::Batch {
        cmds: vec![],
        effects: vec![e],
    };
    sp.write(TEAM, cmds).await.unwrap();
    sp.write(TEAM, failed).await.unwrap();
    let state = async || {
        let all = Query::Outbox {
            state: None,
            key: None,
            due: None,
            limit: None,
        };
        s(&sp.query(TEAM, all).await.unwrap()[0]["state"])
    };
    assert_eq!(state().await, "failed");
    let i = item(
        "ib_pr",
        "problem",
        json!({"effect": key, "thread": "th-one"}),
    );
    sp.put(TEAM, &i).await.unwrap();

    let at = format!("/s/{TEAM}/inbox/ib_pr");
    let retry = json!({"answer": "Retry"});
    w.ana.ok("POST", &at, Some(retry)).await;
    assert_eq!(state().await, "to_do");
    let heard = tokio::time::timeout(ether_testkit::GUARD, w.wake_outbox.notified());
    heard.await.expect("the outbox looks at once");
}
