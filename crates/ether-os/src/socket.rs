//! A local socket between programs of one computer: a Unix socket on Linux
//! and macOS, a named pipe on Windows.

use std::io;
use std::path::Path;

use tokio::io::{AsyncRead, AsyncWrite};

/// The address of a local socket: the file `file` in `dir`, or on Windows
/// the pipe `pipe` (pipes have one namespace for the whole computer).
pub fn address(dir: &Path, file: &str, pipe: &str) -> String {
    if cfg!(windows) {
        format!(r"\\.\pipe\{pipe}")
    } else {
        dir.join(file).to_string_lossy().into_owned()
    }
}

/// Connects to the socket at `address`.
pub async fn connect(
    address: &str,
) -> io::Result<impl AsyncRead + AsyncWrite + Send + Unpin + use<>> {
    #[cfg(unix)]
    {
        tokio::net::UnixStream::connect(address).await
    }
    #[cfg(windows)]
    {
        tokio::net::windows::named_pipe::ClientOptions::new().open(address)
    }
}

/// Deletes the socket file of a listener that ended. A pipe has no file.
pub fn remove(address: &str) {
    if !cfg!(windows) {
        let _ = std::fs::remove_file(address);
    }
}

/// The server's end. Only the current user can connect on Unix (mode 0600);
/// on Windows only programs of this computer.
pub struct Listener {
    #[cfg(unix)]
    inner: tokio::net::UnixListener,
    #[cfg(windows)]
    name: String,
    /// The instance that waits for the next client; `None` when no further
    /// one could be made.
    #[cfg(windows)]
    next: Option<tokio::net::windows::named_pipe::NamedPipeServer>,
}

#[cfg(unix)]
impl Listener {
    pub fn bind(address: &str) -> io::Result<Listener> {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::remove_file(address);
        let inner = tokio::net::UnixListener::bind(address)?;
        std::fs::set_permissions(address, std::fs::Permissions::from_mode(0o600))?;
        Ok(Listener { inner })
    }

    /// The next client; an error is about that client only. `None`: the
    /// socket takes no more. A call may be dropped before it answers.
    pub async fn accept(
        &mut self,
    ) -> io::Result<Option<impl AsyncRead + AsyncWrite + Send + Unpin + use<>>> {
        self.inner.accept().await.map(|(stream, _)| Some(stream))
    }
}

#[cfg(windows)]
impl Listener {
    pub fn bind(address: &str) -> io::Result<Listener> {
        let next = tokio::net::windows::named_pipe::ServerOptions::new()
            .first_pipe_instance(true)
            .reject_remote_clients(true)
            .create(address)?;
        Ok(Listener {
            name: address.to_string(),
            next: Some(next),
        })
    }

    /// The next client; an error is about that client only. `None`: the
    /// socket takes no more. A call may be dropped before it answers.
    pub async fn accept(
        &mut self,
    ) -> io::Result<Option<impl AsyncRead + AsyncWrite + Send + Unpin + use<>>> {
        let Some(server) = &self.next else {
            return Ok(None);
        };
        server.connect().await?;
        // Make the next instance before this one is served, so a client
        // that comes after this answer always finds one.
        let next = tokio::net::windows::named_pipe::ServerOptions::new()
            .reject_remote_clients(true)
            .create(&self.name)
            .ok();
        let stream = std::mem::replace(&mut self.next, next);
        // With no next instance this client is not served either.
        Ok(stream.filter(|_| self.next.is_some()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    fn test_address(dir: &Path, name: &str) -> String {
        let pipe = format!("ether-os-test-{name}-{}", std::process::id());
        address(dir, "t.sock", &pipe)
    }

    #[tokio::test]
    async fn clients_connect_one_after_the_other() {
        let dir = tempfile::tempdir().unwrap();
        let at = test_address(dir.path(), "clients");
        let mut l = Listener::bind(&at).unwrap();
        for word in [b"one", b"two"] {
            let (client, server) = tokio::join!(connect(&at), l.accept());
            let (mut client, mut server) = (client.unwrap(), server.unwrap().unwrap());
            client.write_all(word).await.unwrap();
            let mut got = [0; 3];
            server.read_exact(&mut got).await.unwrap();
            assert_eq!(&got, word);
            server.write_all(b"ok!").await.unwrap();
            client.read_exact(&mut got).await.unwrap();
            assert_eq!(&got, b"ok!");
        }
    }

    #[tokio::test]
    async fn no_listener_is_not_found() {
        let dir = tempfile::tempdir().unwrap();
        let at = test_address(dir.path(), "none");
        let e = connect(&at).await.err().expect("nobody listens");
        assert_eq!(e.kind(), io::ErrorKind::NotFound);
    }

    #[tokio::test]
    async fn the_socket_file_is_private_and_goes_away() {
        let dir = tempfile::tempdir().unwrap();
        let at = test_address(dir.path(), "file");
        let l = Listener::bind(&at).unwrap();
        if cfg!(unix) {
            assert_eq!(crate::files::mode(Path::new(&at)).unwrap(), Some(0o600));
        }
        drop(l);
        remove(&at);
        assert!(!dir.path().join("t.sock").exists());
    }
}
