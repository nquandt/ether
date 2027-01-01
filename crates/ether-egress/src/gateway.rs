//! The egress gateway: the node side of the egress layer. Credentials never
//! enter a sandbox; the sandbox is the point of identity.
//!
//! Every call from a sandbox goes out through a proxy: the node's egress
//! proxy for a local group ([`ether_sandbox::sandbox::egress`]), the platform's
//! egress proxy for the ACA group. A call to a **ruled host** (GitHub,
//! Azure DevOps, a configured package feed: [`crate::settings::ruled::ruled_hosts`]) comes here
//! decrypted, with the sandbox's egress key (never in the sandbox):
//!
//! - locally the proxy terminates TLS with a leaf of the deployment's egress
//!   CA ([`crate::ca`]) and hands each request to
//!   [`NodeEgress::serve_ruled`];
//! - on ACA an egress `Rewrite` rule sends it to the node's sandbox listener
//!   with the key and the host in [`KEY_HEADER`] and [`HOST_HEADER`]
//!   ([`rewritten`]).
//!
//! Per request the gateway finds the run by the key, drops whatever the
//! sandbox sent as a credential (`Authorization`, a placeholder such as
//! `GH_TOKEN=ether-managed`), runs the filters ([`EgressFilter`], none
//! today), and then:
//!
//! - **Git** on the run's repository (its public URL, for example
//!   `https://github.com/acme/app.git`): the Git route of the run
//!   ([`crate::git_route`]): the repository, branch and push rules, the
//!   credential of the run ([`CredentialSource`]) and a `gitcall` record. The
//!   Git route is one case of this layer.
//! - **REST** on the run's repository (`api.github.com/repos/<repo>…`,
//!   `…/_apis/git/repositories/<repo>…`): reads only, with the credential.
//! - **A public feed**: reads only (GET and HEAD, else 405), forwarded with
//!   no credential. The gateway follows no redirect of such a feed: the
//!   sandbox does, and only to another ruled host.
//! - **A private Azure Artifacts feed** that the deployment allows: reads
//!   only, with the Azure DevOps token of the run's identity
//!   ([`crate::PrivatePackages`]).
//! - **A private feed that an owner connected**: reads only, with the stored
//!   credential of the feed, for the projects of the feed
//!   ([`crate::PrivatePackages`]). It comes before the other kinds.
//! - **Any other public GitHub repository**: to read only, by the rules of
//!   [`crate::github_public`].
//! - anything else on a ruled host: 403.
//!
//! Each sandbox connection leaves an `egresscall` record
//! ([`ether_data::types::EgressCall`]).

use crate::settings::ruled::{RuledKind, kind_of};
use ether_git::hosts::{GITHUB, GITHUB_API};
use ether_sandbox::names::{HOST_HEADER, KEY_HEADER};
use std::sync::Arc;

use crate::public::PublicOnly;

use axum::body::Body;
use axum::extract::Request;
use axum::http::{HeaderMap, HeaderName, Method, StatusCode};
use axum::response::{IntoResponse, Response};

use crate::ca::DeploymentCa;
use crate::git_route::GitGateway;
use crate::github_public::{self, Kind};
use crate::settings::github::{FILE_HOSTS, SIGNING_HOSTS};
use crate::settings::{EgressConfig, FeedHost};
use crate::{AdoIdentity, Found, PrivatePackages, Reader};
use ether_data::types::GitHost;
use ether_identity::Credentials;
use ether_run_tokens::GitCred;
use ether_sandbox::sandbox::egress::{EgressHooks, EgressRecord, RuledCall, host_matches};
use ether_sign_in::key_vault::SecretStore;

/// What `host` is for a deployment. A file host of GitHub that is a feed too
/// stays a feed. The signing roots are read like a feed, with public GitHub.
fn kind_in(host: &str, cfg: &EgressConfig) -> Option<RuledKind> {
    if !cfg.ado_feeds.is_empty() && ether_git::ado_feeds::is_host(host) {
        return Some(RuledKind::AdoFeed);
    }
    kind_of(host, &cfg.feeds).or_else(|| {
        if !cfg.github.is_on() {
            return None;
        }
        if FILE_HOSTS.iter().any(|h| host_matches(h, host)) {
            return Some(RuledKind::GithubFiles);
        }
        SIGNING_HOSTS
            .iter()
            .find(|h| host_matches(h, host))
            .map(|h| {
                RuledKind::Feed(FeedHost {
                    host: h.to_string(),
                    path: None,
                    upstream: None,
                })
            })
    })
}

/// The host and the path (no `.git`, no trailing `/`) of a public clone URL.
fn split_public(public: &str) -> Option<(String, String)> {
    let rest = public.strip_prefix("https://")?;
    let (host, path) = rest.split_once('/')?;
    let path = path.trim_end_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    Some((host.to_ascii_lowercase(), format!("/{path}")))
}

const GIT_TAILS: [&str; 3] = ["info/refs", "git-upload-pack", "git-receive-pack"];

/// Where a Git request on a ruled host goes: `Ok(Some(tail))` for the run's
/// repository (`public`), `Ok(None)` for a path that is not Git, `Err` for
/// Git on another repository.
pub fn git_tail(public: &str, host: &str, path: &str) -> Result<Option<String>, String> {
    let tail = GIT_TAILS.iter().find(|t| {
        path.len() > t.len() && path.ends_with(*t) && path[..path.len() - t.len()].ends_with('/')
    });
    let Some(tail) = tail else {
        return Ok(None);
    };
    let repo = &path[..path.len() - tail.len() - 1];
    let repo = repo.strip_suffix(".git").unwrap_or(repo);
    if repo.trim_matches('/').is_empty() {
        return Ok(None);
    }
    let Some((phost, ppath)) = split_public(public) else {
        return Err("the run has no public clone URL".into());
    };
    if phost.eq_ignore_ascii_case(host.trim_end_matches('.')) && repo.eq_ignore_ascii_case(&ppath) {
        Ok(Some(tail.to_string()))
    } else {
        Err(format!(
            "{host}{repo} is not the repository of this run; it may reach only {phost}{ppath}"
        ))
    }
}

/// Whether `path` is `prefix` or under it, case ignored.
fn under_path(path: &str, prefix: &str) -> bool {
    path.get(..prefix.len())
        .is_some_and(|p| p.eq_ignore_ascii_case(prefix))
        && (path.len() == prefix.len() || path.as_bytes()[prefix.len()] == b'/')
}

/// Which of the run's own repositories (their public URLs) a Git or REST
/// call is on, if any. Its rules hold then; any other repository on GitHub is
/// a public read ([`crate::github_public`]).
pub fn own_repo<'a>(own: &'a [String], host: &str, path: &str) -> Option<&'a String> {
    own.iter().find(|public| {
        matches!(git_tail(public, host, path), Ok(Some(_)))
            || split_public(public).is_some_and(|(phost, ppath)| {
                phost == GITHUB
                    && host.eq_ignore_ascii_case(GITHUB_API)
                    && under_path(path, &format!("/repos{ppath}"))
            })
    })
}

/// Whether a REST call on `host` + `path` reads the run's repository:
/// `api.github.com/repos/<owner>/<repo>[/…]`, or on Azure DevOps
/// `<org path>/<project>/_apis/git/repositories/<repo>[/…]`.
pub fn rest_allowed(public: &str, host: &str, method: &Method, path: &str) -> Result<(), String> {
    if method != Method::GET && method != Method::HEAD {
        return Err(format!(
            "the egress layer takes only reads (GET, HEAD) on a Git host's REST API, not {method}"
        ));
    }
    let Some((phost, ppath)) = split_public(public) else {
        return Err("the run has no public clone URL".into());
    };
    if path.split('/').any(|s| s == "." || s == "..") || path.contains('%') {
        return Err("the egress layer does not take this path".into());
    }
    let under = |prefix: &str| under_path(path, prefix);
    let ok = if phost == GITHUB {
        host.eq_ignore_ascii_case(GITHUB_API) && under(&format!("/repos{ppath}"))
    } else {
        // `/<org>/<project>/_git/<repo>` → `/<org>/<project>/_apis/git/repositories/<repo>`.
        match ppath.rsplit_once("/_git/") {
            Some((pp, repo)) => {
                phost.eq_ignore_ascii_case(host)
                    && under(&format!("{pp}/_apis/git/repositories/{repo}"))
            }
            None => false,
        }
    };
    if ok {
        Ok(())
    } else {
        Err(format!(
            "{host}{path} is not the REST API of this run's repository"
        ))
    }
}

/// The sandbox of a ruled call, its run's Git host and its repository. The
/// identity is the sandbox's own: the one bound to it at its create
/// ([`ether_data::types::SandboxIdentity`], found by
/// [`ether_identity::sandbox::token_for_sandbox`]); never the node's.
#[derive(Clone, Debug)]
pub struct RuledSandbox {
    pub sandbox: String,
    pub git_host: GitHost,
    pub repo: String,
}

/// A credential for one call: the `Authorization` value, and the REST base
/// that the node calls (`https://api.github.com`, the organization URL) in
/// place of the one the sandbox named (`public_api`).
#[derive(Clone)]
pub struct Credential {
    pub authorization: String,
    pub api: String,
    pub public_api: String,
}

impl std::fmt::Debug for Credential {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Credential {{ api: {}, .. }}", self.api)
    }
}

/// What a call is for: Git (clone, fetch, push) or the REST API.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Purpose {
    Git,
    Rest,
}

/// Where the credential of a ruled call comes from. Today:
/// [`GitConnections`], on [`ether_identity::sandbox::token_for_sandbox`]: the
/// identity that the sandbox acts as picks the connection (the GitHub App
/// installation token narrowed to the run's repository, a personal access
/// token, Azure DevOps by the managed identity or by Entra: the agent
/// user's or the person's token).
#[async_trait::async_trait]
pub trait CredentialSource: AdoIdentity {
    /// The credential of `sandbox` for `host`; none when the source has none
    /// for it.
    async fn credential(
        &self,
        sandbox: &RuledSandbox,
        host: &str,
        purpose: Purpose,
    ) -> Result<Option<Credential>, String>;

    /// A token for `sandbox`'s REST reads of public GitHub repositories. It
    /// must open no private repository but the run's own; none when there is
    /// no such token.
    async fn public_read(&self, _sandbox: &RuledSandbox) -> Option<String> {
        None
    }
}

/// The Git connections of the deployment, as the run acts.
pub struct GitConnections {
    pub credentials: Arc<Credentials>,
}

#[async_trait::async_trait]
impl AdoIdentity for GitConnections {
    async fn authorization(&self, sandbox: &str, org: &str) -> Result<String, String> {
        ether_identity::sandbox::ado_authorization(&self.credentials, sandbox, org)
            .await
            .map_err(|e| e.to_string())
    }
}

#[async_trait::async_trait]
impl CredentialSource for GitConnections {
    async fn credential(
        &self,
        sandbox: &RuledSandbox,
        host: &str,
        purpose: Purpose,
    ) -> Result<Option<Credential>, String> {
        let kind = kind_of(host, &[]);
        let ours = matches!(
            (sandbox.git_host, &kind),
            (
                GitHost::Github,
                Some(RuledKind::GithubGit | RuledKind::GithubApi)
            ) | (GitHost::AzureDevops, Some(RuledKind::Ado))
        );
        if !ours {
            return Ok(None);
        }
        conn_credential(
            &self.credentials,
            sandbox.git_host,
            &sandbox.sandbox,
            &sandbox.repo,
            purpose,
        )
        .await
        .map(Some)
    }

    async fn public_read(&self, sandbox: &RuledSandbox) -> Option<String> {
        // Not for a run on Azure DevOps: a token of the app that is not
        // narrowed to a repository would see all of them.
        if sandbox.git_host != GitHost::Github {
            return None;
        }
        // With none the read still goes out, as anyone's.
        ether_identity::sandbox::public_read_token(
            &self.credentials,
            &sandbox.sandbox,
            &sandbox.repo,
        )
        .await
        .unwrap_or_else(|e| {
            ether_data::log::log_line(&format!("egress: no token for public reads: {e}"));
            None
        })
    }
}

/// The credential of `sandbox` for its run's Git host (also the Git
/// route's), as the identity bound to the sandbox acts.
pub(crate) async fn conn_credential(
    credentials: &Credentials,
    host: GitHost,
    sandbox: &str,
    repo: &str,
    purpose: Purpose,
) -> Result<Credential, String> {
    let (_, token, h) =
        ether_identity::sandbox::token_for_sandbox(credentials, sandbox, host, Some(repo))
            .await
            .map_err(|e| e.to_string())?;
    let git_header = |header: String| {
        header
            .split_once("Authorization: ")
            .map(|(_, v)| v.to_string())
            .unwrap_or_default()
    };
    Ok(match &h {
        ether_git::hosts::Host::Github(gh) => Credential {
            authorization: match purpose {
                Purpose::Git => git_header(gh.git_auth(repo, &token).1),
                Purpose::Rest => format!("Bearer {token}"),
            },
            api: credentials.git_hosts.github_api(),
            public_api: format!("https://{GITHUB_API}"),
        },
        ether_git::hosts::Host::Ado(a) => Credential {
            authorization: git_header(a.git_auth(repo, &token).1),
            api: a.org_url().trim_end_matches('/').to_string(),
            public_api: ether_git::ado::public_org(a.org_url()),
        },
    })
}

/// The side of a call that a filter sees.
#[derive(Clone, Debug)]
pub struct FilterCtx {
    pub sandbox: String,
    pub run: Option<String>,
    pub host: String,
}

/// A hook on the calls to ruled hosts (and, later, on model calls): sees and
/// may change a request's head before the credential is added, a response's
/// head, and each body chunk as it streams (a filter never buffers a whole
/// body). Every method does nothing by default. None is set today: planned
/// are redaction, HMAC tokenization of secrets and a team's own hooks
/// (V2/V3).
pub trait EgressFilter: Send + Sync {
    /// Before the call goes out; an error refuses it (403).
    fn request(
        &self,
        _ctx: &FilterCtx,
        _head: &mut axum::http::request::Parts,
    ) -> Result<(), String> {
        Ok(())
    }
    /// One chunk of the request body.
    fn request_chunk(&self, _ctx: &FilterCtx, chunk: axum::body::Bytes) -> axum::body::Bytes {
        chunk
    }
    /// The response head.
    fn response(&self, _ctx: &FilterCtx, _head: &mut axum::http::response::Parts) {}
    /// One chunk of the response body.
    fn response_chunk(&self, _ctx: &FilterCtx, chunk: axum::body::Bytes) -> axum::body::Bytes {
        chunk
    }
}

/// A filter that changes nothing.
pub struct NoFilter;
impl EgressFilter for NoFilter {}

/// A chain of filters, in order.
#[derive(Clone, Default)]
pub struct Filters(pub Vec<Arc<dyn EgressFilter>>);

impl Filters {
    pub fn request(&self, ctx: &FilterCtx, req: Request) -> Result<Request, String> {
        if self.0.is_empty() {
            return Ok(req);
        }
        let (mut head, body) = req.into_parts();
        for f in &self.0 {
            f.request(ctx, &mut head)?;
        }
        let (fs, ctx2) = (self.0.clone(), ctx.clone());
        let body = Body::from_stream(futures_util::StreamExt::map(
            body.into_data_stream(),
            move |c| {
                c.map(|mut b| {
                    for f in &fs {
                        b = f.request_chunk(&ctx2, b);
                    }
                    b
                })
            },
        ));
        Ok(Request::from_parts(head, body))
    }

    pub fn response(&self, ctx: &FilterCtx, resp: Response) -> Response {
        if self.0.is_empty() {
            return resp;
        }
        let (mut head, body) = resp.into_parts();
        for f in &self.0 {
            f.response(ctx, &mut head);
        }
        let (fs, ctx2) = (self.0.clone(), ctx.clone());
        let body = Body::from_stream(futures_util::StreamExt::map(
            body.into_data_stream(),
            move |c| {
                c.map(|mut b| {
                    for f in &fs {
                        b = f.response_chunk(&ctx2, b);
                    }
                    b
                })
            },
        ));
        Response::from_parts(head, body)
    }
}

/// Opens the Key Vault of the node, if it has one. An error says what is wrong
/// with its settings.
pub type Vault = Arc<dyn Fn() -> Result<Option<Box<dyn SecretStore>>, String> + Send + Sync>;

/// What the egress gateway needs of the node.
pub struct Parts {
    pub git: Arc<GitGateway>,
    pub packages: Arc<dyn PrivatePackages>,
    /// Hooks for requests and responses on ruled hosts.
    pub filters: Filters,
    /// Asked when the CA is needed for the first time.
    pub vault: Vault,
}

/// The node's egress gateway.
pub struct NodeEgress {
    git: Arc<GitGateway>,
    vault: Vault,
    deployment: String,
    cfg: EgressConfig,
    ca: tokio::sync::OnceCell<Arc<DeploymentCa>>,
    source: Arc<dyn CredentialSource>,
    filters: Filters,
    http: reqwest::Client,
    /// For configured feeds and public GitHub. A redirect goes back to the
    /// sandbox, so a feed cannot send the node to a host that is not allowed.
    feeds: reqwest::Client,
    /// Owner-added hosts use a public-only resolver and never get a credential.
    public_feeds: reqwest::Client,
    packages: Arc<dyn PrivatePackages>,
}

impl NodeEgress {
    pub fn new(parts: Parts, deployment: &str, cfg: EgressConfig) -> Arc<NodeEgress> {
        let source = Arc::new(GitConnections {
            credentials: parts.git.credentials.clone(),
        });
        NodeEgress::with_source(parts, deployment, cfg, source)
    }

    /// With another source of credentials than the Git connections.
    pub fn with_source(
        parts: Parts,
        deployment: &str,
        mut cfg: EgressConfig,
        source: Arc<dyn CredentialSource>,
    ) -> Arc<NodeEgress> {
        // From here on, `feeds` has the package hosts too. `NodeConfig::load`
        // refused a wrong name before.
        match cfg.all_feeds() {
            Ok(f) => cfg.feeds = f,
            Err(e) => ether_data::log::log_line(&format!("egress.packages: {e}")),
        }
        let http =
            || reqwest::Client::builder().connect_timeout(std::time::Duration::from_secs(10));
        let feeds = http()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .expect("the HTTP client builds");
        let public_feeds = http()
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .dns_resolver(Arc::new(PublicOnly))
            .build()
            .expect("the public-only HTTP client builds");
        Arc::new(NodeEgress {
            packages: parts.packages,
            git: parts.git,
            vault: parts.vault,
            deployment: deployment.to_string(),
            cfg,
            ca: tokio::sync::OnceCell::new(),
            source,
            filters: parts.filters,
            http: http().build().expect("the HTTP client builds"),
            feeds,
            public_feeds,
        })
    }

    pub fn config(&self) -> &EgressConfig {
        &self.cfg
    }

    /// The deployment's egress CA: made once, then kept (see
    /// `ca::load`).
    pub async fn ca(&self) -> Result<Arc<DeploymentCa>, String> {
        self.ca
            .get_or_try_init(|| async {
                let vault = (self.vault)()?;
                let ca =
                    crate::ca::load(&self.git.core, &self.deployment, vault.as_deref()).await?;
                Ok::<_, String>(Arc::new(ca))
            })
            .await
            .cloned()
    }

    /// Serves one decrypted request to a ruled host from the sandbox whose
    /// egress key `call` holds.
    pub async fn serve_ruled(&self, call: RuledCall, req: Request) -> Response {
        let refuse = |status: StatusCode, why: String| {
            ether_data::log::log_line(&format!("egress: {} refused: {why}", call.host));
            (status, format!("egress: {why}\n")).into_response()
        };
        let Some(key) = call.key.as_ref().map(|k| k.expose().to_string()) else {
            return refuse(
                StatusCode::FORBIDDEN,
                "the sandbox has no egress key".into(),
            );
        };
        let Some(ether_run_tokens::EgressCaller {
            token,
            sandbox,
            services,
        }) = ether_run_tokens::token_of_egress(&key)
        else {
            return refuse(
                StatusCode::FORBIDDEN,
                "no live run has this sandbox's egress key".into(),
            );
        };
        if !call.sandbox.is_empty() && call.sandbox != *services.as_ref().unwrap_or(&sandbox) {
            return refuse(
                StatusCode::FORBIDDEN,
                "the egress key is not this sandbox's".into(),
            );
        }
        let reader = ether_run_tokens::run_of(&token).map(|(space, run)| Reader { space, run });
        let decision = match self.packages.public_host(&call.host, reader.as_ref()).await {
            Ok(decision) => decision,
            Err(e) => {
                return crate::refuse(
                    &call.host,
                    StatusCode::SERVICE_UNAVAILABLE,
                    &format!("the public host settings are not known now: {e}"),
                );
            }
        };
        let closed_on_page = matches!(&decision, crate::PublicHostDecision::Closed);
        let kind = match decision {
            crate::PublicHostDecision::Configured => kind_in(&call.host, &self.cfg),
            crate::PublicHostDecision::Closed => None,
            crate::PublicHostDecision::Preset(feed) => {
                let feed = match kind_in(&call.host, &self.cfg) {
                    Some(RuledKind::Feed(configured)) => configured,
                    _ => feed,
                };
                Some(RuledKind::Feed(feed))
            }
            crate::PublicHostDecision::Open(feed) => Some(RuledKind::OwnerFeed(feed)),
        };
        let private = match self
            .packages
            .find(reader.as_ref(), &call.host, req.uri().path())
            .await
        {
            Ok(f) => f,
            // The other hosts do not wait for the settings.
            Err(_) if kind.is_some() => Found::None,
            Err(e) => {
                let why = format!("the private feeds are not known now: {e}");
                return crate::refuse(&call.host, StatusCode::SERVICE_UNAVAILABLE, &why);
            }
        };
        if closed_on_page && matches!(private, Found::None) && kind.is_none() {
            return crate::private::refused_public_host(
                &call.host,
                "public host is closed in Settings, Network access",
            );
        }
        let package = matches!(&private, Found::Feed(_))
            || matches!(
                &kind,
                Some(RuledKind::Feed(_) | RuledKind::OwnerFeed(_) | RuledKind::AdoFeed)
            );
        if services.is_some() && !package {
            return refuse(
                StatusCode::FORBIDDEN,
                "the Docker engine of a sandbox reaches only registries and package hosts".into(),
            );
        }
        // One route for each repository of the run.
        let git = ether_run_tokens::git_states(&token, ether_run_tokens::Caller::Egress)
            .unwrap_or_default();
        let ctx = FilterCtx {
            sandbox: sandbox.clone(),
            run: git.first().and_then(|s| s.run()),
            host: call.host.clone(),
        };
        if call.plain
            && !matches!(
                (&private, &kind),
                (
                    Found::None,
                    Some(RuledKind::Feed(_) | RuledKind::OwnerFeed(_))
                )
            )
        {
            return refuse(
                StatusCode::FORBIDDEN,
                "only https:// is allowed for this host".into(),
            );
        }
        let mut req = req;
        let registry_token = registry_token(&private, &kind, &req);
        strip_credentials(req.headers_mut());
        if let Some(t) = registry_token {
            req.headers_mut()
                .insert(axum::http::header::AUTHORIZATION, t);
        }
        let req = match self.filters.request(&ctx, req) {
            Ok(r) => r,
            Err(e) => return refuse(StatusCode::FORBIDDEN, format!("a filter: {e}")),
        };
        let kind = match (private, kind) {
            (Found::Feed(o), _) => {
                // A private feed may return to a host only if its live public
                // settings still allow the sandbox to read that host.
                let packages = self.packages.clone();
                let cfg = self.cfg.clone();
                let reader_for_redirect = reader.clone();
                let public = move |host: &str| -> std::pin::Pin<
                    Box<dyn std::future::Future<Output = bool> + Send + 'static>,
                > {
                    let packages = packages.clone();
                    let cfg = cfg.clone();
                    let reader = reader_for_redirect.clone();
                    let host = host.to_string();
                    Box::pin(async move {
                        match packages.public_host(&host, reader.as_ref()).await {
                            Ok(
                                crate::PublicHostDecision::Preset(_)
                                | crate::PublicHostDecision::Open(_),
                            ) => true,
                            Ok(crate::PublicHostDecision::Configured) => matches!(
                                kind_in(&host, &cfg),
                                Some(RuledKind::Feed(_) | RuledKind::AdoFeed)
                            ),
                            Ok(crate::PublicHostDecision::Closed) | Err(_) => false,
                        }
                    })
                };
                let resp = o.read(reader.as_ref(), &public, req).await;
                return self.filters.response(&ctx, resp);
            }
            (_, Some(k)) => k,
            (Found::Closed, None) => return crate::closed(&call.host),
            (Found::None, None) => {
                return crate::private::refused_public_host(&call.host, "not a ruled host");
            }
        };
        let own: Vec<String> = git
            .iter()
            .filter_map(|s| s.route().public.clone())
            .collect();
        let github = matches!(
            kind,
            RuledKind::GithubGit | RuledKind::GithubApi | RuledKind::GithubFiles
        );
        if github
            && self.cfg.github.is_on()
            && own_repo(&own, &call.host, req.uri().path()).is_none()
        {
            let resp = match self
                .public_github(&token, &sandbox, &git, &call.host, req)
                .await
            {
                Ok(r) => r,
                Err(e) => refuse(StatusCode::FORBIDDEN, e),
            };
            return self.filters.response(&ctx, resp);
        }
        let resp = match kind {
            RuledKind::GithubFiles => {
                return refuse(StatusCode::FORBIDDEN, "not a ruled host".into());
            }
            RuledKind::Feed(feed) => self.feed(&call.host, &feed, req).await,
            RuledKind::OwnerFeed(feed) => self.owner_feed(&call.host, &feed, req).await,
            RuledKind::AdoFeed => self.ado_feed(&sandbox, &call.host, req).await,
            RuledKind::GithubGit | RuledKind::GithubApi | RuledKind::Ado => {
                if git.is_empty() {
                    return refuse(StatusCode::FORBIDDEN, "this run has no Git route".into());
                }
                // The repository that the call is on; else the first one,
                // whose rules refuse the call.
                let path = req.uri().path().to_string();
                let on = |s: &&Arc<ether_run_tokens::GitState>| {
                    s.route().public.as_deref().is_some_and(|p| {
                        matches!(git_tail(p, &call.host, &path), Ok(Some(_)))
                            || rest_allowed(p, &call.host, &Method::GET, &path).is_ok()
                    })
                };
                let st = git.iter().find(on).unwrap_or(&git[0]).clone();
                let Some(public) = st.route().public.clone() else {
                    return refuse(
                        StatusCode::FORBIDDEN,
                        "this run's Git route has no public URL".into(),
                    );
                };
                match git_tail(&public, &call.host, &path) {
                    Ok(Some(tail)) => {
                        let q = req
                            .uri()
                            .query()
                            .map(|q| format!("?{q}"))
                            .unwrap_or_default();
                        let to = format!("/git/{token}/{}.git/{tail}{q}", st.route().name);
                        let (mut head, body) = req.into_parts();
                        head.uri = match to.parse() {
                            Ok(u) => u,
                            Err(_) => {
                                return refuse(StatusCode::BAD_REQUEST, "a bad path".into());
                            }
                        };
                        crate::git_route::serve_as(
                            &self.git,
                            ether_run_tokens::Caller::Egress,
                            Request::from_parts(head, body),
                        )
                        .await
                    }
                    Err(e) => return refuse(StatusCode::FORBIDDEN, e),
                    Ok(None) => {
                        if let Err(e) = rest_allowed(&public, &call.host, req.method(), &path) {
                            return refuse(StatusCode::FORBIDDEN, e);
                        }
                        let GitCred::Conn {
                            host,
                            sandbox: bound,
                            repo,
                        } = &st.route().cred
                        else {
                            return refuse(
                                StatusCode::FORBIDDEN,
                                "this run's Git route has no connection for the REST API".into(),
                            );
                        };
                        // The route's sandbox is the one of the egress key.
                        if *bound != sandbox {
                            return refuse(
                                StatusCode::FORBIDDEN,
                                "this run's Git route belongs to another sandbox".into(),
                            );
                        }
                        let id = RuledSandbox {
                            sandbox: sandbox.clone(),
                            git_host: *host,
                            repo: repo.clone(),
                        };
                        let cred =
                            match self.source.credential(&id, &call.host, Purpose::Rest).await {
                                Ok(Some(c)) => c,
                                Ok(None) => {
                                    return refuse(
                                        StatusCode::FORBIDDEN,
                                        "no credential for this host".into(),
                                    );
                                }
                                Err(e) => return refuse(StatusCode::BAD_GATEWAY, e),
                            };
                        self.rest(&call.host, &cred, req).await
                    }
                }
            }
        };
        self.filters.response(&ctx, resp)
    }

    /// A read of a public GitHub repository that is not the run's own.
    async fn public_github(
        &self,
        token: &str,
        sandbox: &str,
        git: &[Arc<ether_run_tokens::GitState>],
        host: &str,
        req: Request,
    ) -> Result<Response, String> {
        let uri = req.uri();
        let read = github_public::check(
            &self.cfg.github,
            host,
            req.method(),
            uri.path(),
            uri.query(),
        )?;
        let hosts = &self.git.credentials.git_hosts;
        let name = read.full_name();
        if let Kind::Git(target) = read.kind {
            let st = ether_run_tokens::public_git(
                token,
                &format!("{GITHUB}/{name}"),
                &format!("{}/{name}.git", hosts.github_git()),
            )
            .ok_or("the run has ended")?;
            return Ok(crate::git_route::serve_public(&self.git, st, target, req).await);
        }
        let cred = git
            .iter()
            .map(|s| &s.route().cred)
            .find(|c| matches!(c, GitCred::Conn { host, .. } if *host == GitHost::Github));
        let public_token = match cred {
            Some(GitCred::Conn {
                host,
                sandbox: bound,
                repo,
            }) if read.kind == Kind::Rest && bound == sandbox => {
                self.source
                    .public_read(&RuledSandbox {
                        sandbox: sandbox.into(),
                        git_host: *host,
                        repo: repo.clone(),
                    })
                    .await
            }
            _ => None,
        };
        Ok(github_public::read(&self.feeds, hosts, host, &read, req, public_token).await)
    }

    /// A REST read on the run's repository, with the credential.
    async fn rest(&self, host: &str, cred: &Credential, req: Request) -> Response {
        let pq = req
            .uri()
            .path_and_query()
            .map(|p| p.as_str().to_string())
            .unwrap_or_else(|| "/".into());
        // The path under the public base (`https://dev.azure.com/<org>` has
        // the org in its path) goes under the node's base.
        let public_path = cred
            .public_api
            .strip_prefix("https://")
            .and_then(|r| r.split_once('/').map(|(_, p)| format!("/{p}")))
            .unwrap_or_default();
        let rest = if public_path.is_empty() {
            Some(pq.as_str())
        } else {
            pq.strip_prefix(&public_path)
        };
        let Some(rest) = rest else {
            return (
                StatusCode::FORBIDDEN,
                format!("egress: {host}{pq} is not under {}\n", cred.public_api),
            )
                .into_response();
        };
        let url = format!("{}{rest}", cred.api);
        self.forward(&self.http, req, &url, Some(&cred.authorization))
            .await
    }

    /// A read of a private Azure Artifacts feed, as the sandbox's identity.
    async fn ado_feed(&self, sandbox: &str, host: &str, req: Request) -> Response {
        let names = match self.packages.azure(host, req.method(), req.uri().path()) {
            Ok(n) => n,
            Err((status, why)) => {
                // A deployment may have the host as a public feed too: the
                // other feeds on it stay open, with no credential.
                if let Some(RuledKind::Feed(f)) = kind_of(host, &self.cfg.feeds) {
                    return self.feed(host, &f, req).await;
                }
                return crate::refuse(host, status, &why);
            }
        };
        self.packages
            .read_azure(&*self.source, sandbox, host, names, req)
            .await
    }

    /// A read of a configured public package feed, with its configured path
    /// and upstream.
    async fn feed(&self, host: &str, feed: &FeedHost, req: Request) -> Response {
        self.feed_with(&self.feeds, host, feed, req).await
    }

    /// A public host that an owner added in Settings. It has no credentials
    /// and DNS may lead only to public addresses.
    async fn owner_feed(&self, host: &str, feed: &FeedHost, mut req: Request) -> Response {
        if url_host_is_ip(host) {
            return crate::refuse(
                host,
                StatusCode::FORBIDDEN,
                "public package hosts must be DNS names, not IP addresses",
            );
        }
        strip_credentials(req.headers_mut());
        self.feed_with(&self.public_feeds, host, feed, req).await
    }

    async fn feed_with(
        &self,
        http: &reqwest::Client,
        host: &str,
        feed: &FeedHost,
        req: Request,
    ) -> Response {
        if !feed_method_allowed(req.method()) {
            ether_data::log::log_line(&format!(
                "egress: {host} refused: {} on a feed",
                req.method()
            ));
            return (
                StatusCode::METHOD_NOT_ALLOWED,
                [(axum::http::header::ALLOW, "GET, HEAD")],
                format!("egress: {host} is a package feed: it is read only (GET and HEAD)\n"),
            )
                .into_response();
        }
        let base = feed
            .upstream
            .clone()
            .unwrap_or_else(|| format!("https://{host}"));
        let pq = req
            .uri()
            .path_and_query()
            .map(|p| p.as_str().to_string())
            .unwrap_or_else(|| "/".into());
        let url = format!("{}{pq}", base.trim_end_matches('/'));
        if let Some(only) = &feed.path
            && !under(&url, base.trim_end_matches('/'), only)
        {
            ether_data::log::log_line(&format!("egress: {host} refused: a path not under {only}"));
            return (
                StatusCode::FORBIDDEN,
                format!("egress: only {only} is allowed on {host}\n"),
            )
                .into_response();
        }
        self.forward(http, req, &url, None).await
    }

    async fn forward(
        &self,
        http: &reqwest::Client,
        req: Request,
        url: &str,
        authorization: Option<&str>,
    ) -> Response {
        let (head, body) = req.into_parts();
        let mut out = http.request(head.method.clone(), url);
        for (k, v) in head.headers.iter() {
            if !hop_by_hop(k) && k != axum::http::header::HOST && !names_a_method(k) {
                out = out.header(k, v);
            }
        }
        if let Some(a) = authorization {
            out = out.header(axum::http::header::AUTHORIZATION, a);
        }
        if head.method != Method::GET && head.method != Method::HEAD {
            out = out.body(reqwest::Body::wrap_stream(body.into_data_stream()));
        }
        match out.send().await {
            Ok(r) => {
                let status = r.status();
                // The answer to a HEAD has no body to count: its length is the
                // one that the host gives (`docker pull` needs it).
                let no_body = head.method == Method::HEAD;
                let mut h = HeaderMap::new();
                for (k, v) in r.headers() {
                    if !hop_by_hop(k) || (no_body && k == axum::http::header::CONTENT_LENGTH) {
                        h.append(k.clone(), v.clone());
                    }
                }
                if no_body {
                    return (status, h, Body::empty()).into_response();
                }
                (status, h, Body::from_stream(r.bytes_stream())).into_response()
            }
            Err(e) => (
                StatusCode::BAD_GATEWAY,
                format!("egress: the host does not answer: {}\n", e.without_url()),
            )
                .into_response(),
        }
    }
}

/// Whether `url` is under the path `only` of `base`, as the client sends it
/// (`..`, also as `%2e%2e`, is resolved first).
fn under(url: &str, base: &str, only: &str) -> bool {
    let parsed = |u: &str| reqwest::Url::parse(u).ok();
    match (parsed(url), parsed(&format!("{base}{only}"))) {
        (Some(u), Some(b)) => u.origin() == b.origin() && u.path().starts_with(b.path()),
        _ => false,
    }
}

/// Headers that ask a server to take the request as another method. The rules
/// of the gateway are for the method that they see, so these do not go on.
fn names_a_method(k: &axum::http::HeaderName) -> bool {
    matches!(
        k.as_str(),
        "x-http-method-override" | "x-http-method" | "x-method-override"
    )
}

pub(crate) fn hop_by_hop(k: &HeaderName) -> bool {
    matches!(
        k.as_str(),
        "connection"
            | "keep-alive"
            | "proxy-connection"
            | "transfer-encoding"
            | "te"
            | "trailer"
            | "upgrade"
            | "content-length"
    )
}

/// The token of a read from a container registry (`/v2/…`). A registry gives
/// each reader a short token, also one with no account, and wants it back.
/// The call that gets the token goes out with no credential, so it is a token
/// for public images.
fn reader_token(req: &Request) -> Option<axum::http::HeaderValue> {
    if req.method() != Method::GET && req.method() != Method::HEAD
        || !req.uri().path().starts_with("/v2/")
    {
        return None;
    }
    let v = req.headers().get(axum::http::header::AUTHORIZATION)?;
    let bearer = v.as_bytes().get(..7)?.eq_ignore_ascii_case(b"bearer ");
    bearer.then(|| v.clone())
}

fn registry_token(
    private: &Found,
    kind: &Option<RuledKind>,
    req: &Request,
) -> Option<axum::http::HeaderValue> {
    match (private, kind) {
        (Found::None, Some(RuledKind::Feed(_))) => reader_token(req),
        _ => None,
    }
}

fn feed_method_allowed(method: &Method) -> bool {
    method == Method::GET || method == Method::HEAD
}

/// Drops what a sandbox sent as a credential: `Authorization` (a
/// placeholder such as `GH_TOKEN=ether-managed`, `SYSTEM_ACCESSTOKEN`, or a
/// token that leaked in), `Proxy-Authorization`, `Cookie`, and the egress
/// layer's own headers.
pub fn strip_credentials(h: &mut HeaderMap) {
    let drop: Vec<HeaderName> = h
        .keys()
        .filter(|k| {
            let n = k.as_str();
            n == "authorization"
                || n == "proxy-authorization"
                || n == "cookie"
                || n.starts_with("x-ether-")
        })
        .cloned()
        .collect();
    for k in drop {
        h.remove(k);
    }
}

/// Whether an HTTPS URL parser treats `host` as an IP literal, including
/// alternate IPv4 spellings that do not parse as `IpAddr` directly.
fn url_host_is_ip(host: &str) -> bool {
    reqwest::Url::parse(&format!("https://{host}"))
        .ok()
        .and_then(|url| {
            url.host_str()
                .map(|h| h.parse::<std::net::IpAddr>().is_ok())
        })
        .unwrap_or(false)
}

#[async_trait::async_trait]
impl EgressHooks for NodeEgress {
    async fn tls_for(&self, host: &str) -> Result<Arc<rustls::ServerConfig>, String> {
        self.ca()
            .await?
            .server_config(host, time::OffsetDateTime::now_utc())
    }

    async fn serve(&self, call: RuledCall, req: Request) -> Response {
        self.serve_ruled(call, req).await
    }

    fn audit(&self, rec: EgressRecord) {
        if rec.result.starts_with("refused") {
            ether_data::log::log_line(&format!(
                "egress: {} {}:{} {}",
                rec.sandbox, rec.host, rec.port, rec.result
            ));
        }
        let sandbox = rec.sandbox.clone();
        ether_run_tokens::audit_egress(&sandbox, rec);
    }
}

/// A request that the ACA egress proxy rewrote to the gateway: the
/// key and the ruled host from [`KEY_HEADER`] and [`HOST_HEADER`]. None for
/// any other request.
pub fn rewritten(req: &Request) -> Option<RuledCall> {
    let key = req.headers().get(KEY_HEADER)?.to_str().ok()?.to_string();
    let h = |name: &str| {
        req.headers()
            .get(name)
            .and_then(|v| v.to_str().ok())
            .map(|v| v.trim().to_ascii_lowercase())
    };
    let ruled = h(HOST_HEADER).unwrap_or_default();
    // A rule on a pattern (`*.visualstudio.com`) cannot name the host: the
    // request's own host then, which must match the pattern.
    let host = if ruled.starts_with("*.") {
        let named = h("x-forwarded-host")
            .or_else(|| h("host"))
            .map(|v| v.split(':').next().unwrap_or_default().to_string())
            .unwrap_or_default();
        if host_matches(&ruled, &named) {
            named
        } else {
            // The call is refused then: say what came.
            ether_data::log::log_line(&format!(
                "egress: a call on the rule {ruled} names the host {named:?}, which does not match"
            ));
            String::new()
        }
    } else {
        ruled
    };
    Some(RuledCall {
        sandbox: String::new(),
        key: Some(ether_sandbox::sandbox::Secret::new(key)),
        host,
        plain: false,
    })
}

/// The middleware of the sandbox listener: a request that the ACA egress proxy
/// rewrote goes to the egress gateway; everything else goes on.
pub async fn middleware(
    axum::extract::State(egress): axum::extract::State<Option<Arc<NodeEgress>>>,
    req: Request,
    next: axum::middleware::Next,
) -> Response {
    let Some(call) = rewritten(&req) else {
        return next.run(req).await;
    };
    let Some(node) = egress else {
        return (
            StatusCode::NOT_FOUND,
            "egress: this node has no egress gateway\n",
        )
            .into_response();
    };
    node.serve_ruled(call, req).await
}

/// A random egress key for a sandbox.
pub fn new_key() -> String {
    format!("egk_{}", ether_data::util::random_hex(24))
}

/// The CA certificate as the sandbox's environment carries it (base64 of
/// the PEM: one line).
pub fn ca_env(pem: &str) -> String {
    data_encoding::BASE64.encode(pem.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::public::is_public_ip;
    use crate::settings::ruled::ruled_hosts;
    use axum::http::HeaderValue;

    #[test]
    fn the_ruled_hosts_and_their_kinds() {
        let feeds = vec![FeedHost {
            host: "pkgs.example.test".into(),
            path: None,
            upstream: None,
        }];
        let cfg = EgressConfig {
            feeds: feeds.clone(),
            ..Default::default()
        };
        let hosts = ruled_hosts(&cfg);
        assert_eq!(
            hosts,
            vec![
                "github.com",
                "api.github.com",
                "dev.azure.com",
                "*.visualstudio.com",
                "raw.githubusercontent.com",
                "codeload.github.com",
                "tuf-repo-cdn.sigstore.dev",
                "tuf-repo.github.com",
                "pkgs.example.test"
            ]
        );
        assert_eq!(kind_of("GitHub.com", &feeds), Some(RuledKind::GithubGit));
        assert_eq!(
            kind_of("api.github.com", &feeds),
            Some(RuledKind::GithubApi)
        );
        assert_eq!(kind_of("dev.azure.com", &feeds), Some(RuledKind::Ado));
        assert_eq!(
            kind_of("acme.visualstudio.com", &feeds),
            Some(RuledKind::Ado)
        );
        assert_eq!(kind_of("visualstudio.com", &feeds), None);
        assert_eq!(kind_of("evilvisualstudio.com", &feeds), None);
        assert!(matches!(
            kind_of("pkgs.example.test", &feeds),
            Some(RuledKind::Feed(_))
        ));
        assert_eq!(kind_of("example.com", &feeds), None);
        assert_eq!(kind_of("gist.github.com", &feeds), None);
    }

    #[test]
    fn the_file_hosts_of_github_are_open_only_for_public_reads() {
        let mut cfg = EgressConfig::default();
        assert_eq!(
            kind_in("raw.githubusercontent.com", &cfg),
            Some(RuledKind::GithubFiles)
        );
        // The signing roots are reads with no credential.
        for h in SIGNING_HOSTS {
            assert!(matches!(kind_in(h, &cfg), Some(RuledKind::Feed(_))));
        }
        // Where the files of a release are: only the node goes there.
        for h in crate::github_public::STORAGE {
            assert_eq!(kind_in(h, &cfg), None);
        }
        cfg.github = crate::settings::github::PublicGithub::Off;
        for h in FILE_HOSTS.into_iter().chain(SIGNING_HOSTS) {
            assert_eq!(kind_in(h, &cfg), None);
            assert!(!ruled_hosts(&cfg).iter().any(|r| r == h));
        }
        // A deployment that made it a feed keeps the feed.
        cfg.feeds = crate::settings::feeds::parse("raw.githubusercontent.com").unwrap();
        cfg.github = Default::default();
        assert!(matches!(
            kind_in("raw.githubusercontent.com", &cfg),
            Some(RuledKind::Feed(_))
        ));
        let hosts = ruled_hosts(&cfg);
        assert_eq!(hosts.iter().filter(|h| h.starts_with("raw.")).count(), 1);
    }

    #[test]
    fn a_call_is_on_one_of_the_runs_own_repositories_or_on_none() {
        let own = [
            "https://github.com/acme/app.git".to_string(),
            "https://github.com/acme/lib.git".to_string(),
        ];
        let of = |host: &str, path: &str| own_repo(&own, host, path).map(|s| s.as_str());
        assert_eq!(
            of("github.com", "/acme/lib/git-receive-pack"),
            Some(own[1].as_str())
        );
        assert_eq!(
            of("api.github.com", "/repos/Acme/App/pulls"),
            Some(own[0].as_str())
        );
        // The run's own rules refuse this one, not the public ones.
        assert_eq!(
            of("api.github.com", "/repos/acme/app/../other"),
            Some(own[0].as_str())
        );
        assert_eq!(of("api.github.com", "/repos/acme/apple"), None);
        assert_eq!(of("github.com", "/acme/other.git/info/refs"), None);
        assert_eq!(own_repo(&[], "github.com", "/acme/app/info/refs"), None);
    }

    #[test]
    fn a_feeds_path_limit_holds_after_dots_are_resolved() {
        let base = "https://storage.example.test";
        let ok = |p: &str| under(&format!("{base}{p}"), base, "/bucket/");
        assert!(ok("/bucket/a.zip?Signature=x"));
        for p in [
            "/other/a.zip",
            "/bucket",
            "/",
            "/bucket/../other/a",
            "/bucket/%2e%2e/other/a",
        ] {
            assert!(!ok(p), "{p}");
        }
    }

    #[test]
    fn git_paths_map_to_the_runs_repository_only() {
        let gh = "https://github.com/acme/app.git";
        for p in [
            "/acme/app.git/info/refs",
            "/acme/app/info/refs",
            "/Acme/App.git/info/refs",
        ] {
            assert_eq!(
                git_tail(gh, "github.com", p),
                Ok(Some("info/refs".into())),
                "{p}"
            );
        }
        assert_eq!(
            git_tail(gh, "github.com", "/acme/app.git/git-receive-pack"),
            Ok(Some("git-receive-pack".into()))
        );
        assert!(git_tail(gh, "github.com", "/acme/other.git/info/refs").is_err());
        assert!(git_tail(gh, "github.com", "/acme/app/x.git/info/refs").is_err());
        assert!(git_tail(gh, "evil.example", "/acme/app.git/info/refs").is_err());
        assert_eq!(git_tail(gh, "github.com", "/acme/app"), Ok(None));
        assert_eq!(git_tail(gh, "github.com", "/info/refs"), Ok(None));

        let ado = "https://dev.azure.com/org/proj/_git/app";
        assert_eq!(
            git_tail(ado, "dev.azure.com", "/org/proj/_git/app/info/refs"),
            Ok(Some("info/refs".into()))
        );
        assert!(git_tail(ado, "dev.azure.com", "/org/proj/_git/other/info/refs").is_err());
        assert!(git_tail(ado, "acme.visualstudio.com", "/proj/_git/app/info/refs").is_err());
        let old = "https://acme.visualstudio.com/proj/_git/app";
        assert_eq!(
            git_tail(
                old,
                "acme.visualstudio.com",
                "/proj/_git/app/git-upload-pack"
            ),
            Ok(Some("git-upload-pack".into()))
        );
    }

    #[test]
    fn rest_reads_only_the_runs_repository() {
        let gh = "https://github.com/acme/app.git";
        let ok = |m: Method, h: &str, p: &str| rest_allowed(gh, h, &m, p).is_ok();
        assert!(ok(Method::GET, "api.github.com", "/repos/acme/app"));
        assert!(ok(Method::GET, "api.github.com", "/repos/acme/app/pulls"));
        assert!(ok(
            Method::HEAD,
            "api.github.com",
            "/repos/acme/app/contents/README.md"
        ));
        assert!(!ok(Method::POST, "api.github.com", "/repos/acme/app/pulls"));
        assert!(!ok(Method::GET, "api.github.com", "/repos/acme/apple"));
        assert!(!ok(Method::GET, "api.github.com", "/repos/acme/other"));
        assert!(!ok(Method::GET, "api.github.com", "/user"));
        assert!(!ok(
            Method::GET,
            "api.github.com",
            "/repos/acme/app/../other"
        ));
        assert!(!ok(Method::GET, "github.com", "/repos/acme/app"));

        let ado = "https://dev.azure.com/org/proj/_git/app";
        let ok = |m: Method, p: &str| rest_allowed(ado, "dev.azure.com", &m, p).is_ok();
        assert!(ok(Method::GET, "/org/proj/_apis/git/repositories/app"));
        assert!(ok(
            Method::GET,
            "/org/proj/_apis/git/repositories/app/pullrequests"
        ));
        assert!(!ok(Method::GET, "/org/proj/_apis/git/repositories/other"));
        assert!(!ok(Method::GET, "/org/proj/_apis/projects"));
        assert!(!ok(Method::PATCH, "/org/proj/_apis/git/repositories/app"));
    }

    #[test]
    fn a_sandbox_credential_never_passes() {
        let mut h = HeaderMap::new();
        h.insert(
            "authorization",
            HeaderValue::from_static("token ether-managed"),
        );
        h.insert(
            "proxy-authorization",
            HeaderValue::from_static("Basic eA=="),
        );
        h.insert("cookie", HeaderValue::from_static("a=b"));
        h.insert("x-ether-egress", HeaderValue::from_static("forged"));
        h.insert("accept", HeaderValue::from_static("*/*"));
        strip_credentials(&mut h);
        assert_eq!(h.len(), 1);
        assert!(h.contains_key("accept"));
    }

    #[test]
    fn url_parsing_rejects_alternate_numeric_ip_host_spellings() {
        for host in ["127.0.0.0x1", "0x7f.0.0.0x1"] {
            assert!(url_host_is_ip(host), "{host}");
        }
        assert!(!url_host_is_ip("packages.example.com"));
    }

    #[test]
    fn owner_added_hosts_are_read_only_public_feeds_without_credentials() {
        let req = Request::builder()
            .method(Method::GET)
            .uri("/v2/token")
            .header("authorization", "Bearer a-short-registry-token")
            .body(Body::empty())
            .unwrap();
        let configured = Some(RuledKind::Feed(FeedHost {
            host: "registry.example.test".into(),
            path: None,
            upstream: None,
        }));
        assert!(registry_token(&Found::None, &configured, &req).is_some());
        assert!(
            registry_token(
                &Found::None,
                &Some(RuledKind::OwnerFeed(FeedHost {
                    host: "registry.example.test".into(),
                    path: None,
                    upstream: None,
                })),
                &req
            )
            .is_none()
        );
        assert!(registry_token(&Found::None, &Some(RuledKind::GithubGit), &req).is_none());
        assert!(feed_method_allowed(&Method::GET));
        assert!(feed_method_allowed(&Method::HEAD));
        for method in [Method::POST, Method::PUT, Method::PATCH, Method::DELETE] {
            assert!(!feed_method_allowed(&method), "{method}");
        }
    }

    #[test]
    fn public_host_dns_cannot_resolve_to_private_or_reserved_addresses() {
        for ip in [
            "127.0.0.1",
            "10.0.0.1",
            "172.16.0.1",
            "192.168.1.1",
            "169.254.169.254",
            "100.64.0.1",
            "192.0.2.1",
            "198.51.100.1",
            "203.0.113.1",
            "168.63.129.16",
            "::1",
            "fc00::1",
            "fe80::1",
            "::ffff:127.0.0.1",
            "2001:db8::1",
            "3fff::1",
        ] {
            assert!(!is_public_ip(ip.parse().unwrap()), "{ip}");
        }
        for ip in [
            "1.1.1.1",
            "8.8.8.8",
            "2606:4700:4700::1111",
            "2001:4860:4860::8888",
        ] {
            assert!(is_public_ip(ip.parse().unwrap()), "{ip}");
        }
    }

    #[tokio::test]
    async fn no_filter_changes_nothing() {
        let ctx = FilterCtx {
            sandbox: "s".into(),
            run: None,
            host: "github.com".into(),
        };
        for filters in [Filters::default(), Filters(vec![Arc::new(NoFilter)])] {
            let req = Request::builder()
                .method("POST")
                .uri("/acme/app.git/git-upload-pack")
                .header("content-type", "application/x-git-upload-pack-request")
                .body(Body::from("0000"))
                .unwrap();
            let req = filters.request(&ctx, req).unwrap();
            assert_eq!(req.uri().path(), "/acme/app.git/git-upload-pack");
            assert_eq!(req.headers().len(), 1);
            let body = axum::body::to_bytes(req.into_body(), 1024).await.unwrap();
            assert_eq!(&body[..], b"0000");
            let resp = (StatusCode::OK, "pack").into_response();
            let resp = filters.response(&ctx, resp);
            assert_eq!(resp.status(), StatusCode::OK);
            let body = axum::body::to_bytes(resp.into_body(), 1024).await.unwrap();
            assert_eq!(&body[..], b"pack");
        }
    }

    #[tokio::test]
    async fn a_filter_sees_the_stream_and_may_refuse() {
        struct Upper;
        impl EgressFilter for Upper {
            fn request(
                &self,
                _: &FilterCtx,
                head: &mut axum::http::request::Parts,
            ) -> Result<(), String> {
                if head.uri.path().contains("secret") {
                    return Err("no".into());
                }
                Ok(())
            }
            fn response_chunk(&self, _: &FilterCtx, c: axum::body::Bytes) -> axum::body::Bytes {
                axum::body::Bytes::from(c.to_ascii_uppercase())
            }
        }
        let f = Filters(vec![Arc::new(Upper)]);
        let ctx = FilterCtx {
            sandbox: "s".into(),
            run: None,
            host: "h".into(),
        };
        let bad = Request::builder()
            .uri("/secret")
            .body(Body::empty())
            .unwrap();
        assert!(f.request(&ctx, bad).is_err());
        let resp = f.response(&ctx, (StatusCode::OK, "pack").into_response());
        let body = axum::body::to_bytes(resp.into_body(), 1024).await.unwrap();
        assert_eq!(&body[..], b"PACK");
    }
}
