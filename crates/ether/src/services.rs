//! The services VM of a sandbox: a Docker engine for its agent, in a VM of
//! its own next to the sandbox (docs/architecture.md, "Docker for an
//! agent").
//!
//! - **It starts at the first use.** The runner dials `GET /docker` on the
//!   sandbox listener with its runner token. If the sandbox has no services
//!   VM, the node makes one ([`Site::ready`]); a thread that never uses
//!   Docker never has one.
//! - **It lives with its sandbox.** [`crate::sandbox::LocalGroup`] suspends,
//!   wakes and removes the two together, and the sweep gives it the verdict
//!   of its sandbox.
//! - **Neither VM takes a connection.** The services VM dials `GET /services`
//!   and keeps that line open. For each connection of the sandbox the node
//!   writes an ID on the line, the services VM dials
//!   `/services/stream/<id>`, and the node joins the two. One WebSocket is
//!   one byte stream (`runner/src/stream.ts`), so a slow reader makes only
//!   its own writer wait.
//! - **It has no rights.** Its egress is this listener and the package hosts
//!   of the run, with an egress key of its own that opens nothing else: no
//!   Git, no model. The key is good while the run is live.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, OnceLock, Weak};
use std::time::Duration;

use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path as UrlPath, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use futures_util::{SinkExt, StreamExt};
use tokio::process::Command;
use tokio::sync::{Notify, mpsc, oneshot};

use crate::app::App;
use crate::remote::{Layer, RemoteSpec, Trust};
use crate::runner_token::{Bad, Claims};
use crate::sandbox::egress::Secret;
use crate::sandbox::{
    self, DISK_GB, DataDisk, LABEL_IDENTITY, LABEL_SERVES, SandboxGroup, SandboxRef, SandboxSpec,
    SandboxState,
};

/// Where CI pushes the image of the services VM.
pub const REPOSITORY: &str = "ghcr.io/nquandt/ether-services";
/// How long the engine gets to start and to dial the node.
const LINE_WAIT: Duration = Duration::from_secs(90);
/// How long the services VM gets to dial for one connection.
const STREAM_WAIT: Duration = Duration::from_secs(15);
/// The connections of one sandbox to its services VM at one time.
const STREAMS_MAX: usize = 256;
/// The largest message: the two programs send 64 KiB.
const MESSAGE_MAX: usize = 1024 * 1024;
const ENGINE: &str = "28.5.2";

/// The files that the image is made of, by their path in the repository.
const FILES: &[(&str, &str)] = &[
    (
        "runner/package.json",
        include_str!("../../../runner/package.json"),
    ),
    (
        "runner/src/stream.ts",
        include_str!("../../../runner/src/stream.ts"),
    ),
    (
        "runner/src/gate.ts",
        include_str!("../../../runner/src/gate.ts"),
    ),
    (
        "runner/src/names.ts",
        include_str!("../../../runner/src/names.ts"),
    ),
    (
        "services/Dockerfile",
        include_str!("../../../services/Dockerfile"),
    ),
    (
        "services/package.json",
        include_str!("../../../services/package.json"),
    ),
    ("services/runc", include_str!("../../../services/runc")),
    (
        "services/src/broker.ts",
        include_str!("../../../services/src/broker.ts"),
    ),
    (
        "services/src/engine.ts",
        include_str!("../../../services/src/engine.ts"),
    ),
    (
        "services/src/link.ts",
        include_str!("../../../services/src/link.ts"),
    ),
    (
        "services/src/main.ts",
        include_str!("../../../services/src/main.ts"),
    ),
];

/// The full name of this program's services image: the tag is made of the
/// content, as for the sandbox image ([`crate::sandbox_image`]).
pub fn image() -> &'static str {
    static NAME: OnceLock<String> = OnceLock::new();
    NAME.get_or_init(|| {
        format!(
            "{REPOSITORY}:docker-{ENGINE}-r{}",
            crate::sandbox_image::content_id(FILES)
        )
    })
}

/// Gets the image into microsandbox if it is not there: pulled, or, for a
/// version that is not released, built with Docker.
pub async fn get_image(tmp: &Path, msb_home: Option<&Path>) -> Result<(), String> {
    let name = image();
    let msb = || crate::harness::msb_command(msb_home);
    let out = msb()
        .args(["image", "ls"])
        .stdin(Stdio::null())
        .output()
        .await
        .map_err(|e| e.to_string())?;
    if String::from_utf8_lossy(&out.stdout)
        .split_whitespace()
        .any(|w| w == name)
    {
        return Ok(());
    }
    crate::log_line(&format!("getting the services image {name}"));
    let ok = |s: std::io::Result<std::process::ExitStatus>| s.is_ok_and(|s| s.success());
    if ok(quiet(msb().args(["pull", name])).status().await) {
        return Ok(());
    }
    for (path, text) in FILES {
        let p = tmp.join(path);
        if let Some(dir) = p.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        std::fs::write(p, text.replace("\r\n", "\n")).map_err(|e| e.to_string())?;
    }
    let mut build = Command::new("docker");
    build
        .args(["build", "-q", "-t", name, "-f"])
        .arg(tmp.join("services/Dockerfile"))
        .arg(tmp);
    if !ok(quiet(&mut build).status().await) {
        return Err(format!(
            "the image {name} could not be pulled, and Docker could not build it here"
        ));
    }
    crate::harness::docker_to_msb(name, tmp, msb_home).await
}

fn quiet(c: &mut Command) -> &mut Command {
    c.stdin(Stdio::null()).stdout(Stdio::null())
}

/// The sandboxes that may use Docker now, by name: those of the live runs
/// of this node.
static SITES: LazyLock<Mutex<HashMap<String, Arc<Site>>>> = LazyLock::new(Default::default);
/// The open lines, by the name of the services VM.
static LINES: LazyLock<Mutex<HashMap<String, Line>>> = LazyLock::new(Default::default);
/// A line was opened.
static OPENED: LazyLock<Notify> = LazyLock::new(Notify::new);
/// Connections that wait for the services VM to dial, by ID.
static WAITING: LazyLock<Mutex<HashMap<String, Waiting>>> = LazyLock::new(Default::default);
/// Who makes, wakes or removes a services VM now, by its name.
static TURNS: LazyLock<Mutex<HashMap<String, Weak<tokio::sync::Mutex<()>>>>> =
    LazyLock::new(Default::default);

#[derive(Clone)]
struct Line {
    id: u64,
    tx: mpsc::Sender<String>,
}

struct Waiting {
    vm: String,
    tx: oneshot::Sender<WebSocket>,
}

/// A number that no other line or connection of this process has.
fn next_id() -> u64 {
    static N: AtomicU64 = AtomicU64::new(1);
    N.fetch_add(1, Ordering::Relaxed)
}

/// What the node needs to give one sandbox its services VM.
pub struct Site {
    group: Arc<dyn SandboxGroup>,
    vm: SandboxRef,
    /// The create of the VM, but its egress.
    spec: SandboxSpec,
    layer: Layer,
    claims: Claims,
    key: Secret,
    /// Whether the VM has this run's egress key.
    bound: tokio::sync::Mutex<bool>,
    streams: Arc<tokio::sync::Semaphore>,
    /// The run ended, or its sandbox goes away.
    closed: AtomicBool,
    /// This VM's lock of [`TURNS`]: a start that was slow and the next run
    /// must not act on it at the same time.
    turn: Arc<tokio::sync::Mutex<()>>,
}

fn turn_of(vm: &str) -> Arc<tokio::sync::Mutex<()>> {
    let mut all = TURNS.lock().expect("lock");
    if let Some(t) = all.get(vm).and_then(Weak::upgrade) {
        return t;
    }
    all.retain(|_, t| t.strong_count() > 0);
    let t = Arc::new(tokio::sync::Mutex::new(()));
    all.insert(vm.into(), Arc::downgrade(&t));
    t
}

/// Lets a sandbox use Docker until its drop.
pub struct Open(Arc<Site>);

impl Drop for Open {
    fn drop(&mut self) {
        self.0.closed.store(true, Ordering::SeqCst);
        let mut sites = SITES.lock().expect("lock");
        let name = &self.0.spec.labels[LABEL_SERVES];
        if sites.get(name).is_some_and(|s| Arc::ptr_eq(s, &self.0)) {
            sites.remove(name);
        }
    }
}

/// [`open`] with the egress layer that `spec` names.
pub fn open_for(spec: &RemoteSpec, sb: &SandboxRef) -> Option<Open> {
    open(spec, &Layer::of(spec), sb)
}

/// A path of the node that joins a sandbox and its services VM.
pub fn is_own(path: &str) -> bool {
    path == "/docker" || path == "/services" || path.starts_with("/services/")
}

/// Whether the sandbox of `spec` can have Docker: the project has it on, and
/// the kind has a services VM. Without the egress layer there are no package
/// hosts: an engine that can get no image is of no use.
pub fn has(spec: &RemoteSpec) -> bool {
    spec.docker.is_some() && spec.egress.is_some() && spec.group.has_services(spec.kind)
}

/// Lets the sandbox `sb` of a live run use Docker. None where it has none
/// ([`has`]).
pub fn open(spec: &RemoteSpec, layer: &Layer, sb: &SandboxRef) -> Option<Open> {
    if !has(spec) {
        return None;
    }
    let vm = sandbox::services_of(sb)?;
    let (egress, size) = (spec.egress.as_ref()?, spec.docker?);
    let origin = spec.adopt.as_ref().and_then(|a| a.origin.as_deref());
    let run = origin.unwrap_or(&spec.run);
    let since = spec.adopt.as_ref().map_or(spec.epoch, |a| a.since);
    let mut labels = sandbox::labels(
        &spec.deployment,
        &spec.space,
        run,
        since,
        &spec.node,
        spec.kind,
    );
    labels.insert(LABEL_IDENTITY.into(), spec.identity.clone());
    labels.insert(LABEL_SERVES.into(), sb.name.clone());
    let mut env = BTreeMap::from([("ETHER_SERVICES_URL".to_string(), spec.listener.url())]);
    match &egress.trust {
        Trust::Pem(pem) => env.insert("ETHER_EGRESS_CA".into(), crate::egress_gw::ca_env(pem)),
        Trust::File(f) => env.insert("ETHER_EGRESS_CA_FILE".into(), f.clone()),
    };
    let key = Secret::new(crate::egress_gw::new_key());
    if !crate::gateway::bind_services(&spec.gateway_token, key.expose(), &vm.name, &sb.name) {
        eprintln!("[{}] the run token is not live: no Docker", vm.name);
        return None;
    }
    let site = Arc::new(Site {
        group: spec.group.clone(),
        spec: SandboxSpec {
            name: vm.name.clone(),
            image: image().into(),
            labels,
            size,
            egress: Default::default(),
            env,
            command: Vec::new(),
            reference: None,
            data_disk: Some(DataDisk {
                path: "/var/lib/docker",
                gib: DISK_GB,
            }),
        },
        layer: layer.clone(),
        claims: Claims {
            d: spec.deployment.clone(),
            s: spec.space.clone(),
            r: run.into(),
            b: vm.name.clone(),
            e: since,
            x: 0,
        },
        turn: turn_of(&vm.name),
        closed: AtomicBool::new(false),
        vm,
        key,
        bound: Default::default(),
        streams: Arc::new(tokio::sync::Semaphore::new(STREAMS_MAX)),
    });
    SITES
        .lock()
        .expect("lock")
        .insert(sb.name.clone(), site.clone());
    Some(Open(site))
}

impl Site {
    /// Makes or wakes the services VM, and comes back when its engine can
    /// take a connection.
    async fn ready(&self, app: &App) -> Result<Line, String> {
        let mut bound = self.bound.lock().await;
        if *bound && let Some(l) = line(&self.vm.name) {
            return Ok(l);
        }
        let start = tokio::time::Instant::now();
        let turn = self.turn.lock().await;
        self.is_open()?;
        let c = &self.claims;
        let token = crate::runner_token::issue(app, &c.d, &c.s, &c.r, &c.b, c.e)
            .await
            .map_err(|e| format!("no token for it: {e}"))?;
        let egress = self.layer.for_services(token, &self.key);
        let is = |e: sandbox::GroupError| format!("the sandbox group: {e}");
        let state = self.group.inspect(&self.vm).await.map_err(is)?;
        let there = state.is_some();
        // An error: it is of no use any more, or its engine ended. Its
        // containers are gone too.
        let kept = async {
            match state.map(|i| i.state) {
                Some(SandboxState::Suspended) => self.group.resume(&self.vm).await?,
                Some(SandboxState::Stopped) | None => return Err(sandbox::GroupError::Gone),
                Some(_) => {}
            }
            self.group.set_egress(&self.vm, &egress).await
        };
        let made = kept.await.is_err();
        if made {
            if there {
                self.group.destroy(&self.vm).await.map_err(is)?;
            }
            let tmp = app.data_dir.join("services-build");
            self.group
                .services_image(self.vm.kind, &tmp)
                .await
                .map_err(is)?;
            // The image can take minutes.
            self.is_open()?;
            let spec = SandboxSpec {
                egress,
                ..self.spec.clone()
            };
            self.group.create(&spec).await.map_err(is)?;
        }
        // The sandbox sleeps or is gone, and nobody saw this VM then: it
        // must not go on alone.
        if let Err(e) = self.is_open() {
            match made {
                true => self.group.destroy(&self.vm).await.map_err(is)?,
                false => self.group.stop(&self.vm).await.map_err(is)?,
            }
            return Err(e);
        }
        drop(turn);
        *bound = true;
        let l = tokio::time::timeout(LINE_WAIT, async {
            loop {
                let opened = OPENED.notified();
                tokio::pin!(opened);
                opened.as_mut().enable();
                if let Some(l) = line(&self.vm.name) {
                    return l;
                }
                opened.await;
            }
        })
        .await
        .map_err(|_| "its Docker engine did not answer in time".to_string())?;
        crate::log_line(&format!(
            "[{}] the services VM is ready in {} ms ({})",
            self.vm.name,
            start.elapsed().as_millis(),
            if made { "new" } else { "it was there" }
        ));
        Ok(l)
    }

    fn is_open(&self) -> Result<(), String> {
        match self.closed.load(Ordering::SeqCst) {
            true => Err("the run of this sandbox ended".into()),
            false => Ok(()),
        }
    }

    /// One connection to the engine.
    async fn connect(&self, app: &App) -> Result<WebSocket, String> {
        let l = self.ready(app).await?;
        let id = format!("{}-{}", next_id(), crate::app::random_hex(8));
        let (tx, rx) = oneshot::channel();
        WAITING.lock().expect("lock").insert(
            id.clone(),
            Waiting {
                vm: self.vm.name.clone(),
                tx,
            },
        );
        // A line with no room: nobody reads it.
        let sent =
            l.tx.try_send(format!("{}\n", serde_json::json!({ "open": id })));
        let got = match sent {
            Ok(()) => tokio::time::timeout(STREAM_WAIT, rx).await.ok(),
            Err(_) => None,
        };
        WAITING.lock().expect("lock").remove(&id);
        match got {
            Some(Ok(ws)) => Ok(ws),
            _ => {
                // Nobody is at the other end of this line. The next
                // connection looks at the VM again.
                forget(&self.vm.name, l.id);
                Err("it did not open the connection".into())
            }
        }
    }
}

fn line(vm: &str) -> Option<Line> {
    LINES
        .lock()
        .expect("lock")
        .get(vm)
        .filter(|l| !l.tx.is_closed())
        .cloned()
}

/// The claims of the caller's token.
async fn caller(app: &App, headers: &HeaderMap) -> Result<Claims, (StatusCode, String)> {
    let token = headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .ok_or((StatusCode::UNAUTHORIZED, "no token\n".to_string()))?;
    crate::runner_token::check(app, &app.deployment_id, token)
        .await
        .map_err(|e| match e {
            Bad::Unavailable => (
                StatusCode::SERVICE_UNAVAILABLE,
                "the runner key cannot be read now\n".into(),
            ),
            e => {
                eprintln!("services: a token refused: {e:?}");
                (StatusCode::UNAUTHORIZED, "unknown token\n".into())
            }
        })
}

/// The caller, which must be a services VM.
async fn caller_vm(app: &App, headers: &HeaderMap) -> Result<String, (StatusCode, String)> {
    let c = caller(app, headers).await?;
    match sandbox::is_services(&c.b) {
        true => Ok(c.b),
        false => Err((StatusCode::FORBIDDEN, "not a services VM\n".into())),
    }
}

fn sized(ws: WebSocketUpgrade) -> WebSocketUpgrade {
    ws.max_message_size(MESSAGE_MAX).max_frame_size(MESSAGE_MAX)
}

/// `GET /docker`: a connection of a sandbox to its Docker engine. Every
/// failure before the upgrade is an HTTP answer with the reason, which the
/// runner gives to the Docker client.
pub async fn docker(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    let c = match caller(&app, &headers).await {
        Ok(c) => c,
        Err(e) => return e.into_response(),
    };
    let site = SITES.lock().expect("lock").get(&c.b).cloned();
    let Some(site) = site else {
        return (
            StatusCode::CONFLICT,
            "Docker is not available in this sandbox now\n",
        )
            .into_response();
    };
    let Ok(one) = site.streams.clone().try_acquire_owned() else {
        return (
            StatusCode::TOO_MANY_REQUESTS,
            "too many connections to the Docker engine\n",
        )
            .into_response();
    };
    // In a task of its own: a client that goes away must not leave a VM that
    // is half made, or an entry of a connection that nobody waits for.
    let (at, to) = (site.clone(), app.clone());
    let work = tokio::spawn(async move { (at.connect(&to).await, one) });
    let (got, one) = match work.await {
        Ok(r) => r,
        Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, format!("{e}\n")).into_response(),
    };
    match got {
        Ok(vm) => sized(ws).on_upgrade(move |sb| async move {
            let _one = one;
            join(sb, vm).await;
        }),
        Err(e) => {
            crate::log_line(&format!("[{}] {e}", site.vm.name));
            (
                StatusCode::BAD_GATEWAY,
                format!("the services VM of this sandbox: {e}\n"),
            )
                .into_response()
        }
    }
}

/// `GET /services`: the line of a services VM.
pub async fn services(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    let vm = match caller_vm(&app, &headers).await {
        Ok(vm) => vm,
        Err(e) => return e.into_response(),
    };
    sized(ws).on_upgrade(move |socket| hold(vm, socket))
}

async fn hold(vm: String, mut socket: WebSocket) {
    let (tx, mut rx) = mpsc::channel(STREAMS_MAX);
    let id = next_id();
    // A newer line replaces an older one, whose connection broke.
    LINES
        .lock()
        .expect("lock")
        .insert(vm.clone(), Line { id, tx });
    OPENED.notify_waiters();
    loop {
        tokio::select! {
            m = socket.recv() => match m {
                Some(Ok(Message::Close(_)) | Err(_)) | None => break,
                Some(Ok(_)) => {}
            },
            t = rx.recv() => match t {
                Some(t) => {
                    // A VM that does not read must not hold the node.
                    let sent = socket.send(Message::Binary(t.into()));
                    if !matches!(tokio::time::timeout(STREAM_WAIT, sent).await, Ok(Ok(()))) {
                        break;
                    }
                }
                None => break,
            },
        }
    }
    forget(&vm, id);
}

/// Drops the line `id` of a services VM, which closes it, if no newer one
/// took its place.
fn forget(vm: &str, id: u64) {
    let mut lines = LINES.lock().expect("lock");
    if lines.get(vm).is_some_and(|l| l.id == id) {
        lines.remove(vm);
    }
}

/// `GET /services/stream/{id}`: the services VM's end of one connection.
pub async fn stream(
    State(app): State<Arc<App>>,
    UrlPath(id): UrlPath<String>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    let vm = match caller_vm(&app, &headers).await {
        Ok(vm) => vm,
        Err(e) => return e.into_response(),
    };
    let waiting = {
        let mut all = WAITING.lock().expect("lock");
        match all.get(&id).is_some_and(|w| w.vm == vm) {
            true => all.remove(&id),
            false => None,
        }
    };
    let Some(w) = waiting else {
        return (StatusCode::NOT_FOUND, "nobody waits for this connection\n").into_response();
    };
    sized(ws).on_upgrade(move |socket| async move {
        let _ = w.tx.send(socket);
    })
}

/// Carries the messages of two connections, each way on its own, until both
/// halves ended or one connection broke.
async fn join(a: WebSocket, b: WebSocket) {
    let (a_tx, a_rx) = a.split();
    let (b_tx, b_rx) = b.split();
    // An error drops both connections, which is how each end hears of it.
    if let Ok((mut b_tx, mut a_tx)) = tokio::try_join!(pump(a_rx, b_tx), pump(b_rx, a_tx)) {
        let close = || {
            Message::Close(Some(CloseFrame {
                code: 1000,
                reason: "".into(),
            }))
        };
        let _ = tokio::join!(a_tx.send(close()), b_tx.send(close()));
    }
}

type Tx = futures_util::stream::SplitSink<WebSocket, Message>;
type Rx = futures_util::stream::SplitStream<WebSocket>;

/// One way: up to the text message that ends the half.
async fn pump(mut from: Rx, mut to: Tx) -> Result<Tx, ()> {
    while let Some(Ok(m)) = from.next().await {
        match m {
            Message::Binary(_) => to.send(m).await.map_err(drop)?,
            Message::Text(_) => {
                to.send(m).await.map_err(drop)?;
                return Ok(to);
            }
            Message::Ping(_) | Message::Pong(_) => {}
            Message::Close(_) => return Err(()),
        }
    }
    Err(())
}
