//! The Inbox items of what a person must correct (see `ether::problems`):
//! who sees one, that it comes once, and that it closes by itself. A fake
//! GitHub takes only the tokens that the test did not end.

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::extract::{Json, State};
use axum::http::{HeaderMap, StatusCode as Status};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use ether::Node;
use ether::app::App;
use ether::problems::reconcile;
use ether_data::model::DEPLOYMENT;
use ether_data::types::{ActsAs, Agent, GitHost, InboxItem, Person};
use ether_git::hosts::{GitHosts, Host};
use ether_identity::refusals::Ear;
use ether_mesh::node_id;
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
    async fn send(&mut self, method: &str, path: &str, body: Value) -> (StatusCode, Value) {
        let url = format!("{}/api/v1{path}", self.base);
        let mut req = self.http.request(method.parse().unwrap(), url);
        if let Some(c) = &self.cookie {
            req = req.header("cookie", c);
        }
        let resp = req.json(&body).send().await.unwrap();
        if let Some(c) = resp.headers().get("set-cookie") {
            let c = c.to_str().unwrap();
            self.cookie = Some(c.split(';').next().unwrap().to_string());
        }
        let status = resp.status();
        let text = resp.text().await.unwrap();
        (status, serde_json::from_str(&text).unwrap_or(Value::Null))
    }

    async fn ok(&mut self, method: &str, path: &str, body: Value) -> Value {
        let (s, v) = self.send(method, path, body).await;
        assert!(s.is_success(), "{method} {path}: {s} {v}");
        v
    }

    /// The open problems that this person sees: (cause, subject).
    async fn problems(&mut self) -> Vec<(String, String)> {
        let mut out: Vec<_> = self.items().await.iter().map(about).collect();
        out.sort();
        out
    }

    async fn items(&mut self) -> Vec<Value> {
        let all = self.ok("GET", "/inbox", Value::Null).await;
        let mut all = all.as_array().unwrap().clone();
        all.retain(|i| i["about"].is_object() && i["resolved"].is_null());
        all
    }
}

fn about(i: &Value) -> (String, String) {
    let s = |k: &str| i["about"][k].as_str().unwrap().to_string();
    (s("cause"), s("subject"))
}

/// The tokens that the fake GitHub no longer takes.
type Ended = Arc<Mutex<HashSet<String>>>;

fn github(ended: Ended) -> Router {
    /// `tok-ben-1` is a token of `ben`.
    fn who(ended: &Ended, h: &HeaderMap) -> Result<String, Response> {
        let t = h["authorization"].to_str().unwrap();
        let t = t.split(' ').next_back().unwrap().to_string();
        if ended.lock().unwrap().contains(&t) {
            let no = Json(json!({"message": "Bad credentials"}));
            return Err((Status::UNAUTHORIZED, no).into_response());
        }
        Ok(t.split('-').nth(1).unwrap_or_default().to_string())
    }
    async fn user(State(e): State<Ended>, h: HeaderMap) -> Response {
        match who(&e, &h) {
            Ok(login) => Json(json!({"login": login})).into_response(),
            Err(r) => r,
        }
    }
    async fn repos(State(e): State<Ended>, h: HeaderMap) -> Response {
        match who(&e, &h) {
            Ok(login) => Json(json!([{"full_name": format!("{login}/app"),
                "default_branch": "main", "private": true}]))
            .into_response(),
            Err(r) => r,
        }
    }
    Router::new()
        .route("/user", get(user))
        .route("/user/repos", get(repos))
        .with_state(ended)
}

struct World {
    _tmp: TempDir,
    node: Node,
    ended: Ended,
    /// Ana and Cleo are owners, Ben is a member.
    ana: Client,
    ben: Client,
    cleo: Client,
    ids: [String; 3],
}

impl World {
    async fn new() -> World {
        let ended = Ended::default();
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let hub = format!("http://{}", l.local_addr().unwrap());
        let router = github(ended.clone());
        tokio::spawn(async move { axum::serve(l, router).await.unwrap() });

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
        cfg.git_hosts = GitHosts {
            github_api: Some(hub.clone()),
            github_git: Some(hub),
            ..Default::default()
        };
        let node = Node::start(&dir, &cfg, Some(member), ManualWall::new(T0))
            .await
            .expect("node starts");
        let client = || Client {
            http: reqwest::Client::new(),
            base: format!("http://{}", node.http()),
            cookie: None,
        };
        let (mut ana, mut ben, mut cleo) = (client(), client(), client());
        let (code, _) = node.app().new_claim(true).await.unwrap();
        let a = ana
            .ok("POST", "/claim", json!({"code": code, "name": "Ana"}))
            .await;
        let mut ids = vec![a["id"].as_str().unwrap().to_string()];
        for (c, name) in [(&mut ben, "Ben"), (&mut cleo, "Cleo")] {
            let inv = ana.ok("POST", "/invites", json!({})).await;
            let body = json!({"code": inv["code"], "name": name});
            let p = c.ok("POST", "/claim", body).await;
            ids.push(p["id"].as_str().unwrap().to_string());
        }
        let w = World {
            _tmp: tmp,
            node,
            ended,
            ana,
            ben,
            cleo,
            ids: ids.try_into().unwrap(),
        };
        w.set_owner(2, true).await;
        w
    }

    /// The API makes only the first person an owner (or Entra groups do).
    async fn set_owner(&self, person: usize, owner: bool) {
        let patch = json!({"owner": owner});
        let spaces = &self.app().spaces;
        spaces
            .patch::<Person>(DEPLOYMENT, &self.ids[person], patch)
            .await
            .unwrap();
    }

    fn app(&self) -> &App {
        self.node.app()
    }

    fn end(&self, token: &str) {
        self.ended.lock().unwrap().insert(token.into());
    }

    /// A call to GitHub as `person`, as a run does it.
    async fn call(&self, person: usize) {
        let who = ActsAs::Owner {
            person: self.ids[person].clone(),
        };
        if let Ok((_, _, Host::Github(gh))) = ether_identity::connections::git_conn(
            &self.app().credentials,
            GitHost::Github,
            &who,
            None,
        )
        .await
        {
            let _ = gh.login().await;
        }
    }

    /// The node keeps what it heard and looks for problems, now.
    async fn look(&self) {
        ether_identity::refusals::keep(self.app(), &self.app().problems)
            .await
            .unwrap();
        reconcile(self.app()).await.unwrap();
    }

    async fn agent(&mut self) -> Agent {
        let be = json!({"name": "Model", "kind": "openai_compatible",
            "base_url": "http://127.0.0.1:9/v1", "default_model": "m", "models": ["m"]});
        let be = self.ana.ok("POST", "/backends", be).await;
        let a = json!({"name": "Forge", "backend": be["id"], "projects": [], "budget_cents": 1000});
        let a = self.ana.ok("POST", "/agents", a).await;
        serde_json::from_value(a).unwrap()
    }
}

fn one(cause: &str, subject: &str) -> Vec<(String, String)> {
    vec![(cause.into(), subject.into())]
}

#[tokio::test(flavor = "multi_thread")]
async fn a_personal_connection_is_a_problem_of_its_person_only() {
    let mut w = World::new().await;
    let c = json!({"host": "github", "token": "tok-ben-1", "personal": true});
    let c = w.ben.ok("POST", "/git", c).await;
    let id = c["id"].as_str().unwrap().to_string();
    w.call(1).await;
    w.look().await;
    assert!(w.ben.problems().await.is_empty(), "GitHub takes the token");

    w.end("tok-ben-1");
    w.call(1).await;
    w.look().await;
    // Again: still one item.
    w.call(1).await;
    w.look().await;
    assert_eq!(w.ben.problems().await, one("git_connection", &id));
    assert!(w.ana.problems().await.is_empty(), "an owner cannot act");
    assert!(w.cleo.problems().await.is_empty());

    // Another person cannot answer it, and does not learn that it is there.
    let item = w.ben.items().await.remove(0);
    let path = format!(
        "/s/{}/inbox/{}",
        item["space"].as_str().unwrap(),
        item["id"].as_str().unwrap()
    );
    let (s, _) = w.ana.send("POST", &path, json!({})).await;
    assert_eq!(s, StatusCode::NOT_FOUND);

    // A new token of the same account: the same connection, and no problem.
    let c = json!({"host": "github", "token": "tok-ben-2", "personal": true});
    let c = w.ben.ok("POST", "/git", c).await;
    assert_eq!(c["id"], *id);
    w.look().await;
    assert!(w.ben.problems().await.is_empty());
    let list = w.ben.ok("GET", "/git", Value::Null).await;
    assert_eq!(list.as_array().unwrap().len(), 1);

    // Refused again: a new item.
    w.end("tok-ben-2");
    w.call(1).await;
    w.look().await;
    let again = w.ben.items().await;
    assert_eq!(again.len(), 1);
    assert_ne!(again[0]["id"], item["id"]);

    // The connection is removed: no problem is left.
    w.ben.ok("DELETE", &format!("/git/{id}"), Value::Null).await;
    w.look().await;
    assert!(w.ben.problems().await.is_empty());
    w.node.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_shared_connection_is_a_problem_of_each_owner() {
    let mut w = World::new().await;
    let c = json!({"host": "github", "token": "tok-bot-1"});
    let c = w.ana.ok("POST", "/git", c).await;
    let id = c["id"].as_str().unwrap().to_string();
    w.end("tok-bot-1");
    w.call(0).await;
    w.look().await;
    let want = one("git_connection", &id);
    assert_eq!(w.ana.problems().await, want);
    assert_eq!(w.cleo.problems().await, want);
    assert!(w.ben.problems().await.is_empty(), "a member cannot act");

    // Ana puts hers away: Cleo still has hers, and it does not come back.
    let item = w.ana.items().await.remove(0);
    let path = format!(
        "/s/{}/inbox/{}",
        item["space"].as_str().unwrap(),
        item["id"].as_str().unwrap()
    );
    w.ana.ok("POST", &path, json!({})).await;
    w.look().await;
    assert!(w.ana.problems().await.is_empty());
    assert_eq!(w.cleo.problems().await, want);

    // Cleo is no longer an owner; Ben is one now.
    w.set_owner(2, false).await;
    w.set_owner(1, true).await;
    w.look().await;
    assert!(w.cleo.problems().await.is_empty());
    assert_eq!(w.ben.problems().await, want);

    // GitHub takes the token again (its answer was about something else).
    w.ended.lock().unwrap().clear();
    w.call(0).await;
    w.look().await;
    assert!(w.ben.problems().await.is_empty());
    w.node.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_key_goes_to_the_model_whose_key_was_refused() {
    let mut w = World::new().await;
    let key = |name: &str, k: &str| {
        json!({"name": name, "kind": "anthropic", "secret": k, "default_model": "m",
            "models": ["m"], "personal": true})
    };
    let old = w.ben.ok("POST", "/backends", key("Claude", "k-1")).await;
    let id = old["id"].as_str().unwrap().to_string();
    // A second key while the first one works is a second model.
    let two = w.ben.ok("POST", "/backends", key("Claude", "k-2")).await;
    assert_ne!(two["id"], *id);

    Ear::new(&w.app().problems, &id).status(403);
    w.look().await;
    assert!(w.ben.problems().await.is_empty(), "403 is not the key");
    Ear::new(&w.app().problems, &id).status(401);
    w.look().await;
    assert_eq!(w.ben.problems().await, one("model_sign_in", &id));
    assert!(w.ana.problems().await.is_empty());

    let new = w.ben.ok("POST", "/backends", key("Claude 3", "k-3")).await;
    assert_eq!(new["id"], *id);
    assert_eq!(w.app().secret(&id).await.unwrap().as_deref(), Some("k-3"));
    w.look().await;
    assert!(w.ben.problems().await.is_empty());
    w.node.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stopped_agent_is_a_problem_until_it_resumes() {
    let mut w = World::new().await;
    let a = w.agent().await;
    let path = format!("/agents/{}", a.id);
    w.ana.ok("PATCH", &path, json!({"stopped": true})).await;
    w.look().await;
    let want = one("agent_stopped", &a.id);
    assert_eq!(w.ana.problems().await, want);
    assert_eq!(w.cleo.problems().await, want);
    assert!(w.ben.problems().await.is_empty());

    // A node that stopped between the record of the problem and its items
    // leaves a record with no item: the next look makes the item.
    let item = w.ana.items().await.remove(0);
    let (space, id) = (item["space"].as_str(), item["id"].as_str());
    let spaces = &w.app().spaces;
    spaces
        .delete::<InboxItem>(space.unwrap(), id.unwrap())
        .await
        .unwrap();
    w.look().await;
    assert_eq!(w.ana.problems().await, want);

    w.cleo.ok("PATCH", &path, json!({"stopped": false})).await;
    w.look().await;
    assert!(w.ana.problems().await.is_empty());
    assert!(w.cleo.problems().await.is_empty());
    w.node.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_higher_budget_starts_the_agent_that_stopped_at_its_budget() {
    let mut w = World::new().await;
    let mut a = w.agent().await;
    a.spent_cents = 1000;
    a.stopped = true;
    w.app().spaces.put(&a.space.clone(), &a).await.unwrap();
    w.look().await;
    assert_eq!(w.ana.problems().await, one("budget_used", &a.id));
    let item = w.ana.items().await.remove(0);
    assert_eq!(item["kind"], "budget");
    assert_eq!(item["agent"], *a.id);
    assert!(w.ben.problems().await.is_empty());

    // Not enough: it stays stopped.
    let path = format!("/agents/{}", a.id);
    let v = w.ana.ok("PATCH", &path, json!({"budget_cents": 900})).await;
    assert_eq!(v["stopped"], true);
    let v = w
        .ana
        .ok("PATCH", &path, json!({"budget_cents": 2000}))
        .await;
    assert_eq!(v["stopped"], false);
    w.look().await;
    assert!(w.ana.problems().await.is_empty());
    assert!(w.cleo.problems().await.is_empty());

    // An agent that an owner stopped stays stopped with a higher budget.
    w.ana.ok("PATCH", &path, json!({"stopped": true})).await;
    let v = w
        .ana
        .ok("PATCH", &path, json!({"budget_cents": 3000}))
        .await;
    assert_eq!(v["stopped"], true);
    w.node.stop().await;
}
