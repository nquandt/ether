//! The app under the supervisor (`ether run --supervisor ether --channel
//! <name>`, set up by `ether install`): the client of the supervisor's
//! channel, the session on which the supervisor asks the app to stop, and
//! the listeners that the supervisor holds and passes to the app.
//!
//! Outside this mode nothing here is used and the node binds its own
//! listeners, as before.

use std::net::SocketAddr;
use std::sync::OnceLock;

pub use ether_supervisor::Client;
pub use ether_supervisor::proto::Status;

static CLIENT: OnceLock<Client> = OnceLock::new();

/// Set once by the CLI, before the node starts.
pub fn set_channel(channel: &str) {
    let _ = CLIENT.set(Client::new(channel));
}

/// The supervisor's client, if the app runs under one.
pub fn client() -> Option<&'static Client> {
    CLIENT.get()
}

/// Opens the session. The receiver gets a value when the supervisor asks
/// the app to stop, or closes the session (the app runs only under its
/// supervisor, so it stops then too).
pub fn session(version: &str) -> std::io::Result<tokio::sync::oneshot::Receiver<()>> {
    let client = client().ok_or_else(|| std::io::Error::other("no supervisor"))?;
    let mut s = client.hello(version)?;
    let (tx, rx) = tokio::sync::oneshot::channel();
    std::thread::spawn(move || {
        loop {
            match s.message() {
                Ok(Some(m)) if m["op"] == "stop" => break,
                // An operation of a newer supervisor that this app does not
                // know: ignored.
                Ok(Some(_)) => continue,
                Ok(None) | Err(_) => break,
            }
        }
        let _ = tx.send(());
    });
    Ok(rx)
}

/// Opens the session if the app runs under the Ether supervisor.
pub fn open_session(
    sup: crate::update::Supervisor,
) -> std::io::Result<Option<tokio::sync::oneshot::Receiver<()>>> {
    if sup != crate::update::Supervisor::Ether {
        return Ok(None);
    }
    session(env!("CARGO_PKG_VERSION")).map(Some)
}

/// Resolves when the supervisor asks the app to stop (never without one).
pub async fn stopped(rx: Option<tokio::sync::oneshot::Receiver<()>>) {
    match rx {
        Some(rx) => {
            let _ = rx.await;
        }
        None => std::future::pending().await,
    }
}

/// A listener for `addr`: the supervisor's (it stays open across restarts
/// of the app) when the app runs under one, else bound here. If passing the
/// socket fails, the app binds it itself and says so.
pub async fn bind(addr: SocketAddr) -> std::io::Result<tokio::net::TcpListener> {
    if let Some(c) = client() {
        let c = c.clone();
        let asked = addr.to_string();
        let got = tokio::task::spawn_blocking(move || c.listen(&[asked]))
            .await
            .map_err(std::io::Error::other)
            .and_then(|r| r);
        match got.and_then(|mut ls| ls.pop().ok_or_else(|| std::io::Error::other("no socket"))) {
            Ok(l) => {
                l.set_nonblocking(true)?;
                return tokio::net::TcpListener::from_std(l);
            }
            Err(e) => eprintln!(
                "supervisor: could not take the listener for {addr} ({e}); binding it here, so a switch has a short gap"
            ),
        }
    }
    tokio::net::TcpListener::bind(addr).await
}

/// Calls the supervisor on a blocking thread.
pub async fn call<T: Send + 'static>(
    f: impl FnOnce(&Client) -> std::io::Result<T> + Send + 'static,
) -> Result<T, String> {
    let c = client().ok_or("no supervisor")?.clone();
    tokio::task::spawn_blocking(move || f(&c))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())
}
