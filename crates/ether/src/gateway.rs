//! The inference gateway. A sandbox calls the node at
//! `/gw/<run token>/...` with the front shape of its backend (Anthropic
//! messages or OpenAI chat). The node adds the real credential and forwards
//! the call, so no credential is in the sandbox.
//!
//! The gateway has a listener of its own (`gateway_http` in the node config,
//! loopback by default), apart from the web app and the API. A tunnel or a
//! proxy in front of the node therefore never reaches it, and a leaked run
//! token does not work from outside the computer.
//!
//! What a run token may do (see "Gateway limits" in `docs/decisions.md`):
//!
//! - Only the model endpoints that Pi calls for the run's backend kind
//!   ([`allowed_paths`]); any other path, an encoded or a dot path, or a
//!   query that is not Pi's own is refused with 403 and never sent upstream.
//! - At most [`GatewayLimits::max_calls`] calls per run (429 after it) and
//!   requests of at most [`GatewayLimits::max_request_bytes`] (413).
//! - A run with a runner in its sandbox: only over that runner's connection
//!   ([`bind_conn`], `/runner` in [`crate::runner_conn`]); a plain `/gw`
//!   call with the token is refused.
//! - Each call of a run leaves an audit record ([`GatewayCall`]): the path,
//!   the request size, the status and the time, never a header or a body.
//!
//! The same listener serves the Git route, `/git/<run token>/...`, for the
//! same run tokens (see [`crate::git_route`]).

use std::collections::{HashMap, HashSet};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use axum::body::{Body, Bytes};
use axum::extract::{Request, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;

use crate::app::App;
use crate::git_route::{GitRoute, GitState};
use crate::throttle::{self, Limited, Refusal, Why};
use ether_config::config::GatewayLimits;
use ether_core::facts::Core;
use ether_data::model::{self, Cmd};
use ether_data::types::{
    ActsAs, AzureMode, Backend, BackendKind, EgressCall, GatewayCall, GitCall,
};

/// The service of the gateway listener (the sandbox listener):
/// `/gw/<run token>/...`, `/git/<run token>/...`, the runner's WebSocket
/// `/runner` and the connections of Docker ([`crate::services`]), nothing
/// else (no web app, no API).
/// `egress` takes the calls that the ACA egress proxy rewrote from a ruled
/// host (see [`crate::egress_gw::middleware`]).
///
/// A node with no gateway role runs no runs: every path is a 404.
pub fn service(app: Arc<App>, egress: Option<Arc<crate::egress_gw::NodeEgress>>) -> axum::Router {
    if !app.roles.gateway {
        return axum::Router::new()
            .fallback(|| async { StatusCode::NOT_FOUND })
            .with_state(app);
    }
    axum::Router::new()
        .route("/gw/{token}/{*rest}", axum::routing::post(handle))
        .route("/runner", axum::routing::get(crate::runner_conn::upgrade))
        .route("/docker", axum::routing::get(crate::services::docker))
        .route("/services", axum::routing::get(crate::services::services))
        .route(
            "/services/stream/{id}",
            axum::routing::get(crate::services::stream),
        )
        .route(
            "/git/{token}/{*rest}",
            axum::routing::get(crate::git_route::handle).post(crate::git_route::handle),
        )
        .fallback(|| async { StatusCode::NOT_FOUND })
        // A call that the ACA egress proxy rewrote from a ruled host.
        .layer(axum::middleware::from_fn_with_state(
            egress,
            crate::egress_gw::middleware,
        ))
        .layer(axum::middleware::from_fn_with_state(
            app.clone(),
            crate::handover::layer,
        ))
        .with_state(app)
}

/// Binds the gateway listener on each of `addrs`. They share one port: a
/// later address with port 0 takes the port of the first.
pub async fn bind(addrs: &[String]) -> Result<Vec<TcpListener>, crate::Error> {
    let mut out: Vec<TcpListener> = Vec::new();
    for a in addrs {
        let mut addr: SocketAddr = match a.trim().parse() {
            Ok(x) => x,
            Err(_) => tokio::net::lookup_host(a.trim())
                .await
                .ok()
                .and_then(|mut i| i.next())
                .ok_or_else(|| {
                    format!("gateway_http: {a} is not an address (for example 127.0.0.1:4748)")
                })?,
        };
        if let Some(first) = out.first() {
            let port = first.local_addr()?.port();
            if addr.port() == 0 {
                addr.set_port(port);
            } else if addr.port() != port {
                return Err(format!(
                    "gateway_http: all addresses must use one port ({a} is not on port {port})"
                )
                .into());
            }
        }
        match ether_install::supervised::bind(addr).await {
            Ok(l) => out.push(l),
            Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => {
                return Err(format!(
                    "the model gateway cannot listen on {addr}: the port is in use. Stop what uses it, or set \"gateway_http\" in config.json to another loopback address (for example [\"127.0.0.1:4758\"])"
                )
                .into());
            }
            Err(e) => {
                return Err(format!("the model gateway cannot listen on {addr}: {e}").into());
            }
        }
    }
    if out.is_empty() {
        return Err("gateway_http: no address for the model gateway".into());
    }
    Ok(out)
}

/// The answer on the main listener for `/gw/...`: the gateway is not there.
pub async fn not_here() -> StatusCode {
    StatusCode::NOT_FOUND
}

/// What one run token may call.
#[derive(Clone, Debug)]
pub struct Route {
    pub kind: BackendKind,
    /// The upstream base URL; the path after the token is appended.
    pub upstream: String,
    pub secret: Option<String>,
    /// For `pi_login`: the Pi provider.
    pub provider: Option<String>,
    /// The backend's ID. A `github_copilot` route reads the person's GitHub
    /// token from the store at each call, so a sign-out ends it at once.
    pub backend: String,
    /// For a personal login: the person who owns it.
    pub person: Option<String>,
    /// For `azure_openai`: the connection, which decides the token, and the
    /// models that the run may ask for.
    pub azure: Option<(AzureMode, Vec<String>)>,
    /// For the Assistant in a person's own space: the person whose history
    /// the run may search (`ether/recall`, `ether/thread`). None for every
    /// other run.
    pub recall: Option<String>,
}

/// An audit record of a run token's call.
pub(crate) enum Record {
    Gw(GatewayCall),
    Git(GitCall),
    Egress(EgressCall),
}

/// A live run token.
struct Entry {
    route: Route,
    limits: GatewayLimits,
    /// The calls of the run so far, over all its tokens.
    calls: u64,
    /// The only runner connection that may use the token, if bound.
    conn: Option<u64>,
    /// Where the audit records of the calls go.
    audit: Option<mpsc::UnboundedSender<Record>>,
    run: Option<String>,
    /// The space of the run: with `run`, whom its Ether tools serve.
    space: Option<String>,
    /// The Git routes of the run: one for each of its repositories.
    git: Vec<Arc<GitState>>,
    /// The base of the public reads of a run with no repository.
    public_git: Option<Arc<GitState>>,
    /// The sandbox's egress key and the sandbox, if its calls to ruled hosts
    /// come through the egress layer ([`crate::egress_gw`]).
    egress: Option<(String, String)>,
    /// The egress key and the name of the sandbox's services VM.
    services: Option<(String, String)>,
    /// The egress connections of the run so far.
    egress_seq: u64,
    /// The thinking blocks that the model's service refused ([`old_thinking`]).
    refused: Refused,
    /// What the calls of the run wait for now.
    wait: Arc<Wait>,
    /// What the calls of the run used.
    meter: Arc<ether_usage::Meter>,
    /// Closes with the token: a model call in flight ends then.
    live: watch::Sender<()>,
}

/// How a run stands with the limits of its model service.
#[derive(Default)]
struct Wait {
    now: Mutex<Option<Why>>,
    /// The last call waited as long as it may, and failed.
    gave_up: AtomicBool,
}

/// While it lives, the run waits.
struct Waiting<'a>(&'a Wait);

impl<'a> Waiting<'a> {
    fn new(w: &'a Wait, why: Why) -> Self {
        *w.now.lock().expect("lock") = Some(why);
        Waiting(w)
    }
}

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        *self.0.now.lock().expect("lock") = None;
    }
}

/// Adds the time until its drop, also when the caller goes away.
struct Timed<'a>(tokio::time::Instant, &'a mut Duration);

impl<'a> Timed<'a> {
    fn new(total: &'a mut Duration) -> Self {
        Timed(tokio::time::Instant::now(), total)
    }
}

impl Drop for Timed<'_> {
    fn drop(&mut self) {
        *self.1 += self.0.elapsed();
    }
}

/// How long a model service may send nothing, before its answer or in it.
/// Pi's own limit for this is off, since the gateway holds calls longer.
pub const SILENCE: Duration = Duration::from_secs(300);

/// What the run of a token waits for now, if its model service takes no
/// calls.
pub fn waits(token: &str) -> Option<Why> {
    let routes = ROUTES.lock().expect("lock");
    *routes.get(token)?.wait.now.lock().expect("lock")
}

/// True if the last model call of the run failed because the service took no
/// calls for too long: to try again at once does not help.
pub fn gave_up(token: &str) -> bool {
    let routes = ROUTES.lock().expect("lock");
    routes
        .get(token)
        .is_some_and(|e| e.wait.gave_up.load(Ordering::Relaxed))
}

/// The thinking blocks that a run no longer sends, by a hash of their
/// signature.
type Refused = Arc<Mutex<HashSet<u64>>>;

static ROUTES: LazyLock<Mutex<HashMap<String, Entry>>> = LazyLock::new(Default::default);
/// The audit writer of each run token, for [`finish`].
static WRITERS: LazyLock<Mutex<HashMap<String, JoinHandle<()>>>> = LazyLock::new(Default::default);

/// Opens a run token with the default limits and no audit (tests, tools).
pub fn open(token: &str, route: Route) {
    insert(token, route, GatewayLimits::default(), 0, None);
}

/// The run of a token, for its audit records.
pub struct RunAudit {
    pub app: Arc<App>,
    pub space: String,
    pub run: String,
    /// The calls that the run made before (an earlier token of the run).
    pub calls: u64,
}

/// Opens the run token of a run: its limits, and an audit record of each
/// call, written in the run's space (kind `gwcall`, parent the run).
pub fn open_run(token: &str, route: Route, limits: GatewayLimits, audit: RunAudit) {
    let (tx, mut rx) = mpsc::unbounded_channel::<Record>();
    let RunAudit {
        app,
        space,
        run,
        calls,
    } = audit;
    let run_space = space.clone();
    let run_of_writer = run.clone();
    let writer = tokio::spawn(async move {
        // One write for all that wait: the end of the run waits for the last.
        let mut recs = Vec::new();
        while rx.recv_many(&mut recs, 200).await > 0 {
            let n = recs.len();
            let cmds = recs
                .drain(..)
                .map(|r| match r {
                    Record::Gw(c) => model::put_cmd(&c),
                    Record::Git(c) => model::put_cmd(&c),
                    Record::Egress(c) => model::put_cmd(&c),
                })
                .collect();
            let effects = Vec::new();
            if let Err(e) = app.spaces.write(&space, Cmd::Batch { cmds, effects }).await {
                eprintln!("gateway: {n} audit records of {run_of_writer} were not saved: {e}");
            }
        }
    });
    WRITERS.lock().expect("lock").insert(token.into(), writer);
    insert(token, route, limits, calls, Some((tx, run)));
    if let Some(e) = ROUTES.lock().expect("lock").get_mut(token) {
        e.space = Some(run_space);
    }
}

fn insert(
    token: &str,
    route: Route,
    limits: GatewayLimits,
    calls: u64,
    audit: Option<(mpsc::UnboundedSender<Record>, String)>,
) {
    let (audit, run) = match audit {
        Some((tx, run)) => (Some(tx), Some(run)),
        None => (None, None),
    };
    ROUTES.lock().expect("lock").insert(
        token.into(),
        Entry {
            route,
            limits,
            calls,
            conn: None,
            audit,
            run,
            space: None,
            git: Vec::new(),
            public_git: None,
            egress: None,
            services: None,
            egress_seq: 0,
            refused: Default::default(),
            wait: Default::default(),
            meter: Default::default(),
            live: watch::Sender::new(()),
        },
    );
}

/// The prices of the models of `b`, for the count of a run.
pub fn prices(b: &Backend) -> ether_usage::Prices {
    let (kind, provider, catalog) = (b.kind, b.provider.clone(), b.catalog.clone());
    Box::new(move |model| {
        let name = catalog.get(model).map_or(model, String::as_str);
        let provider = provider.as_deref();
        ether_model_hosts::pi_models::entry(kind, provider, "", model, name)["cost"].take()
    })
}

/// The count of what the calls of a token use. It outlives the token, so
/// the run can book the last call. A token that is not live has a new one.
pub fn meter(token: &str) -> Arc<ether_usage::Meter> {
    let routes = ROUTES.lock().expect("lock");
    routes
        .get(token)
        .map(|e| e.meter.clone())
        .unwrap_or_default()
}

/// Binds a live run token to its sandbox's egress key: the egress layer
/// finds the run of a call to a ruled host by the key. False if the token
/// is not live.
pub fn bind_egress(token: &str, key: &str, sandbox: &str) -> bool {
    match ROUTES.lock().expect("lock").get_mut(token) {
        Some(e) => {
            e.egress = Some((key.to_string(), sandbox.to_string()));
            true
        }
        None => false,
    }
}

/// Binds a live run token to the egress key of the services VM `vm` of
/// `sandbox`: it opens the package hosts of the run and nothing else. False:
/// the token is not live, or its own egress key is not bound yet.
pub fn bind_services(token: &str, key: &str, vm: &str, sandbox: &str) -> bool {
    if let Some(e) = ROUTES.lock().expect("lock").get_mut(token)
        && e.egress.as_ref().is_some_and(|(_, s)| s == sandbox)
    {
        e.services = Some((key.to_string(), vm.to_string()));
        return true;
    }
    false
}

/// Whose egress key a call has.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct EgressCaller {
    /// The run token.
    pub token: String,
    /// The run's sandbox, whose identity a private feed is read with.
    pub sandbox: String,
    /// The services VM, if the call is its own: only package hosts.
    pub services: Option<String>,
}

/// The run token of a sandbox's egress key (compared in constant time).
pub(crate) fn token_of_egress(key: &str) -> Option<EgressCaller> {
    let routes = ROUTES.lock().expect("lock");
    let mut found = None;
    for (token, e) in routes.iter() {
        let same = |k: &str| {
            k.len() == key.len()
                && k.bytes()
                    .zip(key.bytes())
                    .fold(0u8, |acc, (a, b)| acc | (a ^ b))
                    == 0
        };
        let Some((k, sandbox)) = &e.egress else {
            continue;
        };
        let services = e.services.as_ref().filter(|(k, _)| same(k));
        if same(k) || services.is_some() {
            found = Some(EgressCaller {
                token: token.clone(),
                sandbox: sandbox.clone(),
                services: services.map(|(_, vm)| vm.clone()),
            });
        }
    }
    found
}

/// The space and the run of a live run token.
pub(crate) fn run_of(token: &str) -> Option<(String, String)> {
    let routes = ROUTES.lock().expect("lock");
    let e = routes.get(token)?;
    Some((e.space.clone()?, e.run.clone()?))
}

/// Writes the audit record of one egress connection of `sandbox`, in the
/// run that its live run token belongs to. False if no live token has it.
pub(crate) fn audit_egress(
    sandbox: &str,
    rec: ether_sandbox::sandbox::egress::EgressRecord,
) -> bool {
    let mut routes = ROUTES.lock().expect("lock");
    let Some(e) = routes.values_mut().find(|e| {
        [&e.egress, &e.services]
            .into_iter()
            .flatten()
            .any(|(_, s)| s == sandbox)
    }) else {
        return false;
    };
    let (Some(tx), Some(run)) = (e.audit.clone(), e.run.clone()) else {
        return true;
    };
    e.egress_seq += 1;
    let created = ether_data::util::now_ms();
    // The time in the id: a later token of the run counts from 1 again.
    let _ = tx.send(Record::Egress(EgressCall {
        id: format!("{run}-egress-{created}-{:06}", e.egress_seq),
        run,
        seq: e.egress_seq,
        host: rec.host,
        port: rec.port,
        mode: rec.mode.into(),
        result: rec.result.chars().take(300).collect(),
        bytes_up: rec.bytes_up,
        bytes_down: rec.bytes_down,
        created,
    }));
    true
}

/// Opens the Git route of a live run token (after [`open`] or
/// [`open_run`]): the run's repository and branch, with the token's binding
/// and audit. `calls` is the Git calls that the run made before (an earlier
/// token). False if the token is not live.
pub fn open_git(token: &str, route: GitRoute, calls: u64) -> bool {
    open_gits(token, vec![route], calls)
}

/// [`open_git`] for each repository of the run. They share the audit, its
/// count and the limit of open calls.
pub fn open_gits(token: &str, routes_of: Vec<GitRoute>, calls: u64) -> bool {
    let mut routes = ROUTES.lock().expect("lock");
    let Some(e) = routes.get_mut(token) else {
        return false;
    };
    let audit = e.audit.clone().zip(e.run.clone());
    let mut git: Vec<Arc<GitState>> = Vec::new();
    for route in routes_of {
        let st = match git.first() {
            Some(first) => first.sibling(route),
            None => GitState::new(route, calls, audit.clone()),
        };
        git.push(Arc::new(st));
    }
    e.git = git;
    true
}

/// The Git side of a run's reads of the public GitHub repository `name`, at
/// `upstream`: with no credential, and with the limits, the count of open
/// calls and the audit of the run. None if the token is not live.
pub(crate) fn public_git(token: &str, name: &str, upstream: &str) -> Option<Arc<GitState>> {
    let mut routes = ROUTES.lock().expect("lock");
    let e = routes.get_mut(token)?;
    let audit = e.audit.clone().zip(e.run.clone());
    let base = e.git.first().cloned().unwrap_or_else(|| {
        e.public_git
            .get_or_insert_with(|| {
                // The time: a later token of the run counts on from it.
                Arc::new(GitState::new(
                    GitRoute::public_read(name, upstream),
                    ether_data::util::now_ms(),
                    audit,
                ))
            })
            .clone()
    });
    Some(Arc::new(base.public_read(name, upstream)))
}

/// The Git routes of a token for `caller`, at least one. An unknown
/// token, or one with no Git route, is a 404 (never a 401, so no credential prompt in the
/// sandbox).
pub(crate) fn git_states(token: &str, caller: Caller) -> Result<Vec<Arc<GitState>>, Response> {
    let routes = ROUTES.lock().expect("lock");
    let Some(e) = routes.get(token) else {
        return Err((StatusCode::NOT_FOUND, "unknown run token").into_response());
    };
    // A token bound to a runner connection carries its Git calls over that
    // connection (the runner's local forward), never as a plain `/git` call.
    match (e.conn, caller) {
        // The egress layer found the token by the sandbox's egress key, which
        // is never in the sandbox.
        (_, Caller::Egress) => {}
        (Some(bound), Caller::Conn(c)) if bound == c => {}
        (Some(_), _) => {
            return Err((
                StatusCode::FORBIDDEN,
                "this run token works only over its own runner connection",
            )
                .into_response());
        }
        (None, Caller::Conn(_)) => {
            return Err((
                StatusCode::FORBIDDEN,
                "this run token is not bound to a runner connection",
            )
                .into_response());
        }
        (None, Caller::Http) => {}
    }
    if e.git.is_empty() {
        return Err((StatusCode::NOT_FOUND, "this run has no Git route").into_response());
    }
    Ok(e.git.clone())
}

/// Binds a run token to a runner connection (its slot in
/// [`crate::runner_conn`]): from now on the gateway takes it only from the
/// model calls of that connection, never from a plain `/gw` call.
pub fn bind_conn(token: &str, conn: u64) {
    if let Some(e) = ROUTES.lock().expect("lock").get_mut(token) {
        e.conn = Some(conn);
    }
}

/// Who calls the gateway.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Caller {
    /// A plain HTTP call on the gateway listener.
    Http,
    /// A model call over a runner connection (its slot).
    Conn(u64),
    /// A call to a ruled host that the egress layer took (Git only; never a
    /// model call).
    Egress,
}

/// Ends a run token at once, and its model calls in flight. Its last audit
/// records are still written.
pub fn close(token: &str) {
    ROUTES.lock().expect("lock").remove(token);
    WRITERS.lock().expect("lock").remove(token);
}

/// Ends a run token, and its model calls in flight, and waits until its
/// audit records are written.
pub async fn finish(token: &str) {
    ROUTES.lock().expect("lock").remove(token);
    let writer = WRITERS.lock().expect("lock").remove(token);
    if let Some(w) = writer {
        let _ = w.await;
    }
}

/// The model endpoints, after the run token, that Pi calls for a backend:
/// the `api` values that [`shape`] and [`ether_model_hosts::copilot::api_of`] give.
/// `anthropic-messages` is `v1/messages` (with the query `beta=true`),
/// `openai-completions` is `chat/completions`, `openai-responses` is
/// `responses`. Pi counts tokens itself and reads no model list.
pub fn allowed_paths(kind: BackendKind, provider: Option<&str>) -> &'static [&'static str] {
    const MESSAGES: &[&str] = &["v1/messages"];
    const CHAT: &[&str] = &["chat/completions"];
    const RESPONSES: &[&str] = &[ether_model_hosts::azure::RESPONSES];
    const COPILOT: &[&str] = &["chat/completions", "responses", "v1/messages"];
    match kind {
        BackendKind::Anthropic => MESSAGES,
        BackendKind::Openai | BackendKind::OpenaiCompatible | BackendKind::Echo => CHAT,
        BackendKind::AzureOpenai => RESPONSES,
        BackendKind::GithubCopilot => COPILOT,
        BackendKind::PiLogin => match provider.unwrap_or_default() {
            "anthropic" => MESSAGES,
            _ => CHAT,
        },
    }
}

/// What a path after the run token is.
#[derive(Debug, PartialEq, Eq)]
pub enum Target<'a> {
    /// A model endpoint, from [`allowed_paths`].
    Model(&'static str),
    /// An Ether tool (`ether/<op>`).
    Tool(&'a str),
}

/// Checks the raw path after the run token (as sent, not decoded) and its
/// query. Refused: any percent encoding, a backslash, an empty, `.` or `..`
/// segment (`//`, a leading or trailing `/`), a path that is not an allowed
/// endpoint of the backend, and any query but `beta=true` on `v1/messages`
/// (the Anthropic SDK's beta messages). The query is not sent upstream.
pub fn check_path<'a>(
    kind: BackendKind,
    provider: Option<&str>,
    rest: &'a str,
    query: Option<&str>,
) -> Result<Target<'a>, String> {
    let shown: String = rest.chars().take(80).collect();
    if rest.contains('%') || rest.contains('\\') || rest.chars().any(|c| c.is_control()) {
        return Err(format!(
            "the model gateway does not take encoded paths ({shown})"
        ));
    }
    if rest
        .split('/')
        .any(|s| s.is_empty() || s == "." || s == "..")
    {
        return Err(format!(
            "the model gateway does not take this path ({shown}): empty, `.` or `..` parts"
        ));
    }
    if let Some(op) = rest.strip_prefix("ether/") {
        if query.is_some_and(|q| !q.is_empty()) {
            return Err("the Ether tools take no query".into());
        }
        return Ok(Target::Tool(op));
    }
    let allowed = allowed_paths(kind, provider);
    let Some(path) = allowed.iter().find(|p| **p == rest) else {
        return Err(format!(
            "the model gateway does not forward {shown}: a run may call only {}",
            allowed.join(", ")
        ));
    };
    match query.filter(|q| !q.is_empty()) {
        None => {}
        Some("beta=true") if *path == "v1/messages" => {}
        Some(_) => {
            return Err(format!(
                "the model gateway does not forward this query on {path}"
            ));
        }
    }
    Ok(Target::Model(path))
}

/// The Pi `api` value and the upstream base of a backend.
pub fn shape(
    kind: BackendKind,
    base_url: Option<&str>,
    provider: Option<&str>,
) -> (&'static str, String) {
    match kind {
        BackendKind::Anthropic => ("anthropic-messages", "https://api.anthropic.com".into()),
        BackendKind::Openai => ("openai-completions", "https://api.openai.com/v1".into()),
        BackendKind::OpenaiCompatible => (
            "openai-completions",
            base_url.unwrap_or_default().trim_end_matches('/').into(),
        ),
        BackendKind::AzureOpenai => ("openai-responses", base_url.unwrap_or_default().into()),
        BackendKind::Echo => ("openai-completions", String::new()),
        // The API base comes from the Copilot token at each call.
        BackendKind::GithubCopilot => ("openai-completions", String::new()),
        BackendKind::PiLogin => match provider.unwrap_or_default() {
            "anthropic" => ("anthropic-messages", "https://api.anthropic.com".into()),
            "github-copilot" => (
                "openai-completions",
                "https://api.individual.githubcopilot.com".into(),
            ),
            _ => ("openai-completions", base_url.unwrap_or_default().into()),
        },
    }
}

/// The Pi `api` value and the route of a run's backend. A personal login
/// serves only runs that act as its own person.
pub fn route_for(
    backend: &Backend,
    acts_as: &ActsAs,
    model: &str,
    secret: Option<String>,
) -> Result<(&'static str, Route), String> {
    if backend.is_personal() {
        let own = matches!(acts_as, ActsAs::Owner { person } if backend.person.as_deref() == Some(person.as_str()));
        if !own {
            return Err(format!(
                "{} is a personal model: it serves only its own person's runs",
                backend.name
            ));
        }
    }
    let (mut api, upstream) = shape(
        backend.kind,
        backend.base_url.as_deref(),
        backend.provider.as_deref(),
    );
    if backend.kind == BackendKind::AzureOpenai {
        let mode = backend
            .azure
            .ok_or_else(|| format!("{} does not say how it connects to Azure", backend.name))?;
        ether_model_hosts::azure::endpoint(mode, &upstream)?;
    }
    let mut secret = secret;
    if backend.kind == BackendKind::GithubCopilot {
        api = ether_model_hosts::copilot::api_of(model);
        secret = None;
    }
    Ok((
        api,
        Route {
            kind: backend.kind,
            upstream,
            secret,
            provider: backend.provider.clone(),
            backend: backend.id.clone(),
            person: backend.person.clone(),
            azure: backend.azure.map(|m| (m, backend.models.clone())),
            recall: None,
        },
    ))
}

/// `user` when the last message is the person's, else `agent` (a follow-up
/// after tool results). Copilot counts premium requests by it.
fn initiator(body: &Value) -> &'static str {
    let items = body["messages"].as_array().or(body["input"].as_array());
    let Some(last) = items.and_then(|a| a.last()) else {
        return "user";
    };
    let tool_part = last["content"].as_array().is_some_and(|parts| {
        parts
            .iter()
            .any(|p| p["type"] == "tool_result" || p["type"] == "function_call_output")
    });
    if last["role"] == "user" && !tool_part {
        "user"
    } else {
        "agent"
    }
}

/// Takes thinking blocks out of a Messages request: the ones in `refused`,
/// and with `all` every one, which then go into `refused`. None if the
/// request has none of them.
///
/// Newer Claude models bind a thinking block to all that came before it:
/// the system prompt, the tools and the messages. A thread that goes on
/// after an update of Ether, or after a change of its agent, can have other
/// tools or instructions than its earlier turns, and the service refuses the
/// whole request. Without the blocks the conversation goes on; the text and
/// the tool calls stay. The run leaves out the same blocks in each later
/// request, so that the blocks which came after them stay valid and the
/// prompt cache keeps working.
fn old_thinking(body: &[u8], refused: &mut HashSet<u64>, all: bool) -> Option<Vec<u8>> {
    use std::hash::{DefaultHasher, Hash, Hasher};
    if !all && refused.is_empty() {
        return None;
    }
    let mut v: Value = serde_json::from_slice(body).ok()?;
    let mut found = false;
    let messages = v["messages"].as_array_mut()?;
    messages.retain_mut(|m| {
        let Some(parts) = m["content"].as_array_mut() else {
            return true;
        };
        let before = parts.len();
        parts.retain(|p| {
            let mark = match p["type"].as_str() {
                Some("thinking") => &p["signature"],
                Some("redacted_thinking") => &p["data"],
                _ => return true,
            };
            let mut h = DefaultHasher::new();
            mark.as_str().unwrap_or_default().hash(&mut h);
            let h = h.finish();
            if all {
                refused.insert(h);
            }
            !refused.contains(&h)
        });
        found |= parts.len() < before;
        // A turn of only thinking: the service takes no empty turn.
        parts.len() == before || !parts.is_empty()
    });
    found.then(|| v.to_string().into_bytes())
}

/// The service's answer for a thinking block of another conversation.
fn refuses_thinking(answer: &[u8]) -> bool {
    let t = String::from_utf8_lossy(answer);
    t.contains("Invalid `signature` in `thinking` block")
        || t.contains("Invalid `data` in `redacted_thinking` block")
}

/// Whether a request has an image, for the Copilot vision header.
fn has_image(body: &Value) -> bool {
    let items = body["messages"].as_array().or(body["input"].as_array());
    items.into_iter().flatten().any(|m| {
        m["content"].as_array().is_some_and(|parts| {
            parts.iter().any(|p| {
                matches!(
                    p["type"].as_str(),
                    Some("image" | "image_url" | "input_image")
                )
            })
        })
    })
}

/// One admitted call: what the handler needs from the token's entry.
struct Admitted {
    route: Route,
    limits: GatewayLimits,
    seq: u64,
    audit: Option<(mpsc::UnboundedSender<Record>, String)>,
    /// The run's space and ID.
    run: Option<(String, String)>,
    refused: Refused,
    wait: Arc<Wait>,
    meter: Arc<ether_usage::Meter>,
    live: watch::Receiver<()>,
}

/// Looks up a token for `caller` and counts the call. A wrong
/// caller or a run over its calls is not counted (and leaves no record).
fn admit(token: &str, caller: Caller) -> Result<Admitted, Response> {
    let mut routes = ROUTES.lock().expect("lock");
    let Some(e) = routes.get_mut(token) else {
        return Err((StatusCode::UNAUTHORIZED, "unknown run token").into_response());
    };
    match (e.conn, caller) {
        (_, Caller::Egress) => {
            return Err((
                StatusCode::FORBIDDEN,
                "the egress layer does not take model calls",
            )
                .into_response());
        }
        (Some(bound), Caller::Conn(c)) if bound == c => {}
        (None, Caller::Conn(_)) | (Some(_), _) => {
            eprintln!(
                "gateway: a call for a run token refused: the token is bound to another runner connection, or to none"
            );
            return Err((
                StatusCode::FORBIDDEN,
                "this run token works only over its own runner connection",
            )
                .into_response());
        }
        (None, Caller::Http) => {}
    }
    if e.calls >= e.limits.max_calls {
        return Err((
            StatusCode::TOO_MANY_REQUESTS,
            format!(
                "the run reached its limit of {} model calls on the Ether gateway (`gateway_limits.max_calls` in Ether's config)",
                e.limits.max_calls
            ),
        )
            .into_response());
    }
    e.calls += 1;
    Ok(Admitted {
        route: e.route.clone(),
        limits: e.limits,
        seq: e.calls,
        audit: e.audit.clone().zip(e.run.clone()),
        run: e.space.clone().zip(e.run.clone()),
        refused: e.refused.clone(),
        wait: e.wait.clone(),
        meter: e.meter.clone(),
        live: e.live.subscribe(),
    })
}

pub async fn handle(State(app): State<Arc<App>>, req: Request) -> Response {
    // A caller that hangs up drops this call.
    serve(&app, Caller::Http, req, std::future::pending()).await
}

/// One gateway call, from the listener or from a runner connection: `req`
/// is a POST to `/gw/<run token>/<rest>`. The token check, the path
/// allowlist, the limits and the audit are the same for both. `gone` ends
/// when nobody waits for the answer any more: a call that waits for a rate
/// limit must not go out then, since the runner sends it again.
pub async fn serve(
    app: &App,
    caller: Caller,
    req: Request,
    gone: impl Future<Output = ()>,
) -> Response {
    let started = Instant::now();
    // The raw path, not decoded: an encoded path is refused, never decoded
    // into another endpoint.
    let raw = req.uri().path().to_string();
    let query = req.uri().query().map(String::from);
    let Some((token, rest)) = raw.strip_prefix("/gw/").and_then(|r| r.split_once('/')) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let a = match admit(token, caller) {
        Ok(a) => a,
        Err(r) => return r,
    };
    let mut request_bytes = 0u64;
    let mut waited = Duration::ZERO;
    let mut asked = None;
    let resp = call(
        app,
        &a,
        rest,
        query.as_deref(),
        req,
        &mut request_bytes,
        &mut waited,
        &mut asked,
        gone,
    )
    .await;
    let record = a.audit.as_ref().map(|(tx, run)| {
        let now = ether_data::util::now_ms();
        let rec = GatewayCall {
            id: format!("{run}-gw-{:06}", a.seq),
            run: run.clone(),
            seq: a.seq,
            kind: a.route.kind,
            path: rest.chars().take(200).collect(),
            request_bytes,
            status: resp.status().as_u16(),
            ms: started.elapsed().as_millis() as u64,
            waited_ms: waited.as_millis() as u64,
            model: asked.clone().filter(|m| !m.is_empty()),
            input_tokens: None,
            output_tokens: None,
            cache_read_tokens: None,
            cache_write_tokens: None,
            cost_micros: None,
            created: now,
        };
        let _ = tx.send(Record::Gw(rec.clone()));
        let tx = tx.downgrade();
        // The same record again, now with its usage.
        let keep: ether_usage::Keep = Box::new(move |rec| {
            if let Some(tx) = tx.upgrade() {
                let _ = tx.send(Record::Gw(rec));
            }
        });
        (rec, keep)
    });
    match asked {
        Some(model) if resp.status().is_success() => {
            ether_usage::counted(resp, &model, &a.meter, a.live.clone(), record)
        }
        _ => resp,
    }
}

#[allow(clippy::too_many_arguments)]
async fn call(
    app: &App,
    a: &Admitted,
    rest: &str,
    query: Option<&str>,
    req: Request,
    request_bytes: &mut u64,
    waited: &mut Duration,
    asked: &mut Option<String>,
    gone: impl Future<Output = ()>,
) -> Response {
    let route = &a.route;
    let target = match check_path(route.kind, route.provider.as_deref(), rest, query) {
        Ok(t) => t,
        Err(e) => return (StatusCode::FORBIDDEN, e).into_response(),
    };
    let max = a.limits.max_request_bytes;
    let too_big = || {
        (
            StatusCode::PAYLOAD_TOO_LARGE,
            format!(
                "the request is larger than the Ether gateway takes ({max} bytes, `gateway_limits.max_request_bytes` in Ether's config)"
            ),
        )
            .into_response()
    };
    let declared = req
        .headers()
        .get("content-length")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok());
    if let Some(n) = declared {
        *request_bytes = n;
        if n > max {
            return too_big();
        }
    }
    let headers = req.headers().clone();
    let body = match axum::body::to_bytes(req.into_body(), max as usize).await {
        Ok(b) => b,
        Err(_) => return too_big(),
    };
    *request_bytes = body.len() as u64;
    let rest = match target {
        Target::Tool(op @ ("recall" | "thread")) => {
            return ether_tool(app, route, op, &body).await;
        }
        Target::Tool(name) => return crate::tools::serve(app, a.run.as_ref(), name, &body).await,
        Target::Model(p) => p,
    };
    let name = asked.insert(ether_usage::model_of(&body)).clone();
    let body = ether_usage::asked(route.kind, rest, body);
    // Nobody waits for the answer once the run is over. The end of the run
    // waits for this call (its audit record), so the call must not wait for
    // the model.
    let mut live = a.live.clone();
    tokio::select! {
        r = model(app, a, rest, &name, headers, body, waited) => r,
        _ = gone => (StatusCode::SERVICE_UNAVAILABLE, "the runner is gone").into_response(),
        _ = live.changed() => (StatusCode::SERVICE_UNAVAILABLE, "the run ended").into_response(),
    }
}

/// One call of a model endpoint: the service's answer, as it comes. While
/// the service is over its limit, the call waits and goes again (see
/// [`crate::throttle`]); `waited` counts that time.
async fn model(
    app: &App,
    a: &Admitted,
    rest: &str,
    name: &str,
    headers: HeaderMap,
    body: Bytes,
    waited: &mut Duration,
) -> Response {
    if a.route.kind == BackendKind::Echo {
        return echo(&body);
    }
    let key = format!("{} {name}", a.route.backend);
    let most = Duration::from_secs(a.limits.max_wait_secs);
    let mut last: Option<Limited> = None;
    loop {
        let pass = if most.is_zero() {
            app.throttle.free(&key)
        } else {
            let why = app.throttle.waits(&key);
            let _shows = why.map(|w| Waiting::new(&a.wait, w));
            let left = most.saturating_sub(*waited);
            let _time = Timed::new(waited);
            match tokio::time::timeout(left, app.throttle.enter(&key)).await {
                Ok(pass) => pass,
                Err(_) => {
                    drop(_time);
                    let why = last.as_ref().map(|l| l.why).or(why);
                    return give_up(a, name, *waited, why.unwrap_or(Why::Rate), last);
                }
            }
        };
        let ear = ether_core::refusals::Ear::new(&app.refusals, &a.route.backend);
        let mut resp = match ask(app, a, rest, &headers, body.clone()).await {
            Ok(r) => r,
            Err(r) => {
                // The gateway's own 401: GitHub takes the Copilot login no
                // more. (A Pi login that is missing is about this node.)
                if a.route.kind == BackendKind::GithubCopilot {
                    ear.status(r.status().as_u16());
                }
                return r;
            }
        };
        ear.status(resp.status().as_u16());
        let h = answer_headers(&resp);
        let status = resp.status();
        let streams = h
            .get("content-type")
            .is_some_and(|v| v.as_bytes().starts_with(b"text/event-stream"));
        let limited = if status.is_success() && streams {
            match throttle::start_of(&mut resp).await {
                Ok(held) => {
                    pass.taken();
                    a.wait.gave_up.store(false, Ordering::Relaxed);
                    return passed_on(held, resp);
                }
                Err(Refusal::Limited(l)) => l,
                Err(Refusal::Broken(e)) => return (StatusCode::BAD_GATEWAY, e).into_response(),
            }
        } else if matches!(status.as_u16(), 429 | 503 | 529) {
            let headers = resp.headers().clone();
            let answer = match resp.bytes().await {
                Ok(b) => b,
                Err(e) => return (StatusCode::BAD_GATEWAY, e.to_string()).into_response(),
            };
            let header = |k: &str| Some(headers.get(k)?.to_str().ok()?.to_string());
            match throttle::limited(status.as_u16(), header, &answer) {
                Some(l) => l,
                None => return (status, h, answer).into_response(),
            }
        } else {
            if status.is_success() {
                pass.taken();
                a.wait.gave_up.store(false, Ordering::Relaxed);
            }
            return passed_on(Vec::new(), resp);
        };
        if most.is_zero() {
            return give_up(a, name, *waited, limited.why, Some(limited));
        }
        let pause = pass.refused(limited.why, limited.after);
        let most = match limited.why {
            Why::Rate => most,
            Why::Busy => most.min(throttle::LONGEST_BUSY),
        };
        if *waited + limited.after.unwrap_or(pause) > most {
            return give_up(a, name, *waited, limited.why, Some(limited));
        }
        eprintln!(
            "gateway: the service of the model {name} takes no calls now ({:?}); the next one goes in {:.1} s",
            limited.why,
            pause.as_secs_f64()
        );
        last = Some(limited);
    }
}

/// The error of a call that may wait no longer.
fn give_up(
    a: &Admitted,
    name: &str,
    waited: Duration,
    why: Why,
    last: Option<Limited>,
) -> Response {
    a.wait.gave_up.store(true, Ordering::Relaxed);
    let (status, what) = match why {
        Why::Busy => (StatusCode::SERVICE_UNAVAILABLE, "has no capacity"),
        Why::Rate => (StatusCode::TOO_MANY_REQUESTS, "is over its rate limit"),
    };
    let mut e = format!("The model {name} {what}.");
    if waited >= Duration::from_secs(1) {
        e += &format!(" Ether waited {}.", span(waited));
    }
    if let Some(d) = last.as_ref().and_then(|l| l.after) {
        e += &format!(" The service says to wait {} more.", span(d));
    }
    e += " Retry later, or give the model more quota.";
    if let Some(l) = last.filter(|l| !l.says.is_empty()) {
        e += &format!(" The service said: {}", l.says);
    }
    eprintln!("gateway: {e}");
    (status, e).into_response()
}

/// A time in words, rounded up.
fn span(d: Duration) -> String {
    let n = d.as_secs_f64().ceil() as u64;
    let (n, unit) = match n {
        0..120 => (n, "second"),
        120..7200 => (n.div_ceil(60), "minute"),
        _ => (n.div_ceil(3600), "hour"),
    };
    format!("{n} {unit}{}", if n == 1 { "" } else { "s" })
}

/// Sends one call to the model's service. An error is the gateway's own
/// answer.
async fn ask(
    app: &App,
    a: &Admitted,
    rest: &str,
    headers: &HeaderMap,
    body: Bytes,
) -> Result<reqwest::Response, Response> {
    let route = &a.route;
    if route.kind == BackendKind::AzureOpenai {
        let Some((mode, models)) = &route.azure else {
            return Err((StatusCode::BAD_GATEWAY, "no Azure connection").into_response());
        };
        if let Err(e) = ether_model_hosts::azure::allowed(models, &body) {
            return Err((StatusCode::FORBIDDEN, e).into_response());
        }
        // None of the sandbox's headers: the node sets all of them.
        let sent = app
            .model_hosts
            .azure
            .send(*mode, &route.upstream, body)
            .await;
        return sent.map_err(|e| {
            eprintln!("gateway: {e}");
            (StatusCode::BAD_GATEWAY, e).into_response()
        });
    }
    let mut upstream = route.upstream.clone();
    let mut copilot = None;
    if route.kind == BackendKind::GithubCopilot {
        let person = route.person.clone().unwrap_or_default();
        let github_token = match app.secret(&route.backend).await {
            Ok(Some(t)) => t,
            Ok(None) => {
                return Err((
                    StatusCode::UNAUTHORIZED,
                    "the GitHub Copilot login is gone: sign in again in Settings, My models",
                )
                    .into_response());
            }
            Err(e) => {
                return Err((StatusCode::SERVICE_UNAVAILABLE, e.to_string()).into_response());
            }
        };
        match app.model_hosts.copilot.token(&person, &github_token).await {
            Ok(t) => {
                upstream = t.api.clone();
                copilot = Some(t.token);
            }
            Err(e) => return Err((StatusCode::UNAUTHORIZED, e).into_response()),
        }
    }
    let url = format!("{upstream}/{rest}");
    let client = reqwest::Client::builder()
        .read_timeout(SILENCE)
        .build()
        .expect("the HTTP client builds");
    let messages = rest == "v1/messages";
    let body = messages
        .then(|| old_thinking(&body, &mut a.refused.lock().expect("lock"), false))
        .flatten()
        .map(Bytes::from)
        .unwrap_or(body);
    let mut out = client.post(&url).body(body.clone());
    for (k, v) in headers.iter() {
        let name = k.as_str();
        if matches!(
            name,
            "content-type" | "accept" | "anthropic-version" | "anthropic-beta"
        ) || name.starts_with("openai-")
        {
            out = out.header(k, v);
        }
    }
    out = match (route.kind, route.secret.as_deref()) {
        (BackendKind::Anthropic, Some(k)) => out.header("x-api-key", k),
        (BackendKind::Openai | BackendKind::OpenaiCompatible, Some(k)) => out.bearer_auth(k),
        (BackendKind::GithubCopilot, _) => {
            let v: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
            let mut o = ether_model_hosts::copilot::with_copilot_headers(out)
                .bearer_auth(copilot.unwrap_or_default())
                .header("Openai-Intent", "conversation-edits")
                .header("X-Initiator", initiator(&v));
            if has_image(&v) {
                o = o.header("Copilot-Vision-Request", "true");
            }
            o
        }
        (BackendKind::PiLogin, _) => {
            let provider = route.provider.clone().unwrap_or_default();
            match ether_sandbox::harness::pi_token(&provider).await {
                Some(t) => {
                    let mut o = out.bearer_auth(t);
                    if provider == "anthropic" {
                        o = o.header("anthropic-beta", "oauth-2025-04-20");
                    }
                    if provider == "github-copilot" {
                        o = o
                            .header("copilot-integration-id", "vscode-chat")
                            .header("editor-version", "vscode/1.99.0");
                    }
                    o
                }
                None => {
                    return Err((
                        StatusCode::UNAUTHORIZED,
                        format!("the Pi login for {provider} is not ready: run `pi auth login {provider}` on this node"),
                    )
                        .into_response());
                }
            }
        }
        _ => out,
    };
    let again = if messages { out.try_clone() } else { None };
    let failed = |e: reqwest::Error| (StatusCode::BAD_GATEWAY, e.to_string()).into_response();
    let resp = out.send().await.map_err(failed)?;
    if resp.status() == StatusCode::BAD_REQUEST
        && let Some(again) = again
    {
        let h = answer_headers(&resp);
        let answer = resp.bytes().await.map_err(failed)?;
        let without = refuses_thinking(&answer)
            .then(|| old_thinking(&body, &mut a.refused.lock().expect("lock"), true))
            .flatten();
        let Some(without) = without else {
            return Err((StatusCode::BAD_REQUEST, h, answer).into_response());
        };
        eprintln!(
            "gateway: the conversation's tools or instructions changed; the run goes on without its earlier thinking"
        );
        return again.body(without).send().await.map_err(failed);
    }
    Ok(resp)
}

fn answer_headers(resp: &reqwest::Response) -> HeaderMap {
    let mut h = HeaderMap::new();
    if let Some(ct) = resp.headers().get("content-type") {
        h.insert("content-type", ct.clone());
    }
    h
}

/// The service's answer, as it comes; `held` is what was read of it.
fn passed_on(held: Vec<Bytes>, resp: reqwest::Response) -> Response {
    let status = StatusCode::from_u16(resp.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
    let h = answer_headers(&resp);
    let held = futures_util::stream::iter(held.into_iter().map(Ok));
    let all = futures_util::StreamExt::chain(held, resp.bytes_stream());
    (status, h, Body::from_stream(all)).into_response()
}

/// A model with fixed answers, in the OpenAI chat shape. It writes one file,
/// asks a question when the task says "ask me", and then ends. It makes the
/// whole loop work with no model account. For tries of the web client: when
/// the task says "markdown", the answer shows the Markdown that models write;
/// when it says "keep the changes" or "ship it", the model calls the tool
/// for the end of the message; when it says "fail me", the first two calls
/// with that task fail (the run fails after its one retry), and a Retry then
/// works.
fn echo(body: &[u8]) -> Response {
    let req: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
    if let Some(e) = echo_failure(&req) {
        return (
            StatusCode::BAD_REQUEST,
            axum::Json(json!({"error": {"message": e, "type": "invalid_request_error"}})),
        )
            .into_response();
    }
    let msgs = req["messages"].as_array().cloned().unwrap_or_default();
    let last = msgs.last().cloned().unwrap_or(Value::Null);
    let task = msgs
        .iter()
        .rev()
        .find(|m| m["role"] == "user")
        .map(|m| text_of(&m["content"]))
        .unwrap_or_default();
    let tool_results: Vec<&Value> = msgs.iter().filter(|m| m["role"] == "tool").collect();
    let asked = msgs.iter().any(|m| {
        m["tool_calls"]
            .as_array()
            .is_some_and(|c| c.iter().any(|t| t["function"]["name"] == "ask_person"))
    });
    // A task that only asks: no file changes.
    let nothing = task.to_lowercase().contains("change nothing");
    let wrote = msgs.iter().any(|m| {
        m["tool_calls"]
            .as_array()
            .is_some_and(|c| c.iter().any(|t| t["function"]["name"] == "write"))
    });
    let recalled = msgs.iter().any(|m| {
        m["tool_calls"].as_array().is_some_and(|c| {
            c.iter().any(|t| {
                t["function"]["name"] == "recall_search"
                    || t["function"]["name"] == "ether_recall_search"
            })
        })
    });
    let read = msgs.iter().any(|m| {
        m["tool_calls"].as_array().is_some_and(|c| {
            c.iter().any(|t| {
                t["function"]["name"] == "recall_read_thread"
                    || t["function"]["name"] == "ether_thread_read"
            })
        })
    });
    let stream = req["stream"].as_bool().unwrap_or(false);
    let recall_words = recall_words(&task);
    let read_words = read_words(&task);

    let first_line = task.lines().next().unwrap_or("the task").trim().to_string();
    // `use tool <name> <JSON>`: calls that one tool, then says its answer.
    let used = use_tool(&task);
    // `then tool <name> <JSON>` on lines of their own: one call after the
    // other, then the answers of all.
    let next = next_tool(&msgs);
    let (tools, text): (Vec<(&str, Value)>, String) = if let Some(next) = &next {
        match next {
            Ok((name, args)) => (vec![(name.as_str(), args.clone())], String::new()),
            Err(said) => (Vec::new(), said.clone()),
        }
    } else if let Some((name, args)) = &used {
        match called_now(&msgs, name) {
            false => (vec![(name.as_str(), args.clone())], String::new()),
            true => (
                Vec::new(),
                format!("The tool said:\n\n{}", text_of(&last["content"])),
            ),
        }
    } else if let Some((space, thread)) = &read_words
        && !read
    {
        (
            vec![(
                offered(&req, "ether_thread_read", "recall_read_thread"),
                json!({"space": space, "thread": thread}),
            )],
            String::new(),
        )
    } else if read_words.is_some() && last["role"] == "tool" {
        let found = tool_results
            .last()
            .map(|m| text_of(&m["content"]))
            .unwrap_or_default();
        (Vec::new(), format!("From the thread:\n\n{found}"))
    } else if let Some(q) = &recall_words
        && !recalled
    {
        (
            vec![(
                offered(&req, "ether_recall_search", "recall_search"),
                json!({"q": q}),
            )],
            String::new(),
        )
    } else if recall_words.is_some() && last["role"] == "tool" {
        let found = tool_results
            .last()
            .map(|m| text_of(&m["content"]))
            .unwrap_or_default();
        (Vec::new(), format!("From your history:\n\n{found}"))
    } else if task.to_lowercase().contains("ask me") && !asked {
        (
            vec![(
                "ask_person",
                json!({"question": "Keep the old route as a redirect?", "options": ["Keep as redirect", "Remove it"]}),
            )],
            String::new(),
        )
    } else if !nothing && (!wrote || last["role"] == "user") {
        let answer = tool_results
            .iter()
            .rev()
            .map(|m| text_of(&m["content"]))
            .next()
            .unwrap_or_default();
        let rounds = msgs.iter().filter(|m| m["role"] == "user").count();
        let mut content = format!("# Notes from Ether\n\nTask: {first_line}\n\nRound {rounds}.\n");
        if asked {
            content.push_str(&format!("\nAnswer from the person: {answer}\n"));
        }
        (
            echo_folders(&msgs, &task)
                .iter()
                .map(|dir| {
                    let path = format!("{dir}ether-notes.md");
                    ("write", json!({"path": path, "content": content}))
                })
                .collect(),
            String::new(),
        )
    } else if let Some(t) = end_tool(&task)
        && (nothing || last["tool_call_id"].as_str().is_some())
        && !called_now(&msgs, t)
    {
        let args = match t {
            "keep_changes" => json!({"reason": "You asked for no push"}),
            _ => json!({}),
        };
        (vec![(t, args)], String::new())
    } else if task.to_lowercase().contains("markdown") {
        (Vec::new(), echo_markdown(&first_line))
    } else {
        (
            Vec::new(),
            format!("I wrote `ether-notes.md` for: {first_line}"),
        )
    };

    let id = format!("echo-{}", ether_data::util::random_hex(4));
    let usage = json!({"prompt_tokens": 120, "completion_tokens": 30, "total_tokens": 150});
    let calls: Vec<Value> = tools
        .iter()
        .enumerate()
        .map(|(i, (name, args))| {
            json!({"index": i, "id": format!("call_{id}_{i}"), "type": "function",
                "function": {"name": name, "arguments": args.to_string()}})
        })
        .collect();
    let (delta, finish) = match calls.is_empty() {
        false => (
            json!({"role": "assistant", "tool_calls": calls}),
            "tool_calls",
        ),
        true => (json!({"role": "assistant", "content": text}), "stop"),
    };
    if !stream {
        let mut message = delta.clone();
        if let Some(calls) = message["tool_calls"].as_array_mut() {
            for c in calls {
                c.as_object_mut().map(|o| o.remove("index"));
            }
        }
        let v = json!({"id": id, "object": "chat.completion", "model": "echo",
            "choices": [{"index": 0, "message": message, "finish_reason": finish}], "usage": usage});
        return (StatusCode::OK, axum::Json(v)).into_response();
    }
    let chunk = |delta: Value, finish: Option<&str>, usage: Option<Value>| {
        let mut c = json!({"id": id, "object": "chat.completion.chunk", "model": "echo",
            "choices": [{"index": 0, "delta": delta, "finish_reason": finish}]});
        if let Some(u) = usage {
            c["usage"] = u;
        }
        format!("data: {c}\n\n")
    };
    let mut sse = chunk(delta, None, None);
    sse.push_str(&chunk(json!({}), Some(finish), Some(usage)));
    sse.push_str("data: [DONE]\n\n");
    (StatusCode::OK, [("content-type", "text/event-stream")], sse).into_response()
}

/// The tool call that a task of the Echo model asks for, on a line of its
/// own: `use tool ether_work_list {"project": "Billing"}`.
fn use_tool(task: &str) -> Option<(String, Value)> {
    let line = task
        .lines()
        .find_map(|l| l.trim().strip_prefix("use tool "))?;
    let (name, args) = line.split_once(' ').unwrap_or((line, "{}"));
    Some((name.to_string(), serde_json::from_str(args).ok()?))
}

/// The next tool call of a task of the Echo model that has lines with
/// `then tool <name> <JSON>`, or after the last one what the tools said. In
/// the JSON, `$1` is the ID of the first helper that the task started, and
/// so on.
fn next_tool(msgs: &[Value]) -> Option<Result<(String, Value), String>> {
    const THEN: &str = "then tool ";
    let has = |m: &Value| {
        let text = text_of(&m["content"]);
        text.lines().any(|l| l.trim_start().starts_with(THEN))
    };
    let at = msgs.iter().rposition(|m| m["role"] == "user" && has(m))?;
    let task = text_of(&msgs[at]["content"]);
    let lines: Vec<&str> = task
        .lines()
        .filter_map(|l| l.trim_start().strip_prefix(THEN))
        .collect();
    let said: Vec<String> = msgs[at..]
        .iter()
        .filter(|m| m["role"] == "tool")
        .map(|m| text_of(&m["content"]))
        .collect();
    let Some(line) = lines.get(said.len()) else {
        return Some(Err(format!("The tools said:\n\n{}", said.join("\n\n"))));
    };
    let (name, args) = line.split_once(' ').unwrap_or((line, "{}"));
    let mut args = args.to_string();
    let ids = said
        .iter()
        .filter_map(|s| s.split_once("Its ID is ")?.1.split_once(". "));
    for (i, (id, _)) in ids.enumerate() {
        args = args.replace(&format!("${}", i + 1), id);
    }
    Some(Ok((name.into(), serde_json::from_str(&args).ok()?)))
}

/// The tool that a task of the Echo model asks for at its end.
fn end_tool(task: &str) -> Option<&'static str> {
    let t = task.to_lowercase();
    match () {
        () if t.contains("keep the changes") => Some("keep_changes"),
        () if t.contains("ship it") => Some("open_pr"),
        () => None,
    }
}

/// `new` if the request offers a tool with that name, else `old` (the stdio
/// path has the older names).
fn offered<'a>(req: &Value, new: &'a str, old: &'a str) -> &'a str {
    let has = req["tools"]
        .as_array()
        .is_some_and(|t| t.iter().any(|t| t["function"]["name"] == new));
    if has { new } else { old }
}

/// Whether the model called `tool` since the person's last message.
fn called_now(msgs: &[Value], tool: &str) -> bool {
    msgs.iter()
        .rev()
        .take_while(|m| m["role"] != "user")
        .filter_map(|m| m["tool_calls"].as_array())
        .flatten()
        .any(|c| c["function"]["name"] == tool)
}

/// The Assistant's recall tools of the stdio path (`sandbox/recall.ts`), and
/// of a runner that started before the tool registry: a search of the
/// person's history, and the text of one thread. They answer only for the
/// person of the run, and only for what that person can read now.
async fn ether_tool(app: &Core, route: &Route, op: &str, body: &[u8]) -> Response {
    let Some(person) = &route.recall else {
        return (
            StatusCode::FORBIDDEN,
            "recall is only for the Assistant, in the person's own space",
        )
            .into_response();
    };
    let person = match app
        .spaces
        .get::<ether_data::types::Person>(ether_data::model::DEPLOYMENT, person)
        .await
    {
        Ok(Some(p)) => p,
        Ok(None) => return (StatusCode::FORBIDDEN, "the person is gone").into_response(),
        Err(e) => return (StatusCode::SERVICE_UNAVAILABLE, e.to_string()).into_response(),
    };
    let args: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
    let text = |k: &str| {
        args[k]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from)
    };
    let out = match op {
        "recall" => {
            let filter = (|| -> Result<ether_recall::Filter, String> {
                Ok(ether_recall::Filter {
                    q: text("q").unwrap_or_default(),
                    from: text("from")
                        .map(|v| ether_recall::parse_time(&v, false))
                        .transpose()?,
                    to: text("to")
                        .map(|v| ether_recall::parse_time(&v, true))
                        .transpose()?,
                    // The tool's parameter is `project` on the runner path
                    // (the stdio path's recall.ts sends it as `space`).
                    space: text("space").or_else(|| text("project")),
                    kinds: ether_recall::parse_kinds(&text("kind").unwrap_or_default())?,
                    limit: args["limit"].as_u64().map(|n| n as usize),
                })
            })();
            match filter {
                Ok(f) => ether_recall::search(app, &person, &f)
                    .await
                    .map(|r| ether_recall::as_text(&r))
                    .map_err(|e| e.to_string()),
                Err(e) => Err(e),
            }
        }
        "thread" => {
            ether_recall::read_thread(
                app,
                &person,
                &text("space").unwrap_or_default(),
                &text("thread").unwrap_or_default(),
            )
            .await
        }
        _ => return (StatusCode::NOT_FOUND, "no such tool").into_response(),
    };
    match out {
        Ok(t) => (StatusCode::OK, t).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, e).into_response(),
    }
}

/// The tasks that said "fail me", with the calls that failed for each.
static ECHO_FAILS: LazyLock<Mutex<HashMap<String, u32>>> = LazyLock::new(Default::default);

/// The error of an Echo call that must fail: the first two calls whose task
/// says "fail me".
fn echo_failure(req: &Value) -> Option<String> {
    let task = req["messages"]
        .as_array()?
        .iter()
        .find(|m| m["role"] == "user")
        .map(|m| text_of(&m["content"]))?;
    if !task.to_lowercase().contains("fail me") {
        return None;
    }
    let mut fails = ECHO_FAILS.lock().expect("lock");
    let n = fails.entry(task).or_default();
    if *n >= 2 {
        return None;
    }
    *n += 1;
    Some("The try-out model failed on purpose: the task says \"fail me\".".into())
}

/// Where Echo writes: the folder of each repository that the instructions
/// list (see `repos_text` of the runner), or the work folder if there is
/// none. A task that says "only in <folder>" gets that folder alone.
fn echo_folders(msgs: &[Value], task: &str) -> Vec<String> {
    let system = msgs
        .iter()
        .filter(|m| matches!(m["role"].as_str(), Some("system" | "developer")))
        .map(|m| text_of(&m["content"]))
        .collect::<Vec<_>>()
        .join("\n");
    let all: Vec<&str> = system
        .lines()
        .filter_map(|l| l.strip_prefix("- /work/")?.split_once(": "))
        .map(|(folder, _)| folder)
        .collect();
    let only = task
        .split_once("only in ")
        .and_then(|(_, t)| t.split_whitespace().next());
    match all.as_slice() {
        [] => vec![String::new()],
        l => l
            .iter()
            .filter(|f| only.is_none_or(|o| !l.contains(&o) || o == **f))
            .map(|f| format!("{f}/"))
            .collect(),
    }
}

/// The answer to a task that says "markdown": the parts that models write.
fn echo_markdown(first_line: &str) -> String {
    format!(
        "## Plan for: {first_line}\n\n\
         Steps, with **bold**, *italic* and `code`:\n\n\
         - [x] Read the payouts worker\n\
         - [x] Add a retry queue with back-off\n\
         - [ ] Update the tests\n\
         - [ ] Open a PR\n\n\
         1. First\n\
         2. Second\n   - a nested point\n\n\
         ```ts\nexport const retries = 3;\nexport function backoff(n: number) {{\n  return 2 ** n * 1000;\n}}\n```\n\n\
         | File | Change |\n| :--- | ---: |\n| `src/worker.ts` | +12 |\n| `src/queue.ts` | +40 |\n\n\
         > Note: the old route stays as a redirect.\n\n\
         See https://example.com/docs for more."
    )
}

/// The words after "recall" in a task (for Echo): "recall roof cost" calls
/// the recall_search tool with "roof cost".
fn recall_words(task: &str) -> Option<String> {
    let at = task.to_ascii_lowercase().find("recall ")?;
    let words = task[at + "recall ".len()..].lines().next()?.trim();
    (!words.is_empty()).then(|| words.to_string())
}

/// The space and thread after "read thread" in a task (for Echo): "read
/// thread sp-1 th-2" calls the recall_read_thread tool for that thread.
fn read_words(task: &str) -> Option<(String, String)> {
    let at = task.to_ascii_lowercase().find("read thread ")?;
    let mut words = task[at + "read thread ".len()..]
        .lines()
        .next()?
        .split_whitespace();
    Some((words.next()?.to_string(), words.next()?.to_string()))
}

fn text_of(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Array(a) => a
            .iter()
            .filter_map(|p| p["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(task: &str) -> Value {
        json!({"messages": [{"role": "user", "content": task}]})
    }

    #[test]
    fn echo_writes_in_each_repository() {
        let msgs = [json!({"role": "system", "content":
            "Folders:\n- /work/app: team/app on GitHub\n- /work/site: team/site on GitHub\n"})];
        assert_eq!(echo_folders(&msgs, "Write"), ["app/", "site/"]);
        assert_eq!(echo_folders(&msgs, "Write only in site now"), ["site/"]);
        assert_eq!(echo_folders(&[], "Write"), [""]);
    }

    /// The status of a refusal, or 200.
    fn status<T>(r: Result<T, Response>) -> u16 {
        r.map_or_else(|r| r.status().as_u16(), |_| 200)
    }

    #[test]
    fn a_token_works_only_for_its_caller() {
        let route = || Route {
            kind: BackendKind::Echo,
            upstream: String::new(),
            secret: None,
            provider: None,
            backend: "be".into(),
            person: None,
            azure: None,
            recall: None,
        };
        let (free, bound, ended) = ("tok-caller-free", "tok-caller-bound", "tok-caller-ended");
        for t in [free, bound, ended] {
            open(t, route());
            assert!(open_git(t, GitRoute::public_read("h/o/r", "u"), 0));
        }
        bind_conn(bound, 7);
        close(ended);
        let callers = [
            Caller::Http,
            Caller::Conn(7),
            Caller::Conn(8),
            Caller::Egress,
        ];
        let model = |t: &str| callers.map(|c| status(admit(t, c)));
        let git = |t: &str| callers.map(|c| status(git_states(t, c)));
        assert_eq!(model(free), [200, 403, 403, 403]);
        assert_eq!(git(free), [200, 403, 403, 200]);
        assert_eq!(model(bound), [403, 200, 403, 403]);
        assert_eq!(git(bound), [403, 200, 403, 200]);
        for gone in [ended, "tok-caller-unknown"] {
            assert_eq!(model(gone), [401; 4]);
            assert_eq!(git(gone), [404; 4]);
        }
        close(free);
        close(bound);
    }

    #[test]
    fn each_backend_kind_may_call_only_its_model_endpoints() {
        use BackendKind::*;
        fn ok<'a>(
            k: BackendKind,
            p: Option<&str>,
            path: &'a str,
            q: Option<&str>,
        ) -> Result<Target<'a>, String> {
            check_path(k, p, path, q)
        }
        assert_eq!(
            ok(Anthropic, None, "v1/messages", Some("beta=true")),
            Ok(Target::Model("v1/messages"))
        );
        assert_eq!(
            ok(Anthropic, None, "v1/messages", None),
            Ok(Target::Model("v1/messages"))
        );
        for k in [Openai, OpenaiCompatible, Echo] {
            assert_eq!(
                ok(k, None, "chat/completions", None),
                Ok(Target::Model("chat/completions"))
            );
            assert!(ok(k, None, "v1/messages", None).is_err());
            assert!(ok(k, None, "responses", None).is_err());
        }
        for p in ["chat/completions", "responses", "v1/messages"] {
            assert_eq!(ok(GithubCopilot, None, p, None), Ok(Target::Model(p)));
        }
        assert!(ok(PiLogin, Some("anthropic"), "v1/messages", None).is_ok());
        assert!(ok(PiLogin, Some("anthropic"), "chat/completions", None).is_err());
        assert!(ok(PiLogin, Some("github-copilot"), "chat/completions", None).is_ok());
        assert!(ok(PiLogin, Some("github-copilot"), "v1/messages", None).is_err());

        // The provider's other endpoints: files, batches, fine-tunes, keys.
        for (k, p) in [
            (Openai, "files"),
            (Openai, "batches"),
            (Openai, "fine_tuning/jobs"),
            (Openai, "uploads"),
            (Openai, "models"),
            (Anthropic, "v1/messages/batches"),
            (Anthropic, "v1/messages/count_tokens"),
            (Anthropic, "v1/files"),
            (GithubCopilot, "models"),
            (Anthropic, "V1/messages"),
        ] {
            let e = ok(k, None, p, None).expect_err(p);
            assert!(e.contains("does not forward"), "{p}: {e}");
        }
        // Azure: only the Responses API.
        assert_eq!(
            ok(AzureOpenai, None, "responses", None),
            Ok(Target::Model("responses"))
        );
        for path in ["chat/completions", "responses/x", "openai/v1/responses"] {
            assert!(ok(AzureOpenai, None, path, None).is_err(), "{path}");
        }
        assert!(ok(AzureOpenai, None, "responses", Some("api-version=x")).is_err());
        // The Ether tools keep their own handling.
        assert_eq!(
            ok(Anthropic, None, "ether/recall", None),
            Ok(Target::Tool("recall"))
        );
        assert!(ok(Anthropic, None, "ether/recall", Some("x=1")).is_err());
    }

    #[test]
    fn encoded_dot_and_empty_paths_are_refused() {
        use BackendKind::*;
        for p in [
            "v1/../v1/messages",
            "v1/./messages",
            "../files",
            "v1//messages",
            "/v1/messages",
            "chat/completions/",
            "chat%2fcompletions",
            "chat%2Fcompletions",
            "%2e%2e/files",
            "v1/%6dessages",
            "chat\\completions",
            "ether/../files",
            "ether/%2e%2e/files",
            "",
        ] {
            for k in [Anthropic, Openai, GithubCopilot] {
                assert!(check_path(k, None, p, None).is_err(), "{p}");
            }
        }
        // A query that would change the endpoint.
        for q in ["beta=false", "api-version=1", "beta=true&x=1", "path=files"] {
            assert!(
                check_path(Anthropic, None, "v1/messages", Some(q)).is_err(),
                "{q}"
            );
        }
        assert!(check_path(Openai, None, "chat/completions", Some("beta=true")).is_err());
        assert!(check_path(Openai, None, "chat/completions", Some("")).is_ok());
    }

    #[test]
    fn a_wrong_caller_and_a_run_over_its_calls_are_refused_and_not_counted() {
        let token = "unit-admit-token";
        insert(
            token,
            Route {
                kind: BackendKind::Echo,
                upstream: String::new(),
                secret: None,
                provider: None,
                backend: "be".into(),
                person: None,
                azure: None,
                recall: None,
            },
            GatewayLimits {
                max_wait_secs: 0,
                max_calls: 2,
                max_request_bytes: 10,
            },
            0,
            None,
        );
        assert_eq!(admit(token, Caller::Http).ok().unwrap().seq, 1);
        // A runner connection may not use a token that is not bound to it.
        let r = admit(token, Caller::Conn(7)).err().unwrap();
        assert_eq!(r.status(), StatusCode::FORBIDDEN);
        assert_eq!(admit(token, Caller::Http).ok().unwrap().seq, 2);
        let r = admit(token, Caller::Http).err().unwrap();
        assert_eq!(r.status(), StatusCode::TOO_MANY_REQUESTS);
        close(token);
        let r = admit(token, Caller::Http).err().unwrap();
        assert_eq!(r.status(), StatusCode::UNAUTHORIZED);
    }

    #[test]
    fn a_token_bound_to_a_runner_connection_works_only_over_it() {
        let token = "unit-conn-token";
        insert(
            token,
            Route {
                kind: BackendKind::Echo,
                upstream: String::new(),
                secret: None,
                provider: None,
                backend: "be".into(),
                person: None,
                azure: None,
                recall: None,
            },
            GatewayLimits::default(),
            0,
            None,
        );
        bind_conn(token, 11);
        for c in [Caller::Http, Caller::Conn(12)] {
            let r = admit(token, c).err().unwrap();
            assert_eq!(r.status(), StatusCode::FORBIDDEN, "{c:?}");
        }
        assert_eq!(admit(token, Caller::Conn(11)).ok().unwrap().seq, 1);
        close(token);
    }

    #[test]
    fn a_token_bound_to_a_runner_connection_takes_no_plain_git_call() {
        let token = "unit-conn-git-token";
        insert(
            token,
            Route {
                kind: BackendKind::Echo,
                upstream: String::new(),
                secret: None,
                provider: None,
                backend: "be".into(),
                person: None,
                azure: None,
                recall: None,
            },
            GatewayLimits::default(),
            0,
            None,
        );
        let route = GitRoute {
            epoch: 1,
            name: "h/o/r".into(),
            upstream: "http://127.0.0.1:9/r.git".into(),
            public: None,
            branch: "b".into(),
            read_only: false,
            cred: crate::git_route::GitCred::Header(String::new()),
            guard: None,
            protected: vec![],
            limits: Default::default(),
            mirror: None,
        };
        assert!(open_git(token, route, 0));
        assert!(git_states(token, Caller::Http).is_ok());
        let r = git_states(token, Caller::Conn(11)).err().unwrap();
        assert_eq!(r.status(), StatusCode::FORBIDDEN);
        bind_conn(token, 11);
        let r = git_states(token, Caller::Http).err().unwrap();
        assert_eq!(r.status(), StatusCode::FORBIDDEN);
        assert!(git_states(token, Caller::Conn(11)).is_ok());
        let r = git_states(token, Caller::Conn(12)).err().unwrap();
        assert_eq!(r.status(), StatusCode::FORBIDDEN);
        close(token);
    }

    #[tokio::test]
    async fn a_port_in_use_is_a_clear_error() {
        let taken = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = taken.local_addr().unwrap().to_string();
        let e = bind(std::slice::from_ref(&addr))
            .await
            .expect_err("the port is taken")
            .to_string();
        assert!(e.contains("the port is in use"), "{e}");
        assert!(e.contains("gateway_http"), "{e}");
        assert!(e.contains(&addr), "{e}");
    }

    #[tokio::test]
    async fn the_addresses_share_the_port_of_the_first() {
        let ls = bind(&["127.0.0.1:0".into()]).await.unwrap();
        assert_eq!(ls.len(), 1);
        let port = ls[0].local_addr().unwrap().port();
        assert_ne!(port, 0);
        drop(ls);

        let e = bind(&["127.0.0.1:0".into(), "127.0.0.1:1".into()])
            .await
            .expect_err("two ports")
            .to_string();
        assert!(e.contains("one port"), "{e}");
    }

    #[test]
    fn echo_fails_the_first_two_calls_of_a_fail_me_task_then_works() {
        let req = call("Please fail me, test 1");
        assert!(echo_failure(&req).is_some());
        assert!(echo_failure(&req).is_some());
        assert!(echo_failure(&req).is_none());
        assert!(echo_failure(&call("A normal task")).is_none());
    }

    #[test]
    fn echo_answers_markdown_with_a_task_list_code_and_a_table() {
        let md = echo_markdown("Show markdown");
        assert!(md.contains("- [x] Read the payouts worker"));
        assert!(md.contains("```ts\nexport const retries = 3;"));
        assert!(md.contains("| File | Change |\n| :--- | ---: |"));
    }

    async fn echo_json(req: Value) -> Value {
        let r = echo(req.to_string().as_bytes());
        let b = axum::body::to_bytes(r.into_body(), 1 << 20).await.unwrap();
        serde_json::from_slice(&b).unwrap()
    }

    #[tokio::test]
    async fn echo_recalls_then_answers_with_what_it_found() {
        assert_eq!(
            recall_words("Recall roof cost\nmore").as_deref(),
            Some("roof cost")
        );
        assert_eq!(recall_words("Tidy the README"), None);
        let first = echo_json(call("recall roof cost")).await;
        let tc = &first["choices"][0]["message"]["tool_calls"][0]["function"];
        assert_eq!(tc["name"], "recall_search");
        assert_eq!(tc["arguments"], json!({"q": "roof cost"}).to_string());
        let second = echo_json(json!({"messages": [
            {"role": "user", "content": "recall roof cost"},
            {"role": "assistant", "tool_calls": [{"id": "c1", "type": "function",
                "function": {"name": "recall_search", "arguments": "{}"}}]},
            {"role": "tool", "tool_call_id": "c1", "content": "1. [message] 2026-01-02 roof 12400"},
        ]}))
        .await;
        let text = second["choices"][0]["message"]["content"].as_str().unwrap();
        assert!(text.starts_with("From your history:"), "{text}");
        assert!(text.contains("roof 12400"), "{text}");
    }

    #[tokio::test]
    async fn echo_reads_a_thread_then_answers_with_it() {
        assert_eq!(
            read_words("Please read thread sp-1 th-2 now"),
            Some(("sp-1".into(), "th-2".into()))
        );
        assert_eq!(read_words("read thread sp-1"), None);
        let first = echo_json(call("read thread sp-1 th-2")).await;
        let tc = &first["choices"][0]["message"]["tool_calls"][0]["function"];
        assert_eq!(tc["name"], "recall_read_thread");
        assert_eq!(
            tc["arguments"],
            json!({"space": "sp-1", "thread": "th-2"}).to_string()
        );
        let second = echo_json(json!({"messages": [
            {"role": "user", "content": "read thread sp-1 th-2"},
            {"role": "assistant", "tool_calls": [{"id": "c1", "type": "function",
                "function": {"name": "recall_read_thread", "arguments": "{}"}}]},
            {"role": "tool", "tool_call_id": "c1", "content": "no such thread"},
        ]}))
        .await;
        let text = second["choices"][0]["message"]["content"].as_str().unwrap();
        assert_eq!(text, "From the thread:\n\nno such thread");
    }
}
