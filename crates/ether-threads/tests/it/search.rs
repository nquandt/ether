//! The search finds what a person can read now: their own space and the
//! projects that they are a member of, and nothing else.

use axum::http::StatusCode;
use ether_testkit::Client;
use serde_json::json;

use crate::world::{s, world};

/// The hits of a search, as (kind, thread title) pairs, sorted.
async fn search(who: &mut Client, query: &str) -> Vec<(String, String)> {
    let v = who.ok("GET", &format!("/search?{query}"), None).await;
    assert_eq!(v["missing"], json!([]), "{v}");
    let hits = v["hits"].as_array().unwrap().iter();
    let title = |v: &serde_json::Value| v.as_str().unwrap_or("").to_string();
    let mut out: Vec<_> = hits
        .map(|h| (s(&h["kind"]), title(&h["thread_title"])))
        .collect();
    out.sort();
    out
}

fn pairs(v: &[(&str, &str)]) -> Vec<(String, String)> {
    v.iter()
        .map(|(a, b)| (a.to_string(), b.to_string()))
        .collect()
}

#[tokio::test]
async fn search_finds_notes_links_and_tags_and_tag_only_is_newest_first() {
    let mut w = world("threads-search-details").await;
    let (old_path, old) = w.thread(None, "Old details record").await;
    let (new_path, new) = w.thread(None, "New details record").await;
    let old_id = s(&old["thread"]["id"]);
    let new_id = s(&new["thread"]["id"]);
    w.core
        .spaces
        .patch::<ether_data::types::Thread>(&w.ana_space, &old_id, json!({"updated": 10}))
        .await
        .unwrap();
    w.ana
        .ok(
            "PATCH",
            &old_path,
            Some(json!({"note": "blueprint cipher", "tags": ["Budget"]})),
        )
        .await;
    w.ana
        .ok(
            "PATCH",
            &new_path,
            Some(json!({
                "note": "invoice memo",
                "tags": ["Budget", "Private"],
                "links": [{"url": "https://example.com/launch", "text": "Launch ticket"}]
            })),
        )
        .await;

    assert_eq!(
        search(&mut w.ana, "q=cipher").await,
        pairs(&[("thread", "Old details record")])
    );
    assert_eq!(
        search(&mut w.ana, "q=launch").await,
        pairs(&[("thread", "New details record")])
    );
    assert_eq!(
        search(&mut w.ana, "q=ticket").await,
        pairs(&[("thread", "New details record")])
    );
    let hits = w.ana.ok("GET", "/search?tag=budget", None).await;
    let ids: Vec<_> = hits["hits"]
        .as_array()
        .unwrap()
        .iter()
        .map(|hit| s(&hit["thread"]))
        .collect();
    assert_eq!(ids, [new_id, old_id]);
    let all = w
        .ana
        .ok("GET", "/search?tag=budget&tag=private", None)
        .await;
    assert_eq!(all["hits"].as_array().unwrap().len(), 1);
    assert_eq!(all["hits"][0]["thread"], new["thread"]["id"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn search_finds_only_what_a_person_reads_now() {
    let mut w = world("threads-search").await;
    let house = w.project("House", &[&w.ben_id]).await;
    let house_title = "The roofer quoted 12400 for slate tiles";
    let own_title = "Private roofer savings plan";
    let (_, t) = w.thread(Some(&house), house_title).await;
    let house_thread = s(&t["thread"]["id"]);
    w.thread(None, own_title).await;
    let own = w.ana_space.clone();

    // The owner: her own space and her project.
    assert_eq!(
        search(&mut w.ana, "q=roofer").await,
        pairs(&[
            ("message", own_title),
            ("message", house_title),
            ("thread", own_title),
            ("thread", house_title),
        ])
    );
    // A member: the project only, not Ana's own space.
    assert_eq!(
        search(&mut w.ben, "q=roofer").await,
        pairs(&[("message", house_title), ("thread", house_title)])
    );
    // Not a member: nothing.
    assert!(search(&mut w.cy, "q=roofer").await.is_empty());
    let q = format!("/search?q=roofer&space={house}");
    let (st, v) = w.cy.send("GET", &q, None).await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{v}");
    let q = format!("/search?q=roofer&space={own}");
    let (st, _) = w.ben.send("GET", &q, None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // Filters: one space, one kind, a date range.
    assert_eq!(
        search(&mut w.ana, &format!("q=roofer&space={own}")).await,
        pairs(&[("message", own_title), ("thread", own_title)])
    );
    assert_eq!(
        search(&mut w.ana, &format!("q=roofer&space={house}&kind=thread")).await,
        pairs(&[("thread", house_title)])
    );
    let late = search(&mut w.ana, "q=roofer&from=2999-01-01").await;
    assert!(late.is_empty());
    assert_eq!(search(&mut w.ana, "q=roofer&to=2999-01-01").await.len(), 4);
    let (st, v) = w.ana.send("GET", "/search?q=roofer&kind=cost", None).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{v}");
    let (st, _) = w.ana.send("GET", "/search?q=%20", None).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // A hit carries its place and a link to its thread.
    let v = w.ben.ok("GET", "/search?q=12400&kind=message", None).await;
    let h = &v["hits"][0];
    assert_eq!(h["project"], house);
    assert_eq!(h["project_name"], "House");
    assert_eq!(h["archived"], false);
    assert_eq!(h["thread"], house_thread);
    let link = format!("/threads/{}/{house_thread}", s(&h["space"]));
    assert_eq!(h["link"], link);
    assert!(h["snippet"].as_str().unwrap().contains("**12400**"), "{h}");

    // A member who leaves the project finds nothing of it any more.
    w.members(&house, &[&w.ana_id]).await;
    assert!(search(&mut w.ben, "q=roofer").await.is_empty());
}
