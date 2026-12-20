//! A store may close a connection after it refuses a conditional write,
//! without saying so in the answer. MinIO does: after a 412 it ends the
//! connection, with no `Connection: close` header. A request sent on that
//! connection before the client sees it close fails with a reset.
//!
//! The fake store here does the same, and closes the connection only once the
//! next request is on it, so the failure is certain if a connection that
//! carried a conditional write is used again.

use std::sync::{Arc, Mutex};

use ether_bucket::Location;
use ether_lease::{Cond, ObjectStore, StoreError};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

#[tokio::test]
async fn s3_conditional_write_never_shares_a_connection() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    tokio::spawn(async move {
        loop {
            let (conn, _) = listener.accept().await.unwrap();
            tokio::spawn(serve(conn, log.clone()));
        }
    });

    let env = |k: &str| match k {
        "ETHER_S3_ACCESS_KEY_ID" => Some("id".to_string()),
        "ETHER_S3_SECRET_ACCESS_KEY" => Some("secret".to_string()),
        _ => None,
    };
    let loc: Location = format!("s3+http://{addr}/b").parse().unwrap();
    let b = loc.open_with(env).unwrap();
    assert!(matches!(
        b.put("k", b"x", Cond::IfAbsent).await,
        Err(StoreError::Conflict)
    ));
    assert_eq!(b.get("k").await.unwrap(), None);
    assert!(matches!(
        b.put("k", b"y", Cond::IfAbsent).await,
        Err(StoreError::Conflict)
    ));
    assert_eq!(b.get("k").await.unwrap(), None);

    // Each conditional write asked the store to close its connection.
    let seen = seen.lock().unwrap().clone();
    let puts: Vec<_> = seen.iter().filter(|r| r.starts_with("put ")).collect();
    assert_eq!(puts.len(), 2, "{seen:?}");
    assert!(puts.iter().all(|r| r.ends_with("close")), "{seen:?}");
}

/// One connection of the fake store: a PUT gets a 412 and the connection ends
/// when the next request arrives on it, unanswered. A GET gets a 404.
async fn serve(mut conn: TcpStream, log: Arc<Mutex<Vec<String>>>) {
    let mut buf = Vec::new();
    loop {
        let Some((head, body_len)) = read_head(&mut conn, &mut buf).await else {
            return;
        };
        // The body (a few bytes) is read like any server would.
        while buf.len() < body_len {
            let mut chunk = [0u8; 1024];
            match conn.read(&mut chunk).await {
                Ok(0) | Err(_) => return,
                Ok(n) => buf.extend_from_slice(&chunk[..n]),
            }
        }
        buf.drain(..body_len);
        let lower = head.to_ascii_lowercase();
        let close = lower.contains("\r\nconnection: close");
        if head.starts_with("PUT ") {
            log.lock()
                .unwrap()
                .push(format!("put {}", if close { "close" } else { "keep" }));
            let body = "<Error><Code>PreconditionFailed</Code></Error>";
            let answer = format!(
                "HTTP/1.1 412 Precondition Failed\r\ncontent-length: {}\r\n\r\n{body}",
                body.len()
            );
            if conn.write_all(answer.as_bytes()).await.is_err() {
                return;
            }
            // Like MinIO: the connection is done, but the answer did not say
            // so. Wait for the client's next move, then drop it unanswered.
            let mut chunk = [0u8; 1024];
            let _ = conn.read(&mut chunk).await;
            return;
        }
        log.lock().unwrap().push("get".to_string());
        let body = "<Error><Code>NoSuchKey</Code></Error>";
        let answer = format!(
            "HTTP/1.1 404 Not Found\r\ncontent-length: {}\r\n\r\n{body}",
            body.len()
        );
        if conn.write_all(answer.as_bytes()).await.is_err() || close {
            return;
        }
    }
}

/// Reads one request head; returns it and the body length.
async fn read_head(conn: &mut TcpStream, buf: &mut Vec<u8>) -> Option<(String, usize)> {
    loop {
        if let Some(end) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&buf[..end]).to_string();
            buf.drain(..end + 4);
            let len = head
                .lines()
                .find_map(|l| {
                    let (k, v) = l.split_once(':')?;
                    k.eq_ignore_ascii_case("content-length")
                        .then(|| v.trim().parse().ok())?
                })
                .unwrap_or(0);
            return Some((head, len));
        }
        let mut chunk = [0u8; 1024];
        match conn.read(&mut chunk).await {
            Ok(0) | Err(_) => return None,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
        }
    }
}
