//! The Ether node. Build step 1 so far: node trust and links over iroh, and
//! the leader lease of one space on a folder referee. `ether setup` over the
//! local socket follows.
//!
//! `ether owner` stands in for the owner's device until the web client exists
//! (build step 8). Run it on the owner's computer, never on a shared node: it
//! holds the owner key.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use clap::{Parser, Subcommand, ValueEnum};
use ether_lease::{Elector, ElectorConfig, FolderStore, Role, SystemClock};
use ether_mesh::{EndpointId, Mesh, MeshConfig, Network, Ticket, node_id};
use ether_trust::{
    CertBody, Membership, OwnerKey, Recovery, Removal, Spaces, SystemWall, TrustRoot, Wall,
};

type Res<T = ()> = Result<T, Box<dyn std::error::Error>>;

#[derive(Parser)]
#[command(name = "ether", version, about = "The Ether node")]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Print the node ID of the node in a data folder (makes the key if needed).
    Id {
        #[arg(long)]
        data: PathBuf,
    },
    /// Run a node: join the mesh, and take part in the leader lease of one space.
    Node {
        /// The data folder of this node.
        #[arg(long)]
        data: PathBuf,
        /// The referee folder (a local disk or a NAS share).
        #[arg(long)]
        referee: PathBuf,
        /// The space to lead. The node's certificate must allow it.
        #[arg(long, default_value = "default")]
        space: String,
        /// How to reach other nodes.
        #[arg(long, value_enum, default_value_t = Net::Public)]
        network: Net,
        /// A new or renewed membership from `ether owner sign`.
        #[arg(long)]
        member: Option<String>,
        /// Join the mesh through the member node at this ticket's address.
        #[arg(long)]
        join: Option<Ticket>,
        /// A removal entry from `ether owner remove`. Can be given more than once.
        #[arg(long)]
        remove: Vec<Removal>,
    },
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
        /// The node ID, from `ether id`.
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
async fn main() -> Res {
    match Cli::parse().cmd {
        Cmd::Id { data } => {
            println!("{}", node_id(&data)?);
            Ok(())
        }
        Cmd::Owner { dir, cmd } => owner(&dir, cmd),
        Cmd::Node {
            data,
            referee,
            space,
            network,
            member,
            join,
            remove,
        } => {
            let network = match network {
                Net::Public => Network::Public,
                Net::Direct => Network::Direct,
            };
            let cfg = MeshConfig {
                data_dir: data,
                network,
            };
            let member = member.map(|m| m.parse::<Membership>()).transpose()?;
            let mesh = Mesh::start(cfg, member, SystemWall).await?;
            let name = mesh.name().to_string();
            if !mesh.allows(&space) {
                mesh.shutdown().await;
                return Err(
                    format!("the certificate of {name} does not allow space {space}").into(),
                );
            }
            println!("{name}: node {}", mesh.id());
            if !remove.is_empty() {
                let n = mesh.apply_removals(&remove)?;
                println!("{name}: {n} new removal entries");
            }
            if let Some(ticket) = join {
                let host = mesh.join(&ticket).await?;
                println!("{name}: joined through {}", host.name);
            }
            for peer in mesh.peers() {
                match mesh.ping(peer.id).await {
                    Ok(_) => println!("{name}: peer {} is online", peer.name),
                    Err(e) => println!("{name}: peer {} is not reachable: {e}", peer.name),
                }
            }
            println!("{name}: join ticket:\n{}", mesh.ticket());
            let res = run_lease(mesh.id().to_string(), name, referee, space).await;
            mesh.shutdown().await;
            res
        }
    }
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

async fn run_lease(id: String, name: String, referee: PathBuf, space: String) -> Res {
    let store = FolderStore::new(referee)?;
    let cfg = ElectorConfig::default();
    let every = cfg.ttl / 3;
    let key = format!("spaces/{space}/lease");
    let mut elector = Elector::new(store, SystemClock::new(), &key, &id, cfg);
    let mut last: Option<Role> = None;
    let mut timer = tokio::time::interval(every);
    loop {
        tokio::select! {
            _ = timer.tick() => {
                match elector.tick().await {
                    Ok(role) => {
                        if last.as_ref() != Some(&role) {
                            println!("{name}: {}", describe(&role));
                            last = Some(role);
                        }
                    }
                    Err(e) => eprintln!("{name}: referee error: {e}"),
                }
            }
            _ = tokio::signal::ctrl_c() => {
                elector.release().await?;
                println!("{name}: released the lease");
                return Ok(());
            }
        }
    }
}

fn describe(role: &Role) -> String {
    match role {
        Role::Leader { epoch } => format!("leader, epoch {epoch}"),
        Role::Follower { leader: Some(l) } => format!("follower of {l}"),
        Role::Follower { leader: None } => "follower".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn describe_names_the_role() {
        assert_eq!(describe(&Role::Leader { epoch: 2 }), "leader, epoch 2");
    }
}
