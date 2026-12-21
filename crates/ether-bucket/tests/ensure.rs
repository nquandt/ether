//! `ether up` checks the container of the store at each start. A SAS for one
//! container may list it but not make it (Azure answers 403 to the make):
//! the check looks first and makes the container only if it is missing, so
//! a container that is there gives no warning.

use std::sync::{Arc, Mutex};

use ether_bucket::{Container, Location};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

/// The answers of the fake Azure: to the list of the container, and to the
/// make.
#[derive(Clone, Copy)]
struct Fake {
    list: (u16, &'static str),
    make: (u16, &'static str),
}

/// Starts the fake; returns its location and the log of requests
/// (`GET list` or `PUT make`).
async fn start(fake: Fake) -> (Location, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let log = Arc::new(Mutex::new(Vec::new()));
    let seen = log.clone();
    tokio::spawn(async move {
        loop {
            let (mut conn, _) = listener.accept().await.unwrap();
            let seen = seen.clone();
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let head = loop {
                    let mut chunk = [0u8; 1024];
                    let n = conn.read(&mut chunk).await.unwrap();
                    if n == 0 {
                        return;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                    if let Some(end) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        break String::from_utf8_lossy(&buf[..end]).to_string();
                    }
                };
                let (what, (status, code)) =
                    if head.starts_with("GET ") && head.contains("comp=list") {
                        ("GET list", fake.list)
                    } else if head.starts_with("PUT ") && head.contains("restype=container") {
                        ("PUT make", fake.make)
                    } else {
                        ("other", (400, "BadRequest"))
                    };
                seen.lock().unwrap().push(what.to_string());
                let body = if status == 200 {
                    "<EnumerationResults><Blobs/></EnumerationResults>".to_string()
                } else {
                    format!("<Error><Code>{code}</Code></Error>")
                };
                let answer = format!(
                    "HTTP/1.1 {status} X\r\nx-ms-error-code: {code}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = conn.write_all(answer.as_bytes()).await;
            });
        }
    });
    let loc: Location = format!("azure+http://{addr}/acct/ether").parse().unwrap();
    (loc, log)
}

fn sas(k: &str) -> Option<String> {
    (k == "ETHER_AZURE_SAS").then(|| "sv=2022-11-02&sr=c&sp=rcwl&sig=x".to_string())
}

#[tokio::test]
async fn a_container_that_is_there_is_not_made_again() {
    let (loc, log) = start(Fake {
        list: (200, ""),
        make: (403, "AuthorizationPermissionMismatch"),
    })
    .await;
    let b = loc.open_with(sas).unwrap();
    assert_eq!(b.ensure_container().await.unwrap(), Container::There);
    assert_eq!(*log.lock().unwrap(), vec!["GET list"]);
}

#[tokio::test]
async fn a_missing_container_is_made() {
    let (loc, log) = start(Fake {
        list: (404, "ContainerNotFound"),
        make: (201, ""),
    })
    .await;
    let b = loc.open_with(sas).unwrap();
    assert_eq!(b.ensure_container().await.unwrap(), Container::Made);
    assert_eq!(*log.lock().unwrap(), vec!["GET list", "PUT make"]);
}

#[tokio::test]
async fn a_credential_that_can_neither_list_nor_make_gives_one_error() {
    let (loc, log) = start(Fake {
        list: (403, "AuthorizationPermissionMismatch"),
        make: (403, "AuthorizationPermissionMismatch"),
    })
    .await;
    let b = loc.open_with(sas).unwrap();
    let e = b.ensure_container().await.unwrap_err().to_string();
    assert!(e.contains("403"), "{e}");
    assert_eq!(*log.lock().unwrap(), vec!["GET list", "PUT make"]);
}
