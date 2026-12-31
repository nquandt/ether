//! The start of a node: it makes each feature, connects them, takes the leases,
//! and starts the loops. The order matters, and the comments say why.

use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ether_cluster::leases::{Leases, observe_leader};
use ether_cluster::node_record::{NODE_RECORD_EVERY, find, learn_all, publish};
use ether_config::config::{NetworkKind, NodeConfig};
use ether_core::spaces::{CAP_REQ, Forwarded, Spaces};
use ether_data::model::DEPLOYMENT;
use ether_install::folder::{LOCK_FILE, LocalInfo, find_web};
use ether_lease::ElectorConfig;
use ether_mesh::{Mesh, MeshConfig, Network};
use ether_os::files::Locked;
use ether_run::runner::Runner;
use ether_trust::{Membership, Wall};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;

use super::socket::{new_token, serve};
use super::{Inner, Node, Phases, local_base_url};
use crate::Error;
use crate::app::App;
use crate::local::socket_name;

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
        hook: ether_core::spaces::OpenHook,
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
        group: Arc<dyn ether_sandbox::sandbox::SandboxGroup>,
    ) -> Result<Self, Error> {
        Self::start_hooked(dir, cfg, member, wall, None, Some(group)).await
    }

    async fn start_hooked(
        dir: &Path,
        cfg: &NodeConfig,
        member: Option<Membership>,
        wall: impl Wall + Clone,
        hook: Option<ether_core::spaces::OpenHook>,
        group: Option<Arc<dyn ether_sandbox::sandbox::SandboxGroup>>,
    ) -> Result<Self, Error> {
        let mut phases = Phases::new("start");
        let began_ms = ether_data::util::now_ms();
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
        let member = ether_operations::certs::at_start(
            dir,
            cfg.base_url.as_deref(),
            &cfg.referee,
            member,
            &wall,
        )
        .await;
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
            Ok(a) => ether_install::supervised::bind(a).await?,
            Err(_) => tokio::net::TcpListener::bind(&cfg.http).await?,
        };
        let http = listener.local_addr()?;
        // The model gateway: a listener of its own, loopback by default (see
        // `gateway_http` in the config), so a tunnel to `http` never serves
        // it.
        let gateway_listeners = crate::gateway::bind(&cfg.gateway_addrs()).await?;
        let gateway = gateway_listeners[0].local_addr()?;
        phases.mark("store and ports");
        let base_url = match &cfg.base_url {
            Some(u) => u.clone(),
            None => local_base_url(http),
        };
        // The node's issuer, for a store with Entra federation: its key
        // signs the node's client assertions.
        let issuer = Arc::new(ether_operations::issuer::Issuer::load(
            dir,
            &base_url,
            &mesh.cert().deployment,
            &mesh.id().to_string(),
        )?);
        let open_ctx = ether_bucket::OpenCtx {
            signer: Some(issuer.clone() as Arc<dyn ether_bucket::AssertionSigner>),
            clock: None,
        };
        let bucket = ether_operations::storage::open(dir, cfg.bucket(), &open_ctx)?;
        let referee = ether_operations::storage::open(dir, &cfg.referee, &open_ctx)?;
        let referee = Arc::new(Mutex::new(referee));
        let spaces = Spaces::new(mesh.clone(), bucket, dir.join("spaces"));
        if let Some(hook) = hook {
            spaces.on_open(hook);
        }
        let container =
            ether_config::container::enabled(false, &ether_config::container::process_env);
        let mut caps = vec![
            CAP_REQ.to_string(),
            crate::forward::CAP_PROOF.to_string(),
            ether_keys::store_key::CAP_SEAL.to_string(),
            ether_audit::CAP_AUDIT.to_string(),
            ether_files::CAP_FILES.to_string(),
            ether_local_sessions::CAP_LOCAL.to_string(),
            ether_local_sessions::CAP_COMPUTERS.to_string(),
            ether_import::CAP_IMPORT.to_string(),
            ether_feeds::CAP_PRIVATE_FEEDS.to_string(),
            ether_projects::CAP_DIRECTORY.to_string(),
            ether_automation::CAP_WORK_SOURCE.to_string(),
        ];
        if ether_dictation::supported(container) {
            caps.push(ether_dictation::CAP_SPEECH.to_string());
        }
        mesh.set_caps(caps);
        let web_dir = cfg
            .web
            .clone()
            .or_else(find_web)
            .filter(|d| d.join("index.html").exists());
        let (stop, stopped) = watch::channel(false);
        let entra = ether_sign_in::entra_sign_in::from_config(
            cfg.entra.as_ref(),
            &ether_config::container::process_env,
        )?;
        let setting = match &cfg.checkpoint_key {
            Some(k) => Some(k.clone()),
            None => ether_config::container::process_env(ether_sandbox::names::ENV_KEY)
                .map(ether_core::checkpoint::CheckpointKey::try_from)
                .transpose()
                .map_err(|e| format!("{}: {e}", ether_sandbox::names::ENV_KEY))?,
        };
        let from = ether_keys::checkpoint_key::Sources {
            setting,
            entra: entra.clone(),
            vault: cfg.vault_checkpoint_key.clone(),
            make: cfg.make_checkpoint_key,
        };
        let checkpoint_keys = Arc::new(ether_keys::checkpoint_key::Keys::load(
            dir,
            &mesh.cert(),
            from,
        )?);
        mesh.set_app(Arc::new(ether_keys::checkpoint_key::Handler {
            keys: checkpoint_keys.clone(),
            next: Forwarded(spaces.clone()),
        }));
        let slots = ether_run_sandboxes::slots::Slots::new(cfg.slots, cfg.sandbox_image_missing);
        let core = Arc::new(ether_core::facts::Core {
            spaces: spaces.clone(),
            node_id: mesh.id().to_string(),
            node_name: mesh.name().to_string(),
            data_dir: dir.to_path_buf(),
            base_url,
            base_url_set: cfg.base_url.is_some(),
            version: env!("CARGO_PKG_VERSION"),
            clock: ether_core::facts::wall_clock(),
            stopped: stopped.clone(),
            deployment_id: mesh.cert().deployment.clone(),
            company: entra.is_some(),
            refusals: Default::default(),
        });
        let sign_in = match &entra {
            Some(entra) => ether_http::SignIn::Company(Arc::new(ether_people::EntraGroups {
                core: core.clone(),
                entra: entra.clone(),
            })),
            None => ether_http::SignIn::Personal,
        };
        #[expect(clippy::disallowed_methods, reason = "the gate of the node")]
        let gate = ether_http::Gate::new(core.clone(), sign_in)?;
        let dictations = ether_dictation::Dictations::new(
            core.clone(),
            gate.clone(),
            Arc::new(ether_http::MeshNodes(core.clone())),
            container,
        );
        let credentials = ether_identity::Credentials::new(
            core.clone(),
            cfg.git_hosts.clone(),
            entra.clone(),
            cfg.roles.gateway,
        );
        let audit = ether_audit::Audit::new(core.clone(), gate.clone(), cfg.audit_days);
        let files = ether_files::Files::new(core.clone(), gate.clone());
        let import = ether_import::Import::new(core.clone(), gate.clone());
        let outbox = ether_outbox::Outbox::new(core.clone(), credentials.clone());
        let projects =
            ether_projects::Projects::new(core.clone(), gate.clone(), credentials.clone());
        let git_gateway = ether_egress::GitGateway::new(core.clone(), credentials.clone());
        let connections = ether_connections::Connections::new(gate.clone(), credentials.clone());
        let model_hosts = ether_model_hosts::ModelHosts::new(
            cfg.copilot_hosts.clone(),
            ether_model_gateway::SILENCE,
        );
        let models = ether_models::Models::new(core.clone(), gate.clone(), model_hosts.clone());
        let notifications = ether_notifications::Notifications::new(
            core.clone(),
            gate.clone(),
            Arc::new(crate::notifications::Inbox(core.clone())),
        );
        let configured_public_hosts: Vec<String> = cfg
            .egress
            .all_feeds()
            .unwrap_or_default()
            .into_iter()
            .map(|feed| feed.host)
            .collect();
        let public_hosts_locked = public_hosts_locked(&cfg.egress);
        let private_feeds = ether_feeds::PrivateFeeds::with_public_hosts(
            core.clone(),
            gate.clone(),
            cfg.egress.resolve.clone(),
            public_hosts_locked,
            configured_public_hosts,
        );
        let updater = Arc::new(ether_install::update::Updater::new(
            cfg.update_program
                .clone()
                .or_else(ether_install::update::program_dir),
            ether_install::update::supervisor(),
            cfg.update_seed.clone(),
            ether_data::util::now_ms(),
            cfg.roles.into(),
            {
                let slots = slots.clone();
                Box::new(move || slots.running())
            },
        ));
        let keeper = ether_run_sandboxes::kept::Keeper::new(
            cfg.sandbox_warm_ms,
            cfg.sandbox_keep_ms,
            cfg.sandbox_kept_max,
            cfg.sandbox_typing_ms,
        );
        let operations = ether_operations::Operations::new(
            core.clone(),
            gate.clone(),
            ether_operations::Parts {
                locations: (cfg.referee.clone(), cfg.bucket().clone()),
                referee: referee.clone(),
                issuer: issuer.clone(),
                wall: wall_now,
                sandboxes: Arc::new(crate::operations::Sandboxes {
                    slots: slots.clone(),
                    keeper: keeper.clone(),
                }),
                updater: crate::operations::updater(core.clone(), updater.clone()),
                service: cfg.roles.into(),
                slots: cfg.slots,
            },
        );
        let ending = operations.clone();
        let problems = ether_problems::Problems::new(
            core.clone(),
            Arc::new(move || {
                let operations = ending.clone();
                Box::pin(async move { ether_operations::certs::ending(&operations).await })
            }),
        );
        let tools = ether_tools::Tools::new(
            core.clone(),
            gate.clone(),
            Arc::new(crate::tools::Files(core.clone())),
            Arc::new(crate::tools::Computers(operations.clone())),
        );
        let wake_prs = Arc::<tokio::sync::Notify>::default();
        let wake_runs = Arc::<tokio::sync::Notify>::default();
        let step_files = ether_checkpoints::StepFiles::new(core.clone(), checkpoint_keys.clone());
        let model_gateway = ether_model_gateway::ModelGateway::new(
            core.clone(),
            model_hosts.clone(),
            Arc::new(crate::tools::Calls(tools.clone())),
        );
        let runner_link = ether_runner_link::RunnerLink::new(
            core.clone(),
            model_gateway.clone(),
            git_gateway.clone(),
            step_files.clone(),
            wake_runs.clone(),
        );
        let sandboxes = ether_run_sandboxes::RunSandboxes::new(
            core.clone(),
            slots,
            keeper,
            runner_link.clone(),
            wake_runs.clone(),
            ether_run_sandboxes::Does {
                gateway: cfg.roles.gateway,
                control: cfg.roles.control,
            },
            {
                let updater = updater.clone();
                move || updater.draining()
            },
        );
        // What a removal of a person asks of the other features is in the app too.
        let app = Arc::new_cyclic(|app| {
            let people = ether_people::People::new(
                core.clone(),
                gate.clone(),
                credentials.clone(),
                Arc::new(crate::people::Leavers(app.clone())),
            );
            let local_sessions = crate::local_sessions::new(app, &core, &gate, cfg.gateway_limits);
            let helpers = ether_helpers::Helpers::new(
                core.clone(),
                step_files.clone(),
                credentials.clone(),
                wake_runs.clone(),
            );
            let runs = Arc::new(ether_run::Runs {
                core: core.clone(),
                gate: gate.clone(),
                credentials: credentials.clone(),
                sandboxes: sandboxes.clone(),
                helpers: helpers.clone(),
                step_files: step_files.clone(),
                runner_link: runner_link.clone(),
                private_feeds: Arc::new(crate::egress::Feeds(private_feeds.clone())),
                tools: crate::tools::OF_RUNS,
                wake_runs: wake_runs.clone(),
                wake_notifications: Default::default(),
                wake_outbox: outbox.kick.clone(),
                runner: Default::default(),
            });
            let pr_watch = ether_pr_watch::PrWatch::new(core.clone(), credentials.clone());
            App {
                automation: ether_automation::Automation::new(
                    core.clone(),
                    gate.clone(),
                    credentials.clone(),
                    Arc::new(crate::people::Starters(people.clone())),
                    wake_prs.clone(),
                ),
                model_gateway,
                tools,
                threads: ether_threads::Threads::new(
                    core.clone(),
                    gate.clone(),
                    Arc::new(crate::threads::Terminals(local_sessions.clone())),
                    wake_runs.clone(),
                    outbox.kick.clone(),
                ),
                helpers,
                runs,
                step_files,
                people,
                local_sessions,
                core,
                gate,
                audit,
                files,
                import,
                projects,
                sandboxes,
                web_dir,
                credentials,
                git_gateway,
                connections,
                models,
                model_hosts,
                gateway_limits: cfg.gateway_limits,
                shelf: crate::get::Shelf::default(),
                updater,
                operations,
                outbox,
                problems,
                pr_watch,
                private_feeds,
                notifications,
                dictations,
                wake_prs,
                entra,
                checkpoint_keys,
                roles: cfg.roles,
                wake_runs,
                traffic: Default::default(),
                runner_link,
            }
        });
        // What this node offers runs, from its config; the group's probe
        // fills in the kinds and images it really has.
        // A node with no gateway role offers runs nothing.
        if let Some(c) = crate::node_group::configured_capacity(cfg).filter(|_| cfg.roles.gateway) {
            app.sandboxes.slots.board.set_mine(c);
        }
        mesh.set_http(Arc::new(crate::forward::Leader::new(app.clone())));
        if app.company() {
            mesh.close_joins();
        }
        // The egress gateway: the local group's proxy hands it the calls to
        // the ruled hosts, and the gateway listener the ones that the ACA
        // egress proxy rewrote (see `ether_egress`).
        let egress = crate::egress::gateway(&app, &mesh.cert().deployment, cfg.egress.clone());

        let inner = Arc::new(Inner {
            mesh: mesh.clone(),
            spaces: spaces.clone(),
            app: app.clone(),
            leases: Leases::new(
                mesh.clone(),
                spaces.clone(),
                referee,
                elector_config(cfg),
                stopped.clone(),
            ),
            said: Default::default(),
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
                let router = crate::gateway::service(app.clone(), Some(egress.clone()));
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
            ether_operations::issuer::publish_through_peers(&mesh, &issuer).await;
        }
        // Auto-join: this node's record in the referee, and the lookup of a
        // node that is not a peer yet by its record.
        {
            let referee = inner.leases.referee();
            if let Err(e) = publish(&referee, &mesh, app.operations.sandboxes.mine()).await {
                eprintln!("the node record: {e}");
            }
            let weak = Arc::downgrade(&inner);
            spaces.on_unknown(Arc::new(move |id| {
                let weak = weak.clone();
                Box::pin(async move {
                    let Some(inner) = weak.upgrade() else {
                        return false;
                    };
                    let referee = inner.leases.referee();
                    find(&referee, &inner.mesh, &inner.app.sandboxes.slots.board, id).await
                })
            }));
            // The leader of a space that this node does not hold, from its
            // lease record.
            let weak = Arc::downgrade(&inner);
            spaces.on_observe(Arc::new(move |space| {
                let weak = weak.clone();
                Box::pin(async move {
                    let inner = weak.upgrade()?;
                    let referee = inner.leases.referee();
                    observe_leader(&referee, &space).await
                })
            }));
        }
        // The key for saved secret files, before the first run can start.
        {
            let referee = inner.leases.referee();
            let learn = learn_all(&referee, &mesh, &app.sandboxes.slots.board);
            app.checkpoint_keys.sync(&referee, &mesh, learn).await;
        }
        // The key of the stores, before the first of them opens.
        let seal_store = match cfg.seal_store {
            Some(s) => Some(s),
            None => ether_config::container::process_env(ether_keys::store_key::ENV)
                .map(|v| ether_keys::store_key::parse_switch(&v))
                .transpose()?,
        };
        inner.settle_store_key(seal_store, &cfg.spaces).await;
        // In a container a second copy of this node may run. Before the first
        // lease: this copy must know then whether an older one works.
        let me = ether_cluster::handover::Ask {
            instance: ether_lease::process_instance().into(),
            started: began_ms,
        };
        let listed = app.updater.supervisor == ether_install::update::Supervisor::Image;
        if listed {
            let referee = inner.leases.referee();
            let id = mesh.id().to_string();
            match ether_cluster::handover::enter(&referee, &id, &me).await {
                Ok(elder) => inner
                    .leases
                    .elder
                    .store(elder, std::sync::atomic::Ordering::SeqCst),
                Err(e) => {
                    ether_data::log::log_line(&format!("the list of the copies of this node: {e}"))
                }
            }
        }
        phases.mark("node record");
        // Every member serves the deployment space.
        inner.leases.lease(DEPLOYMENT.to_string()).await?;
        for space in &cfg.spaces {
            inner.leases.lease(space.clone()).await?;
        }
        phases.mark("leases");

        let mut tasks = Vec::new();
        if inner.leases.elder.load(std::sync::atomic::Ordering::SeqCst) {
            let (inner, me, mut stopped) = (inner.clone(), me.clone(), stopped.clone());
            tasks.push((
                "the watch of an older copy",
                tokio::spawn(async move {
                    let referee = inner.leases.referee();
                    let id = inner.mesh.id().to_string();
                    tokio::select! {
                        _ = ether_cluster::handover::watch_elder(&referee, &id, &me, &inner.leases.elder) => {}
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
                                let referee = inner.leases.referee();
                                ether_operations::certs::turn(&inner.app.operations).await;
                                let capacity = inner.app.operations.sandboxes.mine();
                                if let Err(e) = publish(&referee, &inner.mesh, capacity).await {
                                    eprintln!("the node record: {e}");
                                }
                                learn_all(&referee, &inner.mesh, &inner.app.sandboxes.slots.board).await;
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
                                if let Err(e) = inner.leases.lease(space.clone()).await {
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
            tokio::spawn(ether_people::run(app.people.clone(), stopped.clone())),
        ));
        // The audit records that are too old.
        tasks.push((
            "the old audit records",
            tokio::spawn(ether_audit::run(app.audit.clone(), stopped.clone())),
        ));
        // Keep this node's issuer key in the deployment space, and the list of
        // published keys up to date, for the JWKS.
        tasks.push((
            "the issuer keys",
            tokio::spawn(ether_operations::issuer::run(
                spaces.clone(),
                issuer.clone(),
                stopped.clone(),
            )),
        ));
        // Moves of the store, one at a time.
        {
            let (tx, mut jobs) = mpsc::unbounded_channel();
            app.operations.storage.on_job(tx);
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
        // the same group (see `ether_run_sandboxes::remote`).
        let mut egress_local = false;
        let local_group = match group {
            Some(g) => Some(g),
            None => {
                let proxy = ether_sandbox::sandbox::egress::EgressProxy::new();
                // Only a gateway node serves a sandbox (see `ether_egress`).
                if cfg.egress.intercept && cfg.roles.gateway {
                    egress_local = proxy.set_hooks(egress.clone());
                }
                crate::node_group::local_group(cfg, dir, proxy)
                    .map(|g| g as Arc<dyn ether_sandbox::sandbox::SandboxGroup>)
            }
        };
        if let Some(group) = local_group.clone() {
            let deployment = mesh.cert().deployment.clone();
            let node = mesh.id().to_string();
            let kind = cfg.sandbox;
            tasks.push((
                "the sandbox group",
                tokio::spawn(ether_run_sandboxes::group::run(
                    app.sandboxes.clone(),
                    group,
                    kind,
                    deployment,
                    node,
                    stopped.clone(),
                )),
            ));
            // The sandboxes that stay between turns.
            tasks.push((
                "the kept sandboxes",
                tokio::spawn(
                    app.sandboxes
                        .keeper
                        .clone()
                        .run(app.sandboxes.clone(), stopped.clone()),
                ),
            ));
            if cfg.sandbox_image_missing {
                tasks.push((
                    "the sandbox image",
                    tokio::spawn(ether_run_sandboxes::sandbox_image::fetch(
                        app.sandboxes.clone(),
                        cfg.sandbox,
                        cfg.msb_home.clone(),
                        stopped.clone(),
                    )),
                ));
            }
        }
        // The Inbox items of what a person must correct.
        tasks.push((
            "the Inbox problems",
            tokio::spawn(ether_problems::run(app.problems.clone(), stopped.clone())),
        ));
        // The outbox: the outside effects of the spaces that this node leads.
        if cfg.outbox {
            tasks.push((
                "the outbox",
                ether_outbox::spawn(app.outbox.clone(), stopped.clone()),
            ));
        }
        // The runner, and next to it the ticks of the features: some of them
        // start runs, so they end with it.
        let (runner_stop, runner) = {
            let pr_poll = Duration::from_millis(cfg.pr_poll_ms);
            let runner = Arc::new(Runner {
                app: app.runs.clone(),
                sandbox: cfg.sandbox,
                gateway: ether_sandbox::harness::gateway_base(cfg.sandbox, gateway.port()),
                run_lease: Duration::from_millis(cfg.run_lease_ms),
                turn: crate::ticks::turn(pr_poll),
                msb_home: cfg.msb_home.clone(),
                gateway_limits: cfg.gateway_limits,
                git_limits: cfg.git_limits,
                git_mirror: cfg.git_mirror.then(|| app.data_dir.join("git-mirror")),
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
            let _ = app.runs.runner.set(Arc::downgrade(&runner));
            let (tx, rx) = watch::channel(false);
            let ticks =
                crate::ticks::run(crate::ticks::of(&app, cfg.scheduler, pr_poll), rx.clone());
            let all = async move {
                tokio::join!(runner.run(rx), ticks);
            };
            (tx, tokio::spawn(all))
        };

        // Self-update. The node counts as healthy (an update is confirmed)
        // once the whole start has worked.
        let (ready, started) = tokio::sync::oneshot::channel::<()>();
        tasks.push((
            "the updater",
            tokio::spawn(
                app.updater
                    .clone()
                    .run(app.core.clone(), started, stopped.clone()),
            ),
        ));

        let token = new_token();
        ether_os::files::write_private(&dir.join("local.token"), token.as_bytes())?;
        let socket = socket_name(dir, &inner.mesh.id().to_string());
        let server = serve(&socket, token, inner.clone(), stopped)?;
        let info = serde_json::to_vec(&LocalInfo {
            socket: socket.clone(),
        })?;
        fs::write(dir.join("local.json"), info)?;
        phases.mark("tasks and socket");
        ether_data::log::log_line(&phases.line());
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
}

/// Takes the lock of the data folder, or says that another node holds it.
fn lock_data_dir(dir: &Path) -> Result<Locked, Error> {
    fs::create_dir_all(dir)?;
    let file = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join(LOCK_FILE))?;
    match file.try_lock() {
        Ok(()) => Ok(Locked::new(file)),
        Err(fs::TryLockError::WouldBlock) => {
            Err(format!("another node runs on the data folder {}", dir.display()).into())
        }
        Err(fs::TryLockError::Error(e)) => Err(e.into()),
    }
}

/// The lease of each space, from the node config: `space_lease_ms`, and a
/// fifth more before a takeover (see `docs/install.md`, "Failover").
pub(crate) fn elector_config(cfg: &NodeConfig) -> ElectorConfig {
    ElectorConfig {
        ttl: Duration::from_millis(cfg.space_lease_ms),
        grace: Duration::from_millis(cfg.space_lease_ms / 5),
    }
}

fn public_hosts_locked(egress: &ether_egress::settings::EgressConfig) -> bool {
    !egress.packages.trim().eq_ignore_ascii_case("all") || !egress.feeds.is_empty()
}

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

#[cfg(test)]
mod tests {
    use super::*;
    use ether_lease::{Clock, Elector, FOLLOW_POLL, MemStore, Role};
    use tokio::time::Instant;

    /// A clock on tokio's time, so that the paused test clock moves it.
    #[derive(Clone)]
    struct TokioClock(Instant);

    impl Clock for TokioClock {
        fn now(&self) -> Duration {
            self.0.elapsed()
        }
    }

    type TestStore = ether_store::SpaceStore<ether_data::model::Model, MemStore>;

    #[test]
    fn public_host_defaults_respect_the_local_and_container_settings() {
        let local = ether_egress::settings::EgressConfig::local();
        assert!(!public_hosts_locked(&local));
        assert!(!local.all_feeds().unwrap().is_empty());

        let container = ether_egress::settings::EgressConfig::default();
        assert!(public_hosts_locked(&container));
        assert!(container.all_feeds().unwrap().is_empty());

        let mut closed = local.clone();
        closed.packages = "none".into();
        assert!(public_hosts_locked(&closed));
        assert!(closed.all_feeds().unwrap().is_empty());

        let mut configured = local;
        configured.feeds.push(ether_egress::settings::FeedHost {
            host: "mirror.example.com".into(),
            path: None,
            upstream: None,
        });
        assert!(public_hosts_locked(&configured));
        assert!(
            configured
                .all_feeds()
                .unwrap()
                .iter()
                .any(|f| f.host == "mirror.example.com")
        );
    }

    fn a_write(n: u64) -> ether_data::model::Cmd {
        ether_data::model::Cmd::Lease {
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
}
