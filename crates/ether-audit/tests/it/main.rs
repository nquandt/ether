//! The audit view: who may read it, its filters, pages and files, and how
//! long the records stay. The records are put in the store as a gateway
//! writes them; no run and no node starts.

use std::sync::Arc;

use axum::Router;
use axum::http::StatusCode;
use ether_audit::{Audit, prune, routes, run};
use ether_core::Core;
use ether_data::model::DEFAULT_SPACE as TEAM;
use ether_data::types::*;
use ether_data::util::now_ms;
use ether_testkit::{Client, Someone, TestCore, core, gate, person, until};
use serde_json::{Value, json};
use tokio::sync::watch;

const AGENT: &str = "ag-audit";

/// Ana is an owner of the deployment, Ben is a member. Rook is an agent.
struct World {
    core: TestCore,
    audit: Arc<Audit>,
    router: Router,
    ana: Someone,
    ben: Someone,
}

async fn world(name: &str, keep_days: u32) -> World {
    let core = core(name).await;
    let ana = person(&core, "Ana", true).await;
    let ben = person(&core, "Ben", false).await;
    let agent: Agent = serde_json::from_value(json!({
        "id": AGENT, "space": TEAM, "name": "Rook", "persona": "", "backend": "be",
        "model": "m", "projects": [], "budget_cents": 500, "spent_cents": 0,
        "month": "2026-12", "stopped": false, "created": 1,
    }))
    .unwrap();
    core.spaces.put(TEAM, &agent).await.unwrap();
    let audit = Audit::new(core.clone(), gate(&core), keep_days);
    World {
        router: routes().with_state(audit.clone()).split_for_parts().0,
        core,
        audit,
        ana,
        ben,
    }
}

impl World {
    fn client(&self, who: &Someone) -> Client {
        Client::direct(self.router.clone()).signed_in(who)
    }

    /// The first of `members` made it.
    async fn project(&self, name: &str, members: &[&Person]) -> String {
        let id = format!("prj-{}", name.to_lowercase());
        let members: Vec<_> = members.iter().map(|p| &p.id).collect();
        let pr: Project = serde_json::from_value(json!({
            "id": id, "space": TEAM, "name": name, "key": "AUD", "repos": [],
            "acts_as": {"kind": "agent", "agent": AGENT},
            "members": members, "next_item": 1, "created": 1,
        }))
        .unwrap();
        self.core.spaces.put(TEAM, &pr).await.unwrap();
        id
    }
}

/// The content type, the content disposition and the text of a file.
async fn file(c: &mut Client, path: &str) -> (String, String, String) {
    let (status, text) = c.text("GET", path).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let h = |n: &str| c.header(n).unwrap().to_string();
    (h("content-type"), h("content-disposition"), text)
}

/// A run of `project` with its thread, and one record of each kind at the
/// times `at`, `at + 1` and `at + 2`. The Git call was refused.
async fn a_run(
    core: &Core,
    space: &str,
    id: &str,
    acts: Value,
    starter: &str,
    state: &str,
    at: u64,
) {
    let sp = &core.spaces;
    let project = acts["project"].clone();
    let mut acts = acts;
    acts.as_object_mut().unwrap().remove("project");
    let th: Thread = serde_json::from_value(json!({
        "id": format!("th-{id}"), "space": space, "project": project, "repos": [],
        "title": "A private title", "created_by": starter, "worker": "Rook", "state": "done",
        "run": id, "work_item": null, "prs": [], "created": at, "updated": at,
    }))
    .unwrap();
    sp.insert(space, &th).await.unwrap();
    let run: Run = serde_json::from_value(json!({
        "id": id, "space": space, "thread": th.id, "project": project, "acts_as": acts,
        "worker": "Rook", "backend": "be", "model": "m", "state": state, "step": 0, "plan": [],
        "holder": "", "holder_name": "", "lease_epoch": 0, "lease_until": 0, "repos": [],
        "spent_cents": 0, "tokens": 0, "question": null, "error": null, "activity": null,
        "started": at, "updated": at,
    }))
    .unwrap();
    sp.insert(space, &run).await.unwrap();
    let gw: GatewayCall = serde_json::from_value(json!({
        "id": format!("{id}-gw"), "run": id, "seq": 1, "kind": "anthropic", "path": "v1/messages",
        "request_bytes": 10, "status": 200, "ms": 5, "model": "claude-sonnet-4-6",
        "input_tokens": 100, "output_tokens": 20, "cost_micros": 600, "created": at,
    }))
    .unwrap();
    sp.insert(space, &gw).await.unwrap();
    let git: GitCall = serde_json::from_value(json!({
        "id": format!("{id}-git"), "run": id, "epoch": 1, "seq": 1, "op": "push",
        "service": "receive-pack", "repo": "github.com/acme/app", "bytes_in": 7, "bytes_out": 0,
        "status": 403, "result": "refused: a push to \"main\", not allowed", "ms": 2, "created": at + 1,
    }))
    .unwrap();
    sp.insert(space, &git).await.unwrap();
    let net: EgressCall = serde_json::from_value(json!({
        "id": format!("{id}-net"), "run": id, "seq": 1, "host": "=cmd.example.com", "port": 443,
        "mode": "pass", "result": "ok", "bytes_up": 1, "bytes_down": 2, "created": at + 2,
    }))
    .unwrap();
    sp.insert(space, &net).await.unwrap();
}

fn ids(v: &Value) -> Vec<&str> {
    let list = v["entries"].as_array().unwrap();
    list.iter().map(|e| e["id"].as_str().unwrap()).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn owners_and_project_admins_read_filter_and_export_the_audit() {
    let w = world("audit-read", 0).await;
    let (mut ana, mut ben) = (w.client(&w.ana), w.client(&w.ben));
    let (ana_id, ben_id) = (w.ana.id.clone(), w.ben.id.clone());
    let hers = w.project("Billing", &[&w.ana, &w.ben]).await;
    let his = w.project("Docs", &[&w.ben]).await;
    let agent = AGENT;
    let by_agent = |p: &str| json!({"kind": "agent", "agent": agent, "project": p});
    a_run(&w.core, TEAM, "r1", by_agent(&hers), &ana_id, "done", 1000).await;
    a_run(&w.core, TEAM, "r2", by_agent(&his), &ben_id, "done", 2000).await;
    a_run(&w.core, TEAM, "r3", by_agent(&his), "", "done", 3000).await;

    // A member reads none of it, and the one who made a project only that
    // one. Without a sign-in there is no answer.
    for path in ["/audit", "/audit/export"] {
        for (q, want) in [
            (String::new(), StatusCode::FORBIDDEN),
            (format!("?project={hers}"), StatusCode::FORBIDDEN),
            ("?project=pr-none".into(), StatusCode::FORBIDDEN),
            (format!("?person={ben_id}"), StatusCode::FORBIDDEN),
            (format!("?project={his}"), StatusCode::OK),
        ] {
            let (s, v) = ben.send("GET", &format!("{path}{q}"), None).await;
            assert_eq!(s, want, "{path}{q}: {v}");
        }
        let (s, _) = Client::direct(w.router.clone())
            .send("GET", path, None)
            .await;
        assert_eq!(s, StatusCode::UNAUTHORIZED);
    }
    let v = ben.ok("GET", &format!("/audit?project={his}"), None).await;
    assert_eq!(
        ids(&v),
        ["r3-net", "r3-git", "r3-gw", "r2-net", "r2-git", "r2-gw"]
    );

    // The owner reads all, page by page, newest first.
    let mut all: Vec<String> = Vec::new();
    let mut next = String::new();
    loop {
        let v = ana.ok("GET", &format!("/audit?limit=4{next}"), None).await;
        assert_eq!(v["keep_days"], 0);
        all.extend(ids(&v).iter().map(|s| s.to_string()));
        match v["next"].as_str() {
            Some(c) => next = format!("&cursor={c}"),
            None => break,
        }
    }
    let want: Vec<String> = ["r3", "r2", "r1"]
        .iter()
        .flat_map(|r| ["net", "git", "gw"].map(|k| format!("{r}-{k}")))
        .collect();
    assert_eq!(all, want);

    for (q, want) in [
        (format!("person={ben_id}&kind=model"), vec!["r2-gw"]),
        (
            format!("agent={agent}&kind=git&from=2000"),
            vec!["r3-git", "r2-git"],
        ),
        ("result=failed&to=1500".into(), vec!["r1-git"]),
        (format!("project={hers}&result=ok"), vec!["r1-net", "r1-gw"]),
        ("agent=ag-none".into(), vec![]),
    ] {
        let v = ana.ok("GET", &format!("/audit?{q}"), None).await;
        assert_eq!(ids(&v), want, "{q}");
    }
    for q in ["kind=other", "cursor=x"] {
        let (s, _) = ana.send("GET", &format!("/audit?{q}"), None).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{q}");
    }

    // One entry, with the names; no title of a thread.
    let v = ana
        .ok("GET", &format!("/audit?person={ben_id}&kind=model"), None)
        .await;
    let e = &v["entries"][0];
    assert_eq!(
        json!([
            e["person_name"],
            e["agent_name"],
            e["project_name"],
            e["target"],
            e["tokens"],
            e["cost_micros"]
        ]),
        json!(["Ben", "Rook", "Docs", "claude-sonnet-4-6", 120, 600])
    );
    assert!(!v.to_string().contains("private title"), "{v}");

    // The files have all that the filter takes.
    let (kind, name, text) =
        file(&mut ana, &format!("/audit/export?project={his}&format=csv")).await;
    assert!(kind.starts_with("text/csv"), "{kind}");
    assert!(name.contains("ether-audit.csv"), "{name}");
    let lines: Vec<_> = text.lines().collect();
    assert_eq!(lines.len(), 7, "{text}");
    assert!(lines[0].starts_with("created,time,kind"), "{text}");
    assert!(lines[1].contains(",'=cmd.example.com:443,"), "{text}");
    assert!(
        lines[2].contains("\"refused: a push to \"\"main\"\", not allowed\""),
        "{text}"
    );
    let (_, _, text) = file(&mut ana, "/audit/export?format=json").await;
    let list: Vec<ether_data::audit::AuditEntry> = serde_json::from_str(&text).unwrap();
    assert_eq!(list.len(), 9);
    let (_, _, text) = file(&mut ana, "/audit/export?format=json&agent=none").await;
    assert_eq!(serde_json::from_str::<Value>(&text).unwrap(), json!([]));
}

/// The old records go, in each space that the node leads; those of a run
/// that works stay with their run.
#[tokio::test(flavor = "multi_thread")]
async fn old_records_are_deleted_and_a_working_run_keeps_its_own() {
    let w = world("audit-keep", 0).await;
    let mut ana = w.client(&w.ana);
    let agent = AGENT;
    let p = w.project("Billing", &[&w.ana]).await;
    let (who, own) = (&w.ana.id, w.ana.space.clone());
    let acts = || json!({"kind": "agent", "agent": agent, "project": p});
    a_run(&w.core, TEAM, "old", acts(), who, "done", 1000).await;
    a_run(&w.core, TEAM, "works", acts(), who, "needs_input", 1000).await;
    a_run(&w.core, TEAM, "new", acts(), who, "done", 5000).await;
    let mine = json!({"kind": "owner", "person": who, "project": null});
    a_run(&w.core, &own, "own", mine, who, "done", 1000).await;

    assert_eq!(prune(&w.core, 1002).await.unwrap(), 4);
    let v = ana.ok("GET", "/audit", None).await;
    let left = [
        "new-net",
        "new-git",
        "new-gw",
        "works-net",
        "old-net",
        "works-git",
        "works-gw",
    ];
    assert_eq!(ids(&v), left);
    let sp = &w.core.spaces;
    let own_left = |v: usize| assert_eq!(v, 0);
    own_left(
        sp.first::<GatewayCall>(&own, Some("own"))
            .await
            .unwrap()
            .len(),
    );
    own_left(sp.first::<GitCall>(&own, Some("own")).await.unwrap().len());
    // The runs and threads stay.
    assert!(sp.get::<Run>(TEAM, "old").await.unwrap().is_some());
    assert_eq!(prune(&w.core, 1002).await.unwrap(), 0);
}

/// The hourly look deletes what is older than the days of the node, and says
/// them in each page.
#[tokio::test]
async fn the_look_of_a_node_deletes_what_is_older_than_its_days() {
    let w = world("audit-look", 30).await;
    let mut ana = w.client(&w.ana);
    let p = w.project("Billing", &[&w.ana]).await;
    let acts = || json!({"kind": "agent", "agent": AGENT, "project": p});
    let day = 24 * 3600 * 1000;
    let now = now_ms();
    a_run(&w.core, TEAM, "past", acts(), "", "done", now - 31 * day).await;
    a_run(&w.core, TEAM, "kept", acts(), "", "done", now - 29 * day).await;
    let v = ana.ok("GET", "/audit", None).await;
    assert_eq!((&v["keep_days"], ids(&v).len()), (&json!(30), 6));

    let (stop, stopped) = watch::channel(false);
    let look = tokio::spawn(run(w.audit.clone(), stopped));
    until("the old records are gone", || async {
        let mut ana = w.client(&w.ana);
        let v = ana.ok("GET", "/audit", None).await;
        ids(&v) == ["kept-net", "kept-git", "kept-gw"]
    })
    .await;
    stop.send(true).unwrap();
    look.await.unwrap();
}
