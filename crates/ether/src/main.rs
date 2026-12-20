//! The Ether node. Build step 1 so far: pairing over iroh, and the leader lease
//! of one space on a folder referee. `ether setup` follows.

use std::path::PathBuf;
use std::time::Duration;

use clap::{Parser, Subcommand, ValueEnum};
use ether_lease::{Elector, ElectorConfig, FolderStore, Role, SystemClock};
use ether_mesh::{Mesh, MeshConfig, Network, Ticket};

#[derive(Parser)]
#[command(name = "ether", version, about = "The Ether node")]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Run a node: take part in the leader lease of one space.
    Node {
        /// The name of this node.
        #[arg(long)]
        name: String,
        /// The referee folder (a local disk or a NAS share).
        #[arg(long)]
        referee: PathBuf,
        /// The space to lead.
        #[arg(long, default_value = "default")]
        space: String,
        /// The data folder of this node (node key and peers).
        #[arg(long)]
        data: PathBuf,
        /// How to reach other nodes.
        #[arg(long, value_enum, default_value_t = Net::Public)]
        network: Net,
        /// Print a pairing ticket at start. It works one time, for 10 minutes.
        #[arg(long)]
        invite: bool,
        /// Join the mesh of the node that made this ticket.
        #[arg(long)]
        join: Option<Ticket>,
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
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    match Cli::parse().cmd {
        Cmd::Node {
            name,
            referee,
            space,
            data,
            network,
            invite,
            join,
        } => {
            let network = match network {
                Net::Public => Network::Public,
                Net::Direct => Network::Direct,
            };
            let cfg = MeshConfig {
                data_dir: data,
                name: name.clone(),
                network,
            };
            let mesh = Mesh::start(cfg, SystemClock::new()).await?;
            println!("{name}: node {}", mesh.id());
            if let Some(ticket) = join {
                let host = mesh.join(&ticket).await?;
                println!("{name}: paired with {}", host.name);
            }
            for peer in mesh.peers() {
                match mesh.ping(peer.id).await {
                    Ok(_) => println!("{name}: peer {} is online", peer.name),
                    Err(e) => println!("{name}: peer {} is not reachable: {e}", peer.name),
                }
            }
            if invite {
                println!(
                    "{name}: pairing ticket (one time, 10 min):\n{}",
                    mesh.invite(Duration::from_secs(600))
                );
            }
            let res = run_lease(mesh.id().to_string(), name, referee, space).await;
            mesh.shutdown().await;
            res
        }
    }
}

async fn run_lease(
    id: String,
    name: String,
    referee: PathBuf,
    space: String,
) -> Result<(), Box<dyn std::error::Error>> {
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
