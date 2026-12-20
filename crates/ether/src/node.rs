//! A running node: the mesh, one leader lease per configured space, and the
//! local socket.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use ether_lease::{Elector, ElectorConfig, FolderStore, Role, SystemClock};
use ether_mesh::{Mesh, MeshConfig, Network, Ticket};
use ether_trust::{Membership, Removal, Spaces, Wall};
use tokio::sync::watch;
use tokio::task::JoinHandle;

use crate::Error;
use crate::config::{NetworkKind, NodeConfig};
use crate::local::{
    LeaseStatus, LocalInfo, LocalRequest, LocalResponse, PeerStatus, Status, serve_one, socket_name,
};

struct Inner {
    mesh: Mesh,
    roles: Mutex<BTreeMap<String, Role>>,
}

pub struct Node {
    inner: Arc<Inner>,
    dir: PathBuf,
    stop: watch::Sender<bool>,
    leases: Vec<JoinHandle<()>>,
    server: JoinHandle<()>,
}

impl Node {
    /// Starts the node in `dir`. Each lease takes its first turn before this
    /// returns, so the status shows a role at once.
    pub async fn start(
        dir: &Path,
        cfg: &NodeConfig,
        member: Option<Membership>,
        wall: impl Wall,
    ) -> Result<Self, Error> {
        let network = match cfg.network {
            NetworkKind::Public => Network::Public,
            NetworkKind::Direct => Network::Direct,
        };
        let mesh_cfg = MeshConfig {
            data_dir: dir.to_path_buf(),
            network,
        };
        let mesh = Mesh::start(mesh_cfg, member, wall).await?;
        if let Some(s) = cfg.spaces.iter().find(|s| !mesh.allows(s)) {
            mesh.shutdown().await;
            return Err(format!(
                "the certificate of {} does not allow space {s}",
                mesh.name()
            )
            .into());
        }
        let inner = Arc::new(Inner {
            mesh,
            roles: Mutex::new(BTreeMap::new()),
        });
        let (stop, stopped) = watch::channel(false);

        let mut leases = Vec::new();
        for space in &cfg.spaces {
            let store = FolderStore::new(cfg.referee.clone())?;
            let ecfg = ElectorConfig::default();
            let every = ecfg.ttl / 3;
            let key = format!("spaces/{space}/lease");
            let id = inner.mesh.id().to_string();
            let mut elector = Elector::new(store, SystemClock::new(), &key, &id, ecfg);
            let first = elector.tick().await?;
            inner
                .roles
                .lock()
                .expect("lock")
                .insert(space.clone(), first);
            let (inner, space, mut stopped) = (inner.clone(), space.clone(), stopped.clone());
            leases.push(tokio::spawn(async move {
                let mut timer = tokio::time::interval(every);
                timer.tick().await;
                loop {
                    tokio::select! {
                        _ = timer.tick() => {
                            match elector.tick().await {
                                Ok(role) => {
                                    inner.roles.lock().expect("lock").insert(space.clone(), role);
                                }
                                Err(e) => eprintln!("{space}: referee error: {e}"),
                            }
                        }
                        _ = stopped.changed() => {
                            if let Err(e) = elector.release().await {
                                eprintln!("{space}: release failed: {e}");
                            }
                            return;
                        }
                    }
                }
            }));
        }

        let token = new_token();
        write_private(&dir.join("local.token"), token.as_bytes())?;
        let socket = socket_name(dir, &inner.mesh.id().to_string());
        let server = serve(&socket, token, inner.clone(), stopped)?;
        let info = serde_json::to_vec(&LocalInfo { socket })?;
        fs::write(dir.join("local.json"), info)?;
        Ok(Node {
            inner,
            dir: dir.to_path_buf(),
            stop,
            leases,
            server,
        })
    }

    pub fn mesh(&self) -> &Mesh {
        &self.inner.mesh
    }

    /// Releases the leases, closes the socket and stops the mesh.
    pub async fn stop(self) {
        let _ = self.stop.send(true);
        for l in self.leases {
            let _ = l.await;
        }
        let _ = self.server.await;
        let _ = fs::remove_file(self.dir.join("local.json"));
        #[cfg(unix)]
        let _ = fs::remove_file(self.dir.join("ether.sock"));
        self.inner.mesh.shutdown().await;
    }
}

impl Inner {
    async fn handle(&self, req: LocalRequest) -> LocalResponse {
        match req {
            LocalRequest::Status => LocalResponse::Status(self.status().await),
            LocalRequest::Ticket => LocalResponse::Ticket(self.mesh.ticket().to_string()),
            LocalRequest::Join(text) => match text.parse::<Ticket>() {
                Err(e) => LocalResponse::Error(e.to_string()),
                Ok(t) => match self.mesh.join(&t).await {
                    Ok(host) => LocalResponse::Joined { through: host.name },
                    Err(e) => LocalResponse::Error(e.to_string()),
                },
            },
            LocalRequest::Remove(text) => match text.parse::<Removal>() {
                Err(e) => LocalResponse::Error(e.to_string()),
                Ok(r) => match self.mesh.apply_removals(&[r]) {
                    Ok(new) => LocalResponse::Removed { new },
                    Err(e) => LocalResponse::Error(e.to_string()),
                },
            },
        }
    }

    async fn status(&self) -> Status {
        let cert = self.mesh.cert();
        let mut peers = Vec::new();
        for p in self.mesh.peers() {
            let problem = self.mesh.ping(p.id).await.err().map(|e| e.to_string());
            peers.push(PeerStatus {
                id: p.id.to_string(),
                name: p.name,
                problem,
            });
        }
        let leases = self
            .roles
            .lock()
            .expect("lock")
            .iter()
            .map(|(space, role)| LeaseStatus {
                space: space.clone(),
                role: describe(role),
            })
            .collect();
        Status {
            id: self.mesh.id().to_string(),
            name: cert.name.clone(),
            deployment: cert.deployment.clone(),
            allowed: match &cert.spaces {
                Spaces::All => "all".into(),
                Spaces::Only(list) => list.join(", "),
            },
            cert_expires: cert.expires,
            leases,
            peers,
            removals: self.mesh.removals().len(),
        }
    }
}

pub fn describe(role: &Role) -> String {
    match role {
        Role::Leader { epoch } => format!("leader, epoch {epoch}"),
        Role::Follower { leader: Some(l) } => format!("follower of {l}"),
        Role::Follower { leader: None } => "follower".to_string(),
    }
}

#[cfg(unix)]
fn serve(
    socket: &str,
    token: String,
    inner: Arc<Inner>,
    mut stopped: watch::Receiver<bool>,
) -> io::Result<JoinHandle<()>> {
    use std::os::unix::fs::PermissionsExt;
    let _ = fs::remove_file(socket);
    let listener = tokio::net::UnixListener::bind(socket)?;
    fs::set_permissions(socket, fs::Permissions::from_mode(0o600))?;
    Ok(tokio::spawn(async move {
        loop {
            tokio::select! {
                res = listener.accept() => {
                    let Ok((stream, _)) = res else { continue };
                    let (inner, token) = (inner.clone(), token.clone());
                    tokio::spawn(async move {
                        let _ = serve_one(stream, &token, |req| async move { inner.handle(req).await }).await;
                    });
                }
                _ = stopped.changed() => return,
            }
        }
    }))
}

#[cfg(windows)]
fn serve(
    socket: &str,
    token: String,
    inner: Arc<Inner>,
    mut stopped: watch::Receiver<bool>,
) -> io::Result<JoinHandle<()>> {
    use tokio::net::windows::named_pipe::ServerOptions;
    let name = socket.to_string();
    let mut server = ServerOptions::new()
        .first_pipe_instance(true)
        .reject_remote_clients(true)
        .create(&name)?;
    Ok(tokio::spawn(async move {
        loop {
            tokio::select! {
                res = server.connect() => {
                    if res.is_err() {
                        continue;
                    }
                    // Make the next instance before this one is served, so a
                    // client that comes after this answer always finds one.
                    let Ok(next) = ServerOptions::new().reject_remote_clients(true).create(&name) else {
                        return;
                    };
                    let stream = std::mem::replace(&mut server, next);
                    let (inner, token) = (inner.clone(), token.clone());
                    tokio::spawn(async move {
                        let _ = serve_one(stream, &token, |req| async move { inner.handle(req).await }).await;
                    });
                }
                _ = stopped.changed() => return,
            }
        }
    }))
}

fn new_token() -> String {
    let mut b = [0u8; 32];
    getrandom::fill(&mut b).expect("the OS random source works");
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// Writes a file that only the current user can read (mode 0600 on Unix).
fn write_private(path: &Path, data: &[u8]) -> io::Result<()> {
    use std::io::Write;
    let _ = fs::remove_file(path);
    let mut opts = fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    opts.open(path)?.write_all(data)
}
