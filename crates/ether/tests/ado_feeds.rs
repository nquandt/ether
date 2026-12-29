//! Private Azure Artifacts feeds through the egress gateway: a sandbox reads
//! NuGet and npm packages, and the credential of its run's identity is added
//! outside the sandbox.
//!
//! - **What is open:** the feeds of the setting, by names and by the IDs of
//!   their own service index, on both hosts, for reads. Another feed, another
//!   organization, another API and a write get no credential and no call.
//! - **The credential:** the one of the run's identity, only to the feed. The
//!   signed URL of a package file is read by the gateway, with none. What the
//!   sandbox sent as a credential goes nowhere, and Azure's challenge and
//!   cookies do not come back.
//! - **The identity:** a run on a GitHub project whose agent has an Agent ID
//!   reads as its agent user; one without it, or without a connection, gets
//!   the reason.
//! - **The clients:** the real `npm ci` and `dotnet restore`, with the
//!   repository's normal `.npmrc` and `nuget.config`, the proxy and the CA.
//!
//! The fake feed answers as Azure Artifacts does: 401 with a challenge, a
//! service index with IDs, and a 303 to a storage host that refuses a call
//! with a credential.

use std::io::Write;
use std::path::Path;
use std::sync::{Arc, Mutex};

use axum::body::Body;
use axum::extract::Request;
use axum::http::{StatusCode, response::Parts};
use axum::response::{IntoResponse, Response};
use ether::Node;
use ether::egress_gw::{self, Credential, CredentialSource, NodeEgress, Purpose, RuledSandbox};
use ether::gateway::{self, Route as GwRoute, RunAudit};
use ether_config::config::{EgressConfig, FeedHost, GatewayLimits, NetworkKind, NodeConfig};
use ether_data::model::DEPLOYMENT;
use ether_data::types::{ActsAs, Agent, AgentIdSetup, BackendKind, GitAuth, GitConn, GitHost};
use ether_git::hosts::GitHosts;
use ether_mesh::node_id;
use ether_sandbox::sandbox::Secret;
use ether_sandbox::sandbox::egress::{EgressPolicy, EgressProxy, RuledCall};
use ether_trust::{CertBody, ManualWall, Membership, OwnerKey, Spaces, TrustRoot};
use serde_json::json;
use tempfile::TempDir;

use crate::fake_entra;

const T0: u64 = 1_800_000_000;
const PKGS: &str = "pkgs.dev.azure.com";
const OLD: &str = "acme.pkgs.visualstudio.com";
const STORE: &str = "x1vsblobprod.vsblob.vsassets.io";
const PROJECT_ID: &str = "0c6b4f63-5b0e-4f39-9d0e-2a3f6d1c7a11";
const FEED_ID: &str = "7d1f0a52-90c4-4c0b-8a53-0b1a5d2e6f77";
const SECRET_ID: &str = "11111111-2222-4333-8444-555555555555";
const TOKEN: &str = "Bearer run-token-5e1f";
const AGENT_ID: &str = "00000000-0000-0000-0000-00000000f001";
const AGENT_USER: &str = "00000000-0000-0000-0000-00000000f0a1";

// ---- The fake Azure Artifacts ----

/// `<method> <host> <path>`, and every header that could be a credential.
type Seen = Arc<Mutex<Vec<(String, String)>>>;

struct FakeFeed {
    base: String,
    seen: Seen,
}

impl FakeFeed {
    fn hosts(&self) -> GitHosts {
        GitHosts {
            ado_pkgs: Some(self.base.clone()),
            ..Default::default()
        }
    }
    /// The calls since the last `take`.
    fn take(&self) -> Vec<(String, String)> {
        std::mem::take(&mut self.seen.lock().unwrap())
    }
}

pub(crate) fn nupkg() -> Vec<u8> {
    let mut z = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let o = zip::write::SimpleFileOptions::default();
    z.start_file("Demo.Lib.nuspec", o).unwrap();
    z.write_all(
        br#"<?xml version="1.0" encoding="utf-8"?>
<package xmlns="http://schemas.microsoft.com/packaging/2013/05/nuspec.xsd"><metadata>
<id>Demo.Lib</id><version>1.0.0</version><authors>test</authors><description>A test.</description>
</metadata></package>"#,
    )
    .unwrap();
    z.start_file("content/readme.txt", o).unwrap();
    z.write_all(b"demo").unwrap();
    z.finish().unwrap().into_inner()
}

pub(crate) fn tgz() -> Vec<u8> {
    let gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    let mut t = tar::Builder::new(gz);
    for (name, text) in [
        (
            "package/package.json",
            r#"{"name":"@acme/ui","version":"1.0.0"}"#,
        ),
        ("package/index.js", "module.exports = 'the ui';\n"),
    ] {
        let mut h = tar::Header::new_gnu();
        h.set_size(text.len() as u64);
        h.set_mode(0o644);
        h.set_cksum();
        t.append_data(&mut h, name, text.as_bytes()).unwrap();
    }
    t.into_inner().unwrap().finish().unwrap()
}

/// `takes` says whether the feed knows an `Authorization` header.
async fn fake_feed(takes: fn(&str) -> bool) -> FakeFeed {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let seen = Seen::default();
    let s = seen.clone();
    let app = axum::Router::new().fallback(move |req: Request| {
        let s = s.clone();
        async move {
            let creds: Vec<&str> = req
                .headers()
                .iter()
                .filter(|(k, _)| {
                    let k = k.as_str();
                    ["authorization", "cookie", "private-token"].contains(&k)
                        || k.starts_with("x-forged")
                        || k.starts_with("x-nuget-apikey")
                })
                .map(|(_, v)| v.to_str().unwrap())
                .collect();
            let creds = creds.join("|");
            let path = req.uri().path().to_string();
            let (host, rest) = path[1..].split_once('/').unwrap();
            s.lock()
                .unwrap()
                .push((format!("{} {host} /{rest}", req.method()), creds.clone()));
            if host == STORE {
                // As Azure Blob: a signed URL and a credential do not go
                // together.
                return if !creds.is_empty() || req.uri().query() != Some("sig=s1") {
                    StatusCode::FORBIDDEN.into_response()
                } else if rest == "nupkg" {
                    nupkg().into_response()
                } else {
                    tgz().into_response()
                };
            }
            if rest.starts_with("open/") {
                return "public".into_response();
            }
            if !takes(&creds) {
                return (
                    StatusCode::UNAUTHORIZED,
                    [
                        ("www-authenticate", "Bearer authorization_uri=https://login"),
                        ("x-tfs-fedauthredirect", "https://signin.example.test"),
                    ],
                    "",
                )
                    .into_response();
            }
            let mut r = feed(host, rest);
            r.headers_mut()
                .insert("set-cookie", "session=azure".parse().unwrap());
            r.headers_mut()
                .insert("x-vss-userdata", "someone".parse().unwrap());
            r
        }
    });
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    FakeFeed { base, seen }
}

/// The feed `packages` of the project `web` of `acme`, and `secret` next to
/// it, by names and by IDs.
fn feed(host: &str, rest: &str) -> Response {
    let rest = &*rest.to_lowercase();
    let to = |l: String| (StatusCode::SEE_OTHER, [("location", l)]).into_response();
    // The old host has the organization in its name.
    let (root, path) = match host {
        OLD => (format!("https://{OLD}"), rest),
        _ => match rest.split_once('/') {
            Some(("acme", p)) => (format!("https://{PKGS}/acme"), p),
            _ => return StatusCode::NOT_FOUND.into_response(),
        },
    };
    let mut segs = path.splitn(4, '/');
    let (project, feed) = (segs.next().unwrap(), segs.nth(1).unwrap_or_default());
    let call = segs.next().unwrap_or_default();
    let (feed_name, id) = match feed {
        "packages" | FEED_ID => ("packages", FEED_ID),
        "secret" | SECRET_ID => ("secret", SECRET_ID),
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    if project != "web" && project != PROJECT_ID {
        return StatusCode::NOT_FOUND.into_response();
    }
    let by_id = format!("{root}/{PROJECT_ID}/_packaging/{id}/nuget/v3");
    let by_name = format!("{root}/web/_packaging/{feed_name}/npm/registry");
    match call {
        "nuget/v3/index.json" => axum::Json(json!({"version": "3.0.0", "resources": [
            {"@id": format!("{by_id}/registrations2/"), "@type": "RegistrationsBaseUrl/3.6.0"},
            {"@id": format!("{by_id}/flat2/"), "@type": "PackageBaseAddress/3.0.0"},
        ]}))
        .into_response(),
        "nuget/v3/flat2/demo.lib/index.json" => {
            axum::Json(json!({"versions": ["1.0.0"]})).into_response()
        }
        "nuget/v3/flat2/demo.lib/1.0.0/demo.lib.1.0.0.nupkg" => {
            to(format!("https://{STORE}/nupkg?sig=s1"))
        }
        "npm/registry/@acme%2fui" | "npm/registry/@acme/ui" => axum::Json(json!({
            "name": "@acme/ui", "dist-tags": {"latest": "1.0.0"},
            "versions": {"1.0.0": {"name": "@acme/ui", "version": "1.0.0", "dist": {
                "tarball": format!("{by_name}/@acme/ui/-/ui-1.0.0.tgz")}}},
        }))
        .into_response(),
        "npm/registry/@acme/ui/-/ui-1.0.0.tgz" => to(format!("https://{STORE}/tgz?sig=s1")),
        "npm/registry/expired" => to(format!("https://{STORE}/tgz?sig=old")),
        "npm/registry/signin" => to("https://login.example.test/?token=t1".into()),
        "npm/registry/moved" => to(format!("{root}/web/_packaging/secret/npm/registry/x")),
        _ => StatusCode::NOT_FOUND.into_response(),
    }
}

// ---- The node ----

async fn start(tmp: &TempDir, hosts: GitHosts, entra: Option<&fake_entra::F>) -> Node {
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
    cfg.git_hosts = hosts;
    cfg.entra = entra.map(fake_entra::config);
    Node::start(&dir, &cfg, Some(member), ManualWall::new(T0))
        .await
        .expect("node starts")
}

fn allow(list: &str) -> EgressConfig {
    EgressConfig {
        ado_feeds: ether_config::ado_feeds::parse(list).unwrap(),
        ..Default::default()
    }
}

/// Opens a run with the egress key of `sandbox`. It has no Git route: a
/// feed does not depend on the repository of the run.
fn open_run(node: &Node, sandbox: &str) -> String {
    // The tests share the gateway's table of runs.
    let token = format!("ado-feeds-{}", egress_gw::new_key());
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
            app: node.app().clone(),
            space: "default".into(),
            run: format!("run-{sandbox}"),
            calls: 0,
        },
    );
    let key = egress_gw::new_key();
    assert!(gateway::bind_egress(&token, &key, sandbox));
    key
}

/// A run's identity with this `Authorization` value, or the reason why not.
struct Fixed(Result<&'static str, &'static str>);

#[async_trait::async_trait]
impl CredentialSource for Fixed {
    async fn credential(
        &self,
        _: &RuledSandbox,
        _: &str,
        _: Purpose,
    ) -> Result<Option<Credential>, String> {
        Ok(None)
    }
    async fn ado_packages(&self, _: &str, _: &str) -> Result<String, String> {
        self.0.map(String::from).map_err(String::from)
    }
}

/// One call of a sandbox, with everything it could try as a credential.
async fn send(
    egress: &Arc<NodeEgress>,
    sandbox: &str,
    key: &str,
    method: &str,
    host: &str,
    path: &str,
) -> (Parts, Vec<u8>) {
    let req = Request::builder()
        .method(method)
        .uri(path)
        .header("authorization", "Basic ZnJvbTpzYW5kYm94")
        .header("cookie", "UserAuthentication=from-the-sandbox")
        .header("x-nuget-apikey", "from-the-sandbox")
        .header("x-forged", "from-the-sandbox")
        .header("accept", "application/json")
        .body(Body::empty())
        .unwrap();
    let call = RuledCall {
        sandbox: sandbox.into(),
        key: Some(Secret::new(key.to_string())),
        host: host.into(),
        plain: false,
    };
    let (head, body) = egress.serve_ruled(call, req).await.into_parts();
    let body = axum::body::to_bytes(body, 1 << 20).await.unwrap();
    // Nothing of Azure's session or challenge, and never a token.
    for h in [
        "set-cookie",
        "www-authenticate",
        "x-vss-userdata",
        "x-tfs-fedauthredirect",
    ] {
        assert!(!head.headers.contains_key(h), "{h} in {method} {path}");
    }
    let all = format!("{:?}{}", head.headers, String::from_utf8_lossy(&body));
    for t in ["run-token", "eyJ", "sig=s1", "token=t1"] {
        assert!(!all.contains(t), "{t} in {method} {path}: {all}");
    }
    (head, body.to_vec())
}

/// The text of a refusal: in the body for npm, in the status line for NuGet.
fn reason(head: &Parts, body: &[u8]) -> String {
    let v: serde_json::Value = serde_json::from_slice(body).unwrap();
    let e = v["error"].as_str().unwrap().to_string();
    let p = head.extensions.get::<hyper::ext::ReasonPhrase>().unwrap();
    assert_eq!(p.as_bytes(), e.as_bytes());
    e
}

#[tokio::test(flavor = "multi_thread")]
async fn only_the_allowed_feed_is_read_with_the_runs_credential() {
    let tmp = TempDir::new().unwrap();
    let up = fake_feed(|a| a == TOKEN).await;
    let node = start(&tmp, up.hosts(), None).await;
    let key = open_run(&node, "sb-1");
    let egress = NodeEgress::with_source(
        node.app().clone(),
        "dep-1",
        allow("acme/web/packages"),
        Arc::new(Fixed(Ok(TOKEN))),
    );
    let call = async |method: &str, host: &str, path: &str| {
        send(&egress, "sb-1", &key, method, host, path).await
    };
    let own = |calls: Vec<(String, String)>| {
        for (what, creds) in &calls {
            let want = if what.contains(STORE) { "" } else { TOKEN };
            assert_eq!(creds, want, "{what}");
        }
        calls.into_iter().map(|c| c.0).collect::<Vec<_>>()
    };

    // By name, on both hosts, in any case and with a view.
    let index = "/acme/web/_packaging/packages/nuget/v3/index.json";
    for (host, path) in [
        (PKGS, index),
        (PKGS, "/Acme/Web/_packaging/Packages/nuget/v3/index.json"),
        (OLD, "/web/_packaging/packages/nuget/v3/index.json"),
        (
            PKGS,
            "/acme/web/_packaging/packages/npm/registry/@acme%2fui",
        ),
    ] {
        let (h, body) = call("GET", host, path).await;
        assert_eq!(h.status, 200, "{path}: {}", String::from_utf8_lossy(&body));
        assert_eq!(h.headers["content-type"], "application/json");
        assert_eq!(own(up.take()).len(), 1);
    }

    // By ID: one lookup in the allowed feed's own index, then none.
    let flat = format!("/acme/{PROJECT_ID}/_packaging/{FEED_ID}/nuget/v3/flat2/demo.lib");
    let (h, _) = call("GET", PKGS, &format!("{flat}/index.json")).await;
    assert_eq!(h.status, 200);
    assert_eq!(
        own(up.take()),
        [
            format!("GET {PKGS} {index}"),
            format!("GET {PKGS} {flat}/index.json"),
        ]
    );

    // A package file: the gateway follows the redirect to the storage, with
    // no credential, and the sandbox gets the file.
    let file = format!("{flat}/1.0.0/demo.lib.1.0.0.nupkg");
    let (h, body) = call("GET", PKGS, &file).await;
    assert_eq!((h.status.as_u16(), body), (200, nupkg()));
    assert_eq!(
        own(up.take()),
        [format!("GET {PKGS} {file}"), format!("GET {STORE} /nupkg")]
    );
    // The IDs hold on the older host too.
    let (h, _) = call(
        "GET",
        OLD,
        &format!("/{PROJECT_ID}/_packaging/{FEED_ID}/nuget/v3/flat2/demo.lib/index.json"),
    )
    .await;
    assert_eq!(h.status, 200);
    assert_eq!(own(up.take()).len(), 1);

    // What no setting opens: refused with the reason, and nothing goes out.
    for (host, path) in [
        (PKGS, "/acme/web/_packaging/secret/nuget/v3/index.json"),
        (PKGS, "/acme/_packaging/packages/nuget/v3/index.json"),
        (PKGS, "/other/web/_packaging/packages/nuget/v3/index.json"),
        (
            PKGS,
            "/acme/web/_packaging/packages/nuget/%2e%2e/%2e%2e/secret/nuget/v3/index.json",
        ),
        (PKGS, "/acme/_apis/packaging/feeds"),
        (
            "other.pkgs.visualstudio.com",
            "/web/_packaging/packages/nuget/v3/index.json",
        ),
    ] {
        let (h, body) = call("GET", host, path).await;
        assert_eq!(h.status, 403, "{host}{path}");
        reason(&h, &body);
        assert_eq!(up.take(), vec![], "{host}{path}");
    }
    // An ID of another feed: the lookup finds that it is not the allowed
    // one. The feed itself gets no call.
    let other = format!("/acme/{PROJECT_ID}/_packaging/{SECRET_ID}/nuget/v3/index.json");
    let (h, body) = call("GET", PKGS, &other).await;
    assert_eq!(h.status, 403);
    assert!(reason(&h, &body).contains("acme/web/packages"));
    assert_eq!(own(up.take()), [format!("GET {PKGS} {index}")]);

    // Writes.
    for m in ["POST", "PUT", "PATCH", "DELETE", "OPTIONS"] {
        let (h, body) = call(m, PKGS, "/acme/web/_packaging/packages/npm/registry/x").await;
        assert_eq!(
            (h.status.as_u16(), &h.headers["allow"]),
            (405, &"GET, HEAD".parse().unwrap())
        );
        assert!(reason(&h, &body).contains("read only"));
        assert_eq!(up.take(), vec![], "{m}");
    }

    // Redirects: only the storage is followed; one to another feed goes back
    // to the sandbox, where the rules refuse it; a sign-in page is neither.
    let npm = "/acme/web/_packaging/packages/npm/registry";
    let (h, _) = call("GET", PKGS, &format!("{npm}/moved")).await;
    assert_eq!(h.status, 303);
    let to = h.headers["location"].to_str().unwrap().to_string();
    let (h, _) = call(
        "GET",
        PKGS,
        to.strip_prefix(&format!("https://{PKGS}")).unwrap(),
    )
    .await;
    assert_eq!(h.status, 403);
    for p in ["signin", "expired"] {
        let (h, body) = call("GET", PKGS, &format!("{npm}/{p}")).await;
        assert_eq!(h.status, 502, "{p}");
        reason(&h, &body);
    }
    own(up.take());
    // What the feed does not have is the feed's own answer.
    let (h, _) = call("GET", PKGS, &format!("{npm}/none")).await;
    assert_eq!(h.status, 404);
    node.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_that_may_not_read_the_feed_gets_the_reason() {
    let tmp = TempDir::new().unwrap();
    let up = fake_feed(|a| a == TOKEN).await;
    let node = start(&tmp, up.hosts(), None).await;
    let key = open_run(&node, "sb-1");
    let with = |cfg: EgressConfig, who| {
        NodeEgress::with_source(node.app().clone(), "dep-1", cfg, Arc::new(Fixed(who)))
    };
    let path = "/acme/web/_packaging/packages/npm/registry/x";
    let by_id =
        format!("/acme/{PROJECT_ID}/_packaging/{FEED_ID}/nuget/v3/flat2/demo.lib/index.json");

    // Azure does not take the token: no challenge for the client, which
    // would ask for a password, but the role that is missing.
    let e = with(allow("acme/web/packages"), Ok("Bearer other"));
    for p in [path, by_id.as_str()] {
        let (h, body) = send(&e, "sb-1", &key, "GET", PKGS, p).await;
        assert_eq!(h.status, 403);
        let why = reason(&h, &body);
        assert!(
            why.contains("401") && why.contains("acme/web/packages"),
            "{why}"
        );
    }
    up.take();
    // No identity: no call.
    let e = with(allow("acme/web/packages"), Err("set up the agent"));
    let (h, body) = send(&e, "sb-1", &key, "GET", PKGS, path).await;
    assert_eq!(h.status, 403);
    assert!(reason(&h, &body).contains("set up the agent"));
    // No setting: the host is not open at all.
    let e = with(EgressConfig::default(), Ok(TOKEN));
    let (h, _) = send(&e, "sb-1", &key, "GET", PKGS, path).await;
    assert_eq!(h.status, 403);
    assert_eq!(up.take(), vec![]);

    // A public feed host with the same name: the other feeds on it are read
    // with no credential.
    let mut cfg = allow("acme/web/packages");
    cfg.feeds = vec![FeedHost {
        host: PKGS.into(),
        path: Some("/open/".into()),
        upstream: Some(format!("{}/{PKGS}", up.base)),
    }];
    let e = with(cfg, Ok(TOKEN));
    let public = "/open/_packaging/tools/npm/registry/x";
    send(&e, "sb-1", &key, "GET", PKGS, public).await;
    let calls = up.take();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].0, format!("GET {PKGS} {public}"));
    for c in ["Bearer", "Basic", "UserAuthentication"] {
        assert!(!calls[0].1.contains(c), "{calls:?}");
    }
    // A whole organization needs no lookup for an ID.
    let e = with(allow("acme"), Ok(TOKEN));
    let (h, _) = send(&e, "sb-1", &key, "GET", PKGS, &by_id).await;
    assert_eq!(h.status, 200);
    assert_eq!(
        up.take(),
        [(format!("GET {PKGS} {by_id}"), TOKEN.to_string())]
    );
    node.stop().await;
}

fn agent(team: &str, id: &str, name: &str, agent_id: Option<AgentIdSetup>) -> Agent {
    Agent {
        id: id.into(),
        space: team.into(),
        name: name.into(),
        persona: String::new(),
        backend: "be-test".into(),
        model: "echo".into(),
        projects: vec![],
        budget_cents: 5000,
        spent_cents: 0,
        month: "2027-01".into(),
        stopped: false,
        warned: None,
        created: T0,
        version: 0,
        agent_id,
    }
}

/// The deployment has Microsoft Entra and no Azure DevOps connection, as one
/// whose repositories are all on GitHub.
#[tokio::test(flavor = "multi_thread")]
async fn a_run_on_a_github_project_reads_the_feed_as_its_agents_user() {
    let tmp = TempDir::new().unwrap();
    let f = fake_entra::start().await;
    fake_entra::add_agent(&f, AGENT_ID, AGENT_USER, "fixer-agent@example.test");
    let up = fake_feed(|a| {
        fake_entra::ado_who(a).as_deref() == Some(&*format!("agent-user:{AGENT_USER}"))
    })
    .await;
    let node = start(&tmp, up.hosts(), Some(&f)).await;
    let app = node.app().clone();
    fake_entra::next_person(
        &f,
        "sub-ana",
        "Ana",
        "00000000-0000-0000-0000-0000000000aa",
        fake_entra::ADMIN,
    );
    let mut ana = fake_entra::Browser::new(&format!("http://{}", node.http()));
    ana.sign_in().await.unwrap();
    let team = app.deployment().await.unwrap().unwrap().team_space;
    let setup = AgentIdSetup {
        identity_client_id: AGENT_ID.into(),
        user: AGENT_USER.into(),
    };
    for a in [
        agent(&team, "ag-fixer", "Fixer", Some(setup)),
        agent(&team, "ag-new", "New", None),
    ] {
        app.spaces.put(&team, &a).await.unwrap();
    }
    let egress = NodeEgress::new(app.clone(), "dep-1", allow("acme/web/packages"));
    let path = "/acme/web/_packaging/packages/npm/registry/@acme/ui/-/ui-1.0.0.tgz";
    let read = async |sandbox: &str, agent: &str| {
        let who = ActsAs::Agent {
            agent: agent.into(),
        };
        ether::identity::bind(&app, sandbox, "default", &format!("run-{sandbox}"), &who)
            .await
            .unwrap();
        let key = open_run(&node, sandbox);
        send(&egress, sandbox, &key, "GET", PKGS, path).await
    };

    let (h, body) = read("sb-fixer", "ag-fixer").await;
    assert_eq!((h.status.as_u16(), body), (200, tgz()));
    assert_eq!(up.take().len(), 2);
    let (h, body) = read("sb-new", "ag-new").await;
    assert_eq!(h.status, 403);
    let why = reason(&h, &body);
    assert!(why.contains("the agent New has no Agent ID"), "{why}");
    assert_eq!(up.take(), vec![], "no call without an identity");
    // The deployment's own identity is never the one that reads.
    assert_eq!(f.lock().unwrap().log.msi_ado, 0);
    node.stop().await;
}

/// The same, with a stored Azure DevOps token in place of Entra.
#[tokio::test(flavor = "multi_thread")]
async fn a_run_reads_the_feed_with_the_token_of_its_azure_devops_connection() {
    let tmp = TempDir::new().unwrap();
    // `Basic` with an empty name and the token.
    let up = fake_feed(|a| a == "Basic OnBhdC0x").await;
    let node = start(&tmp, up.hosts(), None).await;
    let app = node.app().clone();
    let who = ActsAs::Agent {
        agent: "ag-1".into(),
    };
    ether::identity::bind(&app, "sb-1", "default", "run-sb-1", &who)
        .await
        .unwrap();
    let key = open_run(&node, "sb-1");
    let egress = NodeEgress::new(app.clone(), "dep-1", allow("acme/web/packages"));
    let path = "/acme/web/_packaging/packages/npm/registry/@acme/ui";
    let (h, body) = send(&egress, "sb-1", &key, "GET", PKGS, path).await;
    assert_eq!(h.status, 403);
    let why = reason(&h, &body);
    assert!(why.contains("connect Azure DevOps first"), "{why}");
    assert_eq!(up.take(), vec![]);

    let conn = GitConn {
        id: "conn-1".into(),
        host: GitHost::AzureDevops,
        auth: GitAuth::Pat,
        login: "Builder".into(),
        org: Some("https://dev.azure.com/acme".into()),
        person: None,
        app_id: None,
        installation_id: None,
        account: None,
        owners: None,
        ended: false,
        created: T0,
    };
    app.spaces.put(DEPLOYMENT, &conn).await.unwrap();
    app.set_secret("conn-1", "pat-1").await.unwrap();
    let (h, _) = send(&egress, "sb-1", &key, "GET", PKGS, path).await;
    assert_eq!(h.status, 200);
    node.stop().await;
}

// ---- The real clients ----

/// Runs `sh -c command` in `dir` with the proxy and the CA of a sandbox.
pub(crate) async fn client(dir: &Path, proxy: &str, ca: &Path, command: &str) -> (bool, String) {
    let empty = dir.join("empty");
    let out = tokio::process::Command::new("sh")
        .args(["-c", command])
        .current_dir(dir)
        .env("HTTPS_PROXY", proxy)
        .env("https_proxy", proxy)
        .env("NO_PROXY", "")
        .env("no_proxy", "")
        .env("NODE_EXTRA_CA_CERTS", ca)
        .env("SSL_CERT_FILE", ca)
        // No setting of the person who runs the test.
        .env("npm_config_userconfig", &empty)
        .env("npm_config_cache", dir.join("npm-cache"))
        .env("NUGET_PACKAGES", dir.join("nuget"))
        .env("NUGET_HTTP_CACHE_PATH", dir.join("nuget-http"))
        .env("DOTNET_CLI_HOME", dir)
        // A worker process that stays keeps the proxy of the test that
        // started it, and a later `dotnet restore` can get that worker.
        .env("MSBUILDDISABLENODEREUSE", "1")
        .env("DOTNET_CLI_USE_MSBUILD_SERVER", "0")
        .env("DOTNET_NOLOGO", "1")
        .env("DOTNET_CLI_TELEMETRY_OPTOUT", "1")
        .env("PROXY", proxy)
        .stdin(std::process::Stdio::null())
        .output()
        .await
        .unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    (out.status.success(), text)
}

pub(crate) fn has(command: &str) -> bool {
    std::process::Command::new("sh")
        .args(["-c", &format!("{command} --version")])
        .output()
        .is_ok_and(|o| o.status.success())
}

/// `npm ci` and `dotnet restore` as a repository has them: its `.npmrc` and
/// `nuget.config` name the feed, and no credential is anywhere. Each client
/// is skipped when it is missing. `dotnet` takes a CA by `SSL_CERT_FILE` only
/// on Linux; elsewhere `ETHER_TEST_DOTNET_IMAGE` (an image with the .NET SDK)
/// runs it in Docker.
#[tokio::test(flavor = "multi_thread")]
async fn npm_ci_and_dotnet_restore_work_with_the_repositorys_normal_config() {
    let tmp = TempDir::new().unwrap();
    let up = fake_feed(|a| a == TOKEN).await;
    let node = start(&tmp, up.hosts(), None).await;
    let key = open_run(&node, "sb-1");
    let cfg = allow("acme/web/packages");
    let egress = NodeEgress::with_source(
        node.app().clone(),
        "dep-1",
        cfg.clone(),
        Arc::new(Fixed(Ok(TOKEN))),
    );
    let proxy = EgressProxy::new();
    assert!(proxy.set_hooks(egress.clone()));
    let policy = EgressPolicy::deny_all().with_ruled(
        ether_config::ruled::ruled_hosts(&cfg),
        vec![],
        Secret::new(key),
    );
    let addr = proxy
        .open("sb-1", policy, [127, 0, 0, 1].into())
        .await
        .unwrap();
    let dir = tmp.path().join("work");
    std::fs::create_dir_all(&dir).unwrap();
    let ca = dir.join("ca.pem");
    std::fs::write(&ca, egress.ca().await.unwrap().cert_pem()).unwrap();
    let write = |name: &str, text: String| std::fs::write(dir.join(name), text).unwrap();
    let registry = format!("https://{PKGS}/acme/web/_packaging/packages/npm/registry/");
    write("empty", String::new());
    write(".npmrc", format!("registry={registry}\nalways-auth=true\n"));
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
                "resolved": format!("{registry}@acme/ui/-/ui-1.0.0.tgz")},
        }})
        .to_string(),
    );
    let nuget = |feed: &str| {
        write(
            "nuget.config",
            format!(
                r#"<configuration><packageSources><clear /><add key="packages" value="https://{PKGS}/acme/web/_packaging/{feed}/nuget/v3/index.json" /></packageSources></configuration>"#
            ),
        )
    };
    nuget("packages");
    write(
        "app.csproj",
        r#"<Project Sdk="Microsoft.NET.Sdk"><PropertyGroup><TargetFramework>netMAJOR.0</TargetFramework><UseAppHost>false</UseAppHost></PropertyGroup><ItemGroup><PackageReference Include="Demo.Lib" Version="1.0.0" /></ItemGroup></Project>"#
            .into(),
    );
    let creds = |calls: &[(String, String)]| {
        for (what, creds) in calls {
            let want = if what.contains(STORE) { "" } else { TOKEN };
            assert_eq!(creds, want, "{what}");
        }
    };
    let http = format!("http://{addr}");

    if has("npm") {
        let (good, text) = client(&dir, &http, &ca, "npm ci").await;
        assert!(good, "{text}");
        let ui = dir.join("node_modules/@acme/ui/index.js");
        assert!(std::fs::read_to_string(ui).unwrap().contains("the ui"));
        let calls = up.take();
        assert!(
            calls.iter().any(|c| c.0 == format!("GET {STORE} /tgz")),
            "{calls:?}"
        );
        creds(&calls);
        // A refusal says why in npm's own output.
        let (good, text) = client(
            &dir,
            &http,
            &ca,
            &format!(
                "npm view x --registry {}",
                registry.replace("packages", "secret")
            ),
        )
        .await;
        assert!(!good && text.contains("is not open to runs"), "{text}");
        assert_eq!(up.take(), vec![]);
        println!("npm ci: done");
    } else {
        eprintln!("skipped: no npm");
    }

    let restore = "sed -i s/MAJOR/$(dotnet --version | cut -d. -f1)/ app.csproj && dotnet restore";
    let run = match std::env::var("ETHER_TEST_DOTNET_IMAGE") {
        Ok(image) => Some((
            format!("http://host.docker.internal:{}", addr.port()),
            format!(
                "MSYS_NO_PATHCONV=1 docker run --rm -v \"$(pwd -W 2>/dev/null || pwd):/w\" -w /w -e HTTPS_PROXY=$PROXY -e SSL_CERT_FILE=/w/ca.pem -e NUGET_PACKAGES=/w/nuget {image} sh -c '{restore}'"
            ),
        )),
        Err(_) if ether_os::Os::current() == ether_os::Os::Linux && has("dotnet") => {
            Some((http, restore.to_string()))
        }
        Err(_) => None,
    };
    if let Some((proxy, command)) = run {
        let (good, text) = client(&dir, &proxy, &ca, &command).await;
        assert!(good, "{text}");
        assert!(dir.join("nuget/demo.lib/1.0.0/content/readme.txt").exists());
        let calls = up.take();
        assert!(
            calls.iter().any(|c| c.0 == format!("GET {STORE} /nupkg")),
            "{calls:?}"
        );
        creds(&calls);
        // A refusal says why in NuGet's own output.
        nuget("secret");
        std::fs::remove_dir_all(dir.join("nuget")).unwrap();
        let (good, text) = client(
            &dir,
            &proxy,
            &ca,
            &command.replace("dotnet restore", "dotnet restore --force --no-http-cache"),
        )
        .await;
        assert!(!good && text.contains("is not open to runs"), "{text}");
        println!("dotnet restore: done");
    } else {
        eprintln!("skipped: no dotnet with SSL_CERT_FILE");
    }
    node.stop().await;
}
