use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ether_lease::Clock;
use iroh::endpoint::{Connection, presets};
use iroh::protocol::{AcceptError, ProtocolHandler, Router};
use iroh::{Endpoint, EndpointId, RelayMode, SecretKey};
use serde::{Deserialize, Serialize};

use crate::peers::{Peer, Peers};
use crate::ticket::{Ticket, random_secret, same_secret};
use crate::{NODE_ALPN, PAIR_ALPN};

/// The largest message that a node reads from one stream.
const MAX_MESSAGE: usize = 64 * 1024;

/// How the node reaches other nodes.
#[derive(Clone, Copy, Debug)]
pub enum Network {
    /// The public iroh relays and address lookup (home users).
    Public,
    /// Direct addresses only, with no relay and no address lookup. For one
    /// local network and for tests.
    Direct,
}

#[derive(Clone, Debug)]
pub struct MeshConfig {
    /// The data folder of the node. It holds `node.key` and `peers.json`.
    pub data_dir: PathBuf,
    /// The name of this node, shown to people.
    pub name: String,
    pub network: Network,
}

#[derive(Debug, thiserror::Error)]
pub enum MeshError {
    #[error("io: {0}")]
    Io(#[from] io::Error),
    #[error("network: {0}")]
    Net(String),
    #[error("refused: {0}")]
    Refused(String),
    #[error("bad message: {0}")]
    Bad(#[from] serde_json::Error),
}

fn net(e: impl fmt::Display) -> MeshError {
    MeshError::Net(e.to_string())
}

#[derive(Serialize, Deserialize)]
struct PairRequest {
    secret: [u8; 32],
    name: String,
    addr: iroh::EndpointAddr,
}

#[derive(Serialize, Deserialize)]
enum PairResponse {
    Welcome { name: String, peers: Vec<Peer> },
    Refused(String),
}

#[derive(Serialize, Deserialize)]
enum NodeRequest {
    Ping,
}

#[derive(Serialize, Deserialize)]
enum NodeResponse {
    Pong { name: String },
}

struct Invite {
    secret: [u8; 32],
    expires: Duration,
}

/// Open pairing tickets of this node. Each ticket works one time.
#[derive(Clone, Default)]
struct Invites(Arc<Mutex<Vec<Invite>>>);

impl Invites {
    /// Takes the ticket with this secret if it has not expired.
    fn redeem(&self, secret: &[u8; 32], now: Duration) -> Result<(), &'static str> {
        let mut list = self.0.lock().expect("lock");
        list.retain(|i| i.expires > now);
        let pos = list.iter().position(|i| same_secret(&i.secret, secret));
        match pos {
            Some(p) => {
                list.remove(p);
                Ok(())
            }
            None => Err("the ticket is not valid: it was used, it expired, or it is wrong"),
        }
    }
}

/// A running node on the mesh.
pub struct Mesh<C> {
    router: Router,
    peers: Peers,
    invites: Invites,
    clock: C,
    name: String,
}

impl<C: Clock + Clone + Send + Sync + 'static> Mesh<C> {
    /// Starts the node: loads or makes its key, binds, and accepts calls.
    pub async fn start(cfg: MeshConfig, clock: C) -> Result<Self, MeshError> {
        fs::create_dir_all(&cfg.data_dir)?;
        let key = load_or_create_key(&cfg.data_dir)?;
        let builder = match cfg.network {
            Network::Public => Endpoint::builder(presets::N0),
            Network::Direct => Endpoint::builder(presets::Minimal).relay_mode(RelayMode::Disabled),
        };
        let endpoint = builder.secret_key(key).bind().await.map_err(net)?;
        let peers = Peers::load(&cfg.data_dir)?;
        let invites = Invites::default();
        let me = endpoint.id();
        let pair = PairHandler {
            peers: peers.clone(),
            invites: invites.clone(),
            clock: Arc::new(clock.clone()),
            name: cfg.name.clone(),
            me,
        };
        let node = NodeHandler {
            peers: peers.clone(),
            name: cfg.name.clone(),
        };
        let router = Router::builder(endpoint)
            .accept(PAIR_ALPN, pair)
            .accept(NODE_ALPN, node)
            .spawn();
        Ok(Self {
            router,
            peers,
            invites,
            clock,
            name: cfg.name,
        })
    }

    pub fn id(&self) -> EndpointId {
        self.router.endpoint().id()
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn peers(&self) -> Vec<Peer> {
        self.peers.list()
    }

    /// Makes a pairing ticket that works one time, until `ttl` has passed.
    pub fn invite(&self, ttl: Duration) -> Ticket {
        let secret = random_secret();
        let expires = self.clock.now() + ttl;
        self.invites
            .0
            .lock()
            .expect("lock")
            .push(Invite { secret, expires });
        Ticket {
            addr: self.router.endpoint().addr(),
            secret,
        }
    }

    /// Joins the mesh of the node that made the ticket.
    pub async fn join(&self, ticket: &Ticket) -> Result<Peer, MeshError> {
        let req = PairRequest {
            secret: ticket.secret,
            name: self.name.clone(),
            addr: self.router.endpoint().addr(),
        };
        let raw = self
            .call(ticket.addr.clone(), PAIR_ALPN, &serde_json::to_vec(&req)?)
            .await?;
        match serde_json::from_slice(&raw)? {
            PairResponse::Welcome { name, peers } => {
                let host = Peer {
                    id: ticket.addr.id,
                    name,
                    addr: ticket.addr.clone(),
                };
                self.peers
                    .add(peers.into_iter().chain([host.clone()]), &self.id())?;
                Ok(host)
            }
            PairResponse::Refused(why) => Err(MeshError::Refused(why)),
        }
    }

    /// Asks a paired node for its name.
    pub async fn ping(&self, id: EndpointId) -> Result<String, MeshError> {
        let addr = match self.peers.get(&id) {
            Some(p) => p.addr,
            None => return Err(MeshError::Refused("not a peer of this node".into())),
        };
        let raw = self
            .call(addr, NODE_ALPN, &serde_json::to_vec(&NodeRequest::Ping)?)
            .await?;
        if raw.is_empty() {
            return Err(MeshError::Refused(
                "the node does not know this node".into(),
            ));
        }
        match serde_json::from_slice(&raw)? {
            NodeResponse::Pong { name } => Ok(name),
        }
    }

    /// Stops the node and closes its connections.
    pub async fn shutdown(self) {
        let _ = self.router.shutdown().await;
    }

    async fn call(
        &self,
        addr: impl Into<iroh::EndpointAddr>,
        alpn: &[u8],
        req: &[u8],
    ) -> Result<Vec<u8>, MeshError> {
        let conn = self
            .router
            .endpoint()
            .connect(addr.into(), alpn)
            .await
            .map_err(net)?;
        let (mut send, mut recv) = conn.open_bi().await.map_err(net)?;
        send.write_all(req).await.map_err(net)?;
        send.finish().map_err(net)?;
        let res = recv.read_to_end(MAX_MESSAGE).await;
        conn.close(0u32.into(), b"done");
        match res {
            Ok(raw) => Ok(raw),
            // The other node closed the connection without an answer.
            Err(_) => Ok(Vec::new()),
        }
    }
}

/// The node key is the node's identity. It stays in the data folder.
fn load_or_create_key(dir: &Path) -> Result<SecretKey, MeshError> {
    let path = dir.join("node.key");
    match fs::read(&path) {
        Ok(raw) => {
            let bytes: [u8; 32] = raw.as_slice().try_into().map_err(|_| {
                io::Error::new(io::ErrorKind::InvalidData, "node.key must be 32 bytes")
            })?;
            Ok(SecretKey::from_bytes(&bytes))
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            let key = SecretKey::generate();
            fs::write(&path, key.to_bytes())?;
            Ok(key)
        }
        Err(e) => Err(e.into()),
    }
}

struct PairHandler<C> {
    peers: Peers,
    invites: Invites,
    clock: Arc<C>,
    name: String,
    me: EndpointId,
}

impl<C> fmt::Debug for PairHandler<C> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("PairHandler")
    }
}

impl<C: Clock + Send + Sync + 'static> ProtocolHandler for PairHandler<C> {
    async fn accept(&self, conn: Connection) -> Result<(), AcceptError> {
        let remote = conn.remote_id();
        let (mut send, mut recv) = conn.accept_bi().await?;
        let raw = recv
            .read_to_end(MAX_MESSAGE)
            .await
            .map_err(AcceptError::from_err)?;
        let res = match serde_json::from_slice::<PairRequest>(&raw) {
            Err(_) => PairResponse::Refused("bad request".into()),
            Ok(req) if req.addr.id != remote => {
                PairResponse::Refused("the address does not match the key".into())
            }
            Ok(req) => match self.invites.redeem(&req.secret, self.clock.now()) {
                Err(why) => PairResponse::Refused(why.into()),
                Ok(()) => {
                    let known = self.peers.list();
                    self.peers
                        .add(
                            [Peer {
                                id: remote,
                                name: req.name,
                                addr: req.addr,
                            }],
                            &self.me,
                        )
                        .map_err(AcceptError::from_err)?;
                    PairResponse::Welcome {
                        name: self.name.clone(),
                        peers: known,
                    }
                }
            },
        };
        let out = serde_json::to_vec(&res).map_err(AcceptError::from_err)?;
        send.write_all(&out).await.map_err(AcceptError::from_err)?;
        send.finish().map_err(AcceptError::from_err)?;
        conn.closed().await;
        Ok(())
    }
}

#[derive(Debug)]
struct NodeHandler {
    peers: Peers,
    name: String,
}

impl fmt::Debug for Peers {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Peers")
    }
}

impl ProtocolHandler for NodeHandler {
    async fn accept(&self, conn: Connection) -> Result<(), AcceptError> {
        if self.peers.get(&conn.remote_id()).is_none() {
            conn.close(1u32.into(), b"not a peer");
            return Err(AcceptError::from_err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "not a peer",
            )));
        }
        let (mut send, mut recv) = conn.accept_bi().await?;
        let raw = recv
            .read_to_end(MAX_MESSAGE)
            .await
            .map_err(AcceptError::from_err)?;
        let res = match serde_json::from_slice(&raw).map_err(AcceptError::from_err)? {
            NodeRequest::Ping => NodeResponse::Pong {
                name: self.name.clone(),
            },
        };
        let out = serde_json::to_vec(&res).map_err(AcceptError::from_err)?;
        send.write_all(&out).await.map_err(AcceptError::from_err)?;
        send.finish().map_err(AcceptError::from_err)?;
        conn.closed().await;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_ticket_works_one_time_and_expires() {
        let inv = Invites::default();
        let a = [1u8; 32];
        let b = [2u8; 32];
        inv.0.lock().unwrap().push(Invite {
            secret: a,
            expires: Duration::from_secs(600),
        });
        inv.0.lock().unwrap().push(Invite {
            secret: b,
            expires: Duration::from_secs(600),
        });
        assert!(inv.redeem(&a, Duration::from_secs(1)).is_ok());
        assert!(inv.redeem(&a, Duration::from_secs(1)).is_err());
        assert!(inv.redeem(&b, Duration::from_secs(600)).is_err());
        assert!(inv.redeem(&[3u8; 32], Duration::ZERO).is_err());
    }
}
