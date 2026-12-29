//! What a run did, and the switch of its PRs.

use axum::http::StatusCode;
use ether_data::model::DEFAULT_SPACE as TEAM;
use ether_data::types::Run;
use serde_json::json;

use crate::world::*;

#[tokio::test]
async fn the_repair_of_a_pr_goes_on_and_off_for_each_repository() {
    let mut w = world("threads-auto-fix").await;
    let p = w.project("Billing", &[]).await;
    let (_, v) = w.thread(Some(&p), "Fix the totals").await;
    let run = s(&v["run"]["id"]);
    let at = format!("/s/{TEAM}/runs/{run}/auto-fix");
    let on = json!({"auto_fix": true});
    let no = StatusCode::BAD_REQUEST;
    let v = gets(&mut w.ana, no, "POST", &at, on.clone()).await;
    assert!(s(&v["message"]).contains("no PR yet"), "{v}");

    let sp = w.core.spaces.clone();
    let repo = |name: &str, n: u64| {
        json!({"host": "github", "name": format!("acme/{name}"), "folder": name,
            "base": "main", "branch": "ether/one",
            "pr": {"number": n, "url": format!("https://github.example/{n}"), "title": "A change",
                "branch": "ether/one", "state": "open", "checks": "none", "failed_checks": [],
                "review_comments": 0, "auto_fix": false}})
    };
    let two = json!({"repos": [repo("app", 1), repo("site", 2)]});
    let mut r = serde_json::to_value(sp.get::<Run>(TEAM, &run).await.unwrap().unwrap()).unwrap();
    r["repos"] = two["repos"].clone();
    let r: Run = serde_json::from_value(r).unwrap();
    sp.put(TEAM, &r).await.unwrap();
    let state = async || {
        let r = sp.get::<Run>(TEAM, &run).await.unwrap().unwrap();
        let fix = r.repos.iter().map(|r| r.pr.as_ref().unwrap().auto_fix);
        fix.collect::<Vec<_>>()
    };
    let one = json!({"auto_fix": true, "repo": "acme/site"});
    w.ana.ok("POST", &at, Some(one)).await;
    assert_eq!(state().await, [false, true]);
    w.ana.ok("POST", &at, Some(on)).await;
    assert_eq!(state().await, [true, true]);
    w.archive(&p).await;
    let off = json!({"auto_fix": false});
    gets(&mut w.ana, StatusCode::CONFLICT, "POST", &at, off).await;
    assert_eq!(state().await, [true, true]);
}
