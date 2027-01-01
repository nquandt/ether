//! Azure DevOps with Microsoft Entra: each sandbox acts as its run's
//! identity, and the Git route adds that identity's token to each call.
//!
//! - A team agent acts as its Agent ID agent user: the token chain of the
//!   deployment's identity, the blueprint, the agent identity and the agent
//!   user (every parameter checked by the fake), kept until five minutes
//!   before it expires. Two agents act as their own users. An agent without
//!   Agent ID stops with "set up the agent" and makes no Azure DevOps call.
//! - A person acts as themself: the refresh token of their Entra sign-in,
//!   kept sealed (the stored bytes never hold it), redeemed for Azure
//!   DevOps, and the rotated one kept. No refresh token: "connect your
//!   Microsoft account", and no Azure DevOps call.
//! - The deployment's own identity never reaches Azure DevOps: the managed
//!   identity endpoint is never asked for it, and the fake host takes only
//!   agent user and delegated tokens.
//! - The Git route on an Azure DevOps path, as before: `<org URL without
//!   the scheme>/<project>/<repo>`, a clone and a push of the run branch,
//!   the default branch, a prefix branch policy and the size cap refused,
//!   no token in the sandbox.
//!
//! Against fakes on loopback: Entra (support/fake_entra.rs), the Azure
//! DevOps REST calls, and `git http-backend` over a bare repository at
//! `<project>/_git/<repo>`. The client is the real `git`; the Git parts are
//! skipped when `git` is missing.

use crate::fake_entra;
use crate::test_node;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::extract::{Json, Request, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use ether::Node;
use ether_bucket::token::{BoxFut, Clock};
use ether_data::model::DEPLOYMENT;
use ether_data::parts::GatewayLimits;
use ether_data::parts::GitLimits;
use ether_data::types::{
    ActsAs, Agent, AgentIdSetup, BackendKind, GitAuth, GitCall, GitHost, MsAccount,
};
use ether_git::ado::Ado;
use ether_git::hosts::GitHosts;
use ether_mesh::node_id;
use ether_run_tokens::{self as run_tokens, Route, RunAudit};
use ether_run_tokens::{GitCred, GitRoute};
use ether_sign_in::agent_id::{AgentId, DeploymentAssertion};
use ether_trust::{CertBody, ManualWall, Membership, OwnerKey, Spaces, TrustRoot};
use fake_entra::{ADMIN, Browser, MI_ASSERTION, USERS, ado_who};
use serde_json::{Value, json};
use tempfile::TempDir;

const T0: u64 = 1_800_000_000;
const PROJECT: &str = "Web App";
/// The project's folder in the fake host: `git http-backend` takes the path
/// as sent, so the encoded name is the folder name.
const PROJECT_DIR: &str = "Web%20App";
const REPO_ID: &str = "0c6b4f63-5b0e-4f39-9d0e-2a3f6d1c7a11";
const BRANCH: &str = "ether/fix-1";

const FIXER_ID: &str = "00000000-0000-0000-0000-00000000f001";
const FIXER_USER: &str = "00000000-0000-0000-0000-00000000f0a1";
const DOCS_ID: &str = "00000000-0000-0000-0000-00000000d001";
const DOCS_USER: &str = "00000000-0000-0000-0000-00000000d0a1";
const DOCS_UPN: &str = "docs-agent@example.test";
const ANA_OID: &str = "00000000-0000-0000-0000-0000000000aa";

fn has_git() -> bool {
    std::process::Command::new("git")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
}

async fn serve(router: Router) -> String {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(l, router).await.unwrap() });
    format!("http://{addr}")
}

// ---- Agent user tokens, on a manual clock ----

/// The deployment's assertion, as the managed identity gives it.
struct Assertion;

impl DeploymentAssertion for Assertion {
    fn assertion(&self) -> BoxFut<'_, Result<String, String>> {
        Box::pin(async { Ok(MI_ASSERTION.to_string()) })
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_agent_user_token_follows_the_chain_and_is_kept_until_five_minutes_before_it_expires() {
    let f = fake_entra::start().await;
    fake_entra::add_agent(&f, FIXER_ID, FIXER_USER, "fixer-agent@example.test");
    fake_entra::add_agent(&f, DOCS_ID, DOCS_USER, DOCS_UPN);
    let base = f.lock().unwrap().base.clone();
    let now = Arc::new(AtomicU64::new(T0));
    let n = now.clone();
    let clock: Clock = Arc::new(move || n.load(Ordering::SeqCst));
    let id = AgentId::new(fake_entra::BLUEPRINT, &base, Arc::new(Assertion), clock);
    let fixer = AgentIdSetup {
        identity_client_id: FIXER_ID.into(),
        user: FIXER_USER.into(),
    };
    let scope = ether_git::ado::ado_scope();

    let t = id.user_token(&fixer, &scope).await.unwrap();
    assert_eq!(
        ado_who(&format!("Bearer {t}")).as_deref(),
        Some(&*format!("agent-user:{FIXER_USER}"))
    );
    let c = fake_entra::claims_of(&t).unwrap();
    assert_eq!(c["xms_sub_fct"], "13");
    assert_eq!(c["azp"], FIXER_ID);
    let log = |f: &fake_entra::F| {
        let f = f.lock().unwrap();
        (f.log.t1, f.log.t2, f.log.t3)
    };
    assert_eq!(log(&f), (1, 1, 1));
    // Kept until 300 s before it expires (an hour).
    now.store(T0 + 3299, Ordering::SeqCst);
    assert_eq!(id.user_token(&fixer, &scope).await.unwrap(), t);
    assert_eq!(log(&f), (1, 1, 1));
    now.store(T0 + 3300, Ordering::SeqCst);
    let t2 = id.user_token(&fixer, &scope).await.unwrap();
    assert_ne!(t2, t);
    assert_eq!(log(&f), (2, 2, 2));

    // An agent user by its UPN: `username` in place of `user_id`.
    let docs = AgentIdSetup {
        identity_client_id: DOCS_ID.into(),
        user: DOCS_UPN.into(),
    };
    let d = id.user_token(&docs, &scope).await.unwrap();
    assert_eq!(
        ado_who(&format!("Bearer {d}")).as_deref(),
        Some(&*format!("agent-user:{DOCS_USER}"))
    );

    // An agent identity that is not the blueprint's: Entra's reason.
    let stray = AgentIdSetup {
        identity_client_id: "00000000-0000-0000-0000-00000000e001".into(),
        user: FIXER_USER.into(),
    };
    let e = id.user_token(&stray, &scope).await.unwrap_err();
    assert!(
        e.contains("AADSTS700211") && e.contains("the blueprint"),
        "{e}"
    );
    // A setup that is no ID at all is refused before any call.
    let bad = AgentIdSetup {
        identity_client_id: "fixer".into(),
        user: FIXER_USER.into(),
    };
    assert!(id.user_token(&bad, &scope).await.is_err());
    assert_eq!(f.lock().unwrap().log.errors, Vec::<String>::new());
}

// ---- The fake Azure DevOps: REST and Git ----

#[derive(Default)]
struct FakeAdo {
    /// Who each REST and Git call acted as (None: refused), with its
    /// authorization header.
    calls: Mutex<Vec<(Option<String>, String)>>,
}

type AdoS = Arc<FakeAdo>;

impl FakeAdo {
    fn whos(&self) -> Vec<Option<String>> {
        self.calls
            .lock()
            .unwrap()
            .iter()
            .map(|c| c.0.clone())
            .collect()
    }
    fn count(&self) -> usize {
        self.calls.lock().unwrap().len()
    }
}

/// Takes the call only with an agent user token or a person's delegated
/// token.
fn bearer(s: &FakeAdo, headers: &HeaderMap) -> Result<String, Response> {
    let a = headers
        .get("authorization")
        .map(|v| v.to_str().unwrap().to_string())
        .unwrap_or_default();
    let who = ado_who(&a);
    s.calls.lock().unwrap().push((who.clone(), a));
    who.ok_or_else(|| (StatusCode::UNAUTHORIZED, "no").into_response())
}

fn fake_ado_rest(s: AdoS) -> Router {
    async fn connection(State(s): State<AdoS>, h: HeaderMap) -> Response {
        match bearer(&s, &h) {
            Ok(who) => {
                Json(json!({"authenticatedUser": {"providerDisplayName": who}})).into_response()
            }
            Err(r) => r,
        }
    }
    async fn repos(State(s): State<AdoS>, h: HeaderMap) -> Response {
        if let Err(r) = bearer(&s, &h) {
            return r;
        }
        Json(json!({"count": 1, "value": [{
            "id": REPO_ID, "name": "app", "defaultBranch": "refs/heads/main",
            "project": {"name": PROJECT},
        }]}))
        .into_response()
    }
    async fn repo(State(s): State<AdoS>, h: HeaderMap) -> Response {
        if let Err(r) = bearer(&s, &h) {
            return r;
        }
        Json(json!({"id": REPO_ID, "name": "app", "defaultBranch": "refs/heads/main"}))
            .into_response()
    }
    /// Branch policies: a prefix policy on `release/` for this repository,
    /// one on `other` for another repository, and a disabled one.
    async fn policies(State(s): State<AdoS>, h: HeaderMap) -> Response {
        if let Err(r) = bearer(&s, &h) {
            return r;
        }
        let policy = |enabled: bool, repo: &str, r: &str, kind: &str| {
            json!({"isEnabled": enabled, "isBlocking": true, "settings": {"scope": [
                {"repositoryId": repo, "refName": r, "matchKind": kind}
            ]}})
        };
        Json(json!({"count": 3, "value": [
            policy(true, REPO_ID, "refs/heads/release/", "Prefix"),
            policy(true, "another-repo", "refs/heads/other", "Exact"),
            policy(false, REPO_ID, "refs/heads/disabled", "Exact"),
        ]}))
        .into_response()
    }
    Router::new()
        .route("/acme/_apis/connectionData", get(connection))
        .route("/acme/_apis/git/repositories", get(repos))
        .route("/acme/{p}/_apis/git/repositories/{r}", get(repo))
        .route("/acme/{p}/_apis/policy/configurations", get(policies))
        .with_state(s)
}

/// Git over HTTP at `/<project>/_git/<repo>`, with the bearer token only.
fn fake_ado_git(s: AdoS, root: PathBuf) -> Router {
    Router::new().fallback(move |req: Request| {
        let (s, root) = (s.clone(), root.clone());
        async move {
            if let Err(r) = bearer(&s, req.headers()) {
                return r;
            }
            ether_egress::testing::serve_bare(&root, req, true).await
        }
    })
}

// ---- The node and Git ----

async fn git(dir: &Path, args: &[&str]) -> (bool, String) {
    let empty = std::env::temp_dir().join("ether-ado-enterprise-test.gitconfig");
    if !empty.exists() {
        let _ = std::fs::write(&empty, "");
    }
    let out = tokio::process::Command::new("git")
        .args([
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "-c",
            "init.defaultBranch=main",
            "-c",
            "credential.helper=",
        ])
        .args(args)
        .current_dir(dir)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", &empty)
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

async fn ok(dir: &Path, args: &[&str]) -> String {
    let (good, text) = git(dir, args).await;
    assert!(good, "git {args:?}: {text}");
    text
}

/// A bare repository at `<root>/<project dir>/_git/app` with `main`.
async fn bare_repo(tmp: &Path, root: &Path) -> PathBuf {
    let bare = root.join(PROJECT_DIR).join("_git").join("app");
    std::fs::create_dir_all(&bare).unwrap();
    ok(&bare, &["init", "--bare", "-q", "."]).await;
    let seed = tmp.join("seed");
    std::fs::create_dir_all(&seed).unwrap();
    ok(&seed, &["init", "-q", "."]).await;
    std::fs::write(seed.join("README.md"), "# app\n").unwrap();
    ok(&seed, &["add", "-A"]).await;
    ok(&seed, &["commit", "-q", "-m", "first"]).await;
    let url = bare.to_string_lossy().into_owned();
    ok(&seed, &["push", "-q", &url, "HEAD:refs/heads/main"]).await;
    bare
}

async fn start(tmp: &TempDir, hosts: GitHosts, f: &fake_entra::F) -> Node {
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
    cfg.entra = Some(fake_entra::config(f));
    Node::start(&dir, &cfg, Some(member), ManualWall::new(T0))
        .await
        .expect("node starts")
}

fn echo_route() -> Route {
    Route {
        kind: BackendKind::Echo,
        upstream: String::new(),
        secret: None,
        provider: None,
        backend: "be-test".into(),
        person: None,
        azure: None,
        recall: None,
    }
}

/// Opens a run token with the Git route of the Azure DevOps repository, as
/// the runner path makes it: the sandbox's identity and its credential,
/// looked up at each call, and the branch policy asked of the host.
#[allow(clippy::too_many_arguments)]
fn open(
    node: &Node,
    token: &str,
    run: &str,
    sandbox: &str,
    name: &str,
    upstream: &str,
    branch: &str,
    limits: GitLimits,
) {
    run_tokens::open_run(
        token,
        echo_route(),
        GatewayLimits::default(),
        RunAudit {
            core: node.app().core.clone(),
            space: "default".into(),
            run: run.into(),
            calls: 0,
        },
    );
    let route = GitRoute {
        epoch: 1,
        name: name.into(),
        upstream: upstream.into(),
        public: None,
        branch: branch.into(),
        read_only: false,
        cred: GitCred::Conn {
            host: GitHost::AzureDevops,
            sandbox: sandbox.into(),
            repo: format!("{PROJECT}/app"),
        },
        guard: None,
        protected: vec![],
        limits,
        mirror: None,
    };
    assert!(run_tokens::open_git(token, route, 0));
}

/// Every file under `dir` that holds `needle`.
fn files_with(dir: &Path, needle: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let Ok(rd) = std::fs::read_dir(dir) else {
        return out;
    };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            out.extend(files_with(&p, needle));
        } else if std::fs::read(&p)
            .map(|b| b.windows(needle.len()).any(|w| w == needle.as_bytes()))
            .unwrap_or(false)
        {
            out.push(p);
        }
    }
    out
}

fn agent(team: &str, id: &str, name: &str) -> Agent {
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
        agent_id: None,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn each_sandbox_acts_as_its_own_identity_on_azure_devops() {
    if !has_git() {
        eprintln!("skipped: no git");
        return;
    }
    let tmp = TempDir::new().unwrap();
    let f = fake_entra::start().await;
    fake_entra::add_agent(&f, FIXER_ID, FIXER_USER, "fixer-agent@example.test");
    fake_entra::add_agent(&f, DOCS_ID, DOCS_USER, DOCS_UPN);
    // A delegated token lives 200 s, under the 300 s margin: each call
    // redeems the refresh token again, so the rotation is seen.
    f.lock().unwrap().delegated_life = 200;
    let ado = Arc::new(FakeAdo::default());
    let rest = serve(fake_ado_rest(ado.clone())).await;
    let root = tmp.path().join("ado");
    let bare = bare_repo(tmp.path(), &root).await;
    let git_base = serve(fake_ado_git(ado.clone(), root)).await;
    let org = format!("{rest}/acme");
    let h = GitHosts {
        ado_git: Some(git_base.clone()),
        ..Default::default()
    };
    let node = start(&tmp, h.clone(), &f).await;
    let app = node.app().clone();
    let base = format!("http://{}", node.http());

    // ---- Ana signs in with Microsoft: her account is kept, sealed ----
    fake_entra::next_person(&f, "sub-ana", "Ana", ANA_OID, ADMIN);
    let mut ana = Browser::new(&base);
    ana.sign_in().await.unwrap();
    assert_eq!(
        f.lock().unwrap().log.scopes[0],
        format!(
            "{} openid profile email offline_access",
            fake_entra::OWN_SCOPE
        ),
        "the app's own permission, so nobody consents, and a refresh token"
    );
    let (s, me) = ana.api("GET", "/me", None).await;
    assert_eq!(s, 200, "{me}");
    assert_eq!(me["person"]["owner"], true);
    assert_eq!(me["microsoft"]["connected"], true, "{me}");
    assert_eq!(me["microsoft"]["agent_id"], true);
    assert_eq!(me["microsoft"]["account"], "ana@example.test");
    let ana_id = me["person"]["id"].as_str().unwrap().to_string();
    let team = app.deployment().await.unwrap().unwrap().team_space;

    // ---- The connection: Microsoft Entra, no token ----
    let (s, v) = ana
        .api(
            "POST",
            "/git",
            Some(json!({"host": "github", "auth": "entra"})),
        )
        .await;
    assert_eq!(s, 400, "{v}");
    // `managed` is the old name of the same thing.
    assert_eq!(
        serde_json::from_value::<GitAuth>(json!("managed")).unwrap(),
        GitAuth::Entra
    );
    let (s, conn) = ana
        .api(
            "POST",
            "/git",
            Some(json!({"host": "azure_devops", "auth": "entra", "org": org})),
        )
        .await;
    assert_eq!(s, 200, "{conn}");
    assert_eq!(conn["auth"], "entra");
    assert_eq!(conn["login"], "Microsoft Entra");
    assert_eq!(conn["person"], Value::Null, "a shared connection");
    let id = conn["id"].as_str().unwrap();
    assert_eq!(app.secret(id).await.unwrap(), None, "no secret is stored");
    // The repositories for New project: what Ana can see, as Ana.
    let (s, repos) = ana.api("GET", &format!("/git/{id}/repos"), None).await;
    assert_eq!(s, 200, "{repos}");
    assert_eq!(repos[0]["full_name"], format!("{PROJECT}/app"));
    let person_ana = format!("person:{ANA_OID}");
    assert!(
        ado.whos()
            .iter()
            .all(|w| w.as_deref() == Some(&*person_ana)),
        "{:?}",
        ado.whos()
    );

    // ---- Agents: an owner sets their Agent ID ----
    for (aid, name) in [
        ("ag-fixer", "Fixer"),
        ("ag-docs", "Docs"),
        ("ag-new", "New"),
    ] {
        app.spaces
            .put(&team, &agent(&team, aid, name))
            .await
            .unwrap();
    }
    let (s, v) = ana
        .api(
            "PATCH",
            "/agents/ag-fixer",
            Some(json!({"agent_id": {"identity_client_id": "fixer", "user": FIXER_USER}})),
        )
        .await;
    assert_eq!(s, 400, "{v}");
    for (aid, identity, user) in [
        ("ag-fixer", FIXER_ID, FIXER_USER),
        ("ag-docs", DOCS_ID, DOCS_UPN),
    ] {
        let (s, v) = ana
            .api(
                "PATCH",
                &format!("/agents/{aid}"),
                Some(json!({"agent_id": {"identity_client_id": identity, "user": user}})),
            )
            .await;
        assert_eq!(s, 200, "{v}");
        assert_eq!(v["agent_id"]["identity_client_id"], identity);
    }
    // The check asks with the agent user's own token.
    let (s, v) = ana.api("POST", "/agents/ag-fixer/check", None).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["repos"], 1, "{v}");
    assert_eq!(ado.whos().last().unwrap().as_deref(), v["acts_as"].as_str());
    assert_ne!(v["acts_as"], *person_ana);
    let before = ado.count();
    let (s, v) = ana.api("POST", "/agents/ag-new/check", None).await;
    assert_eq!(s, 400, "{v}");
    assert!(v.to_string().contains("Agent ID"), "{v}");
    assert_eq!(ado.count(), before, "no call without an Agent ID");

    // ---- Sandboxes, each bound to its run's identity ----
    let bind = |sandbox: &'static str, run: &'static str, acts_as: ActsAs| {
        let app = app.clone();
        async move {
            ether_identity::sandbox::bind(&app, sandbox, "default", run, &acts_as)
                .await
                .unwrap()
        }
    };
    let fixer = ActsAs::Agent {
        agent: "ag-fixer".into(),
    };
    bind("sbx-fixer", "run-fixer", fixer.clone()).await;
    bind(
        "sbx-docs",
        "run-docs",
        ActsAs::Agent {
            agent: "ag-docs".into(),
        },
    )
    .await;
    bind(
        "sbx-new",
        "run-new",
        ActsAs::Agent {
            agent: "ag-new".into(),
        },
    )
    .await;
    bind(
        "sbx-ana",
        "run-ana",
        ActsAs::Owner {
            person: ana_id.clone(),
        },
    )
    .await;
    // Bound once: the same binding again is fine, another identity is not.
    bind("sbx-fixer", "run-fixer", fixer.clone()).await;
    let e = ether_identity::sandbox::bind(
        &app,
        "sbx-fixer",
        "default",
        "run-fixer",
        &ActsAs::Owner {
            person: ana_id.clone(),
        },
    )
    .await
    .unwrap_err()
    .to_string();
    assert!(e.contains("another identity"), "{e}");
    assert_eq!(
        ether_identity::sandbox::acting(&app, "sbx-docs")
            .await
            .unwrap(),
        ActsAs::Agent {
            agent: "ag-docs".into()
        }
    );

    // ---- The Git route, as the fixer agent's user ----
    let a = Ado::bearer(&h, &org, "");
    let name = a.route_name(&format!("{PROJECT}/app"));
    let host = rest.strip_prefix("http://").unwrap();
    assert_eq!(name, format!("{host}/acme/Web%20App/app"));
    let (upstream, _) = a.git_auth(&format!("{PROJECT}/app"), "");
    assert_eq!(upstream, format!("{git_base}/Web%20App/_git/app"));

    let gw = node.gateway();
    let before = ado.count();
    let token = "ado-route-test-token";
    open(
        &node,
        token,
        "run-fixer",
        "sbx-fixer",
        &name,
        &upstream,
        BRANCH,
        GitLimits::default(),
    );
    let url = format!("http://{gw}/git/{token}/{name}.git");
    let sandbox = tmp.path().join("sandbox");
    std::fs::create_dir_all(&sandbox).unwrap();
    ok(&sandbox, &["clone", "-q", &url, "work"]).await;
    let work = sandbox.join("work");
    assert_eq!(
        std::fs::read_to_string(work.join("README.md")).unwrap(),
        "# app\n"
    );
    std::fs::write(work.join("fix.txt"), "one\n").unwrap();
    ok(&work, &["add", "-A"]).await;
    ok(&work, &["commit", "-q", "-m", "fix"]).await;
    ok(
        &work,
        &["push", "-q", "origin", &format!("HEAD:refs/heads/{BRANCH}")],
    )
    .await;
    let head = ok(&work, &["rev-parse", "HEAD"]).await.trim().to_string();
    let (_, pushed) = git(&bare, &["rev-parse", BRANCH]).await;
    assert_eq!(pushed.trim(), head);
    let fixer_user = format!("agent-user:{FIXER_USER}");
    let whos = ado.whos()[before..].to_vec();
    assert!(!whos.is_empty());
    assert!(
        whos.iter().all(|w| w.as_deref() == Some(&*fixer_user)),
        "{whos:?}"
    );
    // One agent user token served every call of the run.
    assert_eq!(f.lock().unwrap().log.t3, 1);

    // The default branch is refused with Git's report, and never sent.
    let (good, text) = git(&work, &["push", "origin", "HEAD:refs/heads/main"]).await;
    assert!(!good && text.contains("only its run branch"), "{text}");
    // Another repository of the organization is not this run's.
    let other = format!("http://{gw}/git/{token}/{host}/acme/Web%20App/other.git");
    let (good, text) = git(&sandbox, &["clone", "-q", &other, "other"]).await;
    assert!(!good, "{text}");
    // Another encoding of the same name is refused, not decoded.
    let odd = format!("http://{gw}/git/{token}/{host}/acme/Web%2520App/app.git");
    let (good, text) = git(&sandbox, &["clone", "-q", &odd, "odd"]).await;
    assert!(!good, "{text}");
    // The sandbox's clone holds no token, and no real remote.
    for needle in ["Bearer", "eyJ", "ado-user-", "rt-", "mi-token-"] {
        assert_eq!(
            files_with(&sandbox, needle),
            Vec::<PathBuf>::new(),
            "{needle}"
        );
    }
    let config = std::fs::read_to_string(work.join(".git").join("config")).unwrap();
    assert!(!config.contains(&git_base), "{config}");

    // A run branch under a prefix branch policy (`release/*`) is protected.
    let token2 = "ado-route-test-token-2";
    open(
        &node,
        token2,
        "run-fixer-2",
        "sbx-fixer",
        &name,
        &upstream,
        "release/2.0",
        GitLimits::default(),
    );
    let url2 = format!("http://{gw}/git/{token2}/{name}.git");
    let (good, text) = git(&work, &["push", &url2, "HEAD:refs/heads/release/2.0"]).await;
    assert!(!good && text.contains("protected branch"), "{text}");
    let (has, _) = git(&bare, &["rev-parse", "--verify", "-q", "release/2.0"]).await;
    assert!(!has, "the protected branch never reached the host");

    // A push over the size cap.
    let token3 = "ado-route-test-token-3";
    let small = GitLimits {
        max_push_bytes: 200,
        ..GitLimits::default()
    };
    open(
        &node,
        token3,
        "run-fixer-3",
        "sbx-fixer",
        &name,
        &upstream,
        BRANCH,
        small,
    );
    let url3 = format!("http://{gw}/git/{token3}/{name}.git");
    std::fs::write(work.join("big.txt"), "x".repeat(10_000)).unwrap();
    ok(&work, &["add", "-A"]).await;
    ok(&work, &["commit", "-q", "-m", "big"]).await;
    let (good, text) = git(
        &work,
        &["push", &url3, &format!("HEAD:refs/heads/{BRANCH}")],
    )
    .await;
    assert!(!good, "{text}");
    run_tokens::finish(token3).await;
    let cap = app
        .spaces
        .first::<GitCall>("default", Some("run-fixer-3"))
        .await
        .unwrap();
    let push = cap.iter().find(|r| r.op == "push").expect("a push record");
    assert_eq!(push.status, 413, "{push:?}");
    let (_, still) = git(&bare, &["rev-parse", BRANCH]).await;
    assert_eq!(still.trim(), head, "the big push never reached the host");

    // ---- Another agent acts as its own agent user ----
    let before = ado.count();
    let token4 = "ado-route-test-token-4";
    open(
        &node,
        token4,
        "run-docs",
        "sbx-docs",
        &name,
        &upstream,
        "ether/docs-1",
        GitLimits::default(),
    );
    let url4 = format!("http://{gw}/git/{token4}/{name}.git");
    ok(&sandbox, &["clone", "-q", &url4, "docs"]).await;
    let docs = sandbox.join("docs");
    std::fs::write(docs.join("docs.txt"), "docs\n").unwrap();
    ok(&docs, &["add", "-A"]).await;
    ok(&docs, &["commit", "-q", "-m", "docs"]).await;
    ok(
        &docs,
        &["push", "-q", "origin", "HEAD:refs/heads/ether/docs-1"],
    )
    .await;
    let docs_user = format!("agent-user:{DOCS_USER}");
    let whos = ado.whos()[before..].to_vec();
    assert!(!whos.is_empty());
    assert!(
        whos.iter().all(|w| w.as_deref() == Some(&*docs_user)),
        "{whos:?}"
    );

    // ---- An agent without Agent ID: stopped, no Azure DevOps call ----
    let before = ado.count();
    let e = ether_identity::sandbox::token_for_sandbox(
        &app.credentials,
        "sbx-new",
        GitHost::AzureDevops,
        Some("Web App/app"),
    )
    .await
    .err()
    .unwrap()
    .to_string();
    assert!(
        e.contains("the agent New has no Agent ID") && e.contains("agent's page"),
        "{e}"
    );
    let token5 = "ado-route-test-token-5";
    open(
        &node,
        token5,
        "run-new",
        "sbx-new",
        &name,
        &upstream,
        "ether/new-1",
        GitLimits::default(),
    );
    let url5 = format!("http://{gw}/git/{token5}/{name}.git");
    let (good, text) = git(&sandbox, &["clone", "-q", &url5, "new"]).await;
    assert!(!good, "{text}");
    assert_eq!(ado.count(), before, "no call reached Azure DevOps");
    run_tokens::finish(token5).await;
    let refused = app
        .spaces
        .first::<GitCall>("default", Some("run-new"))
        .await
        .unwrap();
    assert!(
        refused.iter().any(|c| c.result.contains("has no Agent ID")),
        "{refused:?}"
    );

    // ---- A personal run acts as Ana, with her delegated token ----
    let rt_before: Vec<String> = f.lock().unwrap().refresh.keys().cloned().collect();
    assert_eq!(rt_before.len(), 1);
    let sealed_before = app
        .spaces
        .get::<MsAccount>(DEPLOYMENT, &ana_id)
        .await
        .unwrap()
        .unwrap()
        .sealed;
    let redeemed = f.lock().unwrap().log.redeemed;
    let before = ado.count();
    let token6 = "ado-route-test-token-6";
    open(
        &node,
        token6,
        "run-ana",
        "sbx-ana",
        &name,
        &upstream,
        "ether/ana-1",
        GitLimits::default(),
    );
    let url6 = format!("http://{gw}/git/{token6}/{name}.git");
    ok(&sandbox, &["clone", "-q", &url6, "ana"]).await;
    let whos = ado.whos()[before..].to_vec();
    assert!(!whos.is_empty());
    assert!(
        whos.iter().all(|w| w.as_deref() == Some(&*person_ana)),
        "{whos:?}"
    );
    // Redeemed again (the token lives under five minutes), and each time
    // the rotated refresh token was kept: the old one no longer works, and
    // the kept one is the live one.
    assert!(f.lock().unwrap().log.redeemed > redeemed);
    assert!(!f.lock().unwrap().refresh.contains_key(&rt_before[0]));
    let sealed = app
        .spaces
        .get::<MsAccount>(DEPLOYMENT, &ana_id)
        .await
        .unwrap()
        .unwrap()
        .sealed;
    assert_ne!(sealed, sealed_before);
    let live: Vec<String> = f.lock().unwrap().refresh.keys().cloned().collect();
    assert_eq!(live.len(), 1);
    // Sealed: no refresh or access token of Ana is in any stored byte.
    for needle in [format!("rt-{ANA_OID}"), format!("ado-user-{ANA_OID}")] {
        assert_eq!(
            files_with(&tmp.path().join("node-1"), &needle),
            Vec::<PathBuf>::new(),
            "{needle}"
        );
    }

    // ---- No refresh token: "connect your Microsoft account" ----
    let (s, _) = ana.api("DELETE", "/me/microsoft", None).await;
    assert_eq!(s, 204);
    let (_, me) = ana.api("GET", "/me", None).await;
    assert_eq!(me["microsoft"]["connected"], false, "{me}");
    let before = ado.count();
    let e = ether_identity::sandbox::token_for_sandbox(
        &app.credentials,
        "sbx-ana",
        GitHost::AzureDevops,
        Some("Web App/app"),
    )
    .await
    .err()
    .unwrap()
    .to_string();
    assert!(e.contains("connect your Microsoft account"), "{e}");
    assert_eq!(ado.count(), before, "no call reached Azure DevOps");
    // Signing in again connects it.
    ana.sign_in().await.unwrap();
    let (_, me) = ana.api("GET", "/me", None).await;
    assert_eq!(me["microsoft"]["connected"], true, "{me}");

    // ---- A member's personal run also acts as the member ----
    // A member has opted no node in, so no node need hold their own space:
    // the account is kept in the deployment space, and /me reads it there.
    fake_entra::next_person(
        &f,
        "sub-ben",
        "Ben",
        "00000000-0000-0000-0000-0000000000bb",
        USERS,
    );
    let mut ben = Browser::new(&base);
    ben.sign_in().await.unwrap();
    let (_, me) = ben.api("GET", "/me", None).await;
    let ben_space = me["person"]["space"].as_str().unwrap().to_string();
    // As the node does for a person who opted it out: it may not hold the
    // space. The next sign-in still keeps the account.
    app.spaces.set_personal(&ben_space, false);
    ben.sign_in().await.unwrap();
    let (s, me) = ben.api("GET", "/me", None).await;
    assert_eq!(s, 200, "{me}");
    assert_eq!(me["person"]["owner"], false);
    assert_eq!(me["person"]["space_nodes"], json!([]), "{me}");
    assert_eq!(me["microsoft"]["connected"], true, "{me}");
    let ben_id = me["person"]["id"].as_str().unwrap().to_string();
    bind("sbx-ben", "run-ben", ActsAs::Owner { person: ben_id }).await;
    let (_, t, _) = ether_identity::sandbox::token_for_sandbox(
        &app.credentials,
        "sbx-ben",
        GitHost::AzureDevops,
        Some("Web App/app"),
    )
    .await
    .unwrap();
    assert_eq!(
        ado_who(&format!("Bearer {t}")).as_deref(),
        Some("person:00000000-0000-0000-0000-0000000000bb")
    );

    // ---- The deployment's identity never reached Azure DevOps ----
    let calls = ado.calls.lock().unwrap().clone();
    assert!(calls.iter().all(|(w, _)| w.is_some()), "{calls:?}");
    assert!(
        calls.iter().all(|(_, a)| !a.contains("mi-token")),
        "{calls:?}"
    );
    assert_eq!(f.lock().unwrap().log.msi_ado, 0);
    assert_eq!(f.lock().unwrap().log.errors, Vec::<String>::new());

    // The audit names the calls, never a token.
    for t in [token, token2, token4, token6] {
        run_tokens::finish(t).await;
    }
    let calls = app
        .spaces
        .first::<GitCall>("default", Some("run-fixer"))
        .await
        .unwrap();
    let text = serde_json::to_string(&calls).unwrap();
    assert!(text.contains("receive-pack"), "{text}");
    for needle in ["mi-token", "eyJ", "Bearer"] {
        assert!(!text.contains(needle), "{text}");
    }
    node.stop().await;
}
