//! The Ether node. Build step 1 so far: the leader lease of one space on a
//! folder referee. iroh pairing and `ether setup` follow.

use std::path::PathBuf;

use clap::{Parser, Subcommand};
use ether_lease::{Elector, ElectorConfig, FolderStore, Role, SystemClock};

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
    },
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    match Cli::parse().cmd {
        Cmd::Node {
            name,
            referee,
            space,
        } => run_node(name, referee, space).await,
    }
}

async fn run_node(
    name: String,
    referee: PathBuf,
    space: String,
) -> Result<(), Box<dyn std::error::Error>> {
    let store = FolderStore::new(referee)?;
    let cfg = ElectorConfig::default();
    let every = cfg.ttl / 3;
    let key = format!("spaces/{space}/lease");
    let mut elector = Elector::new(store, SystemClock::new(), &key, &name, cfg);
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
