//! The Ether CLI.
//!
//! - `ether setup` writes the node config and makes the node key.
//! - `ether run` runs the node: the mesh, the leases and the local socket.
//! - `ether status`, `ether ticket`, `ether join` and `ether remove` talk to
//!   the running node over its local socket.
//! - `ether owner` stands in for the owner's device until the web client
//!   exists (build step 8). Run it on the owner's computer, never on a shared
//!   node: it holds the owner key.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use clap::{Parser, Subcommand, ValueEnum};
use ether::local::call;
use ether::{
    LocalRequest, LocalResponse, NetworkKind, Node, NodeConfig, default_data_dir, secure_dir,
};
use ether_bucket::Location;
use ether_mesh::{EndpointId, node_id};
use ether_trust::{CertBody, Membership, OwnerKey, Recovery, Spaces, SystemWall, TrustRoot, Wall};

type Res<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

#[derive(Parser)]
#[command(name = "ether", version, about = "The Ether node")]
struct Cli {
    /// The data folder of the node. Default: a folder in the user's profile.
    #[arg(long, global = true)]
    data: Option<PathBuf>,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Set up this computer as a node: write the config and make the node key.
    Setup {
        /// The referee: a folder (a local disk or a NAS share), or
        /// `azure+https://<account>.blob.core.windows.net/<container>` or
        /// `s3+https://<endpoint>/<bucket>`. Credentials come from the
        /// environment (see docs/v1-progress.md, "Bucket and referee").
        #[arg(long)]
        referee: Location,
        /// The bucket of the space stores, in the same forms. Default: the
        /// referee.
        #[arg(long)]
        bucket: Option<Location>,
        /// A space to take part in the lease of. Can be given more than once.
        #[arg(long, default_values_t = ["default".to_string()])]
        space: Vec<String>,
        /// How to reach other nodes.
        #[arg(long, value_enum, default_value_t = Net::Public)]
        network: Net,
    },
    /// Run the node until Ctrl+C (or until the service manager stops it).
    Run {
        /// A new or renewed membership from `ether owner sign`.
        #[arg(long)]
        member: Option<String>,
        /// Run under the Windows service manager. `ether service install` sets this.
        #[arg(long, hide = true)]
        service: bool,
    },
    /// Install or remove the node as a service that starts with the computer.
    Service {
        #[command(subcommand)]
        cmd: ServiceCmd,
    },
    /// Show the state of the running node.
    Status,
    /// Print a join ticket for the running node.
    Ticket,
    /// Join the mesh through the member node at a ticket's address.
    Join { ticket: String },
    /// Give a removal entry from `ether owner remove` to the running node.
    Remove { entry: String },
    /// Print the node ID (makes the key if needed).
    Id,
    /// Print a one-time code and link: the first person to use it on a new
    /// deployment becomes its owner; later codes invite people.
    Claim,
    /// One node on this computer for a try-out: set up, sign and run, with
    /// the owner key and the referee in the data folder.
    Up {
        /// The address of the web app.
        #[arg(long, default_value = "127.0.0.1:4747")]
        http: String,
        /// Where runs run. Without this flag the node keeps its setting; a
        /// new data folder uses microsandbox if it runs here, else Docker.
        #[arg(long, value_enum)]
        sandbox: Option<Sandbox>,
        /// The referee, as in `ether setup`. Without this flag the node keeps
        /// its setting (a folder in the data folder for a new one).
        #[arg(long)]
        referee: Option<Location>,
        /// The bucket, as in `ether setup`. Without this flag the node keeps
        /// its setting (the referee for a new data folder).
        #[arg(long)]
        bucket: Option<Location>,
        /// The public address of the web app, when a tunnel or a proxy is in
        /// front of the node (for example `https://ether.example.com`). It
        /// goes in sign-in links, and an https address makes the cookies
        /// Secure. Without this flag the node keeps its setting.
        #[arg(long)]
        base_url: Option<String>,
    },
    /// Build the sandbox image with Docker, and load it into microsandbox.
    SandboxImage,
    /// Print the OpenAPI document of the HTTP API.
    Openapi,
    /// The owner's device: the owner key, certificates and removals.
    Owner {
        /// The folder of the owner key. Keep it on the owner's computer.
        #[arg(long)]
        dir: PathBuf,
        #[command(subcommand)]
        cmd: OwnerCmd,
    },
}

#[derive(Subcommand)]
enum ServiceCmd {
    /// Install and start the service.
    Install {
        /// A membership from `ether owner sign`, saved before the service starts.
        #[arg(long)]
        member: Option<String>,
        /// Show what would change, and change nothing.
        #[arg(long)]
        print: bool,
    },
    /// Stop and remove the service. The data folder stays.
    Uninstall {
        #[arg(long)]
        print: bool,
    },
}

#[derive(Subcommand)]
enum OwnerCmd {
    /// Make a new deployment: an owner key and a recovery key.
    Init,
    /// Take over as owner on a new device with the recovery key.
    Recover {
        #[arg(long)]
        recovery: Recovery,
    },
    /// Sign a certificate for a node, and print its membership.
    Sign {
        /// The node ID, from `ether id` or `ether setup`.
        #[arg(long)]
        node: EndpointId,
        #[arg(long)]
        name: String,
        /// A space that the node may serve or lead. Leave out for all spaces.
        #[arg(long)]
        space: Vec<String>,
    },
    /// Remove a node, and print the removal entry to give to a member node.
    Remove {
        #[arg(long)]
        node: EndpointId,
    },
}

#[derive(Clone, Copy, ValueEnum)]
enum Sandbox {
    /// A microsandbox microVM per run (the default where `msb` runs).
    Microsandbox,
    /// A Docker container per run.
    Docker,
    /// Pi as a plain process on this computer, with no sandbox.
    Host,
}

#[derive(Clone, Copy, ValueEnum)]
enum Net {
    /// Public iroh relays and address lookup.
    Public,
    /// Direct addresses only (one local network).
    Direct,
}

#[tokio::main]
async fn main() {
    if let Err(e) = run_cli(Cli::parse()).await {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
}

async fn run_cli(cli: Cli) -> Res {
    let data = std::path::absolute(cli.data.unwrap_or_else(default_data_dir))?;
    match cli.cmd {
        Cmd::Setup {
            referee,
            bucket,
            space,
            network,
        } => setup(&data, referee, bucket, space, network),
        Cmd::Run { member, service } => {
            if service {
                return run_service(data);
            }
            run(&data, member).await
        }
        Cmd::Service { cmd } => service(&data, cmd),
        Cmd::Status => match call(&data, LocalRequest::Status).await? {
            LocalResponse::Status(s) => {
                println!("{} ({})", s.name, s.id);
                println!("deployment {}, spaces allowed: {}", s.deployment, s.allowed);
                println!("certificate expires at unix time {}", s.cert_expires);
                for l in s.leases {
                    println!("space {}: {}", l.space, l.role);
                }
                for p in s.peers {
                    match p.problem {
                        None => println!("peer {}: online", p.name),
                        Some(why) => println!("peer {}: not reachable: {why}", p.name),
                    }
                }
                println!("{} removal entries", s.removals);
                Ok(())
            }
            other => answer(other),
        },
        Cmd::Ticket => answer(call(&data, LocalRequest::Ticket).await?),
        Cmd::Join { ticket } => answer(call(&data, LocalRequest::Join(ticket)).await?),
        Cmd::Remove { entry } => answer(call(&data, LocalRequest::Remove(entry)).await?),
        Cmd::Id => {
            println!("{}", node_id(&data)?);
            Ok(())
        }
        Cmd::Owner { dir, cmd } => owner(&dir, cmd),
        Cmd::Claim => answer(call(&data, LocalRequest::Claim).await?),
        Cmd::Up {
            http,
            sandbox,
            referee,
            bucket,
            base_url,
        } => up(&data, http, sandbox, referee, bucket, base_url).await,
        Cmd::SandboxImage => {
            ether::harness::build_image(&data.join("sandbox-build")).await?;
            println!("built {}", ether::harness::IMAGE);
            if ether::harness::msb_state().await.is_ok() {
                ether::harness::load_image_into_msb(&data.join("sandbox-build")).await?;
                println!("loaded {} into microsandbox", ether::harness::IMAGE);
            }
            Ok(())
        }
        Cmd::Openapi => {
            println!("{}", ether::api::openapi_json());
            Ok(())
        }
    }
}

fn answer(resp: LocalResponse) -> Res {
    match resp {
        LocalResponse::Ticket(t) => println!("{t}"),
        LocalResponse::Joined { through } => println!("joined through {through}"),
        LocalResponse::Removed { new } => println!("{new} new removal entries"),
        LocalResponse::Status(s) => println!("{s:?}"),
        LocalResponse::Claim { code, link } => {
            println!("Code: {code}");
            println!("Open: {link}");
            println!("The code works one time, for 10 minutes.");
        }
        LocalResponse::Error(e) => return Err(e.into()),
    }
    Ok(())
}

/// Waits for Ctrl+C, or for SIGTERM from systemd or launchd.
async fn stop_signal() -> io::Result<()> {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut term = signal(SignalKind::terminate())?;
        tokio::select! {
            r = tokio::signal::ctrl_c() => r,
            _ = term.recv() => Ok(()),
        }
    }
    #[cfg(not(unix))]
    tokio::signal::ctrl_c().await
}

#[cfg(windows)]
fn run_service(data: PathBuf) -> Res {
    ether::service::windows::run_as_service(data)
}

#[cfg(not(windows))]
fn run_service(_data: PathBuf) -> Res {
    Err("--service is for the Windows service manager only".into())
}

fn service(data: &Path, cmd: ServiceCmd) -> Res {
    use ether::service as svc;
    let exe = std::env::current_exe()?;
    let data = &std::path::absolute(data)?;
    let home = || {
        std::env::var_os("HOME")
            .map(PathBuf::from)
            .ok_or("HOME is not set")
    };
    match cmd {
        ServiceCmd::Install { member, print } => {
            NodeConfig::load(data)?;
            if let Some(m) = member {
                let me = ether_mesh::adopt_membership(data, m.parse()?, &SystemWall)?;
                println!(
                    "membership saved: {} in deployment {}",
                    me.name, me.deployment
                );
            }
            let plan = if cfg!(windows) {
                svc::windows_grants(&exe, data)
            } else if cfg!(target_os = "macos") {
                svc::launchd_install(&exe, data, &home()?, svc::current_uid()?)
            } else {
                svc::systemd_install(&exe, data, &home()?)
            };
            if print {
                if cfg!(windows) {
                    println!(
                        "create the Windows service `ether` (automatic start, account NT SERVICE\\ether), then:"
                    );
                }
                print!("{plan}");
                return Ok(());
            }
            #[cfg(windows)]
            svc::windows::install(&exe, data)?;
            #[cfg(not(windows))]
            plan.apply()?;
            for n in &plan.notes {
                println!("note: {n}");
            }
            println!("the node service is installed and started");
        }
        ServiceCmd::Uninstall { print } => {
            let plan = if cfg!(windows) {
                svc::Plan::default()
            } else if cfg!(target_os = "macos") {
                svc::launchd_uninstall(&home()?, svc::current_uid()?)
            } else {
                svc::systemd_uninstall(&home()?)
            };
            if print {
                if cfg!(windows) {
                    println!("stop and delete the Windows service `ether`");
                }
                print!("{plan}");
                return Ok(());
            }
            #[cfg(windows)]
            svc::windows::uninstall()?;
            #[cfg(not(windows))]
            plan.apply()?;
            println!("the node service is removed; the data folder stays");
        }
    }
    Ok(())
}

fn setup(
    data: &Path,
    referee: Location,
    bucket: Option<Location>,
    spaces: Vec<String>,
    network: Net,
) -> Res {
    if let Some(warning) = secure_dir(data)? {
        eprintln!("warning: {warning}");
    }
    let network = match network {
        Net::Public => NetworkKind::Public,
        Net::Direct => NetworkKind::Direct,
    };
    let mut cfg = NodeConfig::new(referee, spaces, network);
    cfg.bucket = bucket;
    cfg.save(data)?;
    let id = node_id(data)?;
    println!("Data folder: {}", data.display());
    println!("Node ID: {id}");
    println!();
    println!("Next steps:");
    println!("1. On the owner's computer, sign a certificate for this node:");
    println!("   ether owner --dir <owner folder> sign --node {id} --name <node name>");
    println!("2. On this computer, start the node with the membership that step 1 prints:");
    println!("   ether run --member <membership>");
    println!(
        "3. To join other nodes, run `ether ticket` on a member node, then `ether join <ticket>` here."
    );
    Ok(())
}

async fn run(data: &Path, member: Option<String>) -> Res {
    let cfg = NodeConfig::load(data)?;
    let member = member.map(|m| m.parse::<Membership>()).transpose()?;
    let node = Node::start(data, &cfg, member, SystemWall).await?;
    let name = node.mesh().name().to_string();
    println!("{name}: running, node {}", node.mesh().id());
    stop_signal().await?;
    node.stop().await;
    println!("{name}: stopped, leases released");
    Ok(())
}

async fn up(
    data: &Path,
    http: String,
    sandbox: Option<Sandbox>,
    referee: Option<Location>,
    bucket: Option<Location>,
    base_url: Option<String>,
) -> Res {
    if let Some(warning) = secure_dir(data)? {
        eprintln!("warning: {warning}");
    }
    let owner_dir = data.join("owner");
    if NodeConfig::load(data).is_err() {
        let mut cfg = NodeConfig::new(
            data.join("referee"),
            vec!["default".into()],
            NetworkKind::Public,
        );
        cfg.http = http;
        if sandbox.is_none() && ether::harness::msb_state().await.is_err() {
            cfg.sandbox = ether::harness::SandboxKind::Docker;
        }
        cfg.save(data)?;
    }
    let mut cfg = NodeConfig::load(data)?;
    if let Some(s) = sandbox {
        cfg.sandbox = match s {
            Sandbox::Microsandbox => ether::harness::SandboxKind::Microsandbox,
            Sandbox::Docker => ether::harness::SandboxKind::Docker,
            Sandbox::Host => ether::harness::SandboxKind::Host,
        };
        cfg.save(data)?;
    }
    if referee.is_some() || bucket.is_some() {
        if let Some(r) = referee {
            cfg.referee = r;
        }
        if bucket.is_some() {
            cfg.bucket = bucket;
        }
        cfg.save(data)?;
    }
    if let Some(u) = base_url {
        cfg.base_url = Some(u.trim_end_matches('/').to_string());
        cfg.save(data)?;
    }
    for loc in [&cfg.referee, cfg.bucket()] {
        match loc {
            Location::Folder(dir) => fs::create_dir_all(dir)?,
            // A try-out may start with no container. A SAS for one container
            // cannot make it; the node then reports what is missing.
            _ => {
                if let Err(e) = loc.open()?.create_if_missing().await {
                    eprintln!("warning: could not make the container of {loc:?}: {e}");
                }
            }
        }
    }
    let member = if !data.join("member.json").exists() {
        if !owner_dir.join("owner.key").exists() {
            owner(&owner_dir, OwnerCmd::Init)?;
            println!(
                "The owner key is in {}. For a real deployment, keep it on your own computer only.",
                owner_dir.display()
            );
        }
        let (key, trust) = load_owner(&owner_dir)?;
        let id = node_id(data)?;
        let host = std::env::var("COMPUTERNAME")
            .or_else(|_| std::env::var("HOSTNAME"))
            .unwrap_or_else(|_| "this computer".into());
        let body = CertBody::new(
            &trust.deployment,
            &id.to_string(),
            &host,
            Spaces::All,
            SystemWall.unix(),
        );
        Some(Membership {
            cert: key.certify(&body),
            trust,
        })
    } else {
        None
    };
    match cfg.sandbox {
        ether::harness::SandboxKind::Microsandbox => match ether::harness::msb_state().await {
            Ok(true) => {}
            Ok(false) => {
                println!("Loading the sandbox image into microsandbox (one time)...");
                if let Err(e) =
                    ether::harness::load_image_into_msb(&data.join("sandbox-build")).await
                {
                    eprintln!(
                        "This node cannot run sandboxes yet: the sandbox image is missing ({e}). It is built with Docker for now. It serves and leads, and runs no agents."
                    );
                    cfg.slots = 0;
                }
            }
            Err(e) => {
                eprintln!(
                    "This node cannot run sandboxes: {e}. It serves and leads, and runs no agents. Run `msb doctor`, or use `--sandbox docker`."
                );
                cfg.slots = 0;
            }
        },
        ether::harness::SandboxKind::Docker => match ether::harness::docker_state().await {
            Ok(true) => {}
            Ok(false) => {
                println!("Building the sandbox image (one time)...");
                ether::harness::build_image(&data.join("sandbox-build")).await?;
            }
            Err(e) => {
                // No sandbox, no runs: the node still serves and leads.
                eprintln!(
                    "This node cannot run sandboxes: {e}. It serves and leads, and runs no agents. Start Docker (or Podman with a Docker-compatible socket), then restart the node."
                );
                cfg.slots = 0;
            }
        },
        ether::harness::SandboxKind::Host => eprintln!(
            "warning: runs use no sandbox (--sandbox host). The agent can read and change this computer's files. Use this only for tests."
        ),
    }
    let node = Node::start(data, &cfg, member, SystemWall).await?;
    let name = node.mesh().name().to_string();
    println!("{name}: running at {}", node.app().base_url);
    // Wait for the deployment space, then print a claim link if nobody owns
    // the deployment yet.
    for _ in 0..50 {
        match node.app().deployment().await {
            Ok(Some(_)) => break,
            Ok(None) => {
                let (code, link) = node.app().new_claim(true).await?;
                println!("Claim this deployment: open {link}");
                println!("(code {code}, one time, 10 minutes; `ether claim` makes a new one)");
                break;
            }
            Err(_) => tokio::time::sleep(std::time::Duration::from_millis(200)).await,
        }
    }
    stop_signal().await?;
    node.stop().await;
    println!("{name}: stopped, leases released");
    Ok(())
}

fn owner(dir: &Path, cmd: OwnerCmd) -> Res {
    let wall = SystemWall;
    match cmd {
        OwnerCmd::Init => {
            fs::create_dir_all(dir)?;
            let key = OwnerKey::generate();
            let recovery = OwnerKey::generate();
            let trust = TrustRoot {
                deployment: ether_trust::new_deployment_id(),
                owners: vec![key.id(), recovery.id()],
            };
            write_private(&dir.join("owner.key"), &key.to_bytes())?;
            fs::write(dir.join("trust.json"), serde_json::to_vec_pretty(&trust)?)?;
            println!("deployment {}", trust.deployment);
            println!("Save this recovery key now. Ether shows it one time only:");
            println!("{}", Recovery::new(trust, &recovery));
        }
        OwnerCmd::Recover { recovery } => {
            fs::create_dir_all(dir)?;
            write_private(&dir.join("owner.key"), &recovery.key()?.to_bytes())?;
            fs::write(
                dir.join("trust.json"),
                serde_json::to_vec_pretty(&recovery.trust)?,
            )?;
            println!("owner of deployment {}", recovery.trust.deployment);
        }
        OwnerCmd::Sign { node, name, space } => {
            let (key, trust) = load_owner(dir)?;
            let spaces = if space.is_empty() {
                Spaces::All
            } else {
                Spaces::Only(space)
            };
            let body = CertBody::new(
                &trust.deployment,
                &node.to_string(),
                &name,
                spaces,
                wall.unix(),
            );
            println!(
                "{}",
                Membership {
                    cert: key.certify(&body),
                    trust
                }
            );
        }
        OwnerCmd::Remove { node } => {
            let (key, trust) = load_owner(dir)?;
            println!(
                "{}",
                key.remove(&trust.deployment, &node.to_string(), wall.unix())
            );
        }
    }
    Ok(())
}

fn load_owner(dir: &Path) -> Res<(OwnerKey, TrustRoot)> {
    let key = OwnerKey::from_bytes(&fs::read(dir.join("owner.key"))?)?;
    let trust: TrustRoot = serde_json::from_slice(&fs::read(dir.join("trust.json"))?)?;
    if !trust.owners.contains(&key.id()) {
        return Err("owner.key is not an owner key of this deployment".into());
    }
    Ok((key, trust))
}

/// Writes a new file that only the current user can read (mode 0600).
fn write_private(path: &Path, data: &[u8]) -> io::Result<()> {
    let mut opts = fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    opts.open(path)?.write_all(data)
}
