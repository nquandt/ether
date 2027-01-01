//! The feeds that an owner connects with a stored credential: who may change
//! them, which runs read them, and where the credential goes.

use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, response::Parts};
use ether_core::refusals::{is_refused, keep};
use ether_data::model::DEPLOYMENT;
use ether_data::types::{
    ActsAs, BackendKind, FeedAuth, PrivateFeed, Project, PublicHostChange, Run,
};
use ether_egress::testing::{FakeIdentity, PackagesWorld, private_packages_contract};
use ether_egress::{PublicHostDecision, Reader, closed};
use ether_feeds::testing::{BASIC, FEED, FILES, FakeAzure, FakeCompany, PUBLIC, TOKEN, tgz};
use ether_feeds::{
    CAP_PRIVATE_FEEDS, CAP_PUBLIC_HOSTS, FORWARD, Found, PrivateFeeds, PublicFeedsConfig,
    SandboxFeeds, refused_public_host_statuses, routes,
};
use ether_git::ado_feeds::{PKGS, parse};
use ether_http::{Runs, rule};
use ether_testkit::{Client, Someone, TestCore, core, gate, person};
use serde_json::{Value, json};
use tower::ServiceExt;

use crate::{answer, from_sandbox, reason};

fn active_run_token(token: &str) {
    ether_run_tokens::open(
        token,
        ether_run_tokens::Route {
            kind: BackendKind::Echo,
            upstream: "http://example.test".into(),
            secret: None,
            provider: None,
            backend: "echo".into(),
            person: None,
            azure: None,
            recall: None,
        },
    );
}

struct World {
    core: TestCore,
    up: FakeCompany,
    feeds: Arc<PrivateFeeds>,
    router: Router,
    ana: Someone,
    ben: Someone,
}

impl World {
    /// Ana is an owner, Ben is a member; the projects are `web` and `api`.
    async fn new(name: &str) -> World {
        Self::with_lock(name, false).await
    }

    async fn with_lock(name: &str, locked: bool) -> World {
        Self::with_hosts(name, locked, vec![]).await
    }

    async fn with_hosts(name: &str, locked: bool, configured: Vec<String>) -> World {
        Self::with_policy(name, locked, "none", configured).await
    }

    async fn with_package_setting(name: &str, locked: bool, packages: &str) -> World {
        Self::with_policy(name, locked, packages, vec![]).await
    }

    async fn with_policy(
        name: &str,
        locked: bool,
        packages: &str,
        configured: Vec<String>,
    ) -> World {
        let core = core(name).await;
        let up = FakeCompany::start().await;
        let public_config = PublicFeedsConfig {
            locked,
            packages: packages.into(),
            feeds: configured
                .into_iter()
                .map(|host| ether_egress::settings::FeedHost {
                    host,
                    path: Some("/packages/".into()),
                    upstream: Some("https://mirror.example.test".into()),
                })
                .collect(),
        };
        let feeds =
            PrivateFeeds::with_public_hosts(core.clone(), gate(&core), up.resolve(), public_config);
        let router = routes().with_state(feeds.clone()).split_for_parts().0;
        let ana = person(&core, "Ana", true).await;
        let ben = person(&core, "Ben", false).await;
        for (n, id) in ["web", "api"].iter().enumerate() {
            let p: Project = serde_json::from_value(json!({
                "id": id, "space": "default", "name": id, "key": id, "repos": [],
                "acts_as": ActsAs::Owner { person: "x".into() }, "members": [],
                "next_item": 1, "created": n + 1,
            }))
            .unwrap();
            core.spaces.put("default", &p).await.unwrap();
        }
        World {
            core,
            up,
            feeds,
            router,
            ana,
            ben,
        }
    }

    async fn no_session(&self, token: &str) -> u16 {
        self.no_session_request(
            token,
            "POST",
            "/public-hosts",
            r#"{"host":"packages.example.com"}"#,
        )
        .await
    }

    async fn no_session_request(&self, token: &str, method: &str, path: &str, body: &str) -> u16 {
        let req = Request::builder()
            .method(method)
            .uri(path)
            .header("authorization", format!("Bearer {token}"))
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        self.router
            .clone()
            .oneshot(req)
            .await
            .unwrap()
            .status()
            .as_u16()
    }

    async fn send(&self, who: &Someone, method: &str, path: &str, body: Value) -> (u16, Value) {
        let mut c = Client::direct(self.router.clone()).signed_in(who);
        let (status, v) = c.send(method, path, Some(body)).await;
        assert!(!v.to_string().contains(TOKEN), "{method} {path}: {v}");
        (status.as_u16(), v)
    }

    /// A call of Ana that must work.
    async fn ok(&self, method: &str, path: &str, body: Value) -> Value {
        let (s, v) = self.send(&self.ana, method, path, body).await;
        assert!((200..300).contains(&s), "{method} {path}: {s} {v}");
        v
    }

    /// The feeds with a refused credential.
    async fn refused(&self) -> Vec<String> {
        keep(&self.core).await.unwrap();
        let mut out = Vec::new();
        let feeds = self.core.spaces.every::<PrivateFeed>(DEPLOYMENT, None);
        for f in feeds.await.unwrap() {
            if is_refused(&self.core, &f.id).await.unwrap() {
                out.push(f.id);
            }
        }
        out
    }

    /// Whether something woke the look for problems since the last time.
    async fn woken(&self) -> bool {
        let woken = self.core.refusals.woken();
        tokio::time::timeout(Duration::ZERO, woken).await.is_ok()
    }

    /// A run of `project`.
    async fn run(&self, project: Option<&str>) -> Reader {
        let run = format!("run-{}", project.unwrap_or("chat"));
        let r: Run = serde_json::from_value(json!({
            "id": run, "space": "default", "thread": "t", "project": project,
            "acts_as": ActsAs::Owner { person: "x".into() }, "worker": "", "backend": "",
            "model": "", "state": "running", "step": 0, "plan": [], "holder": "",
            "holder_name": "", "lease_epoch": 0, "lease_until": 0, "repos": [],
            "spent_cents": 0, "tokens": 0, "question": null, "error": null,
            "activity": null, "started": 0, "updated": 0,
        }))
        .unwrap();
        self.core.spaces.put("default", &r).await.unwrap();
        Reader {
            space: "default".into(),
            run,
        }
    }

    async fn found(&self, run: &Reader, path: &str) -> Found {
        self.feeds.find(Some(run), FEED, path).await.unwrap()
    }

    /// One call of the sandbox of `run` to the feed, as the gateway passes it
    /// on. The run may read `PUBLIC` by the other rules of the gateway.
    async fn call(&self, run: &Reader, method: &str, path: &str) -> (Parts, Vec<u8>) {
        let r = match self.found(run, path).await {
            Found::Feed(o) => {
                let req = from_sandbox(method, path);
                let public = |h: &str| -> std::pin::Pin<
                    Box<dyn std::future::Future<Output = bool> + Send>,
                > {
                    let allowed = h == PUBLIC;
                    Box::pin(async move { allowed })
                };
                self.feeds.read(Some(run), &o, &public, req).await
            }
            Found::Closed => closed(FEED),
            Found::None => panic!("no feed is on {FEED}"),
        };
        let secrets = [TOKEN, BASIC, "session=feed", "www-authenticate", "sig="];
        answer(r, &secrets).await
    }

    async fn status(&self, run: &Reader, path: &str) -> u16 {
        self.call(run, "GET", path).await.0.status.as_u16()
    }

    /// The feed of the tests: `path`, for `projects`, or for every run.
    async fn feed(&self, path: &str, projects: &[&str]) -> String {
        let f = json!({"name": "Company", "host": FEED, "path": path, "auth": "bearer",
            "credential": TOKEN, "ca": self.up.ca, "everywhere": projects.is_empty(),
            "projects": projects});
        let f = self.ok("POST", "/private-feeds", f).await;
        f["id"].as_str().unwrap().to_string()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_owner_connects_changes_and_removes_a_feed() {
    let w = World::new("feeds-owner").await;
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
        assert_eq!(w.send(&w.ben, m, p, body).await.0, 403, "{m} {p}");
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
        let (s, _) = w
            .send(&w.ana, "POST", "/private-feeds", new(bad.clone()))
            .await;
        assert_eq!(s, 400, "{bad}");
    }
    let list = w.ok("GET", "/private-feeds", Value::Null).await;
    assert_eq!(list, json!([]));

    let f = w.ok("POST", "/private-feeds", new(json!({}))).await;
    assert_eq!(f["projects"], json!(["web"]));
    let at = format!("/private-feeds/{}", f["id"].as_str().unwrap());
    let check = async || {
        let c = w.ok("POST", &format!("{at}/check"), json!({})).await;
        (
            c["result"].as_str().unwrap().to_string(),
            c["status"].clone(),
        )
    };
    // The root says 404 to everybody, and the credential is not refused.
    assert_eq!(check().await, ("good".into(), json!(404)));
    w.ok("PATCH", &at, json!({"path": "/nuget"})).await;
    assert_eq!(check().await, ("good".into(), json!(200)));
    w.ok("PATCH", &at, json!({"credential": "old"})).await;
    assert_eq!(check().await, ("refused".into(), json!(401)));
    w.ok("PATCH", &at, json!({"ca": ""})).await;
    assert_eq!(check().await, ("certificate".into(), Value::Null));
    let f = json!({"name": "Packages", "path": "", "everywhere": true});
    let f = w.ok("PATCH", &at, f).await;
    assert_eq!(
        (&f["name"], &f["path"], &f["ca"], &f["projects"]),
        (&json!("Packages"), &Value::Null, &Value::Null, &json!([]))
    );

    w.ok("DELETE", &at, Value::Null).await;
    let list = w.ok("GET", "/private-feeds", Value::Null).await;
    assert_eq!(list, json!([]));
    let id = f["id"].as_str().unwrap();
    assert_eq!(w.core.secret(id).await.unwrap(), None);
}

#[tokio::test(flavor = "multi_thread")]
async fn only_an_owner_can_add_public_hosts_and_each_add_is_audit_data() {
    let w = World::new("public-hosts-owner").await;
    for (method, path) in [
        ("GET", "/public-hosts"),
        ("POST", "/public-hosts"),
        ("DELETE", "/public-hosts/not-a-host"),
    ] {
        assert_eq!(
            w.send(&w.ben, method, path, json!({"host":"packages.example.com"}))
                .await
                .0,
            403
        );
    }
    let before = w.ok("GET", "/public-hosts", Value::Null).await;
    assert_eq!(before["locked"], false);
    assert_eq!(before["package_setting"], "none");
    assert_eq!(before["configured_feeds"], json!([]));
    assert_eq!(before["hosts"], json!([]));
    assert_eq!(before["entries"], json!([]));
    assert_eq!(before["changes"], json!([]));
    assert_eq!(
        before["presets"].as_array().unwrap().len(),
        ether_egress::settings::feeds::PRESETS.len()
    );
    for host in [
        "github.com",
        "raw.githubusercontent.com",
        "pkgs.dev.azure.com",
        "*.packages.example.com",
        "127.0.0.1",
        "169.254.169.254",
        "https://packages.example.com",
        "packages.example.com:8443",
        "packages.example.com/path",
        "bad..example.com",
    ] {
        let (status, _) = w
            .send(&w.ana, "POST", "/public-hosts", json!({"host":host}))
            .await;
        assert_eq!(status, 400, "{host}");
    }
    let added = w
        .ok(
            "POST",
            "/public-hosts",
            json!({"host":" Packages.Example.com. "}),
        )
        .await;
    assert_eq!(added["host"], "packages.example.com");
    assert_eq!(added["added_by"], w.ana.id);
    assert_eq!(added["added_by_name"], "Ana");
    assert_eq!(added["active"], true);
    assert!(added["created"].as_u64().unwrap() > 0);
    let again = w
        .ok(
            "POST",
            "/public-hosts",
            json!({"host":"packages.example.com"}),
        )
        .await;
    assert_eq!(
        again, added,
        "adding an existing host does not make another change"
    );

    let list = w.ok("GET", "/public-hosts", Value::Null).await;
    assert_eq!(list["hosts"], json!(["packages.example.com"]));
    assert_eq!(list["entries"].as_array().unwrap().len(), 1);
    assert_eq!(list["changes"].as_array().unwrap().len(), 1);
    let audit: Vec<PublicHostChange> = w.core.spaces.every(DEPLOYMENT, None).await.unwrap();
    assert_eq!(
        audit.len(),
        1,
        "the immutable change row is the audit record"
    );
    assert_eq!(w.feeds.hosts(None).await.unwrap(), ["packages.example.com"]);
    assert!(matches!(
        w.feeds
            .public_host("PACKAGES.EXAMPLE.COM.", None)
            .await
            .unwrap(),
        PublicHostDecision::Open(_)
    ));
    let other_node = PrivateFeeds::with_public_hosts(
        w.core.clone(),
        gate(&w.core),
        w.up.resolve(),
        PublicFeedsConfig {
            locked: false,
            packages: "none".into(),
            feeds: vec![],
        },
    );
    assert_eq!(
        other_node.hosts(None).await.unwrap(),
        ["packages.example.com"]
    );

    let id = added["id"].as_str().unwrap();
    assert_eq!(
        w.send(
            &w.ana,
            "DELETE",
            &format!("/public-hosts/{id}"),
            Value::Null
        )
        .await
        .0,
        204
    );
    let list = w.ok("GET", "/public-hosts", Value::Null).await;
    assert!(list["entries"][0]["active"] == false);
    assert_eq!(list["changes"].as_array().unwrap().len(), 2);
    assert_eq!(list["changes"][0]["action"], "closed");
    assert!(matches!(
        w.feeds
            .public_host("packages.example.com", None)
            .await
            .unwrap(),
        PublicHostDecision::Closed
    ));
    assert!(w.feeds.hosts(None).await.unwrap().is_empty());

    // Reopening a closed host creates a new audit event, not a second row.
    w.ok(
        "POST",
        "/public-hosts",
        json!({"host":"packages.example.com"}),
    )
    .await;
    let list = w.ok("GET", "/public-hosts", Value::Null).await;
    assert_eq!(list["entries"].as_array().unwrap().len(), 1);
    assert_eq!(list["changes"].as_array().unwrap().len(), 3);

    let preset = World::with_hosts(
        "public-hosts-preset",
        false,
        vec!["packages.default.example.com".into()],
    )
    .await;
    assert_eq!(
        preset
            .send(
                &preset.ana,
                "POST",
                "/public-hosts",
                json!({"host":"packages.default.example.com"})
            )
            .await
            .0,
        400
    );
    assert!(preset.feeds.public_hosts().await.unwrap().is_empty());

    // There is no replacement route or alternate method to change an entry.
    let (status, _) = w.send(&w.ana, "PATCH", "/public-hosts", json!({})).await;
    assert_eq!(status, 405);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_public_host_cannot_overlap_a_private_feed() {
    let w = World::new("public-hosts-private-overlap").await;
    let private = w
        .ok(
            "POST",
            "/private-feeds",
            json!({
                "name":"Internal packages",
                "host":"packages.example.com",
                "path":null,
                "auth":"none",
                "user":null,
                "credential":null,
                "ca":null,
                "everywhere":true,
                "projects":[]
            }),
        )
        .await;
    assert_eq!(
        w.send(
            &w.ana,
            "POST",
            "/public-hosts",
            json!({"host":"packages.example.com"})
        )
        .await
        .0,
        400
    );
    assert!(w.feeds.public_hosts().await.unwrap().is_empty());
    assert_eq!(
        w.send(
            &w.ana,
            "DELETE",
            &format!("/private-feeds/{}", private["id"].as_str().unwrap()),
            Value::Null
        )
        .await
        .0,
        204
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_private_feed_takes_priority_over_an_enabled_preset() {
    let w = World::with_package_setting("private-feed-over-preset", false, "npm").await;
    w.ok(
        "POST",
        "/private-feeds",
        json!({
            "name":"Private npm",
            "host":"registry.npmjs.org",
            "path":null,
            "auth":"none",
            "user":null,
            "credential":null,
            "ca":null,
            "everywhere":true,
            "projects":[]
        }),
    )
    .await;
    assert!(matches!(
        w.feeds
            .public_host("registry.npmjs.org", None)
            .await
            .unwrap(),
        PublicHostDecision::Preset(_)
    ));
    assert!(matches!(
        w.feeds
            .find(None, "registry.npmjs.org", "/npm/test")
            .await
            .unwrap(),
        Found::Feed(_)
    ));
}

#[tokio::test(flavor = "multi_thread")]
async fn refused_host_statuses_hide_hosts_no_owner_can_allow() {
    let w = World::with_package_setting("refused-host-eligibility", false, "none").await;
    let feed = PrivateFeed {
        id: "private-eligibility".into(),
        name: "Private packages".into(),
        host: "private.example.test".into(),
        path: None,
        auth: FeedAuth::None,
        user: None,
        ca: None,
        everywhere: true,
        projects: vec![],
        created: 1,
    };
    w.core.spaces.put(DEPLOYMENT, &feed).await.unwrap();
    let hosts = [
        "github.com",
        "private.example.test",
        "packages.example.test",
        "registry.npmjs.org",
    ]
    .map(str::to_string);
    let statuses = refused_public_host_statuses(&w.feeds, &hosts, None)
        .await
        .unwrap();
    assert_eq!(statuses.len(), hosts.len());
    assert!(!statuses[0].eligible, "Git hosts cannot be added here");
    assert!(
        !statuses[1].eligible,
        "private feeds cannot be opened publicly"
    );
    assert!(statuses[2].eligible, "a normal owner-added host is allowed");
    assert!(
        statuses[3].eligible,
        "a preset can be enabled through its route"
    );
    assert_eq!(statuses[3].preset.as_deref(), Some("npm"));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_agents_live_run_token_cannot_manage_public_hosts() {
    let w = World::new("public-hosts-agent-auth").await;
    active_run_token("agent-run-token");
    assert_eq!(w.no_session("agent-run-token").await, 401);
    ether_run_tokens::finish("agent-run-token").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_live_run_token_cannot_read_or_change_public_hosts() {
    let w = World::new("public-hosts-run-auth").await;
    active_run_token("run-token");
    for (method, path, body) in [
        ("GET", "/public-hosts", ""),
        (
            "POST",
            "/public-hosts",
            r#"{"host":"packages.example.com"}"#,
        ),
        ("DELETE", "/public-hosts/not-a-host", ""),
    ] {
        assert_eq!(
            w.no_session_request("run-token", method, path, body).await,
            401,
            "{method} {path}"
        );
    }
    ether_run_tokens::finish("run-token").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn owners_change_preset_choices_live_and_locked_nodes_ignore_them() {
    let w = World::with_package_setting("public-preset", false, "npm").await;
    let before = w.ok("GET", "/public-hosts", Value::Null).await;
    let npm = before["presets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|preset| preset["preset"] == "npm")
        .unwrap();
    assert_eq!(npm["default_enabled"], true);
    assert_eq!(npm["enabled"], true);
    assert_eq!(npm["source"], "default");
    assert_eq!(
        before["hosts"],
        json!(["registry.npmjs.org", "registry.yarnpkg.com"])
    );

    let (status, _) = w
        .send(
            &w.ben,
            "POST",
            "/public-presets/npm",
            json!({"enabled":false}),
        )
        .await;
    assert_eq!(status, 403, "a member cannot change a preset");
    w.ok("POST", "/public-presets/npm", json!({"enabled":false}))
        .await;
    assert!(matches!(
        w.feeds
            .public_host("registry.npmjs.org", None)
            .await
            .unwrap(),
        PublicHostDecision::Closed
    ));
    assert!(w.feeds.hosts(None).await.unwrap().is_empty());

    let locked = PrivateFeeds::with_public_hosts(
        w.core.clone(),
        gate(&w.core),
        w.up.resolve(),
        PublicFeedsConfig {
            locked: true,
            packages: "npm".into(),
            feeds: vec![],
        },
    );
    assert!(matches!(
        locked
            .public_host("registry.npmjs.org", None)
            .await
            .unwrap(),
        PublicHostDecision::Configured
    ));
    assert!(
        locked
            .hosts(None)
            .await
            .unwrap()
            .contains(&"registry.npmjs.org".to_string())
    );

    w.ok("POST", "/public-presets/npm", json!({"enabled":true}))
        .await;
    assert!(matches!(
        w.feeds
            .public_host("registry.npmjs.org", None)
            .await
            .unwrap(),
        PublicHostDecision::Preset(_)
    ));
    assert!(
        w.feeds
            .hosts(None)
            .await
            .unwrap()
            .contains(&"registry.yarnpkg.com".to_string())
    );
    let after = w.ok("GET", "/public-hosts", Value::Null).await;
    let npm = after["presets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|preset| preset["preset"] == "npm")
        .unwrap();
    assert_eq!(npm["enabled"], true);
    assert_eq!(npm["source"], "page");
    assert_eq!(after["preset_changes"].as_array().unwrap().len(), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn project_public_hosts_are_scoped_validated_and_audited() {
    let w = World::new("public-hosts-project").await;
    let (status, _) = w
        .send(
            &w.ben,
            "POST",
            "/public-hosts/project",
            json!({"host":"packages.example.com","project":"web"}),
        )
        .await;
    assert_eq!(status, 403, "a non-owner cannot grant a project host");
    let grant = w
        .ok(
            "POST",
            "/public-hosts/project",
            json!({"host":"packages.example.com","project":"web"}),
        )
        .await;
    assert_eq!(
        grant["active"], false,
        "old nodes must keep the project grant closed"
    );
    assert_eq!(grant["projects"], json!(["web"]));

    let (web, api, chat) = (
        w.run(Some("web")).await,
        w.run(Some("api")).await,
        w.run(None).await,
    );
    assert!(matches!(
        w.feeds
            .public_host("packages.example.com", Some(&web))
            .await
            .unwrap(),
        PublicHostDecision::Open(_)
    ));
    assert!(matches!(
        w.feeds
            .public_host("packages.example.com", Some(&api))
            .await
            .unwrap(),
        PublicHostDecision::Closed
    ));
    assert!(matches!(
        w.feeds
            .public_host("packages.example.com", Some(&chat))
            .await
            .unwrap(),
        PublicHostDecision::Closed
    ));
    assert!(w.feeds.hosts(None).await.unwrap().is_empty());
    assert_eq!(
        w.feeds.hosts(Some("web")).await.unwrap(),
        ["packages.example.com"]
    );
    assert!(w.feeds.hosts(Some("api")).await.unwrap().is_empty());

    let list = w.ok("GET", "/public-hosts", Value::Null).await;
    assert_eq!(list["entries"][0]["projects"], json!(["web"]));
    assert!(
        list["projects"]
            .as_array()
            .unwrap()
            .iter()
            .any(|project| project["name"] == "web")
    );
    assert_eq!(list["changes"][0]["project"], "web");
    assert_eq!(list["changes"][0]["project_name"], "web");

    let mut archived_web: Project = w.core.spaces.get("default", "web").await.unwrap().unwrap();
    archived_web.archived = Some(10);
    w.core.spaces.put("default", &archived_web).await.unwrap();
    assert!(matches!(
        w.feeds
            .public_host("packages.example.com", Some(&web))
            .await
            .unwrap(),
        PublicHostDecision::Closed
    ));
    let list = w.ok("GET", "/public-hosts", Value::Null).await;
    assert!(
        !list["projects"]
            .as_array()
            .unwrap()
            .iter()
            .any(|project| project["id"] == "web")
    );
    archived_web.archived = None;
    w.core.spaces.put("default", &archived_web).await.unwrap();

    let mut archived: Project = w.core.spaces.get("default", "api").await.unwrap().unwrap();
    archived.archived = Some(10);
    w.core.spaces.put("default", &archived).await.unwrap();
    let (status, _) = w
        .send(
            &w.ana,
            "POST",
            "/public-hosts/project",
            json!({"host":"other.example.com","project":"api"}),
        )
        .await;
    assert_eq!(status, 400, "archived projects cannot get a new grant");
    let (status, _) = w
        .send(
            &w.ana,
            "POST",
            "/public-hosts/project",
            json!({"host":"other.example.com","project":"missing"}),
        )
        .await;
    assert_eq!(status, 400, "missing projects cannot get a new grant");

    let id = grant["id"].as_str().unwrap();
    let (status, _) = w
        .send(
            &w.ana,
            "DELETE",
            &format!("/public-hosts/{id}/projects/web"),
            Value::Null,
        )
        .await;
    assert_eq!(status, 204);
    let closed = w
        .core
        .spaces
        .get::<ether_data::types::PublicHost>(DEPLOYMENT, id)
        .await
        .unwrap()
        .unwrap();
    assert!(closed.projects.is_empty() && !closed.active);
    assert_eq!(
        w.feeds
            .public_host("packages.example.com", Some(&web))
            .await
            .unwrap(),
        PublicHostDecision::Closed
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn each_project_of_a_public_host_opens_and_closes_alone() {
    let w = World::new("public-hosts-two-projects").await;
    let host = "packages.example.com";
    let open = |project: &str| json!({"host":host,"project":project});
    let grant = w.ok("POST", "/public-hosts/project", open("web")).await;
    let both = w.ok("POST", "/public-hosts/project", open("api")).await;
    assert_eq!(both["projects"], json!(["web", "api"]));

    // A private feed has a credential, so its host is never a public one too.
    let feed = json!({
        "name":"Packages", "host":host, "path":null, "auth":"none", "user":null,
        "credential":null, "ca":null, "everywhere":true, "projects":[]
    });
    let (status, _) = w.send(&w.ana, "POST", "/private-feeds", feed).await;
    assert_eq!(status, 400, "the host is open for two projects");

    // The lock of a deployment closes this way too.
    let locked = PrivateFeeds::with_public_hosts(
        w.core.clone(),
        gate(&w.core),
        w.up.resolve(),
        PublicFeedsConfig {
            locked: true,
            packages: "none".into(),
            feeds: Vec::new(),
        },
    );
    let web = w.run(Some("web")).await;
    assert!(matches!(
        locked.public_host(host, Some(&web)).await.unwrap(),
        PublicHostDecision::Configured
    ));
    assert!(locked.hosts(Some("web")).await.unwrap().is_empty());

    let id = grant["id"].as_str().unwrap();
    let path = format!("/public-hosts/{id}/projects/web");
    let (status, _) = w.send(&w.ana, "DELETE", &path, Value::Null).await;
    assert_eq!(status, 204);
    assert!(w.feeds.hosts(Some("web")).await.unwrap().is_empty());
    assert_eq!(w.feeds.hosts(Some("api")).await.unwrap(), [host]);

    let all = w.ok("POST", "/public-hosts", json!({"host":host})).await;
    assert_eq!(all["active"], true);
    assert_eq!(all["projects"], json!([]));
    assert_eq!(w.feeds.hosts(None).await.unwrap(), [host]);
    let same = w.ok("POST", "/public-hosts/project", open("web")).await;
    assert_eq!(same["active"], true, "it stays open for all projects");
}

/// An update can bring a preset with a host that an owner chose earlier.
#[tokio::test(flavor = "multi_thread")]
async fn a_new_preset_keeps_what_an_owner_chose_for_its_hosts() {
    let row = |host: &str, active: bool| ether_data::types::PublicHost {
        id: format!("ph_{host}"),
        host: host.into(),
        active,
        projects: vec![],
        added_by: "ana".into(),
        added_by_name: "Ana".into(),
        created: 1,
    };
    let maven = "repo.maven.apache.org";
    let w = World::with_package_setting("new-preset-closed-host", false, "all").await;
    let closed = row(maven, false);
    w.core.spaces.put(DEPLOYMENT, &closed).await.unwrap();
    assert_eq!(
        w.feeds.public_host(maven, None).await.unwrap(),
        PublicHostDecision::Closed
    );
    let hosts = w.feeds.hosts(None).await.unwrap();
    assert!(!hosts.iter().any(|h| h == maven));
    assert!(hosts.iter().any(|h| h == "rubygems.org"));
    w.ok("POST", "/public-presets/java", json!({"enabled":true}))
        .await;
    assert!(matches!(
        w.feeds.public_host(maven, None).await.unwrap(),
        PublicHostDecision::Preset(_)
    ));

    let w = World::with_package_setting("new-preset-open-host", false, "none").await;
    let open = row("rubygems.org", true);
    w.core.spaces.put(DEPLOYMENT, &open).await.unwrap();
    assert!(matches!(
        w.feeds.public_host("rubygems.org", None).await.unwrap(),
        PublicHostDecision::Open(_)
    ));
    assert_eq!(w.feeds.hosts(None).await.unwrap(), ["rubygems.org"]);
}

/// A preset that is on by default has no record. A record for one project would
/// close it for all the others.
#[tokio::test(flavor = "multi_thread")]
async fn a_project_choice_does_not_close_a_preset_that_is_on_by_default() {
    let w = World::with_package_setting("public-preset-default-on", false, "npm").await;
    let path = "/public-presets/npm/projects/web";
    let (status, _) = w.send(&w.ana, "POST", path, json!({"enabled":true})).await;
    assert_eq!(status, 400);
    let api = w.run(Some("api")).await;
    assert!(matches!(
        w.feeds
            .public_host("registry.npmjs.org", Some(&api))
            .await
            .unwrap(),
        PublicHostDecision::Preset(_)
    ));
}

#[tokio::test(flavor = "multi_thread")]
async fn project_presets_are_not_the_global_switch() {
    let w = World::with_package_setting("public-preset-project", false, "none").await;
    let preset = w
        .ok(
            "POST",
            "/public-presets/npm/projects/web",
            json!({"enabled":true}),
        )
        .await;
    assert_eq!(preset["enabled"], false);
    assert_eq!(preset["projects"], json!(["web"]));
    let (web, api) = (w.run(Some("web")).await, w.run(Some("api")).await);
    assert!(matches!(
        w.feeds
            .public_host("registry.npmjs.org", Some(&web))
            .await
            .unwrap(),
        PublicHostDecision::Preset(_)
    ));
    assert!(matches!(
        w.feeds
            .public_host("registry.npmjs.org", Some(&api))
            .await
            .unwrap(),
        PublicHostDecision::Closed
    ));
    assert!(
        !w.feeds
            .hosts(None)
            .await
            .unwrap()
            .contains(&"registry.npmjs.org".to_string())
    );

    let mut archived: Project = w.core.spaces.get("default", "web").await.unwrap().unwrap();
    archived.archived = Some(10);
    w.core.spaces.put("default", &archived).await.unwrap();
    let closed = w
        .ok(
            "POST",
            "/public-presets/npm/projects/web",
            json!({"enabled":false}),
        )
        .await;
    assert_eq!(closed["projects"], json!([]));

    w.ok("POST", "/public-presets/npm", json!({"enabled":true}))
        .await;
    let list = w.ok("GET", "/public-hosts", Value::Null).await;
    let npm = list["presets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["preset"] == "npm")
        .unwrap();
    assert_eq!(npm["enabled"], true);
    assert_eq!(npm["projects"], json!([]));
}

#[tokio::test(flavor = "multi_thread")]
async fn deployment_settings_lock_the_managed_public_host_list() {
    let w = World::with_hosts(
        "public-hosts-locked",
        true,
        vec!["feeds.example.com".into(), "registry.example.com".into()],
    )
    .await;
    let list = w.ok("GET", "/public-hosts", Value::Null).await;
    assert_eq!(list["locked"], true);
    assert_eq!(
        list["configured_feeds"],
        json!([
            {"host":"feeds.example.com","path":"/packages/","upstream":"https://mirror.example.test"},
            {"host":"registry.example.com","path":"/packages/","upstream":"https://mirror.example.test"}
        ])
    );
    assert_eq!(
        list["hosts"],
        json!(["feeds.example.com", "registry.example.com"])
    );
    let (status, body) = w
        .send(
            &w.ana,
            "POST",
            "/public-hosts",
            json!({"host":"packages.example.com"}),
        )
        .await;
    assert_eq!(status, 403);
    assert!(body.to_string().contains("set by the deployment"), "{body}");
    assert_eq!(
        w.feeds.hosts(None).await.unwrap(),
        ["feeds.example.com", "registry.example.com"]
    );
    assert!(matches!(
        w.feeds
            .public_host("packages.example.com", None)
            .await
            .unwrap(),
        PublicHostDecision::Configured
    ));
}

#[tokio::test(flavor = "multi_thread")]
async fn only_the_runs_of_the_chosen_projects_read_the_feed() {
    let w = World::new("feeds-projects").await;
    let (web, api, chat) = (
        w.run(Some("web")).await,
        w.run(Some("api")).await,
        w.run(None).await,
    );
    let npm = "/npm/@acme%2fui";
    assert!(
        matches!(w.found(&web, npm).await, Found::None),
        "no feed yet"
    );
    let id = w.feed("/npm", &["web"]).await;
    let hosts = async |p: Option<&str>| w.feeds.hosts(p).await.unwrap();
    assert_eq!(hosts(Some("web")).await, [FEED]);
    assert!(hosts(Some("api")).await.is_empty() && hosts(None).await.is_empty());

    assert_eq!(w.status(&web, npm).await, 200);
    let want = (format!("GET {FEED} {npm}"), format!("Bearer {TOKEN}"));
    assert_eq!(w.up.take(), [want]);
    // Another project, a personal chat, another path, a path that leaves the
    // feed, and a write: nothing goes out.
    for key in [&api, &chat] {
        let (h, body) = w.call(key, "GET", npm).await;
        assert_eq!(h.status, 403);
        assert!(reason(&h, &body).contains("open to this project"));
    }
    for p in [
        "/nuget/index.json",
        "/npm/../nuget/index.json",
        "/npm/%2e%2e/x",
    ] {
        assert_eq!(w.status(&web, p).await, 403, "{p}");
    }
    for m in ["POST", "PUT", "DELETE"] {
        let (h, body) = w.call(&web, m, npm).await;
        assert_eq!(h.status, 405);
        assert!(reason(&h, &body).contains("read only"));
    }
    assert_eq!(w.up.take(), []);

    // For every run, and then no more.
    let at = format!("/private-feeds/{id}");
    w.ok("PATCH", &at, json!({"everywhere": true})).await;
    for key in [&web, &api, &chat] {
        assert_eq!(w.status(key, npm).await, 200);
    }
    w.ok("DELETE", &at, Value::Null).await;
    w.up.take();
    assert!(matches!(w.found(&web, npm).await, Found::None));
    assert_eq!(w.up.take(), []);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_credential_goes_to_the_feed_and_nowhere_else() {
    let w = World::new("feeds-credential").await;
    let web = w.run(Some("web")).await;
    w.feed("/npm", &["web"]).await;
    let get = async |path: &str| {
        let (h, body) = w.call(&web, "GET", path).await;
        let to = h.headers.get("location").map(|v| v.to_str().unwrap());
        (h.status.as_u16(), to.map(String::from), (h, body))
    };
    let file = "/npm/@acme/ui/-/ui-1.0.0.tgz";
    let (s, to, (_, body)) = get(file).await;
    assert_eq!((s, to, body), (200, None, tgz()));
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
        let (s, to, (h, body)) = get(path).await;
        assert_eq!((s, to), (502, None), "{path}");
        assert!(
            reason(&h, &body).contains(says),
            "{path}: {}",
            reason(&h, &body)
        );
        assert_eq!(w.up.take().len(), 1, "{path}");
    }
    let (s, _, (h, body)) = get("/npm/loop").await;
    assert!(s == 502 && reason(&h, &body).contains("too often"));
    let (s, _, (h, body)) = get("/npm/old").await;
    assert!(s == 502 && reason(&h, &body).contains("answers 403"));
    let (s, _, (h, body)) = get("/npm/forbidden").await;
    assert!(s == 403 && reason(&h, &body).contains("the right to read"));
    assert_eq!(get("/npm/none").await.0, 404);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refused_credential_is_a_problem_until_there_is_a_new_one() {
    let w = World::new("feeds-refused").await;
    let web = w.run(Some("web")).await;
    let id = w.feed("/npm", &["web"]).await;
    let at = format!("/private-feeds/{id}");
    assert!(!w.woken().await);
    assert_eq!(w.status(&web, "/npm/@acme/ui").await, 200);
    // About one package, not about the credential.
    assert_eq!(w.status(&web, "/npm/forbidden").await, 403);
    assert_eq!(w.refused().await, [""; 0]);
    w.woken().await;
    w.ok("PATCH", &at, json!({"credential": "old"})).await;
    assert!(w.woken().await);
    let (h, body) = w.call(&web, "GET", "/npm/@acme/ui").await;
    assert_eq!(h.status, 403);
    assert!(reason(&h, &body).contains("Settings, Private packages"));
    assert_eq!(w.refused().await, [&*id]);
    w.woken().await;
    w.ok("PATCH", &at, json!({"credential": TOKEN})).await;
    assert!(w.woken().await);
    assert_eq!(w.status(&web, "/npm/@acme/ui").await, 200);
    assert_eq!(w.refused().await, [""; 0]);
    // The check of an owner says it too.
    w.ok("PATCH", &at, json!({"credential": "old"})).await;
    w.ok("POST", &format!("{at}/check"), json!({})).await;
    assert_eq!(w.refused().await, [&*id]);
    w.woken().await;
    w.ok("DELETE", &at, Value::Null).await;
    assert!(w.woken().await);
    assert_eq!(w.refused().await, [""; 0]);
}

/// What the egress gateway asks, with the real feeds and fake servers.
#[tokio::test(flavor = "multi_thread")]
async fn the_feeds_keep_their_promises_to_the_egress_gateway() {
    let w = World::new("feeds-contract").await;
    let azure = FakeAzure::start(|a| a == "Bearer run-token-5e1f").await;
    let open = parse("acme/web/packages").unwrap();
    let feeds = SandboxFeeds::new(w.feeds.clone(), open, azure.hosts());
    w.feed("/npm", &["web"]).await;
    let (company, seen) = (&w.up, std::cell::Cell::new(0));
    let world = PackagesWorld {
        host: FEED,
        path: "/npm/@acme%2fui",
        outside: "/nuget/index.json",
        may: w.run(Some("web")).await,
        other: w.run(Some("api")).await,
        azure: PKGS,
        open: "/acme/web/_packaging/packages/npm/registry/@acme%2fui",
        not_open: "/acme/web/_packaging/secret/npm/registry/@acme%2fui",
        ids: &FakeIdentity::new([("sb-1", "Bearer run-token-5e1f")]),
        with: "sb-1",
        without: "sb-2",
    };
    private_packages_contract(&*feeds, &world, || {
        seen.set(seen.get() + company.take().len() + azure.take().len());
        seen.get()
    })
    .await;
}

/// The leader keeps the feeds. The check runs on the node that got the request.
#[test]
fn the_leader_changes_a_feed_and_each_node_checks_it() {
    for (method, path) in [
        (Method::GET, "/private-feeds"),
        (Method::POST, "/private-feeds"),
        (Method::PATCH, "/private-feeds/pf_1"),
        (Method::DELETE, "/private-feeds/pf_1"),
    ] {
        let runs = rule(FORWARD, &method, path).unwrap().runs;
        let leader = matches!(runs, Runs::Leader { cap: Some(c) } if c == CAP_PRIVATE_FEEDS);
        assert!(leader, "{method} {path}");
    }
    let check = rule(FORWARD, &Method::POST, "/private-feeds/pf_1/check");
    assert!(matches!(check.unwrap().runs, Runs::Here));
    for (method, path) in [
        (Method::GET, "/public-hosts"),
        (Method::POST, "/public-hosts"),
        (Method::DELETE, "/public-hosts/ph_1"),
        (Method::POST, "/public-presets/npm"),
    ] {
        let runs = rule(FORWARD, &method, path).unwrap().runs;
        assert!(
            matches!(runs, Runs::Leader { cap: Some(c) } if c == CAP_PUBLIC_HOSTS),
            "{method} {path}"
        );
    }
    for (method, path) in [
        (Method::POST, "/public-hosts/project"),
        (Method::DELETE, "/public-hosts/ph_1/projects/p_1"),
        (Method::POST, "/public-presets/npm/projects/p_1"),
    ] {
        let runs = rule(FORWARD, &method, path).unwrap().runs;
        assert!(
            matches!(runs, Runs::Leader { cap: Some(c) } if c == ether_feeds::CAP_PUBLIC_HOSTS_PROJECTS),
            "{method} {path}"
        );
    }
}
