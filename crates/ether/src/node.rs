//! A running node: the mesh, one leader lease per configured space, and the
//! local socket.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ether_cluster::leases::Leases;
use ether_cluster::node_record::learn_all;
use ether_core::spaces::Spaces;
use ether_data::model::DEPLOYMENT;
use ether_mesh::Mesh;
use ether_os::files::Locked;
use tokio::sync::watch;
use tokio::task::JoinHandle;

use crate::Error;
use crate::app::App;

mod socket;
mod start;
mod stop;
mod store_move;

pub use stop::{MESH_ALONE, Phases};

struct Inner {
    mesh: Arc<Mesh>,
    spaces: Arc<Spaces>,
    app: Arc<App>,
    leases: Leases,
    /// The last trouble with the key of the store: logged once.
    said: Mutex<String>,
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
    me: ether_cluster::handover::Ask,
    /// It is in the list of the copies that run.
    listed: bool,
    /// The bounds of a stop (see [`Node::stop`]).
    stop_runs: Duration,
    stop_drain: Duration,
    /// The lock on `node.lock` in the data folder: one node per data folder.
    /// The OS releases it when the process ends, also after a crash.
    _lock: Locked,
}

impl Node {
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
    /// one. Then [`Node::stop`] it (see [`ether_cluster::handover`]).
    pub async fn handover_asked(&self) {
        let id = self.inner.mesh.id().to_string();
        let referee = self.inner.leases.referee();
        ether_cluster::handover::run(&referee, &id, &self.app().traffic, &self.me).await;
        ether_data::log::log_line(
            "a newer copy of this node has the traffic and asked for the leases",
        );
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

impl Inner {
    /// The upgrade of the agents, then the leases of the personal spaces.
    async fn sync_people(&self) -> Result<(), Error> {
        // Not in the lease of the deployment space: a node that has no key
        // of the stores yet. It holds no space, and a request for this one
        // would wait for the join that this task makes.
        let roles = self.spaces.roles.lock().expect("lock").clone();
        if !roles.contains_key(DEPLOYMENT) {
            return Ok(());
        }
        ether_projects::assign_agents(&self.app.core).await?;
        self.leases.sync_people(self.app.company()).await?;
        Ok(())
    }

    /// One turn of [`ether_keys::store_key::settle`]. A node that cannot open the
    /// stores leaves every lease, so that a node with the key leads; it
    /// joins those of its config again when it has the key.
    async fn settle_store_key(self: &Arc<Self>, want: Option<bool>, own: &[String]) {
        let referee = self.leases.referee();
        let old_nodes = async {
            learn_all(&referee, &self.mesh, &self.app.sandboxes.slots.board).await;
            let answers = self.mesh.ping_peers(ether_mesh::PEER_PING_LIMIT).await;
            let old = |id: &ether_mesh::EndpointId| {
                let caps = self.mesh.caps(id).unwrap_or_default();
                !caps.iter().any(|c| c == ether_keys::store_key::CAP_SEAL)
            };
            answers
                .into_iter()
                .filter(|(p, r)| r.is_ok() && old(&p.id))
                .map(|(p, _)| p.name)
                .collect()
        };
        let turn = ether_keys::store_key::settle(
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
                let leased = self.leases.leased();
                for space in leased {
                    self.leases.leave(&space).await;
                }
            }
            None if was.is_some() => {
                println!("this node has the key of the store now");
                for space in std::iter::once(DEPLOYMENT).chain(own.iter().map(String::as_str)) {
                    if let Err(e) = self.leases.lease(space.to_string()).await {
                        eprintln!("{space}: lease failed: {e}");
                    }
                }
            }
            None => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
