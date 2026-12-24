use std::collections::HashMap;
use std::fmt;
use std::fs;
use std::future::Future;
use std::io;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::Duration;

use ether_trust::{Cert, CertBody, Membership, Removal, Removals, TrustError, TrustRoot, Wall};
use futures_util::Stream;
use iroh::endpoint::{ConnectOptions, Connection, RecvStream, SendStream, presets};
use iroh::protocol::{AcceptError, ProtocolHandler, Router};
use iroh::{Endpoint, EndpointAddr, EndpointId, RelayMode, SecretKey};
use serde::{Deserialize, Serialize};

use crate::peers::{Peer, Peers, save_json};
use crate::ticket::Ticket;
use crate::{NODE_ALPN, NODE_ALPN_2};

/// The membership of the node, in its data folder.
pub const MEMBER_FILE: &str = "member.json";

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

/// The body of a forwarded HTTP answer, in pieces as they come.
pub type BodyStream = Pin<Box<dyn Stream<Item = Result<Vec<u8>, String>> + Send>>;

/// The answer of an [`HttpHandler`]: the head and the body.
pub type HttpAnswer<'a> =
    Pin<Box<dyn Future<Output = Result<(Vec<u8>, BodyStream), String>> + Send + 'a>>;

/// Answers the whole HTTP requests that other nodes forward to this node
/// (the leader of the deployment). `req` is the request as the caller's
/// application encoded it; the answer is a head (status and headers, in the
/// application's form) and the body, which streams back to the caller.
pub trait HttpHandler: Send + Sync + 'static {
    fn handle(&self, caller: CertBody, req: Vec<u8>) -> HttpAnswer<'_>;
}

/// What a node of this version can do, as it says in each call and answer.
/// A node of an earlier version says nothing: a caller then uses only what
/// that version had. `http/1`: [`Mesh::http_call`].
pub const CAP_HTTP: &str = "http/1";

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
    /// The node could not connect to the peer: the call was not sent.
    #[error("network: {0}")]
    Unreachable(String),
    #[error("this node has no membership: ask the owner to sign a certificate for node {0}")]
    NotMember(EndpointId),
    #[error("the membership is not valid for this node: {0}")]
    BadMembership(TrustError),
    #[error("refused: {0}")]
    Refused(String),
    /// The node to call is not a peer of this node (or it is this node):
    /// the call was not sent.
    #[error("refused: not a known peer of this node")]
    UnknownPeer,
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
    /// What this node can do (see [`CAP_HTTP`]). A node of an earlier
    /// version sends none and ignores it.
    #[serde(default)]
    caps: Vec<String>,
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
    /// A whole HTTP request, forwarded to the leader of the deployment. Only
    /// to a node that has [`CAP_HTTP`]. The answer is framed: the length of
    /// the reply as 4 bytes, the reply, then the body until the stream ends.
    Http {
        req: Vec<u8>,
    },
}

#[derive(Serialize, Deserialize)]
enum Response {
    Joined {
        peers: Vec<Peer>,
    },
    Pong,
    App(Vec<u8>),
    /// The head of an HTTP answer; the body follows on the stream.
    Http(Vec<u8>),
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

/// This node's certificate, and what it says.
struct Own {
    cert: Cert,
    body: Arc<CertBody>,
}

/// The state that the node and its call handler share.
struct State {
    endpoint: Endpoint,
    trust: TrustRoot,
    /// This node's name. A renewed certificate has the same one.
    name: String,
    own: RwLock<Own>,
    member_path: PathBuf,
    peers: Peers,
    removals: Mutex<Removals>,
    removals_path: PathBuf,
    wall: Arc<dyn Wall>,
    app: OnceLock<Arc<dyn AppHandler>>,
    http: OnceLock<Arc<dyn HttpHandler>>,
    /// This node answers no `join` (see [`Mesh::close_joins`]).
    joins_closed: AtomicBool,
    /// What this node can do, beyond the mesh's own [`CAP_HTTP`].
    caps: OnceLock<Vec<String>>,
    /// What each peer said it can do, from its last call or answer.
    peer_caps: Mutex<HashMap<EndpointId, Vec<String>>>,
    /// The connection to each peer that this node called, kept for the next
    /// call. One async lock per peer, so two calls at once share one connect.
    conns: Mutex<HashMap<EndpointId, Arc<tokio::sync::Mutex<Option<Connection>>>>>,
    /// The connections that this node opened (a test and status count).
    connects: AtomicU64,
    /// The open connections that each peer made to this node (see
    /// [`State::drop_inbound`]).
    inbound: Mutex<HashMap<EndpointId, Vec<Connection>>>,
}

/// A connect to a peer that is connected to this node takes milliseconds. If
/// it takes this long, it goes to an address that the peer no longer has.
const STALE_PATH_AFTER: Duration = Duration::from_secs(2);

impl State {
    /// Closes the connections that `id` made to this node, and returns how
    /// many there were. `id` connects again with its next call.
    ///
    /// iroh sends to one address per peer, the "selected path", while any
    /// connection to the peer is open. When a node restarts with an overlap,
    /// its new process connects to this node while the old one still runs,
    /// and the old address stays selected after the old process is gone: each
    /// connect from here then goes to a dead address, for as long as the new
    /// process stays connected. With no open connection, iroh tries every
    /// known address.
    fn drop_inbound(&self, id: &EndpointId) -> usize {
        let gone = self.inbound.lock().expect("lock").remove(id);
        let gone = gone.unwrap_or_default();
        for c in &gone {
            c.close(0u32.into(), b"connect again");
        }
        gone.len()
    }

    fn hello(&self) -> Hello {
        let mut caps = vec![CAP_HTTP.to_string()];
        caps.extend(self.caps.get().cloned().unwrap_or_default());
        Hello {
            cert: self.own.read().expect("lock").cert.clone(),
            removals: self.removals.lock().expect("lock").entries(),
            addr: self.endpoint.addr(),
            caps,
        }
    }

    /// Takes in the other side's removals, then checks its certificate.
    fn check(&self, id: EndpointId, hello: &Hello) -> Result<CertBody, MeshError> {
        self.merge_removals(&hello.removals)?;
        let body = self.admit(id, &hello.cert, &hello.addr)?;
        self.peer_caps
            .lock()
            .expect("lock")
            .insert(id, hello.caps.clone());
        Ok(body)
    }

    /// Checks the certificate of node `id` against the trust root and the
    /// removals, and adds the node to the peers (or updates its address).
    fn admit(
        &self,
        id: EndpointId,
        cert: &Cert,
        addr: &EndpointAddr,
    ) -> Result<CertBody, MeshError> {
        let now = self.wall.unix();
        // Held until the node is in the peers, so a removal that comes in
        // the meantime either refuses it here or drops it after the add.
        let removals = self.removals.lock().expect("lock");
        let body = cert
            .check(&self.trust, &id.to_string(), now, &removals)
            .map_err(|e| MeshError::Refused(format!("node {}: {e}", id.fmt_short())))?;
        if addr.id != id {
            return Err(MeshError::Refused(format!(
                "node {}: the address is of another node",
                id.fmt_short()
            )));
        }
        let peer = Peer {
            id,
            name: body.name.clone(),
            addr: addr.clone(),
        };
        self.peers.add([peer], &self.endpoint.id())?;
        drop(removals);
        Ok(body)
    }

    fn merge_removals(&self, entries: &[Removal]) -> Result<usize, MeshError> {
        let now = self.wall.unix();
        let mut r = self.removals.lock().expect("lock");
        r.prune(now);
        let added = r.merge(&self.trust, entries, now);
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
        // The server picks the first of its protocols that the client
        // offers: the newest goes first.
        Self::start_with(cfg, membership, wall, &[NODE_ALPN_2, NODE_ALPN], None).await
    }

    /// [`Mesh::start`], answering only the protocols in `alpns` (a test makes
    /// a node of an earlier version with this). `bind`: only this address (a
    /// test makes a node with one address with this, as in a cloud group).
    async fn start_with(
        cfg: MeshConfig,
        membership: Option<Membership>,
        wall: impl Wall,
        alpns: &[&[u8]],
        bind: Option<std::net::SocketAddr>,
    ) -> Result<Self, MeshError> {
        fs::create_dir_all(&cfg.data_dir)?;
        let key = load_or_create_key(&cfg.data_dir)?;
        let (member, me, removals) = load_membership(&cfg.data_dir, &key, membership, &wall)?;
        let removals_path = cfg.data_dir.join("removals.json");

        let builder = match cfg.network {
            Network::Public => Endpoint::builder(presets::N0),
            Network::Direct => Endpoint::builder(presets::Minimal).relay_mode(RelayMode::Disabled),
        };
        let builder = match bind {
            Some(a) => builder.clear_ip_transports().bind_addr(a).map_err(net)?,
            None => builder,
        };
        let endpoint = builder.secret_key(key).bind().await.map_err(net)?;
        let state = Arc::new(State {
            endpoint: endpoint.clone(),
            trust: member.trust,
            name: me.name.clone(),
            own: RwLock::new(Own {
                cert: member.cert,
                body: Arc::new(me),
            }),
            member_path: cfg.data_dir.join(MEMBER_FILE),
            peers: Peers::load(&cfg.data_dir)?,
            removals: Mutex::new(removals),
            removals_path,
            wall: Arc::new(wall),
            app: OnceLock::new(),
            http: OnceLock::new(),
            joins_closed: AtomicBool::new(false),
            caps: OnceLock::new(),
            peer_caps: Mutex::new(HashMap::new()),
            conns: Mutex::new(HashMap::new()),
            connects: AtomicU64::new(0),
            inbound: Mutex::new(HashMap::new()),
        });
        let mut router = Router::builder(endpoint);
        for alpn in alpns {
            router = router.accept(*alpn, Handler(state.clone()));
        }
        Ok(Self {
            router: router.spawn(),
            state,
        })
    }

    /// How many connections this node opened to other nodes since it
    /// started. Calls to a peer share one connection while it works.
    pub fn connects(&self) -> u64 {
        self.state.connects.load(Ordering::Relaxed)
    }

    pub fn id(&self) -> EndpointId {
        self.state.endpoint.id()
    }

    pub fn name(&self) -> &str {
        &self.state.name
    }

    /// The certificate body of this node.
    pub fn cert(&self) -> Arc<CertBody> {
        self.state.own.read().expect("lock").body.clone()
    }

    /// The signed certificate of this node, as the owner made it.
    pub fn signed_cert(&self) -> Cert {
        self.state.own.read().expect("lock").cert.clone()
    }

    /// The owner keys that this node trusts.
    pub fn trust(&self) -> &TrustRoot {
        &self.state.trust
    }

    /// Takes a renewed certificate of this node and uses it from the next
    /// call on, with no restart. Returns false if it does not last longer
    /// than the one in use. Refused: a certificate that does not check, or
    /// one with another name or other spaces (that is a new membership, which
    /// a node takes at its start).
    pub fn renew(&self, cert: &Cert) -> Result<bool, MeshError> {
        let s = &self.state;
        let removals = s.removals.lock().expect("lock").clone();
        let body = cert
            .check(&s.trust, &self.id().to_string(), s.wall.unix(), &removals)
            .map_err(|e| MeshError::Refused(e.to_string()))?;
        let mut own = s.own.write().expect("lock");
        if body.name != own.body.name || body.spaces != own.body.spaces {
            return Err(MeshError::Refused(
                "the new certificate has another name or other spaces: start the node with the new membership".into(),
            ));
        }
        if body.expires <= own.body.expires {
            return Ok(false);
        }
        let member = Membership {
            trust: s.trust.clone(),
            cert: cert.clone(),
        };
        save_json(&s.member_path, &member)?;
        *own = Own {
            cert: member.cert,
            body: Arc::new(body),
        };
        Ok(true)
    }

    /// The current address of this node.
    pub fn addr(&self) -> EndpointAddr {
        self.state.endpoint.addr()
    }

    /// Takes in node `id` from its certificate and address, as the node
    /// published them (auto-join): a certificate that the owner signed for
    /// that node, not removed and not expired, makes it a peer. Anything else
    /// is refused, so a removed node stays out.
    pub fn learn(
        &self,
        id: EndpointId,
        cert: &Cert,
        addr: &EndpointAddr,
    ) -> Result<CertBody, MeshError> {
        if id == self.id() {
            return Err(MeshError::Refused("this node itself".into()));
        }
        self.state.admit(id, cert, addr)
    }

    /// What peer `id` said it can do in its last call or answer; None if it
    /// has not said yet (call [`Mesh::ping`] first). An empty list is a node
    /// of an earlier version.
    pub fn caps(&self, id: &EndpointId) -> Option<Vec<String>> {
        self.state.peer_caps.lock().expect("lock").get(id).cloned()
    }

    /// Says what this node can do beyond the mesh itself. Only the first
    /// call counts; call it before the node takes calls.
    pub fn set_caps(&self, caps: Vec<String>) {
        let _ = self.state.caps.set(caps);
    }

    /// Sets the handler of forwarded HTTP requests. Only the first call counts.
    pub fn set_http(&self, handler: Arc<dyn HttpHandler>) {
        let _ = self.state.http.set(handler);
    }

    /// Forwards a whole HTTP request to peer `id`, which must have
    /// [`CAP_HTTP`], and returns the head of its answer and the body as it
    /// streams. `again`: the request changes nothing (a GET), so a call on a
    /// kept connection that turns out to be dead tries once more on a new one.
    pub async fn http_call(
        &self,
        id: EndpointId,
        req: Vec<u8>,
        again: bool,
    ) -> Result<(Vec<u8>, BodyStream), MeshError> {
        let Some(peer) = self.state.peers.get(&id) else {
            return Err(MeshError::UnknownPeer);
        };
        let call = serde_json::to_vec(&Call {
            hello: self.state.hello(),
            req: Request::Http { req },
        })?;
        let (conn, kept) = self.connection(peer.addr.clone()).await?;
        match self.http_exchange(&conn, &call).await {
            Err(MeshError::Net(e)) => {
                self.forget(&conn);
                if !(kept && again) {
                    return Err(MeshError::Net(e));
                }
                let (conn, _) = self.connection(peer.addr).await?;
                let res = self.http_exchange(&conn, &call).await;
                if matches!(res, Err(MeshError::Net(_))) {
                    self.forget(&conn);
                }
                res
            }
            res => res,
        }
    }

    async fn http_exchange(
        &self,
        conn: &Connection,
        call: &[u8],
    ) -> Result<(Vec<u8>, BodyStream), MeshError> {
        let remote = conn.remote_id();
        let (mut send, mut recv) = conn.open_bi().await.map_err(net)?;
        send.write_all(call).await.map_err(net)?;
        send.finish().map_err(net)?;
        let mut len = [0u8; 4];
        recv.read_exact(&mut len).await.map_err(net)?;
        let len = u32::from_be_bytes(len) as usize;
        if len > MAX_MESSAGE {
            return Err(MeshError::Net(format!("an answer of {len} bytes")));
        }
        let mut raw = vec![0u8; len];
        recv.read_exact(&mut raw).await.map_err(net)?;
        let head = match serde_json::from_slice(&raw)? {
            Reply::Refused(why) => return Err(MeshError::Refused(why)),
            Reply::Ok { hello, resp } => {
                self.state.check(remote, &hello)?;
                match resp {
                    Response::Http(head) => head,
                    _ => return Err(MeshError::Refused("unexpected answer".into())),
                }
            }
        };
        let body = futures_util::stream::unfold(Some(recv), |st| async move {
            let mut r = st?;
            let mut buf = vec![0u8; 64 * 1024];
            match r.read(&mut buf).await {
                Ok(Some(n)) => {
                    buf.truncate(n);
                    Some((Ok(buf), Some(r)))
                }
                Ok(None) => None,
                Err(e) => Some((Err(e.to_string()), None)),
            }
        });
        Ok((head, Box::pin(body)))
    }

    /// Whether this node's certificate lets it serve or lead `space`.
    pub fn allows(&self, space: &str) -> bool {
        self.cert().allows(space)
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

    /// From now on this node refuses each `join` with its ticket. The nodes
    /// it learns of in another way (a record in the store) are not touched.
    pub fn close_joins(&self) {
        self.state.joins_closed.store(true, Ordering::SeqCst);
    }

    /// Joins the mesh through the member node at the ticket's address.
    pub async fn join(&self, ticket: &Ticket) -> Result<Peer, MeshError> {
        let (host, resp) = self.call(ticket.addr.clone(), Request::Join, true).await?;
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
            return Err(MeshError::UnknownPeer);
        };
        let (peer, _) = self.call(peer.addr, Request::Ping, true).await?;
        Ok(peer.name)
    }

    /// Calls every known peer at the same time, each for at most `limit`, and
    /// returns each peer with its name or the problem. A peer that is off
    /// would otherwise hold the caller for the whole connect timeout of the
    /// network (about 30 s), once per peer.
    pub async fn ping_peers(&self, limit: Duration) -> Vec<(Peer, Result<String, MeshError>)> {
        let peers = self.peers();
        let deadline = tokio::time::Instant::now() + limit;
        let calls = peers.iter().map(|p| async move {
            // An answer that comes at the limit or after it does not count,
            // also when it was quick enough to beat the timer.
            match tokio::time::timeout_at(deadline, self.ping(p.id)).await {
                Ok(r) if tokio::time::Instant::now() < deadline => r,
                _ => Err(MeshError::Net(format!(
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
            return Err(MeshError::UnknownPeer);
        };
        let req = Request::App {
            space: space.to_string(),
            body,
        };
        match self.call(peer.addr, req, false).await? {
            (_, Response::App(out)) => Ok(out),
            _ => Err(MeshError::Refused("unexpected answer".into())),
        }
    }

    /// Stops the node and closes its connections.
    pub async fn shutdown(&self) {
        let kept: Vec<_> = self.state.conns.lock().expect("lock").drain().collect();
        for (_, slot) in kept {
            // A connect in progress ends with the endpoint below.
            if let Some(c) = slot.try_lock().ok().and_then(|mut s| s.take()) {
                c.close(0u32.into(), b"stop");
            }
        }
        let _ = self.router.shutdown().await;
    }

    /// One call: a new stream on the kept connection to the peer (made if
    /// there is none, or if it closed). A connection that fails is dropped,
    /// so the next call connects again. `again`: the request may be sent a
    /// second time (it changes nothing), so a call on a kept connection that
    /// turns out to be dead tries once more on a new one.
    async fn call(
        &self,
        addr: EndpointAddr,
        req: Request,
        again: bool,
    ) -> Result<(Peer, Response), MeshError> {
        let call = serde_json::to_vec(&Call {
            hello: self.state.hello(),
            req,
        })?;
        let (conn, kept) = self.connection(addr.clone()).await?;
        match self.exchange_once(&conn, &call).await {
            Err(MeshError::Net(e)) => {
                self.forget(&conn);
                if !(kept && again) {
                    return Err(MeshError::Net(e));
                }
                let (conn, _) = self.connection(addr).await?;
                let res = self.exchange_once(&conn, &call).await;
                if matches!(res, Err(MeshError::Net(_))) {
                    self.forget(&conn);
                }
                res
            }
            res => res,
        }
    }

    /// [`Self::exchange`], but a call that its caller gives up on (a time
    /// limit, a closed request) takes the connection out of the pool: the
    /// peer may be gone without a word, and the next call must not wait on
    /// the same connection. Calls still running on it go on.
    async fn exchange_once(
        &self,
        conn: &Connection,
        call: &[u8],
    ) -> Result<(Peer, Response), MeshError> {
        struct Unkeep<'a> {
            mesh: &'a Mesh,
            conn: &'a Connection,
            done: bool,
        }
        impl Drop for Unkeep<'_> {
            fn drop(&mut self) {
                if !self.done {
                    self.mesh.unkeep(self.conn);
                }
            }
        }
        let mut guard = Unkeep {
            mesh: self,
            conn,
            done: false,
        };
        let res = self.exchange(conn, call).await;
        guard.done = true;
        res
    }

    /// The kept connection to the peer at `addr`, or a new one. `true` if
    /// it was kept from an earlier call. A peer of an earlier version answers
    /// only one call per connection: its connection is not kept.
    async fn connection(&self, addr: EndpointAddr) -> Result<(Connection, bool), MeshError> {
        let slot = self
            .state
            .conns
            .lock()
            .expect("lock")
            .entry(addr.id)
            .or_default()
            .clone();
        let mut slot = slot.lock().await;
        if let Some(c) = slot.as_ref()
            && c.close_reason().is_none()
        {
            return Ok((c.clone(), true));
        }
        *slot = None;
        let id = addr.id;
        let dial = |addr: EndpointAddr| async move {
            let opts = ConnectOptions::new().with_additional_alpns(vec![NODE_ALPN.to_vec()]);
            self.state
                .endpoint
                .connect_with_opts(addr, NODE_ALPN_2, opts)
                .await
                .map_err(net)?
                .await
                .map_err(net)
        };
        let mut first = std::pin::pin!(dial(addr.clone()));
        let conn = match tokio::time::timeout(STALE_PATH_AFTER, &mut first).await {
            Ok(r) => r,
            Err(_) if self.state.drop_inbound(&id) > 0 => dial(addr).await,
            Err(_) => first.await,
        }
        .map_err(|e| match e {
            MeshError::Net(e) => MeshError::Unreachable(e),
            e => e,
        })?;
        self.state.connects.fetch_add(1, Ordering::Relaxed);
        if conn.alpn() == NODE_ALPN_2 {
            *slot = Some(conn.clone());
        }
        Ok((conn, false))
    }

    /// Drops the kept connection `conn`, if it is still the kept one.
    fn forget(&self, conn: &Connection) {
        self.unkeep(conn);
        conn.close(0u32.into(), b"failed");
    }

    /// Takes `conn` out of the pool, if it is the kept one, and leaves it
    /// open for the calls still on it.
    fn unkeep(&self, conn: &Connection) {
        let slot = self
            .state
            .conns
            .lock()
            .expect("lock")
            .get(&conn.remote_id())
            .cloned();
        if let Some(slot) = slot
            && let Ok(mut s) = slot.try_lock()
            && s.as_ref()
                .is_some_and(|c| c.stable_id() == conn.stable_id())
        {
            *s = None;
        }
    }

    /// Sends one call on a new stream of `conn` and reads the answer. On a
    /// connection of the first form (one call each), closes it after.
    async fn exchange(
        &self,
        conn: &Connection,
        call: &[u8],
    ) -> Result<(Peer, Response), MeshError> {
        let remote = conn.remote_id();
        let res = async {
            let (mut send, mut recv) = conn.open_bi().await.map_err(net)?;
            send.write_all(call).await.map_err(net)?;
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
        if conn.alpn() != NODE_ALPN_2 {
            conn.close(0u32.into(), b"done");
        }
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
    let member_path = dir.join(MEMBER_FILE);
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
            ether_os::files::write_private_new(&path, &key.to_bytes())?;
            Ok(key)
        }
        Err(e) => Err(e.into()),
    }
}

struct Handler(Arc<State>);

impl fmt::Debug for Handler {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Handler")
    }
}

impl ProtocolHandler for Handler {
    /// Answers each stream of the connection, at the same time, until the
    /// caller closes it. A caller of the first form sends one call and then
    /// closes; a caller of the second form keeps the connection.
    async fn accept(&self, conn: Connection) -> Result<(), AcceptError> {
        let remote = conn.remote_id();
        self.0
            .inbound
            .lock()
            .expect("lock")
            .entry(remote)
            .or_default()
            .push(conn.clone());
        let mut calls = tokio::task::JoinSet::new();
        while let Ok((send, recv)) = conn.accept_bi().await {
            while calls.try_join_next().is_some() {}
            let state = self.0.clone();
            calls.spawn(async move {
                let _ = answer(&state, remote, send, recv).await;
            });
        }
        if let Some(open) = self.0.inbound.lock().expect("lock").get_mut(&remote) {
            open.retain(|c| c.stable_id() != conn.stable_id());
        }
        // The connection closed. A call that is still running finishes (a
        // write is not cut halfway); its answer has no one to go to.
        while calls.join_next().await.is_some() {}
        Ok(())
    }
}

/// Answers one call on its stream.
async fn answer(
    state: &State,
    remote: EndpointId,
    mut send: SendStream,
    mut recv: RecvStream,
) -> Result<(), MeshError> {
    let raw = recv.read_to_end(MAX_MESSAGE).await.map_err(net)?;
    let call = serde_json::from_slice::<Call>(&raw);
    // An HTTP request gets a framed answer, with its body after it.
    let framed = matches!(
        &call,
        Ok(Call {
            req: Request::Http { .. },
            ..
        })
    );
    let mut body: Option<BodyStream> = None;
    let reply = match call {
        Err(_) => Reply::Refused("bad request".into()),
        // Before the check, which would add the caller to the peers.
        Ok(Call {
            req: Request::Join, ..
        }) if state.joins_closed.load(Ordering::SeqCst) => {
            Reply::Refused("this deployment takes no new nodes with a ticket".into())
        }
        Ok(call) => match state.check(remote, &call.hello) {
            Err(MeshError::Refused(why)) => Reply::Refused(why),
            Err(e) => return Err(e),
            Ok(caller) => {
                let resp = match call.req {
                    Request::Join => Ok(Response::Joined {
                        peers: state.peers.list(),
                    }),
                    Request::Ping => Ok(Response::Pong),
                    Request::App { space, body } => {
                        if !caller.allows(&space) {
                            Err(format!(
                                "the certificate of {} does not allow space {space}",
                                caller.name
                            ))
                        } else if let Some(app) = state.app.get() {
                            app.handle(caller, space, body).await.map(Response::App)
                        } else {
                            Err("this node does not serve spaces yet".into())
                        }
                    }
                    Request::Http { req } => match state.http.get() {
                        Some(h) => h.handle(caller, req).await.map(|(head, b)| {
                            body = Some(b);
                            Response::Http(head)
                        }),
                        None => Err("this node does not take forwarded HTTP requests".into()),
                    },
                };
                match resp {
                    Ok(resp) => Reply::Ok {
                        hello: state.hello(),
                        resp,
                    },
                    Err(why) => Reply::Refused(why),
                }
            }
        },
    };
    let out = serde_json::to_vec(&reply)?;
    if framed {
        send.write_all(&(out.len() as u32).to_be_bytes())
            .await
            .map_err(net)?;
    }
    send.write_all(&out).await.map_err(net)?;
    if let Some(mut b) = body {
        use futures_util::StreamExt;
        while let Some(chunk) = b.next().await {
            match chunk {
                Ok(c) => send.write_all(&c).await.map_err(net)?,
                // The answer breaks off: the caller sees a reset, not a
                // short body that looks whole.
                Err(_) => {
                    let _ = send.reset(1u32.into());
                    return Ok(());
                }
            }
        }
    }
    send.finish().map_err(net)?;
    // Wait until the caller has read the answer (or gone), so the stream is
    // not reset before the answer arrives.
    let _ = send.stopped().await;
    Ok(())
}

impl fmt::Debug for Peers {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Peers")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ether_trust::{ManualWall, OwnerKey, Spaces, TrustRoot};

    const T0: u64 = 1_800_000_000;

    struct Echo;

    impl AppHandler for Echo {
        fn handle(
            &self,
            _caller: CertBody,
            space: String,
            body: Vec<u8>,
        ) -> Pin<Box<dyn Future<Output = Result<Vec<u8>, String>> + Send + '_>> {
            Box::pin(async move { Ok([space.as_bytes(), b"/", &body].concat()) })
        }
    }

    async fn node(dir: &Path, owner: &OwnerKey, name: &str, alpns: &[&[u8]]) -> Mesh {
        let dir = dir.join(name);
        let id = node_id(&dir).unwrap().to_string();
        let trust = TrustRoot {
            deployment: "dep".into(),
            owners: vec![owner.id()],
        };
        let cert = owner.certify(&CertBody::new("dep", &id, name, Spaces::All, T0));
        let cfg = MeshConfig {
            data_dir: dir,
            network: Network::Direct,
        };
        Mesh::start_with(
            cfg,
            Some(Membership { trust, cert }),
            ManualWall::new(T0),
            alpns,
            None,
        )
        .await
        .unwrap()
    }

    /// A node of an earlier version answers one call per connection: a new
    /// node still calls it, with a new connection for each call.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_node_of_the_first_form_still_answers() {
        let dir = tempfile::TempDir::new().unwrap();
        let owner = OwnerKey::generate();
        let old = node(dir.path(), &owner, "old", &[NODE_ALPN]).await;
        old.set_app(Arc::new(Echo));
        let new = node(dir.path(), &owner, "new", &[NODE_ALPN, NODE_ALPN_2]).await;
        new.join(&old.ticket()).await.unwrap();
        for i in 0..3u8 {
            let out = new
                .app_call(old.id(), "team", vec![b'0' + i])
                .await
                .unwrap();
            assert_eq!(out, [b"team/".as_slice(), &[b'0' + i]].concat());
        }
        assert_eq!(
            new.connects(),
            4,
            "the join and three calls, one connection each"
        );
        old.shutdown().await;
        new.shutdown().await;
    }

    /// A node with one address, on the data folder `dir`.
    async fn node_at_one_address(dir: &Path, membership: Option<Membership>) -> Mesh {
        let cfg = MeshConfig {
            data_dir: dir.to_path_buf(),
            network: Network::Direct,
        };
        let one = "127.0.0.1:0".parse().unwrap();
        let alpns: &[&[u8]] = &[NODE_ALPN_2, NODE_ALPN];
        let mesh = Mesh::start_with(cfg, membership, ManualWall::new(T0), alpns, Some(one))
            .await
            .unwrap();
        mesh.set_app(Arc::new(Echo));
        mesh
    }

    /// A restart in a cloud group: the new process of a node starts with the
    /// same identity while the old one still runs, and calls the others.
    /// After the old one stops, the others reach the new one. Before, they
    /// called the old address for as long as the new process was connected.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_node_that_restarts_with_an_overlap_is_reached_at_its_new_address() {
        let dir = tempfile::TempDir::new().unwrap();
        let owner = OwnerKey::generate();
        let member = |name: &str| {
            let id = node_id(&dir.path().join(name)).unwrap().to_string();
            Some(Membership {
                trust: TrustRoot {
                    deployment: "dep".into(),
                    owners: vec![owner.id()],
                },
                cert: owner.certify(&CertBody::new("dep", &id, name, Spaces::All, T0)),
            })
        };
        let server = node_at_one_address(&dir.path().join("server"), member("server")).await;
        let old = node_at_one_address(&dir.path().join("gateway"), member("gateway")).await;
        let id = old.id();
        server.join(&old.ticket()).await.unwrap();
        server.app_call(id, "team", b"1".to_vec()).await.unwrap();

        // The same node key and membership in a second process.
        let copy = dir.path().join("gateway-2");
        fs::create_dir_all(&copy).unwrap();
        for f in ["node.key", "member.json"] {
            fs::copy(dir.path().join("gateway").join(f), copy.join(f)).unwrap();
        }
        let new = node_at_one_address(&copy, None).await;
        assert_eq!(new.id(), id);
        new.join(&server.ticket()).await.unwrap();

        old.shutdown().await;
        drop(old);
        server.learn(id, &new.signed_cert(), &new.addr()).unwrap();
        let out = server.app_call(id, "team", b"2".to_vec()).await.unwrap();
        assert_eq!(out, b"team/2");
        // The new process connects again for its next call.
        new.ping(server.id()).await.unwrap();

        server.shutdown().await;
        new.shutdown().await;
    }
}
