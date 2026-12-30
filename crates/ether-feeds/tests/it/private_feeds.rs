//! The feeds that an owner connects with a stored credential: who may change
//! them, which runs read them, and where the credential goes.

use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::http::{Method, response::Parts};
use ether_core::refusals::{is_refused, keep};
use ether_data::model::DEPLOYMENT;
use ether_data::types::{ActsAs, PrivateFeed, Project, Run};
use ether_egress::testing::{FakeIdentity, PackagesWorld, private_packages_contract};
use ether_egress::{Reader, closed};
use ether_feeds::testing::{BASIC, FEED, FILES, FakeAzure, FakeCompany, PUBLIC, TOKEN, tgz};
use ether_feeds::{CAP_PRIVATE_FEEDS, FORWARD, Found, PrivateFeeds, SandboxFeeds, routes};
use ether_git::ado_feeds::{PKGS, parse};
use ether_http::{Runs, rule};
use ether_testkit::{Client, Someone, TestCore, core, gate, person};
use serde_json::{Value, json};

use crate::{answer, from_sandbox, reason};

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
        let core = core(name).await;
        let up = FakeCompany::start().await;
        let feeds = PrivateFeeds::new(core.clone(), gate(&core), up.resolve());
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
        let feeds = self.core.spaces.list::<PrivateFeed>(DEPLOYMENT, None);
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
                let public = |h: &str| h == PUBLIC;
                self.feeds.read(Some(run), &o, public, req).await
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
}
