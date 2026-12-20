//! A running node: the mesh, one leader lease per configured space, and the
//! local socket.

use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ether_bucket::Bucket;
use ether_lease::{Elector, ElectorConfig, Role, SystemClock};
use ether_mesh::{Mesh, MeshConfig, Network, Ticket};
use ether_trust::{Membership, Removal, Wall};
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tokio::time::Instant;

use crate::Error;
use crate::app::App;
use crate::config::{NetworkKind, NodeConfig};
use crate::harness::SandboxKind;
use crate::local::{
    LeaseStatus, LocalInfo, LocalRequest, LocalResponse, PeerStatus, Status, serve_one, socket_name,
};
use crate::model::DEPLOYMENT;
use crate::runner::Runner;
use crate::spaces::{Forwarded, SHIP_EVERY, SNAPSHOT_EVERY, Spaces};
use crate::types::Person;

struct Inner {
    mesh: Arc<Mesh>,
    spaces: Arc<Spaces>,
    app: Arc<App>,
    leased: Mutex<BTreeSet<String>>,
    leases: Mutex<Vec<JoinHandle<()>>>,
    referee: Bucket,
    elector: ElectorConfig,
    stopped: watch::Receiver<bool>,
}

pub struct Node {
    inner: Arc<Inner>,
    dir: PathBuf,
    stop: watch::Sender<bool>,
    tasks: Vec<JoinHandle<()>>,
    /// The runner stops first, so its runs hand over while this node still
    /// leads their spaces.
    runner_stop: watch::Sender<bool>,
    runner: JoinHandle<()>,
    server: JoinHandle<()>,
    /// The HTTP server (the web app and the API).
    http_task: JoinHandle<()>,
    http: std::net::SocketAddr,
    /// The bounds of a stop (see [`Node::stop`]).
    stop_runs: Duration,
    stop_drain: Duration,
    /// The lock on `node.lock` in the data folder: one node per data folder.
    /// The OS releases it when the process ends, also after a crash.
    _lock: fs::File,
}

impl Node {
    /// Starts the node in `dir`. Each lease takes its first turn before this
    /// returns, so the status shows a role at once.
    pub async fn start(
        dir: &Path,
        cfg: &NodeConfig,
        member: Option<Membership>,
        wall: impl Wall,
    ) -> Result<Self, Error> {
        let lock = lock_data_dir(dir)?;
        let network = match cfg.network {
            NetworkKind::Public => Network::Public,
            NetworkKind::Direct => Network::Direct,
        };
        let mesh_cfg = MeshConfig {
            data_dir: dir.to_path_buf(),
            network,
        };
        let mesh = Arc::new(Mesh::start(mesh_cfg, member, wall).await?);
        if let Some(s) = cfg.spaces.iter().find(|s| !mesh.allows(s)) {
            mesh.shutdown().await;
            return Err(format!(
                "the certificate of {} does not allow space {s}",
                mesh.name()
            )
            .into());
        }
        let bucket = cfg.bucket().open()?;
        let referee = cfg.referee.open()?;
        let spaces = Spaces::new(mesh.clone(), bucket, dir.join("spaces"));
        mesh.set_app(Arc::new(Forwarded(spaces.clone())));

        let listener = tokio::net::TcpListener::bind(&cfg.http).await?;
        let http = listener.local_addr()?;
        let base_url = match &cfg.base_url {
            Some(u) => u.clone(),
            None => format!("http://{}", http).replace("0.0.0.0", "localhost"),
        };
        let web_dir = cfg
            .web
            .clone()
            .or_else(find_web)
            .filter(|d| d.join("index.html").exists());
        let (stop, stopped) = watch::channel(false);
        let app = Arc::new(App {
            spaces: spaces.clone(),
            node_id: mesh.id().to_string(),
            node_name: mesh.name().to_string(),
            data_dir: dir.to_path_buf(),
            base_url,
            slots: cfg.slots,
            web_dir,
            version: env!("CARGO_PKG_VERSION"),
            running: Default::default(),
            git_hosts: cfg.git_hosts.clone(),
            copilot: crate::copilot::Copilot::new(cfg.copilot_hosts.clone()),
            clock: crate::app::wall_clock(),
            stopped: stopped.clone(),
            updater: crate::update::Updater::new(
                cfg.update_program
                    .clone()
                    .or_else(crate::update::program_dir),
                crate::update::supervisor(),
                cfg.update_seed.clone(),
                crate::app::now_ms(),
            ),
        });

        let inner = Arc::new(Inner {
            mesh: mesh.clone(),
            spaces: spaces.clone(),
            app: app.clone(),
            leased: Mutex::new(BTreeSet::new()),
            leases: Mutex::new(Vec::new()),
            referee,
            elector: ElectorConfig {
                ttl: Duration::from_millis(cfg.space_lease_ms),
                grace: Duration::from_millis(cfg.space_lease_ms / 5),
            },
            stopped: stopped.clone(),
        });
        // Every member serves the deployment space.
        inner.lease(DEPLOYMENT.to_string()).await?;
        for space in &cfg.spaces {
            inner.lease(space.clone()).await?;
        }

        let mut tasks = Vec::new();
        // Ship the led spaces to the bucket.
        {
            let (spaces, mut stopped) = (spaces.clone(), stopped.clone());
            tasks.push(tokio::spawn(async move {
                let mut timer = tokio::time::interval(SHIP_EVERY);
                let mut n: u32 = 0;
                loop {
                    tokio::select! {
                        _ = timer.tick() => {
                            n = n.wrapping_add(1);
                            spaces.ship_all(n.is_multiple_of(SNAPSHOT_EVERY)).await;
                        }
                        _ = stopped.changed() => {
                            spaces.ship_all(false).await;
                            return;
                        }
                    }
                }
            }));
        }
        // Take part in the lease of each personal space that the certificate
        // allows: at once when a request wants one, and from the people list.
        {
            let (tx, mut wanted) = tokio::sync::mpsc::unbounded_channel();
            spaces.on_want(tx);
            let (inner, mut stopped) = (inner.clone(), stopped.clone());
            tasks.push(tokio::spawn(async move {
                let mut timer = tokio::time::interval(Duration::from_secs(3));
                loop {
                    tokio::select! {
                        Some(space) = wanted.recv() => {
                            if let Err(e) = inner.lease(space.clone()).await {
                                eprintln!("{space}: lease failed: {e}");
                            }
                        }
                        _ = timer.tick() => {
                            let Ok(people) = inner.spaces.list::<Person>(DEPLOYMENT, None).await else { continue };
                            for p in people {
                                if inner.mesh.allows(&p.space) {
                                    let _ = inner.lease(p.space).await;
                                }
                            }
                        }
                        _ = stopped.changed() => return,
                    }
                }
            }));
        }
        // The runner.
        let (runner_stop, runner) = {
            let gateway = match cfg.sandbox {
                SandboxKind::Docker => format!("http://host.docker.internal:{}", http.port()),
                SandboxKind::Microsandbox => {
                    format!("http://host.microsandbox.internal:{}", http.port())
                }
                SandboxKind::Host => format!("http://127.0.0.1:{}", http.port()),
            };
            let runner = Arc::new(Runner {
                app: app.clone(),
                sandbox: cfg.sandbox,
                gateway,
                run_lease: Duration::from_millis(cfg.run_lease_ms),
                scheduler: cfg.scheduler,
                pr_poll: Duration::from_millis(cfg.pr_poll_ms),
                msb_home: cfg.msb_home.clone(),
            });
            let (tx, rx) = watch::channel(false);
            (tx, runner.spawn(rx))
        };
        // The web app and the API. The graceful shutdown waits for every open
        // connection; the event stream ends on `stopped`, and the stop aborts
        // what is still open after its drain bound.
        let http_task = {
            let router = crate::api::service(app.clone());
            let mut stopped = stopped.clone();
            tokio::spawn(async move {
                let res = axum::serve(listener, router)
                    .with_graceful_shutdown(async move {
                        let _ = stopped.wait_for(|s| *s).await;
                    })
                    .await;
                if let Err(e) = res {
                    eprintln!("http: {e}");
                }
            })
        };

        // Self-update: a turn each minute, at once on "Check now" or
        // "Update now" on this node. The node counts as healthy (an update
        // is confirmed) once the whole start has worked.
        let (ready, started) = tokio::sync::oneshot::channel::<()>();
        {
            let (app, mut stopped) = (app.clone(), stopped.clone());
            tasks.push(tokio::spawn(async move {
                if started.await.is_err() {
                    return;
                }
                app.updater.healthy(&app).await;
                let mut timer = tokio::time::interval(Duration::from_secs(60));
                loop {
                    tokio::select! {
                        _ = timer.tick() => {}
                        _ = app.updater.wake.notified() => {}
                        _ = stopped.changed() => return,
                    }
                    app.updater.tick(&app, crate::app::now_ms()).await;
                }
            }));
        }

        let token = new_token();
        write_private(&dir.join("local.token"), token.as_bytes())?;
        let socket = socket_name(dir, &inner.mesh.id().to_string());
        let server = serve(&socket, token, inner.clone(), stopped)?;
        let info = serde_json::to_vec(&LocalInfo { socket })?;
        fs::write(dir.join("local.json"), info)?;
        let _ = ready.send(());
        Ok(Node {
            inner,
            dir: dir.to_path_buf(),
            stop,
            tasks,
            runner_stop,
            runner,
            server,
            http_task,
            http,
            stop_runs: Duration::from_millis(cfg.stop_runs_ms),
            stop_drain: Duration::from_millis(cfg.stop_drain_ms),
            _lock: lock,
        })
    }

    pub fn mesh(&self) -> &Mesh {
        &self.inner.mesh
    }

    pub fn app(&self) -> &Arc<App> {
        &self.inner.app
    }

    /// Resolves when the node has put a new version in place and should
    /// exit, so that its service manager starts the new program.
    pub async fn restart_requested(&self) {
        let mut rx = self.inner.app.updater.restart_requested();
        let _ = rx.wait_for(|r| *r).await;
    }

    /// The address of the web app and the API.
    pub fn http(&self) -> std::net::SocketAddr {
        self.http
    }

    /// Hands the runs over, releases the leases, closes the socket and stops
    /// the mesh. Each phase is bounded, so a stop always ends, within
    /// [`NodeConfig::stop_bound`]:
    ///
    /// 1. The runs hand over, for up to `stop_runs_ms`. A run that has not
    ///    handed over by then is left as it is (its sandbox is stopped):
    ///    another node, or this one after a restart, resumes it when its lease
    ///    expires.
    /// 2. The HTTP server drains, the led spaces ship, the leases are
    ///    released and the local socket closes, together, for up to
    ///    `stop_drain_ms`. What is still open then is aborted.
    /// 3. The mesh shuts down, for up to `stop_drain_ms`.
    pub async fn stop(self) {
        let _ = self.runner_stop.send(true);
        finish(
            "the hand-over of the runs",
            self.runner,
            Instant::now() + self.stop_runs,
        )
        .await;

        let _ = self.stop.send(true);
        let deadline = Instant::now() + self.stop_drain;
        finish("the HTTP server", self.http_task, deadline).await;
        for t in self.tasks {
            finish("a background task", t, deadline).await;
        }
        let leases = std::mem::take(&mut *self.inner.leases.lock().expect("lock"));
        for l in leases {
            finish("the release of a lease", l, deadline).await;
        }
        finish("the local socket", self.server, deadline).await;
        let _ = fs::remove_file(self.dir.join("local.json"));
        #[cfg(unix)]
        let _ = fs::remove_file(self.dir.join("ether.sock"));

        if tokio::time::timeout(self.stop_drain, self.inner.mesh.shutdown())
            .await
            .is_err()
        {
            eprintln!("stop: the mesh did not shut down in time; left it");
        }
    }
}

/// How long the runs get to hand over at a stop, by default
/// (`stop_runs_ms`).
pub const STOP_RUNS: Duration = Duration::from_secs(10);

/// How long each later phase of a stop gets, by default (`stop_drain_ms`).
pub const STOP_DRAIN: Duration = Duration::from_secs(3);

/// The longest that a stop takes with these bounds: the runs, then the
/// drain, then the mesh.
pub fn stop_bound(runs: Duration, drain: Duration) -> Duration {
    runs + drain * 2
}

/// How long a service manager waits for the node to stop before it kills
/// it (systemd `TimeoutStopSec`, launchd `ExitTimeOut`). Well above the stop
/// bound with the default config, so a stop ends by itself.
pub const SERVICE_STOP_TIMEOUT: Duration = Duration::from_secs(30);

/// Waits for `task` until `deadline`, then aborts it. A task that is aborted
/// is not awaited: a task that never yields would hold the stop again.
async fn finish(what: &str, mut task: JoinHandle<()>, deadline: Instant) {
    if tokio::time::timeout_at(deadline, &mut task).await.is_err() {
        eprintln!("stop: {what} did not finish in time; aborted it");
        task.abort();
    }
}

impl Node {
    /// Stops at once, as a crash does: the runs, the leases and the last
    /// writes are left as they are, so other nodes take over only when the
    /// leases expire. For tests of failover.
    pub async fn abort(self) {
        self.runner.abort();
        let _ = self.runner.await;
        let leases = std::mem::take(&mut *self.inner.leases.lock().expect("lock"));
        for t in self.tasks.into_iter().chain(leases) {
            t.abort();
            let _ = t.await;
        }
        for t in [self.server, self.http_task] {
            t.abort();
            let _ = t.await;
        }
        let _ = fs::remove_file(self.dir.join("local.json"));
        self.inner.mesh.shutdown().await;
    }
}

/// The name of the lock file in the data folder.
pub const LOCK_FILE: &str = "node.lock";

/// Takes the lock of the data folder, or says that another node holds it.
fn lock_data_dir(dir: &Path) -> Result<fs::File, Error> {
    fs::create_dir_all(dir)?;
    let file = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join(LOCK_FILE))?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(fs::TryLockError::WouldBlock) => {
            Err(format!("another node runs on the data folder {}", dir.display()).into())
        }
        Err(fs::TryLockError::Error(e)) => Err(e.into()),
    }
}

/// Whether a node holds the lock of the data folder now.
pub fn data_dir_locked(dir: &Path) -> io::Result<bool> {
    let file = match fs::OpenOptions::new().write(true).open(dir.join(LOCK_FILE)) {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e),
    };
    match file.try_lock() {
        Ok(()) => Ok(false),
        Err(fs::TryLockError::WouldBlock) => Ok(true),
        Err(fs::TryLockError::Error(e)) => Err(e),
    }
}

/// The folder of the web app next to the running executable: `web/dist` in
/// its folder or up to three folders above it.
pub fn find_web() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let mut dir = exe.parent()?.to_path_buf();
    for _ in 0..4 {
        let w = dir.join("web").join("dist");
        if w.join("index.html").exists() {
            return Some(w);
        }
        dir = dir.parent()?.to_path_buf();
    }
    None
}

impl Inner {
    /// Joins the lease of `space`, once. The first turn runs before this
    /// returns.
    async fn lease(self: &Arc<Self>, space: String) -> Result<(), Error> {
        if !self.leased.lock().expect("lock").insert(space.clone()) {
            return Ok(());
        }
        let store = self.referee.clone();
        let ecfg = self.elector.clone();
        let every = ecfg.ttl / 3;
        let key = format!("spaces/{space}/lease");
        let id = self.mesh.id().to_string();
        let mut elector = Elector::new(store, SystemClock::new(), &key, &id, ecfg);
        let first = elector.tick().await?;
        self.spaces.set_role(&space, first).await;
        let (spaces, mut stopped) = (self.spaces.clone(), self.stopped.clone());
        let task = tokio::spawn(async move {
            let mut timer = tokio::time::interval(every);
            timer.tick().await;
            loop {
                tokio::select! {
                    _ = timer.tick() => {
                        match elector.tick().await {
                            Ok(role) => spaces.set_role(&space, role).await,
                            Err(e) => eprintln!("{space}: referee error: {e}"),
                        }
                    }
                    _ = stopped.changed() => {
                        // Ship the last writes before another node takes over.
                        spaces.ship_all(false).await;
                        if let Err(e) = elector.release().await {
                            eprintln!("{space}: release failed: {e}");
                        }
                        return;
                    }
                }
            }
        });
        self.leases.lock().expect("lock").push(task);
        Ok(())
    }

    async fn handle(&self, req: LocalRequest) -> LocalResponse {
        match req {
            LocalRequest::Status => LocalResponse::Status(self.status().await),
            LocalRequest::Ticket => LocalResponse::Ticket(self.mesh.ticket().to_string()),
            LocalRequest::Join(text) => match text.parse::<Ticket>() {
                Err(e) => LocalResponse::Error(e.to_string()),
                Ok(t) => match self.mesh.join(&t).await {
                    Ok(host) => LocalResponse::Joined { through: host.name },
                    Err(e) => LocalResponse::Error(e.to_string()),
                },
            },
            LocalRequest::Claim => match self.app.new_claim(true).await {
                Ok((code, link)) => LocalResponse::Claim {
                    // After the first claim the code signs the owner in.
                    sign_in: matches!(self.app.deployment().await, Ok(Some(_))),
                    code,
                    link,
                },
                Err(e) => LocalResponse::Error(e.to_string()),
            },
            LocalRequest::Remove(text) => match text.parse::<Removal>() {
                Err(e) => LocalResponse::Error(e.to_string()),
                Ok(r) => match self.mesh.apply_removals(&[r]) {
                    Ok(new) => LocalResponse::Removed { new },
                    Err(e) => LocalResponse::Error(e.to_string()),
                },
            },
        }
    }

    async fn status(&self) -> Status {
        let cert = self.mesh.cert();
        let mut peers = Vec::new();
        for p in self.mesh.peers() {
            let problem = self.mesh.ping(p.id).await.err().map(|e| e.to_string());
            peers.push(PeerStatus {
                id: p.id.to_string(),
                name: p.name,
                problem,
            });
        }
        let leases = self
            .spaces
            .roles
            .lock()
            .expect("lock")
            .iter()
            .map(|(space, role)| LeaseStatus {
                space: space.clone(),
                role: describe(role),
            })
            .collect();
        Status {
            id: self.mesh.id().to_string(),
            name: cert.name.clone(),
            deployment: cert.deployment.clone(),
            allowed: match &cert.spaces {
                ether_trust::Spaces::All => "all".into(),
                ether_trust::Spaces::Only(list) => list.join(", "),
            },
            cert_expires: cert.expires,
            leases,
            peers,
            removals: self.mesh.removals().len(),
        }
    }
}

pub fn describe(role: &Role) -> String {
    match role {
        Role::Leader { epoch } => format!("leader, epoch {epoch}"),
        Role::Follower { leader: Some(l) } => format!("follower of {l}"),
        Role::Follower { leader: None } => "follower".to_string(),
    }
}

#[cfg(unix)]
fn serve(
    socket: &str,
    token: String,
    inner: Arc<Inner>,
    mut stopped: watch::Receiver<bool>,
) -> io::Result<JoinHandle<()>> {
    use std::os::unix::fs::PermissionsExt;
    let _ = fs::remove_file(socket);
    let listener = tokio::net::UnixListener::bind(socket)?;
    fs::set_permissions(socket, fs::Permissions::from_mode(0o600))?;
    Ok(tokio::spawn(async move {
        loop {
            tokio::select! {
                res = listener.accept() => {
                    let Ok((stream, _)) = res else { continue };
                    let (inner, token) = (inner.clone(), token.clone());
                    tokio::spawn(async move {
                        let _ = serve_one(stream, &token, |req| async move { inner.handle(req).await }).await;
                    });
                }
                _ = stopped.changed() => return,
            }
        }
    }))
}

#[cfg(windows)]
fn serve(
    socket: &str,
    token: String,
    inner: Arc<Inner>,
    mut stopped: watch::Receiver<bool>,
) -> io::Result<JoinHandle<()>> {
    use tokio::net::windows::named_pipe::ServerOptions;
    let name = socket.to_string();
    let mut server = ServerOptions::new()
        .first_pipe_instance(true)
        .reject_remote_clients(true)
        .create(&name)?;
    Ok(tokio::spawn(async move {
        loop {
            tokio::select! {
                res = server.connect() => {
                    if res.is_err() {
                        continue;
                    }
                    // Make the next instance before this one is served, so a
                    // client that comes after this answer always finds one.
                    let Ok(next) = ServerOptions::new().reject_remote_clients(true).create(&name) else {
                        return;
                    };
                    let stream = std::mem::replace(&mut server, next);
                    let (inner, token) = (inner.clone(), token.clone());
                    tokio::spawn(async move {
                        let _ = serve_one(stream, &token, |req| async move { inner.handle(req).await }).await;
                    });
                }
                _ = stopped.changed() => return,
            }
        }
    }))
}

fn new_token() -> String {
    let mut b = [0u8; 32];
    getrandom::fill(&mut b).expect("the OS random source works");
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// Writes a file that only the current user can read (mode 0600 on Unix).
fn write_private(path: &Path, data: &[u8]) -> io::Result<()> {
    use std::io::Write;
    let _ = fs::remove_file(path);
    let mut opts = fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    opts.open(path)?.write_all(data)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The service managers wait longer than a stop with the default config
    /// can take, with room to spare.
    #[test]
    fn the_service_stop_timeout_covers_the_stop_bound() {
        let cfg = NodeConfig::new(Path::new("referee"), vec![], NetworkKind::Direct);
        assert_eq!(cfg.stop_bound(), Duration::from_secs(16));
        assert!(cfg.stop_bound() + Duration::from_secs(10) <= SERVICE_STOP_TIMEOUT);
    }
}
