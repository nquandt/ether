//! A slow connection needs more than ten seconds for a large object, such
//! as the snapshot of a space. Each request had a limit of 10 s for all of
//! it, so there no snapshot could ever be stored, or restored.
//!
//! The fake store here waits longer than that in the middle of the data.

use std::time::Duration;

use ether_bucket::{Bucket, Location};
use ether_lease::{Cond, ObjectStore};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

/// Longer than the limit of a request with little data (10 s).
const PAUSE: Duration = Duration::from_secs(11);
/// At the slowest speed that a store must work on, this takes 30 s.
const SIZE: usize = 3 * 1024 * 1024;

#[tokio::test]
async fn a_large_object_may_take_longer_than_a_small_one() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let (conn, _) = listener.accept().await.unwrap();
            tokio::spawn(serve(conn));
        }
    });
    let s3 = open(&format!("s3+http://{addr}/b"));
    let azure = open(&format!("azure+http://{addr}/account/c"));
    let data = vec![7u8; SIZE];
    let (a, b, c, d) = tokio::join!(
        s3.put("k", &data, Cond::IfAbsent),
        s3.get("k"),
        azure.put("k", &data, Cond::IfAbsent),
        azure.get("k"),
    );
    a.expect("S3 put");
    assert_eq!(b.expect("S3 get").unwrap().0.len(), SIZE);
    c.expect("Azure put");
    assert_eq!(d.expect("Azure get").unwrap().0.len(), SIZE);
}

fn open(location: &str) -> Bucket {
    let env = |k: &str| match k {
        "ETHER_S3_ACCESS_KEY_ID" => Some("id".to_string()),
        "ETHER_S3_SECRET_ACCESS_KEY" => Some("secret".to_string()),
        "ETHER_AZURE_SAS" => Some("sig=x".to_string()),
        _ => None,
    };
    let loc: Location = location.parse().unwrap();
    loc.open_with(env).unwrap()
}

/// One request: half of the data, a pause, then the rest.
async fn serve(mut conn: TcpStream) {
    let mut buf = Vec::new();
    let end = loop {
        if let Some(at) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break at + 4;
        }
        if conn.read_buf(&mut buf).await.unwrap_or(0) == 0 {
            return;
        }
    };
    let half = vec![7u8; SIZE / 2];
    if buf.starts_with(b"PUT ") {
        let mut rest = vec![0u8; end + SIZE - buf.len()];
        let (first, last) = rest.split_at_mut(SIZE / 2);
        conn.read_exact(first).await.unwrap();
        tokio::time::sleep(PAUSE).await;
        conn.read_exact(last).await.unwrap();
        // S3 says 200, Azure 201.
        let status = if buf.starts_with(b"PUT /b/") {
            200
        } else {
            201
        };
        let answer = format!("HTTP/1.1 {status} OK\r\netag: \"1\"\r\ncontent-length: 0\r\n\r\n");
        conn.write_all(answer.as_bytes()).await.unwrap();
    } else {
        let head = format!("HTTP/1.1 200 OK\r\netag: \"1\"\r\ncontent-length: {SIZE}\r\n\r\n");
        conn.write_all(head.as_bytes()).await.unwrap();
        conn.write_all(&half).await.unwrap();
        tokio::time::sleep(PAUSE).await;
        conn.write_all(&half).await.unwrap();
    }
}
