//! What needs the person: the items of the Inbox and the cards that wait. And
//! the routes with which a device turns the notifications on and off.

use axum::http::StatusCode;
use ether_api::local::LATE_MS;
use ether_data::model::DEPLOYMENT;
use ether_data::tool_types::{CardState, ToolCard};
use ether_data::types::Session;
use ether_data::util::sha256_hex;
use ether_notifications::DELAY_MS;
use serde_json::{Value, json};

use crate::world::{World, is_on};

#[tokio::test(flavor = "multi_thread")]
async fn an_item_goes_once_to_the_people_who_see_it() {
    let mut w = World::new("notifications-item").await;
    w.on().await;
    w.item("mine", Some(&w.ana_is.id), w.now).await;
    w.item("all", None, w.now).await;
    w.item("old", None, w.now - 1).await;
    w.item("quick", None, w.now).await;

    // It waits a moment: an item that closes at once disturbs nobody.
    w.tick(DELAY_MS - 1).await;
    assert!(w.got("ana").is_empty());
    w.patch("quick", json!({"resolved": w.now + 5})).await;
    w.tick(DELAY_MS).await;
    let mut ana = w.got("ana");
    ana.sort();
    assert_eq!(ana, ["all", "mine"]);
    assert_eq!(w.got("ben"), ["all"]);
    w.tick(DELAY_MS + 1).await;
    w.tick(DELAY_MS * 2).await;
    assert_eq!((w.got("ana").len(), w.got("ben").len()), (2, 1));

    let n = w.service.got("ben")[0].clone();
    assert_eq!(n["title"], "An agent asks");
    assert_eq!(n["body"], "Question all");
    let page = format!("https://ether.example/threads/{}/t1", w.team);
    assert_eq!(n["navigate"], page);
    // "all" and "old" are open for Ben.
    assert_eq!(n["app_badge"], "2");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_snoozed_item_goes_again_and_a_late_one_never() {
    let mut w = World::new("notifications-snoozed").await;
    w.on().await;
    w.item("a", None, w.now).await;
    w.tick(DELAY_MS).await;
    assert_eq!(w.got("ben"), ["a"]);
    let back = 5 * DELAY_MS;
    w.patch("a", json!({"snoozed_until": w.now + back})).await;
    w.tick(back).await;
    assert_eq!(w.got("ben"), ["a"]);
    w.tick(back + DELAY_MS).await;
    assert_eq!(w.got("ben"), ["a", "a"]);

    w.item("late", None, w.now + 1).await;
    w.tick(LATE_MS + 1).await;
    assert_eq!(w.got("ben"), ["a", "a"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_service_that_fails_gets_it_again_and_a_dead_address_goes() {
    let mut w = World::new("notifications-fails").await;
    w.on().await;
    w.service.answers("ana", 503);
    w.service.answers("ben", 410);
    w.item("a", None, w.now).await;
    w.tick(DELAY_MS).await;
    assert!(!is_on(&mut w.ben).await);
    assert!(is_on(&mut w.ana).await);

    // Ben turns it on again: he does not get what came before.
    let b = w.service.phone("ben2");
    w.core.set_clock({
        let at = w.now + DELAY_MS;
        move || at
    });
    w.ben.ok("PUT", "/me/push", Some(b)).await;
    w.service.answers("ana", 201);
    w.tick(DELAY_MS + 1000).await;
    assert!(w.got("ana").is_empty(), "too early");
    w.tick(DELAY_MS + 60_000).await;
    assert_eq!(w.got("ana"), ["a"]);
    w.tick(DELAY_MS + 200_000).await;
    assert_eq!(w.got("ana"), ["a"]);
    assert!(w.got("ben2").is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_device_turns_it_on_tests_it_and_ends_it() {
    let mut w = World::new("notifications-device").await;
    // Only the known push services.
    let a = w.service.phone("ana");
    let (s, v) = w.ana.send("PUT", "/me/push", Some(a.clone())).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    w.notifications.allow_any_service();
    let mut wrong = a.clone();
    wrong["p256dh"] = "AAAA".into();
    let (s, _) = w.ana.send("PUT", "/me/push", Some(wrong)).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);

    let (s, _) = w.ana.send("POST", "/me/push/test", None).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    w.ana.ok("PUT", "/me/push", Some(a.clone())).await;
    w.ana.ok("POST", "/me/push/test", None).await;
    assert_eq!(w.got("ana"), ["test"]);
    // The list of the devices reads it there.
    let id = sha256_hex(w.ana_is.token());
    let sp = &w.core.spaces;
    let session = sp.get::<Session>(DEPLOYMENT, &id).await.unwrap();
    assert!(session.unwrap().push.is_some());
    w.service.answers("ana", 403);
    let (_, v) = w.ana.send("POST", "/me/push/test", None).await;
    assert!(v.to_string().contains("403"), "{v}");
    w.service.answers("ana", 201);

    // The browser is Ben's now: Ana's session gets nothing on it.
    w.ben.ok("PUT", "/me/push", Some(a.clone())).await;
    assert!(!is_on(&mut w.ana).await);
    w.ben.ok("DELETE", "/me/push", None).await;
    assert!(!is_on(&mut w.ben).await);

    // A sign-out ends it: it removes the session.
    w.ben.ok("PUT", "/me/push", Some(a)).await;
    let ben = sha256_hex(w.ben_is.token());
    let sp = &w.core.spaces;
    sp.delete::<Session>(DEPLOYMENT, &ben).await.unwrap();
    w.item("a", None, w.now).await;
    w.tick(DELAY_MS).await;
    assert_eq!(w.got("ana"), ["test"]);
}

/// An agent asks to do a step: its person gets it. A card that the person
/// made is no news for them.
#[tokio::test(flavor = "multi_thread")]
async fn a_card_that_waits_goes_to_its_person() {
    let mut w = World::new("notifications-card").await;
    w.on().await;
    let space = w.ana_is.space.clone();
    let card = |id: &str, run: Option<&str>| ToolCard {
        id: id.into(),
        space: space.clone(),
        thread: "t9".into(),
        run: run.map(String::from),
        person: w.ana_is.id.clone(),
        tool: "make_thread".into(),
        tool_version: 1,
        label: None,
        title: "Make a thread in App".into(),
        lines: vec![],
        action: Value::Null,
        state: CardState::Waiting,
        result: None,
        link: None,
        created: w.now,
        decided: None,
        version: 0,
        pushed: None,
    };
    let (asks, own) = (card("asks", Some("r1")), card("own", None));
    let sp = &w.core.spaces;
    sp.put(&space, &own).await.unwrap();
    sp.put(&space, &asks).await.unwrap();
    w.tick(DELAY_MS).await;
    w.tick(DELAY_MS * 2).await;
    assert_eq!(w.got("ana"), ["asks"]);
    assert!(w.got("ben").is_empty());
    let n = w.service.got("ana")[0].clone();
    assert_eq!(n["title"], "Needs your approval");
    assert_eq!(
        n["navigate"],
        format!("https://ether.example/threads/{space}/t9")
    );
}
