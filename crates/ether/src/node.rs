//! A running node: the mesh, one leader lease per configured space, and the
//! local socket.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ether_bucket::Bucket;
use ether_lease::{Cond, Elector, ElectorConfig, LeaseRecord, ObjectStore, Role, SystemClock};
use ether_mesh::{Mesh, MeshConfig, Network, Ticket};
use ether_trust::{Membership, Removal, Wall};
use tokio::sync::{mpsc, oneshot, watch};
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
use crate::spaces::{CAP_REQ, Forwarded, Spaces};
use crate::types::{ActsAs, Agent, Deployment, Person, Project};

struct Inner {
    mesh: Arc<Mesh>,
    spaces: Arc<Spaces>,
    app: Arc<App>,
    leased: Mutex<BTreeSet<String>>,
    /// One join of a lease at a time per space: a second `lease` call waits
    /// until the first turn of the first one is done.
    joining: Mutex<BTreeMap<String, Arc<tokio::sync::Mutex<()>>>>,
    leases: Mutex<LeaseTasks>,
    /// Ends the lease task of a space for good, for a move of the store.
    retire: Mutex<BTreeMap<String, mpsc::UnboundedSender<Retire>>>,
    /// Ends the lease task of a space that this node may no longer hold (a
    /// personal space whose person did not opt this node in): it releases
    /// the lease, and the answer comes when it is done.
    leave: Mutex<BTreeMap<String, mpsc::UnboundedSender<oneshot::Sender<()>>>>,
    referee: Arc<Mutex<Bucket>>,
    elector: ElectorConfig,
    /// An older copy of this node still works ([`crate::handover`]).
    elder: Arc<std::sync::atomic::AtomicBool>,
    /// The last trouble with the key of the store: logged once.
    said: Mutex<String>,
    stopped: watch::Receiver<bool>,
}

/// The lease tasks of a node.
#[derive(Default)]
struct LeaseTasks {
    tasks: Vec<JoinHandle<()>>,
    /// The node stops or is aborted: no new lease task starts. A lease task
    /// ships the led spaces when the node stops, so one that starts after
    /// the stop took the list would write to the store after the stop.
    closed: bool,
}

impl LeaseTasks {
    /// The tasks to end; none starts after this.
    fn close(&mut self) -> Vec<JoinHandle<()>> {
        self.closed = true;
        std::mem::take(&mut self.tasks)
    }
}

pub struct Node {
    inner: Arc<Inner>,
    dir: PathBuf,
    /// The address of the local socket.
    socket: String,
    stop: watch::Sender<bool>,
    /// The background tasks, by name for the log of a stop.
    tasks: Vec<(&'static str, JoinHandle<()>)>,
    /// The runner stops first, so its runs hand over while this node still
    /// leads their spaces.
    runner_stop: watch::Sender<bool>,
    runner: JoinHandle<()>,
    server: JoinHandle<()>,
    /// The HTTP server (the web app and the API).
    http_task: JoinHandle<()>,
    http: std::net::SocketAddr,
    /// The model gateway's listeners (`/gw`), apart from the HTTP server.
    gateway_tasks: Vec<JoinHandle<()>>,
    /// The first address of the gateway.
    gateway: std::net::SocketAddr,
    /// This process, for the other copies of a container.
    me: crate::handover::Ask,
    /// It is in the list of the copies that run.
    listed: bool,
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
        wall: impl Wall + Clone,
    ) -> Result<Self, Error> {
        Self::start_hooked(dir, cfg, member, wall, None, None).await
    }

    /// For tests: [`Node::start`], with `hook` before each open of a space
    /// (see [`Spaces::on_open`]), from the first lease on.
    #[doc(hidden)]
    pub async fn start_with_open_hook(
        dir: &Path,
        cfg: &NodeConfig,
        member: Option<Membership>,
        wall: impl Wall + Clone,
        hook: crate::spaces::OpenHook,
    ) -> Result<Self, Error> {
        Self::start_hooked(dir, cfg, member, wall, Some(hook), None).await
    }

    /// For tests: [`Node::start`] with `group` as the node's sandbox group
    /// in place of the one from the config. Nodes in one process that get
    /// the same group share it, as nodes share the ACA group.
    #[doc(hidden)]
    pub async fn start_with_group(
        dir: &Path,
        cfg: &NodeConfig,
        member: Option<Membership>,
        wall: impl Wall + Clone,
        group: Arc<dyn crate::sandbox::SandboxGroup>,
    ) -> Result<Self, Error> {
        Self::start_hooked(dir, cfg, member, wall, None, Some(group)).await
    }

    async fn start_hooked(
        dir: &Path,
        cfg: &NodeConfig,
        member: Option<Membership>,
        wall: impl Wall + Clone,
        hook: Option<crate::spaces::OpenHook>,
        group: Option<Arc<dyn crate::sandbox::SandboxGroup>>,
    ) -> Result<Self, Error> {
        let mut phases = Phases::new("start");
        let began_ms = crate::app::now_ms();
        if !cfg.roles.control && !cfg.roles.gateway {
            return Err("a node needs the control role, the gateway role or both".into());
        }
        let lock = lock_data_dir(dir)?;
        let network = match cfg.network {
            NetworkKind::Public => Network::Public,
            NetworkKind::Direct => Network::Direct,
        };
        let mesh_cfg = MeshConfig {
            data_dir: dir.to_path_buf(),
            network,
        };
        let wall_now: Arc<dyn Wall> = Arc::new(wall.clone());
        let member = crate::certs::at_start(dir, cfg, member, &wall).await;
        let mesh = Arc::new(Mesh::start(mesh_cfg, member, wall).await?);
        phases.mark("mesh");
        if let Some(s) = cfg.spaces.iter().find(|s| !mesh.allows(s)) {
            mesh.shutdown().await;
            return Err(format!(
                "the certificate of {} does not allow space {s}",
                mesh.name()
            )
            .into());
        }
        // Under the supervisor the listener is its (it stays open while the
        // version changes); else the node binds it.
        let listener = match cfg.http.parse::<std::net::SocketAddr>() {
            Ok(a) => crate::supervised::bind(a).await?,
            Err(_) => tokio::net::TcpListener::bind(&cfg.http).await?,
        };
        let http = listener.local_addr()?;
        // The model gateway: a listener of its own, loopback by default (see
        // `gateway_http` in the config), so a tunnel to `http` never serves
        // it. With the Docker sandbox on Linux it also listens on the bridge
        // gateway, where `host-gateway` points.
        let bridge = if cfg.gateway_http.is_none()
            && cfg.sandbox == SandboxKind::Docker
            && ether_os::Os::current() == ether_os::Os::Linux
        {
            crate::harness::docker_bridge().await
        } else {
            None
        };
        let gateway_listeners = crate::gateway::bind(&cfg.gateway_addrs(bridge), bridge).await?;
        let gateway = gateway_listeners[0].local_addr()?;
        phases.mark("store and ports");
        // A Docker run's token is bound to its container's address only
        // where the gateway sees that address: the node listens on the
        // bridge itself (Docker Engine on Linux). Docker Desktop sends every
        // container's calls from one address of its own, and rootless Docker
        // from its network helper, so there the tokens stay unbound.
        let bind_docker_source = bridge.is_some_and(|b| {
            gateway_listeners
                .iter()
                .any(|l| l.local_addr().is_ok_and(|a| a.ip() == b))
        });
        let base_url = match &cfg.base_url {
            Some(u) => u.clone(),
            None => local_base_url(http),
        };
        // The node's issuer, for a store with Entra federation: its key
        // signs the node's client assertions.
        let issuer = Arc::new(crate::issuer::Issuer::load(
            dir,
            &base_url,
            &mesh.cert().deployment,
            &mesh.id().to_string(),
        )?);
        let open_ctx = ether_bucket::OpenCtx {
            signer: Some(issuer.clone() as Arc<dyn ether_bucket::AssertionSigner>),
            clock: None,
        };
        let bucket = crate::storage::open(dir, cfg.bucket(), &open_ctx)?;
        let referee = crate::storage::open(dir, &cfg.referee, &open_ctx)?;
        let referee = Arc::new(Mutex::new(referee));
        let spaces = Spaces::new(mesh.clone(), bucket, dir.join("spaces"));
        if let Some(hook) = hook {
            spaces.on_open(hook);
        }
        let speech = Arc::new(crate::speech::Speech::new(
            dir.to_path_buf(),
            crate::container::enabled(false, &crate::container::process_env),
        ));
        let mut caps = vec![
            CAP_REQ.to_string(),
            crate::forward::CAP_PROOF.to_string(),
            crate::store_key::CAP_SEAL.to_string(),
            crate::audit::CAP_AUDIT.to_string(),
            crate::files::CAP_FILES.to_string(),
            crate::local_session::CAP_LOCAL.to_string(),
            crate::import::server::CAP_IMPORT.to_string(),
            crate::private_feeds::CAP_PRIVATE_FEEDS.to_string(),
            crate::directory::CAP_DIRECTORY.to_string(),
            crate::work_source::CAP_WORK_SOURCE.to_string(),
        ];
        if speech.supported() {
            caps.push(crate::speech::CAP_SPEECH.to_string());
        }
        mesh.set_caps(caps);
        let web_dir = cfg
            .web
            .clone()
            .or_else(find_web)
            .filter(|d| d.join("index.html").exists());
        let (stop, stopped) = watch::channel(false);
        let entra =
            crate::entra_sign_in::from_config(cfg.entra.as_ref(), &crate::container::process_env)?;
        let setting = match &cfg.checkpoint_key {
            Some(k) => Some(k.clone()),
            None => crate::container::process_env(crate::step_files::ENV_KEY)
                .map(crate::step_files::CheckpointKey::try_from)
                .transpose()
                .map_err(|e| format!("{}: {e}", crate::step_files::ENV_KEY))?,
        };
        let from = crate::checkpoint_key::Sources {
            setting,
            entra: entra.clone(),
            vault: cfg.vault_checkpoint_key.clone(),
            make: cfg.make_checkpoint_key,
        };
        let checkpoint_keys = Arc::new(crate::checkpoint_key::Keys::load(dir, &mesh.cert(), from)?);
        mesh.set_app(Arc::new(crate::checkpoint_key::Handler {
            keys: checkpoint_keys.clone(),
            next: Forwarded(spaces.clone()),
        }));
        let app = Arc::new(App {
            spaces: spaces.clone(),
            node_id: mesh.id().to_string(),
            node_name: mesh.name().to_string(),
            data_dir: dir.to_path_buf(),
            base_url,
            base_url_set: cfg.base_url.is_some(),
            audit_days: cfg.audit_days,
            slots: cfg.slots,
            image_missing: cfg.sandbox_image_missing.into(),
            web_dir,
            version: env!("CARGO_PKG_VERSION"),
            running: Default::default(),
            git_hosts: cfg.git_hosts.clone(),
            copilot: crate::copilot::Copilot::new(cfg.copilot_hosts.clone()),
            github_device: Arc::new(crate::device_flow::DeviceFlow::new(
                cfg.git_hosts.github_git(),
                "ether-node",
            )),
            azure_models: Default::default(),
            throttle: Default::default(),
            gateway_limits: cfg.gateway_limits,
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
            storage: crate::storage::Ctl::new(cfg.referee.clone(), cfg.bucket().clone()),
            certs: crate::certs::Ctl::new(referee.clone()),
            outbox: Default::default(),
            problems: Default::default(),
            private_feeds: Default::default(),
            push: Default::default(),
            speech,
            wake_prs: Default::default(),
            authors: Default::default(),
            board: Default::default(),
            entra,
            checkpoint_keys,
            deployment_id: mesh.cert().deployment.clone(),
            roles: cfg.roles,
            wake_runs: Default::default(),
            traffic: Default::default(),
            group_shared: Default::default(),
            runner_key: Default::default(),
            keeper: crate::kept::Keeper::new(
                cfg.sandbox_warm_ms,
                cfg.sandbox_keep_ms,
                cfg.sandbox_kept_max,
                cfg.sandbox_typing_ms,
            ),
        });
        // What this node offers runs, from its config; the group's probe
        // fills in the kinds and images it really has.
        // A node with no gateway role offers runs nothing.
        if let Some(c) = crate::sandbox::configured_capacity(cfg).filter(|_| cfg.roles.gateway) {
            app.board.set_mine(c);
        }
        mesh.set_http(Arc::new(crate::forward::Leader::new(app.clone())));
        if app.company() {
            mesh.close_joins();
        }
        app.storage.set_issuer(issuer.clone(), wall_now);
        // The egress gateway: the local group's proxy hands it the calls to
        // the ruled hosts, and the gateway listener the ones that the ACA
        // egress proxy rewrote (see `crate::egress_gw`).
        let egress = crate::egress_gw::NodeEgress::new(
            app.clone(),
            &mesh.cert().deployment,
            cfg.egress.clone(),
        );

        let inner = Arc::new(Inner {
            mesh: mesh.clone(),
            spaces: spaces.clone(),
            app: app.clone(),
            leased: Mutex::new(BTreeSet::new()),
            joining: Mutex::new(BTreeMap::new()),
            leases: Default::default(),
            retire: Mutex::new(BTreeMap::new()),
            leave: Mutex::new(BTreeMap::new()),
            referee,
            elector: elector_config(cfg),
            elder: Default::default(),
            said: Default::default(),
            stopped: stopped.clone(),
        });
        // The web app and the API. The graceful shutdown waits for every open
        // connection; the event stream ends on `stopped`, and the stop aborts
        // what is still open after its drain bound. It starts before the
        // leases: with Entra federation, Entra reads this node's issuer
        // documents while the node takes its first lease. A start that fails
        // drops `stop`, which ends the server.
        let http_task = {
            // A gateway-only node serves no web app or API here (calls that
            // other nodes forward to it come over the mesh).
            let router = match cfg.roles.control {
                true => crate::api::service(app.clone()),
                false => crate::api::gateway_only_service(app.clone()),
            };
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
        // The model gateway, on its own listeners. It stops with the HTTP
        // server, after the runs have handed over.
        let gateway_tasks: Vec<JoinHandle<()>> = gateway_listeners
            .into_iter()
            .map(|listener| {
                let router = crate::gateway::service(app.clone(), Some(egress.clone()))
                    .into_make_service_with_connect_info::<std::net::SocketAddr>();
                let mut stopped = stopped.clone();
                tokio::spawn(async move {
                    let res = axum::serve(listener, router)
                        .with_graceful_shutdown(async move {
                            let _ = stopped.wait_for(|s| *s).await;
                        })
                        .await;
                    if let Err(e) = res {
                        eprintln!("gateway: {e}");
                    }
                })
            })
            .collect();
        // A new node on a store with Entra federation: its key must be in the
        // JWKS before it can reach the store. Send it to the leader of the
        // deployment space through a peer, if it knows one.
        if uses_federation(cfg) && !issuer.own_is_known() {
            publish_through_peers(&mesh, &issuer).await;
        }
        // Auto-join: this node's record in the referee, and the lookup of a
        // node that is not a peer yet by its record.
        {
            let referee = inner.referee.lock().expect("lock").clone();
            if let Err(e) = publish(&referee, &mesh, capacity_now(&app)).await {
                eprintln!("the node record: {e}");
            }
            let weak = Arc::downgrade(&inner);
            spaces.on_unknown(Arc::new(move |id| {
                let weak = weak.clone();
                Box::pin(async move {
                    let Some(inner) = weak.upgrade() else {
                        return false;
                    };
                    let referee = inner.referee.lock().expect("lock").clone();
                    find(&referee, &inner.mesh, &inner.app.board, id).await
                })
            }));
            // The leader of a space that this node does not hold, from its
            // lease record.
            let weak = Arc::downgrade(&inner);
            spaces.on_observe(Arc::new(move |space| {
                let weak = weak.clone();
                Box::pin(async move {
                    let inner = weak.upgrade()?;
                    let referee = inner.referee.lock().expect("lock").clone();
                    observe_leader(&referee, &space).await
                })
            }));
        }
        // The key for saved secret files, before the first run can start.
        {
            let referee = inner.referee.lock().expect("lock").clone();
            let learn = learn_all(&referee, &mesh, &app.board);
            app.checkpoint_keys.sync(&referee, &mesh, learn).await;
        }
        // The key of the stores, before the first of them opens.
        let seal_store = match cfg.seal_store {
            Some(s) => Some(s),
            None => crate::container::process_env(crate::store_key::ENV)
                .map(|v| crate::store_key::parse_switch(&v))
                .transpose()?,
        };
        inner.settle_store_key(seal_store, &cfg.spaces).await;
        // In a container a second copy of this node may run. Before the first
        // lease: this copy must know then whether an older one works.
        let me = crate::handover::Ask {
            instance: ether_lease::process_instance().into(),
            started: began_ms,
        };
        let listed = app.updater.supervisor == crate::update::Supervisor::Image;
        if listed {
            let referee = inner.referee.lock().expect("lock").clone();
            let id = mesh.id().to_string();
            match crate::handover::enter(&referee, &id, &me).await {
                Ok(elder) => inner
                    .elder
                    .store(elder, std::sync::atomic::Ordering::SeqCst),
                Err(e) => crate::log_line(&format!("the list of the copies of this node: {e}")),
            }
        }
        phases.mark("node record");
        // Every member serves the deployment space.
        inner.lease(DEPLOYMENT.to_string()).await?;
        for space in &cfg.spaces {
            inner.lease(space.clone()).await?;
        }
        phases.mark("leases");

        let mut tasks = Vec::new();
        if inner.elder.load(std::sync::atomic::Ordering::SeqCst) {
            let (inner, me, mut stopped) = (inner.clone(), me.clone(), stopped.clone());
            tasks.push((
                "the watch of an older copy",
                tokio::spawn(async move {
                    let referee = inner.referee.lock().expect("lock").clone();
                    let id = inner.mesh.id().to_string();
                    tokio::select! {
                        _ = crate::handover::watch_elder(&referee, &id, &me, &inner.elder) => {}
                        _ = stopped.wait_for(|s| *s) => {}
                    }
                }),
            ));
        }
        // Ship the led spaces to the bucket: a write is answered once it is
        // there.
        tasks.push((
            "the ship loop",
            tokio::spawn(
                spaces
                    .clone()
                    .ship_loop(Duration::from_millis(cfg.ship_group_ms), stopped.clone()),
            ),
        ));
        // Auto-join: keep this node's record current, and take in the nodes
        // of the other records, so each node lists the others.
        {
            let (inner, mut stopped) = (inner.clone(), stopped.clone());
            let own_spaces = cfg.spaces.clone();
            tasks.push((
                "the node record",
                tokio::spawn(async move {
                    let mut timer = tokio::time::interval(NODE_RECORD_EVERY);
                    loop {
                        tokio::select! {
                            _ = timer.tick() => {
                                inner.spaces.note_handover();
                                let referee = inner.referee.lock().expect("lock").clone();
                                crate::certs::turn(&inner.app).await;
                                let capacity = capacity_now(&inner.app);
                                if let Err(e) = publish(&referee, &inner.mesh, capacity).await {
                                    eprintln!("the node record: {e}");
                                }
                                learn_all(&referee, &inner.mesh, &inner.app.board).await;
                                let keys = &inner.app.checkpoint_keys;
                                keys.sync(&referee, &inner.mesh, async {}).await;
                                inner.settle_store_key(seal_store, &own_spaces).await;
                            }
                            _ = stopped.changed() => return,
                        }
                    }
                }),
            ));
        }
        // Take part in the lease of each personal space that this node may
        // hold (the certificate allows it, and its person opted this node
        // in): at once when a request wants one, and from the people list.
        // Leave the ones that it may no longer hold.
        {
            let (tx, mut wanted) = tokio::sync::mpsc::unbounded_channel();
            spaces.on_want(tx);
            let (inner, mut stopped) = (inner.clone(), stopped.clone());
            tasks.push((
                "the personal-space leases",
                tokio::spawn(async move {
                    let mut timer = tokio::time::interval(Duration::from_secs(3));
                    loop {
                        tokio::select! {
                            Some((space, done)) = wanted.recv() => {
                                // `done` tells the request that waits: the
                                // first turn ran, or the join failed or was
                                // not made (dropped).
                                // A person opts a node in: the "no" of the
                                // last look at the people can be old.
                                if inner.spaces.may_hold(&space) == Some(false)
                                    && let Err(e) = inner.sync_people().await
                                {
                                    inner.spaces.log_failed("the personal spaces", &e);
                                }
                                if inner.spaces.may_hold(&space) == Some(false) {
                                    continue;
                                }
                                if let Err(e) = inner.lease(space.clone()).await {
                                    eprintln!("{space}: lease failed: {e}");
                                }
                                let _ = done.send(());
                            }
                            _ = timer.tick() => {
                                if let Err(e) = inner.sync_people().await {
                                    inner.spaces.log_failed("the personal spaces", &e);
                                }
                            }
                            _ = stopped.changed() => return,
                        }
                    }
                }),
            ));
        }
        // Removals of people that did not come to their end.
        tasks.push((
            "the removed people",
            tokio::spawn(crate::offboard::run(app.clone(), stopped.clone())),
        ));
        // The audit records that are too old.
        tasks.push((
            "the old audit records",
            tokio::spawn(crate::audit::run(app.clone(), stopped.clone())),
        ));
        // Keep this node's issuer key in the deployment space, and the list of
        // published keys up to date, for the JWKS.
        {
            let (spaces, issuer, mut stopped) = (spaces.clone(), issuer.clone(), stopped.clone());
            tasks.push((
                "the issuer keys",
                tokio::spawn(async move {
                    let mut timer = tokio::time::interval(ISSUER_SYNC_EVERY);
                    loop {
                        tokio::select! {
                            _ = timer.tick() => sync_issuer(&spaces, &issuer).await,
                            _ = stopped.changed() => return,
                        }
                    }
                }),
            ));
        }
        // Moves of the store, one at a time.
        {
            let (tx, mut jobs) = mpsc::unbounded_channel();
            app.storage.on_job(tx);
            let (inner, mut stopped) = (inner.clone(), stopped.clone());
            tasks.push((
                "the store moves",
                tokio::spawn(async move {
                    loop {
                        tokio::select! {
                            Some(job) = jobs.recv() => inner.move_store(job).await,
                            _ = stopped.changed() => return,
                        }
                    }
                }),
            ));
        }
        // The sandbox group of this machine: at start, delete the sandboxes
        // that an earlier process of this node left; then the probe for the
        // capacity (dispatch and the node record), and the orphan sweep. A
        // run whose kind can run `ether-runner` creates its sandbox through
        // the same group (see `crate::remote`).
        let mut egress_local = false;
        let local_group = match group {
            Some(g) => Some(g),
            None => {
                let proxy = crate::sandbox::egress::EgressProxy::new();
                // Only a gateway node serves a sandbox (see `crate::egress_gw`).
                if cfg.egress.intercept && cfg.roles.gateway {
                    egress_local = proxy.set_hooks(egress.clone());
                }
                crate::sandbox::local_group(
                    cfg,
                    dir,
                    &mesh.cert().deployment,
                    &mesh.id().to_string(),
                    proxy,
                )
                .map(|g| g as Arc<dyn crate::sandbox::SandboxGroup>)
            }
        };
        if let Some(group) = local_group.clone() {
            let (inner, mut stopped) = (inner.clone(), stopped.clone());
            let stopped_too = stopped.clone();
            let stopped_image = stopped.clone();
            let deployment = mesh.cert().deployment.clone();
            let node = mesh.id().to_string();
            let kind = cfg.sandbox;
            tasks.push((
                "the sandbox group",
                tokio::spawn(async move {
                    sandbox_group_loop(inner, group, kind, deployment, node, &mut stopped).await
                }),
            ));
            // The sandboxes that stay between turns.
            tasks.push((
                "the kept sandboxes",
                tokio::spawn(app.keeper.clone().run(app.clone(), stopped_too)),
            ));
            if cfg.sandbox_image_missing {
                tasks.push((
                    "the sandbox image",
                    tokio::spawn(crate::sandbox_image::fetch(
                        app.clone(),
                        cfg.sandbox,
                        cfg.msb_home.clone(),
                        stopped_image,
                    )),
                ));
            }
        }
        // The Inbox items of what a person must correct.
        tasks.push((
            "the Inbox problems",
            tokio::spawn(crate::problems::run(app.clone(), stopped.clone())),
        ));
        // The outbox: the outside effects of the spaces that this node leads.
        if cfg.outbox {
            tasks.push((
                "the outbox",
                crate::outbox::spawn(app.clone(), stopped.clone()),
            ));
        }
        // The runner.
        let (runner_stop, runner) = {
            let runner = Arc::new(Runner {
                app: app.clone(),
                sandbox: cfg.sandbox,
                gateway: crate::harness::gateway_base(cfg.sandbox, gateway.port()),
                run_lease: Duration::from_millis(cfg.run_lease_ms),
                scheduler: cfg.scheduler,
                pr_poll: Duration::from_millis(cfg.pr_poll_ms),
                msb_home: cfg.msb_home.clone(),
                gateway_limits: cfg.gateway_limits,
                git_limits: cfg.git_limits,
                git_mirror: cfg.git_mirror.then(|| app.data_dir.join("git-mirror")),
                bind_docker_source,
                idle: Duration::from_millis(cfg.sandbox_idle_ms),
                idle_runs: Default::default(),
                group: local_group,
                deployment: mesh.cert().deployment.clone(),
                node_id: mesh.id().to_string(),
                listener: gateway,
                aca_runs: cfg.aca.as_ref().and_then(|a| a.runs().ok()),
                egress: Some(egress),
                egress_local,
            });
            let _ = app.keeper.runner.set(Arc::downgrade(&runner));
            let (tx, rx) = watch::channel(false);
            (tx, runner.spawn(rx))
        };

        // Self-update: a turn each minute, at once on "Check now" or
        // "Update now" on this node. The node counts as healthy (an update
        // is confirmed) once the whole start has worked.
        let (ready, started) = tokio::sync::oneshot::channel::<()>();
        {
            let (app, mut stopped) = (app.clone(), stopped.clone());
            tasks.push((
                "the updater",
                tokio::spawn(async move {
                    if started.await.is_err() {
                        return;
                    }
                    // A turn ends at a stop: its writes would wait for a
                    // ship that no longer comes, and hold the stop for its
                    // whole bound. The turn that applies an update
                    // publishes its state before it asks for the restart.
                    let mut ending = stopped.clone();
                    tokio::select! {
                        _ = app.updater.healthy(&app) => {}
                        _ = ending.wait_for(|s| *s) => return,
                    }
                    let mut timer = tokio::time::interval(Duration::from_secs(60));
                    loop {
                        tokio::select! {
                            _ = timer.tick() => {}
                            _ = app.updater.wake.notified() => {}
                            _ = stopped.changed() => return,
                        }
                        tokio::select! {
                            _ = app.updater.tick(&app, crate::app::now_ms()) => {}
                            _ = ending.wait_for(|s| *s) => return,
                        }
                    }
                }),
            ));
        }

        let token = new_token();
        ether_os::files::write_private(&dir.join("local.token"), token.as_bytes())?;
        let socket = socket_name(dir, &inner.mesh.id().to_string());
        let server = serve(&socket, token, inner.clone(), stopped)?;
        let info = serde_json::to_vec(&LocalInfo {
            socket: socket.clone(),
        })?;
        fs::write(dir.join("local.json"), info)?;
        phases.mark("tasks and socket");
        crate::log_line(&phases.line());
        let _ = ready.send(());
        Ok(Node {
            inner,
            dir: dir.to_path_buf(),
            socket,
            stop,
            tasks,
            runner_stop,
            runner,
            server,
            http_task,
            http,
            gateway_tasks,
            gateway,
            me,
            listed,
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
        let _ = rx.wait_for(|r| r.is_some()).await;
    }

    /// For a container: asks the copy of this node before it to hand over
    /// once the traffic is here, and resolves when a newer copy asks this
    /// one. Then [`Node::stop`] it (see [`crate::handover`]).
    pub async fn handover_asked(&self) {
        let id = self.inner.mesh.id().to_string();
        let referee = self.inner.referee.lock().expect("lock").clone();
        crate::handover::run(&referee, &id, &self.app().traffic, &self.me).await;
        crate::log_line("a newer copy of this node has the traffic and asked for the leases");
    }

    /// Takes part in the lease of each personal space that this node may
    /// hold now, and leaves the others, at once (the node does it every few
    /// seconds too). For tests and after a change of an opt-in.
    pub async fn sync_people(&self) -> Result<(), Error> {
        self.inner.sync_people().await
    }

    /// The address of the web app and the API.
    pub fn http(&self) -> std::net::SocketAddr {
        self.http
    }

    /// The address of the model gateway (`/gw/<run token>/...`): loopback
    /// by default, never the address of the web app and the API.
    pub fn gateway(&self) -> std::net::SocketAddr {
        self.gateway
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
    /// 3. The mesh shuts down, for up to `stop_drain_ms` ([`MESH_ALONE`]
    ///    for a restart into a new version with no other node).
    ///
    /// Each phase goes into one log line with its time.
    pub async fn stop(self) {
        let mut phases = Phases::new("stop");
        // The runs hand over now: their next holders take them through the
        // next leader of each space, not through this node.
        self.inner.spaces.close_takes();
        let _ = self.runner_stop.send(true);
        finish(
            "the hand-over of the runs",
            self.runner,
            Instant::now() + self.stop_runs,
        )
        .await;
        phases.mark("runs");

        let _ = self.stop.send(true);
        let deadline = Instant::now() + self.stop_drain;
        finish("the HTTP server", self.http_task, deadline).await;
        // The gateway's listeners stop on `stopped` too, like the HTTP
        // server.
        for t in self.gateway_tasks {
            finish("the model gateway", t, deadline).await;
        }
        phases.mark("http and gateway");
        // The background tasks and the leases end together: a task may wait
        // for a write to ship (the updater's last report), and the lease
        // tasks ship the last writes before they release. One after the
        // other, such a task waited out the whole bound, and the leases got
        // none of it left.
        let leases = self.inner.leases.lock().expect("lock").close();
        let tasks = self
            .tasks
            .into_iter()
            .chain(leases.into_iter().map(|l| ("the release of a lease", l)))
            .map(|(what, t)| finish(what, t, deadline));
        futures_util::future::join_all(tasks).await;
        phases.mark("tasks, ship and release");
        finish("the local socket", self.server, deadline).await;
        let _ = fs::remove_file(self.dir.join("local.json"));
        ether_os::socket::remove(&self.socket);
        phases.mark("socket");

        // The mesh waits until each peer has the close of its connection,
        // so peers notice at once (about 1 s on a relay, even with no
        // peer). On a restart into a new version with no other node there
        // is nobody to tell, and the process ends right after: a short
        // bound is enough.
        let alone =
            self.inner.mesh.peers().is_empty() && self.inner.app.updater.restarting().is_some();
        let bound = if alone {
            MESH_ALONE.min(self.stop_drain)
        } else {
            self.stop_drain
        };
        // Only now is this copy off the list of the copies that run: until
        // here a newer one left the leases to it.
        let leave = async {
            if self.listed {
                let referee = self.inner.referee.lock().expect("lock").clone();
                let id = self.inner.mesh.id().to_string();
                let leave = crate::handover::leave(&referee, &id, &self.me);
                if let Ok(Err(e)) = tokio::time::timeout(self.stop_drain, leave).await {
                    crate::log_line(&format!("the list of the copies of this node: {e}"));
                }
            }
        };
        let mesh = tokio::time::timeout(bound, self.inner.mesh.shutdown());
        let (_, mesh) = tokio::join!(leave, mesh);
        if mesh.is_err() && !alone {
            eprintln!("stop: the mesh did not shut down in time; left it");
        }
        phases.mark("mesh");
        crate::log_line(&phases.line());
    }
}

/// The time of each phase of a start or a stop, for the log, so a person
/// sees where the seconds go: `stop: runs 0 ms, http 2 ms, ... (total 40 ms)`.
pub struct Phases {
    what: &'static str,
    last: std::time::Instant,
    parts: Vec<(&'static str, Duration)>,
}

impl Phases {
    pub fn new(what: &'static str) -> Phases {
        Phases {
            what,
            last: std::time::Instant::now(),
            parts: Vec::new(),
        }
    }

    /// Ends the phase `name` now.
    pub fn mark(&mut self, name: &'static str) {
        let now = std::time::Instant::now();
        self.push(name, now - self.last);
        self.last = now;
    }

    /// Adds a phase that took `took`.
    pub fn push(&mut self, name: &'static str, took: Duration) {
        self.parts.push((name, took));
    }

    pub fn total(&self) -> Duration {
        self.parts.iter().map(|(_, d)| *d).sum()
    }

    /// One line for the log.
    pub fn line(&self) -> String {
        let parts = self
            .parts
            .iter()
            .map(|(n, d)| format!("{n} {} ms", d.as_millis()))
            .collect::<Vec<_>>()
            .join(", ");
        format!(
            "{}: {parts} (total {} ms)",
            self.what,
            self.total().as_millis()
        )
    }
}

/// What to print about a new recovery key `text`: the key itself on a
/// terminal; else the path of the private file in `keep` that now holds it.
pub fn show_recovery(
    text: &str,
    deployment: &str,
    keep: &Path,
    terminal: bool,
) -> io::Result<String> {
    if terminal {
        return Ok(format!(
            "Save this recovery key now. Ether shows it one time only:\n{text}\n"
        ));
    }
    fs::create_dir_all(keep)?;
    let path = keep.join(format!("recovery-key-{deployment}.txt"));
    // A new file only: a saved key is never written over.
    ether_os::files::write_private_new(&path, format!("{text}\n").as_bytes())?;
    Ok(format!(
        "The recovery key is in {} (only this user can read it), not in this output, which a log may keep.\nMove it somewhere safe now (a password manager, or a copy offline), then delete the file.\n",
        path.display()
    ))
}

/// The node name to sign: `--name`, else this computer's name. In a
/// container the host name is the container ID: give `--name` there.
pub fn node_name(flag: Option<String>, env: impl Fn(&str) -> Option<String>) -> String {
    flag.map(|n| n.trim().to_string())
        .filter(|n| !n.is_empty())
        .or_else(|| env("COMPUTERNAME").filter(|n| !n.is_empty()))
        .or_else(|| env("HOSTNAME").filter(|n| !n.is_empty()))
        .unwrap_or_else(|| "this computer".into())
}

/// The address of the web app on this computer, from the address that the
/// node listens on: a node that listens on all addresses (`0.0.0.0` or
/// `[::]`) is `localhost` here. Only the base URL (`--base-url`) knows the
/// address behind a port forward, a tunnel or a proxy; this never guesses it.
pub fn local_base_url(listen: std::net::SocketAddr) -> String {
    if listen.ip().is_unspecified() {
        format!("http://localhost:{}", listen.port())
    } else {
        format!("http://{listen}")
    }
}

/// Said under a link that uses [`local_base_url`].
pub const LOCAL_LINK_NOTE: &str = "This link is this computer's own address. Through a port forward, a tunnel or a proxy, open the same path at your base URL (set it with `--base-url` to see it here).";

/// How long the runs get to hand over at a stop, by default
/// (`stop_runs_ms`).
pub const STOP_RUNS: Duration = Duration::from_secs(10);

/// How long `ether status` and the Nodes page wait for each peer (a store
/// move keeps the full connect timeout: it must not miss a slow peer). The peers are called at the same time, so a peer that is off costs
/// this once, not the network's connect timeout per peer.
pub const PEER_PING_LIMIT: Duration = Duration::from_secs(3);

/// The mesh phase of a stop for a restart into a new version, when no other
/// node is known (see [`Node::stop`]).
pub const MESH_ALONE: Duration = Duration::from_millis(100);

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
        self.inner.app.keeper.forget();
        // The tasks first: one of them joins leases, and would else add a
        // lease task after the list was taken.
        for (_, t) in self.tasks {
            t.abort();
            let _ = t.await;
        }
        let leases = self.inner.leases.lock().expect("lock").close();
        for t in leases {
            t.abort();
            let _ = t.await;
        }
        for t in [self.server, self.http_task]
            .into_iter()
            .chain(self.gateway_tasks)
        {
            t.abort();
            let _ = t.await;
        }
        let _ = fs::remove_file(self.dir.join("local.json"));
        self.inner.mesh.shutdown().await;
    }
}

/// How often a node writes its record in the referee and reads the others:
/// the capacity in it is live for dispatch (see [`crate::dispatch`]).
pub const NODE_RECORD_EVERY: Duration = crate::dispatch::RECORD_EVERY;

/// What another node of the deployment needs to call this one, in the
/// referee at `nodes/<node id>.json`: the certificate that the owner signed,
/// and the address. A node whose certificate checks becomes a peer with no
/// `ether join`; a removed or expired certificate is refused.
///
/// It also carries the node's sandbox capacity (slots, free slots, kinds,
/// images, labels, the time of the write), for dispatch across local nodes.
/// A node with slots writes it every 10 s, since the time changes. A record
/// without it (an older node, or a node with no slots) still reads, and
/// dispatch leaves that node out.
#[derive(serde::Serialize, serde::Deserialize, PartialEq)]
struct NodeRecord {
    cert: ether_mesh::Cert,
    addr: ether_mesh::EndpointAddr,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    capacity: Option<crate::sandbox::Capacity>,
}

fn record_key(id: &str) -> String {
    format!("nodes/{id}.json")
}

/// The sandbox capacity of this node now, with the free slots and the time
/// of this moment.
pub(crate) fn capacity_now(app: &App) -> Option<crate::sandbox::Capacity> {
    let mut c = app.board.mine()?;
    c.image_missing = app.image_missing.load(std::sync::atomic::Ordering::SeqCst);
    c.free = crate::dispatch::free(&c, crate::runner::running_count(app));
    let (idle, suspended) = app.keeper.count();
    c.idle = idle as u32;
    c.suspended = suspended as u32;
    c.at = crate::app::now_ms();
    Some(c)
}

/// The sandbox group's background work (see `Node::start`).
async fn sandbox_group_loop(
    inner: Arc<Inner>,
    group: Arc<dyn crate::sandbox::SandboxGroup>,
    kind: crate::harness::SandboxKind,
    deployment: String,
    node: String,
    stopped: &mut watch::Receiver<bool>,
) {
    use crate::sandbox::sweep;
    let lookup = {
        let app = inner.app.clone();
        move |space: String, run: String, sandbox: String| {
            let app = app.clone();
            async move { crate::kept::view(&app, &space, &run, &sandbox).await }
        }
    };
    match sweep::sweep_own(&*group, &deployment, &node, lookup.clone()).await {
        Ok(gone) if !gone.is_empty() => crate::log_line(&format!(
            "sandboxes of an earlier start removed: {}",
            gone.len()
        )),
        Ok(_) => {}
        Err(e) => eprintln!("the sandbox group: {e}"),
    }
    let shared = match group.probe().await {
        Ok(c) => {
            inner.app.keeper.probed(group.clone(), kind, &c);
            if let Some(mut mine) = inner.app.board.mine() {
                mine.slots = c.max_sandboxes;
                mine.kinds = c.kinds;
                mine.images = c.images;
                inner.app.board.set_mine(mine);
            }
            c.shared
        }
        Err(e) => {
            eprintln!("the sandbox group: {e}");
            false
        }
    };
    inner
        .app
        .group_shared
        .store(shared, std::sync::atomic::Ordering::SeqCst);
    let mut timer = tokio::time::interval(sweep::SWEEP_EVERY);
    timer.tick().await;
    loop {
        tokio::select! {
            _ = timer.tick() => {}
            _ = stopped.changed() => return,
        }
        // A local group is each node's to sweep. A shared group is the
        // deployment leader's, or, when the leader may be a control-only
        // node (the web app, which has no group), each gateway-only node's:
        // a destroy is idempotent, and the verdict keeps each run's current
        // sandbox. A control-only node sweeps nothing.
        let roles = inner.app.roles;
        let holds =
            || roles.gateway && (!shared || !roles.control || inner.spaces.leads(DEPLOYMENT));
        if !holds() {
            continue;
        }
        if let Err(e) = sweep::sweep(&*group, &deployment, lookup.clone(), holds).await {
            eprintln!("the sandbox sweep: {e}");
        }
    }
}

/// Writes this node's record, if it changed.
async fn publish(
    referee: &Bucket,
    mesh: &Mesh,
    capacity: Option<crate::sandbox::Capacity>,
) -> Result<(), String> {
    let rec = NodeRecord {
        cert: mesh.signed_cert(),
        addr: mesh.addr(),
        capacity,
    };
    let raw = serde_json::to_vec(&rec).map_err(|e| e.to_string())?;
    let key = record_key(&mesh.id().to_string());
    let cond = match referee.get(&key).await.map_err(|e| e.to_string())? {
        Some((old, _))
            if serde_json::from_slice::<NodeRecord>(&old).ok().as_ref() == Some(&rec) =>
        {
            return Ok(());
        }
        Some((_, v)) => Cond::IfMatch(v),
        None => Cond::IfAbsent,
    };
    referee
        .put(&key, &raw, cond)
        .await
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// Makes node `id` a peer from its record, if its certificate checks, and
/// takes in its capacity.
async fn find(
    referee: &Bucket,
    mesh: &Mesh,
    board: &crate::dispatch::Board,
    id: ether_mesh::EndpointId,
) -> bool {
    // During an update the old process of this node can still lead a space.
    if id == mesh.id() {
        return false;
    }
    let raw = match referee.get(&record_key(&id.to_string())).await {
        Ok(Some((raw, _))) => raw,
        Ok(None) => return false,
        Err(e) => {
            eprintln!("node {}: no record: {e}", id.fmt_short());
            return false;
        }
    };
    let Ok(rec) = serde_json::from_slice::<NodeRecord>(&raw) else {
        return false;
    };
    match mesh.learn(id, &rec.cert, &rec.addr) {
        Ok(_) => {
            board.seen(&id.to_string(), rec.capacity);
            true
        }
        Err(e) => {
            board.seen(&id.to_string(), None);
            eprintln!("node {}: not taken in: {e}", id.fmt_short());
            false
        }
    }
}

/// Takes in every node of the records whose certificate checks.
async fn learn_all(referee: &Bucket, mesh: &Mesh, board: &crate::dispatch::Board) {
    let Ok(keys) = referee.list("nodes/").await else {
        return;
    };
    let me = mesh.id();
    for key in keys {
        let Some(id) = key
            .strip_prefix("nodes/")
            .and_then(|k| k.strip_suffix(".json"))
            .and_then(|k| k.parse::<ether_mesh::EndpointId>().ok())
        else {
            continue;
        };
        if id != me {
            find(referee, mesh, board, id).await;
        }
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

/// The lease of each space, from the node config: `space_lease_ms`, and a
/// fifth more before a takeover (see `docs/install.md`, "Failover").
pub(crate) fn elector_config(cfg: &NodeConfig) -> ElectorConfig {
    ElectorConfig {
        ttl: Duration::from_millis(cfg.space_lease_ms),
        grace: Duration::from_millis(cfg.space_lease_ms / 5),
    }
}

impl Inner {
    /// For each person: whether this node may hold their personal space (the
    /// certificate allows it, and the person opted this node in); joins the
    /// lease of those, and leaves the others.
    ///
    /// The one-time upgrade to access checks, on the node that leads the
    /// deployment space: a run starts only for a project in its agent's
    /// `projects` list, so each project that has an agent goes into that
    /// list if it is missing. Then the deployment records that it ran, so
    /// a project that an owner takes off an agent later stays off.
    async fn assign_agents(&self) -> Result<(), Error> {
        if !self.spaces.leads(DEPLOYMENT) {
            return Ok(());
        }
        let Some(d) = self
            .spaces
            .get::<Deployment>(DEPLOYMENT, "deployment")
            .await?
        else {
            return Ok(());
        };
        if d.agents_assigned {
            return Ok(());
        }
        let team = d.team_space.as_str();
        for p in self.spaces.list::<Project>(team, None).await? {
            let ActsAs::Agent { agent } = &p.acts_as else {
                continue;
            };
            let Some(mut a) = self.spaces.get::<Agent>(team, agent).await? else {
                continue;
            };
            if a.projects.contains(&p.id) {
                continue;
            }
            a.projects.push(p.id.clone());
            self.spaces.put(team, &a).await?;
            println!("project {}: assigned to agent {} (upgrade)", p.name, a.name);
        }
        self.spaces
            .patch::<Deployment>(
                DEPLOYMENT,
                "deployment",
                serde_json::json!({ "agents_assigned": true }),
            )
            .await?;
        Ok(())
    }

    /// The upgrade from before the opt-in: a person with no list yet keeps
    /// their space where it is. The node that leads it records itself as
    /// the opted-in node, once; until then any node that the certificate
    /// allows may hold it, as before.
    async fn sync_people(self: &Arc<Self>) -> Result<(), Error> {
        // Not in the lease of the deployment space: a node that has no key
        // of the stores yet. It holds no space, and a request for this one
        // would wait for the join that this task makes.
        let roles = self.spaces.roles.lock().expect("lock").clone();
        if !roles.contains_key(DEPLOYMENT) {
            return Ok(());
        }
        self.assign_agents().await?;
        let people = self.spaces.list::<Person>(DEPLOYMENT, None).await?;
        let me = self.mesh.id().to_string();
        // With Entra sign-in this node is one of the company's servers: it
        // may hold everyone's space, and nobody opts it in.
        let company = self.app.company();
        for p in people {
            let allowed = self.mesh.allows(&p.space);
            let may = allowed && (company || p.opted_in(&me));
            if !company && p.space_nodes.is_none() && allowed && self.spaces.leads(&p.space) {
                self.spaces
                    .patch::<Person>(
                        DEPLOYMENT,
                        &p.id,
                        serde_json::json!({ "space_nodes": [me] }),
                    )
                    .await?;
                println!(
                    "space {}: recorded this node as opted in (upgrade)",
                    p.space
                );
            }
            self.spaces.set_personal(&p.space, may);
            if may {
                if let Err(e) = self.lease(p.space.clone()).await {
                    eprintln!("{}: lease failed: {e}", p.space);
                }
            } else if crate::spaces::is_personal(&p.space) {
                // The opt-in is about personal spaces only. A space of the
                // node's config stays: the next request would join it again,
                // and the node would leave it again, without end.
                self.leave(&p.space).await;
            }
        }
        Ok(())
    }

    /// Leaves the lease of `space`, if this node takes part in it: ships the
    /// last writes, releases the lease if it leads, and stops serving the
    /// space here.
    async fn leave(&self, space: &str) {
        let tx = self.leave.lock().expect("lock").remove(space);
        let Some(tx) = tx else {
            return;
        };
        let (done, wait) = oneshot::channel();
        if tx.send(done).is_ok() {
            let _ = wait.await;
        }
        self.retire.lock().expect("lock").remove(space);
        self.leased.lock().expect("lock").remove(space);
        self.spaces.forget(space);
    }

    /// One turn of [`crate::store_key::settle`]. A node that cannot open the
    /// stores leaves every lease, so that a node with the key leads; it
    /// joins those of its config again when it has the key.
    async fn settle_store_key(self: &Arc<Self>, want: Option<bool>, own: &[String]) {
        let referee = self.referee.lock().expect("lock").clone();
        let old_nodes = async {
            learn_all(&referee, &self.mesh, &self.app.board).await;
            let answers = self.mesh.ping_peers(PEER_PING_LIMIT).await;
            let old = |id: &ether_mesh::EndpointId| {
                let caps = self.mesh.caps(id).unwrap_or_default();
                !caps.iter().any(|c| c == crate::store_key::CAP_SEAL)
            };
            answers
                .into_iter()
                .filter(|(p, r)| r.is_ok() && old(&p.id))
                .map(|(p, _)| p.name)
                .collect()
        };
        let turn = crate::store_key::settle(
            &referee,
            &self.mesh.cert().deployment,
            &self.app.checkpoint_keys,
            want,
            self.spaces.found_sealed(),
            old_nodes,
        )
        .await;
        let turn = match turn {
            Ok(t) => t,
            Err(e) => {
                let mut said = self.said.lock().expect("lock");
                if *said != e {
                    eprintln!("the key of the store: {e}");
                    *said = e;
                }
                return;
            }
        };
        self.said.lock().expect("lock").clear();
        let was = self.spaces.locked();
        self.spaces.set_sealing(turn);
        match self.spaces.locked() {
            Some(why) => {
                if was.as_ref() != Some(&why) {
                    eprintln!("this node leads no space: {why}");
                }
                let leased = self.leased.lock().expect("lock").clone();
                for space in leased {
                    self.leave(&space).await;
                }
            }
            None if was.is_some() => {
                println!("this node has the key of the store now");
                for space in std::iter::once(DEPLOYMENT).chain(own.iter().map(String::as_str)) {
                    if let Err(e) = self.lease(space.to_string()).await {
                        eprintln!("{space}: lease failed: {e}");
                    }
                }
            }
            None => {}
        }
    }

    /// Joins the lease of `space`, once. The first turn runs before this
    /// returns, for every caller: a call that comes while another one joins
    /// waits for that first turn. If the first turn fails, the space is not
    /// joined, and the next call tries again.
    ///
    /// A node that cannot open the stores joins none: it forwards to the
    /// node that leads the space.
    async fn lease(self: &Arc<Self>, space: String) -> Result<(), Error> {
        if self.spaces.locked().is_some() {
            return Ok(());
        }
        let gate = self
            .joining
            .lock()
            .expect("lock")
            .entry(space.clone())
            .or_default()
            .clone();
        let _joining = gate.lock().await;
        if !self.leased.lock().expect("lock").insert(space.clone()) {
            return Ok(());
        }
        let joined = self.join_lease(space.clone()).await;
        if joined.is_err() {
            self.leased.lock().expect("lock").remove(&space);
        }
        joined
    }

    async fn join_lease(self: &Arc<Self>, space: String) -> Result<(), Error> {
        let store = self.referee.lock().expect("lock").clone();
        let ecfg = self.elector.clone();
        // After a referee error, the next turn waits at least this long,
        // so a turn that is due at once does not spin.
        let after_error = ecfg.ttl / 10;
        let key = format!("spaces/{space}/lease");
        let id = self.mesh.id().to_string();
        let mut elector =
            Elector::new(store, SystemClock::new(), &key, &id, ecfg).with_elder(self.elder.clone());
        let first = elector.tick().await?;
        let (retire_tx, retire) = mpsc::unbounded_channel::<Retire>();
        self.retire
            .lock()
            .expect("lock")
            .insert(space.clone(), retire_tx);
        let (leave_tx, leave) = mpsc::unbounded_channel::<oneshot::Sender<()>>();
        self.leave
            .lock()
            .expect("lock")
            .insert(space.clone(), leave_tx);
        let control = LeaseControl {
            retire,
            leave,
            stopped: self.stopped.clone(),
            after_error,
        };
        // The first turn ends when its role is in: a new leader has opened
        // the space. The lease renews in the meantime.
        let (joined_tx, joined) = oneshot::channel();
        // The check and the start are one step under the lock, so a stop
        // either gets this task or prevents it.
        let late = {
            let mut leases = self.leases.lock().expect("lock");
            if leases.closed {
                Some(elector)
            } else {
                leases.tasks.push(tokio::spawn(run_lease(
                    elector,
                    space,
                    self.spaces.clone(),
                    first,
                    joined_tx,
                    control,
                )));
                None
            }
        };
        if let Some(mut elector) = late {
            // The node stops: give the lease back. Nothing opened the space.
            elector.release().await?;
            return Ok(());
        }
        let _ = joined.await;
        Ok(())
    }

    /// Moves the store (the bucket and the referee) to `job.to`. See
    /// [`Inner::try_move`]; this keeps the state for polling.
    async fn move_store(self: &Arc<Self>, job: crate::storage::Job) {
        let res = self.try_move(job).await;
        self.app.storage.update(|s| {
            s.finished = Some(crate::app::now_ms());
            match res {
                Ok(()) => {
                    s.state = "done".into();
                    s.step = "the store is in its new place".into();
                }
                Err(e) => {
                    s.state = "failed".into();
                    s.error = Some(e);
                }
            }
        });
    }

    /// The move. Until the config is switched, a failure leaves the old
    /// store in use, as it was. One leader at a time throughout:
    ///
    /// 1. The new location passes the connection test and has no store yet;
    ///    no other node is online, and this node leads every lease that is
    ///    not released.
    /// 2. Writes pause (the gate): the led spaces snapshot to the old bucket.
    /// 3. Every object of the old referee and bucket is copied to the new
    ///    location and read back.
    /// 4. The credential (`storage.key`) and then `config.json` switch.
    /// 5. Each lease on the old referee is retired by its leader with a
    ///    conditional write ([`Elector::retire`]): no node takes it again,
    ///    so the old store never gets a second leader.
    /// 6. The node leases the spaces on the new referee: the copied records
    ///    name this node, so it takes them at once with a higher epoch and
    ///    restores each space from the copied snapshot. Writes resume.
    async fn try_move(self: &Arc<Self>, job: crate::storage::Job) -> Result<(), String> {
        use crate::storage;
        let step = |s: &str| {
            let s = s.to_string();
            self.app.storage.update(move |m| m.step = s);
        };
        let (old_referee_loc, old_bucket_loc) = self.app.storage.locations();
        if job.to.public() == old_bucket_loc.public() && job.to.public() == old_referee_loc.public()
        {
            return Err("the store is there already".into());
        }
        let new = job
            .keys
            .open(&job.to, &self.app.storage.ctx())
            .map_err(|e| e.to_string())?;
        let mut passed = Vec::new();
        let mut notes = Vec::new();
        let cred = storage::CredKind::of(&job.to, &job.keys);
        storage::check(&new, cred, &mut passed, &mut notes)
            .await
            .map_err(|e| format!("the new location failed the test: {e}"))?;
        if !new
            .list("spaces/")
            .await
            .map_err(|e| e.to_string())?
            .is_empty()
        {
            return Err(
                "the new location holds an Ether store already: pick an empty container or a new prefix"
                    .into(),
            );
        }
        step("checking the other nodes");
        for p in self.mesh.peers() {
            if self.mesh.ping(p.id).await.is_ok() {
                return Err(format!(
                    "{} is online: stop the other nodes first, move, then set them up with the new location",
                    p.name
                ));
            }
        }
        let referee = self.referee.lock().expect("lock").clone();
        let me = self.mesh.id().to_string();
        // Wait for the joins under way (a new person's space): a space is in
        // `leased` only while its join gate is held or after its first turn,
        // so after taking each gate every leased space has its role. The
        // gates stay held until the move is over, so these spaces do not
        // join again on the old store meanwhile.
        let mut joins = BTreeMap::new();
        let leased: Vec<String> = loop {
            let leased = self.leased.lock().expect("lock").clone();
            let gates: Vec<_> = {
                let joining = self.joining.lock().expect("lock");
                leased
                    .iter()
                    .filter(|s| !joins.contains_key(*s))
                    .filter_map(|s| Some((s.clone(), joining.get(s)?.clone())))
                    .collect()
            };
            if gates.is_empty() {
                break leased.into_iter().collect();
            }
            for (space, gate) in gates {
                joins.insert(space, gate.lock_owned().await);
            }
        };
        let roles = self.spaces.roles.lock().expect("lock").clone();
        for space in &leased {
            if !matches!(roles.get(space), Some(Role::Leader { .. })) {
                return Err(format!(
                    "this node does not lead space {space} now; try again when it does"
                ));
            }
        }
        let lease_keys = lease_keys(&referee).await?;
        for (key, rec) in &lease_keys {
            if rec.holder != me && !rec.released && rec.moved.is_none() {
                return Err(format!(
                    "{key} is held by node {}: stop it, or wait until this node takes over",
                    rec.holder
                ));
            }
        }

        step("pausing writes");
        let _gate = self.spaces.gate.write().await;
        step("saving a snapshot of each space");
        self.spaces.snapshot_all().await?;

        step("copying");
        let bucket = self.spaces.bucket();
        let mut plan: Vec<(Bucket, Vec<String>)> = Vec::new();
        let rk = referee.list("").await.map_err(|e| e.to_string())?;
        let same = old_bucket_loc.public() == old_referee_loc.public();
        let bk = if same {
            Vec::new()
        } else {
            bucket.list("").await.map_err(|e| e.to_string())?
        };
        let total = (rk.len() + bk.len()) as u64;
        self.app.storage.update(|m| m.total = total);
        plan.push((referee.clone(), rk));
        if !same {
            plan.push((bucket.clone(), bk));
        }
        let mut base = 0u64;
        let mut copied: Vec<String> = Vec::new();
        for (from, keys) in &plan {
            let app = self.app.clone();
            let res = storage::copy(from, &new, keys, |n| {
                app.storage.update(|m| m.copied = base + n);
            })
            .await;
            copied.extend(keys.iter().cloned());
            if let Err(e) = res {
                // Take back what this move wrote, so a new try finds the
                // location empty.
                for k in &copied {
                    let _ = new.delete(k).await;
                }
                return Err(e);
            }
            base += keys.len() as u64;
        }

        step("switching the config");
        let dir = self.app.data_dir.clone();
        storage::save_keys(&dir, &job.keys).map_err(|e| format!("save the credential: {e}"))?;
        if dir.join("config.json").exists() {
            let mut cfg =
                crate::config::NodeConfig::load(&dir).map_err(|e| format!("read config: {e}"))?;
            cfg.referee = job.to.clone();
            cfg.bucket = None;
            cfg.save(&dir).map_err(|e| format!("save config: {e}"))?;
        }

        // From here on the new store is the store: what fails is a warning.
        let warn = |w: String| {
            eprintln!("storage move: {w}");
            self.app.storage.update(move |m| m.warnings.push(w));
        };
        step("retiring the old leases");
        let to = job.to.public();
        let retire: Vec<_> = std::mem::take(&mut *self.retire.lock().expect("lock"))
            .into_iter()
            .collect();
        for (space, tx) in retire {
            let (reply, answer) = oneshot::channel();
            if tx.send((to.clone(), reply)).is_err() {
                continue;
            }
            match answer.await {
                Ok(Ok(())) => {}
                Ok(Err(e)) => warn(format!("{space}: retire the old lease: {e}")),
                Err(_) => warn(format!("{space}: the old lease task ended")),
            }
        }
        // The leases that no task of this node held (released ones).
        for (key, _) in lease_keys {
            if let Err(e) = retire_record(&referee, &key, &to).await {
                warn(format!("{key}: retire: {e}"));
            }
        }

        step("starting on the new store");
        *self.referee.lock().expect("lock") = new.clone();
        self.spaces.switch_bucket(new);
        self.leased.lock().expect("lock").clear();
        drop(joins);
        self.app
            .storage
            .set_locations(job.to.clone(), job.to.clone());
        for space in leased {
            if let Err(e) = self.lease(space.clone()).await {
                warn(format!("{space}: lease on the new store: {e}"));
            }
        }
        for n in notes {
            warn(n);
        }
        Ok(())
    }

    async fn handle(&self, req: LocalRequest) -> LocalResponse {
        match req {
            LocalRequest::Status => LocalResponse::Status(self.status().await),
            // A company's Ether pairs no computer: its services find each
            // other through the store.
            LocalRequest::Ticket | LocalRequest::Join(_) if self.app.company() => {
                LocalResponse::Error(crate::entra_sign_in::JOIN_OFF.into())
            }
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
                    local_link: !self.app.base_url_set,
                },
                Err(e) => LocalResponse::Error(e.to_string()),
            },
            LocalRequest::StorageShow => {
                LocalResponse::Storage(Box::new(crate::storage::info(&self.app).await))
            }
            LocalRequest::StorageTest(c) => {
                match crate::storage::test(&c, &self.app.storage.ctx()).await {
                    Ok(r) => LocalResponse::StorageTest(r),
                    Err(e) => LocalResponse::Error(e),
                }
            }
            LocalRequest::StorageMove(c) => match self.app.storage.start(&c) {
                Ok(s) => LocalResponse::StorageMove(s),
                Err(e) => LocalResponse::Error(e),
            },
            LocalRequest::StorageTrustKey(text) => {
                match crate::issuer::trust(&self.app, &text).await {
                    Ok(k) => LocalResponse::Trusted { node: k.node },
                    Err(e) => LocalResponse::Error(e),
                }
            }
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
        let peers = self
            .mesh
            .ping_peers(PEER_PING_LIMIT)
            .await
            .into_iter()
            .map(|(p, r)| PeerStatus {
                id: p.id.to_string(),
                name: p.name,
                problem: r.err().map(|e| e.to_string()),
            })
            .collect();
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

/// A request to retire a lease: the new location, and the answer.
type Retire = (String, oneshot::Sender<Result<(), String>>);

/// What a lease turn acts on: [`Spaces`] on a node; a test puts in its own.
pub(crate) trait LeaseHost: Send + Sync + 'static {
    /// Takes in a new role. A new leader opens the space here: a restore
    /// from the bucket, and file work that can take seconds on a slow disk.
    fn set_role(&self, space: &str, role: Role) -> impl Future<Output = ()> + Send;
    fn leads(&self, space: &str) -> bool;
    /// Ships the last writes of the led spaces.
    fn ship_all(&self) -> impl Future<Output = ()> + Send;
    /// Stops serving the space here.
    fn forget(&self, space: &str);
}

impl LeaseHost for Spaces {
    fn set_role(&self, space: &str, role: Role) -> impl Future<Output = ()> + Send {
        Spaces::set_role(self, space, role)
    }

    fn leads(&self, space: &str) -> bool {
        Spaces::leads(self, space)
    }

    fn ship_all(&self) -> impl Future<Output = ()> + Send {
        Spaces::ship_all(self, false)
    }

    fn forget(&self, space: &str) {
        Spaces::forget(self, space)
    }
}

/// What ends or slows the lease task of a space, besides its own turns.
pub(crate) struct LeaseControl {
    /// The store moved: retire the lease for good.
    retire: mpsc::UnboundedReceiver<Retire>,
    /// This node may no longer hold the space: release the lease.
    leave: mpsc::UnboundedReceiver<oneshot::Sender<()>>,
    stopped: watch::Receiver<bool>,
    /// After a referee error, the next turn waits at least this long, so a
    /// turn that is due at once does not spin.
    after_error: Duration,
}

/// Takes in `role` on a thread of the blocking pool: the open of a space
/// is file and SQLite work that blocks its thread, and on a runtime worker
/// it would hold up the renewals of every other lease of the node.
fn apply_role<H: LeaseHost>(host: &Arc<H>, space: &str, role: Role) -> JoinHandle<()> {
    let (host, space) = (host.clone(), space.to_string());
    let rt = tokio::runtime::Handle::current();
    tokio::task::spawn_blocking(move || rt.block_on(host.set_role(&space, role)))
}

/// The lease task of `space`, after its first turn (`first`). A leader
/// renews at a third of the lease and a follower reads the record each
/// second, also while a role is still going in: the open of a space that
/// takes longer than the lease must not cost the lease. `joined` hears when
/// the first role is in. Roles go in one at a time, in order; a role that
/// comes while one goes in waits, and only the latest one goes in next.
pub(crate) async fn run_lease<S, C, H>(
    mut elector: Elector<S, C>,
    space: String,
    host: Arc<H>,
    first: Role,
    joined: oneshot::Sender<()>,
    mut control: LeaseControl,
) where
    S: ObjectStore,
    C: ether_lease::Clock,
    H: LeaseHost,
{
    let mut told = elector.moved_to().is_some();
    if let Some(to) = elector.moved_to() {
        eprintln!("{space}: {}", moved_note(to));
    }
    let mut joined = Some(joined);
    // The role that went in last or goes in now, and the one that waits.
    let mut applied = first.clone();
    let mut applying = Some(apply_role(&host, &space, first));
    let mut next: Option<Role> = None;
    let mut failed = false;
    loop {
        // A leader renews at a third of the lease; a follower reads the
        // record each second and at the moment it can run out.
        let mut wait = elector.next_tick();
        if failed {
            wait = wait.max(control.after_error);
        }
        tokio::select! {
            _ = async { applying.as_mut().expect("a role goes in").await }, if applying.is_some() => {
                applying = None;
                if let Some(tx) = joined.take() {
                    let _ = tx.send(());
                }
                if let Some(role) = next.take() {
                    applied = role.clone();
                    applying = Some(apply_role(&host, &space, role));
                }
            }
            _ = tokio::time::sleep(wait) => {
                let was = elector.role();
                failed = false;
                match elector.tick().await {
                    Ok(role) => {
                        if let (Role::Leader { epoch }, Role::Follower { .. }, Some(why)) =
                            (&role, &was, elector.took())
                        {
                            println!("space {space}: lease taken, epoch {epoch}: {why}");
                        }
                        if applying.is_some() {
                            next = (role != applied).then_some(role);
                        } else if role != applied || matches!(role, Role::Leader { .. }) {
                            // A leader's role goes in again at each renewal:
                            // a space that a failed restore or a fenced ship
                            // dropped opens again.
                            applied = role.clone();
                            applying = Some(apply_role(&host, &space, role));
                        }
                    }
                    Err(e) => {
                        failed = true;
                        eprintln!("{space}: referee error: {e}");
                    }
                }
                if let (Some(to), false) = (elector.moved_to(), told) {
                    eprintln!("{space}: {}", moved_note(to));
                    told = true;
                }
            }
            Some((to, reply)) = control.retire.recv() => {
                // The store moved: end this lease for good. The move has
                // shipped everything already.
                if let Some(h) = applying.take() {
                    let _ = h.await;
                }
                let _ = reply.send(elector.retire(&to).await.map_err(|e| e.to_string()));
                return;
            }
            Some(done) = control.leave.recv() => {
                // This node may no longer hold the space: ship the last
                // writes and give the lease up, so a node that may hold it
                // takes it. An open that is under way ends first, so it does
                // not serve the space again after this.
                if let Some(h) = applying.take() {
                    let _ = h.await;
                }
                if host.leads(&space) {
                    host.ship_all().await;
                }
                host.forget(&space);
                if let Err(e) = elector.release().await {
                    eprintln!("{space}: release failed: {e}");
                }
                let _ = done.send(());
                return;
            }
            _ = control.stopped.changed() => {
                // Ship the last writes before another node takes over.
                host.ship_all().await;
                if let Err(e) = elector.release().await {
                    eprintln!("{space}: release failed: {e}");
                }
                // An open that is under way claims the manifest: it ends
                // before the stop does, so nothing writes to the store
                // after it. The lease is free already.
                if let Some(h) = applying.take() {
                    let _ = h.await;
                }
                return;
            }
        }
    }
}

fn moved_note(to: &str) -> String {
    format!(
        "the store moved to {to}: this node stays a follower here; set it up with `ether setup --referee {to}` (and its credential)"
    )
}

/// The lease records at a referee, by key.
async fn lease_keys(referee: &Bucket) -> Result<Vec<(String, LeaseRecord)>, String> {
    let mut out = Vec::new();
    let keys = referee.list("spaces/").await.map_err(|e| e.to_string())?;
    for k in keys.into_iter().filter(|k| k.ends_with("/lease")) {
        if let Some((raw, _)) = referee.get(&k).await.map_err(|e| e.to_string())?
            && let Ok(rec) = serde_json::from_slice::<LeaseRecord>(&raw)
        {
            out.push((k, rec));
        }
    }
    Ok(out)
}

/// The leader of `space` by its lease record: its holder, unless the lease
/// was released or moved. For a node that does not take part in the lease.
async fn observe_leader(referee: &Bucket, space: &str) -> Option<String> {
    let (raw, _) = referee.get(&format!("spaces/{space}/lease")).await.ok()??;
    let rec: LeaseRecord = serde_json::from_slice(&raw).ok()?;
    (!rec.released && rec.moved.is_none()).then_some(rec.holder)
}

/// Marks a lease record moved, if it is not yet, with a conditional write.
async fn retire_record(referee: &Bucket, key: &str, to: &str) -> Result<(), String> {
    let Some((raw, v)) = referee.get(key).await.map_err(|e| e.to_string())? else {
        return Ok(());
    };
    let mut rec: LeaseRecord = serde_json::from_slice(&raw).map_err(|e| e.to_string())?;
    if rec.moved.is_some() {
        return Ok(());
    }
    rec.moved = Some(to.to_string());
    rec.beat += 1;
    let data = serde_json::to_vec(&rec).map_err(|e| e.to_string())?;
    referee
        .put(key, &data, Cond::IfMatch(v))
        .await
        .map(|_| ())
        .map_err(|e| e.to_string())
}

pub fn describe(role: &Role) -> String {
    match role {
        Role::Leader { epoch } => format!("leader, epoch {epoch}"),
        Role::Follower { leader: Some(l) } => format!("follower of {l}"),
        Role::Follower { leader: None } => "follower".to_string(),
    }
}

fn serve(
    socket: &str,
    token: String,
    inner: Arc<Inner>,
    mut stopped: watch::Receiver<bool>,
) -> io::Result<JoinHandle<()>> {
    let mut listener = ether_os::socket::Listener::bind(socket)?;
    Ok(tokio::spawn(async move {
        loop {
            tokio::select! {
                res = listener.accept() => {
                    let stream = match res {
                        Ok(Some(stream)) => stream,
                        Ok(None) => return,
                        Err(_) => continue,
                    };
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

/// How often a node checks that its issuer key is published, and reads the
/// list of published keys.
const ISSUER_SYNC_EVERY: Duration = Duration::from_secs(60);

/// Whether the store of `cfg` uses Entra workload identity federation.
fn uses_federation(cfg: &NodeConfig) -> bool {
    let env_federated = || {
        std::env::var("ETHER_AZURE_AUTH")
            .ok()
            .and_then(|v| ether_bucket::EntraMode::parse(&v))
            == Some(ether_bucket::EntraMode::Federated)
    };
    [&cfg.referee, cfg.bucket()]
        .iter()
        .any(|l| match l.azure_entra() {
            Some(e) => e.mode == ether_bucket::EntraMode::Federated,
            None => matches!(l, ether_bucket::Location::Azure(_)) && env_federated(),
        })
}

/// Reads the published issuer keys into the issuer, and publishes this
/// node's key when it is missing or changed.
async fn sync_issuer(spaces: &Spaces, issuer: &crate::issuer::Issuer) {
    use crate::issuer::NodeKey;
    let Ok(keys) = spaces.list::<NodeKey>(DEPLOYMENT, None).await else {
        return;
    };
    let own = issuer.own().clone();
    let published = keys.contains(&own);
    issuer.set_known(keys);
    if !published {
        match spaces.put(DEPLOYMENT, &own).await {
            Ok(()) => issuer.add_known(own),
            Err(e) => spaces.log_failed("issuer: could not publish this node's key", &e),
        }
    }
}

/// Sends this node's issuer key to the leader of the deployment space
/// through each known peer (only the leader applies it), until one takes it.
async fn publish_through_peers(mesh: &Mesh, issuer: &crate::issuer::Issuer) {
    let own = issuer.own().clone();
    let ask = crate::spaces::Ask::Write(crate::model::put_cmd(&own));
    let body = serde_json::to_vec(&ask).expect("asks serialize");
    for p in mesh.peers() {
        let call = mesh.app_call(p.id, DEPLOYMENT, body.clone());
        let Ok(Ok(raw)) = tokio::time::timeout(Duration::from_secs(5), call).await else {
            continue;
        };
        let answer: serde_json::Value = serde_json::from_slice(&raw).unwrap_or_default();
        if answer.get("Ok").is_some() {
            eprintln!(
                "issuer: published this node's key through {}; Entra may take some minutes to see it",
                p.name
            );
            issuer.add_known(own);
            return;
        }
    }
    eprintln!(
        "issuer: this node's key is not published yet; no peer took it. If the store cannot be reached, run `ether issuer-key` here and `ether storage trust-key <key>` as the owner"
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use ether_lease::{Clock, FOLLOW_POLL, MemStore};

    /// A clock on tokio's time, so that the paused test clock moves it.
    #[derive(Clone)]
    struct TokioClock(Instant);

    impl Clock for TokioClock {
        fn now(&self) -> Duration {
            self.0.elapsed()
        }
    }

    type TestStore = ether_store::SpaceStore<crate::model::Model, MemStore>;

    fn a_write(n: u64) -> crate::model::Cmd {
        crate::model::Cmd::Lease {
            id: format!("w{n}"),
            node: "x".into(),
            now: n,
            ttl: 1,
        }
    }

    /// A takeover with the default lease, on the paused clock. The leader
    /// is killed (no release) at ten points of its renewal period, and the
    /// follower reads the record at ten phases of its read period. From the
    /// leader's last renewal to the first write that the new leader accepts
    /// (applied and shipped) takes at least `ttl + grace` (never earlier:
    /// the old lease may still hold) and at most one read period more,
    /// under the 15 s target. The old leader's next ship is fenced.
    #[tokio::test(start_paused = true)]
    async fn a_takeover_with_the_default_lease_is_under_the_target() {
        let cfg = NodeConfig::new(Path::new("referee"), vec![], NetworkKind::Direct);
        let ecfg = elector_config(&cfg);
        let earliest = ecfg.ttl + ecfg.grace;
        let target = Duration::from_secs(15);
        let renew = ecfg.ttl / 3;
        let dir = tempfile::TempDir::new().unwrap();
        let key = "spaces/s/lease";
        let (mut fastest, mut slowest) = (Duration::MAX, Duration::ZERO);
        for phase in 0..10u32 {
            for kill in 0..10u32 {
                let run = phase * 10 + kill;
                let bucket = MemStore::new();
                let clock = TokioClock(Instant::now());
                let mut a = Elector::new(bucket.clone(), clock.clone(), key, "a", ecfg.clone());
                assert_eq!(a.tick().await.unwrap(), Role::Leader { epoch: 1 });
                let renewed = Arc::new(Mutex::new(Instant::now()));
                let path = dir.path().join(format!("a{run}.db"));
                let mut old = TestStore::open(bucket.clone(), "s", 1, &path)
                    .await
                    .unwrap();
                old.write(a_write(1)).unwrap();
                old.ship().await.unwrap();

                // The follower starts at its phase of the read period.
                tokio::time::sleep(FOLLOW_POLL * phase / 10).await;
                let mut b = Elector::new(bucket.clone(), clock.clone(), key, "b", ecfg.clone());
                assert!(matches!(b.tick().await.unwrap(), Role::Follower { .. }));

                // The leader renews as the lease task does, until the kill.
                let leader = {
                    let renewed = renewed.clone();
                    tokio::spawn(async move {
                        loop {
                            tokio::time::sleep(a.next_tick()).await;
                            if a.tick().await.unwrap() == (Role::Leader { epoch: 1 }) {
                                *renewed.lock().unwrap() = Instant::now();
                            }
                        }
                    })
                };
                let kill_at = Instant::now() + Duration::from_secs(20) + renew * kill / 10;
                tokio::spawn(async move {
                    tokio::time::sleep_until(kill_at).await;
                    leader.abort();
                });

                // The follower runs as the lease task does: at its turn it
                // takes the lease, opens the space and accepts a write.
                let accepted = loop {
                    tokio::time::sleep(b.next_tick()).await;
                    if let Role::Leader { epoch } = b.tick().await.unwrap() {
                        assert!(Instant::now() > kill_at, "no takeover from a live leader");
                        let path = dir.path().join(format!("b{run}.db"));
                        let mut new = TestStore::open(bucket.clone(), "s", epoch, &path)
                            .await
                            .unwrap();
                        assert_eq!(new.seq(), 1, "the answered write is there");
                        new.write(a_write(2)).unwrap();
                        new.ship().await.unwrap();
                        break Instant::now();
                    }
                };
                let took = accepted - *renewed.lock().unwrap();
                assert!(took >= earliest, "run {run}: {took:?} is too early");
                assert!(took <= earliest + FOLLOW_POLL, "run {run}: {took:?}");
                assert!(took < target, "run {run}: {took:?}");
                fastest = fastest.min(took);
                slowest = slowest.max(took);

                // One writer: the old leader cannot ship any more.
                old.write(a_write(3)).unwrap();
                assert!(matches!(
                    old.ship().await,
                    Err(ether_store::Error::Fenced {
                        mine: 1,
                        current: 2
                    })
                ));
            }
        }
        // Measured: 12.33 s to 13.0 s with the default 10 s lease.
        assert!(slowest > fastest, "{fastest:?} to {slowest:?}");
    }

    /// A referee in memory that tells each write (each renewal).
    #[derive(Clone)]
    struct Counted {
        inner: MemStore,
        puts: Arc<watch::Sender<u64>>,
    }

    impl ObjectStore for Counted {
        async fn get(
            &self,
            key: &str,
        ) -> Result<Option<(Vec<u8>, ether_lease::Version)>, ether_lease::StoreError> {
            self.inner.get(key).await
        }

        async fn put(
            &self,
            key: &str,
            data: &[u8],
            cond: Cond,
        ) -> Result<ether_lease::Version, ether_lease::StoreError> {
            let v = self.inner.put(key, data, cond).await?;
            self.puts.send_modify(|n| *n += 1);
            Ok(v)
        }

        async fn list(&self, prefix: &str) -> Result<Vec<String>, ether_lease::StoreError> {
            self.inner.list(prefix).await
        }
    }

    /// A host whose first open of a space blocks its thread until the test
    /// lets it go, as a restore on a slow disk does.
    struct StuckOpen {
        release: Mutex<Option<std::sync::mpsc::Receiver<()>>>,
        roles: Mutex<Vec<Role>>,
    }

    impl LeaseHost for StuckOpen {
        async fn set_role(&self, _space: &str, role: Role) {
            if matches!(role, Role::Leader { .. }) {
                let stuck = self.release.lock().unwrap().take();
                if let Some(rx) = stuck {
                    let _ = rx.recv();
                }
            }
            self.roles.lock().unwrap().push(role);
        }

        fn leads(&self, _space: &str) -> bool {
            false
        }

        async fn ship_all(&self) {}

        fn forget(&self, _space: &str) {}
    }

    /// The open of a space that takes longer than the lease does not cost
    /// the lease: while the open blocks its thread, the leader goes on
    /// renewing, and the first turn ends once the open is done. Before,
    /// the lease task waited for the open inside its turn, so an open
    /// longer than the lease (13 to 22 s on a slow CI runner, with the
    /// 10 s default) lost the lead, and the write that waited for its ship
    /// failed with "this node lost the lead".
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_open_longer_than_the_lease_keeps_the_lease() {
        let ecfg = ElectorConfig {
            ttl: Duration::from_secs(3),
            grace: Duration::from_millis(600),
        };
        let referee = Counted {
            inner: MemStore::new(),
            puts: Arc::new(watch::Sender::new(0)),
        };
        let mut puts = referee.puts.subscribe();
        let key = "spaces/s/lease";
        let mut elector = Elector::new(referee.clone(), SystemClock::new(), key, "a", ecfg.clone());
        let first = elector.tick().await.unwrap();
        assert_eq!(first, Role::Leader { epoch: 1 });

        let (release, stuck) = std::sync::mpsc::channel();
        let host = Arc::new(StuckOpen {
            release: Mutex::new(Some(stuck)),
            roles: Mutex::new(Vec::new()),
        });
        let (_retire_tx, retire) = mpsc::unbounded_channel();
        let (_leave_tx, leave) = mpsc::unbounded_channel();
        let (stop, stopped) = watch::channel(false);
        let control = LeaseControl {
            retire,
            leave,
            stopped,
            after_error: ecfg.ttl / 10,
        };
        let (joined_tx, mut joined) = oneshot::channel();
        let task = tokio::spawn(run_lease(
            elector,
            "s".to_string(),
            host.clone(),
            first,
            joined_tx,
            control,
        ));

        // Four renewals after the first write: the open has blocked for
        // longer than the lease by then. The bound only ends a failed run.
        // (The guard of `wait_for` is dropped at once: it would hold up the
        // next renewal.)
        let renewed = tokio::time::timeout(ecfg.ttl * 4, puts.wait_for(|n| *n >= 5))
            .await
            .is_ok_and(|r| r.is_ok());
        assert!(
            renewed,
            "the lease did not renew while the open was under way"
        );
        assert!(
            matches!(joined.try_recv(), Err(oneshot::error::TryRecvError::Empty)),
            "the first turn ends only when the open is done"
        );
        let (raw, _) = referee.get(key).await.unwrap().unwrap();
        let record: LeaseRecord = serde_json::from_slice(&raw).unwrap();
        assert_eq!((record.holder.as_str(), record.epoch), ("a", 1));
        assert!(record.beat >= 4, "{record:?}");

        release.send(()).unwrap();
        joined.await.unwrap();
        assert!(
            host.roles
                .lock()
                .unwrap()
                .iter()
                .all(|r| *r == Role::Leader { epoch: 1 }),
            "the lease was never lost"
        );
        stop.send(true).unwrap();
        task.await.unwrap();
        let (raw, _) = referee.get(key).await.unwrap().unwrap();
        let record: LeaseRecord = serde_json::from_slice(&raw).unwrap();
        assert!(record.released && record.epoch == 1, "{record:?}");
    }

    /// A node that stopped (or was aborted) writes nothing to the led
    /// stores any more, also when a join of a lease ends after that. The
    /// lease task of such a join found the node stopped, and shipped the
    /// led spaces while a backup copied them: the copy had the new manifest
    /// without the log segment that it names ("missing segment").
    #[tokio::test(flavor = "multi_thread")]
    async fn a_join_that_ends_after_the_stop_ships_nothing() {
        for abort in [false, true] {
            let tmp = tempfile::TempDir::new().unwrap();
            let dir = tmp.path().join("node");
            let owner = ether_trust::OwnerKey::generate();
            let id = ether_mesh::node_id(&dir).unwrap().to_string();
            let all = ether_trust::Spaces::All;
            let member = Membership {
                trust: ether_trust::TrustRoot {
                    deployment: "dep".into(),
                    owners: vec![owner.id()],
                },
                cert: owner.certify(&ether_trust::CertBody::new("dep", &id, "n", all, 0)),
            };
            let mut cfg = NodeConfig::new(tmp.path().join("store"), vec![], NetworkKind::Direct);
            cfg.http = "127.0.0.1:0".into();
            cfg.slots = 0;
            let wall = ether_trust::ManualWall::new(0);
            let node = Node::start(&dir, &cfg, Some(member), wall).await.unwrap();
            let inner = node.inner.clone();
            if abort {
                node.abort().await;
            } else {
                node.stop().await;
            }

            // A write that no ship took: a late ship would show it.
            let led = inner.spaces.led_store(DEPLOYMENT).expect("led");
            led.lock().await.write(a_write(1)).unwrap();
            let before = led.lock().await.shipped_seq();

            inner.lease("late".into()).await.unwrap();
            let late = std::mem::take(&mut inner.leases.lock().unwrap().tasks);
            let started = late.len();
            for t in late {
                t.await.unwrap();
            }
            assert_eq!(led.lock().await.shipped_seq(), before, "abort: {abort}");
            assert_eq!(started, 0, "abort: {abort}");
            // The late lease is free for the next node.
            let bucket = inner.referee.lock().unwrap().clone();
            let (raw, _) = bucket.get("spaces/late/lease").await.unwrap().unwrap();
            let record: LeaseRecord = serde_json::from_slice(&raw).unwrap();
            assert!(record.released, "{record:?}");
        }
    }

    #[test]
    fn the_phases_of_a_stop_make_one_line() {
        let mut p = Phases::new("stop");
        p.push("http", Duration::from_millis(3));
        p.push("mesh", Duration::from_millis(100));
        assert_eq!(p.line(), "stop: http 3 ms, mesh 100 ms (total 103 ms)");
        assert!(MESH_ALONE < STOP_DRAIN);
    }

    /// The service managers wait longer than a stop with the default config
    /// can take, with room to spare.
    #[test]
    fn the_service_stop_timeout_covers_the_stop_bound() {
        let cfg = NodeConfig::new(Path::new("referee"), vec![], NetworkKind::Direct);
        assert_eq!(cfg.stop_bound(), Duration::from_secs(16));
        assert!(cfg.stop_bound() + Duration::from_secs(10) <= SERVICE_STOP_TIMEOUT);
    }

    /// The links use the port that the node listens on; an address for all
    /// interfaces is `localhost` here, and nothing else is guessed.
    #[test]
    fn the_local_base_url_follows_the_listen_address() {
        let at = |s: &str| local_base_url(s.parse().unwrap());
        assert_eq!(at("127.0.0.1:4747"), "http://127.0.0.1:4747");
        assert_eq!(at("0.0.0.0:8080"), "http://localhost:8080");
        assert_eq!(at("[::]:9000"), "http://localhost:9000");
        assert_eq!(at("192.168.1.20:4747"), "http://192.168.1.20:4747");
    }

    /// On a terminal the recovery key is printed. Else it goes to a private
    /// file in the data folder, and the output has only its path.
    #[test]
    fn the_recovery_key_stays_out_of_logs() {
        let dir = tempfile::TempDir::new().unwrap();
        let key = "ether-recovery-1-secret";

        let shown = show_recovery(key, "dep1", dir.path(), true).unwrap();
        assert!(shown.contains(key));
        assert!(!dir.path().join("recovery-key-dep1.txt").exists());

        let shown = show_recovery(key, "dep2", dir.path(), false).unwrap();
        let path = dir.path().join("recovery-key-dep2.txt");
        assert!(!shown.contains(key), "{shown}");
        assert!(shown.contains(&path.display().to_string()), "{shown}");
        assert!(shown.contains("Move it somewhere safe"), "{shown}");
        assert_eq!(fs::read_to_string(&path).unwrap(), format!("{key}\n"));
        // Windows has no mode: `None`.
        let mode = ether_os::files::mode(&path).unwrap();
        assert_eq!(mode.unwrap_or(0o600), 0o600);
        // A second key never overwrites a saved one.
        assert!(show_recovery("other", "dep2", dir.path(), false).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), format!("{key}\n"));
    }

    /// `--name` wins; else the computer's name; in a container `HOSTNAME`
    /// is the container ID, which is why `--name` is there.
    #[test]
    fn the_node_name_is_the_flag_else_the_host_name() {
        let env = |vars: &'static [(&'static str, &'static str)]| {
            move |k: &str| {
                vars.iter()
                    .find(|(n, _)| *n == k)
                    .map(|(_, v)| v.to_string())
            }
        };
        let container = env(&[("HOSTNAME", "3f2a9c1d7e44")]);
        assert_eq!(node_name(Some("node-a".into()), container), "node-a");
        assert_eq!(node_name(None, container), "3f2a9c1d7e44");
        assert_eq!(node_name(Some("  ".into()), container), "3f2a9c1d7e44");
        let windows = env(&[("COMPUTERNAME", "DESK"), ("HOSTNAME", "x")]);
        assert_eq!(node_name(None, windows), "DESK");
        assert_eq!(node_name(None, env(&[])), "this computer");
    }

    #[test]
    fn a_node_record_without_capacity_still_reads() {
        let owner = ether_trust::OwnerKey::generate();
        let cert = owner.certify(&ether_trust::CertBody::new(
            "dep",
            "node",
            "a node",
            ether_trust::Spaces::All,
            0,
        ));
        // The ed25519 base point: a valid public key.
        let mut key = [0x66u8; 32];
        key[0] = 0x58;
        let id = ether_mesh::EndpointId::from_bytes(&key).expect("a key");
        let rec = NodeRecord {
            cert,
            addr: ether_mesh::EndpointAddr::new(id),
            capacity: None,
        };
        let old = serde_json::to_value(&rec).expect("json");
        assert!(old.get("capacity").is_none(), "no field when unknown");
        let back: NodeRecord = serde_json::from_value(old.clone()).expect("an old record reads");
        assert!(back.capacity.is_none());

        let mut with = old;
        with["capacity"] = serde_json::json!({
            "slots": 4, "free": 3, "kinds": ["docker"], "images": ["img"],
            "labels": ["gpu"], "repos": []
        });
        let back: NodeRecord = serde_json::from_value(with).expect("a new record reads");
        let c = back.capacity.expect("capacity");
        assert_eq!((c.slots, c.free), (4, 3));
        assert_eq!(c.kinds, vec![SandboxKind::Docker]);
        assert_eq!(c.labels, vec!["gpu".to_string()]);
    }
}
