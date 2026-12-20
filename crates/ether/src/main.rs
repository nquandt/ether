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
        /// The referee folder (a local disk or a NAS share).
        #[arg(long)]
        referee: PathBuf,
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
    let data = cli.data.unwrap_or_else(default_data_dir);
    match cli.cmd {
        Cmd::Setup {
            referee,
            space,
            network,
        } => setup(&data, referee, space, network),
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
    }
}

fn answer(resp: LocalResponse) -> Res {
    match resp {
        LocalResponse::Ticket(t) => println!("{t}"),
        LocalResponse::Joined { through } => println!("joined through {through}"),
        LocalResponse::Removed { new } => println!("{new} new removal entries"),
        LocalResponse::Status(s) => println!("{s:?}"),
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

fn setup(data: &Path, referee: PathBuf, spaces: Vec<String>, network: Net) -> Res {
    if let Some(warning) = secure_dir(data)? {
        eprintln!("warning: {warning}");
    }
    let network = match network {
        Net::Public => NetworkKind::Public,
        Net::Direct => NetworkKind::Direct,
    };
    NodeConfig {
        referee,
        spaces,
        network,
    }
    .save(data)?;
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
