//! Private Azure Artifacts feeds through the egress gateway: a sandbox reads
//! NuGet and npm packages, and the credential of its run's identity is added
//! outside the sandbox. What is open, and where the credential goes, is in the
//! tests of `ether-feeds`, which has the fake of Azure too. Here is what needs a
//! node:
//!
//! - **The identity:** a run on a GitHub project whose agent has an Agent ID
//!   reads as its agent user; one without it, or without a connection, gets
//!   the reason.
//! - **The clients:** the real `npm ci` and `dotnet restore`, with the
//!   repository's normal `.npmrc` and `nuget.config`, the proxy and the CA.

use std::path::Path;
use std::sync::Arc;

use axum::body::Body;
use axum::extract::Request;
use axum::http::response::Parts;
use ether::Node;
use ether_data::model::DEPLOYMENT;
use ether_data::parts::GatewayLimits;
use ether_data::types::{ActsAs, Agent, AgentIdSetup, BackendKind, GitAuth, GitConn, GitHost};
use ether_egress::AdoIdentity;
use ether_egress::settings::{EgressConfig, FeedHost};
use ether_egress::testing::identity_contract;
use ether_egress::{
    self as egress_gw, Credential, CredentialSource, GitConnections, NodeEgress, Purpose,
    RuledSandbox,
};
use ether_feeds::testing::{FakeAzure, STORE, tgz};
use ether_git::ado_feeds::PKGS;
use ether_git::hosts::GitHosts;
use ether_mesh::node_id;
use ether_run_tokens::{self as run_tokens, Route as GwRoute, RunAudit};
use ether_sandbox::sandbox::Secret;
use ether_sandbox::sandbox::egress::{EgressPolicy, EgressProxy, RuledCall};
use ether_trust::{CertBody, ManualWall, Membership, OwnerKey, Spaces, TrustRoot};
use serde_json::json;
use tempfile::TempDir;

use crate::fake_entra;
use crate::test_node;

const T0: u64 = 1_800_000_000;
const TOKEN: &str = "Bearer run-token-5e1f";
const AGENT_ID: &str = "00000000-0000-0000-0000-00000000f001";
const AGENT_USER: &str = "00000000-0000-0000-0000-00000000f0a1";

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
    let mut cfg = test_node::config(tmp.path().join("referee"), vec!["default".into()]);
    cfg.slots = 0;
    cfg.git_hosts = hosts;
    cfg.entra = entra.map(fake_entra::config);
    Node::start(&dir, &cfg, Some(member), ManualWall::new(T0))
        .await
        .expect("node starts")
}

fn allow(list: &str) -> EgressConfig {
    EgressConfig {
        ado_feeds: ether_git::ado_feeds::parse(list).unwrap(),
        ..Default::default()
    }
}

/// Opens a run with the egress key of `sandbox`. It has no Git route: a
/// feed does not depend on the repository of the run.
fn open_run(node: &Node, sandbox: &str) -> String {
    // The tests share the gateway's table of runs.
    let token = format!("ado-feeds-{}", egress_gw::new_key());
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
            core: node.app().core.clone(),
            space: "default".into(),
            run: format!("run-{sandbox}"),
            calls: 0,
        },
    );
    let key = egress_gw::new_key();
    assert!(run_tokens::bind_egress(&token, &key, sandbox));
    key
}

/// The sandbox with this name has the `Authorization` value [`TOKEN`].
struct Fixed(&'static str);

#[async_trait::async_trait]
impl AdoIdentity for Fixed {
    async fn authorization(&self, sandbox: &str, org: &str) -> Result<String, String> {
        assert_eq!((sandbox, org), (self.0, "acme"));
        Ok(TOKEN.into())
    }
}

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

/// What the gateway adds to the reads of the crate `ether-feeds`: it finds the
/// sandbox, and it knows the other hosts.
#[tokio::test(flavor = "multi_thread")]
async fn the_gateway_reads_the_feeds_of_the_setting_as_the_sandbox() {
    let tmp = TempDir::new().unwrap();
    let up = FakeAzure::start(|a| a == TOKEN).await;
    let node = start(&tmp, up.hosts(), None).await;
    let key = open_run(&node, "sb-ado-own");
    let with = |cfg: EgressConfig| {
        let source = Arc::new(Fixed("sb-ado-own"));
        NodeEgress::with_source(ether::egress::parts(node.app(), &cfg), "dep-1", cfg, source)
    };
    let index = "/acme/web/_packaging/packages/nuget/v3/index.json";
    let path = "/acme/web/_packaging/packages/npm/registry/x";

    let e = with(allow("acme/web/packages"));
    let (h, _) = send(&e, "sb-ado-own", &key, "GET", PKGS, index).await;
    assert_eq!(h.status, 200);
    assert_eq!(
        up.take(),
        [(format!("GET {PKGS} {index}"), TOKEN.to_string())]
    );
    let secret = "/acme/web/_packaging/secret/nuget/v3/index.json";
    let (h, body) = send(&e, "sb-ado-own", &key, "GET", PKGS, secret).await;
    assert_eq!(h.status, 403);
    assert!(reason(&h, &body).contains("is not open to runs"));
    let (h, _) = send(&e, "sb-ado-own", &key, "PUT", PKGS, path).await;
    assert_eq!(h.status, 405);
    // No setting: the host is not open at all.
    let e = with(EgressConfig::default());
    let (h, _) = send(&e, "sb-ado-own", &key, "GET", PKGS, path).await;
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
    let e = with(cfg);
    let public = "/open/_packaging/tools/npm/registry/x";
    send(&e, "sb-ado-own", &key, "GET", PKGS, public).await;
    let calls = up.take();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].0, format!("GET {PKGS} {public}"));
    for c in ["Bearer", "Basic", "UserAuthentication"] {
        assert!(!calls[0].1.contains(c), "{calls:?}");
    }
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
    let up = FakeAzure::start(|a| {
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
    let egress = ether::egress::gateway(&app, "dep-1", allow("acme/web/packages"));
    let path = "/acme/web/_packaging/packages/npm/registry/@acme/ui/-/ui-1.0.0.tgz";
    let read = async |sandbox: &str, agent: &str| {
        let who = ActsAs::Agent {
            agent: agent.into(),
        };
        ether_identity::sandbox::bind(&app, sandbox, "default", &format!("run-{sandbox}"), &who)
            .await
            .unwrap();
        let key = open_run(&node, sandbox);
        send(&egress, sandbox, &key, "GET", PKGS, path).await
    };

    let (h, body) = read("sb-ado-fixer", "ag-fixer").await;
    assert_eq!((h.status.as_u16(), body), (200, tgz()));
    assert_eq!(up.take().len(), 2);
    let (h, body) = read("sb-ado-new", "ag-new").await;
    assert_eq!(h.status, 403);
    let why = reason(&h, &body);
    assert!(why.contains("the agent New has no Agent ID"), "{why}");
    assert_eq!(up.take(), vec![], "no call without an identity");
    let ids = GitConnections {
        credentials: app.credentials.clone(),
    };
    identity_contract(&ids, "sb-ado-fixer", "sb-ado-new", "acme").await;
    // The deployment's own identity is never the one that reads.
    assert_eq!(f.lock().unwrap().log.msi_ado, 0);
    node.stop().await;
}

/// The same, with a stored Azure DevOps token in place of Entra.
#[tokio::test(flavor = "multi_thread")]
async fn a_run_reads_the_feed_with_the_token_of_its_azure_devops_connection() {
    let tmp = TempDir::new().unwrap();
    // `Basic` with an empty name and the token.
    let up = FakeAzure::start(|a| a == "Basic OnBhdC0x").await;
    let node = start(&tmp, up.hosts(), None).await;
    let app = node.app().clone();
    let who = ActsAs::Agent {
        agent: "ag-1".into(),
    };
    ether_identity::sandbox::bind(&app, "sb-ado-conn", "default", "run-sb-ado-conn", &who)
        .await
        .unwrap();
    let key = open_run(&node, "sb-ado-conn");
    let egress = ether::egress::gateway(&app, "dep-1", allow("acme/web/packages"));
    let path = "/acme/web/_packaging/packages/npm/registry/@acme/ui";
    let (h, body) = send(&egress, "sb-ado-conn", &key, "GET", PKGS, path).await;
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
    let (h, _) = send(&egress, "sb-ado-conn", &key, "GET", PKGS, path).await;
    assert_eq!(h.status, 200);
    let ids = GitConnections {
        credentials: app.credentials.clone(),
    };
    identity_contract(&ids, "sb-ado-conn", "sb-unbound", "acme").await;
    assert!(ids.authorization("sb-ado-conn", "other").await.is_err());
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
    let up = FakeAzure::start(|a| a == TOKEN).await;
    let node = start(&tmp, up.hosts(), None).await;
    let key = open_run(&node, "sb-ado-npm");
    let cfg = allow("acme/web/packages");
    let egress = NodeEgress::with_source(
        ether::egress::parts(node.app(), &cfg),
        "dep-1",
        cfg.clone(),
        Arc::new(Fixed("sb-ado-npm")),
    );
    let proxy = EgressProxy::new();
    assert!(proxy.set_hooks(egress.clone()));
    let policy = EgressPolicy::deny_all().with_ruled(
        ether_egress::settings::ruled::ruled_hosts(&cfg),
        vec![],
        Secret::new(key),
    );
    let addr = proxy
        .open("sb-ado-npm", policy, [127, 0, 0, 1].into())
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
