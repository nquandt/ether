//! The run tokens: what each token of a run on this node may do, in one table.
//!
//! The model gateway (`ether-model-gateway`), the Git route
//! (`ether_egress::GitGateway`) and the egress gateway (`ether_egress`) ask
//! here who calls, and get the route, the limits and the audit of that run
//! alone. A token opens with [`open_run`] and ends with [`finish`]; it is only
//! in the memory of the node that works on the run.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;

use ether_core::facts::Core;
use ether_data::model::{self, Cmd};
use ether_data::parts::{GatewayLimits, GitLimits};
use ether_data::types::{AzureMode, BackendKind, EgressCall, GatewayCall, GitCall, GitHost};

/// What one run token may call.
#[derive(Clone)]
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

/// Without the credential. The fields by name: a new one must be thought of
/// here.
impl std::fmt::Debug for Route {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Route {
            kind,
            upstream,
            secret,
            provider,
            backend,
            person,
            azure,
            recall,
        } = self;
        f.debug_struct("Route")
            .field("kind", kind)
            .field("upstream", upstream)
            .field("secret", &secret.as_ref().map(|_| format_args!("…")))
            .field("provider", provider)
            .field("backend", backend)
            .field("person", person)
            .field("azure", azure)
            .field("recall", recall)
            .finish()
    }
}

/// An audit record of a run token's call.
pub enum Record {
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
    /// come through the egress layer (`ether_egress`).
    egress: Option<(String, String)>,
    /// The egress key and the name of the sandbox's services VM.
    services: Option<(String, String)>,
    /// The egress connections of the run so far.
    egress_seq: u64,
    /// Distinct public-host refusals retained for this run.
    refused_public_hosts: HashSet<String>,
    /// The thinking blocks that the model's service refused (`old_thinking` of `ether-model-gateway`).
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
pub struct Wait {
    now: Mutex<Option<Why>>,
    /// The last call waited as long as it may, and failed.
    pub gave_up: AtomicBool,
}

/// While it lives, the run waits.
pub struct Waiting<'a>(&'a Wait);

impl<'a> Waiting<'a> {
    pub fn new(w: &'a Wait, why: Why) -> Self {
        *w.now.lock().expect("lock") = Some(why);
        Waiting(w)
    }
}

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        *self.0.now.lock().expect("lock") = None;
    }
}

/// Why the service takes no call now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Why {
    /// Over the rate limit of the model.
    Rate,
    /// The service has no capacity.
    Busy,
}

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
pub type Refused = Arc<Mutex<HashSet<u64>>>;

static ROUTES: LazyLock<Mutex<HashMap<String, Entry>>> = LazyLock::new(Default::default);
/// The audit writer of each run token, for [`finish`].
static WRITERS: LazyLock<Mutex<HashMap<String, JoinHandle<()>>>> = LazyLock::new(Default::default);

/// Opens a run token with the default limits and no audit (tests, tools).
pub fn open(token: &str, route: Route) {
    insert(
        token,
        route,
        GatewayLimits::default(),
        0,
        HashSet::new(),
        None,
    );
}

/// The run of a token, for its audit records.
pub struct RunAudit {
    pub core: Arc<Core>,
    pub space: String,
    pub run: String,
    /// The calls that the run made before (an earlier token of the run).
    pub calls: u64,
}

/// Opens the run token of a run: its limits, and an audit record of each
/// call, written in the run's space (kind `gwcall`, parent the run).
pub fn open_run(token: &str, route: Route, limits: GatewayLimits, audit: RunAudit) {
    open_run_with_refused_public_hosts(token, route, limits, audit, Vec::new());
}

/// Opens a token while carrying the refused-host cap across earlier tokens
/// of the same run.
pub fn open_run_with_refused_public_hosts(
    token: &str,
    route: Route,
    limits: GatewayLimits,
    audit: RunAudit,
    refused_public_hosts: Vec<String>,
) {
    let (tx, mut rx) = mpsc::unbounded_channel::<Record>();
    let RunAudit {
        core,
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
            if let Err(e) = core
                .spaces
                .write(&space, Cmd::Batch { cmds, effects })
                .await
            {
                eprintln!("gateway: {n} audit records of {run_of_writer} were not saved: {e}");
            }
        }
    });
    WRITERS.lock().expect("lock").insert(token.into(), writer);
    let mut retained = HashSet::new();
    for host in refused_public_hosts {
        let _ = refused_public_host(&host, &mut retained);
    }
    insert(token, route, limits, calls, retained, Some((tx, run)));
    if let Some(e) = ROUTES.lock().expect("lock").get_mut(token) {
        e.space = Some(run_space);
    }
}

fn insert(
    token: &str,
    route: Route,
    limits: GatewayLimits,
    calls: u64,
    refused_public_hosts: HashSet<String>,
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
            refused_public_hosts,
            refused: Default::default(),
            wait: Default::default(),
            meter: Default::default(),
            live: watch::Sender::new(()),
        },
    );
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
#[derive(Clone, PartialEq, Eq)]
pub struct EgressCaller {
    /// The run token.
    pub token: String,
    /// The run's sandbox, whose identity a private feed is read with.
    pub sandbox: String,
    /// The services VM, if the call is its own: only package hosts.
    pub services: Option<String>,
}

/// Without the run token.
impl std::fmt::Debug for EgressCaller {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let EgressCaller {
            token: _,
            sandbox,
            services,
        } = self;
        f.debug_struct("EgressCaller")
            .field("token", &format_args!("…"))
            .field("sandbox", sandbox)
            .field("services", services)
            .finish()
    }
}

/// The run token of a sandbox's egress key (compared in constant time).
pub fn token_of_egress(key: &str) -> Option<EgressCaller> {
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
pub fn run_of(token: &str) -> Option<(String, String)> {
    let routes = ROUTES.lock().expect("lock");
    let e = routes.get(token)?;
    Some((e.space.clone()?, e.run.clone()?))
}

fn refused_public_host(host: &str, hosts: &mut HashSet<String>) -> Option<String> {
    let host = idna::domain_to_ascii(host.trim_end_matches('.')).ok()?;
    if host.is_empty() || host.len() > 253 {
        return None;
    }
    let host = host.to_ascii_lowercase();
    if !hosts.contains(&host) && hosts.len() >= 20 {
        return None;
    }
    hosts.insert(host.clone());
    Some(host)
}

fn refusal_uses_ruled_port(mode: &str, port: u16) -> bool {
    // Plain HTTP is handed to the gateway only when this host is ruled on 443.
    matches!((mode, port), ("ruled", 443) | ("http", 80))
}

/// Writes the audit record of one egress connection of `sandbox`, in the
/// run that its live run token belongs to. False if no live token has it.
pub fn audit_egress(sandbox: &str, rec: ether_sandbox::sandbox::egress::EgressRecord) -> bool {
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
    let mut rec = rec;
    if rec.result == "refused: public host" {
        if !refusal_uses_ruled_port(rec.mode, rec.port) {
            rec.result = "refused: not allowed".into();
        } else if let Some(host) = refused_public_host(&rec.host, &mut e.refused_public_hosts) {
            rec.host = host;
        } else {
            // Keep every node audit record. Invalid names and names beyond the
            // thread's distinct-host bound are not actionable in the UI.
            rec.result = "refused: not allowed".into();
        }
    }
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
pub fn public_git(token: &str, name: &str, upstream: &str) -> Option<Arc<GitState>> {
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
pub fn git_states(token: &str, caller: Caller) -> Result<Vec<Arc<GitState>>, Response> {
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
/// `ether-runner-link`): from now on the gateway takes it only from the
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

/// One admitted call: what the handler needs from the token's entry.
pub struct Admitted {
    pub route: Route,
    pub limits: GatewayLimits,
    pub seq: u64,
    pub audit: Option<(mpsc::UnboundedSender<Record>, String)>,
    /// The run's space and ID.
    pub run: Option<(String, String)>,
    pub refused: Refused,
    pub wait: Arc<Wait>,
    pub meter: Arc<ether_usage::Meter>,
    pub live: watch::Receiver<()>,
}

/// Looks up a token for `caller` and counts the call. A wrong
/// caller or a run over its calls is not counted (and leaves no record).
pub fn admit(token: &str, caller: Caller) -> Result<Admitted, Response> {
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

// ---- The Git routes of a token ----

/// What one run token may reach on the Git route.
#[derive(Clone, Debug)]
pub struct GitRoute {
    /// The lease epoch of the run, for the audit.
    pub epoch: u64,
    /// The repository as the sandbox names it: `<host>/<owner>/<repo>`
    /// (`<host>/<project>/<repo>` on Azure DevOps), with no `.git`.
    pub name: String,
    /// The real remote, for example `https://github.com/acme/app.git`.
    pub upstream: String,
    /// The URL that the sandbox clones when its calls to the Git host go
    /// through the egress layer (`https://github.com/acme/app.git`,
    /// `https://dev.azure.com/acme/proj/_git/app`); the layer maps a call on
    /// it to this route. None: only the `/git/<run token>/` form.
    pub public: Option<String>,
    /// The run branch, the only branch that a push may update.
    pub branch: String,
    /// The run may push nothing: it helps another one (see
    /// `ether_helpers`).
    pub read_only: bool,
    pub cred: GitCred,
    /// The default and protected branches. None: asked of the host at the
    /// first push and kept for the run.
    pub guard: Option<Guard>,
    /// More branches that are never pushed (a project's policy).
    pub protected: Vec<String>,
    pub limits: GitLimits,
    /// The folder of the mirror cache, if it is on.
    pub mirror: Option<PathBuf>,
}

impl GitRoute {
    /// Reads of the public repository `name` at `upstream`: no credential,
    /// no branch to push.
    fn public_read(name: &str, upstream: &str) -> GitRoute {
        GitRoute {
            epoch: 0,
            name: name.into(),
            upstream: upstream.into(),
            public: None,
            branch: String::new(),
            read_only: true,
            cred: GitCred::Anonymous,
            guard: None,
            protected: Vec::new(),
            limits: GitLimits::default(),
            mirror: None,
        }
    }
}

/// Where the credential of a Git call comes from.
#[derive(Clone)]
pub enum GitCred {
    /// None: a public repository, as anyone reads it.
    Anonymous,
    /// A fixed `Authorization` header value (tests, tools).
    Header(String),
    /// The identity that the run's sandbox acts as, and its Git connection,
    /// looked up at each call (`ether_identity::sandbox::token_for_sandbox`), so a
    /// token is renewed (an Entra token five minutes before it expires), a
    /// removed connection ends the route, and any node of the deployment
    /// can serve the call.
    Conn {
        host: GitHost,
        sandbox: String,
        repo: String,
    },
}

impl std::fmt::Debug for GitCred {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            GitCred::Anonymous => f.write_str("Anonymous"),
            GitCred::Header(_) => f.write_str("Header(…)"),
            GitCred::Conn { host, repo, .. } => write!(f, "Conn({host:?}, {repo})"),
        }
    }
}

/// The branches that a run never pushes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Guard {
    pub default_branch: String,
    pub protected: Vec<String>,
}

/// The Git side of a live run token.
pub struct GitState {
    pub route: GitRoute,
    pub open: Arc<AtomicU32>,
    pub seq: Arc<AtomicU64>,
    pub guard: tokio::sync::OnceCell<Guard>,
    pub audit: Option<(mpsc::UnboundedSender<Record>, String)>,
}

impl GitState {
    /// The route.
    pub fn route(&self) -> &GitRoute {
        &self.route
    }

    /// The run of the route, if it has an audit.
    pub fn run(&self) -> Option<String> {
        self.audit.as_ref().map(|(_, r)| r.clone())
    }

    pub fn new(
        route: GitRoute,
        calls: u64,
        audit: Option<(mpsc::UnboundedSender<Record>, String)>,
    ) -> GitState {
        GitState {
            route,
            open: Arc::new(AtomicU32::new(0)),
            seq: Arc::new(AtomicU64::new(calls)),
            guard: tokio::sync::OnceCell::new(),
            audit,
        }
    }

    /// The same run's reads of a public repository: its limits and its
    /// counts, and nothing else of its route.
    fn public_read(&self, name: &str, upstream: &str) -> GitState {
        self.sibling(GitRoute {
            epoch: self.route.epoch,
            limits: self.route.limits,
            ..GitRoute::public_read(name, upstream)
        })
    }

    /// The route of another repository of the same run: the same counts and
    /// the same audit.
    fn sibling(&self, route: GitRoute) -> GitState {
        GitState {
            route,
            open: self.open.clone(),
            seq: self.seq.clone(),
            guard: tokio::sync::OnceCell::new(),
            audit: self.audit.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The status of a refusal, or 200.
    fn status<T>(r: Result<T, Response>) -> u16 {
        r.map_or_else(|r| r.status().as_u16(), |_| 200)
    }

    #[test]
    fn public_host_refusals_are_normalized_bounded_and_deduplicated() {
        let mut hosts = HashSet::new();
        assert_eq!(
            refused_public_host("BÜCHER.example.", &mut hosts).as_deref(),
            Some("xn--bcher-kva.example")
        );
        assert_eq!(
            refused_public_host("xn--bcher-kva.example", &mut hosts).as_deref(),
            Some("xn--bcher-kva.example")
        );
        for i in 0..19 {
            assert!(refused_public_host(&format!("h{i}.example.com"), &mut hosts).is_some());
        }
        assert_eq!(hosts.len(), 20);
        assert!(refused_public_host("another.example.com", &mut hosts).is_none());
        assert!(
            refused_public_host(
                &format!("{}.example.com", "a".repeat(250)),
                &mut HashSet::new()
            )
            .is_none()
        );
    }

    #[test]
    fn only_ruled_ports_can_become_public_host_refusals() {
        assert!(refusal_uses_ruled_port("ruled", 443));
        assert!(refusal_uses_ruled_port("http", 80));
        assert!(!refusal_uses_ruled_port("ruled", 22));
        assert!(!refusal_uses_ruled_port("pass", 443));
    }

    #[test]
    fn the_debug_text_has_no_secret() {
        let route = Route {
            kind: BackendKind::Openai,
            upstream: "https://models.example.com/v1".into(),
            secret: Some("key-debug-marker".into()),
            provider: Some("provider-1".into()),
            backend: "be-debug".into(),
            person: Some("pe-sam".into()),
            azure: Some((AzureMode::Foundry, vec!["m-1".into()])),
            recall: Some("pe-kim".into()),
        };
        let git = GitCred::Header("Bearer git-debug-marker".into());
        let caller = EgressCaller {
            token: "tok-debug-marker".into(),
            sandbox: "sb-debug".into(),
            services: Some("vm-debug".into()),
        };
        for text in [
            format!("{route:?} {caller:?} {git:?}"),
            format!("{route:#?} {caller:#?} {git:#?}"),
        ] {
            assert!(!text.contains("marker"), "{text}");
            for kept in [
                "models.example.com",
                "Some",
                "provider-1",
                "be-debug",
                "pe-sam",
                "m-1",
                "pe-kim",
                "sb-debug",
                "vm-debug",
            ] {
                assert!(text.contains(kept), "{kept} is not in {text}");
            }
        }
        let none = Route {
            secret: None,
            ..route
        };
        assert!(format!("{none:?}").contains("secret: None"));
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
            HashSet::new(),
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
            HashSet::new(),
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
            HashSet::new(),
            None,
        );
        let route = GitRoute {
            epoch: 1,
            name: "h/o/r".into(),
            upstream: "http://127.0.0.1:9/r.git".into(),
            public: None,
            branch: "b".into(),
            read_only: false,
            cred: GitCred::Header(String::new()),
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
}
