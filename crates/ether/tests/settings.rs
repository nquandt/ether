//! What the Settings page reads and changes: personal logins and tokens are
//! their person's only (an owner too cannot see or change another person's),
//! the default model of any backend, a claim code checked before it is used,
//! the person's own name, and the setup checklist's model step in each mode.
//! The node has no run slots; personal logins are written straight to the
//! store, so the test needs no Pi and no GitHub.

use ether::Node;
use ether_data::model::DEPLOYMENT;
use ether_data::types::{ActsAs, Backend, BackendKind, GitAuth, GitConn, GitHost, GitOwner};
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
    fn new(base: &str) -> Self {
        Client {
            http: reqwest::Client::new(),
            base: base.into(),
            cookie: None,
        }
    }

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

    async fn ok(&mut self, method: &str, path: &str, body: Option<Value>) -> Value {
        let (s, v) = self.send(method, path, body).await;
        assert!(s.is_success(), "{method} {path}: {s} {v}");
        v
    }
}

async fn start(tmp: &TempDir) -> Node {
    start_with(tmp, None).await
}

/// A node that serves the web client from `web`.
async fn start_with(tmp: &TempDir, web: Option<std::path::PathBuf>) -> Node {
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
    cfg.web = web;
    Node::start(&dir, &cfg, Some(member), ManualWall::new(T0))
        .await
        .expect("node starts")
}

/// Ana claims the deployment (owner); Ben comes in with an invite.
async fn ana_and_ben(node: &Node) -> (Client, String, Client, String) {
    let base = format!("http://{}", node.http());
    let mut ana = Client::new(&base);
    let (code, _) = node.app().new_claim(true).await.unwrap();
    let a = ana
        .ok("POST", "/claim", Some(json!({"code": code, "name": "Ana"})))
        .await;
    let inv = ana.ok("POST", "/invites", None).await;
    let mut ben = Client::new(&base);
    let b = ben
        .ok(
            "POST",
            "/claim",
            Some(json!({"code": inv["code"], "name": "Ben"})),
        )
        .await;
    (
        ana,
        a["id"].as_str().unwrap().to_string(),
        ben,
        b["id"].as_str().unwrap().to_string(),
    )
}

fn personal(id: &str, kind: BackendKind, person: &str) -> Backend {
    Backend {
        version: 0,
        id: id.into(),
        name: "login".into(),
        kind,
        base_url: None,
        azure: None,
        catalog: Default::default(),
        models: vec!["m-1".into(), "m-2".into()],
        default_model: "m-1".into(),
        provider: Some("anthropic".into()),
        person: Some(person.into()),
        account: Some(format!("octo-{id}")),
        has_secret: true,
        created: 1,
    }
}

fn ids(v: &Value) -> Vec<String> {
    let mut out: Vec<String> = v
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x["id"].as_str().unwrap().to_string())
        .collect();
    out.sort();
    out
}

#[tokio::test(flavor = "multi_thread")]
async fn personal_logins_and_tokens_are_their_persons_only() {
    let tmp = TempDir::new().unwrap();
    let node = start(&tmp).await;
    let app = node.app().clone();
    let (mut ana, ana_id, mut ben, ben_id) = ana_and_ben(&node).await;

    // A shared model with two models; a login of each person.
    let shared = ana
        .ok(
            "POST",
            "/backends",
            Some(json!({"name": "Endpoint", "kind": "openai_compatible", "base_url": "http://127.0.0.1:9",
                        "models": ["big", "small"], "default_model": "big"})),
        )
        .await;
    let shared_id = shared["id"].as_str().unwrap().to_string();
    app.spaces
        .put(
            DEPLOYMENT,
            &personal("be-ana", BackendKind::GithubCopilot, &ana_id),
        )
        .await
        .unwrap();
    app.spaces
        .put(
            DEPLOYMENT,
            &personal("be-ben", BackendKind::PiLogin, &ben_id),
        )
        .await
        .unwrap();

    // Each person sees the shared model and their own login only.
    let list = ana.ok("GET", "/backends", None).await;
    assert_eq!(ids(&list), ["be-ana".to_string(), shared_id.clone()]);
    assert!(!list.to_string().contains("octo-be-ben"), "{list}");
    let list = ben.ok("GET", "/backends", None).await;
    assert_eq!(ids(&list), ["be-ben".to_string(), shared_id.clone()]);

    // The owner cannot change or remove another person's login.
    let (s, _) = ana
        .send(
            "PATCH",
            "/backends/be-ben",
            Some(json!({"default_model": "m-2"})),
        )
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let (s, _) = ana.send("DELETE", "/backends/be-ben", None).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    assert!(
        app.spaces
            .get::<Backend>(DEPLOYMENT, "be-ben")
            .await
            .unwrap()
            .is_some()
    );

    // The default model of any backend: a personal one by its person, a
    // shared one by an owner.
    let v = ben
        .ok(
            "PATCH",
            "/backends/be-ben",
            Some(json!({"default_model": "m-2"})),
        )
        .await;
    assert_eq!(v["default_model"], "m-2");
    let v = ana
        .ok(
            "PATCH",
            &format!("/backends/{shared_id}"),
            Some(json!({"default_model": "small"})),
        )
        .await;
    assert_eq!(v["default_model"], "small");
    let (s, _) = ben
        .send(
            "PATCH",
            &format!("/backends/{shared_id}"),
            Some(json!({"default_model": "big"})),
        )
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let (s, _) = ben
        .send("DELETE", &format!("/backends/{shared_id}"), None)
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN);

    // Git: Ben's own token is his only; a shared connection is the owner's
    // to remove.
    for (id, person) in [("git-ben", Some(ben_id.clone())), ("git-shared", None)] {
        app.spaces
            .put(
                DEPLOYMENT,
                &GitConn {
                    id: id.into(),
                    host: GitHost::Github,
                    auth: GitAuth::Pat,
                    login: format!("login-{id}"),
                    org: None,
                    person,
                    app_id: None,
                    installation_id: None,
                    account: None,
                    owners: None,
                    ended: false,
                    created: 1,
                },
            )
            .await
            .unwrap();
    }
    let list = ana.ok("GET", "/git", None).await;
    assert_eq!(ids(&list), ["git-shared"]);
    let list = ben.ok("GET", "/git", None).await;
    assert_eq!(ids(&list), ["git-ben", "git-shared"]);

    // Nobody lists repositories with another person's connection, and a
    // member not with the shared one.
    let (s, _) = ana.send("GET", "/git/git-ben/repos", None).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (s, _) = ben.send("GET", "/git/git-shared/repos", None).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let (s, _) = ana.send("DELETE", "/git/git-ben", None).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let (s, _) = ben.send("DELETE", "/git/git-shared", None).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let (s, _) = ben.send("DELETE", "/git/git-ben", None).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let list = ben.ok("GET", "/git", None).await;
    assert_eq!(ids(&list), ["git-shared"]);

    // With no connection of his own, Ben does not act with the shared one;
    // the owner does.
    let as_person = |id: &str| ActsAs::Owner { person: id.into() };
    let e = ether_identity::connections::git_conn(
        &app.credentials,
        GitHost::Github,
        &as_person(&ben_id),
        None,
    )
    .await
    .err()
    .expect("a member has no shared connection");
    assert!(e.to_string().contains("connect GitHub first"), "{e}");
    if let Err(e) = ether_identity::connections::git_conn(
        &app.credentials,
        GitHost::Github,
        &as_person(&ana_id),
        None,
    )
    .await
    {
        assert!(!e.to_string().contains("connect GitHub first"), "{e}");
    }

    // Ben removes his own login.
    let (s, _) = ben.send("DELETE", "/backends/be-ben", None).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let list = ben.ok("GET", "/backends", None).await;
    assert_eq!(ids(&list), [shared_id]);

    node.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_claim_code_is_checked_before_it_is_used() {
    let tmp = TempDir::new().unwrap();
    let node = start(&tmp).await;
    let app = node.app().clone();
    let base = format!("http://{}", node.http());
    let mut ana = Client::new(&base);

    let (s, _) = ana
        .send("POST", "/claim/check", Some(json!({"code": "WRONG-CODE"})))
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);

    // The first owner code makes the owner; a check does not use it.
    let (code, _) = app.new_claim(true).await.unwrap();
    for _ in 0..2 {
        let v = ana
            .ok("POST", "/claim/check", Some(json!({"code": code})))
            .await;
        assert_eq!(v, json!({"kind": "new_owner"}));
    }
    let (s, v) = ana
        .send("POST", "/claim", Some(json!({"code": code, "name": " "})))
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "a new person needs a name: {v}");
    let me = ana
        .ok(
            "POST",
            "/claim",
            Some(json!({"code": code.to_lowercase(), "name": "Ana"})),
        )
        .await;
    assert_eq!(me["owner"], true);
    let (s, v) = ana
        .send("POST", "/claim/check", Some(json!({"code": code})))
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    assert_eq!(v["message"], "this code was used");

    // A later owner code signs Ana in again, with no name.
    let (code, _) = app.new_claim(true).await.unwrap();
    let v = ana
        .ok("POST", "/claim/check", Some(json!({"code": code})))
        .await;
    assert_eq!(v["kind"], "owner_sign_in");
    let mut other = Client::new(&base);
    let again = other
        .ok("POST", "/claim", Some(json!({"code": code})))
        .await;
    assert_eq!(again["id"], me["id"]);
    assert_eq!(again["name"], "Ana");

    // An invite makes a member and needs a name.
    let inv = ana.ok("POST", "/invites", None).await;
    let v = ana
        .ok("POST", "/claim/check", Some(json!({"code": inv["code"]})))
        .await;
    assert_eq!(v["kind"], "invite");
    let mut ben = Client::new(&base);
    let (s, _) = ben
        .send("POST", "/claim", Some(json!({"code": inv["code"]})))
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let b = ben
        .ok(
            "POST",
            "/claim",
            Some(json!({"code": inv["code"], "name": "Ben"})),
        )
        .await;
    assert_eq!(b["owner"], false);

    node.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_person_changes_their_own_name_and_email() {
    let tmp = TempDir::new().unwrap();
    let node = start(&tmp).await;
    let (mut ana, ana_id, mut ben, ben_id) = ana_and_ben(&node).await;

    let v = ben
        .ok(
            "PATCH",
            "/me",
            Some(json!({"name": "  Ben Q ", "email": "ben@example.test"})),
        )
        .await;
    assert_eq!(v["id"], ben_id.as_str());
    assert_eq!(v["name"], "Ben Q");
    assert_eq!(v["email"], "ben@example.test");
    let me = ben.ok("GET", "/me", None).await;
    assert_eq!(me["person"]["name"], "Ben Q");
    assert_eq!(me["person"]["owner"], false);

    let (s, _) = ben.send("PATCH", "/me", Some(json!({"name": " "}))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let v = ben.ok("PATCH", "/me", Some(json!({"email": ""}))).await;
    assert_eq!(v["name"], "Ben Q");
    assert_eq!(v["email"], Value::Null);

    // Only the signed-in person changes.
    let people = ana.ok("GET", "/people", None).await;
    let ana_now = people
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == ana_id.as_str())
        .unwrap();
    assert_eq!(ana_now["name"], "Ana");
    assert_eq!(ana_now["owner"], true);

    let mut nobody = Client::new(&ana.base);
    let (s, _) = nobody
        .send("PATCH", "/me", Some(json!({"name": "Eve"})))
        .await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);

    node.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_model_step_counts_a_personal_login_only_for_just_me() {
    let tmp = TempDir::new().unwrap();
    let node = start(&tmp).await;
    let app = node.app().clone();
    let (mut ana, ana_id, _ben, _) = ana_and_ben(&node).await;
    app.spaces
        .put(
            DEPLOYMENT,
            &personal("be-ana", BackendKind::GithubCopilot, &ana_id),
        )
        .await
        .unwrap();

    let has_model = |v: &Value| v["has_model"].as_bool().unwrap();
    ana.ok("PATCH", "/deployment", Some(json!({"mode": "just_me"})))
        .await;
    assert!(has_model(&ana.ok("GET", "/setup", None).await));
    ana.ok("PATCH", "/deployment", Some(json!({"mode": "team"})))
        .await;
    assert!(!has_model(&ana.ok("GET", "/setup", None).await));
    ana.ok(
        "POST",
        "/backends",
        Some(json!({"name": "Echo", "kind": "echo", "models": ["echo"], "default_model": "echo"})),
    )
    .await;
    assert!(has_model(&ana.ok("GET", "/setup", None).await));

    node.stop().await;
}

/// In a team the shared models are the agents' spend: a personal chat is
/// refused on them, by choice and by default, and runs on the person's own
/// key. For one person the shared models are theirs.
#[tokio::test(flavor = "multi_thread")]
async fn in_a_team_a_personal_chat_never_uses_a_shared_model() {
    let tmp = TempDir::new().unwrap();
    let node = start(&tmp).await;
    let app = node.app().clone();
    let (mut ana, _, mut ben, ben_id) = ana_and_ben(&node).await;
    let shared = ana
        .ok(
            "POST",
            "/backends",
            Some(json!({"name": "Agents", "kind": "openai_compatible", "base_url": "http://127.0.0.1:9",
                        "models": ["big"], "default_model": "big"})),
        )
        .await;
    let shared_id = shared["id"].as_str().unwrap().to_string();
    ana.ok("PATCH", "/deployment", Some(json!({"mode": "team"})))
        .await;

    // Ben lets the node hold their personal space, so a chat could start.
    let nodes = ana.ok("GET", "/nodes", None).await;
    let node_id = nodes["nodes"][0]["id"].as_str().unwrap().to_string();
    ben.ok("PUT", &format!("/me/space-nodes/{node_id}"), None)
        .await;

    for body in [
        json!({"text": "hello"}),
        json!({"text": "hello", "backend": shared_id}),
    ] {
        for c in [&mut ana, &mut ben] {
            let (s, v) = c.send("POST", "/threads", Some(body.clone())).await;
            assert!(s.is_client_error(), "{s} {v}");
            assert!(v.to_string().contains("a model of your own"), "{v}");
        }
    }

    // A member adds their own key; not an endpoint of their choice.
    let (s, _) = ben
        .send(
            "POST",
            "/backends",
            Some(
                json!({"name": "x", "kind": "openai_compatible", "base_url": "http://127.0.0.1:9",
                        "models": ["m"], "default_model": "m", "personal": true}),
            ),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let own = ben
        .ok(
            "POST",
            "/backends",
            Some(
                json!({"name": "Mine", "kind": "anthropic", "models": ["m"], "default_model": "m",
                        "secret": "sk-test", "personal": true}),
            ),
        )
        .await;
    assert_eq!(own["person"], json!(ben_id));
    let own_id = own["id"].as_str().unwrap().to_string();
    assert_eq!(
        ids(&ana.ok("GET", "/backends", None).await),
        std::slice::from_ref(&shared_id)
    );
    let own = app
        .spaces
        .get::<Backend>(DEPLOYMENT, &own_id)
        .await
        .unwrap()
        .unwrap();
    assert!(own.serves_person(&ben_id, true) && !own.serves_person("p-ana", true));

    // An agent cannot use it.
    let (s, v) = ana
        .send(
            "POST",
            "/agents",
            Some(json!({"name": "Rook", "backend": own_id, "model": "m", "budget_cents": 100, "projects": []})),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");

    // For one person the shared model is theirs.
    let shared = app
        .spaces
        .get::<Backend>(DEPLOYMENT, &shared_id)
        .await
        .unwrap()
        .unwrap();
    assert!(shared.serves_person(&ben_id, false) && !shared.serves_person(&ben_id, true));

    node.stop().await;
}

/// A form sends the `version` it opened at: a save over a newer change is
/// refused with 409 `changed` and the current object; a form without a
/// version (an older client) saves over it.
#[tokio::test(flavor = "multi_thread")]
async fn a_stale_form_gets_409_changed_with_the_current_object() {
    let tmp = TempDir::new().unwrap();
    let node = start(&tmp).await;
    let (mut ana, _, _, _) = ana_and_ben(&node).await;

    let opened = ana.ok("GET", "/me", None).await["person"].clone();
    let v0 = opened["version"].as_u64().unwrap();
    // Another tab saves first.
    let v = ana
        .ok(
            "PATCH",
            "/me",
            Some(json!({"name": "Ana B", "version": v0})),
        )
        .await;
    assert_eq!(v["version"], v0 + 1);
    // The first form saves with the version it opened at.
    let (s, body) = ana
        .send(
            "PATCH",
            "/me",
            Some(json!({"name": "Ana C", "version": v0})),
        )
        .await;
    assert_eq!(s, StatusCode::CONFLICT);
    assert_eq!(body["code"], "changed");
    assert_eq!(body["current"]["name"], "Ana B");
    assert_eq!(body["current"]["version"], v0 + 1);
    assert_eq!(ana.ok("GET", "/me", None).await["person"]["name"], "Ana B");
    // "Save mine anyway": the form sends the current version.
    let v = ana
        .ok(
            "PATCH",
            "/me",
            Some(json!({"name": "Ana C", "version": v0 + 1})),
        )
        .await;
    assert_eq!(v["name"], "Ana C");
    assert_eq!(v["version"], v0 + 2);
    // An older client sends no version: the last write wins.
    let v = ana.ok("PATCH", "/me", Some(json!({"name": "Ana D"}))).await;
    assert_eq!(v["name"], "Ana D");
    assert_eq!(v["version"], v0 + 3);

    // The same on a project.
    let p = ana
        .ok(
            "POST",
            "/projects",
            Some(json!({"name": "App", "host": "github", "repo": "team/app"})),
        )
        .await;
    let path = format!("/projects/{}", p["id"].as_str().unwrap());
    let pv = p["version"].as_u64().unwrap();
    ana.ok(
        "PATCH",
        &path,
        Some(json!({"name": "App 2", "version": pv})),
    )
    .await;
    let (s, body) = ana
        .send(
            "PATCH",
            &path,
            Some(json!({"name": "App 3", "version": pv})),
        )
        .await;
    assert_eq!(s, StatusCode::CONFLICT);
    assert_eq!(body["current"]["name"], "App 2");

    node.stop().await;
}

/// An owner sets the colors of the logo: the icons and the manifest follow,
/// for a browser that is not signed in too, and Ether's own come back.
#[tokio::test(flavor = "multi_thread")]
async fn an_owner_sets_the_colors_of_the_logo() {
    let tmp = TempDir::new().unwrap();
    let web = tmp.path().join("web");
    std::fs::create_dir(&web).unwrap();
    std::fs::write(web.join("index.html"), "<!doctype html>").unwrap();
    std::fs::write(web.join("favicon.svg"), "<svg>own</svg>").unwrap();
    std::fs::write(
        web.join("manifest.webmanifest"),
        r#"{"id":"/","icons":[{"src":"/icon-192.png"}]}"#,
    )
    .unwrap();
    let node = start_with(&tmp, Some(web)).await;
    let (mut ana, _, mut ben, _) = ana_and_ben(&node).await;
    let base = format!("http://{}", node.http());
    let get = |path: &'static str| {
        let url = format!("{base}{path}");
        async move {
            let r = reqwest::get(url).await.unwrap();
            assert_eq!(r.status(), StatusCode::OK, "{path}");
            assert_eq!(r.headers()["cache-control"], "no-store", "{path}");
            let kind = r.headers()["content-type"].to_str().unwrap().to_string();
            (kind, r.bytes().await.unwrap())
        }
    };
    assert_eq!(&get("/favicon.svg").await.1[..], b"<svg>own</svg>");

    let red = json!({"logo": {"background": "#CC0033", "mark": "#ffffff"}});
    let (s, _) = ben.send("PATCH", "/deployment", Some(red.clone())).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    for bad in ["red", "", "#fff\"/><script>"] {
        let body = json!({"logo": {"background": bad, "mark": "#ffffff"}});
        let (s, _) = ana.send("PATCH", "/deployment", Some(body)).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{bad}");
    }
    let d = ana.ok("PATCH", "/deployment", Some(red)).await;
    assert_eq!(d["logo"]["background"], "#cc0033");

    let (kind, svg) = get("/favicon.svg").await;
    assert_eq!(kind, "image/svg+xml");
    assert!(String::from_utf8_lossy(&svg).contains("#cc0033"));
    let (kind, png) = get("/apple-touch-icon.png").await;
    assert_eq!(kind, "image/png");
    assert!(png.starts_with(b"\x89PNG"));
    let (kind, manifest) = get("/manifest.webmanifest").await;
    assert_eq!(kind, "application/manifest+json");
    let m: Value = serde_json::from_slice(&manifest).unwrap();
    assert_eq!(m["id"], "/");
    assert_eq!(m["icons"][0]["src"], "/icon-192.png?v=cc0033-ffffff");
    let setup = Client::new(&base).ok("GET", "/setup", None).await;
    assert_eq!(setup["logo"]["mark"], "#ffffff");

    // Another change keeps the colors; two empty texts take them away.
    let d = ana
        .ok("PATCH", "/deployment", Some(json!({"name": "Lab"})))
        .await;
    assert_eq!(d["logo"]["background"], "#cc0033");
    let none = json!({"logo": {"background": "", "mark": ""}});
    let d = ana.ok("PATCH", "/deployment", Some(none)).await;
    assert_eq!(d["logo"], Value::Null);
    assert_eq!(&get("/favicon.svg").await.1[..], b"<svg>own</svg>");

    node.stop().await;
}

/// A GitHub App that is on no account yet connects nothing, so the setup list
/// does not count it.
#[tokio::test(flavor = "multi_thread")]
async fn the_git_step_counts_a_github_app_only_with_an_account() {
    let tmp = TempDir::new().unwrap();
    let node = start(&tmp).await;
    let (mut ana, ..) = ana_and_ben(&node).await;
    let mut conn = GitConn {
        id: "git-app".into(),
        host: GitHost::Github,
        auth: GitAuth::App,
        login: "ether-1a2b[bot]".into(),
        org: None,
        person: None,
        app_id: Some("77".into()),
        installation_id: None,
        account: None,
        owners: Some(Vec::new()),
        ended: false,
        created: 1,
    };
    let acme = GitOwner {
        name: "acme".into(),
        installation: Some(11),
    };
    for (owners, counts) in [(vec![], false), (vec![acme], true)] {
        conn.owners = Some(owners);
        node.app().spaces.put(DEPLOYMENT, &conn).await.unwrap();
        let setup = ana.ok("GET", "/setup", None).await;
        assert_eq!(setup["has_git"], json!(counts));
    }
    node.stop().await;
}

/// With several Azure DevOps organizations a repository can have its
/// organization in front.
#[tokio::test(flavor = "multi_thread")]
async fn a_project_takes_both_forms_of_an_azure_devops_name() {
    let tmp = TempDir::new().unwrap();
    let node = start(&tmp).await;
    let (mut ana, ..) = ana_and_ben(&node).await;
    let repo = |n: &str| json!({"host": "azure_devops", "name": n});
    let p = json!({"name": "Shop", "repos": [repo("shop/app"), repo("globex/shop/site")]});
    let p = ana.ok("POST", "/projects", Some(p)).await;
    assert_eq!(p["repos"][0]["name"], "shop/app");
    assert_eq!(p["repos"][1]["name"], "globex/shop/site");
    node.stop().await;
}
