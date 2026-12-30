//! What people do with the work, where two features meet: a request to join a
//! project and its answer in the Inbox, and what a project opens and closes in
//! its threads, its work, its files and the search. The rest is in the tests of
//! `ether-projects` and of `ether-threads`.

use reqwest::StatusCode;
use serde_json::{Value, json};
use tempfile::TempDir;

use ether_testkit::Client;

use crate::files::Call;
use crate::import::{World, s, world};

/// The project Billing of Ana with the agent. Ben is a member of no project.
async fn billing(tmp: &TempDir) -> (World, String) {
    let mut w = world(tmp).await;
    let ben = w.ben.ok("GET", "/me", None).await["person"]["id"].clone();
    let house = format!("/projects/{}", w.house);
    let leaves = json!({"remove_member": ben});
    w.ana.ok("PATCH", &house, Some(leaves)).await;
    let rook = w.ana.ok("GET", "/agents", None).await[0]["id"].clone();
    let p = json!({"name": "Billing", "host": "github", "repo": "acme/billing", "agent": rook});
    let p = w.ana.ok("POST", "/projects", Some(p)).await;
    (w, p["id"].as_str().unwrap().into())
}

fn ids(v: &Value) -> Vec<String> {
    let all = v.as_array().unwrap().iter();
    all.map(|x| x["id"].as_str().unwrap().to_string()).collect()
}

/// How the directory shows the project `id` to `c`; null if it does not.
async fn found(c: &mut Client, id: &str) -> Value {
    let all = c.ok("GET", "/projects/directory", None).await;
    let one = all.as_array().unwrap().iter().find(|e| e["id"] == id);
    one.cloned().unwrap_or(Value::Null)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_person_finds_a_project_and_asks_to_join() {
    let tmp = TempDir::new().unwrap();
    let (w, p) = billing(&tmp).await;
    let (node, mut ana, mut ben) = (w.node, w.ana, w.ben);
    let at = format!("/projects/{p}");
    let join = format!("{at}/join");
    ana.ok(
        "PATCH",
        &at,
        Some(json!({"description": " Invoices and tax. "})),
    )
    .await;

    // Ben finds it, and nothing of its content: also not its repositories.
    let e = found(&mut ben, &p).await;
    assert_eq!(
        e,
        json!({"id": p, "name": "Billing", "key": "BIL", "description": "Invoices and tax.",
            "members": 1, "admin": "Ana", "standing": "closed"})
    );
    assert_eq!(found(&mut ana, &p).await["standing"], "open");
    let (s, v) = ana.send("POST", &join, Some(json!({}))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");

    // He asks two times: there is one request, and he has no access yet.
    let long = json!({"note": "x".repeat(501)});
    let (s, v) = ben.send("POST", &join, Some(long)).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    let asks = json!({"note": "I do the tax rules."});
    let i = ben.ok("POST", &join, Some(asks.clone())).await;
    ben.ok("POST", &join, Some(asks.clone())).await;
    assert_eq!(found(&mut ben, &p).await["standing"], "asked");
    assert_eq!(ben.ok("GET", "/projects", None).await, json!([]));
    assert_eq!(ben.ok("GET", "/inbox", None).await, json!([]));
    let answer = format!("/s/default/inbox/{}", i["id"].as_str().unwrap());
    let yes = json!({"answer": "Add to the project"});
    let (s, v) = ben.send("POST", &answer, Some(yes.clone())).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "nobody lets themselves in: {v}");

    // He takes it back, and asks again.
    ben.ok("DELETE", &join, None).await;
    assert_eq!(found(&mut ben, &p).await["standing"], "closed");
    assert_eq!(ana.ok("GET", "/inbox", None).await, json!([]));
    let (s, _) = ben.send("DELETE", &join, None).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    ben.ok("POST", &join, Some(asks.clone())).await;

    // Ana declines: he hears it, and does not ask again on the same day.
    let inbox = ana.ok("GET", "/inbox", None).await;
    assert_eq!(inbox[0]["kind"], "join");
    assert_eq!(inbox[0]["title"], "Ben asks to join Billing");
    assert_eq!(inbox[0]["body"], "I do the tax rules.");
    let (s, v) = ana
        .send("POST", &answer, Some(json!({"answer": "Maybe"})))
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    ana.ok("POST", &answer, Some(json!({"answer": "Decline"})))
        .await;
    assert_eq!(found(&mut ben, &p).await["standing"], "declined");
    let news = ben.ok("GET", "/inbox", None).await;
    assert_eq!(
        news[0]["title"],
        "Your request to join Billing was declined"
    );
    assert!(news[0]["resolved"].is_u64(), "{news}");
    let (s, v) = ben.send("POST", &join, Some(asks.clone())).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");

    // A day later he asks again, and Ana adds him.
    let id = i["id"].as_str().unwrap();
    node.app()
        .spaces
        .patch::<ether_data::types::InboxItem>("default", id, json!({"resolved": 1}))
        .await
        .unwrap();
    ben.ok("POST", &join, Some(asks)).await;
    ana.ok("POST", &answer, Some(yes)).await;
    assert_eq!(
        ids(&ben.ok("GET", "/projects", None).await),
        std::slice::from_ref(&p)
    );
    let e = found(&mut ben, &p).await;
    assert_eq!((&e["standing"], &e["members"]), (&json!("open"), &json!(2)));
    let news = ben.ok("GET", "/inbox", None).await;
    assert_eq!(news.as_array().unwrap().len(), 1, "{news}");
    assert_eq!(news[0]["title"], "You are now a member of Billing");
    node.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_directory_keeps_hidden_archived_and_personal_projects_to_their_members() {
    let tmp = TempDir::new().unwrap();
    let (w, p) = billing(&tmp).await;
    let (node, mut ana, mut ben) = (w.node, w.ana, w.ben);
    let at = format!("/projects/{p}");
    let join = format!("{at}/join");
    let ben_id = ben.ok("GET", "/me", None).await["person"]["id"].clone();
    let rook = ana.ok("GET", "/agents", None).await[0]["id"].clone();

    // Nobody but the members and the owner can tell these from no project.
    let changes = [
        (
            "PATCH",
            at.clone(),
            json!({"hidden": true}),
            json!({"hidden": false}),
        ),
        (
            "PATCH",
            at.clone(),
            json!({"acts_as_owner": true}),
            json!({"agent": rook}),
        ),
    ];
    for (method, path, there, back) in changes {
        ana.ok(method, &path, Some(there)).await;
        assert_eq!(found(&mut ben, &p).await, Value::Null);
        assert_eq!(found(&mut ana, &p).await["standing"], "open");
        let hidden = ben.send("POST", &join, Some(json!({}))).await;
        let none = ben
            .send("POST", "/projects/prj_none/join", Some(json!({})))
            .await;
        assert_eq!(hidden, none);
        assert_eq!(hidden.0, StatusCode::NOT_FOUND);
        ana.ok(method, &path, Some(back)).await;
        assert_eq!(found(&mut ben, &p).await["standing"], "closed");
    }

    // An open request closes when a member adds the person in the settings.
    ben.ok("POST", &join, Some(json!({}))).await;
    ana.ok("PATCH", &at, Some(json!({"add_member": ben_id})))
        .await;
    let inbox = ana.ok("GET", "/inbox", None).await;
    assert!(inbox[0]["resolved"].is_u64(), "{inbox}");

    // A member who did not make the project does not hide it.
    let (s, v) = ben.send("PATCH", &at, Some(json!({"hidden": true}))).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{v}");

    // A request of a person who is removed from this Ether closes too.
    ben.ok("PATCH", &at, Some(json!({"remove_member": ben_id})))
        .await;
    ben.ok("POST", &join, Some(json!({}))).await;
    ana.ok(
        "DELETE",
        &format!("/people/{}/access", ben_id.as_str().unwrap()),
        None,
    )
    .await;
    node.sync_people().await.unwrap();
    let inbox = ana.ok("GET", "/inbox", None).await;
    assert!(
        inbox
            .as_array()
            .unwrap()
            .iter()
            .all(|i| i["resolved"].is_u64()),
        "{inbox}"
    );

    ana.ok("POST", &format!("{at}/archive"), None).await;
    assert_eq!(found(&mut ana, &p).await, Value::Null);
    node.stop().await;
}

/// The hits of a search, as (kind, thread title) pairs, sorted.
async fn search(who: &mut Client, query: &str) -> Vec<(String, String)> {
    let v = who.ok("GET", &format!("/search?{query}"), None).await;
    assert_eq!(v["missing"], json!([]), "{v}");
    let mut out: Vec<(String, String)> = v["hits"]
        .as_array()
        .unwrap()
        .iter()
        .map(|h| {
            (
                h["kind"].as_str().unwrap().to_string(),
                h["thread_title"].as_str().unwrap_or("").to_string(),
            )
        })
        .collect();
    out.sort();
    out
}

fn pairs(v: &[(&str, &str)]) -> Vec<(String, String)> {
    v.iter()
        .map(|(a, b)| (a.to_string(), b.to_string()))
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn an_archived_project_is_read_only_and_still_found() {
    let tmp = TempDir::new().unwrap();
    let mut t = world(&tmp).await;
    let house = t.house.clone();
    // Ben lets the node hold his own space, so the search reaches all of his.
    let here = format!("/me/space-nodes/{}", t.node.app().node_id);
    t.ben.ok("PUT", &here, None).await;
    t.node.sync_people().await.unwrap();
    let ask = json!({"text": "The roofer quoted 12400 for slate tiles", "project": house});
    let v = t.ana.ok("POST", "/threads", Some(ask)).await["thread"].clone();
    let (space, house_thread) = (s(&v["space"]), s(&v["id"]));

    // Only the owner or the project's maker archives it.
    let (s, v) = t
        .ben
        .send("POST", &format!("/projects/{house}/archive"), None)
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{v}");
    // Not while a thread works.
    let (s, v) = t
        .ana
        .send("POST", &format!("/projects/{house}/archive"), None)
        .await;
    assert_eq!(s, StatusCode::CONFLICT, "{v}");
    assert!(
        v["message"].as_str().unwrap().contains("stop it first"),
        "{v}"
    );
    t.ana
        .ok(
            "POST",
            &format!("/s/{space}/threads/{}/stop", house_thread),
            None,
        )
        .await;
    let pr = t
        .ana
        .ok("POST", &format!("/projects/{house}/archive"), None)
        .await;
    assert!(pr["archived"].is_u64(), "{pr}");

    // Writes are refused with a clear answer.
    let refused = [
        (
            "PATCH",
            format!("/projects/{house}"),
            Some(json!({"name": "Home"})),
        ),
        (
            "POST",
            "/threads".to_string(),
            Some(json!({"text": "More roof work", "project": house})),
        ),
        (
            "POST",
            format!("/s/{space}/threads/{}/messages", house_thread),
            Some(json!({"text": "And the gutters?"})),
        ),
        (
            "POST",
            "/work".to_string(),
            Some(json!({"project": house, "title": "Gutters"})),
        ),
        (
            "POST",
            format!("/projects/{house}/schedules"),
            Some(json!({"name": "Weekly", "task": "Check", "every_minutes": 60})),
        ),
        (
            "POST",
            format!("/projects/{house}/import/threads"),
            Some(
                json!({"kind": "X", "id": "a", "title": "A", "created": 1, "updated": 1,
                "messages": []}),
            ),
        ),
    ];
    for (m, path, body) in refused {
        let (s, v) = t.ana.send(m, &path, body).await;
        assert_eq!(s, StatusCode::CONFLICT, "{m} {path}: {v}");
        assert_eq!(v["code"], "archived", "{v}");
        assert!(v["message"].as_str().unwrap().contains("read-only"), "{v}");
    }
    // Reads work; the search still finds it, marked as archived.
    t.ana
        .ok("GET", &format!("/s/{space}/threads/{}", house_thread), None)
        .await;
    let v = t
        .ben
        .ok("GET", &format!("/search?q=roofer&space={house}"), None)
        .await;
    assert_eq!(v["hits"].as_array().unwrap().len(), 2, "{v}");
    assert!(
        v["hits"]
            .as_array()
            .unwrap()
            .iter()
            .all(|h| h["archived"] == true)
    );
    // It is still in the list, with its archive time: the web app groups it.
    let list = t.ana.ok("GET", "/projects", None).await;
    let found = list
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == house)
        .unwrap();
    assert!(found["archived"].is_u64());

    // Unarchive: the owner or the maker only; then writes work again.
    let (s, _) = t
        .ben
        .send("POST", &format!("/projects/{house}/unarchive"), None)
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let pr = t
        .ana
        .ok("POST", &format!("/projects/{house}/unarchive"), None)
        .await;
    assert!(pr["archived"].is_null(), "{pr}");
    t.ana
        .ok(
            "POST",
            "/work",
            Some(json!({"project": house, "title": "Gutters"})),
        )
        .await;
    assert_eq!(
        search(&mut t.ben, "q=gutters&kind=work_item").await,
        pairs(&[("work_item", "")])
    );

    t.node.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_project_is_for_its_members_and_the_owner() {
    let tmp = TempDir::new().unwrap();
    let (w, p1_id) = billing(&tmp).await;
    let (node, mut ana, mut ben) = (w.node, w.ana, w.ben);
    let agent = ana.ok("GET", "/agents", None).await[0].clone();
    // Ana made the project with the agent: as the owner, she assigned it.
    assert_eq!(agent["projects"], json!([w.house, p1_id]));
    let view = ana
        .ok(
            "POST",
            "/threads",
            Some(json!({"project": p1_id, "text": "Fix the totals"})),
        )
        .await;
    let th = view["thread"]["id"].as_str().unwrap().to_string();
    let item = ana
        .ok(
            "POST",
            "/work",
            Some(json!({"project": p1_id, "title": "Round the cents"})),
        )
        .await;
    let item_id = item["id"].as_str().unwrap().to_string();
    let run = view["run"]["id"].as_str().unwrap().to_string();

    // Ben is not a member: the lists leave the project out.
    let v = ben.ok("GET", "/projects", None).await;
    assert!(ids(&v).is_empty(), "{v}");
    let v = ben.ok("GET", "/threads", None).await;
    assert!(!ids(&v).contains(&th), "{v}");
    let v = ben.ok("GET", "/work", None).await;
    assert!(ids(&v).is_empty(), "{v}");
    let agent_id = agent["id"].as_str().unwrap();
    let v = ben
        .ok("GET", &format!("/agents/{agent_id}/runs"), None)
        .await;
    assert!(ids(&v).is_empty(), "{v}");

    // And each read or change of it is refused.
    let refused = [
        ("GET", format!("/s/default/threads/{th}"), None),
        (
            "POST",
            format!("/s/default/threads/{th}/messages"),
            Some(json!({"text": "Hi"})),
        ),
        ("POST", format!("/s/default/threads/{th}/stop"), None),
        ("GET", format!("/s/default/runs/{run}/diff"), None),
        ("GET", format!("/s/default/runs/{run}/gateway"), None),
        (
            "PATCH",
            format!("/projects/{p1_id}"),
            Some(json!({"name": "Mine"})),
        ),
        ("GET", format!("/projects/{p1_id}/schedules"), None),
        ("GET", format!("/projects/{p1_id}/triggers"), None),
        (
            "POST",
            "/threads".to_string(),
            Some(json!({"project": p1_id, "text": "Run as me"})),
        ),
        (
            "POST",
            "/work".to_string(),
            Some(json!({"project": p1_id, "title": "Mine"})),
        ),
        ("POST", format!("/work/{item_id}/start"), None),
        (
            "PATCH",
            format!("/work/{item_id}"),
            Some(json!({"title": "Mine"})),
        ),
    ];
    for (m, path, body) in refused {
        let (s, v) = ben.send(m, &path, body).await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{m} {path}: {v}");
    }
    let p = ana.ok("GET", "/projects", None).await;
    let mine = |x: &&Value| x["id"] == p1_id.as_str();
    let p = p.as_array().unwrap().iter().find(mine).unwrap();
    assert_eq!(p["name"], "Billing", "nothing changed");

    // Ana adds Ben: now he sees it. An unknown person is not added.
    let (s, v) = ana
        .send(
            "PATCH",
            &format!("/projects/{p1_id}"),
            Some(json!({"add_member": "p-nobody"})),
        )
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND, "{v}");
    let ben_id = ben.ok("GET", "/me", None).await["person"]["id"].clone();
    ana.ok(
        "PATCH",
        &format!("/projects/{p1_id}"),
        Some(json!({"add_member": ben_id})),
    )
    .await;
    assert_eq!(
        ids(&ben.ok("GET", "/projects", None).await),
        vec![p1_id.clone()]
    );
    assert!(ids(&ben.ok("GET", "/threads", None).await).contains(&th));
    ben.ok("GET", &format!("/s/default/threads/{th}"), None)
        .await;

    // The owner sees every project, also one she is not a member of.
    let p2 = ben
        .ok(
            "POST",
            "/projects",
            Some(json!({"name": "Docs", "host": "github", "repo": "acme/docs", "agent": agent["id"]})),
        )
        .await;
    let p2_id = p2["id"].as_str().unwrap().to_string();
    assert_eq!(p2["members"], json!([ben_id]));
    let all = ids(&ana.ok("GET", "/projects", None).await);
    assert!(all.contains(&p1_id) && all.contains(&p2_id), "{all:?}");

    node.stop().await;
}

/// The person leaves the project over the API: the next search and the next
/// open of a saved file know it.
#[tokio::test(flavor = "multi_thread")]
async fn a_member_who_leaves_a_project_finds_and_opens_nothing_of_it() {
    let tmp = TempDir::new().unwrap();
    let mut w = world(&tmp).await;
    let ben_id = s(&w.ben.ok("GET", "/me", None).await["person"]["id"]);
    let here = format!("/me/space-nodes/{}", w.node.app().node_id);
    w.ben.ok("PUT", &here, None).await;
    w.node.sync_people().await.unwrap();
    let title = "The roofer quoted 12400 for slate tiles";
    let ask = json!({"text": title, "project": w.house});
    let run = Call::new(&mut w, ask).await;
    let id = run.save("quote.html").await;
    let own_title = "Call the roofer";
    let own = Call::of_ben(&mut w, json!({"text": own_title})).await;
    let own_id = own.save("own.html").await;
    let files = [run.list(), format!("{}/{id}/content", run.list())];
    let own_files = [own.list(), format!("{}/{own_id}/content", own.list())];

    let mine = [("message", own_title), ("thread", own_title)];
    let both = [
        ("message", own_title),
        ("message", title),
        ("thread", own_title),
        ("thread", title),
    ];
    assert_eq!(search(&mut w.ben, "q=roofer").await, pairs(&both));
    for path in files.iter().chain(&own_files) {
        assert_eq!(w.ben.text("GET", path).await.0, StatusCode::OK, "{path}");
    }

    let leave = json!({"remove_member": ben_id});
    let house = format!("/projects/{}", w.house);
    w.ana.ok("PATCH", &house, Some(leave)).await;
    assert_eq!(search(&mut w.ben, "q=roofer").await, pairs(&mine));
    for path in &files {
        let (st, _) = w.ben.text("GET", path).await;
        assert_eq!(st, StatusCode::FORBIDDEN, "{path}");
        assert_eq!(w.ana.text("GET", path).await.0, StatusCode::OK, "{path}");
    }
    for path in &own_files {
        assert_eq!(w.ben.text("GET", path).await.0, StatusCode::OK, "{path}");
    }
    w.node.stop().await;
}

/// What an owner sets on an agent and a project over the API decides who may
/// work there: the agent of a thread and of a work item, and what the others
/// see of it.
#[tokio::test(flavor = "multi_thread")]
async fn an_agent_works_only_in_the_projects_that_an_owner_gave_it() {
    let tmp = TempDir::new().unwrap();
    let (mut w, billing) = billing(&tmp).await;
    let (ana, ben) = (&mut w.ana, &mut w.ben);
    let ben_id = ben.ok("GET", "/me", None).await["person"]["id"].clone();
    let rook = ana.ok("GET", "/agents", None).await[0].clone();
    let no = StatusCode::BAD_REQUEST;

    // The agent shows its work to the owner, and not to who is no member.
    let ask = |agent: &Value| json!({"project": billing, "text": "Fix the totals", "agent": agent});
    let v = ana.ok("POST", "/threads", Some(ask(&Value::Null))).await;
    assert_eq!(v["run"]["acts_as"]["agent"], rook["id"]);
    assert_eq!(v["run"]["number"], 1);
    let a = ana.ok("GET", "/agents", None).await[0].clone();
    assert_eq!(a["working"]["project"], billing.as_str(), "{a}");
    assert_eq!(a["working"]["run_number"], 1);
    let a = ben.ok("GET", "/agents", None).await[0].clone();
    assert_eq!(
        (&a["working"], &a["last_run"]),
        (&Value::Null, &Value::Null)
    );

    // Ben is no owner: the agent of his new project does not have it yet.
    let docs = json!({"name": "Docs", "host": "github", "repo": "acme/docs", "agent": rook["id"]});
    let docs = s(&ben.ok("POST", "/projects", Some(docs)).await["id"]);
    let write = json!({"project": docs, "text": "Write the guide"});
    let (st, v) = ben.send("POST", "/threads", Some(write.clone())).await;
    assert_eq!(st, no, "{v}");
    let why = s(&v["message"]);
    assert!(why.contains("Rook is not assigned to project Docs"), "{v}");
    let mut all = rook["projects"].clone();
    all.as_array_mut().unwrap().push(json!(docs));
    let path = format!("/agents/{}", s(&rook["id"]));
    ana.ok("PATCH", &path, Some(json!({"projects": all}))).await;
    let v = ben.ok("POST", "/threads", Some(write)).await;
    assert_eq!(v["run"]["state"], "queued");
    assert_eq!(v["run"]["acts_as"]["agent"], rook["id"]);
    assert_eq!(v["run"]["number"], 1, "each project counts for itself");

    // A second agent, that a person chooses for a thread or a work item.
    let wren = json!({"name": "Wren", "backend": rook["backend"], "projects": []});
    let wren = ana.ok("POST", "/agents", Some(wren)).await["id"].clone();
    let item = json!({"project": billing, "title": "Round the cents"});
    let item = ana.ok("POST", "/work", Some(item)).await;
    let item = format!("/work/{}", s(&item["id"]));
    let to_ben = json!({"assignee": {"kind": "person", "person": ben_id}});
    let to_wren = json!({"assignee": {"kind": "agent", "agent": wren}});
    let wren_not = "Wren is not assigned to project Billing";
    for (method, path, body, why) in [
        ("POST", "/threads", ask(&wren), wren_not),
        ("PATCH", &item, to_wren.clone(), wren_not),
        (
            "PATCH",
            &item,
            to_ben.clone(),
            "Ben is not a member of project Billing",
        ),
    ] {
        let (st, v) = ana.send(method, path, Some(body)).await;
        assert_eq!(st, no, "{v}");
        assert!(s(&v["message"]).contains(why), "{v}");
    }
    let path = format!("/agents/{}", s(&wren));
    let set = json!({"projects": [billing]});
    ana.ok("PATCH", &path, Some(set)).await;
    let v = ana.ok("POST", "/threads", Some(ask(&wren))).await;
    assert_eq!(v["run"]["acts_as"]["agent"], wren);
    assert_eq!(v["thread"]["worker"], "Wren");
    assert_eq!(v["run"]["number"], 2);

    let add = json!({"add_member": ben_id});
    let path = format!("/projects/{billing}");
    ana.ok("PATCH", &path, Some(add)).await;
    let v = ben.ok("PATCH", &item, Some(to_ben)).await;
    assert_eq!(v["assignee"]["person"], ben_id);
    ben.ok("PATCH", &item, Some(to_wren)).await;
    let v = ben.ok("POST", &format!("{item}/start"), None).await;
    assert_eq!(v["run"]["acts_as"]["agent"], wren, "{v}");

    // Who made a project reads its record of calls; a member does not.
    let mine = format!("/audit?project={docs}");
    ben.ok("GET", &mine, None).await;
    for path in ["/audit".to_string(), format!("/audit?project={billing}")] {
        let (st, v) = ben.send("GET", &path, None).await;
        assert_eq!(st, StatusCode::FORBIDDEN, "{path}: {v}");
        ana.ok("GET", &path, None).await;
    }
    w.node.stop().await;
}
