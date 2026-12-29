//! The private feeds that an owner connects with a stored credential: who
//! may change them, which runs read them, where the credential goes, and
//! the real `npm ci` and `dotnet restore` through the egress proxy.
//!
//! The fake feed is an HTTPS server with a certificate of its own authority,
//! as a company's server has. Its package files are on another host, which
//! refuses a call with a credential.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use axum::body::Body;
use axum::extract::Request;
use axum::http::{StatusCode, response::Parts};
use axum::response::{IntoResponse, Response};
use ether::Node;
use ether::egress_gw::{self, NodeEgress};
use ether::gateway::{self, Route as GwRoute, RunAudit};
use ether_config::config::{EgressConfig, FeedHost, GatewayLimits, NetworkKind, NodeConfig};
use ether_data::model::DEPLOYMENT;
use ether_data::types::{ActsAs, BackendKind, Project, Run};
use ether_mesh::node_id;
use ether_sandbox::sandbox::Secret;
use ether_sandbox::sandbox::egress::{EgressPolicy, EgressProxy, RuledCall};
use ether_trust::{CertBody, ManualWall, Membership, OwnerKey, Spaces, TrustRoot};
use serde_json::{Value, json};
use tempfile::TempDir;

use crate::ado_feeds::{client, has, nupkg, tgz};

const T0: u64 = 1_800_000_000;
const FEED: &str = "packages.example.com";
const FILES: &str = "files.example.net";
const PUBLIC: &str = "public.example.org";
/// No DNS knows it: the gateway would have to look it up.
const INNER: &str = "inner.invalid";
const TOKEN: &str = "pkg-token-7c21";
/// `reader:pkg-token-7c21`.
const BASIC: &str = "Basic cmVhZGVyOnBrZy10b2tlbi03YzIx";

// ---- The fake feed ----

type Seen = Arc<Mutex<Vec<(String, String)>>>;

struct Fake {
    addr: SocketAddr,
    ca: String,
    seen: Seen,
}

impl Fake {
    async fn start() -> Fake {
        let ca_key = rcgen::KeyPair::generate().unwrap();
        let mut p = rcgen::CertificateParams::new(vec![]).unwrap();
        p.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
        p.key_usages = vec![rcgen::KeyUsagePurpose::KeyCertSign];
        p.distinguished_name
            .push(rcgen::DnType::CommonName, "Example company CA");
        let ca = p.self_signed(&ca_key).unwrap();
        let issuer = rcgen::Issuer::from_params(&p, &ca_key);
        let key = rcgen::KeyPair::generate().unwrap();
        let mut leaf =
            rcgen::CertificateParams::new(vec![FEED.into(), FILES.into(), PUBLIC.into()]).unwrap();
        leaf.extended_key_usages = vec![rcgen::ExtendedKeyUsagePurpose::ServerAuth];
        leaf.use_authority_key_identifier_extension = true;
        let leaf = leaf.signed_by(&key, &issuer).unwrap();
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let tls = rustls::ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(
                vec![leaf.der().clone()],
                rustls::pki_types::PrivateKeyDer::try_from(key.serialize_der()).unwrap(),
            )
            .unwrap();
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        let seen = Seen::default();
        let s = seen.clone();
        let app = axum::Router::new().fallback(move |req: Request| {
            let s = s.clone();
            async move { answer(&s, req) }
        });
        let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(tls));
        tokio::spawn(async move {
            while let Ok((s, _)) = l.accept().await {
                let (acceptor, app) = (acceptor.clone(), app.clone());
                tokio::spawn(async move {
                    let Ok(s) = acceptor.accept(s).await else {
                        return;
                    };
                    let app = hyper_util::service::TowerToHyperService::new(app);
                    let _ = hyper::server::conn::http1::Builder::new()
                        .serve_connection(hyper_util::rt::TokioIo::new(s), app)
                        .await;
                });
            }
        });
        Fake {
            addr,
            ca: ca.pem(),
            seen,
        }
    }

    /// The calls since the last `take`: `<method> <host> <path>`, and all that
    /// could be a credential.
    fn take(&self) -> Vec<(String, String)> {
        std::mem::take(&mut self.seen.lock().unwrap())
    }

    fn egress(&self) -> EgressConfig {
        let resolve: BTreeMap<_, _> = [FEED, FILES, PUBLIC]
            .map(|h| (h.to_string(), self.addr))
            .into();
        EgressConfig {
            resolve,
            feeds: vec![FeedHost {
                host: PUBLIC.into(),
                path: None,
                upstream: None,
            }],
            ..Default::default()
        }
    }
}

fn answer(seen: &Seen, req: Request) -> Response {
    let get = |n: &str| {
        let v = req.headers().get(n).map(|v| v.to_str().unwrap());
        v.unwrap_or_default().to_string()
    };
    let creds: String = ["authorization", "cookie", "x-forged", "x-nuget-apikey"]
        .iter()
        .map(|n| get(n))
        .collect();
    let host = get("host");
    let path = req.uri().path().to_string();
    let what = format!("{} {host} {path}", req.method());
    seen.lock().unwrap().push((what, creds.clone()));
    let to = |l: String| (StatusCode::FOUND, [("location", l)]).into_response();
    if host == FILES {
        return match (creds.is_empty(), req.uri().query(), &*path) {
            (true, Some("sig=s1"), "/nupkg") => nupkg().into_response(),
            (true, Some("sig=s1"), "/tgz") => tgz().into_response(),
            (true, Some("sig=s1"), "/more") => to("/more?sig=s1".into()),
            _ => StatusCode::FORBIDDEN.into_response(),
        };
    }
    if creds != format!("Bearer {TOKEN}") && creds != BASIC {
        let h = [("www-authenticate", "Basic realm=packages")];
        return (StatusCode::UNAUTHORIZED, h, "").into_response();
    }
    let root = format!("https://{FEED}");
    let mut r = match &*path {
        "/npm/@acme%2fui" | "/npm/@acme/ui" => axum::Json(json!({
            "name": "@acme/ui", "dist-tags": {"latest": "1.0.0"},
            "versions": {"1.0.0": {"name": "@acme/ui", "version": "1.0.0", "dist": {
                "tarball": format!("{root}/npm/@acme/ui/-/ui-1.0.0.tgz")}}},
        }))
        .into_response(),
        "/npm/@acme/ui/-/ui-1.0.0.tgz" => to(format!("https://{FILES}/tgz?sig=s1")),
        "/nuget/index.json" => axum::Json(json!({"version": "3.0.0", "resources": [
            {"@id": format!("{root}/nuget/flat2/"), "@type": "PackageBaseAddress/3.0.0"},
        ]}))
        .into_response(),
        "/nuget/flat2/demo.lib/index.json" => {
            axum::Json(json!({"versions": ["1.0.0"]})).into_response()
        }
        "/nuget/flat2/demo.lib/1.0.0/demo.lib.1.0.0.nupkg" => {
            to(format!("https://{FILES}/nupkg?sig=s1"))
        }
        "/npm/old" => to(format!("https://{FILES}/tgz?sig=old")),
        "/npm/loop" => to(format!("https://{FILES}/more?sig=s1")),
        "/npm/inner" => to(format!("https://{INNER}/x?sig=s1")),
        "/npm/address" => to("https://169.254.169.254/x".into()),
        "/npm/plain" => to(format!("http://{FILES}/tgz?sig=s1")),
        "/npm/moved" => to("/npm/@acme/ui".into()),
        "/npm/outside" => to("/other/x".into()),
        "/npm/public" => to(format!("https://{PUBLIC}/x")),
        "/npm/forbidden" => StatusCode::FORBIDDEN.into_response(),
        _ => StatusCode::NOT_FOUND.into_response(),
    };
    r.headers_mut()
        .insert("set-cookie", "session=feed".parse().unwrap());
    r
}

// ---- The node, its people and its runs ----

struct Person {
    http: reqwest::Client,
    base: String,
    cookie: String,
}

impl Person {
    async fn join(node: &Node, code: String, name: &str) -> Person {
        let http = reqwest::Client::new();
        let base = format!("http://{}/api/v1", node.http());
        let r = http
            .post(format!("{base}/claim"))
            .json(&json!({"code": code, "name": name}))
            .send()
            .await
            .unwrap();
        let c = r.headers()["set-cookie"].to_str().unwrap();
        let cookie = c.split(';').next().unwrap().to_string();
        Person { http, base, cookie }
    }

    async fn send(&self, method: &str, path: &str, body: Value) -> (u16, Value) {
        let r = self
            .http
            .request(method.parse().unwrap(), format!("{}{path}", self.base))
            .header("cookie", &self.cookie)
            .json(&body)
            .send()
            .await
            .unwrap();
        let status = r.status().as_u16();
        let text = r.text().await.unwrap();
        assert!(!text.contains(TOKEN), "{method} {path}: {text}");
        (status, serde_json::from_str(&text).unwrap_or(Value::Null))
    }

    async fn ok(&self, method: &str, path: &str, body: Value) -> Value {
        let (s, v) = self.send(method, path, body).await;
        assert!((200..300).contains(&s), "{method} {path}: {s} {v}");
        v
    }
}

struct World {
    tmp: TempDir,
    up: Fake,
    node: Node,
    egress: Arc<NodeEgress>,
    ana: Person,
    ben: Person,
}

impl World {
    /// Ana is an owner, Ben is a member; the projects are `web` and `api`.
    async fn new() -> World {
        let up = Fake::start().await;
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
        cfg.egress = up.egress();
        let node = Node::start(&dir, &cfg, Some(member), ManualWall::new(T0))
            .await
            .expect("node starts");
        let (code, _) = node.app().new_claim(true).await.unwrap();
        let ana = Person::join(&node, code, "Ana").await;
        let inv = ana.ok("POST", "/invites", json!({})).await;
        let ben = Person::join(&node, inv["code"].as_str().unwrap().into(), "Ben").await;
        for (n, id) in ["web", "api"].iter().enumerate() {
            let p: Project = serde_json::from_value(json!({
                "id": id, "space": "default", "name": id, "key": id, "repos": [],
                "acts_as": ActsAs::Owner { person: "x".into() }, "members": [],
                "next_item": 1, "created": n + 1,
            }))
            .unwrap();
            node.app().spaces.put("default", &p).await.unwrap();
        }
        let egress = NodeEgress::new(node.app().clone(), "dep-1", up.egress());
        World {
            tmp,
            up,
            node,
            egress,
            ana,
            ben,
        }
    }

    /// Opens a run of `project` and gives the egress key of its sandbox.
    async fn run(&self, project: Option<&str>) -> String {
        let run = format!("run-{}", egress_gw::new_key());
        let r: Run = serde_json::from_value(json!({
            "id": run, "space": "default", "thread": "t", "project": project,
            "acts_as": ActsAs::Owner { person: "x".into() }, "worker": "", "backend": "",
            "model": "", "state": "running", "step": 0, "plan": [], "holder": "",
            "holder_name": "", "lease_epoch": 0, "lease_until": 0, "repos": [],
            "spent_cents": 0, "tokens": 0, "question": null, "error": null,
            "activity": null, "started": 0, "updated": 0,
        }))
        .unwrap();
        self.node.app().spaces.put("default", &r).await.unwrap();
        let token = format!("private-feeds-{run}");
        gateway::open_run(
            &token,
            GwRoute {
                kind: BackendKind::Echo,
                upstream: String::new(),
                secret: None,
                provider: None,
                backend: "be-test".into(),
                person: None,
                azure: None,
                recall: None,
            },
            GatewayLimits::default(),
            RunAudit {
                app: self.node.app().clone(),
                space: "default".into(),
                run,
                calls: 0,
            },
        );
        let key = egress_gw::new_key();
        assert!(gateway::bind_egress(&token, &key, &format!("sb-{key}")));
        key
    }

    /// One call of the sandbox with the key `key`, with everything that it
    /// could try as a credential.
    async fn call(&self, key: &str, method: &str, host: &str, path: &str) -> (Parts, Vec<u8>) {
        let req = Request::builder()
            .method(method)
            .uri(path)
            .header("authorization", "Basic ZnJvbTpzYW5kYm94")
            .header("cookie", "from=the-sandbox")
            .header("x-nuget-apikey", "from-the-sandbox")
            .header("x-forged", "from-the-sandbox")
            .body(Body::empty())
            .unwrap();
        let call = RuledCall {
            sandbox: format!("sb-{key}"),
            key: Some(Secret::new(key.to_string())),
            host: host.into(),
            plain: false,
        };
        let (head, body) = self.egress.serve_ruled(call, req).await.into_parts();
        let body = axum::body::to_bytes(body, 1 << 20).await.unwrap();
        let all = format!("{head:?}{}", String::from_utf8_lossy(&body));
        for t in [TOKEN, BASIC, "session=feed", "www-authenticate", "sig="] {
            assert!(!all.contains(t), "{t} in {method} {path}: {all}");
        }
        (head, body.to_vec())
    }

    async fn status(&self, key: &str, path: &str) -> u16 {
        self.call(key, "GET", FEED, path).await.0.status.as_u16()
    }

    /// The feed of the tests: `path`, for `projects`, or for every run.
    async fn feed(&self, path: &str, projects: &[&str]) -> String {
        let f = json!({"name": "Company", "host": FEED, "path": path, "auth": "bearer",
            "credential": TOKEN, "ca": self.up.ca, "everywhere": projects.is_empty(),
            "projects": projects});
        let f = self.ana.ok("POST", "/private-feeds", f).await;
        f["id"].as_str().unwrap().to_string()
    }
}

fn why(body: &[u8]) -> String {
    let v: Value = serde_json::from_slice(body).unwrap();
    v["error"].as_str().unwrap().to_string()
}

#[tokio::test(flavor = "multi_thread")]
async fn an_owner_connects_changes_and_removes_a_feed() {
    let w = World::new().await;
    let new = |change: Value| {
        let mut f = json!({"name": "Company", "host": FEED, "auth": "basic", "user": "reader",
            "credential": TOKEN, "ca": w.up.ca, "projects": ["web", "gone"]});
        for (k, v) in change.as_object().unwrap() {
            f[k] = v.clone();
        }
        f
    };
    // A member sees and changes nothing.
    for (m, p) in [
        ("GET", "/private-feeds"),
        ("POST", "/private-feeds"),
        ("PATCH", "/private-feeds/x"),
        ("DELETE", "/private-feeds/x"),
        ("POST", "/private-feeds/x/check"),
    ] {
        let body = if p.ends_with('x') {
            json!({})
        } else {
            new(json!({}))
        };
        assert_eq!(w.ben.send(m, p, body).await.0, 403, "{m} {p}");
    }
    for bad in [
        json!({"name": " "}),
        json!({"host": "github.com"}),
        json!({"host": "*.example.com"}),
        json!({"path": "/a/../b"}),
        json!({"user": ""}),
        json!({"credential": ""}),
        json!({"ca": "-----BEGIN PRIVATE KEY-----"}),
        json!({"projects": []}),
        json!({"projects": ["gone"]}),
    ] {
        let (s, _) = w.ana.send("POST", "/private-feeds", new(bad.clone())).await;
        assert_eq!(s, 400, "{bad}");
    }
    let list = w.ana.ok("GET", "/private-feeds", Value::Null).await;
    assert_eq!(list, json!([]));

    let f = w.ana.ok("POST", "/private-feeds", new(json!({}))).await;
    assert_eq!(f["projects"], json!(["web"]));
    let at = format!("/private-feeds/{}", f["id"].as_str().unwrap());
    let check = async || {
        let c = w.ana.ok("POST", &format!("{at}/check"), json!({})).await;
        (
            c["result"].as_str().unwrap().to_string(),
            c["status"].clone(),
        )
    };
    // The root says 404 to everybody, and the credential is not refused.
    assert_eq!(check().await, ("good".into(), json!(404)));
    w.ana.ok("PATCH", &at, json!({"path": "/nuget"})).await;
    assert_eq!(check().await, ("good".into(), json!(200)));
    w.ana.ok("PATCH", &at, json!({"credential": "old"})).await;
    assert_eq!(check().await, ("refused".into(), json!(401)));
    w.ana.ok("PATCH", &at, json!({"ca": ""})).await;
    assert_eq!(check().await, ("certificate".into(), Value::Null));
    let f = json!({"name": "Packages", "path": "", "everywhere": true});
    let f = w.ana.ok("PATCH", &at, f).await;
    assert_eq!(
        (&f["name"], &f["path"], &f["ca"], &f["projects"]),
        (&json!("Packages"), &Value::Null, &Value::Null, &json!([]))
    );

    w.ana.ok("DELETE", &at, Value::Null).await;
    let list = w.ana.ok("GET", "/private-feeds", Value::Null).await;
    assert_eq!(list, json!([]));
    let id = f["id"].as_str().unwrap();
    assert_eq!(w.node.app().secret(id).await.unwrap(), None);
    w.node.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn only_the_runs_of_the_chosen_projects_read_the_feed() {
    let w = World::new().await;
    let (web, api, chat) = (
        w.run(Some("web")).await,
        w.run(Some("api")).await,
        w.run(None).await,
    );
    let npm = "/npm/@acme%2fui";
    assert_eq!(w.status(&web, npm).await, 403, "no feed is there yet");
    let id = w.feed("/npm", &["web"]).await;
    let hosts = async |p: Option<&str>| {
        let app = w.node.app();
        app.private_feeds.hosts(app, p).await.unwrap()
    };
    assert_eq!(hosts(Some("web")).await, [FEED]);
    assert!(hosts(Some("api")).await.is_empty() && hosts(None).await.is_empty());

    assert_eq!(w.status(&web, npm).await, 200);
    let want = (format!("GET {FEED} {npm}"), format!("Bearer {TOKEN}"));
    assert_eq!(w.up.take(), [want]);
    // Another project, a personal chat, another path, a path that leaves the
    // feed, and a write: nothing goes out.
    for key in [&api, &chat] {
        let (h, body) = w.call(key, "GET", FEED, npm).await;
        assert_eq!(h.status, 403);
        assert!(why(&body).contains("open to this project"));
    }
    for p in [
        "/nuget/index.json",
        "/npm/../nuget/index.json",
        "/npm/%2e%2e/x",
    ] {
        assert_eq!(w.status(&web, p).await, 403, "{p}");
    }
    for m in ["POST", "PUT", "DELETE"] {
        let (h, body) = w.call(&web, m, FEED, npm).await;
        assert_eq!(h.status, 405);
        assert!(why(&body).contains("read only"));
    }
    assert_eq!(w.up.take(), []);

    // For every run, and then no more.
    let at = format!("/private-feeds/{id}");
    w.ana.ok("PATCH", &at, json!({"everywhere": true})).await;
    for key in [&web, &api, &chat] {
        assert_eq!(w.status(key, npm).await, 200);
    }
    w.ana.ok("DELETE", &at, Value::Null).await;
    w.up.take();
    assert_eq!(w.status(&web, npm).await, 403);
    assert_eq!(w.up.take(), []);
    w.node.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_credential_goes_to_the_feed_and_nowhere_else() {
    let w = World::new().await;
    let web = w.run(Some("web")).await;
    w.feed("/npm", &["web"]).await;
    let get = async |path: &str| {
        let (h, body) = w.call(&web, "GET", FEED, path).await;
        let to = h.headers.get("location").map(|v| v.to_str().unwrap());
        (h.status.as_u16(), to.map(String::from), body)
    };
    let file = "/npm/@acme/ui/-/ui-1.0.0.tgz";
    assert_eq!(get(file).await, (200, None, tgz()));
    assert_eq!(
        w.up.take(),
        [
            (format!("GET {FEED} {file}"), format!("Bearer {TOKEN}")),
            (format!("GET {FILES} /tgz"), String::new()),
        ]
    );
    // The sandbox goes on itself where it may read.
    let (s, to, _) = get("/npm/moved").await;
    assert_eq!((s, to), (302, Some(format!("https://{FEED}/npm/@acme/ui"))));
    let (s, to, _) = get("/npm/public").await;
    assert_eq!((s, to), (302, Some(format!("https://{PUBLIC}/x"))));
    w.up.take();
    // No other place gets a call.
    for (path, says) in [
        ("/npm/outside", "not open to this project"),
        ("/npm/inner", "an owner adds it as a feed too"),
        ("/npm/address", "does not follow"),
        ("/npm/plain", "does not follow"),
    ] {
        let (s, to, body) = get(path).await;
        assert_eq!((s, to), (502, None), "{path}");
        assert!(why(&body).contains(says), "{path}: {}", why(&body));
        assert_eq!(w.up.take().len(), 1, "{path}");
    }
    let (s, _, body) = get("/npm/loop").await;
    assert!(s == 502 && why(&body).contains("too often"));
    let (s, _, body) = get("/npm/old").await;
    assert!(s == 502 && why(&body).contains("answers 403"));
    let (s, _, body) = get("/npm/forbidden").await;
    assert!(s == 403 && why(&body).contains("the right to read"));
    assert_eq!(get("/npm/none").await.0, 404);
    w.node.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refused_credential_is_in_the_inbox_until_there_is_a_new_one() {
    let w = World::new().await;
    let web = w.run(Some("web")).await;
    let id = w.feed("/npm", &["web"]).await;
    let at = format!("/private-feeds/{id}");
    let look = async || {
        let app = w.node.app();
        ether::problems::keep(app).await.unwrap();
        ether::problems::reconcile(app).await.unwrap();
        let of = async |p: &Person| {
            let all = p.ok("GET", "/inbox", Value::Null).await;
            all.as_array()
                .unwrap()
                .iter()
                .filter(|i| i["about"]["cause"] == "package_feed" && i["resolved"].is_null())
                .map(|i| i["about"]["subject"].as_str().unwrap().to_string())
                .collect::<Vec<_>>()
        };
        (of(&w.ana).await, of(&w.ben).await)
    };
    let none = || (vec![], vec![]);
    assert_eq!(w.status(&web, "/npm/@acme/ui").await, 200);
    assert_eq!(look().await, none());
    w.ana.ok("PATCH", &at, json!({"credential": "old"})).await;
    let (h, body) = w.call(&web, "GET", FEED, "/npm/@acme/ui").await;
    assert_eq!(h.status, 403);
    assert!(why(&body).contains("Settings, Private packages"));
    assert_eq!(look().await, (vec![id.clone()], vec![]));
    w.ana.ok("PATCH", &at, json!({"credential": TOKEN})).await;
    assert_eq!(look().await, none());
    // The object of a removed feed leaves no fault.
    w.ana.ok("DELETE", &at, Value::Null).await;
    assert_eq!(look().await, none());
    let left = &w.node.app().spaces;
    let left = left
        .query(
            DEPLOYMENT,
            ether_data::model::Query::List {
                kind: "fault".into(),
                parent: None,
                after: None,
                limit: None,
                desc: false,
            },
        )
        .await
        .unwrap();
    assert_eq!(left, json!([]));
    w.node.stop().await;
}

/// The repository's normal `.npmrc` and `nuget.config`, with no credential.
/// See the same test of Azure Artifacts for when a client is skipped.
#[tokio::test(flavor = "multi_thread")]
async fn npm_ci_and_dotnet_restore_read_a_private_feed() {
    let w = World::new().await;
    let web = w.run(Some("web")).await;
    w.feed("", &["web"]).await;
    let proxy = EgressProxy::new();
    assert!(proxy.set_hooks(w.egress.clone()));
    let app = w.node.app();
    let hosts = app.private_feeds.hosts(app, Some("web")).await.unwrap();
    let policy = EgressPolicy::deny_all().with_ruled(hosts, vec![], Secret::new(web.clone()));
    let addr = proxy
        .open(&format!("sb-{web}"), policy, [127, 0, 0, 1].into())
        .await
        .unwrap();
    let dir = w.tmp.path().join("work");
    std::fs::create_dir_all(&dir).unwrap();
    let ca = dir.join("ca.pem");
    std::fs::write(&ca, w.egress.ca().await.unwrap().cert_pem()).unwrap();
    let write = |name: &str, text: String| std::fs::write(dir.join(name), text).unwrap();
    write("empty", String::new());
    write(".npmrc", format!("@acme:registry=https://{FEED}/npm/\n"));
    write(
        "package.json",
        json!({"name": "app", "version": "1.0.0", "dependencies": {"@acme/ui": "1.0.0"}})
            .to_string(),
    );
    write(
        "package-lock.json",
        json!({"name": "app", "version": "1.0.0", "lockfileVersion": 3, "requires": true,
        "packages": {
            "": {"name": "app", "version": "1.0.0", "dependencies": {"@acme/ui": "1.0.0"}},
            "node_modules/@acme/ui": {"version": "1.0.0",
                "resolved": format!("https://{FEED}/npm/@acme/ui/-/ui-1.0.0.tgz")},
        }})
        .to_string(),
    );
    write(
        "nuget.config",
        format!(
            r#"<configuration><packageSources><clear /><add key="company" value="https://{FEED}/nuget/index.json" /></packageSources></configuration>"#
        ),
    );
    write(
        "app.csproj",
        r#"<Project Sdk="Microsoft.NET.Sdk"><PropertyGroup><TargetFramework>netMAJOR.0</TargetFramework><UseAppHost>false</UseAppHost></PropertyGroup><ItemGroup><PackageReference Include="Demo.Lib" Version="1.0.0" /></ItemGroup></Project>"#
            .into(),
    );
    let http = format!("http://{addr}");
    if has("npm") {
        let (good, text) = client(&dir, &http, &ca, "npm ci && npm view @acme/ui version").await;
        assert!(good && text.contains("1.0.0"), "{text}");
        let ui = dir.join("node_modules/@acme/ui/index.js");
        assert!(std::fs::read_to_string(ui).unwrap().contains("the ui"));
        println!("npm ci: done");
    } else {
        eprintln!("skipped: no npm");
    }
    let restore = "sed -i s/MAJOR/$(dotnet --version | cut -d. -f1)/ app.csproj && dotnet restore";
    if ether_os::Os::current() == ether_os::Os::Linux && has("dotnet") {
        let (good, text) = client(&dir, &http, &ca, restore).await;
        assert!(good, "the proxy is {http}: {text}");
        assert!(dir.join("nuget/demo.lib/1.0.0/content/readme.txt").exists());
        println!("dotnet restore: done");
    } else {
        eprintln!("skipped: no dotnet with SSL_CERT_FILE");
    }
    for (what, creds) in w.up.take() {
        let want = if what.contains(FILES) {
            String::new()
        } else {
            format!("Bearer {TOKEN}")
        };
        assert_eq!(creds, want, "{what}");
    }
    w.node.stop().await;
}
