use std::fmt;
use std::fs;
use std::future::Future;
use std::io;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use ether_trust::{CertBody, Membership, Removal, Removals, TrustError, Wall};
use iroh::endpoint::{Connection, presets};
use iroh::protocol::{AcceptError, ProtocolHandler, Router};
use iroh::{Endpoint, EndpointAddr, EndpointId, RelayMode, SecretKey};
use serde::{Deserialize, Serialize};

use crate::NODE_ALPN;
use crate::peers::{Peer, Peers, save_json};
use crate::ticket::Ticket;

/// The largest message that a node reads from one stream.
const MAX_MESSAGE: usize = 16 * 1024 * 1024;

/// Answers the space requests that other nodes forward to this node. The
/// mesh calls it only after it checked the caller's certificate and that the
/// certificate allows the space.
pub trait AppHandler: Send + Sync + 'static {
    fn handle(
        &self,
        caller: CertBody,
        space: String,
        body: Vec<u8>,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<u8>, String>> + Send + '_>>;
}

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
    /// The data folder of the node: `node.key`, `member.json`, `peers.json`
    /// and `removals.json`.
    pub data_dir: PathBuf,
    pub network: Network,
}

#[derive(Debug, thiserror::Error)]
pub enum MeshError {
    #[error("io: {0}")]
    Io(#[from] io::Error),
    #[error("network: {0}")]
    Net(String),
    #[error("this node has no membership: ask the owner to sign a certificate for node {0}")]
    NotMember(EndpointId),
    #[error("the membership is not valid for this node: {0}")]
    BadMembership(TrustError),
    #[error("refused: {0}")]
    Refused(String),
    #[error("bad message: {0}")]
    Bad(#[from] serde_json::Error),
}

fn net(e: impl fmt::Display) -> MeshError {
    MeshError::Net(e.to_string())
}

/// What each side shows: its certificate, the removals it knows, and its
/// current address.
#[derive(Serialize, Deserialize)]
struct Hello {
    cert: ether_trust::Cert,
    removals: Vec<Removal>,
    addr: EndpointAddr,
}

#[derive(Serialize, Deserialize)]
enum Request {
    /// Add me to your address book, and give me yours.
    Join,
    Ping,
    /// A request for a space, forwarded to the node that leads it.
    App {
        space: String,
        body: Vec<u8>,
    },
}

#[derive(Serialize, Deserialize)]
enum Response {
    Joined { peers: Vec<Peer> },
    Pong,
    App(Vec<u8>),
}

#[derive(Serialize, Deserialize)]
struct Call {
    hello: Hello,
    req: Request,
}

#[derive(Serialize, Deserialize)]
#[allow(clippy::large_enum_variant)] // one value per call; boxing gains nothing
enum Reply {
    Ok { hello: Hello, resp: Response },
    Refused(String),
}

/// The state that the node and its call handler share.
struct State {
    endpoint: Endpoint,
    member: Membership,
    me: CertBody,
    peers: Peers,
    removals: Mutex<Removals>,
    removals_path: PathBuf,
    wall: Arc<dyn Wall>,
    app: OnceLock<Arc<dyn AppHandler>>,
}

impl State {
    fn hello(&self) -> Hello {
        Hello {
            cert: self.member.cert.clone(),
            removals: self.removals.lock().expect("lock").entries(),
            addr: self.endpoint.addr(),
        }
    }

    /// Takes in the other side's removals, then checks its certificate.
    fn check(&self, id: EndpointId, hello: &Hello) -> Result<CertBody, MeshError> {
        let now = self.wall.unix();
        self.merge_removals(&hello.removals)?;
        let removals = self.removals.lock().expect("lock").clone();
        let body = hello
            .cert
            .check(&self.member.trust, &id.to_string(), now, &removals)
            .map_err(|e| MeshError::Refused(format!("node {}: {e}", id.fmt_short())))?;
        let peer = Peer {
            id,
            name: body.name.clone(),
            addr: hello.addr.clone(),
        };
        self.peers.add([peer], &self.endpoint.id())?;
        Ok(body)
    }

    fn merge_removals(&self, entries: &[Removal]) -> Result<usize, MeshError> {
        let now = self.wall.unix();
        let mut r = self.removals.lock().expect("lock");
        r.prune(now);
        let added = r.merge(&self.member.trust, entries, now);
        if added > 0 {
            save_json(&self.removals_path, &*r)?;
            let gone = r.clone();
            drop(r);
            self.peers
                .drop_where(|p| gone.contains(&p.id.to_string()))?;
        }
        Ok(added)
    }
}

/// A running node on the mesh.
pub struct Mesh {
    router: Router,
    state: Arc<State>,
}

/// The node key of the node in `data_dir`. It makes the key if there is none,
/// so a new node can show its ID before the owner signs its certificate.
pub fn node_id(data_dir: &Path) -> Result<EndpointId, MeshError> {
    fs::create_dir_all(data_dir)?;
    Ok(load_or_create_key(data_dir)?.public())
}

impl Mesh {
    /// Starts the node. `membership` is a new or renewed membership from the
    /// owner; without it, the node uses the one that it saved before.
    pub async fn start(
        cfg: MeshConfig,
        membership: Option<Membership>,
        wall: impl Wall,
    ) -> Result<Self, MeshError> {
        fs::create_dir_all(&cfg.data_dir)?;
        let key = load_or_create_key(&cfg.data_dir)?;
        let (member, me, removals) = load_membership(&cfg.data_dir, &key, membership, &wall)?;
        let removals_path = cfg.data_dir.join("removals.json");

        let builder = match cfg.network {
            Network::Public => Endpoint::builder(presets::N0),
            Network::Direct => Endpoint::builder(presets::Minimal).relay_mode(RelayMode::Disabled),
        };
        let endpoint = builder.secret_key(key).bind().await.map_err(net)?;
        let state = Arc::new(State {
            endpoint: endpoint.clone(),
            member,
            me,
            peers: Peers::load(&cfg.data_dir)?,
            removals: Mutex::new(removals),
            removals_path,
            wall: Arc::new(wall),
            app: OnceLock::new(),
        });
        let router = Router::builder(endpoint)
            .accept(NODE_ALPN, Handler(state.clone()))
            .spawn();
        Ok(Self { router, state })
    }

    pub fn id(&self) -> EndpointId {
        self.state.endpoint.id()
    }

    pub fn name(&self) -> &str {
        &self.state.me.name
    }

    /// The certificate body of this node.
    pub fn cert(&self) -> &CertBody {
        &self.state.me
    }

    /// Whether this node's certificate lets it serve or lead `space`.
    pub fn allows(&self, space: &str) -> bool {
        self.state.me.allows(space)
    }

    pub fn peers(&self) -> Vec<Peer> {
        self.state.peers.list()
    }

    /// A join ticket: the address of this node.
    pub fn ticket(&self) -> Ticket {
        Ticket {
            addr: self.state.endpoint.addr(),
        }
    }

    /// Takes in removal entries from the owner. Returns how many were new.
    pub fn apply_removals(&self, entries: &[Removal]) -> Result<usize, MeshError> {
        self.state.merge_removals(entries)
    }

    pub fn removals(&self) -> Removals {
        self.state.removals.lock().expect("lock").clone()
    }

    /// Joins the mesh through the member node at the ticket's address.
    pub async fn join(&self, ticket: &Ticket) -> Result<Peer, MeshError> {
        let (host, resp) = self.call(ticket.addr.clone(), Request::Join).await?;
        let Response::Joined { peers } = resp else {
            return Err(MeshError::Refused("unexpected answer".into()));
        };
        // These peers are only addresses. Each one shows its certificate on
        // the first call.
        self.state.peers.add(peers, &self.id())?;
        Ok(host)
    }

    /// Calls a known peer, and returns its name.
    pub async fn ping(&self, id: EndpointId) -> Result<String, MeshError> {
        let Some(peer) = self.state.peers.get(&id) else {
            return Err(MeshError::Refused("not a known peer of this node".into()));
        };
        let (peer, _) = self.call(peer.addr, Request::Ping).await?;
        Ok(peer.name)
    }

    /// Calls every known peer at the same time, each for at most `limit`, and
    /// returns each peer with its name or the problem. A peer that is off
    /// would otherwise hold the caller for the whole connect timeout of the
    /// network (about 30 s), once per peer.
    pub async fn ping_peers(&self, limit: Duration) -> Vec<(Peer, Result<String, MeshError>)> {
        let peers = self.peers();
        let calls = peers.iter().map(|p| async move {
            match tokio::time::timeout(limit, self.ping(p.id)).await {
                Ok(r) => r,
                Err(_) => Err(MeshError::Net(format!(
                    "no answer within {} ms",
                    limit.as_millis()
                ))),
            }
        });
        let answers = futures_util::future::join_all(calls).await;
        peers.into_iter().zip(answers).collect()
    }

    /// Sets the handler of forwarded space requests. Only the first call counts.
    pub fn set_app(&self, handler: Arc<dyn AppHandler>) {
        let _ = self.state.app.set(handler);
    }

    /// Forwards a space request to a known peer, and returns its answer.
    pub async fn app_call(
        &self,
        id: EndpointId,
        space: &str,
        body: Vec<u8>,
    ) -> Result<Vec<u8>, MeshError> {
        let Some(peer) = self.state.peers.get(&id) else {
            return Err(MeshError::Refused("not a known peer of this node".into()));
        };
        let req = Request::App {
            space: space.to_string(),
            body,
        };
        match self.call(peer.addr, req).await? {
            (_, Response::App(out)) => Ok(out),
            _ => Err(MeshError::Refused("unexpected answer".into())),
        }
    }

    /// Stops the node and closes its connections.
    pub async fn shutdown(&self) {
        let _ = self.router.shutdown().await;
    }

    async fn call(&self, addr: EndpointAddr, req: Request) -> Result<(Peer, Response), MeshError> {
        let call = Call {
            hello: self.state.hello(),
            req,
        };
        let conn = self
            .state
            .endpoint
            .connect(addr, NODE_ALPN)
            .await
            .map_err(net)?;
        let remote = conn.remote_id();
        let res = async {
            let (mut send, mut recv) = conn.open_bi().await.map_err(net)?;
            send.write_all(&serde_json::to_vec(&call)?)
                .await
                .map_err(net)?;
            send.finish().map_err(net)?;
            let raw = recv.read_to_end(MAX_MESSAGE).await.map_err(net)?;
            match serde_json::from_slice(&raw)? {
                Reply::Refused(why) => Err(MeshError::Refused(why)),
                Reply::Ok { hello, resp } => {
                    let body = self.state.check(remote, &hello)?;
                    let peer = Peer {
                        id: remote,
                        name: body.name,
                        addr: hello.addr,
                    };
                    Ok((peer, resp))
                }
            }
        }
        .await;
        conn.close(0u32.into(), b"done");
        res
    }
}

/// Checks a new or renewed membership against the node key in `data_dir`,
/// and saves it. A node that is not running uses it at its next start.
pub fn adopt_membership(
    data_dir: &Path,
    membership: Membership,
    wall: &impl Wall,
) -> Result<CertBody, MeshError> {
    fs::create_dir_all(data_dir)?;
    let key = load_or_create_key(data_dir)?;
    let (_, me, _) = load_membership(data_dir, &key, Some(membership), wall)?;
    Ok(me)
}

/// Loads the saved membership, or checks and saves a new one, and loads the
/// removal entries.
fn load_membership(
    dir: &Path,
    key: &SecretKey,
    new: Option<Membership>,
    wall: &impl Wall,
) -> Result<(Membership, CertBody, Removals), MeshError> {
    let id = key.public();
    let member_path = dir.join("member.json");
    let member = match new {
        Some(m) => m,
        None => match fs::read(&member_path) {
            Ok(raw) => serde_json::from_slice(&raw)?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Err(MeshError::NotMember(id)),
            Err(e) => return Err(e.into()),
        },
    };
    let mut removals: Removals = match fs::read(dir.join("removals.json")) {
        Ok(raw) => serde_json::from_slice(&raw)?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => Removals::default(),
        Err(e) => return Err(e.into()),
    };
    let now = wall.unix();
    removals.prune(now);
    let me = member
        .cert
        .check(&member.trust, &id.to_string(), now, &removals)
        .map_err(MeshError::BadMembership)?;
    save_json(&member_path, &member)?;
    Ok((member, me, removals))
}

/// The node key is the node's identity. Only the node's user can read it.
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
            write_private(&path, &key.to_bytes())?;
            Ok(key)
        }
        Err(e) => Err(e.into()),
    }
}

/// Writes a new file that only the current user can read (mode 0600). On
/// Windows the file takes the access list of its folder: keep the data folder
/// in the service user's profile.
fn write_private(path: &Path, data: &[u8]) -> io::Result<()> {
    use std::io::Write;
    let mut opts = fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    opts.open(path)?.write_all(data)
}

struct Handler(Arc<State>);

impl fmt::Debug for Handler {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Handler")
    }
}

impl ProtocolHandler for Handler {
    async fn accept(&self, conn: Connection) -> Result<(), AcceptError> {
        let remote = conn.remote_id();
        let (mut send, mut recv) = conn.accept_bi().await?;
        let raw = recv
            .read_to_end(MAX_MESSAGE)
            .await
            .map_err(AcceptError::from_err)?;
        let reply = match serde_json::from_slice::<Call>(&raw) {
            Err(_) => Reply::Refused("bad request".into()),
            Ok(call) => match self.0.check(remote, &call.hello) {
                Err(MeshError::Refused(why)) => Reply::Refused(why),
                Err(e) => return Err(AcceptError::from_err(io::Error::other(e.to_string()))),
                Ok(caller) => {
                    let resp = match call.req {
                        Request::Join => Ok(Response::Joined {
                            peers: self.0.peers.list(),
                        }),
                        Request::Ping => Ok(Response::Pong),
                        Request::App { space, body } => {
                            if !caller.allows(&space) {
                                Err(format!(
                                    "the certificate of {} does not allow space {space}",
                                    caller.name
                                ))
                            } else if let Some(app) = self.0.app.get() {
                                app.handle(caller, space, body).await.map(Response::App)
                            } else {
                                Err("this node does not serve spaces yet".into())
                            }
                        }
                    };
                    match resp {
                        Ok(resp) => Reply::Ok {
                            hello: self.0.hello(),
                            resp,
                        },
                        Err(why) => Reply::Refused(why),
                    }
                }
            },
        };
        let out = serde_json::to_vec(&reply).map_err(AcceptError::from_err)?;
        send.write_all(&out).await.map_err(AcceptError::from_err)?;
        send.finish().map_err(AcceptError::from_err)?;
        conn.closed().await;
        Ok(())
    }
}

impl fmt::Debug for Peers {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Peers")
    }
}
