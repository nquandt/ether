//! Several Git connections in one deployment: the owner of a repository
//! chooses the connection and, for a GitHub App, the installation. A fake
//! GitHub and a fake Azure DevOps answer only for the owners that a token
//! covers, as the real ones do. The node has no run slots; runpath.rs has the
//! clone, the push, the PR and the comments with two owners.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aws_lc_rs::encoding::AsDer;
use aws_lc_rs::rsa::{KeyPair, KeySize};
use axum::Router;
use axum::extract::{Json, Path as UrlPath, State};
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use data_encoding::{BASE64, BASE64URL_NOPAD};
use ether::Node;
use ether::app::App;
use ether::identity::{ado_authorization, bind, public_read_token};
use ether::runner::git_conn;
use ether_config::config::{NetworkKind, NodeConfig};
use ether_data::model::DEPLOYMENT;
use ether_data::types::{ActsAs, GitAuth, GitConn, GitHost, GitOwner, TokenRenewal};
use ether_data::util::sha256_hex;
use ether_git::hosts::{GitHosts, Host};
use ether_mesh::node_id;
use ether_trust::{CertBody, ManualWall, Membership, OwnerKey, Spaces, TrustRoot};
use reqwest::StatusCode;
use serde_json::{Value, json};
use tempfile::TempDir;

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

    async fn ok(&mut self, method: &str, path: &str, body: Option<Value>) -> Value {
        let (s, v) = self.send(method, path, body).await;
        assert!(s.is_success(), "{method} {path}: {s} {v}");
        v
    }
}

// ---- The fake Git hosts ----

#[derive(Default)]
struct Fake {
    /// The installations by app ID: (ID, owner, suspended).
    apps: HashMap<String, Vec<(u64, String, bool)>>,
    /// The owners that a personal token covers.
    tokens: HashMap<String, Vec<String>>,
    /// Tokens that may not list their repositories.
    no_list: Vec<String>,
    /// Public repositories: every token sees them.
    public: Vec<String>,
    /// The installation tokens given out: (installation, request body).
    minted: Vec<(u64, Value)>,
    down: bool,
    /// The sign-ins of people with the app.
    people: People,
}

/// The sign-ins with app `1` (client ID `Iv1`): one person, `octo`.
#[derive(Default)]
struct People {
    /// The app has "Enable Device Flow" off.
    off: bool,
    approved: bool,
    /// The number of the pair that works; 0 before the sign-in.
    pair: u64,
    /// The refresh calls, also the refused ones.
    refreshes: u64,
    /// The token endpoint gives no answer.
    down: bool,
    revoked: bool,
    /// The installations that the person can reach.
    reach: Vec<u64>,
}

type FakeS = Arc<Mutex<Fake>>;

fn no(code: StatusCode) -> Response {
    (code, Json(json!({"message": code.to_string()}))).into_response()
}

fn bearer(h: &HeaderMap) -> String {
    let v = h.get("authorization").and_then(|v| v.to_str().ok());
    v.and_then(|v| v.strip_prefix("Bearer "))
        .unwrap_or_default()
        .to_string()
}

/// The app ID in an app JWT (githost.rs checks the signature).
fn app_of(h: &HeaderMap) -> String {
    let jwt = bearer(h);
    let claims = jwt.split('.').nth(1).unwrap_or_default();
    let claims = BASE64URL_NOPAD.decode(claims.as_bytes()).unwrap();
    let claims: Value = serde_json::from_slice(&claims).unwrap();
    claims["iss"].to_string()
}

fn installation((id, owner, suspended): &(u64, String, bool)) -> Value {
    json!({"id": id, "account": {"login": owner},
        "suspended_at": suspended.then_some("2026-01-01T00:00:00Z")})
}

fn repos_of(owner: &str) -> Vec<Value> {
    vec![json!({"full_name": format!("{owner}/app"), "default_branch": "main", "private": true})]
}

impl Fake {
    fn owner_of(&self, id: u64) -> String {
        let mut all = self.apps.values().flatten();
        all.find(|i| i.0 == id).unwrap().1.clone()
    }
}

fn github(state: FakeS) -> Router {
    async fn app(State(s): State<FakeS>, h: HeaderMap) -> Response {
        let id = app_of(&h);
        match s.lock().unwrap().apps.contains_key(&id) {
            true => Json(json!({"slug": format!("app-{id}"), "client_id": format!("Iv{id}")}))
                .into_response(),
            false => no(StatusCode::UNAUTHORIZED),
        }
    }
    async fn installations(State(s): State<FakeS>, h: HeaderMap) -> Json<Value> {
        let g = s.lock().unwrap();
        Json(g.apps[&app_of(&h)].iter().map(installation).collect())
    }
    async fn one(State(s): State<FakeS>, UrlPath(id): UrlPath<u64>, h: HeaderMap) -> Response {
        let g = s.lock().unwrap();
        if g.down {
            return no(StatusCode::BAD_GATEWAY);
        }
        match g.apps[&app_of(&h)].iter().find(|i| i.0 == id) {
            Some(i) => Json(installation(i)).into_response(),
            None => no(StatusCode::NOT_FOUND),
        }
    }
    async fn mint(
        State(s): State<FakeS>,
        UrlPath(id): UrlPath<u64>,
        h: HeaderMap,
        Json(b): Json<Value>,
    ) -> Response {
        let mut g = s.lock().unwrap();
        // Only the app of the installation gets its token.
        if !g.apps[&app_of(&h)].iter().any(|i| i.0 == id && !i.2) {
            return no(StatusCode::NOT_FOUND);
        }
        g.minted.push((id, b));
        Json(json!({"token": format!("ghs_{id}"), "expires_at": "2100-01-01T00:00:00Z"}))
            .into_response()
    }
    async fn of_installation(State(s): State<FakeS>, h: HeaderMap) -> Json<Value> {
        let id = bearer(&h).strip_prefix("ghs_").unwrap().parse().unwrap();
        Json(json!({"repositories": repos_of(&s.lock().unwrap().owner_of(id))}))
    }
    async fn user(h: HeaderMap) -> Json<Value> {
        let t = bearer(&h);
        let login = match t.starts_with("ghu_") {
            true => "octo".into(),
            false => format!("user-{t}"),
        };
        Json(json!({"login": login, "id": 7}))
    }
    async fn code(State(s): State<FakeS>, body: String) -> Response {
        // A GitHub App: its client ID and no scope.
        assert_eq!(body, "client_id=Iv1");
        let mut g = s.lock().unwrap();
        if g.people.off {
            let e = json!({"error": "device_flow_disabled"});
            return (StatusCode::BAD_REQUEST, Json(e)).into_response();
        }
        g.people.approved = false;
        Json(json!({"device_code": "dev-1", "user_code": "ABCD-1234",
            "verification_uri": "https://github.com/login/device",
            "expires_in": 900, "interval": 5}))
        .into_response()
    }
    async fn token(State(s): State<FakeS>, body: String) -> Response {
        // No client secret: a token of the device flow needs none.
        assert!(body.contains("client_id=Iv1") && !body.contains("secret"));
        let mut g = s.lock().unwrap();
        let p = &mut g.people;
        if p.down {
            return no(StatusCode::BAD_GATEWAY);
        }
        if body.contains("grant_type=refresh_token") {
            p.refreshes += 1;
            let now = format!("refresh_token=ghr_{}", p.pair);
            if p.revoked || !body.ends_with(&now) {
                return Json(json!({"error": "bad_refresh_token"})).into_response();
            }
        } else if !p.approved {
            return Json(json!({"error": "authorization_pending"})).into_response();
        }
        p.pair += 1;
        Json(
            json!({"access_token": format!("ghu_{}", p.pair), "expires_in": 28800,
            "refresh_token": format!("ghr_{}", p.pair)}),
        )
        .into_response()
    }
    async fn my_installations(State(s): State<FakeS>, h: HeaderMap) -> Response {
        let g = s.lock().unwrap();
        // The access token of an older pair works no more.
        if bearer(&h) != format!("ghu_{}", g.people.pair) {
            return no(StatusCode::UNAUTHORIZED);
        }
        let on = g.apps["1"].iter().filter(|i| g.people.reach.contains(&i.0));
        let on: Vec<Value> = on.map(installation).collect();
        Json(json!({"installations": on})).into_response()
    }
    async fn my_repos(State(s): State<FakeS>, UrlPath(id): UrlPath<u64>) -> Json<Value> {
        Json(json!({"repositories": repos_of(&s.lock().unwrap().owner_of(id))}))
    }
    async fn user_repos(State(s): State<FakeS>, h: HeaderMap) -> Response {
        let g = s.lock().unwrap();
        let t = bearer(&h);
        if g.no_list.contains(&t) {
            return no(StatusCode::FORBIDDEN);
        }
        let list: Vec<Value> = g.tokens[&t].iter().flat_map(|o| repos_of(o)).collect();
        Json(json!(list)).into_response()
    }
    async fn repo(
        State(s): State<FakeS>,
        UrlPath((o, r)): UrlPath<(String, String)>,
        h: HeaderMap,
    ) -> Response {
        let g = s.lock().unwrap();
        let covered = g.tokens[&bearer(&h)].contains(&o);
        match covered || g.public.contains(&format!("{o}/{r}")) {
            true => Json(json!({"default_branch": "main"})).into_response(),
            false => no(StatusCode::NOT_FOUND),
        }
    }
    Router::new()
        .route("/app", get(app))
        .route("/app/installations", get(installations))
        .route("/app/installations/{id}", get(one))
        .route("/app/installations/{id}/access_tokens", post(mint))
        .route("/installation/repositories", get(of_installation))
        .route("/login/device/code", post(code))
        .route("/login/oauth/access_token", post(token))
        .route("/user/installations", get(my_installations))
        .route("/user/installations/{id}/repositories", get(my_repos))
        .route("/user", get(user))
        .route("/user/repos", get(user_repos))
        .route("/repos/{o}/{r}", get(repo))
        .with_state(state)
}

/// `<org>` at `/<org>`: a token `pat-<org>` or `pat-<org>-…` is of one
/// organization only.
fn azure_devops() -> Router {
    fn of(org: &str, h: &HeaderMap) -> bool {
        let v = h.get("authorization").unwrap().to_str().unwrap();
        let pat = BASE64
            .decode(v.strip_prefix("Basic ").unwrap().as_bytes())
            .unwrap();
        String::from_utf8(pat)
            .unwrap()
            .starts_with(&format!(":pat-{org}"))
    }
    async fn connection(UrlPath(org): UrlPath<String>, h: HeaderMap) -> Response {
        match of(&org, &h) {
            true => Json(json!({"authenticatedUser": {"id": format!("id-{org}"),
                "providerDisplayName": format!("Bot of {org}")}}))
            .into_response(),
            false => no(StatusCode::UNAUTHORIZED),
        }
    }
    async fn repos(UrlPath(org): UrlPath<String>, h: HeaderMap) -> Response {
        match of(&org, &h) {
            true => Json(
                json!({"value": [{"name": "app", "project": {"name": "shop"},
                "defaultBranch": "refs/heads/main"}]}),
            )
            .into_response(),
            false => no(StatusCode::UNAUTHORIZED),
        }
    }
    Router::new()
        .route("/{org}/_apis/connectionData", get(connection))
        .route("/{org}/_apis/git/repositories", get(repos))
}

async fn serve(router: Router) -> String {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(l, router).await.unwrap() });
    format!("http://{addr}")
}

// ---- The node ----

struct World {
    _tmp: TempDir,
    node: Node,
    fake: FakeS,
    ado: String,
    ana: Client,
    ben: Client,
    /// Ana is an owner of the deployment, Ben is a member.
    as_ana: ActsAs,
    as_ben: ActsAs,
}

fn agent() -> ActsAs {
    ActsAs::Agent {
        agent: "ag-1".into(),
    }
}

impl World {
    async fn new(fake: Fake) -> World {
        let fake = Arc::new(Mutex::new(fake));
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
        let mut cfg = NodeConfig::new(
            tmp.path().join("referee"),
            vec!["default".into()],
            NetworkKind::Direct,
        );
        cfg.http = "127.0.0.1:0".into();
        cfg.slots = 0;
        let hub = serve(github(fake.clone())).await;
        cfg.git_hosts = GitHosts {
            github_api: Some(hub.clone()),
            github_git: Some(hub),
            ..Default::default()
        };
        let ado = serve(azure_devops()).await;
        let node = Node::start(&dir, &cfg, Some(member), ManualWall::new(T0))
            .await
            .expect("node starts");
        let client = || Client {
            http: reqwest::Client::new(),
            base: format!("http://{}", node.http()),
            cookie: None,
        };
        let (mut ana, mut ben) = (client(), client());
        let (code, _) = node.app().new_claim(true).await.unwrap();
        let a = json!({"code": code, "name": "Ana"});
        let a = ana.ok("POST", "/claim", Some(a)).await;
        let inv = ana.ok("POST", "/invites", None).await;
        let b = json!({"code": inv["code"], "name": "Ben"});
        let b = ben.ok("POST", "/claim", Some(b)).await;
        let person = |v: &Value| ActsAs::Owner {
            person: v["id"].as_str().unwrap().into(),
        };
        World {
            _tmp: tmp,
            fake,
            ado,
            as_ana: person(&a),
            as_ben: person(&b),
            ana,
            ben,
            node,
        }
    }

    fn app(&self) -> &App {
        self.node.app()
    }

    async fn connect(&mut self, body: Value) -> Value {
        self.ana.ok("POST", "/git", Some(body)).await
    }

    async fn connect_ado(&mut self, org: &str) -> String {
        let url = format!("{}/{org}", self.ado);
        let body =
            json!({"host": "azure_devops", "token": format!("pat-{org}-shared"), "org": url});
        id_of(&self.connect(body).await)
    }

    /// The token that a call on a GitHub repository gets, or why it gets
    /// none.
    async fn token(&self, who: &ActsAs, repo: &str) -> Result<String, String> {
        git_conn(self.app(), GitHost::Github, who, Some(repo))
            .await
            .map(|(_, t, _)| t)
            .map_err(|e| e.to_string())
    }

    /// The name of the organization that a call on an Azure DevOps
    /// repository goes to.
    async fn org(&self, who: &ActsAs, repo: &str) -> Result<String, String> {
        match git_conn(self.app(), GitHost::AzureDevops, who, Some(repo)).await {
            Ok((_, token, Host::Ado(a))) => {
                let org = a.org_url().rsplit('/').next().unwrap().to_string();
                assert!(
                    token.starts_with(&format!("pat-{org}")),
                    "{token} for {org}"
                );
                Ok(org)
            }
            Ok(_) => panic!("not Azure DevOps"),
            Err(e) => Err(e.to_string()),
        }
    }

    async fn stored(&self, id: &str) -> GitConn {
        self.app()
            .spaces
            .get::<GitConn>(DEPLOYMENT, id)
            .await
            .unwrap()
            .unwrap()
    }

    /// Puts a connection as an older version wrote it: with no owners.
    async fn put_old(&self, id: &str, auth: GitAuth, installation: Option<u64>, secret: &str) {
        let conn = GitConn {
            id: id.into(),
            host: GitHost::Github,
            auth,
            login: format!("login-{id}"),
            org: None,
            person: None,
            app_id: installation.map(|_| "1".into()),
            installation_id: installation,
            account: None,
            owners: None,
            ended: false,
            created: 1,
        };
        let mut old = serde_json::to_value(&conn).unwrap();
        old.as_object_mut().unwrap().remove("owners");
        let conn: GitConn = serde_json::from_value(old).unwrap();
        self.app().spaces.put(DEPLOYMENT, &conn).await.unwrap();
        self.app().set_secret(id, secret).await.unwrap();
    }
}

fn id_of(v: &Value) -> String {
    v["id"].as_str().unwrap().to_string()
}

fn pem() -> String {
    let key = KeyPair::generate(KeySize::Rsa2048).unwrap();
    let der = key.as_der().unwrap();
    format!(
        "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
        BASE64.encode(der.as_ref())
    )
}

fn installed(list: &[(u64, &str)]) -> Vec<(u64, String, bool)> {
    list.iter()
        .map(|(i, o)| (*i, o.to_string(), false))
        .collect()
}

fn names(repos: &Value) -> Vec<&str> {
    let list = repos.as_array().unwrap();
    list.iter()
        .map(|r| r["full_name"].as_str().unwrap())
        .collect()
}

fn owners(conn: &Value) -> Vec<&str> {
    let list = conn["owners"].as_array().unwrap();
    list.iter().map(|o| o["name"].as_str().unwrap()).collect()
}

// ---- GitHub ----

#[tokio::test(flavor = "multi_thread")]
async fn one_app_takes_the_installation_of_the_repositorys_owner() {
    let mut on = installed(&[(11, "acme"), (22, "Globex")]);
    on.push((33, "asleep".into(), true));
    let mut w = World::new(Fake {
        apps: HashMap::from([("1".into(), on)]),
        ..Default::default()
    })
    .await;
    let key = pem();
    let app = json!({"host": "github", "auth": "app", "app_id": "1", "private_key": key});
    let conn = w.connect(app).await;
    let id = id_of(&conn);
    // Every installation that works, each with its owner.
    assert_eq!(owners(&conn), ["acme", "Globex"]);
    assert_eq!(conn["installation_id"], 11);

    // The same repository name with two owners: each its own installation,
    // and each token for that repository only.
    w.fake.lock().unwrap().minted.clear();
    assert_eq!(w.token(&agent(), "acme/app").await.unwrap(), "ghs_11");
    assert_eq!(w.token(&agent(), "globex/app").await.unwrap(), "ghs_22");
    let one = json!({"repositories": ["app"]});
    assert_eq!(
        w.fake.lock().unwrap().minted,
        [(11, one.clone()), (22, one.clone())]
    );
    // The token for public reads is of that installation too.
    bind(w.app(), "sb-1", "default", "run-1", &agent())
        .await
        .unwrap();
    let read = public_read_token(w.app(), "sb-1", "globex/app").await;
    assert_eq!(read.unwrap().as_deref(), Some("ghs_22"));

    // An owner that no connection covers: the text names it and says what to
    // do, and Ether asks for no token.
    let n = w.fake.lock().unwrap().minted.len();
    let e = w.token(&agent(), "initech/app").await.unwrap_err();
    assert!(e.contains("\"initech\", the owner of initech/app"), "{e}");
    assert!(e.contains("install the GitHub App on initech"), "{e}");
    let e = w.token(&agent(), "asleep/app").await.unwrap_err();
    assert!(e.contains("\"asleep\""), "{e}");
    assert_eq!(w.fake.lock().unwrap().minted.len(), n);

    // The list has the repositories of all installations.
    let list = w.ana.ok("GET", &format!("/git/{id}/repos"), None).await;
    assert_eq!(names(&list), ["acme/app", "Globex/app"]);

    // A new installation counts after an owner refreshes the connection.
    let more = installed(&[(11, "acme"), (22, "Globex"), (44, "initech")]);
    w.fake.lock().unwrap().apps.insert("1".into(), more);
    assert!(w.token(&agent(), "initech/app").await.is_err());
    let path = format!("/git/{id}/refresh");
    let (s, _) = w.ben.send("POST", &path, None).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let conn = w.ana.ok("POST", &path, None).await;
    assert_eq!(owners(&conn), ["acme", "Globex", "initech"]);
    assert_eq!(w.token(&agent(), "initech/app").await.unwrap(), "ghs_44");

    // Ben is a member: he sees the connection and not what is behind it, and
    // he does not act with it.
    let seen = w.ben.ok("GET", "/git", None).await;
    assert_eq!(seen[0]["owners"], Value::Null);
    let e = w.token(&w.as_ben, "acme/app").await.unwrap_err();
    assert!(e.contains("connect GitHub first"), "{e}");
    assert_eq!(
        owners(&w.ana.ok("GET", "/git", None).await[0]),
        ["acme", "Globex", "initech"]
    );
    w.node.stop().await;
}

/// A person's own token that may not list its repositories still comes before
/// the shared app, where it reaches the repository.
#[tokio::test(flavor = "multi_thread")]
async fn an_own_token_that_lists_nothing_comes_before_the_shared_app() {
    let mut w = World::new(Fake {
        apps: HashMap::from([("1".into(), installed(&[(11, "acme"), (22, "globex")]))]),
        tokens: HashMap::from([("closed".into(), vec!["acme".into()])]),
        no_list: vec!["closed".into()],
        ..Default::default()
    })
    .await;
    w.connect(json!({"host": "github", "auth": "app", "app_id": "1", "private_key": pem()}))
        .await;
    w.connect(json!({"host": "github", "token": "closed", "personal": true}))
        .await;
    assert_eq!(w.token(&w.as_ana, "acme/app").await.unwrap(), "closed");
    assert_eq!(w.token(&w.as_ana, "globex/app").await.unwrap(), "ghs_22");
    assert_eq!(w.token(&agent(), "acme/app").await.unwrap(), "ghs_11");
    w.node.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_connection_with_one_installation_covers_only_that_one() {
    let mut w = World::new(Fake {
        apps: HashMap::from([("1".into(), installed(&[(11, "acme"), (22, "globex")]))]),
        ..Default::default()
    })
    .await;
    let conn = w
        .connect(json!({"host": "github", "auth": "app", "app_id": "1",
            "private_key": pem(), "installation_id": 22}))
        .await;
    assert_eq!(owners(&conn), ["globex"]);
    assert_eq!(w.token(&agent(), "globex/app").await.unwrap(), "ghs_22");
    // Not the token of globex for a repository of the same name.
    let e = w.token(&agent(), "acme/app").await.unwrap_err();
    assert!(e.contains("\"acme\""), "{e}");
    w.node.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn apps_and_tokens_together_each_take_their_owner() {
    let tokens = HashMap::from([
        ("ana".to_string(), vec!["acme".to_string()]),
        ("ben".to_string(), vec!["initech".to_string()]),
    ]);
    let mut w = World::new(Fake {
        apps: HashMap::from([
            ("1".into(), installed(&[(11, "acme")])),
            ("2".into(), installed(&[(22, "globex")])),
        ]),
        tokens,
        public: vec!["world/tool".into()],
        ..Default::default()
    })
    .await;
    let key = pem();
    for app in ["1", "2"] {
        w.connect(json!({"host": "github", "auth": "app", "app_id": app, "private_key": key}))
            .await;
    }
    let mine = |t: &str| json!({"host": "github", "token": t, "personal": true});
    let ana = w.connect(mine("ana")).await;
    assert_eq!(owners(&ana), ["user-ana", "acme"]);
    let ben = w.ben.ok("POST", "/git", Some(mine("ben"))).await;

    // An agent: the app of the owner; never a person's token.
    assert_eq!(w.token(&agent(), "acme/app").await.unwrap(), "ghs_11");
    assert_eq!(w.token(&agent(), "globex/app").await.unwrap(), "ghs_22");
    let e = w.token(&agent(), "initech/app").await.unwrap_err();
    assert!(e.contains("of this deployment covers \"initech\""), "{e}");

    // An owner of the deployment: their own token where it covers the owner,
    // else the shared connection.
    assert_eq!(w.token(&w.as_ana, "acme/app").await.unwrap(), "ana");
    assert_eq!(w.token(&w.as_ana, "globex/app").await.unwrap(), "ghs_22");

    // A member: their own token only. A public repository of somebody else
    // works with a token too.
    assert_eq!(w.token(&w.as_ben, "initech/app").await.unwrap(), "ben");
    assert_eq!(w.token(&w.as_ben, "world/tool").await.unwrap(), "ben");
    let e = w.token(&w.as_ben, "globex/app").await.unwrap_err();
    assert!(e.contains("no GitHub connection of yours covers"), "{e}");
    assert!(e.contains("connect a token that reaches globex/app"), "{e}");

    // A personal connection is only for its person.
    let path = format!("/git/{}/refresh", id_of(&ben));
    let (s, _) = w.ana.send("POST", &path, None).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    assert_eq!(
        owners(&w.ben.ok("POST", &path, None).await),
        ["user-ben", "initech"]
    );
    w.node.stop().await;
}

/// Two tokens list one owner; only the second one reaches its repository.
#[tokio::test(flavor = "multi_thread")]
async fn of_two_tokens_the_one_that_reaches_the_repository_is_used() {
    let tokens = HashMap::from([
        ("one".to_string(), vec!["acme".to_string()]),
        ("two".to_string(), vec!["acme".to_string()]),
    ]);
    let mut w = World::new(Fake {
        tokens,
        ..Default::default()
    })
    .await;
    for t in ["one", "two"] {
        w.connect(json!({"host": "github", "token": t})).await;
    }
    assert_eq!(w.token(&agent(), "acme/app").await.unwrap(), "one");
    let elsewhere = vec!["elsewhere".to_string()];
    w.fake
        .lock()
        .unwrap()
        .tokens
        .insert("one".into(), elsewhere);
    assert_eq!(w.token(&agent(), "acme/other").await.unwrap(), "two");
    w.node.stop().await;
}

/// Connections from a version that kept no owners: Ether reads them at the
/// first use.
#[tokio::test(flavor = "multi_thread")]
async fn an_old_connection_gets_its_owners_at_the_first_use() {
    let tokens = HashMap::from([
        ("lists".to_string(), vec!["initech".to_string()]),
        ("closed".to_string(), vec!["umbrella".to_string()]),
    ]);
    let w = World::new(Fake {
        apps: HashMap::from([("1".into(), installed(&[(11, "acme"), (22, "globex")]))]),
        tokens,
        no_list: vec!["closed".into()],
        down: true,
        ..Default::default()
    })
    .await;
    w.put_old("git-app", GitAuth::App, Some(22), &pem()).await;

    // GitHub does not answer: the text says that, and not that no connection
    // covers the owner.
    let e = w.token(&agent(), "globex/app").await.unwrap_err();
    assert!(e.contains("could not read the owner"), "{e}");
    assert_eq!(w.stored("git-app").await.owners, None);
    w.fake.lock().unwrap().down = false;

    assert_eq!(w.token(&agent(), "globex/app").await.unwrap(), "ghs_22");
    // Only the installation that the connection had.
    let kept = vec![GitOwner {
        name: "globex".into(),
        installation: Some(22),
    }];
    assert_eq!(w.stored("git-app").await.owners, Some(kept));
    assert!(w.token(&agent(), "acme/app").await.is_err());

    // Tokens: one that lists its repositories, and one that may not.
    w.put_old("git-lists", GitAuth::Pat, None, "lists").await;
    w.put_old("git-closed", GitAuth::Pat, None, "closed").await;
    assert_eq!(w.token(&agent(), "initech/app").await.unwrap(), "lists");
    assert_eq!(w.token(&agent(), "umbrella/app").await.unwrap(), "closed");
    let of = w.stored("git-lists").await.owners.unwrap();
    assert_eq!(of[1].name, "initech");
    w.node.stop().await;
}

// ---- Azure DevOps ----

#[tokio::test(flavor = "multi_thread")]
async fn azure_devops_goes_by_the_organization() {
    let mut w = World::new(Fake::default()).await;
    let acme = w.connect_ado("acme").await;
    // With one organization a name needs none.
    let list = w.ana.ok("GET", &format!("/git/{acme}/repos"), None).await;
    assert_eq!(names(&list), ["shop/app"]);
    assert_eq!(w.org(&agent(), "shop/app").await.unwrap(), "acme");

    let globex = w.connect_ado("globex").await;
    let git = w.ana.ok("GET", "/git", None).await;
    assert_eq!(owners(&git[0]), ["acme"]);
    assert_eq!(owners(&git[1]), ["globex"]);
    let list = w.ana.ok("GET", &format!("/git/{globex}/repos"), None).await;
    assert_eq!(names(&list), ["globex/shop/app"]);

    // One name in two organizations, and the old name as before.
    assert_eq!(w.org(&agent(), "acme/shop/app").await.unwrap(), "acme");
    assert_eq!(w.org(&agent(), "GLOBEX/shop/app").await.unwrap(), "globex");
    assert_eq!(w.org(&w.as_ana, "globex/shop/app").await.unwrap(), "globex");
    assert_eq!(w.org(&agent(), "shop/app").await.unwrap(), "acme");
    let e = w.org(&agent(), "initech/shop/app").await.unwrap_err();
    assert!(e.contains("covers the organization \"initech\""), "{e}");
    let e = w.org(&w.as_ben, "acme/shop/app").await.unwrap_err();
    assert!(e.contains("connect Azure DevOps first"), "{e}");

    // The credential of a package feed is of the feed's organization.
    bind(w.app(), "sb-1", "default", "run-1", &agent())
        .await
        .unwrap();
    let basic = |org: &str| {
        let pair = format!(":pat-{org}-shared");
        format!("Basic {}", BASE64.encode(pair.as_bytes()))
    };
    for org in ["acme", "globex"] {
        let a = ado_authorization(w.app(), "sb-1", org).await.unwrap();
        assert_eq!(a, basic(org));
    }
    let e = ado_authorization(w.app(), "sb-1", "initech").await;
    assert!(e.unwrap_err().to_string().contains("\"initech\""));

    // The connection of acme goes away: its old names do not move to the
    // other organization. A new connection brings them back.
    w.ana.ok("DELETE", &format!("/git/{acme}"), None).await;
    let e = w.org(&agent(), "shop/app").await.unwrap_err();
    assert!(e.contains("\"acme\" of shop/app"), "{e}");
    w.connect_ado("acme").await;
    assert_eq!(w.org(&agent(), "shop/app").await.unwrap(), "acme");

    // A project takes both forms.
    let repo = |n: &str| json!({"host": "azure_devops", "name": n});
    let p = json!({"name": "Shop", "repos": [repo("shop/app"), repo("globex/shop/site")]});
    let p = w.ana.ok("POST", "/projects", Some(p)).await;
    assert_eq!(p["repos"][1]["name"], "globex/shop/site");
    w.node.stop().await;
}

/// A replaced single organization keeps nothing: its projects follow it, as
/// before.
#[tokio::test(flavor = "multi_thread")]
async fn a_single_organization_can_be_replaced() {
    let mut w = World::new(Fake::default()).await;
    let acme = w.connect_ado("acme").await;
    w.ana.ok("DELETE", &format!("/git/{acme}"), None).await;
    w.connect_ado("globex").await;
    assert_eq!(w.org(&agent(), "shop/app").await.unwrap(), "globex");

    // Ana's own connection to another organization does not move the names
    // that she used through the shared one.
    let own = json!({"host": "azure_devops", "token": "pat-initech", "personal": true,
        "org": format!("{}/initech", w.ado)});
    w.connect(own).await;
    assert_eq!(w.org(&w.as_ana, "shop/app").await.unwrap(), "globex");
    assert_eq!(
        w.org(&w.as_ana, "initech/shop/app").await.unwrap(),
        "initech"
    );
    assert!(w.org(&agent(), "initech/shop/app").await.is_err());
    w.node.stop().await;
}

// ---- A person signs in to GitHub with the app ----

/// A deployment with app 1 on two organizations; the person `octo` reaches
/// the first one.
async fn with_app() -> World {
    let mut on = installed(&[(11, "acme"), (22, "globex")]);
    on.push((33, "asleep".into(), true));
    let mut w = World::new(Fake {
        apps: HashMap::from([("1".into(), on)]),
        people: People {
            reach: vec![11, 33],
            ..Default::default()
        },
        ..Default::default()
    })
    .await;
    let app = json!({"host": "github", "auth": "app", "app_id": "1", "private_key": pem()});
    w.connect(app).await;
    w.app().github_device.set_poll_unit(Duration::ZERO);
    w
}

/// Follows Ben's sign-in as the page does, until it is over.
async fn followed(w: &mut World) -> Value {
    loop {
        let s = w.ben.ok("GET", "/git/sign-in", None).await;
        if s["state"] != "pending" {
            return s;
        }
        tokio::task::yield_now().await;
    }
}

async fn ben_signs_in(w: &mut World) -> String {
    let s = w.ben.ok("POST", "/git/sign-in", Some(json!({}))).await;
    assert_eq!(s["user_code"], "ABCD-1234");
    assert_eq!(s["state"], "pending");
    w.fake.lock().unwrap().people.approved = true;
    let s = followed(w).await;
    assert_eq!(s["state"], "signed_in", "{s}");
    assert_eq!(s["login"], "octo");
    s["connection"].as_str().unwrap().to_string()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_person_signs_in_with_the_app_for_their_own_runs_only() {
    let mut w = with_app().await;
    let id = ben_signs_in(&mut w).await;

    // Ben's own connection. It covers what both Ben and the app reach, and
    // no answer has a token.
    let mine = w.ben.ok("GET", "/git", None).await;
    let c = mine.as_array().unwrap().iter().find(|c| c["id"] == *id);
    let c = c.unwrap();
    assert_eq!((&c["auth"], &c["login"]), (&json!("user"), &json!("octo")));
    assert_eq!(owners(c), ["acme"]);
    assert!(!mine.to_string().contains("ghu_") && !mine.to_string().contains("ghr_"));
    let repos = w.ben.ok("GET", &format!("/git/{id}/repos"), None).await;
    assert_eq!(names(&repos), ["acme/app"]);

    // Ben's runs act as Ben; the agent and Ana act as the app.
    assert_eq!(w.token(&w.as_ben, "acme/app").await.unwrap(), "ghu_1");
    assert_eq!(w.token(&agent(), "acme/app").await.unwrap(), "ghs_11");
    assert_eq!(w.token(&w.as_ana, "acme/app").await.unwrap(), "ghs_11");
    let hers = w.ana.ok("GET", "/git", None).await;
    assert!(!hers.to_string().contains(&id));

    // A second sign-in of the same account renews the connection.
    assert_eq!(ben_signs_in(&mut w).await, id);
    assert_eq!(w.token(&w.as_ben, "acme/app").await.unwrap(), "ghu_2");

    // Sign out: the connection and its tokens are gone.
    w.ben.ok("DELETE", &format!("/git/{id}"), None).await;
    assert_eq!(w.app().secret(&id).await.unwrap(), None);
    w.token(&w.as_ben, "acme/app").await.unwrap_err();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_github_sign_in_renews_its_tokens_one_time_for_all_callers() {
    let mut w = with_app().await;
    let id = ben_signs_in(&mut w).await;
    let t0 = w.app().now();
    const MIN: u64 = 60 * 1000;

    // 8 hours of life: with an hour left the token stays.
    w.app().set_clock(move || t0 + 7 * 60 * MIN);
    assert_eq!(w.token(&w.as_ben, "acme/app").await.unwrap(), "ghu_1");

    // Shortly before the end GitHub does not answer: the token still works.
    w.app().set_clock(move || t0 + 475 * MIN);
    w.fake.lock().unwrap().people.down = true;
    assert_eq!(w.token(&w.as_ben, "acme/app").await.unwrap(), "ghu_1");
    w.fake.lock().unwrap().people.down = false;

    // Many callers at once: GitHub takes the refresh token one time, and
    // each caller gets the new token.
    let calls = (0..8).map(|_| w.token(&w.as_ben, "acme/app"));
    for t in futures_util::future::join_all(calls).await {
        assert_eq!(t.unwrap(), "ghu_2");
    }
    assert_eq!(w.fake.lock().unwrap().people.refreshes, 1);

    // A node that died in a renewal: its claim holds for 30 s, then the
    // next caller renews.
    let stored = w.app().secret(&id).await.unwrap().unwrap();
    let stored: Value = serde_json::from_str(&stored).unwrap();
    let rt = stored["refresh"].as_str().unwrap();
    let dead = TokenRenewal {
        id: format!("gh-{}-0", sha256_hex(rt)),
        created: t0 + 950 * MIN,
    };
    w.app().spaces.insert(DEPLOYMENT, &dead).await.unwrap();
    w.app().set_clock(move || t0 + 951 * MIN);
    assert_eq!(w.token(&w.as_ben, "acme/app").await.unwrap(), "ghu_3");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_revoked_github_sign_in_asks_for_a_new_one() {
    let mut w = with_app().await;
    let id = ben_signs_in(&mut w).await;
    let t0 = w.app().now();
    w.app().set_clock(move || t0 + 9 * 3600 * 1000);

    // GitHub gives no answer: that says nothing about the sign-in.
    w.fake.lock().unwrap().people.down = true;
    let e = w.token(&w.as_ben, "acme/app").await.unwrap_err();
    assert!(e.contains("did not renew your sign-in now"), "{e}");
    assert!(!w.stored(&id).await.ended);
    w.fake.lock().unwrap().people.down = false;

    w.fake.lock().unwrap().people.revoked = true;
    let e = w.token(&w.as_ben, "acme/app").await.unwrap_err();
    assert!(e.contains("sign in to GitHub again"), "{e}");
    assert!(w.stored(&id).await.ended);
    // Ether does not ask GitHub again and again.
    let n = w.fake.lock().unwrap().people.refreshes;
    w.token(&w.as_ben, "acme/app").await.unwrap_err();
    assert_eq!(w.fake.lock().unwrap().people.refreshes, n);

    w.fake.lock().unwrap().people.revoked = false;
    assert_eq!(ben_signs_in(&mut w).await, id);
    assert!(!w.stored(&id).await.ended);
    w.token(&w.as_ben, "acme/app").await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_github_sign_in_says_what_is_missing() {
    // No app: there is nothing to sign in with.
    let mut w = World::new(Fake::default()).await;
    let start = Some(json!({}));
    let (s, v) = w.ben.send("POST", "/git/sign-in", start.clone()).await;
    assert_eq!(s, StatusCode::BAD_GATEWAY);
    assert!(v.to_string().contains("no GitHub App"), "{v}");

    // The app does not allow the device flow: the text names the setting.
    let mut w = with_app().await;
    w.fake.lock().unwrap().people.off = true;
    let (s, v) = w.ben.send("POST", "/git/sign-in", start.clone()).await;
    assert_eq!(s, StatusCode::BAD_GATEWAY);
    assert!(v.to_string().contains("Enable Device Flow"), "{v}");
    w.fake.lock().unwrap().people.off = false;

    // Cancelled: nothing stays, also when the person approves later.
    w.ben.ok("POST", "/git/sign-in", start.clone()).await;
    w.ben.ok("DELETE", "/git/sign-in", None).await;
    let (s, _) = w.ben.send("GET", "/git/sign-in", None).await;
    assert_eq!(s, StatusCode::NOT_FOUND);

    // The node that polls is gone, or the person waits too long.
    w.ben.ok("POST", "/git/sign-in", start).await;
    let t0 = w.app().now();
    w.app().set_clock(move || t0 + 900 * 1000);
    assert_eq!(followed(&mut w).await["state"], "expired");

    // A token given as a sign-in is refused.
    let b = json!({"host": "github", "auth": "user", "token": "ghu_x"});
    let (s, _) = w.ben.send("POST", "/git", Some(b)).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
}
