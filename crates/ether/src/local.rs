//! The local socket of a running node: a Unix socket on Linux and macOS, a
//! named pipe on Windows. The CLI on the same computer uses it.
//!
//! Each connection carries one request and one answer, as one line of JSON
//! each. A request carries the token from `local.token` in the data folder,
//! so only a user who can read the data folder can use the socket.

use std::fs;
use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};

/// The largest request or answer.
const MAX_LINE: u64 = 1024 * 1024;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum LocalRequest {
    Status,
    /// A join ticket for this node.
    Ticket,
    /// Join the mesh through the member node at this ticket's address.
    Join(String),
    /// A removal entry from the owner.
    Remove(String),
    /// A one-time owner code: it claims a new deployment (the first owner),
    /// or signs the owner in on a new device.
    Claim,
    /// Where the store is, and the state of a move.
    StorageShow,
    /// Test a storage location (the CLI reads the credential from the
    /// environment, not from its arguments).
    StorageTest(crate::storage::Candidate),
    /// Start moving the store to a location.
    StorageMove(crate::storage::Candidate),
    /// Publish the issuer key of a new node (`ether issuer-key` on
    /// that node gives the text).
    StorageTrustKey(String),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum LocalResponse {
    Status(Status),
    Ticket(String),
    Joined {
        through: String,
    },
    Removed {
        new: usize,
    },
    Claim {
        code: String,
        link: String,
        /// The deployment has an owner: the code is a sign-in code.
        #[serde(default)]
        sign_in: bool,
        /// The link uses this node's own address (no base URL is set).
        #[serde(default)]
        local_link: bool,
    },
    Storage(Box<crate::storage::StorageInfo>),
    StorageTest(crate::storage::CheckReport),
    StorageMove(crate::storage::MoveState),
    /// The issuer key of this node is published.
    Trusted {
        node: String,
    },
    Error(String),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Status {
    pub id: String,
    pub name: String,
    pub deployment: String,
    /// "all", or the list of spaces that the certificate allows.
    pub allowed: String,
    /// Unix seconds.
    pub cert_expires: u64,
    pub leases: Vec<LeaseStatus>,
    pub peers: Vec<PeerStatus>,
    pub removals: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeaseStatus {
    pub space: String,
    pub role: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerStatus {
    pub id: String,
    pub name: String,
    /// `None` when the peer answered, else why it did not.
    pub problem: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct Envelope {
    token: String,
    req: LocalRequest,
}

/// Where the running node listens, kept in `local.json` in the data folder.
#[derive(Serialize, Deserialize)]
pub(crate) struct LocalInfo {
    pub socket: String,
}

/// The socket name of the node in `dir`.
pub(crate) fn socket_name(dir: &Path, node_id: &str) -> String {
    if cfg!(windows) {
        format!(r"\\.\pipe\ether-{}", &node_id[..16])
    } else {
        dir.join("ether.sock").to_string_lossy().into_owned()
    }
}

/// Sends one request to the running node in `dir`.
pub async fn call(dir: &Path, req: LocalRequest) -> io::Result<LocalResponse> {
    let not_running = |e: io::Error| {
        if e.kind() == io::ErrorKind::NotFound {
            io::Error::new(
                e.kind(),
                "the node is not running: start it with `ether run`",
            )
        } else {
            e
        }
    };
    let info: LocalInfo =
        serde_json::from_slice(&fs::read(dir.join("local.json")).map_err(not_running)?)
            .map_err(io::Error::other)?;
    let token = fs::read_to_string(dir.join("local.token"))?;
    let mut line = serde_json::to_vec(&Envelope { token, req }).map_err(io::Error::other)?;
    line.push(b'\n');
    #[cfg(unix)]
    let stream = tokio::net::UnixStream::connect(&info.socket)
        .await
        .map_err(not_running)?;
    #[cfg(windows)]
    let stream = tokio::net::windows::named_pipe::ClientOptions::new()
        .open(&info.socket)
        .map_err(not_running)?;
    exchange(stream, &line).await
}

/// Why a node seems to run on the data folder `dir`, or `None` when none
/// does. It checks the lock of the data folder (`node.lock`), then the local
/// socket that `local.json` names: an older node takes no lock, and a
/// crashed node leaves a `local.json` whose socket is gone.
pub async fn node_running(dir: &Path) -> io::Result<Option<String>> {
    if crate::node::data_dir_locked(dir)? {
        return Ok(Some(format!(
            "a node holds the lock of {}",
            dir.join(crate::node::LOCK_FILE).display()
        )));
    }
    let info: LocalInfo = match fs::read(dir.join("local.json")) {
        Ok(raw) => serde_json::from_slice(&raw).map_err(io::Error::other)?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    #[cfg(unix)]
    let open = tokio::net::UnixStream::connect(&info.socket)
        .await
        .map(drop);
    #[cfg(windows)]
    let open = tokio::net::windows::named_pipe::ClientOptions::new()
        .open(&info.socket)
        .map(drop);
    match open {
        Ok(()) => Ok(Some(format!("a node answers on {}", info.socket))),
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
            ) =>
        {
            Ok(None)
        }
        // Busy or not allowed: the pipe or socket is there, so a node runs.
        Err(e) => Ok(Some(format!("the socket {} is in use ({e})", info.socket))),
    }
}

async fn exchange<S: AsyncRead + AsyncWrite + Unpin>(
    mut stream: S,
    line: &[u8],
) -> io::Result<LocalResponse> {
    stream.write_all(line).await?;
    stream.flush().await?;
    let mut reader = BufReader::new(stream).take(MAX_LINE);
    let mut answer = String::new();
    reader.read_line(&mut answer).await?;
    serde_json::from_str(&answer).map_err(io::Error::other)
}

/// Reads one request, checks the token, and writes the answer of `handle`.
pub(crate) async fn serve_one<S, F, Fut>(stream: S, token: &str, handle: F) -> io::Result<()>
where
    S: AsyncRead + AsyncWrite + Unpin,
    F: FnOnce(LocalRequest) -> Fut,
    Fut: Future<Output = LocalResponse>,
{
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    (&mut reader).take(MAX_LINE).read_line(&mut line).await?;
    let resp = match serde_json::from_str::<Envelope>(&line) {
        Err(_) => LocalResponse::Error("bad request".into()),
        Ok(env) if !same(env.token.as_bytes(), token.as_bytes()) => {
            LocalResponse::Error("wrong token: use the CLI as the node's user".into())
        }
        Ok(env) => handle(env.req).await,
    };
    let mut out = serde_json::to_vec(&resp).map_err(io::Error::other)?;
    out.push(b'\n');
    let mut stream = reader.into_inner();
    stream.write_all(&out).await?;
    stream.shutdown().await
}

/// Compares two tokens in constant time.
fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}
