//! "Create the GitHub App" (GitHub's App manifest flow) against a fake
//! GitHub: the form that the browser posts, the way back with the code, the
//! installation, and each refusal. No real GitHub.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use aws_lc_rs::encoding::AsDer;
use aws_lc_rs::rsa::{KeyPair, KeySize};
use axum::Router;
use axum::extract::{Json, Path as UrlPath, State};
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use data_encoding::{BASE64, BASE64URL_NOPAD};
use ether::Node;
use ether::runner::git_conn;
use ether_config::config::{NetworkKind, NodeConfig};
use ether_data::model::DEPLOYMENT;
use ether_data::types::{ActsAs, GitConn, GitHost, GithubAppStep, Person};
use ether_data::util::sha256_hex;
use ether_git::hosts::GitHosts;
use ether_mesh::node_id;
use ether_trust::{CertBody, ManualWall, Membership, OwnerKey, Spaces, TrustRoot};
use reqwest::StatusCode;
use serde_json::{Value, json};
use tempfile::TempDir;

const T0: u64 = 1_800_000_000;
const CLIENT_SECRET: &str = "the-client-secret";
const HOOK_SECRET: &str = "the-webhook-secret";

// ---- The fake GitHub ----

struct Fake {
    pem: String,
    /// The codes that work, each one time.
    codes: Vec<String>,
    /// The calls for a code: (code, had an Authorization header).
    asked: Vec<(String, bool)>,
    /// The installations of the app `77`.
    on: HashMap<u64, String>,
    /// The answer to a code, in place of the app.
    odd: Option<(StatusCode, Value)>,
}

type FakeS = Arc<Mutex<Fake>>;

fn app_of(h: &HeaderMap) -> String {
    let jwt = h["authorization"].to_str().unwrap();
    let claims = jwt.split('.').nth(1).unwrap();
    let claims = BASE64URL_NOPAD.decode(claims.as_bytes()).unwrap();
    serde_json::from_slice::<Value>(&claims).unwrap()["iss"].to_string()
}

fn github(state: FakeS) -> Router {
    async fn convert(
        State(s): State<FakeS>,
        UrlPath(code): UrlPath<String>,
        h: HeaderMap,
    ) -> Response {
        let mut g = s.lock().unwrap();
        g.asked
            .push((code.clone(), h.contains_key("authorization")));
        if let Some((status, v)) = &g.odd {
            return (*status, Json(v.clone())).into_response();
        }
        let Some(i) = g.codes.iter().position(|c| *c == code) else {
            let v = json!({"message": "Not Found"});
            return (StatusCode::NOT_FOUND, Json(v)).into_response();
        };
        g.codes.remove(i);
        let app = json!({"id": 77, "slug": "ether-1a2b", "client_id": "Iv77",
            "client_secret": CLIENT_SECRET, "webhook_secret": HOOK_SECRET, "pem": g.pem,
            "html_url": "https://elsewhere.example/apps/ether-1a2b"});
        (StatusCode::CREATED, Json(app)).into_response()
    }
    async fn app(h: HeaderMap) -> Json<Value> {
        assert_eq!(app_of(&h), "77");
        Json(json!({"slug": "ether-1a2b", "client_id": "Iv77"}))
    }
    async fn one(State(s): State<FakeS>, UrlPath(id): UrlPath<u64>, h: HeaderMap) -> Response {
        assert_eq!(app_of(&h), "77");
        match s.lock().unwrap().on.get(&id) {
            Some(o) => Json(json!({"id": id, "account": {"login": o}})).into_response(),
            None => (StatusCode::NOT_FOUND, Json(json!({"message": "Not Found"}))).into_response(),
        }
    }
    async fn mint(UrlPath(id): UrlPath<u64>) -> Json<Value> {
        Json(json!({"token": format!("ghs_{id}"), "expires_at": "2100-01-01T00:00:00Z"}))
    }
    Router::new()
        .route("/app-manifests/{code}/conversions", post(convert))
        .route("/app", get(app))
        .route("/app/installations/{id}", get(one))
        .route("/app/installations/{id}/access_tokens", post(mint))
        .with_state(state)
}

// ---- The node and its browsers ----

struct Browser {
    http: reqwest::Client,
    base: String,
    cookie: Option<String>,
    /// All that the node answered, for the check that no secret leaves it.
    seen: String,
}

impl Browser {
    async fn send(&mut self, req: reqwest::RequestBuilder) -> (StatusCode, Option<String>, Value) {
        let req = match &self.cookie {
            Some(c) => req.header("cookie", c),
            None => req,
        };
        let resp = req.send().await.unwrap();
        self.seen += &format!("{:?}", resp.headers());
        if let Some(c) = resp.headers().get("set-cookie") {
            self.cookie = Some(c.to_str().unwrap().split(';').next().unwrap().into());
        }
        let to = resp
            .headers()
            .get("location")
            .map(|l| l.to_str().unwrap().to_string());
        let status = resp.status();
        let text = resp.text().await.unwrap();
        self.seen += &text;
        (
            status,
            to,
            serde_json::from_str(&text).unwrap_or(Value::Null),
        )
    }

    async fn api(&mut self, method: &str, path: &str, body: Value) -> (StatusCode, Value) {
        let url = format!("{}/api/v1{path}", self.base);
        let mut req = self.http.request(method.parse().unwrap(), url);
        if !body.is_null() {
            req = req.json(&body);
        }
        let (s, _, v) = self.send(req).await;
        (s, v)
    }

    async fn ok(&mut self, method: &str, path: &str, body: Value) -> Value {
        let (s, v) = self.api(method, path, body).await;
        assert!(s.is_success(), "{method} {path}: {s} {v}");
        v
    }

    /// Follows a link of GitHub back to Ether, and gives where Ether sends
    /// the browser.
    async fn back(&mut self, path: &str) -> String {
        let req = self
            .http
            .get(format!("{}/api/v1/git/github-app/{path}", self.base));
        // As a browser that comes from another site.
        let (s, to, _) = self.send(req.header("sec-fetch-site", "cross-site")).await;
        assert_eq!(s, StatusCode::SEE_OTHER);
        to.unwrap()
    }

    /// Starts to make an app and gives the `state` of the form.
    async fn start(&mut self, body: Value) -> String {
        let form = self.ok("POST", "/git/github-app", body).await;
        state_of(form["action"].as_str().unwrap())
    }
}

fn state_of(url: &str) -> String {
    let (_, s) = url.split_once("state=").expect("a state");
    assert_eq!(s.len(), 64, "32 random bytes");
    s.to_string()
}

struct World {
    _tmp: TempDir,
    node: Node,
    fake: FakeS,
    hub: String,
    /// Ana is an owner of the deployment, Ben is a member.
    ana: Browser,
    ben: Browser,
    ana_id: String,
}

async fn world() -> World {
    let key = KeyPair::generate(KeySize::Rsa2048).unwrap();
    let pem = format!(
        "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
        BASE64.encode(key.as_der().unwrap().as_ref())
    );
    let fake = Arc::new(Mutex::new(Fake {
        pem,
        codes: vec!["code-1".into(), "code-2".into()],
        asked: Vec::new(),
        on: HashMap::from([(11, "acme".into()), (12, "Globex".into())]),
        odd: None,
    }));
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let hub = format!("http://{}", l.local_addr().unwrap());
    let router = github(fake.clone());
    tokio::spawn(async move { axum::serve(l, router).await.unwrap() });

    let tmp = TempDir::new().unwrap();
    let owner = OwnerKey::generate();
    let trust = TrustRoot {
        deployment: "dep-1".into(),
        owners: vec![owner.id()],
    };
    let dir = tmp.path().join("node-1");
    let id = node_id(&dir).unwrap().to_string();
    let member = Membership {
        trust,
        cert: owner.certify(&CertBody::new("dep-1", &id, "node-1", Spaces::All, T0)),
    };
    let mut cfg = NodeConfig::new(
        tmp.path().join("referee"),
        vec!["default".into()],
        NetworkKind::Direct,
    );
    cfg.http = "127.0.0.1:0".into();
    cfg.slots = 0;
    cfg.git_hosts = GitHosts {
        github_api: Some(hub.clone()),
        github_git: Some(hub.clone()),
        ..Default::default()
    };
    let node = Node::start(&dir, &cfg, Some(member), ManualWall::new(T0))
        .await
        .expect("node starts");
    let browser = || Browser {
        http: reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap(),
        base: format!("http://{}", node.http()),
        cookie: None,
        seen: String::new(),
    };
    let (mut ana, mut ben) = (browser(), browser());
    let (code, _) = node.app().new_claim(true).await.unwrap();
    let a = ana
        .ok("POST", "/claim", json!({"code": code, "name": "Ana"}))
        .await;
    let inv = ana.ok("POST", "/invites", Value::Null).await;
    ben.ok(
        "POST",
        "/claim",
        json!({"code": inv["code"], "name": "Ben"}),
    )
    .await;
    World {
        _tmp: tmp,
        ana_id: a["id"].as_str().unwrap().into(),
        node,
        fake,
        hub,
        ana,
        ben,
    }
}

impl World {
    async fn conns(&self) -> Vec<GitConn> {
        let spaces = &self.node.app().spaces;
        spaces.list::<GitConn>(DEPLOYMENT, None).await.unwrap()
    }

    /// The codes that Ether asked GitHub to change.
    fn asked(&self) -> usize {
        self.fake.lock().unwrap().asked.len()
    }

    fn note(&self, to: &str) -> String {
        let base = &self.node.app().base_url;
        let rest = to.strip_prefix(base.as_str()).expect(to);
        rest.to_string()
    }

    /// Makes an app and gives the `state` of its installation.
    async fn made(&mut self) -> String {
        let state = self.ana.start(json!({})).await;
        let to = self
            .ana
            .back(&format!("created?code=code-1&state={state}"))
            .await;
        state_of(&to)
    }
}

fn settings(code: &str) -> String {
    format!("/settings/shared-git?github_app={code}")
}

#[tokio::test(flavor = "multi_thread")]
async fn an_owner_makes_installs_and_uses_the_app() {
    let mut w = world().await;
    // The form of the browser: a personal account, and an organization.
    let form = w.ana.ok("POST", "/git/github-app", json!({})).await;
    let action = form["action"].as_str().unwrap();
    assert!(
        action.starts_with(&format!("{}/settings/apps/new?state=", w.hub)),
        "{action}"
    );
    let body = json!({"org": "acme", "first_run": true});
    let form = w.ana.ok("POST", "/git/github-app", body).await;
    let action = form["action"].as_str().unwrap();
    let at = format!("{}/organizations/acme/settings/apps/new?state=", w.hub);
    assert!(action.starts_with(&at), "{action}");
    let manifest: Value = serde_json::from_str(form["manifest"].as_str().unwrap()).unwrap();
    let base = w.node.app().base_url.clone();
    assert_eq!(
        manifest["redirect_url"],
        format!("{base}/api/v1/git/github-app/created")
    );
    let state = state_of(action);
    // The store has the hash of the state only.
    let steps = w
        .node
        .app()
        .spaces
        .list::<GithubAppStep>(DEPLOYMENT, None)
        .await
        .unwrap();
    assert!(steps.iter().any(|s| s.id == sha256_hex(&state)));
    assert!(!serde_json::to_string(&steps).unwrap().contains(&state));

    // Back with the code: Ether has the app and goes on to install it. The
    // page is on this Ether's GitHub, also when the answer names another.
    let to = w
        .ana
        .back(&format!("created?code=code-1&state={state}"))
        .await;
    let page = format!("{}/apps/ether-1a2b/installations/new?state=", w.hub);
    assert!(to.starts_with(&page), "{to}");
    assert_eq!(
        w.fake.lock().unwrap().asked,
        vec![("code-1".to_string(), false)]
    );
    let conn = w.conns().await.pop().unwrap();
    assert_eq!(conn.login, "ether-1a2b[bot]");
    assert_eq!(conn.owners, Some(vec![]));
    // It is on no account yet, so the setup list does not count it.
    let setup = w.ana.ok("GET", "/setup", Value::Null).await;
    assert_eq!(setup["has_git"], json!(false));

    // Installed: Ether asks GitHub whose installation it is.
    let state = state_of(&to);
    let to = w
        .ana
        .back(&format!(
            "installed?installation_id=11&setup_action=install&state={state}"
        ))
        .await;
    assert_eq!(w.note(&to), "/?github_app=installed");
    let list = w.ana.ok("GET", "/git", Value::Null).await;
    assert_eq!(
        list[0]["owners"],
        json!([{"name": "acme", "installation": 11}])
    );
    assert_eq!(list[0]["installation_id"], json!(11));
    let setup = w.ana.ok("GET", "/setup", Value::Null).await;
    assert_eq!(setup["has_git"], json!(true));

    // An agent uses it, with the key that came with the code.
    let agent = ActsAs::Agent {
        agent: "ag-1".into(),
    };
    let app = w.node.app();
    let (_, token, _) = git_conn(app, GitHost::Github, &agent, Some("acme/app"))
        .await
        .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(token, "ghs_11");

    // Ether keeps all three secrets, and the browser saw none of them.
    let pem = w.fake.lock().unwrap().pem.trim().to_string();
    assert_eq!(app.secret(&conn.id).await.unwrap().as_ref(), Some(&pem));
    let extra = format!("{}-app", conn.id);
    let kept = app.secret(&extra).await.unwrap().unwrap();
    assert!(kept.contains(CLIENT_SECRET) && kept.contains(HOOK_SECRET));
    for secret in [CLIENT_SECRET, HOOK_SECRET, "PRIVATE KEY", &pem[40..80]] {
        assert!(!w.ana.seen.contains(secret), "the browser saw {secret}");
    }

    // Remove takes the secrets too.
    let path = format!("/git/{}", conn.id);
    w.ana.ok("DELETE", &path, Value::Null).await;
    let app = w.node.app();
    assert_eq!(app.secret(&conn.id).await.unwrap(), None);
    assert_eq!(app.secret(&extra).await.unwrap(), None);
}

#[tokio::test(flavor = "multi_thread")]
async fn only_an_owner_starts_and_only_at_the_address_of_this_ether() {
    let mut w = world().await;
    let (s, _) = w.ben.api("POST", "/git/github-app", json!({})).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let mut nobody = Browser {
        http: w.ana.http.clone(),
        base: w.ana.base.clone(),
        cookie: None,
        seen: String::new(),
    };
    let (s, _) = nobody.api("POST", "/git/github-app", json!({})).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    // A path in the name of the organization.
    let odd = json!({"org": "../settings"});
    let (s, _) = w.ana.api("POST", "/git/github-app", odd).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    // At another address the cookie would not come back.
    let req = w
        .ana
        .http
        .post(format!("{}/api/v1/git/github-app", w.ana.base))
        .header("origin", "http://ether.other.example")
        .json(&json!({}));
    let (s, _, v) = w.ana.send(req).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let base = w.node.app().base_url.clone();
    assert!(v["message"].as_str().unwrap().contains(&base), "{v}");
    // The page to install an app: owners only, and only of an app.
    let (s, _) = w
        .ben
        .api("POST", "/git/github-app/git-1/install", json!({}))
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let (s, _) = w
        .ana
        .api("POST", "/git/github-app/git-1/install", json!({}))
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_state_works_one_time_in_one_session_for_an_hour() {
    let mut w = world().await;
    // No state, a strange one, and one of the other step.
    for q in ["code=code-1", "code=code-1&state=", "code=code-1&state=abc"] {
        let to = w.ana.back(&format!("created?{q}")).await;
        assert_eq!(w.note(&to), settings("old"), "{q}");
    }
    let state = w.ana.start(json!({})).await;
    let to = w
        .ana
        .back(&format!("installed?installation_id=11&state={state}"))
        .await;
    assert_eq!(w.note(&to), settings("old"));

    // Another person, another session of the same owner, and nobody.
    let path = format!("created?code=code-1&state={state}");
    let to = w.ben.back(&path).await;
    assert_eq!(w.note(&to), settings("other_session"));
    let mine = w.ana.cookie.take();
    let to = w.ana.back(&path).await;
    assert_eq!(w.note(&to), settings("other_session"));
    let (code, _) = w.node.app().new_claim(true).await.unwrap();
    let claim = json!({"code": code, "name": ""});
    let p = w.ana.ok("POST", "/claim", claim).await;
    assert_eq!(p["id"], json!(w.ana_id));
    let to = w.ana.back(&path).await;
    assert_eq!(w.note(&to), settings("other_session"));
    // None of them took the code or used the state up.
    assert_eq!(w.asked(), 0);
    w.ana.cookie = mine;
    let to = w.ana.back(&path).await;
    assert!(to.contains("/installations/new"), "{to}");
    assert_eq!(w.asked(), 1);

    // A second time, also with a code that works.
    let to = w
        .ana
        .back(&format!("created?code=code-2&state={state}"))
        .await;
    assert_eq!(w.note(&to), settings("used"));
    assert_eq!((w.asked(), w.conns().await.len()), (1, 1));

    // After its hour.
    let state = w.ana.start(json!({})).await;
    let app = w.node.app();
    let id = sha256_hex(&state);
    app.spaces
        .patch::<GithubAppStep>(DEPLOYMENT, &id, json!({"expires": 1}))
        .await
        .unwrap();
    let to = w
        .ana
        .back(&format!("created?code=code-2&state={state}"))
        .await;
    assert_eq!(w.note(&to), settings("old"));
    assert_eq!(w.asked(), 1);
    // The next start takes the old one out of the store.
    w.ana.start(json!({})).await;
    let app = w.node.app();
    let gone = app.spaces.get::<GithubAppStep>(DEPLOYMENT, &id).await;
    assert!(gone.unwrap().is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn two_answers_at_once_make_one_app() {
    let mut w = world().await;
    let state = w.ana.start(json!({})).await;
    let mut twin = Browser {
        http: w.ana.http.clone(),
        base: w.ana.base.clone(),
        cookie: w.ana.cookie.clone(),
        seen: String::new(),
    };
    let one = format!("created?code=code-1&state={state}");
    let two = format!("created?code=code-2&state={state}");
    let (a, b) = tokio::join!(w.ana.back(&one), twin.back(&two));
    let used = [&a, &b]
        .iter()
        .filter(|t| t.ends_with("github_app=used"))
        .count();
    assert_eq!(used, 1, "{a} {b}");
    assert_eq!((w.asked(), w.conns().await.len()), (1, 1));
}

#[tokio::test(flavor = "multi_thread")]
async fn who_is_no_longer_an_owner_finishes_nothing() {
    let mut w = world().await;
    let install = w.made().await;
    let create = w.ana.start(json!({})).await;
    let app = w.node.app();
    app.spaces
        .patch::<Person>(DEPLOYMENT, &w.ana_id, json!({"owner": false}))
        .await
        .unwrap();
    let to = w
        .ana
        .back(&format!("created?code=code-2&state={create}"))
        .await;
    assert_eq!(w.note(&to), settings("not_owner"));
    let to = w
        .ana
        .back(&format!("installed?installation_id=11&state={install}"))
        .await;
    assert_eq!(w.note(&to), settings("not_owner"));
    assert_eq!(w.asked(), 1);
    let conns = w.conns().await;
    assert_eq!(conns.len(), 1);
    assert_eq!(conns[0].owners, Some(vec![]));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_answer_of_github_that_is_not_an_app_connects_nothing() {
    let mut w = world().await;
    let pem = w.fake.lock().unwrap().pem.clone();
    let app = json!({"id": 77, "slug": "ether-1a2b", "pem": pem});
    let with = |k: &str, v: Value| {
        let mut a = app.clone();
        a[k] = v;
        (StatusCode::CREATED, a)
    };
    let odd = [
        (
            StatusCode::UNPROCESSABLE_ENTITY,
            json!({"message": "spammed"}),
        ),
        (StatusCode::CREATED, json!({"id": 77})),
        with("slug", json!("../../x")),
        with("pem", json!("no key")),
    ];
    for o in odd {
        w.fake.lock().unwrap().odd = Some(o.clone());
        let state = w.ana.start(json!({})).await;
        let to = w
            .ana
            .back(&format!("created?code=code-1&state={state}"))
            .await;
        assert_eq!(w.note(&to), settings("github"), "{o:?}");
    }
    w.fake.lock().unwrap().odd = None;
    // A code that GitHub does not know (its hour is over).
    let state = w.ana.start(json!({"first_run": true})).await;
    let to = w
        .ana
        .back(&format!("created?code=code-9&state={state}"))
        .await;
    assert_eq!(w.note(&to), "/?github_app=github");
    // A code that would change the path of the call does not go out, and no
    // code at all.
    let before = w.asked();
    for q in ["code=..%2F..%2Fapp&", ""] {
        let state = w.ana.start(json!({})).await;
        let to = w.ana.back(&format!("created?{q}state={state}")).await;
        assert_eq!(w.note(&to), settings("github"), "{q}");
    }
    assert_eq!(w.asked(), before);
    assert!(w.conns().await.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn an_installation_counts_only_when_github_says_so() {
    let mut w = world().await;
    let state = w.made().await;
    // Installed from GitHub's own pages: no state, so nothing changes.
    let to = w
        .ana
        .back("installed?installation_id=11&setup_action=install")
        .await;
    assert_eq!(w.note(&to), settings("refresh"));
    assert_eq!(w.conns().await[0].owners, Some(vec![]));
    // A number that is not an installation of the app.
    let to = w
        .ana
        .back(&format!("installed?installation_id=99&state={state}"))
        .await;
    assert_eq!(w.note(&to), settings("github"));
    assert_eq!(w.conns().await[0].owners, Some(vec![]));

    // The connection has a way to try again.
    let id = w.conns().await[0].id.clone();
    let path = format!("/git/github-app/{id}/install");
    let page = w.ana.ok("POST", &path, json!({})).await;
    let state = state_of(page["url"].as_str().unwrap());
    // Not an owner of the organization: GitHub asks one.
    let to = w
        .ana
        .back(&format!("installed?setup_action=request&state={state}"))
        .await;
    assert_eq!(w.note(&to), settings("asked"));
    assert_eq!(w.conns().await[0].owners, Some(vec![]));

    // Two accounts, one after the other: both stay, each one time.
    for (n, owner) in [(11, 1), (12, 2), (11, 2)] {
        let page = w.ana.ok("POST", &path, json!({})).await;
        let state = state_of(page["url"].as_str().unwrap());
        let to = w
            .ana
            .back(&format!("installed?installation_id={n}&state={state}"))
            .await;
        assert_eq!(w.note(&to), settings("installed"));
        assert_eq!(w.conns().await[0].owners.as_ref().unwrap().len(), owner);
    }

    // The connection was removed while the owner was on GitHub.
    let page = w.ana.ok("POST", &path, json!({})).await;
    let state = state_of(page["url"].as_str().unwrap());
    w.ana.ok("DELETE", &format!("/git/{id}"), Value::Null).await;
    let to = w
        .ana
        .back(&format!("installed?installation_id=11&state={state}"))
        .await;
    assert_eq!(w.note(&to), settings("old"));
    assert!(w.conns().await.is_empty());
}
