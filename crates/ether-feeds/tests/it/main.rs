//! The tests of the private feeds, as one program. They start no node: the
//! router has a `Core` of `ether-testkit`, the feeds are fakes on this
//! computer, and a test asks and reads as the egress gateway of `ether` does.
//! The tests with a real node, and with the real `npm` and `dotnet`, are in
//! `crates/ether-e2e/tests` (`private_feeds.rs` and `ado_feeds.rs`).

mod ado_feeds;
mod private_feeds;

use axum::body::Body;
use axum::extract::Request;
use axum::http::response::Parts;
use axum::response::Response;

/// One call of a sandbox, with everything that it could try as a credential.
/// The gateway removes the headers before it reads a feed. Here they stay, so a
/// test sees that this crate passes none of them on.
fn from_sandbox(method: &str, path: &str) -> Request {
    Request::builder()
        .method(method)
        .uri(path)
        .header("authorization", "Basic ZnJvbTpzYW5kYm94")
        .header("cookie", "from=the-sandbox")
        .header("x-nuget-apikey", "from-the-sandbox")
        .header("x-forged", "from-the-sandbox")
        .header("accept", "application/json")
        .body(Body::empty())
        .unwrap()
}

/// The answer, which must have none of `secrets` in a header or in the body.
async fn answer(r: Response, secrets: &[&str]) -> (Parts, Vec<u8>) {
    let (head, body) = r.into_parts();
    let body = axum::body::to_bytes(body, 1 << 20).await.unwrap();
    let all = format!("{head:?}{}", String::from_utf8_lossy(&body));
    for t in secrets {
        assert!(!all.contains(t), "{t} in {all}");
    }
    (head, body.to_vec())
}

/// The text of a refusal: in the body for npm, in the status line for NuGet.
fn reason(head: &Parts, body: &[u8]) -> String {
    let v: serde_json::Value = serde_json::from_slice(body).unwrap();
    let e = v["error"].as_str().unwrap().to_string();
    let p = head.extensions.get::<hyper::ext::ReasonPhrase>().unwrap();
    assert_eq!(p.as_bytes(), e.as_bytes());
    e
}
