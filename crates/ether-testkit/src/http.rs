//! Calls to a router, with a socket or without.

use std::collections::BTreeMap;
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::http::{HeaderMap, Request, StatusCode, header};
use serde_json::Value;
use tower::ServiceExt;

use ether_core::Core;
use ether_http::{ForwardedFor, Gate, SignIn};

use crate::Someone;

/// The check of who asks for the state of a feature, as a node makes it for a
/// deployment that is not a company's.
pub fn gate(core: &Arc<Core>) -> Arc<Gate> {
    gate_of(core, SignIn::Personal)
}

/// [`gate`] for the people of `sign_in`: a company has the part that reads its
/// groups again.
#[expect(clippy::disallowed_methods, reason = "a test has no node/start.rs")]
pub fn gate_of(core: &Arc<Core>, sign_in: SignIn) -> Arc<Gate> {
    Gate::new(core.clone(), sign_in).expect("the core and the sign-in agree")
}

/// `router` as the leader runs it for another node: each request is marked as
/// forwarded, with `proof` as the proof of who asks. For a person that is
/// [`Someone::token`]. A cookie does not count then.
pub fn forwarded(router: Router, proof: &str) -> Router {
    let proof = proof.to_string();
    let mark = move |mut req: Request<Body>| {
        #[expect(clippy::disallowed_methods, reason = "a test has no forward.rs")]
        ForwardedFor::mark(&mut req, proof.clone());
        async { req }
    };
    router.layer(axum::middleware::map_request(mark))
}

/// Serves `router` on a free port of this computer until the test ends, and
/// gives its address: `http://127.0.0.1:<port>`.
pub async fn serve(router: Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a free port");
    let addr = listener.local_addr().expect("the port");
    serve_on(listener, router);
    format!("http://{addr}")
}

/// [`serve`] on a port that the test has already: when the router must know its
/// own address, as for a link.
pub fn serve_on(listener: tokio::net::TcpListener, router: Router) {
    tokio::spawn(async move { axum::serve(listener, router).await });
}

/// An HTTP client with JSON bodies that keeps its cookies, as a browser does.
pub struct Client {
    to: To,
    cookies: BTreeMap<String, String>,
    /// Of the last answer.
    headers: HeaderMap,
}

enum To {
    Socket(reqwest::Client, String),
    Router(Router),
}

fn json_of(body: &[u8]) -> Value {
    serde_json::from_slice(body).unwrap_or(Value::Null)
}

impl Client {
    /// A client of the server at `base`. Each path is added to `base`.
    pub fn new(base: &str) -> Client {
        Client::to(To::Socket(reqwest::Client::new(), base.into()))
    }

    /// A client that calls `router` itself, with no socket: the fastest way.
    /// The router gets no address of the caller (`ConnectInfo`).
    pub fn direct(router: Router) -> Client {
        Client::to(To::Router(router))
    }

    fn to(to: To) -> Client {
        Client {
            to,
            cookies: BTreeMap::new(),
            headers: HeaderMap::new(),
        }
    }

    /// The same client with the session of `who`.
    pub fn signed_in(mut self, who: &Someone) -> Client {
        self.keep(&who.cookie);
        self
    }

    /// Sends a request and gives the status and the JSON body: null if there
    /// is none, or if it is not JSON.
    pub async fn send(
        &mut self,
        method: &str,
        path: &str,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let json = |b: Value| ("application/json", b.to_string().into_bytes());
        let (status, body) = self.call(method, path, body.map(json)).await;
        (status, json_of(&body))
    }

    /// [`Client::send`] with no body, for an answer that is a text, such as a
    /// file.
    pub async fn text(&mut self, method: &str, path: &str) -> (StatusCode, String) {
        let (status, body) = self.call(method, path, None).await;
        (status, String::from_utf8_lossy(&body).into_owned())
    }

    /// [`Client::send`] with a body that is no JSON, such as audio.
    pub async fn bytes(&mut self, method: &str, path: &str, body: Vec<u8>) -> (StatusCode, Value) {
        let body = ("application/octet-stream", body);
        let (status, body) = self.call(method, path, Some(body)).await;
        (status, json_of(&body))
    }

    /// `body`: its content type and its bytes.
    async fn call(
        &mut self,
        method: &str,
        path: &str,
        body: Option<(&str, Vec<u8>)>,
    ) -> (StatusCode, Bytes) {
        let (status, headers, body) = match &self.to {
            To::Socket(http, base) => {
                let method = method.parse().expect("a method");
                let mut req = http.request(method, format!("{base}{path}"));
                if let Some(c) = self.cookie() {
                    req = req.header(header::COOKIE, c);
                }
                if let Some((kind, b)) = body {
                    req = req.header(header::CONTENT_TYPE, kind).body(b);
                }
                let r = req.send().await.expect("an answer");
                let (status, headers) = (r.status(), r.headers().clone());
                (status, headers, r.bytes().await.expect("the body"))
            }
            To::Router(router) => {
                let mut req = Request::builder().method(method).uri(path);
                if let Some(c) = self.cookie() {
                    req = req.header(header::COOKIE, c);
                }
                let req = match body {
                    Some((kind, b)) => req.header(header::CONTENT_TYPE, kind).body(Body::from(b)),
                    None => req.body(Body::empty()),
                };
                let r = router.clone().oneshot(req.expect("a request")).await;
                let (parts, body) = r.expect("a router never fails").into_parts();
                let body = axum::body::to_bytes(body, usize::MAX).await;
                (parts.status, parts.headers, body.expect("the body"))
            }
        };
        self.keep_all(&headers);
        self.headers = headers;
        (status, body)
    }

    /// [`Client::send`] for a call that must work (2xx): gives the body.
    pub async fn ok(&mut self, method: &str, path: &str, body: Option<Value>) -> Value {
        let (status, v) = self.send(method, path, body).await;
        assert!(status.is_success(), "{method} {path}: {status} {v}");
        v
    }

    /// A header of the last answer.
    pub fn header(&self, name: &str) -> Option<&str> {
        let value = self.headers.get(name)?;
        Some(value.to_str().expect("a header in text"))
    }

    fn cookie(&self) -> Option<String> {
        let all: Vec<_> = self
            .cookies
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect();
        (!all.is_empty()).then(|| all.join("; "))
    }

    fn keep_all(&mut self, headers: &HeaderMap) {
        for c in headers.get_all(header::SET_COOKIE) {
            self.keep(c.to_str().expect("a cookie in text"));
        }
    }

    /// An empty value removes the cookie: so does a sign-out.
    fn keep(&mut self, cookie: &str) {
        let pair = cookie.split(';').next().unwrap_or_default();
        let (name, value) = pair.split_once('=').expect("name=value");
        if value.is_empty() {
            self.cookies.remove(name.trim());
        } else {
            self.cookies.insert(name.trim().into(), value.into());
        }
    }
}
