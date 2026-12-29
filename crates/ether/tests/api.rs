//! The HTTP API on a running node: claim the deployment, add a model and an
//! agent, start a thread, start a work item of an agent's project. The node
//! has no run slots, so no run starts and the test needs no Docker and no Pi.

use ether::Node;
use ether::outbox::{OpenPr, open_pr};
use ether_data::model::{Cmd, DEFAULT_SPACE};
use ether_data::types::{ActsAs, GitHost};
use ether_mesh::node_id;
use ether_notifications::testing::{InboxWorld, inbox_contract};
use ether_testkit::{core, person};
use ether_trust::{CertBody, ManualWall, Membership, OwnerKey, Spaces, TrustRoot};
use reqwest::StatusCode;
use serde_json::{Value, json};
use tempfile::TempDir;

use crate::test_node;

const T0: u64 = 1_800_000_000;

struct Client {
    http: reqwest::Client,
    base: String,
    cookie: Option<String>,
}

impl Client {
    async fn send(&mut self, method: &str, path: &str, body: Option<Value>) -> (StatusCode, Value) {
        let url = format!("{}/api/v1{path}", self.base);
        let mut req = self.http.request(method.parse().unwrap(), url);
        if let Some(c) = &self.cookie {
            req = req.header("cookie", c);
        }
        if let Some(b) = body {
            req = req.json(&b);
        }
        let resp = req.send().await.unwrap();
        if let Some(c) = resp.headers().get("set-cookie") {
            let c = c.to_str().unwrap();
            self.cookie = Some(c.split(';').next().unwrap().to_string());
        }
        let status = resp.status();
        let text = resp.text().await.unwrap();
        (status, serde_json::from_str(&text).unwrap_or(Value::Null))
    }
}

async fn start(tmp: &TempDir) -> Node {
    let owner = OwnerKey::generate();
    let trust = TrustRoot {
        deployment: "dep-1".into(),
        owners: vec![owner.id()],
    };
    let dir = tmp.path().join("node-1");
    let id = node_id(&dir).unwrap().to_string();
    let body = CertBody::new("dep-1", &id, "node-1", Spaces::All, T0);
    let member = Membership {
        trust,
        cert: owner.certify(&body),
    };
    let mut cfg = test_node::config(tmp.path().join("referee"), vec!["default".into()]);
    cfg.slots = 0;
    Node::start(&dir, &cfg, Some(member), ManualWall::new(T0))
        .await
        .expect("node starts")
}

#[tokio::test(flavor = "multi_thread")]
async fn claim_then_set_up_then_start_a_thread() {
    let tmp = TempDir::new().unwrap();
    let node = start(&tmp).await;
    let mut c = Client {
        http: reqwest::Client::new(),
        base: format!("http://{}", node.http()),
        cookie: None,
    };

    let (s, _) = c.send("GET", "/me", None).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);

    let (code, _) = node.app().new_claim(true).await.unwrap();
    let (s, v) = c
        .send(
            "POST",
            "/claim",
            Some(json!({"code": "WRONG-CODE", "name": "Ana"})),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    let (s, me) = c
        .send("POST", "/claim", Some(json!({"code": code, "name": "Ana"})))
        .await;
    assert_eq!(s, StatusCode::OK, "{me}");
    assert_eq!(me["owner"], true);

    // A code works one time.
    let mut other = Client {
        http: reqwest::Client::new(),
        base: c.base.clone(),
        cookie: None,
    };
    let (s, _) = other
        .send("POST", "/claim", Some(json!({"code": code, "name": "Ben"})))
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);

    // A new code from the machine signs the owner in again; an invite makes
    // a member.
    let (code, _) = node.app().new_claim(true).await.unwrap();
    let (s, again) = other
        .send("POST", "/claim", Some(json!({"code": code, "name": "Ana"})))
        .await;
    assert_eq!(s, StatusCode::OK, "{again}");
    assert_eq!(again["id"], me["id"]);
    let (s, inv) = c.send("POST", "/invites", None).await;
    assert_eq!(s, StatusCode::OK, "{inv}");
    let mut ben = Client {
        http: reqwest::Client::new(),
        base: c.base.clone(),
        cookie: None,
    };
    let (s, b) = ben
        .send(
            "POST",
            "/claim",
            Some(json!({"code": inv["code"], "name": "Ben"})),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["owner"], false);
    assert_ne!(b["id"], me["id"]);

    let (s, v) = c
        .send("PATCH", "/deployment", Some(json!({"mode": "team"})))
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let (s, be) = c
        .send(
            "POST",
            "/backends",
            Some(json!({"name": "Echo", "kind": "echo", "models": ["echo"], "default_model": "echo"})),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{be}");
    let (s, agent) = c
        .send(
            "POST",
            "/agents",
            Some(json!({"name": "Rook", "backend": be["id"], "projects": [], "budget_cents": 500})),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{agent}");

    // A personal thread runs as its person, with the person's model.
    let (s, t) = c
        .send("POST", "/threads", Some(json!({"text": "Tidy the README"})))
        .await;
    assert_eq!(s, StatusCode::OK, "{t}");
    assert_eq!(t["thread"]["title"], "Tidy the README");
    assert_eq!(t["run"]["state"], "queued");
    assert_eq!(t["run"]["acts_as"]["kind"], "owner");
    let space = t["thread"]["space"].as_str().unwrap().to_string();
    assert_eq!(space, me["space"]);

    let (s, list) = c.send("GET", "/threads", None).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(list.as_array().unwrap().len(), 1);

    // Stop a queued run: it stops at once.
    let id = t["thread"]["id"].as_str().unwrap();
    let (s, v) = c
        .send("POST", &format!("/s/{space}/threads/{id}/stop"), None)
        .await;
    assert!(s.is_success(), "{v}");
    let (_, view) = c
        .send("GET", &format!("/s/{space}/threads/{id}"), None)
        .await;
    assert_eq!(view["run"]["state"], "stopped");

    // Another person's space is refused.
    let (s, _) = c
        .send("GET", &format!("/s/me-someone-else/threads/{id}"), None)
        .await;
    assert!(s.is_client_error());

    // A Pi login backend needs a ready login on the node.
    let (s, v) = c
        .send(
            "POST",
            "/backends",
            Some(json!({"name": "Mine", "kind": "pi_login", "provider": "ether-test-no-such-provider",
                        "models": ["m"], "default_model": "m"})),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    assert!(
        v["message"].as_str().unwrap().contains("pi auth login"),
        "{v}"
    );

    // A project that acts as the agent; starting a work item returns its
    // thread, and the run shows in the agent's runs.
    let (s, project) = c
        .send(
            "POST",
            "/projects",
            Some(
                json!({"name": "Billing", "host": "github", "repo": "acme/billing",
                        "agent": agent["id"]}),
            ),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{project}");
    let (s, item) = c
        .send(
            "POST",
            "/work",
            Some(json!({"project": project["id"], "title": "Fix the totals"})),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{item}");
    let item_id = item["id"].as_str().unwrap();
    let (s, view) = c
        .send("POST", &format!("/work/{item_id}/start"), None)
        .await;
    assert_eq!(s, StatusCode::OK, "{view}");
    assert_eq!(view["thread"]["work_item"], item["id"]);
    assert_eq!(view["thread"]["space"], project["space"]);
    assert_eq!(view["work_item"]["state"], "doing");
    assert_eq!(view["run"]["acts_as"]["agent"], agent["id"]);
    assert_eq!(view["run"]["state"], "queued");
    let (s, v) = c
        .send("POST", &format!("/work/{item_id}/start"), None)
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");

    let agent_id = agent["id"].as_str().unwrap();
    let (s, runs) = c
        .send("GET", &format!("/agents/{agent_id}/runs"), None)
        .await;
    assert_eq!(s, StatusCode::OK, "{runs}");
    let runs = runs.as_array().unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0]["id"], view["run"]["id"]);
    // The one repository of an older client is a list of one.
    assert_eq!(
        project["repos"],
        json!([{"host": "github", "name": "acme/billing", "default_branch": "main"}])
    );
    assert_eq!(runs[0]["thread"], view["thread"]["id"]);
    let (s, _) = c.send("GET", "/agents/ag-none/runs", None).await;
    assert_eq!(s, StatusCode::NOT_FOUND);

    // A list of repositories: at least one, at most 20, with a folder each.
    let repo = |name: &str| json!({"host": "github", "name": name});
    let many = |n: usize| {
        (0..n)
            .map(|i| repo(&format!("acme/r{i}")))
            .collect::<Vec<_>>()
    };
    let pid = project["id"].as_str().unwrap();
    for (list, why) in [
        (vec![], "needs a repository"),
        (many(21), "the most is 20"),
        (
            vec![repo("acme/app"), repo("other/App.git")],
            "same folder name",
        ),
        (vec![repo("acme/app"), repo("Acme/app")], "two times"),
        (vec![repo("app")], "owner/name"),
    ] {
        for (method, path) in [
            ("POST", "/projects".to_string()),
            ("PATCH", format!("/projects/{pid}")),
        ] {
            let mut body = json!({"name": "Many", "repos": list});
            if method == "POST" {
                body["agent"] = agent["id"].clone();
            }
            let (s, v) = c.send(method, &path, Some(body)).await;
            assert_eq!(s, StatusCode::BAD_REQUEST, "{method} {v}");
            assert!(v["message"].as_str().unwrap().contains(why), "{v}");
        }
    }
    let (s, v) = c
        .send(
            "POST",
            "/projects",
            Some(json!({"name": "Many", "repos": many(20), "agent": agent["id"]})),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let two = json!({"repos": [
        repo("acme/billing.git"),
        {"host": "azure_devops", "name": "web/site", "default_branch": "dev"},
    ]});
    let (s, v) = c
        .send("PATCH", &format!("/projects/{pid}"), Some(two))
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["repos"][0]["name"], "acme/billing");
    assert_eq!(v["repos"][1]["default_branch"], "dev");
    // `default_branch` alone is only for a project with one repository.
    let one = json!({"default_branch": "dev"});
    let (s, v) = c
        .send("PATCH", &format!("/projects/{pid}"), Some(one))
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");

    // A personal thread takes a list too.
    let body = json!({"text": "Compare them", "backend": be["id"],
        "repos": [repo("acme/app"), repo("acme/site")]});
    let (s, t) = c.send("POST", "/threads", Some(body)).await;
    assert_eq!(s, StatusCode::OK, "{t}");
    assert_eq!(t["thread"]["repos"][1]["name"], "acme/site");
    let folders: Vec<&Value> = t["run"]["repos"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| &r["folder"])
        .collect();
    assert_eq!(folders, ["app", "site"]);
    let body = json!({"text": "Compare them", "backend": be["id"],
        "repos": [repo("acme/app"), repo("other/app")]});
    let (s, t) = c.send("POST", "/threads", Some(body)).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{t}");

    let doc: Value = reqwest::get(format!("{}/api/openapi.json", c.base))
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(doc["paths"]["/api/v1/threads"].is_object() || doc["paths"]["/threads"].is_object());

    node.stop().await;
}

/// The web app builds its types from this file.
#[test]
fn the_api_file_of_the_web_app_is_current() {
    let file = concat!(env!("CARGO_MANIFEST_DIR"), "/../../web/openapi.json");
    let file: Value = serde_json::from_str(&std::fs::read_to_string(file).unwrap()).unwrap();
    let code: Value = serde_json::from_str(&ether::api::openapi_json()).unwrap();
    assert!(
        file == code,
        "write it again: cargo run -q -p ether -- openapi > web/openapi.json, then npm run gen in web/"
    );
}

/// Behind HTTPS (a tunnel, a proxy), the session cookie is sent over HTTPS
/// only; on a plain `http://` address it is not marked, or the browser would
/// drop it.
#[tokio::test(flavor = "multi_thread")]
async fn the_session_cookie_is_secure_behind_https() {
    for (base_url, secure) in [(Some("https://ether.example.test"), true), (None, false)] {
        let tmp = TempDir::new().unwrap();
        let owner = OwnerKey::generate();
        let trust = TrustRoot {
            deployment: "dep-1".into(),
            owners: vec![owner.id()],
        };
        let dir = tmp.path().join("node-1");
        let id = node_id(&dir).unwrap().to_string();
        let body = CertBody::new("dep-1", &id, "node-1", Spaces::All, T0);
        let member = Membership {
            trust,
            cert: owner.certify(&body),
        };
        let mut cfg = test_node::config(tmp.path().join("referee"), vec!["default".into()]);
        cfg.slots = 0;
        cfg.base_url = base_url.map(String::from);
        let node = Node::start(&dir, &cfg, Some(member), ManualWall::new(T0))
            .await
            .expect("node starts");
        let (code, _) = node.app().new_claim(true).await.unwrap();
        let resp = reqwest::Client::new()
            .post(format!("http://{}/api/v1/claim", node.http()))
            .json(&json!({"code": code, "name": "Ana"}))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let cookie = resp.headers()["set-cookie"].to_str().unwrap().to_string();
        assert_eq!(cookie.contains("; Secure"), secure, "{cookie}");
        node.stop().await;
    }
}

/// A message sent again with the same client ID (the client lost the answer)
/// is saved one time; another ID, or no ID, adds a message.
#[tokio::test(flavor = "multi_thread")]
async fn a_repeated_client_id_adds_no_second_message() {
    let tmp = TempDir::new().unwrap();
    let node = start(&tmp).await;
    let mut c = Client {
        http: reqwest::Client::new(),
        base: format!("http://{}", node.http()),
        cookie: None,
    };
    let (code, _) = node.app().new_claim(true).await.unwrap();
    let (s, me) = c
        .send("POST", "/claim", Some(json!({"code": code, "name": "Ana"})))
        .await;
    assert_eq!(s, StatusCode::OK, "{me}");
    let (s, v) = c
        .send("PATCH", "/deployment", Some(json!({"mode": "just_me"})))
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let (s, be) = c
        .send(
            "POST",
            "/backends",
            Some(json!({"name": "Echo", "kind": "echo", "models": ["echo"], "default_model": "echo"})),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{be}");
    let (s, t) = c
        .send("POST", "/threads", Some(json!({"text": "Tidy the README"})))
        .await;
    assert_eq!(s, StatusCode::OK, "{t}");
    let space = t["thread"]["space"].as_str().unwrap().to_string();
    let id = t["thread"]["id"].as_str().unwrap().to_string();
    let path = format!("/s/{space}/threads/{id}/messages");
    let bodies = |v: &Value| -> Vec<String> {
        v["messages"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["body"].as_str().unwrap().to_string())
            .collect()
    };

    let msg = json!({"text": "Also log each retry", "client_id": "c-1"});
    let (s, first) = c.send("POST", &path, Some(msg.clone())).await;
    assert_eq!(s, StatusCode::OK, "{first}");
    let (s, again) = c.send("POST", &path, Some(msg)).await;
    assert_eq!(s, StatusCode::OK, "{again}");
    assert_eq!(bodies(&again), ["Tidy the README", "Also log each retry"]);
    let mine = &again["messages"][1];
    assert_eq!(mine["client_id"], "c-1");
    assert_eq!(mine["id"], first["messages"][1]["id"]);

    let (s, v) = c
        .send(
            "POST",
            &path,
            Some(json!({"text": "Also log each retry", "client_id": "c-2"})),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let (s, v) = c
        .send("POST", &path, Some(json!({"text": "Also log each retry"})))
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(bodies(&v).len(), 4);

    let long = "x".repeat(65);
    let (s, v) = c
        .send(
            "POST",
            &path,
            Some(json!({"text": "Hi", "client_id": long})),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");

    // The thread is gone: the client gets an answer, not a lost call.
    let (s, _) = c
        .send(
            "POST",
            &format!("/s/{space}/threads/th-none/messages"),
            Some(json!({"text": "Hi", "client_id": "c-3"})),
        )
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND);

    node.stop().await;
}

/// The theme is a setting of each person: the system setting until the
/// person picks light or dark, kept on the server, not shared with others.
#[tokio::test(flavor = "multi_thread")]
async fn the_theme_is_kept_per_person() {
    let tmp = TempDir::new().unwrap();
    let node = start(&tmp).await;
    let base = format!("http://{}", node.http());
    let mut ana = Client {
        http: reqwest::Client::new(),
        base: base.clone(),
        cookie: None,
    };
    let (code, _) = node.app().new_claim(true).await.unwrap();
    let (s, me) = ana
        .send("POST", "/claim", Some(json!({"code": code, "name": "Ana"})))
        .await;
    assert_eq!(s, StatusCode::OK, "{me}");
    assert_eq!(me["theme"], "system");

    let (s, p) = ana
        .send("PATCH", "/me", Some(json!({"theme": "dark"})))
        .await;
    assert_eq!(s, StatusCode::OK, "{p}");
    assert_eq!(p["theme"], "dark");
    let (_, info) = ana.send("GET", "/me", None).await;
    assert_eq!(info["person"]["theme"], "dark");
    assert_eq!(info["person"]["name"], "Ana", "other fields stay");

    let (s, _) = ana
        .send("PATCH", "/me", Some(json!({"theme": "sepia"})))
        .await;
    assert!(s.is_client_error(), "an unknown theme is refused: {s}");

    let (_, inv) = ana.send("POST", "/invites", None).await;
    let mut ben = Client {
        http: reqwest::Client::new(),
        base,
        cookie: None,
    };
    let (s, b) = ben
        .send(
            "POST",
            "/claim",
            Some(json!({"code": inv["code"], "name": "Ben"})),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["theme"], "system", "Ana's choice is hers only");

    node.stop().await;
}

/// The real Inbox and outbox do what the notifications count on. The fake of
/// `ether-notifications` passes the same checks there.
#[tokio::test]
async fn the_inbox_keeps_the_contract_of_the_notifications() {
    let core = core("api-inbox").await;
    let owner = person(&core, "Ana", true).await;
    let member = person(&core, "Ben", false).await;
    let effect = |run: &str, person: Option<&str>| {
        let pr = OpenPr {
            host: GitHost::Github,
            acts_as: ActsAs::Owner {
                person: owner.id.clone(),
            },
            repo: "team/app".into(),
            branch: format!("ether/{run}"),
            base: "main".into(),
            title: "A change".into(),
            body: String::new(),
            run: run.into(),
            thread: "t1".into(),
            worker: "Assistant".into(),
            project: None,
            agent: None,
            person: person.map(String::from),
            team: None,
            work_item: None,
            source: None,
        };
        open_pr(&pr, DEFAULT_SPACE, 1)
    };
    let write = |cmd: Cmd| {
        let spaces = core.spaces.clone();
        async move {
            spaces.write(DEFAULT_SPACE, cmd).await.unwrap();
        }
    };
    let world = InboxWorld {
        space: DEFAULT_SPACE,
        owner: &owner,
        member: &member,
        ask_pr: &|run, person| {
            Box::pin(write(Cmd::Batch {
                cmds: vec![],
                effects: vec![effect(run, person)],
            }))
        },
        open_pr: &|run| {
            Box::pin(write(Cmd::OutboxDone {
                key: effect(run, None).key,
                result: Value::Null,
                now: 2,
            }))
        },
    };
    let inbox = ether::notifications::Inbox(core.clone());
    inbox_contract(&inbox, world).await;
}
