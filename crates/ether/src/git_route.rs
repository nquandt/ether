//! The Git route. A sandbox clones, fetches and pushes through the node at
//! `/git/<run token>/<host>/<owner>/<repo>.git/...` on the gateway listener
//! (the sandbox listener), with Git's smart HTTP protocol. The node adds the
//! Git credential on the way out, so neither the credential nor the real
//! remote URL is in the sandbox. See "The Git proxy" in
//! `docs/design/remote-runner.md`.
//!
//! What a run token may do here:
//!
//! - Only the run's repository; any other repository is a 404.
//! - Only `info/refs?service=git-upload-pack|git-receive-pack`,
//!   `git-upload-pack` and `git-receive-pack`; every other path is a 404
//!   (no dumb HTTP, no LFS).
//! - Fetch any ref. Push exactly one ref update, to the run branch (a forced
//!   update too); never the default branch or a protected branch, another
//!   branch, a tag, a delete or push options. A refused push gets Git's own
//!   report (`! [remote rejected] … (why)`) and never reaches the host.
//! - Packs stream both ways. A push body is at most
//!   [`GitLimits::max_push_bytes`] (413), a fetch answer at most
//!   [`GitLimits::max_fetch_bytes`] (the stream is cut), and at most
//!   [`GitLimits::max_open`] Git calls of a run are open at once (429).
//! - Each call leaves a `gitcall` audit record ([`GitCall`]): the service,
//!   the ref updates of a push, the bytes each way, the status and the
//!   result, never a header or a body.
//!
//! A fetch from another repository, a public one on GitHub, comes only from
//! the egress layer (`serve_public`): with no credential
//! ([`GitCred::Anonymous`]) and with the limits and the audit of the run.
//!
//! The optional mirror cache keeps one bare mirror per repository on the
//! node and serves fetches from it after a fetch from the host.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use axum::body::{Body, Bytes};
use axum::extract::{Request, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use futures_util::{Stream, StreamExt};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;
use tokio::sync::mpsc;

use crate::app::App;
use crate::gateway::Record;
use ether_data::parts::GitLimits;
use ether_data::types::{GitCall, GitHost};

/// The most bytes of a push read before its ref-update commands end.
pub const MAX_COMMANDS: usize = 64 * 1024;
/// The most bytes of a push answer kept to read the host's report.
const MAX_REPORT: usize = 64 * 1024;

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
    /// [`crate::helpers`]).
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
    pub(crate) fn public_read(name: &str, upstream: &str) -> GitRoute {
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
    /// looked up at each call ([`ether_identity::sandbox::token_for_sandbox`]), so a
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
    route: GitRoute,
    open: Arc<AtomicU32>,
    seq: Arc<AtomicU64>,
    guard: tokio::sync::OnceCell<Guard>,
    audit: Option<(mpsc::UnboundedSender<Record>, String)>,
}

impl GitState {
    /// The route.
    pub(crate) fn route(&self) -> &GitRoute {
        &self.route
    }

    /// The run of the route, if it has an audit.
    pub(crate) fn run(&self) -> Option<String> {
        self.audit.as_ref().map(|(_, r)| r.clone())
    }

    pub(crate) fn new(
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
    pub(crate) fn public_read(&self, name: &str, upstream: &str) -> GitState {
        self.sibling(GitRoute {
            epoch: self.route.epoch,
            limits: self.route.limits,
            ..GitRoute::public_read(name, upstream)
        })
    }

    /// The route of another repository of the same run: the same counts and
    /// the same audit.
    pub(crate) fn sibling(&self, route: GitRoute) -> GitState {
        GitState {
            route,
            open: self.open.clone(),
            seq: self.seq.clone(),
            guard: tokio::sync::OnceCell::new(),
            audit: self.audit.clone(),
        }
    }
}

// ---- The path ----

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    /// `GET info/refs?service=git-upload-pack`
    RefsFetch,
    /// `GET info/refs?service=git-receive-pack`
    RefsPush,
    /// `POST git-upload-pack`
    Fetch,
    /// `POST git-receive-pack`
    Push,
}

impl Target {
    fn op(self) -> &'static str {
        match self {
            Target::RefsFetch | Target::RefsPush => "refs",
            Target::Fetch => "fetch",
            Target::Push => "push",
        }
    }
    fn service(self) -> &'static str {
        match self {
            Target::RefsFetch | Target::Fetch => "upload-pack",
            Target::RefsPush | Target::Push => "receive-pack",
        }
    }
}

/// Checks the raw path after the run token (as sent, not decoded), the
/// method and the query against a repository `name` of the run. Refused with
/// 404: an encoded or a dot path, another repository, any other path or
/// query.
pub fn check_path(
    name: &str,
    rest: &str,
    method: &Method,
    query: Option<&str>,
) -> Result<Target, String> {
    let shown: String = rest.chars().take(120).collect();
    if rest.contains('\\') || rest.chars().any(|c| c.is_control()) {
        return Err(format!(
            "the Git route does not take encoded paths ({shown})"
        ));
    }
    let Some((repo, tail)) = rest.rsplit_once(".git/") else {
        return Err(format!("not a Git path ({shown})"));
    };
    // An encoded name only as the run's repository names it itself (an
    // Azure DevOps project with a space is `My%20Project`); never decoded.
    if tail.contains('%') || (repo.contains('%') && !repo.eq_ignore_ascii_case(name)) {
        return Err(format!(
            "the Git route does not take encoded paths ({shown})"
        ));
    }
    if repo
        .split('/')
        .any(|s| s.is_empty() || s == "." || s == "..")
        || tail.split('/').any(|s| s == "." || s == "..")
    {
        return Err(format!("the Git route does not take this path ({shown})"));
    }
    if !repo.eq_ignore_ascii_case(name) {
        return Err(format!(
            "{repo} is not the repository of this run; it may reach only {name}"
        ));
    }
    let q = query.unwrap_or_default();
    let t = match (tail, method) {
        ("info/refs", &Method::GET) if q == "service=git-upload-pack" => Target::RefsFetch,
        ("info/refs", &Method::GET) if q == "service=git-receive-pack" => Target::RefsPush,
        ("git-upload-pack", &Method::POST) if q.is_empty() => Target::Fetch,
        ("git-receive-pack", &Method::POST) if q.is_empty() => Target::Push,
        _ => {
            return Err(format!(
                "the Git route serves only Git's smart HTTP ({method} {tail}{}{q})",
                if q.is_empty() { "" } else { "?" }
            ));
        }
    };
    Ok(t)
}

// ---- Push commands ----

/// One ref update of a push.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RefUpdate {
    pub old: String,
    pub new: String,
    pub name: String,
}

impl RefUpdate {
    fn line(&self) -> String {
        format!("{} {} {}", self.old, self.new, self.name)
    }
}

/// The start of a receive-pack request: the ref updates and the
/// capabilities, and how many bytes they take (up to and with the flush).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PushHead {
    pub updates: Vec<RefUpdate>,
    pub caps: Vec<String>,
    pub len: usize,
}

impl PushHead {
    fn has(&self, cap: &str) -> bool {
        self.caps.iter().any(|c| c == cap)
    }
}

/// One pkt-line at the start of `buf`: Ok(None) when more bytes are needed,
/// Some((None, n)) for a flush, Some((Some(payload), n)) for data.
/// One pkt-line: its payload (None for a flush) and its length.
type Pkt<'a> = (Option<&'a [u8]>, usize);

fn pkt(buf: &[u8]) -> Result<Option<Pkt<'_>>, String> {
    if buf.len() < 4 {
        return Ok(None);
    }
    let hex = std::str::from_utf8(&buf[..4]).map_err(|_| "not a pkt-line".to_string())?;
    let n = usize::from_str_radix(hex, 16).map_err(|_| "not a pkt-line".to_string())?;
    match n {
        0 => Ok(Some((None, 4))),
        1..=3 => Ok(Some((Some(&[][..]), 4))),
        _ if buf.len() < n => Ok(None),
        _ => Ok(Some((Some(&buf[4..n]), n))),
    }
}

/// Reads the ref-update commands at the start of a receive-pack request.
/// Ok(None): not all of them are in `buf` yet.
pub fn parse_push(buf: &[u8]) -> Result<Option<PushHead>, String> {
    let mut at = 0;
    let mut updates = Vec::new();
    let mut caps = Vec::new();
    loop {
        let Some((payload, n)) = pkt(&buf[at..])? else {
            return Ok(None);
        };
        at += n;
        let Some(p) = payload else {
            return Ok(Some(PushHead {
                updates,
                caps,
                len: at,
            }));
        };
        let line = std::str::from_utf8(p).map_err(|_| "a push command is not text".to_string())?;
        let line = line.strip_suffix('\n').unwrap_or(line);
        let (cmd, cap) = match line.split_once('\0') {
            Some((c, k)) => (c, Some(k)),
            None => (line, None),
        };
        if let Some(k) = cap {
            caps.extend(k.split(' ').filter(|s| !s.is_empty()).map(String::from));
        }
        if cmd.starts_with("shallow ") {
            continue;
        }
        if cmd == "push-cert" {
            return Err("signed pushes are not taken on the Git route".into());
        }
        let mut parts = cmd.splitn(3, ' ');
        let (Some(old), Some(new), Some(name)) = (parts.next(), parts.next(), parts.next()) else {
            return Err("a push command is not `<old> <new> <ref>`".into());
        };
        updates.push(RefUpdate {
            old: old.into(),
            new: new.into(),
            name: name.into(),
        });
    }
}

/// Why a helper pushes nothing.
pub const READ_ONLY: &str = "this agent helps another one, so it pushes nothing: its files are saved, and that agent can take its change";

/// Why a push may not go to the host, if it may not. `branch` is the run
/// branch; `guard` the branches that are never pushed.
pub fn check_push(head: &PushHead, branch: &str, guard: &Guard) -> Result<(), String> {
    let run_ref = format!("refs/heads/{branch}");
    if head.has("push-options") {
        return Err("push options are not taken".into());
    }
    if head.updates.is_empty() {
        return Err("no ref update".into());
    }
    if head.updates.len() > 1 {
        return Err(format!("a run pushes one ref, its run branch {branch}"));
    }
    let u = &head.updates[0];
    if u.name.starts_with("refs/tags/") {
        return Err("a run may not push tags".into());
    }
    if u.name != run_ref {
        return Err(format!("a run may push only its run branch {branch}"));
    }
    if u.new.bytes().all(|b| b == b'0') {
        return Err("a run may not delete a branch".into());
    }
    if branch == guard.default_branch {
        return Err(format!("{branch} is the default branch"));
    }
    if guard.protected.iter().any(|p| match p.strip_suffix('*') {
        // A branch policy on a prefix (Azure DevOps): `release/*`.
        Some(prefix) => branch.starts_with(prefix),
        None => p == branch,
    }) {
        return Err(format!("{branch} is a protected branch"));
    }
    Ok(())
}

fn pkt_line(payload: &[u8]) -> Vec<u8> {
    let mut out = format!("{:04x}", payload.len() + 4).into_bytes();
    out.extend_from_slice(payload);
    out
}

/// Git's own answer to a refused push: `ng <ref> <why>` for each update, in
/// side band 1 when the client asked for a side band. Git shows it as
/// `! [remote rejected] <ref> (<why>)`.
pub fn refusal_report(head: &PushHead, why: &str) -> Vec<u8> {
    let mut inner = pkt_line(b"unpack ok\n");
    let names: Vec<String> = if head.updates.is_empty() {
        vec!["refs/heads/none".into()]
    } else {
        head.updates.iter().map(|u| u.name.clone()).collect()
    };
    for n in names {
        inner.extend(pkt_line(format!("ng {n} {why}\n").as_bytes()));
    }
    inner.extend_from_slice(b"0000");
    if !(head.has("side-band-64k") || head.has("side-band")) {
        return inner;
    }
    let max = if head.has("side-band-64k") {
        65515
    } else {
        995
    };
    let mut out = Vec::new();
    for chunk in inner.chunks(max - 1) {
        let mut p = vec![1u8];
        p.extend_from_slice(chunk);
        out.extend(pkt_line(&p));
    }
    out.extend_from_slice(b"0000");
    out
}

/// The report lines (`unpack ok`, `ok <ref>`, `ng <ref> <why>`) in the
/// start of a receive-pack answer, with or without a side band.
pub fn read_report(buf: &[u8], side_band: bool) -> Vec<String> {
    fn lines(buf: &[u8], out: &mut Vec<Vec<u8>>) {
        let mut at = 0;
        while let Ok(Some((p, n))) = pkt(&buf[at..]) {
            at += n;
            match p {
                None => break,
                Some(p) => out.push(p.to_vec()),
            }
        }
    }
    let mut outer = Vec::new();
    lines(buf, &mut outer);
    let mut text: Vec<Vec<u8>> = Vec::new();
    if side_band {
        let mut inner = Vec::new();
        for p in outer {
            match p.first() {
                Some(1) => inner.extend_from_slice(&p[1..]),
                Some(3) => text.push([b"error: ".as_slice(), &p[1..]].concat()),
                _ => {}
            }
        }
        lines(&inner, &mut text);
    } else {
        text = outer;
    }
    text.iter()
        .map(|l| String::from_utf8_lossy(l).trim_end().to_string())
        .filter(|l| !l.is_empty())
        .collect()
}

// ---- One call ----

/// One admitted Git call: its audit record, written when the call ends
/// (when the answer's stream ends or is dropped).
struct Call {
    st: Arc<GitState>,
    counted: bool,
    started: Instant,
    seq: u64,
    target: Option<Target>,
    bytes_in: AtomicU64,
    bytes_out: AtomicU64,
    status: AtomicU32,
    side_band: AtomicBool,
    rec: Mutex<CallRec>,
}

#[derive(Default)]
struct CallRec {
    refs: Vec<String>,
    result: Option<String>,
    report: Vec<u8>,
}

impl Call {
    fn new(st: Arc<GitState>, target: Option<Target>, counted: bool) -> Call {
        let seq = st.seq.fetch_add(1, Ordering::SeqCst) + 1;
        Call {
            st,
            counted,
            started: Instant::now(),
            seq,
            target,
            bytes_in: AtomicU64::new(0),
            bytes_out: AtomicU64::new(0),
            status: AtomicU32::new(0),
            side_band: AtomicBool::new(false),
            rec: Mutex::new(CallRec::default()),
        }
    }

    fn set_result(&self, r: impl Into<String>) {
        let mut rec = self.rec.lock().expect("lock");
        if rec.result.is_none() {
            rec.result = Some(r.into());
        }
    }
}

impl Drop for Call {
    fn drop(&mut self) {
        if self.counted {
            self.st.open.fetch_sub(1, Ordering::SeqCst);
        }
        let Some((tx, run)) = &self.st.audit else {
            return;
        };
        let rec = std::mem::take(&mut *self.rec.lock().expect("lock"));
        let status = self.status.load(Ordering::SeqCst) as u16;
        let result = rec.result.unwrap_or_else(|| {
            if self.target == Some(Target::Push) && !rec.report.is_empty() {
                let lines = read_report(&rec.report, self.side_band.load(Ordering::SeqCst));
                if !lines.is_empty() {
                    return lines.join("; ");
                }
            }
            if (200..300).contains(&status) {
                "ok".into()
            } else {
                format!("http {status}")
            }
        });
        let _ = tx.send(Record::Git(GitCall {
            id: format!("{run}-git-{:06}", self.seq),
            run: run.clone(),
            epoch: self.st.route.epoch,
            seq: self.seq,
            op: self.target.map(Target::op).unwrap_or("other").into(),
            service: self.target.map(Target::service).unwrap_or_default().into(),
            repo: self.st.route.name.clone(),
            refs: rec.refs,
            bytes_in: self.bytes_in.load(Ordering::SeqCst),
            bytes_out: self.bytes_out.load(Ordering::SeqCst),
            status,
            result,
            ms: self.started.elapsed().as_millis() as u64,
            created: ether_data::util::now_ms(),
        }));
    }
}

/// Counts an open call of the run, or refuses it with 429.
fn admit(st: &Arc<GitState>, target: Target) -> Result<Call, Response> {
    let max = st.route.limits.max_open;
    // A compare-and-swap loop: `fetch_update` is deprecated on newer
    // toolchains and `try_update` is missing on older ones.
    let mut n = st.open.load(Ordering::SeqCst);
    let ok = loop {
        if n >= max {
            break false;
        }
        match st
            .open
            .compare_exchange_weak(n, n + 1, Ordering::SeqCst, Ordering::SeqCst)
        {
            Ok(_) => break true,
            Err(now) => n = now,
        }
    };
    if !ok {
        return Err((
            StatusCode::TOO_MANY_REQUESTS,
            format!(
                "the run has {max} Git calls open on the Ether Git route, its limit (`git_limits.max_open` in Ether's config)"
            ),
        )
            .into_response());
    }
    Ok(Call::new(st.clone(), Some(target), true))
}

/// The route of the repository that `rest` (the path after the run token)
/// names, and whether one has that name; else the first one, whose rules
/// refuse the path.
fn pick(all: &[Arc<GitState>], rest: &str) -> (Arc<GitState>, bool) {
    let name = rest.rsplit_once(".git/").map_or("", |(r, _)| r);
    match all.iter().find(|s| s.route.name.eq_ignore_ascii_case(name)) {
        Some(s) => (s.clone(), true),
        None => (all[0].clone(), false),
    }
}

/// The other repositories of a run, for a refusal that names the first one.
fn also(rest: &[Arc<GitState>]) -> String {
    rest.iter().map(|s| format!(", {}", s.route.name)).collect()
}

/// The handler of `/git/<run token>/...` on the gateway listener.
pub async fn handle(State(app): State<Arc<App>>, req: Request) -> Response {
    serve_as(&app, crate::gateway::Caller::Http, req).await
}

/// One Git call on the route, from `caller`: a plain `/git` call on the
/// gateway listener, or a call that came over a runner connection.
pub(crate) async fn serve_as(app: &App, caller: crate::gateway::Caller, req: Request) -> Response {
    // The raw path, not decoded.
    let raw = req.uri().path().to_string();
    let query = req.uri().query().map(String::from);
    let Some((token, rest)) = raw.strip_prefix("/git/").and_then(|r| r.split_once('/')) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let all = match crate::gateway::git_states(token, caller) {
        Ok(s) => s,
        Err(r) => return r,
    };
    let (st, named) = pick(&all, rest);
    let target = match check_path(&st.route.name, rest, req.method(), query.as_deref()) {
        Ok(t) => t,
        Err(e) => {
            let e = match named || all.len() == 1 {
                true => e,
                false => format!("{e}{}", also(&all[1..])),
            };
            let call = Call::new(st, None, false);
            call.status.store(404, Ordering::SeqCst);
            call.set_result(format!("refused: {e}"));
            return (StatusCode::NOT_FOUND, e).into_response();
        }
    };
    let call = match admit(&st, target) {
        Ok(c) => Arc::new(c),
        Err(r) => return r,
    };
    let resp = serve(app, &call, target, req).await;
    call.status
        .store(resp.status().as_u16() as u32, Ordering::SeqCst);
    resp
}

/// One read of a public repository, from the egress layer.
pub(crate) async fn serve_public(
    app: &App,
    st: Arc<GitState>,
    target: Target,
    req: Request,
) -> Response {
    let call = match admit(&st, target) {
        Ok(c) => Arc::new(c),
        Err(r) => return r,
    };
    let resp = match target {
        Target::RefsFetch | Target::Fetch => serve(app, &call, target, req).await,
        Target::RefsPush | Target::Push => refuse(
            &call,
            StatusCode::FORBIDDEN,
            "a run writes only to its own repository".into(),
        ),
    };
    call.status
        .store(resp.status().as_u16() as u32, Ordering::SeqCst);
    resp
}

fn refuse(call: &Call, status: StatusCode, why: String) -> Response {
    call.set_result(format!("refused: {why}"));
    (status, why).into_response()
}

async fn serve(app: &App, call: &Arc<Call>, target: Target, req: Request) -> Response {
    let st = &call.st;
    let mirror = st.route.mirror.clone();
    match (target, mirror) {
        (Target::Push, _) => push(app, call, req).await,
        (Target::RefsFetch | Target::Fetch, Some(root)) => {
            from_mirror(app, call, target, &root, req).await
        }
        (Target::RefsFetch, None) => {
            forward(
                app,
                call,
                Method::GET,
                "info/refs?service=git-upload-pack",
                req.headers(),
                None,
                false,
            )
            .await
        }
        (Target::RefsPush, _) => {
            forward(
                app,
                call,
                Method::GET,
                "info/refs?service=git-receive-pack",
                req.headers(),
                None,
                false,
            )
            .await
        }
        (Target::Fetch, None) => {
            let (headers, body) = split(req);
            let over = Arc::new(AtomicBool::new(false));
            let body = counted_in(
                body,
                call.clone(),
                call.st.route.limits.max_push_bytes,
                over.clone(),
            );
            let r = forward(
                app,
                call,
                Method::POST,
                "git-upload-pack",
                &headers,
                Some(reqwest::Body::wrap_stream(body)),
                false,
            )
            .await;
            if over.load(Ordering::SeqCst) {
                return too_big(call);
            }
            r
        }
    }
}

fn split(
    req: Request,
) -> (
    HeaderMap,
    impl Stream<Item = Result<Bytes, std::io::Error>> + Send + 'static,
) {
    let (parts, body) = req.into_parts();
    (
        parts.headers,
        body.into_data_stream()
            .map(|r| r.map_err(std::io::Error::other)),
    )
}

fn too_big(call: &Call) -> Response {
    let max = call.st.route.limits.max_push_bytes;
    refuse(
        call,
        StatusCode::PAYLOAD_TOO_LARGE,
        format!(
            "the request is larger than the Ether Git route takes ({max} bytes, `git_limits.max_push_bytes` in Ether's config)"
        ),
    )
}

/// The request body, counted into the call; an error after `cap` bytes.
fn counted_in(
    body: impl Stream<Item = Result<Bytes, std::io::Error>> + Send + 'static,
    call: Arc<Call>,
    cap: u64,
    over: Arc<AtomicBool>,
) -> impl Stream<Item = Result<Bytes, std::io::Error>> + Send + 'static {
    body.map(move |chunk| {
        let b = chunk?;
        let n = call.bytes_in.fetch_add(b.len() as u64, Ordering::SeqCst) + b.len() as u64;
        if n > cap {
            over.store(true, Ordering::SeqCst);
            return Err(std::io::Error::other("over the push cap"));
        }
        Ok(b)
    })
}

/// The answer body, counted into the call and cut after the fetch cap; the
/// first bytes of a push answer are kept for the report.
fn counted_out(
    body: impl Stream<Item = Result<Bytes, std::io::Error>> + Send + 'static,
    call: Arc<Call>,
    keep: bool,
) -> Body {
    let cap = call.st.route.limits.max_fetch_bytes;
    // An error ends the answer: hyper drops the connection after it.
    let s = body.map(move |chunk| {
            let b = match chunk {
                Ok(b) => b,
                Err(e) => {
                    call.set_result(format!("cut: {e}"));
                    return Err(e);
                }
            };
            let n = call.bytes_out.fetch_add(b.len() as u64, Ordering::SeqCst) + b.len() as u64;
            if n > cap {
                call.set_result(format!(
                    "cut: the answer is over the fetch cap of {cap} bytes (`git_limits.max_fetch_bytes`)"
                ));
                return Err(std::io::Error::other("over the fetch cap"));
            }
            if keep {
                let mut rec = call.rec.lock().expect("lock");
                let room = MAX_REPORT.saturating_sub(rec.report.len());
                rec.report.extend_from_slice(&b[..b.len().min(room)]);
            }
            Ok(b)
        });
    Body::from_stream(s)
}

static CLIENT: LazyLock<reqwest::Client> = LazyLock::new(|| {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(30))
        .build()
        .expect("the HTTP client builds")
});

/// The `Authorization` header value that the node adds for the run.
async fn credential(app: &App, st: &GitState) -> Result<String, String> {
    match &st.route.cred {
        GitCred::Anonymous => Ok(String::new()),
        GitCred::Header(h) => Ok(h.clone()),
        GitCred::Conn {
            host,
            sandbox,
            repo,
        } => {
            // The same credential source as every ruled call of the egress
            // layer: the identity that the sandbox acts as
            // (`identity::token_for_sandbox`); the Git route is one case.
            crate::egress_gw::conn_credential(
                app,
                *host,
                sandbox,
                repo,
                crate::egress_gw::Purpose::Git,
            )
            .await
            .map(|c| c.authorization)
        }
    }
}

/// The branches that the run never pushes: from the route, else from the
/// host (asked once per run).
async fn guard(app: &App, st: &GitState) -> Result<Guard, String> {
    st.guard
        .get_or_try_init(|| async {
            let mut g = match (&st.route.guard, &st.route.cred) {
                (Some(g), _) => g.clone(),
                (
                    None,
                    GitCred::Conn {
                        host,
                        sandbox,
                        repo,
                    },
                ) => {
                    let (_, _, h) = ether_identity::sandbox::token_for_sandbox(
                        &app.credentials,
                        sandbox,
                        *host,
                        Some(repo),
                    )
                    .await
                    .map_err(|e| e.to_string())?;
                    match h {
                        ether_git::hosts::Host::Github(gh) => Guard {
                            default_branch: gh
                                .default_branch(repo)
                                .await
                                .map_err(|e| e.to_string())?,
                            protected: gh
                                .protected_branches(repo)
                                .await
                                .map_err(|e| e.to_string())?,
                        },
                        ether_git::hosts::Host::Ado(a) => {
                            let (default_branch, protected) =
                                a.branch_policy(repo).await.map_err(|e| e.to_string())?;
                            Guard {
                                default_branch,
                                protected,
                            }
                        }
                    }
                }
                (None, GitCred::Header(_) | GitCred::Anonymous) => {
                    return Err("the route has no branch policy".to_string());
                }
            };
            g.protected.extend(st.route.protected.iter().cloned());
            Ok(g)
        })
        .await
        .cloned()
}

/// Sends a call to the host with the node's credential and streams the
/// answer back. Only Git's own headers pass, each way.
async fn forward(
    app: &App,
    call: &Arc<Call>,
    method: Method,
    tail: &str,
    headers: &HeaderMap,
    body: Option<reqwest::Body>,
    keep: bool,
) -> Response {
    let cred = match credential(app, &call.st).await {
        Ok(c) => c,
        Err(e) => {
            return refuse(
                call,
                StatusCode::BAD_GATEWAY,
                format!("Ether has no Git credential for this run: {e}"),
            );
        }
    };
    let url = format!("{}/{tail}", call.st.route.upstream.trim_end_matches('/'));
    let mut out = CLIENT.request(method, &url);
    for name in [
        "content-type",
        "accept",
        "git-protocol",
        "user-agent",
        "content-encoding",
    ] {
        if let Some(v) = headers.get(name) {
            out = out.header(name, v);
        }
    }
    if !cred.is_empty() {
        out = out.header("authorization", cred);
    }
    if let Some(b) = body {
        out = out.body(b);
    }
    let resp = match out.send().await {
        Ok(r) => r,
        Err(e) => {
            call.set_result(format!("cut: {e}"));
            return (StatusCode::BAD_GATEWAY, "the Git host could not be reached").into_response();
        }
    };
    let status = resp.status().as_u16();
    let public = matches!(call.st.route.cred, GitCred::Anonymous);
    if public && matches!(status, 401 | 403 | 404) {
        // GitHub asks for a credential for a private repository and for one
        // that is not there: one answer for both, and no prompt.
        call.set_result("refused: no such public repository");
        return crate::github_public::not_found(false);
    }
    if public && (300..400).contains(&status) {
        // A repository that moved: Git asks again at the new name, and that
        // call is checked.
        let to = resp.headers().get("location").and_then(|v| v.to_str().ok());
        let from = reqwest::Url::parse("https://github.com/").expect("a URL");
        return match to {
            Some(to)
                if crate::github_public::next(&from, to) == crate::github_public::Next::Back =>
            {
                (StatusCode::MOVED_PERMANENTLY, [("location", to)]).into_response()
            }
            _ => refuse(
                call,
                StatusCode::BAD_GATEWAY,
                "GitHub redirects to a place that a run may not read".into(),
            ),
        };
    }
    if status == 401
        && let GitCred::Conn {
            host,
            sandbox,
            repo,
        } = &call.st.route.cred
        && let Ok((conn, _, _)) =
            ether_identity::sandbox::token_for_sandbox(&app.credentials, sandbox, *host, Some(repo))
                .await
        && conn.auth != ether_data::types::GitAuth::Entra
    {
        ether_identity::refusals::Ear::new(&app.problems, &conn.id).status(status);
    }
    if matches!(status, 401 | 403 | 407) {
        // Never a credential prompt in the sandbox: the credential is the
        // node's.
        return refuse(
            call,
            StatusCode::BAD_GATEWAY,
            format!("the Git host refused Ether's credential for this run ({status})"),
        );
    }
    let status = StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY);
    let mut h = HeaderMap::new();
    for name in ["content-type", "cache-control", "expires", "pragma"] {
        if let Some(v) = resp.headers().get(name) {
            h.insert(HeaderName::from_static(name), v.clone());
        }
    }
    let body = resp
        .bytes_stream()
        .map(|r| r.map_err(std::io::Error::other));
    (status, h, counted_out(body, call.clone(), keep)).into_response()
}

// ---- Push ----

async fn push(app: &App, call: &Arc<Call>, req: Request) -> Response {
    let max = call.st.route.limits.max_push_bytes;
    let (headers, body) = split(req);
    if headers
        .get("content-encoding")
        .is_some_and(|v| v.as_bytes() != b"identity")
    {
        return refuse(
            call,
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "the Git route takes a push only without content encoding".into(),
        );
    }
    let declared = headers
        .get("content-length")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok());
    if declared.is_some_and(|n| n > max) {
        return too_big(call);
    }
    let over = Arc::new(AtomicBool::new(false));
    let mut body = Box::pin(counted_in(body, call.clone(), max, over.clone()));
    // The ref-update commands: the pkt-lines before the pack.
    let mut buf: Vec<u8> = Vec::new();
    let head = loop {
        match parse_push(&buf) {
            Ok(Some(h)) => break h,
            Ok(None) if buf.len() > MAX_COMMANDS => {
                return refuse(
                    call,
                    StatusCode::BAD_REQUEST,
                    format!("the push commands are over {MAX_COMMANDS} bytes"),
                );
            }
            Ok(None) => {}
            Err(e) => return refuse(call, StatusCode::FORBIDDEN, e),
        }
        match body.next().await {
            Some(Ok(b)) => buf.extend_from_slice(&b),
            Some(Err(_)) if over.load(Ordering::SeqCst) => return too_big(call),
            Some(Err(e)) => {
                return refuse(
                    call,
                    StatusCode::BAD_REQUEST,
                    format!("the push broke: {e}"),
                );
            }
            None => {
                return refuse(
                    call,
                    StatusCode::BAD_REQUEST,
                    "the push ended before its commands".into(),
                );
            }
        }
    };
    call.rec.lock().expect("lock").refs = head.updates.iter().map(RefUpdate::line).collect();
    call.side_band.store(
        head.has("side-band-64k") || head.has("side-band"),
        Ordering::SeqCst,
    );
    let checked = match call.st.route.read_only {
        true => Ok(Err(READ_ONLY.to_string())),
        false => guard(app, &call.st)
            .await
            .map(|g| check_push(&head, &call.st.route.branch, &g)),
    };
    let verdict = match checked {
        Ok(v) => v,
        Err(e) => {
            return refuse(
                call,
                StatusCode::BAD_GATEWAY,
                format!("the branch policy of the Git host could not be read: {e}"),
            );
        }
    };
    if let Err(why) = verdict {
        // Read the rest (within the cap) so that Git reads the report.
        while let Some(chunk) = body.next().await {
            if chunk.is_err() {
                if over.load(Ordering::SeqCst) {
                    return too_big(call);
                }
                break;
            }
        }
        call.set_result(format!("refused: {why}"));
        if !(head.has("report-status") || head.has("report-status-v2")) {
            return (StatusCode::FORBIDDEN, why).into_response();
        }
        return (
            StatusCode::OK,
            [
                ("content-type", "application/x-git-receive-pack-result"),
                ("cache-control", "no-cache"),
            ],
            refusal_report(&head, &why),
        )
            .into_response();
    }
    let first =
        futures_util::stream::once(async move { Ok::<Bytes, std::io::Error>(Bytes::from(buf)) });
    let rest = first.chain(body);
    let r = forward(
        app,
        call,
        Method::POST,
        "git-receive-pack",
        &headers,
        Some(reqwest::Body::wrap_stream(rest)),
        true,
    )
    .await;
    if over.load(Ordering::SeqCst) {
        return too_big(call);
    }
    r
}

// ---- The mirror cache ----

struct Slot {
    lock: tokio::sync::Mutex<()>,
    fetches: AtomicU64,
}

static SLOTS: LazyLock<Mutex<HashMap<PathBuf, Arc<Slot>>>> = LazyLock::new(Default::default);

/// The folder name of a repository's mirror: readable, and unique by a hash.
pub fn mirror_name(name: &str) -> String {
    use sha2::Digest;
    let safe: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' {
                c
            } else {
                '_'
            }
        })
        .take(80)
        .collect();
    let hash = sha2::Sha256::digest(name.to_ascii_lowercase().as_bytes());
    let hex: String = hash.iter().take(6).map(|b| format!("{b:02x}")).collect();
    format!("{safe}-{hex}.git")
}

async fn git_cmd(dir: &Path, args: &[&str], cred: Option<&str>) -> Result<String, String> {
    let mut c = Command::new("git");
    c.args(args)
        .current_dir(dir)
        .env("GIT_TERMINAL_PROMPT", "0")
        .kill_on_drop(true);
    if let Some(v) = cred.filter(|v| !v.is_empty()) {
        // In the environment, not on the command line.
        c.env("GIT_CONFIG_COUNT", "1")
            .env("GIT_CONFIG_KEY_0", "http.extraHeader")
            .env("GIT_CONFIG_VALUE_0", format!("Authorization: {v}"));
    }
    let out = c.output().await.map_err(|e| format!("git: {e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        let err: String = err
            .lines()
            .filter(|l| !l.contains("Authorization"))
            .collect::<Vec<_>>()
            .join(" ");
        return Err(format!(
            "git {}: {}",
            args.first().unwrap_or(&""),
            err.trim()
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Brings the mirror up to the host. Calls of the same repository wait for
/// one fetch, and a call that waited for a fetch uses its result.
async fn mirror_sync(app: &App, st: &GitState, dir: &Path) -> Result<(), String> {
    let slot = SLOTS
        .lock()
        .expect("lock")
        .entry(dir.to_path_buf())
        .or_insert_with(|| {
            Arc::new(Slot {
                lock: tokio::sync::Mutex::new(()),
                fetches: AtomicU64::new(0),
            })
        })
        .clone();
    let seen = slot.fetches.load(Ordering::SeqCst);
    let _held = slot.lock.lock().await;
    if slot.fetches.load(Ordering::SeqCst) != seen && dir.join("HEAD").exists() {
        return Ok(());
    }
    let cred = credential(app, st).await?;
    let up = st.route.upstream.as_str();
    if !dir.join("HEAD").exists() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        git_cmd(dir, &["init", "--bare", "-q", "."], None).await?;
        for (k, v) in [
            ("uploadpack.allowFilter", "true"),
            ("uploadpack.allowAnySHA1InWant", "true"),
            ("gc.pruneExpire", "never"),
        ] {
            git_cmd(dir, &["config", k, v], None).await?;
        }
    }
    git_cmd(
        dir,
        &[
            "fetch",
            "--prune",
            "--quiet",
            up,
            "+refs/heads/*:refs/heads/*",
            "+refs/tags/*:refs/tags/*",
        ],
        Some(&cred),
    )
    .await?;
    let head = git_cmd(dir, &["ls-remote", "--symref", up, "HEAD"], Some(&cred)).await?;
    if let Some(r) = head.lines().find_map(|l| {
        l.strip_prefix("ref: ")
            .and_then(|r| r.split_once('\t'))
            .map(|(r, _)| r.to_string())
    }) {
        git_cmd(dir, &["symbolic-ref", "HEAD", &r], None).await?;
    }
    slot.fetches.fetch_add(1, Ordering::SeqCst);
    Ok(())
}

async fn from_mirror(
    app: &App,
    call: &Arc<Call>,
    target: Target,
    root: &Path,
    req: Request,
) -> Response {
    let name = mirror_name(&call.st.route.name);
    let dir = root.join(&name);
    if (target == Target::RefsFetch || !dir.join("HEAD").exists())
        && let Err(e) = mirror_sync(app, &call.st, &dir).await
    {
        return refuse(
            call,
            StatusCode::BAD_GATEWAY,
            format!("the fetch from the Git host failed: {e}"),
        );
    }
    let (tail, query) = match target {
        Target::RefsFetch => ("info/refs", "service=git-upload-pack"),
        _ => ("git-upload-pack", ""),
    };
    let method = req.method().clone();
    let (headers, body) = split(req);
    let over = Arc::new(AtomicBool::new(false));
    let body = counted_in(
        body,
        call.clone(),
        call.st.route.limits.max_push_bytes,
        over,
    );
    match http_backend(
        root,
        &format!("/{name}/{tail}"),
        &method,
        query,
        &headers,
        body,
        false,
    )
    .await
    {
        Ok((status, h, out)) => (status, h, counted_out(out, call.clone(), false)).into_response(),
        Err(e) => refuse(
            call,
            StatusCode::BAD_GATEWAY,
            format!("the mirror failed: {e}"),
        ),
    }
}

// ---- git http-backend ----

/// The answer of `git http-backend` (Git's own smart HTTP server, as a CGI
/// program) for one request on the bare repositories under `root`.
/// `path_info` is `/<repo folder>/<service path>`. With `allow_push` it
/// takes pushes. The node serves the mirror cache with it; tests use it as
/// a Git host.
pub async fn http_backend(
    root: &Path,
    path_info: &str,
    method: &Method,
    query: &str,
    headers: &HeaderMap,
    body: impl Stream<Item = Result<Bytes, std::io::Error>> + Send + 'static,
    allow_push: bool,
) -> Result<
    (
        StatusCode,
        HeaderMap,
        impl Stream<Item = Result<Bytes, std::io::Error>> + Send + 'static,
    ),
    String,
> {
    let mut c = Command::new("git");
    c.arg("http-backend")
        .env("GIT_PROJECT_ROOT", root)
        .env("GIT_HTTP_EXPORT_ALL", "1")
        .env("PATH_INFO", path_info)
        .env("REQUEST_METHOD", method.as_str())
        .env("QUERY_STRING", query)
        .env("REMOTE_ADDR", "127.0.0.1")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true);
    if allow_push {
        c.env("REMOTE_USER", "ether");
    }
    for (h, var) in [
        ("content-type", "CONTENT_TYPE"),
        ("content-length", "CONTENT_LENGTH"),
        ("content-encoding", "HTTP_CONTENT_ENCODING"),
        ("git-protocol", "HTTP_GIT_PROTOCOL"),
    ] {
        if let Some(v) = headers.get(h).and_then(|v| v.to_str().ok()) {
            c.env(var, v);
        }
    }
    let mut child = c.spawn().map_err(|e| format!("git http-backend: {e}"))?;
    let mut stdin = child.stdin.take().expect("piped");
    let mut stdout = child.stdout.take().expect("piped");
    tokio::spawn(async move {
        let mut body = Box::pin(body);
        while let Some(Ok(b)) = body.next().await {
            if stdin.write_all(&b).await.is_err() {
                return;
            }
        }
        let _ = stdin.shutdown().await;
    });
    // The CGI header, then the body.
    let mut buf = Vec::new();
    let mut chunk = vec![0u8; 64 * 1024];
    let end = loop {
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break (i, 4);
        }
        if let Some(i) = buf.windows(2).position(|w| w == b"\n\n") {
            break (i, 2);
        }
        if buf.len() > 16 * 1024 {
            return Err("git http-backend: no header".into());
        }
        let n = stdout.read(&mut chunk).await.map_err(|e| e.to_string())?;
        if n == 0 {
            return Err("git http-backend: no answer".into());
        }
        buf.extend_from_slice(&chunk[..n]);
    };
    let head = String::from_utf8_lossy(&buf[..end.0]).into_owned();
    let rest = Bytes::copy_from_slice(&buf[end.0 + end.1..]);
    let mut status = StatusCode::OK;
    let mut h = HeaderMap::new();
    for line in head.lines() {
        let Some((k, v)) = line.split_once(':') else {
            continue;
        };
        let (k, v) = (k.trim().to_ascii_lowercase(), v.trim());
        if k == "status" {
            status = v
                .split(' ')
                .next()
                .and_then(|c| c.parse().ok())
                .and_then(|c| StatusCode::from_u16(c).ok())
                .unwrap_or(StatusCode::BAD_GATEWAY);
        } else if matches!(
            k.as_str(),
            "content-type" | "cache-control" | "expires" | "pragma"
        ) && let (Ok(name), Ok(val)) =
            (HeaderName::try_from(k.as_str()), HeaderValue::from_str(v))
        {
            h.insert(name, val);
        }
    }
    let tail = futures_util::stream::unfold(
        (stdout, child, chunk),
        |(mut out, child, mut chunk)| async move {
            match out.read(&mut chunk).await {
                Ok(0) => None,
                Ok(n) => Some((Ok(Bytes::copy_from_slice(&chunk[..n])), (out, child, chunk))),
                Err(e) => Some((Err(e), (out, child, chunk))),
            }
        },
    );
    let first = futures_util::stream::iter((!rest.is_empty()).then_some(Ok(rest)));
    Ok((status, h, first.chain(tail)))
}

/// Serves one request of a Git client from the bare repositories under
/// `root` with [`http_backend`]: the path is `/<repo folder>/...`.
pub async fn serve_bare(root: &Path, req: Request, allow_push: bool) -> Response {
    let path = req.uri().path().to_string();
    let query = req.uri().query().unwrap_or_default().to_string();
    let method = req.method().clone();
    let (headers, body) = split(req);
    match http_backend(root, &path, &method, &query, &headers, body, allow_push).await {
        Ok((s, h, b)) => (s, h, Body::from_stream(b)).into_response(),
        Err(e) => (StatusCode::BAD_GATEWAY, e).into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: &str = "1111111111111111111111111111111111111111";
    const B: &str = "2222222222222222222222222222222222222222";
    const ZERO_ID: &str = "0000000000000000000000000000000000000000";

    fn commands(lines: &[&str], caps: &str) -> Vec<u8> {
        let mut out = Vec::new();
        for (i, l) in lines.iter().enumerate() {
            let line = if i == 0 {
                format!("{l}\0{caps}\n")
            } else {
                format!("{l}\n")
            };
            out.extend(pkt_line(line.as_bytes()));
        }
        out.extend_from_slice(b"0000");
        out.extend_from_slice(b"PACK....");
        out
    }

    fn guard() -> Guard {
        Guard {
            default_branch: "main".into(),
            protected: vec!["release".into()],
        }
    }

    #[test]
    fn the_route_serves_only_smart_http_for_the_runs_repository() {
        let name = "github.com/acme/app";
        let ok = |rest: &str, m: Method, q: Option<&str>| check_path(name, rest, &m, q);
        assert_eq!(
            ok(
                "github.com/acme/app.git/info/refs",
                Method::GET,
                Some("service=git-upload-pack")
            ),
            Ok(Target::RefsFetch)
        );
        assert_eq!(
            ok(
                "github.com/acme/app.git/info/refs",
                Method::GET,
                Some("service=git-receive-pack")
            ),
            Ok(Target::RefsPush)
        );
        assert_eq!(
            ok(
                "github.com/acme/app.git/git-upload-pack",
                Method::POST,
                None
            ),
            Ok(Target::Fetch)
        );
        assert_eq!(
            ok(
                "github.com/acme/app.git/git-receive-pack",
                Method::POST,
                None
            ),
            Ok(Target::Push)
        );
        // The host names are not case sensitive.
        assert!(
            ok(
                "GitHub.com/Acme/App.git/git-upload-pack",
                Method::POST,
                None
            )
            .is_ok()
        );
        for (rest, m, q) in [
            (
                "github.com/acme/other.git/git-upload-pack",
                Method::POST,
                None,
            ),
            (
                "github.com/acme/app/x.git/git-upload-pack",
                Method::POST,
                None,
            ),
            ("github.com/acme/app.git/info/refs", Method::GET, None),
            (
                "github.com/acme/app.git/info/refs",
                Method::GET,
                Some("service=git-upload-archive"),
            ),
            (
                "github.com/acme/app.git/info/refs",
                Method::POST,
                Some("service=git-upload-pack"),
            ),
            ("github.com/acme/app.git/git-upload-pack", Method::GET, None),
            (
                "github.com/acme/app.git/git-upload-pack",
                Method::POST,
                Some("x=1"),
            ),
            ("github.com/acme/app.git/HEAD", Method::GET, None),
            (
                "github.com/acme/app.git/objects/info/packs",
                Method::GET,
                None,
            ),
            (
                "github.com/acme/app.git/info/lfs/objects/batch",
                Method::POST,
                None,
            ),
            (
                "github.com/acme/../acme/app.git/git-upload-pack",
                Method::POST,
                None,
            ),
            (
                "github.com/acme//app.git/git-upload-pack",
                Method::POST,
                None,
            ),
            (
                "github.com/acme/app%2egit/git-upload-pack",
                Method::POST,
                None,
            ),
            (
                "github.com%2facme/app.git/git-upload-pack",
                Method::POST,
                None,
            ),
            (
                "github.com/acme/app.git/../app.git/git-upload-pack",
                Method::POST,
                None,
            ),
            ("github.com/acme/app", Method::GET, None),
            ("", Method::GET, None),
        ] {
            assert!(ok(rest, m.clone(), q).is_err(), "{m} {rest} {q:?}");
        }
    }

    #[test]
    fn an_azure_devops_name_may_be_encoded_only_as_the_run_names_it() {
        let name = "dev.azure.com/acme/Web%20App/app";
        let m = Method::POST;
        assert_eq!(
            check_path(name, &format!("{name}.git/git-upload-pack"), &m, None),
            Ok(Target::Fetch)
        );
        for rest in [
            // Another encoding of the same name, or of another one.
            "dev.azure.com/acme/Web%2520App/app.git/git-upload-pack",
            "dev.azure.com/acme/Web App/app.git/git-upload-pack",
            "dev.azure.com/acme/Web%20App/other.git/git-upload-pack",
            "dev.azure.com/acme/Web%20App/app.git/git%2dupload-pack",
            "dev.azure.com/acme/Web%20App/..%2fapp.git/git-upload-pack",
        ] {
            assert!(check_path(name, rest, &m, None).is_err(), "{rest}");
        }
        // A plain name still takes no encoding.
        assert!(
            check_path(
                "dev.azure.com/acme/web/app",
                "dev.azure.com/acme/w%65b/app.git/git-upload-pack",
                &m,
                None
            )
            .is_err()
        );
    }

    #[test]
    fn a_prefix_policy_protects_every_branch_under_it() {
        let g = Guard {
            default_branch: "main".into(),
            protected: vec!["release/*".into()],
        };
        let one = |b: &str| {
            parse_push(&commands(&[&format!("{A} {B} refs/heads/{b}")], ""))
                .unwrap()
                .unwrap()
        };
        let e = check_push(&one("release/2.0"), "release/2.0", &g).unwrap_err();
        assert!(e.contains("protected"), "{e}");
        assert_eq!(check_push(&one("releases"), "releases", &g), Ok(()));
    }

    #[test]
    fn push_commands_are_read_from_the_pkt_lines() {
        let buf = commands(
            &[&format!("{A} {B} refs/heads/ether/fix-1")],
            "report-status side-band-64k agent=git/2.47",
        );
        let h = parse_push(&buf).unwrap().unwrap();
        assert_eq!(h.updates.len(), 1);
        assert_eq!(h.updates[0].name, "refs/heads/ether/fix-1");
        assert_eq!(h.updates[0].old, A);
        assert!(h.has("report-status") && h.has("side-band-64k"));
        assert_eq!(&buf[h.len..], b"PACK....");
        // Not all there yet.
        assert_eq!(parse_push(&buf[..10]).unwrap(), None);
        assert_eq!(parse_push(&buf[..h.len - 1]).unwrap(), None);
        // A shallow line first.
        let mut s = pkt_line(format!("shallow {A}").as_bytes());
        s.extend(commands(
            &[&format!("{A} {B} refs/heads/x")],
            "report-status",
        ));
        assert_eq!(parse_push(&s).unwrap().unwrap().updates.len(), 1);
        // A signed push and junk are refused.
        let cert = [pkt_line(b"push-cert\0report-status\n"), b"0000".to_vec()].concat();
        assert!(parse_push(&cert).is_err());
        assert!(parse_push(b"zzzz").is_err());
        assert!(parse_push(&[pkt_line(b"only-one-part\n"), b"0000".to_vec()].concat()).is_err());
    }

    #[test]
    fn a_push_may_update_only_the_run_branch() {
        let branch = "ether/fix-1";
        let one = |name: &str, old: &str, new: &str, caps: &str| {
            parse_push(&commands(&[&format!("{old} {new} {name}")], caps))
                .unwrap()
                .unwrap()
        };
        let g = guard();
        assert_eq!(
            check_push(
                &one("refs/heads/ether/fix-1", A, B, "report-status"),
                branch,
                &g
            ),
            Ok(())
        );
        // A new branch (old all zeros) and a forced update are both fine.
        assert_eq!(
            check_push(&one("refs/heads/ether/fix-1", ZERO_ID, B, ""), branch, &g),
            Ok(())
        );
        for (h, want) in [
            (one("refs/heads/main", A, B, ""), "only its run branch"),
            (one("refs/heads/other", A, B, ""), "only its run branch"),
            (one("refs/tags/v1", ZERO_ID, B, ""), "tags"),
            (
                one("refs/heads/ether/fix-1", A, ZERO_ID, "delete-refs"),
                "delete",
            ),
            (
                one("refs/heads/ether/fix-1", A, B, "report-status push-options"),
                "push options",
            ),
            (one("refs/pull/1/head", A, B, ""), "only its run branch"),
        ] {
            let e = check_push(&h, branch, &g).expect_err(want);
            assert!(e.contains(want), "{e}");
        }
        let two = parse_push(&commands(
            &[
                &format!("{A} {B} refs/heads/ether/fix-1"),
                &format!("{A} {B} refs/heads/x"),
            ],
            "",
        ))
        .unwrap()
        .unwrap();
        assert!(
            check_push(&two, branch, &g)
                .unwrap_err()
                .contains("one ref")
        );
        let none = parse_push(b"0000").unwrap().unwrap();
        assert!(check_push(&none, branch, &g).is_err());
        // A run branch named like the default or a protected branch.
        let e = check_push(&one("refs/heads/main", A, B, ""), "main", &g).unwrap_err();
        assert!(e.contains("default branch"), "{e}");
        let e = check_push(&one("refs/heads/release", A, B, ""), "release", &g).unwrap_err();
        assert!(e.contains("protected"), "{e}");
    }

    #[test]
    fn a_refusal_is_a_report_that_git_shows() {
        let h = parse_push(&commands(
            &[&format!("{A} {B} refs/heads/main")],
            "report-status side-band-64k",
        ))
        .unwrap()
        .unwrap();
        let r = refusal_report(&h, "a run may push only its run branch x");
        assert_eq!(
            read_report(&r, true),
            vec![
                "unpack ok",
                "ng refs/heads/main a run may push only its run branch x"
            ]
        );
        let plain = parse_push(&commands(
            &[&format!("{A} {B} refs/heads/main")],
            "report-status",
        ))
        .unwrap()
        .unwrap();
        let r = refusal_report(&plain, "no");
        assert_eq!(
            read_report(&r, false),
            vec!["unpack ok", "ng refs/heads/main no"]
        );
    }

    #[test]
    fn calls_over_the_open_limit_are_refused_and_freed_at_their_end() {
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
            limits: GitLimits {
                max_open: 2,
                ..GitLimits::default()
            },
            mirror: None,
        };
        let st = Arc::new(GitState::new(route, 0, None));
        let a = admit(&st, Target::Fetch).ok().unwrap();
        let b = admit(&st, Target::Fetch).ok().unwrap();
        let r = admit(&st, Target::Fetch).err().unwrap();
        assert_eq!(r.status(), StatusCode::TOO_MANY_REQUESTS);
        drop(a);
        let c = admit(&st, Target::Fetch).ok().unwrap();
        assert_eq!((b.seq, c.seq), (2, 3));
    }

    #[test]
    fn limits_only_narrow() {
        let d = GitLimits::default();
        let low = GitLimits {
            max_push_bytes: 1,
            max_fetch_bytes: 2,
            max_open: 1,
        };
        assert_eq!(d.narrow(Some(low)), low);
        let high = GitLimits {
            max_push_bytes: u64::MAX,
            max_fetch_bytes: u64::MAX,
            max_open: 100,
        };
        assert_eq!(d.narrow(Some(high)), d);
        assert_eq!(d.narrow(None), d);
    }

    #[test]
    fn mirror_names_are_safe_and_distinct() {
        let a = mirror_name("github.com/acme/app");
        assert!(
            a.starts_with("github_com_acme_app-") && a.ends_with(".git"),
            "{a}"
        );
        assert_ne!(a, mirror_name("github.com/acme_app"));
        assert_eq!(
            a,
            mirror_name("GitHub.com/acme/app").replace("GitHub", "github")
        );
    }
}
