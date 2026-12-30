//! `ether doctor` and the public address: what goes wrong in front of a node, or
//! in its place. A real node is in `crates/ether-e2e/tests/reach.rs`. No test
//! waits for a time limit.

use std::sync::Arc;

use axum::Router;
use axum::extract::Query;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::get;
use ether_install::reach::{Reach, check};
use ether_operations::reach::answer;
use serde_json::json;

async fn serve(r: Router) -> String {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(l, r).await.unwrap() });
    base
}

#[derive(serde::Deserialize)]
struct Q {
    nonce: String,
}

fn events(text: String) -> Response {
    ([("content-type", "text/event-stream")], text).into_response()
}

#[tokio::test]
async fn a_proxy_that_keeps_the_events_back_is_seen() {
    // The proxy gives the whole stream at its end.
    let held = get(|Query(q): Query<Q>| async move {
        let a = answer("dep-1", &q.nonce);
        events(format!(
            "event: reach\ndata: {a}\n\nevent: end\ndata: {{}}\n\n"
        ))
    });
    let base = serve(Router::new().route("/api/v1/reach", held)).await;
    assert_eq!(check(&base, "dep-1").await, Reach::Buffered);
    // The proxy ends the stream with no event.
    let cut = get(|| async { events(String::new()) });
    let base = serve(Router::new().route("/api/v1/reach", cut)).await;
    assert_eq!(check(&base, "dep-1").await, Reach::Buffered);
    // An answer that a cache kept from an earlier check.
    let old = get(|| async {
        let a = answer("dep-1", "an-earlier-nonce");
        events(format!("event: reach\ndata: {a}\n\n"))
    });
    let base = serve(Router::new().route("/api/v1/reach", old)).await;
    assert_eq!(check(&base, "dep-1").await, Reach::Other);
}

#[tokio::test]
async fn what_answers_in_place_of_ether_is_named() {
    // A web page for every path, and an error page.
    let page = Router::new().fallback(|| async { "<html>Welcome</html>" });
    assert_eq!(
        check(&serve(page).await, "dep-1").await,
        Reach::NotEther(200)
    );
    let down = Router::new().fallback(|| async { StatusCode::BAD_GATEWAY });
    assert_eq!(
        check(&serve(down).await, "dep-1").await,
        Reach::NotEther(502)
    );
    // A sign-in proxy.
    let to = "https://login.example.com/x?back=1";
    let sign_in = Router::new().fallback(move || async move { Redirect::to(to) });
    let front = Reach::InFront("login.example.com".into());
    assert_eq!(check(&serve(sign_in).await, "dep-1").await, front);
    // An Ether from before this check.
    let v = get(|| async { axum::Json(json!({"version": "0.1.21", "node": "n1"})) });
    let old = Router::new().route("/api/v1/version", v);
    let older = Reach::Older("0.1.21".into());
    assert_eq!(check(&serve(old).await, "dep-1").await, older);
}

#[tokio::test]
async fn an_address_that_nothing_answers_is_named() {
    assert_eq!(check("ether.example.com", "dep-1").await, Reach::BadUrl);
    assert_eq!(
        check("ftp://ether.example.com", "dep-1").await,
        Reach::BadUrl
    );
    // `.invalid` is never in DNS (RFC 6761).
    let none = Reach::NoName("ether.invalid".into());
    assert_eq!(check("https://ether.invalid", "dep-1").await, none);
    // A port that was free a moment ago, and stays taken without a listener.
    let taken = tokio::net::TcpSocket::new_v4().unwrap();
    taken.bind("127.0.0.1:0".parse().unwrap()).unwrap();
    let closed = format!("http://{}", taken.local_addr().unwrap());
    assert!(matches!(check(&closed, "dep-1").await, Reach::NoAnswer(_)));
}

#[tokio::test]
async fn a_certificate_that_nobody_signed_is_named() {
    let key = rcgen::KeyPair::generate().unwrap();
    let cert = rcgen::CertificateParams::new(vec!["127.0.0.1".into()])
        .unwrap()
        .self_signed(&key)
        .unwrap();
    let chain = vec![cert.der().clone()];
    let key = rustls::pki_types::PrivateKeyDer::try_from(key.serialize_der()).unwrap();
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let tls = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(chain, key)
        .unwrap();
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(tls));
    tokio::spawn(async move {
        while let Ok((s, _)) = l.accept().await {
            let _ = acceptor.accept(s).await;
        }
    });
    let r = check(&format!("https://127.0.0.1:{port}"), "dep-1").await;
    assert!(matches!(r, Reach::Tls(_)), "{r:?}");
    // The proxy speaks plain HTTP at an https address.
    let plain = serve(Router::new().fallback(|| async { "hi" })).await;
    let r = check(&plain.replace("http://", "https://"), "dep-1").await;
    assert!(matches!(r, Reach::Tls(_)), "{r:?}");
}
