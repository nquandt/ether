//! What an owner sees and does, and what a member may not.

use std::time::Duration;

use axum::http::StatusCode;
use ether_data::model::DEPLOYMENT;
use ether_lease::{Cond, ObjectStore};
use ether_operations::certs;
use ether_operations::reach::answer;
use ether_operations::testing::{FakeSandboxes, SandboxesWorld, sandboxes_contract};
use ether_operations::updates::{NodeUpdate, UpdateSettings};
use ether_testkit::Client;
use ether_trust::{Cert, DAY, Membership, OwnerKey};
use serde_json::{Value, json};

use crate::{World, api};

/// What the owner signed for this node.
fn membership(w: &World) -> Membership {
    let raw = std::fs::read(w.core.data_dir.join("member.json")).unwrap();
    serde_json::from_slice(&raw).unwrap()
}

#[test]
fn the_fake_sandboxes_keep_the_promises() {
    sandboxes_contract(&FakeSandboxes::default());
}

#[tokio::test]
async fn only_an_owner_uses_the_operations() {
    let w = World::new("ops-owner-only").await;
    let to = json!({"location": w.core.data_dir.join("new-store")});
    let cert = json!({"cert": membership(&w).cert});
    let mut stranger = Client::direct(w.router.clone());
    let mut ben = w.client(&w.ben);
    for (method, path, body) in [
        ("GET", "/deployment/storage", None),
        ("POST", "/deployment/storage/test", Some(to.clone())),
        ("POST", "/deployment/storage/move", Some(to)),
        (
            "POST",
            "/deployment/storage/issuer-keys",
            Some(json!({"key": "x"})),
        ),
        ("GET", "/certificates", None),
        ("POST", "/certificates", Some(cert)),
        (
            "PATCH",
            "/deployment/updates",
            Some(json!({"policy": {"kind": "notify"}})),
        ),
        ("POST", "/updates/apply", Some(json!({"version": "9.0.0"}))),
    ] {
        let (s, _) = stranger.send(method, &api(path), body.clone()).await;
        assert_eq!(s, StatusCode::UNAUTHORIZED, "{method} {path}");
        let (s, v) = ben.send(method, &api(path), body).await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{method} {path}: {v}");
    }
    assert_eq!(w.ops.storage.state().state, "idle");
    assert!(!w.core.data_dir.join("new-store").exists());
}

#[tokio::test]
async fn the_storage_is_tested_before_it_is_used() {
    let w = World::new("ops-storage").await;
    let mut ana = w.client(&w.ana);
    let v = ana.ok("GET", &api("/deployment/storage"), None).await;
    assert_eq!(
        (&v["kind"], &v["only_here"]),
        (&json!("folder"), &json!(true))
    );
    assert_eq!(v["move"]["state"], "idle");

    let new = w.core.data_dir.join("ops-new-store");
    let to = json!({ "location": new });
    let test = api("/deployment/storage/test");
    let v = ana.ok("POST", &test, Some(to.clone())).await;
    assert_eq!(v["ok"], true, "{v}");
    let bad = json!({"location": "s3+https://x.example.com/b"});
    let (s, _) = ana.send("POST", &test, Some(bad)).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);

    // The node takes the job of a move. This one takes none.
    let go = api("/deployment/storage/move");
    let (s, _) = ana.send("POST", &go, Some(to.clone())).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (tx, mut jobs) = tokio::sync::mpsc::unbounded_channel();
    w.ops.storage.on_job(tx);
    let v = ana.ok("POST", &go, Some(to.clone())).await;
    assert_eq!(v["state"], "running");
    assert_eq!(
        jobs.recv().await.unwrap().to.public(),
        new.display().to_string()
    );
    let (s, v) = ana.send("POST", &go, Some(to)).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "one at a time: {v}");
}

#[tokio::test]
async fn the_certificates_are_the_newest_that_the_owner_signed() {
    let w = World::new("ops-certs").await;
    let mut ana = w.client(&w.ana);
    let mesh = w.core.spaces.mesh();
    let own = mesh.cert();
    let id = &w.core.node_id;
    let member = membership(&w);
    let put = async |key: String, cert: &Cert| {
        let raw = serde_json::to_vec(&json!({ "cert": cert })).unwrap();
        w.referee.put(&key, &raw, Cond::IfAbsent).await.unwrap();
    };
    put(format!("nodes/{id}.json"), &member.cert).await;
    // Nobody can put in one of another key, also not one that lasts longer.
    let mut longer = (*own).clone();
    longer.expires += 100 * DAY;
    let forged = OwnerKey::generate().certify(&longer);
    put(format!("certs/{id}.json"), &forged).await;
    let v = ana.ok("GET", &api("/certificates"), None).await;
    let nodes = v["nodes"].as_array().unwrap();
    assert_eq!(nodes.len(), 1);
    assert_eq!(nodes[0]["node"], *id);
    assert_eq!(nodes[0]["expires"], own.expires * 1000);
    let (s, v) = ana
        .send(
            "POST",
            &api("/certificates"),
            Some(json!({ "cert": forged })),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");

    // The Inbox hears of it from 30 days before the end to 30 days after it.
    let left = own.expires - crate::T0;
    let mut now = 0;
    for (at, want) in [
        (0, 0),
        (left - 31 * DAY, 0),
        (left - 29 * DAY, 1),
        (left + 29 * DAY, 1),
        (left + 31 * DAY, 0),
    ] {
        w.wall.advance(at - now);
        now = at;
        let ending = certs::ending(&w.ops).await.unwrap();
        assert_eq!(ending.len(), want, "after {} days", at / DAY);
    }
}

#[tokio::test]
async fn a_change_of_the_updates_wakes_the_updater() {
    let w = World::new("ops-updates").await;
    let (mut ana, mut ben) = (w.client(&w.ana), w.client(&w.ben));
    let settings = api("/deployment/updates");
    let v = ben.ok("GET", &settings, None).await;
    assert_eq!(v["policy"]["kind"], "notify", "the default");
    let woken = async || {
        let now = tokio::time::timeout(Duration::ZERO, w.woken.notified());
        now.await.is_ok()
    };

    let auto = json!({"policy": {"kind": "auto", "window": {"start": "02:00", "end": "04:00"}},
        "source": {"kind": "mirror", "url": " https://m.example.com/ether "}, "version": 0});
    let v = ana.ok("PATCH", &settings, Some(auto.clone())).await;
    assert_eq!(v["source"]["url"], "https://m.example.com/ether");
    assert!(woken().await);
    // The form is old now.
    let (s, v) = ana.send("PATCH", &settings, Some(auto)).await;
    assert_eq!((s, &v["code"]), (StatusCode::CONFLICT, &json!("changed")));
    let bad = json!({"policy": {"kind": "pinned", "version": "new"}});
    let (s, _) = ana.send("PATCH", &settings, Some(bad)).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert!(!woken().await, "nothing changed");

    ben.ok("POST", &api("/updates/check"), None).await;
    assert_eq!(w.checks.lock().unwrap().len(), 1);
    // No node shows a version, then two do.
    let apply = api("/updates/apply");
    let (s, _) = ana.send("POST", &apply, Some(json!({}))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    for (id, available) in [("ops-n1", "0.9.0"), ("ops-n2", "0.10.0")] {
        let r = NodeUpdate {
            id: id.into(),
            available: Some(available.into()),
            ..Default::default()
        };
        w.core.spaces.put(DEPLOYMENT, &r).await.unwrap();
    }
    let v = ana.ok("POST", &apply, Some(json!({}))).await;
    assert_eq!(v["apply"]["version"], "0.10.0", "the newest");
    assert!(v["check"].as_u64().unwrap() > 0, "the ask to check stays");
    assert!(woken().await);
}

/// What an older version stored: the settings of the updates and the record of a
/// node, with each field and with the fields that came later left out.
#[test]
fn the_stored_settings_and_records_are_read_as_before() {
    let raw = json!({"id": "updates", "source": {"kind": "mirror", "url": "/srv/ether"},
        "policy": {"kind": "auto", "window": {"start": "22:00", "end": "02:00"}},
        "channel": "preview", "keys": [], "updated": 5, "version": 3});
    let s: UpdateSettings = serde_json::from_value(raw.clone()).unwrap();
    assert_eq!(serde_json::to_value(&s).unwrap(), raw);
    let old = json!({"source": {"kind": "upstream"}, "policy": {"kind": "notify"},
        "channel": "stable"});
    let s: UpdateSettings = serde_json::from_value(old).unwrap();
    assert_eq!(s, UpdateSettings::default());
    let raw = json!({"id": "n1", "name": "web", "version": "0.1.0", "target": null,
        "available": "0.2.0", "notes_url": null, "state": "staged", "detail": null, "error": null,
        "failed_version": null, "supervised": true, "image": false, "checked": 7,
        "restart_settings": null, "service": "web_and_gateway", "cert_expires": 9});
    let r: NodeUpdate = serde_json::from_value(raw.clone()).unwrap();
    assert_eq!(serde_json::to_value(&r).unwrap(), raw);
}

#[tokio::test]
async fn the_nodes_say_their_slots_and_a_company_has_the_system_view() {
    let w = World::new("ops-nodes").await;
    w.sandboxes.run(1);
    let v = w.client(&w.ben).ok("GET", &api("/nodes"), None).await;
    let one = &v["nodes"][0];
    assert_eq!(one["name"], "ops-nodes");
    assert_eq!((&one["slots"], &one["running"]), (&json!(2), &json!(1)));
    assert!(v["ticket"].is_string());
    let (s, _) = w.client(&w.ana).send("GET", &api("/system"), None).await;
    assert_eq!(s, StatusCode::NOT_FOUND);

    let w = World::at("ops-company", "https://ether.example.com", true).await;
    let (mut ana, mut ben) = (w.client(&w.ana), w.client(&w.ben));
    let (s, _) = ana.send("GET", &api("/nodes"), None).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    for (method, path) in [
        ("GET", "/system"),
        ("GET", "/updates"),
        ("POST", "/updates/check"),
    ] {
        let (s, _) = ben.send(method, &api(path), None).await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{method} {path}");
    }
    assert!(w.checks.lock().unwrap().is_empty());
    let v = ana.ok("GET", &api("/system"), None).await;
    assert_eq!(v["sandboxes"], Value::Null);
    let no = "No gateway offers sandboxes now, so agents cannot work.";
    assert!(
        v["problems"].as_array().unwrap().contains(&json!(no)),
        "{v}"
    );
    // This node has two sandboxes, and another one says four.
    w.sandboxes.offer(2, false);
    w.sandboxes.run(1);
    w.sandboxes.hear("ops-other", 4, 0);
    let v = ana.ok("GET", &api("/system"), None).await;
    // The fake of the other node says no free slot.
    assert_eq!(
        v["sandboxes"],
        json!({"running": 5, "suspended": 0, "limit": 6})
    );
    let me = &v["services"][0];
    assert_eq!(
        (&me["kind"], &me["online"]),
        (&json!("web_and_gateway"), &json!(true))
    );
    assert_eq!(v["store"]["kind"], "folder");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_public_address_answers_with_no_session() {
    let w = World::new("ops-reach").await;
    let base = ether_testkit::serve(w.router.clone()).await;
    let url = |n: &str| format!("{base}/api/v1/reach?nonce={n}");
    for no in ["short", &"a".repeat(65), "0123456789abcde%0A"] {
        let r = reqwest::get(url(no)).await.unwrap();
        assert_eq!(r.status(), 400, "{no}");
    }
    let mut r = reqwest::get(url("0123456789abcdef")).await.unwrap();
    let first = r.chunk().await.unwrap().unwrap();
    let first = String::from_utf8(first.to_vec()).unwrap();
    let want = answer(&w.core.deployment_id, "0123456789abcdef");
    assert!(first.contains(&want), "{first}");
    assert!(!first.contains(&w.core.deployment_id), "{first}");
}
