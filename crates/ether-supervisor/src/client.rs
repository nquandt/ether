//! The app's end of the channel. Each request opens its own connection;
//! the session (`hello`) stays open, and the supervisor sends `stop` on it.

use std::io::{self, Write};
use std::net::TcpListener;
use std::path::Path;

use data_encoding::BASE64;
use serde_json::Value;

use crate::channel::{self, Conn, read_line};
use crate::proto::{self, Request, Status};

/// The largest answer line.
const MAX_LINE: usize = 1024 * 1024;

/// A client of one supervisor channel.
#[derive(Clone, Debug)]
pub struct Client {
    channel: String,
}

/// The app's open session.
pub struct Session {
    conn: Conn,
    /// What the supervisor said to `hello`.
    pub hello: Value,
}

impl Session {
    /// Waits for the next message from the supervisor; `None` when the
    /// supervisor closed the session (the app then stops: it runs only
    /// under its supervisor).
    pub fn message(&mut self) -> io::Result<Option<Value>> {
        match read_line(&mut self.conn, MAX_LINE)? {
            None => Ok(None),
            Some(l) => serde_json::from_str(&l).map(Some).map_err(io::Error::other),
        }
    }
}

fn answer(conn: &mut Conn) -> io::Result<Value> {
    let line = read_line(conn, MAX_LINE)?
        .ok_or_else(|| io::Error::other("the supervisor closed the channel"))?;
    let v: Value = serde_json::from_str(&line).map_err(io::Error::other)?;
    match proto::answer_error(&v) {
        None => Ok(v),
        Some(e) => Err(io::Error::other(format!("the supervisor: {e}"))),
    }
}

impl Client {
    pub fn new(channel: impl Into<String>) -> Client {
        Client {
            channel: channel.into(),
        }
    }

    pub fn channel(&self) -> &str {
        &self.channel
    }

    fn send(&self, r: &Request) -> io::Result<Conn> {
        let mut c = channel::connect(&self.channel)?;
        if let Err(e) = c.write_all(format!("{}\n", proto::line(r)).as_bytes()) {
            // The supervisor answers a refused client at once and closes,
            // without reading: the write may then fail (a broken pipe) while
            // the answer waits to be read. Its answer says why.
            return Err(match answer(&mut c) {
                Err(a) if a.to_string().starts_with("the supervisor: ") => a,
                _ => e,
            });
        }
        Ok(c)
    }

    /// Sends a request and reads the answer (an error if it is not ok).
    pub fn request(&self, r: &Request) -> io::Result<Value> {
        let mut c = self.send(r)?;
        answer(&mut c)
    }

    /// Opens the session.
    pub fn hello(&self, version: &str) -> io::Result<Session> {
        let mut conn = self.send(&Request::Hello {
            version: version.into(),
            ops: proto::APP_OPS.iter().map(|s| s.to_string()).collect(),
        })?;
        let hello = answer(&mut conn)?;
        Ok(Session { conn, hello })
    }

    pub fn status(&self) -> io::Result<Status> {
        let v = self.request(&Request::Status)?;
        serde_json::from_value(v["status"].clone()).map_err(io::Error::other)
    }

    /// Offers a downloaded release: the manifest bytes, its signature and
    /// the archive. The version once the supervisor has it in place.
    pub fn offer(&self, manifest: &[u8], sig: &str, archive: &Path) -> io::Result<String> {
        let size = std::fs::metadata(archive)?.len();
        let mut c = self.send(&Request::Offer {
            manifest: BASE64.encode(manifest),
            sig: sig.trim().into(),
            size,
        })?;
        let mut f = std::fs::File::open(archive)?;
        let sent = io::copy(&mut f, &mut c)?;
        if sent != size {
            return Err(io::Error::other("the archive changed while it was sent"));
        }
        let v = answer(&mut c)?;
        Ok(v["version"].as_str().unwrap_or_default().to_string())
    }

    /// Asks for a cold switch to a version that is in place. The
    /// supervisor stops this app (on the session) and starts the version.
    pub fn switch(&self, version: &str) -> io::Result<()> {
        self.request(&Request::Switch {
            version: version.into(),
        })
        .map(|_| ())
    }

    /// Says the app serves.
    pub fn ready(&self) -> io::Result<()> {
        self.request(&Request::Ready {
            state: "serving".into(),
        })
        .map(|_| ())
    }

    pub fn rollback(&self) -> io::Result<()> {
        self.request(&Request::Rollback).map(|_| ())
    }

    pub fn repair(&self) -> io::Result<Vec<String>> {
        let v = self.request(&Request::Repair)?;
        Ok(serde_json::from_value(v["repaired"].clone()).unwrap_or_default())
    }

    /// The listening sockets for these addresses, held by the supervisor
    /// (they stay open across restarts of the app).
    pub fn listen(&self, addresses: &[String]) -> io::Result<Vec<TcpListener>> {
        let c = self.send(&Request::Listen {
            addresses: addresses.to_vec(),
        })?;
        let ls = take_listeners(c)?;
        if ls.len() != addresses.len() {
            return Err(io::Error::other(format!(
                "the supervisor passed {} sockets for {} addresses",
                ls.len(),
                addresses.len()
            )));
        }
        Ok(ls)
    }
}

#[cfg(unix)]
fn take_listeners(c: Conn) -> io::Result<Vec<TcpListener>> {
    // The answer line comes with the descriptors attached.
    let mut line = Vec::new();
    let mut fds = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        let (n, got) = crate::sys::unix::recv_fds(&c.s, &mut buf)?;
        fds.extend(got);
        if n == 0 {
            break;
        }
        line.extend_from_slice(&buf[..n]);
        if line.ends_with(b"\n") {
            break;
        }
        if line.len() > MAX_LINE {
            return Err(io::Error::other("the answer is too long"));
        }
    }
    let v: Value = serde_json::from_slice(&line).map_err(io::Error::other)?;
    if let Some(e) = proto::answer_error(&v) {
        return Err(io::Error::other(format!("the supervisor: {e}")));
    }
    Ok(fds.into_iter().map(TcpListener::from).collect())
}

#[cfg(windows)]
fn take_listeners(mut c: Conn) -> io::Result<Vec<TcpListener>> {
    let v = answer(&mut c)?;
    let shared = v["sockets"]
        .as_array()
        .ok_or_else(|| io::Error::other("the answer has no sockets"))?;
    shared
        .iter()
        .map(|s| {
            let b = BASE64
                .decode(s.as_str().unwrap_or_default().as_bytes())
                .map_err(io::Error::other)?;
            crate::sys::windows::socket_take(&b)
        })
        .collect()
}
