//! The private feeds that an owner connects with a stored credential, in a
//! whole node: the egress gateway, the Inbox, and the real `npm ci` and
//! `dotnet restore` through the egress proxy. Who may change a feed, who reads
//! it and where the credential goes is in the tests of `ether-feeds`, which has
//! the fake feed too.

use std::sync::Arc;

use axum::body::Body;
use axum::extract::Request;
use axum::http::response::Parts;
use ether::Node;
use ether_core::refusals::keep;
use ether_data::model::DEPLOYMENT;
use ether_data::parts::GatewayLimits;
use ether_data::types::{
    ActsAs, BackendKind, FeedAuth, PrivateFeed, Project, Run, Secret as Stored,
};
use ether_data::util::now_ms;
use ether_egress::settings::{EgressConfig, FeedHost};
use ether_egress::{self as egress_gw, NodeEgress};
use ether_feeds::testing::{BASIC, FEED, FILES, FakeCompany, PUBLIC, TOKEN};
use ether_mesh::node_id;
use ether_run_tokens::{self as run_tokens, Route as GwRoute, RunAudit};
use ether_sandbox::sandbox::Secret;
use ether_sandbox::sandbox::egress::{EgressPolicy, EgressProxy, RuledCall};
use ether_trust::{CertBody, ManualWall, Membership, OwnerKey, Spaces, TrustRoot};
use serde_json::{Value, json};
use tempfile::TempDir;

use crate::ado_feeds::{client, has};
use crate::test_node;

const T0: u64 = 1_800_000_000;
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

fn egress(up: &FakeCompany) -> EgressConfig {
    EgressConfig {
        resolve: up.resolve(),
        feeds: vec![FeedHost {
            host: PUBLIC.into(),
            path: None,
            upstream: None,
        }],
        ..Default::default()
    }
}

struct World {
    tmp: TempDir,
    up: FakeCompany,
    node: Node,
    egress: Arc<NodeEgress>,
    ana: Person,
    ben: Person,
}

impl World {
    /// Ana is an owner, Ben is a member; the projects are `web` and `api`.
    async fn new() -> World {
        let up = FakeCompany::start().await;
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
        cfg.egress = egress(&up);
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
        let egress = ether::egress::gateway(node.app(), "dep-1", egress(&up));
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
        run_tokens::open_run(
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
                core: self.node.app().core.clone(),
                space: "default".into(),
                run,
                calls: 0,
            },
        );
        let key = egress_gw::new_key();
        assert!(run_tokens::bind_egress(&token, &key, &format!("sb-{key}")));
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

    /// The feeds with an open problem, in the Inbox of Ana and of Ben.
    async fn problems(&self) -> (Vec<String>, Vec<String>) {
        let app = self.node.app();
        keep(app).await.unwrap();
        app.problems.reconcile().await.unwrap();
        let of = async |p: &Person| {
            let all = p.ok("GET", "/inbox", Value::Null).await;
            all.as_array()
                .unwrap()
                .iter()
                .filter(|i| i["about"]["cause"] == "package_feed" && i["resolved"].is_null())
                .map(|i| i["about"]["subject"].as_str().unwrap().to_string())
                .collect::<Vec<_>>()
        };
        (of(&self.ana).await, of(&self.ben).await)
    }
}

fn why(body: &[u8]) -> String {
    let v: Value = serde_json::from_slice(body).unwrap();
    v["error"].as_str().unwrap().to_string()
}

/// What the gateway adds to the reads of the crate `ether-feeds`: it finds the
/// run of the sandbox, and it knows the other hosts.
#[tokio::test(flavor = "multi_thread")]
async fn the_gateway_reads_the_feeds_of_the_project_of_the_run() {
    let w = World::new().await;
    let (web, chat) = (w.run(Some("web")).await, w.run(None).await);
    let npm = "/npm/@acme%2fui";
    assert_eq!(w.status(&web, npm).await, 403, "no feed is there yet");
    w.feed("/npm", &["web"]).await;
    assert_eq!(w.status(&web, npm).await, 200);
    // The sandbox of a run of this project gets the host too.
    let of_runs = &w.node.app().runs.private_feeds;
    assert_eq!(of_runs.hosts(Some("web")).await.unwrap(), [FEED, PUBLIC]);
    assert_eq!(of_runs.hosts(None).await.unwrap(), [PUBLIC]);
    let want = (format!("GET {FEED} {npm}"), format!("Bearer {TOKEN}"));
    assert_eq!(w.up.take(), [want]);
    let (h, body) = w.call(&chat, "GET", FEED, npm).await;
    assert_eq!(h.status, 403);
    assert!(why(&body).contains("open to this project"));
    assert_eq!(w.call(&web, "PUT", FEED, npm).await.0.status, 405);
    assert_eq!(w.up.take(), []);
    // The other rules of the gateway open this host, so the sandbox goes there.
    let (h, _) = w.call(&web, "GET", FEED, "/npm/public").await;
    assert_eq!(h.status, 302);
    assert_eq!(h.headers["location"], format!("https://{PUBLIC}/x"));
    w.node.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_inbox_keeps_the_promises_of_the_problems() {
    let w = World::new().await;
    let core = &w.node.app().core;
    let id = "pf_contract";
    let open = async || w.problems().await.0;
    let feed = PrivateFeed {
        id: id.into(),
        name: "Contract".into(),
        host: "contract.example.com".into(),
        path: None,
        auth: FeedAuth::Bearer,
        user: None,
        ca: None,
        everywhere: true,
        projects: vec![],
        created: 1,
    };
    core.set_secret(id, "first").await.unwrap();
    core.spaces.put(DEPLOYMENT, &feed).await.unwrap();
    let has = async || open().await.iter().any(|f| f == id);
    // What a refusal and a good answer say, and what the others do not.
    for (status, want) in [
        (403, false),
        (404, false),
        (401, true),
        (403, true),
        (500, true),
        (200, false),
        (404, false),
        (401, true),
    ] {
        core.refusals.status(id, status);
        assert_eq!(has().await, want, "after {status}");
    }
    // The new credential is newer than the refusal.
    let refused = now_ms();
    while now_ms() == refused {
        tokio::task::yield_now().await;
    }
    core.set_secret(id, "second").await.unwrap();
    core.refusals.wake();
    assert!(!has().await, "a new credential ends the problem");
    core.refusals.status(id, 200);
    assert!(!has().await);
    core.refusals.status(id, 401);
    assert!(has().await);
    core.spaces
        .delete::<PrivateFeed>(DEPLOYMENT, id)
        .await
        .unwrap();
    core.spaces.delete::<Stored>(DEPLOYMENT, id).await.unwrap();
    core.refusals.wake();
    assert!(!has().await, "a feed that is gone has no problem");
    w.node.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refused_credential_is_in_the_inbox_until_there_is_a_new_one() {
    let w = World::new().await;
    let web = w.run(Some("web")).await;
    let id = w.feed("/npm", &["web"]).await;
    let at = format!("/private-feeds/{id}");
    let look = async || w.problems().await;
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
                after_id: None,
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
    let hosts = w.node.app().private_feeds.hosts(Some("web")).await.unwrap();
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
