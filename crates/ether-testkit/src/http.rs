//! Calls to a router, with a socket or without.

use std::collections::BTreeMap;

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode, header};
use serde_json::Value;
use tower::ServiceExt;

use crate::Someone;

/// Serves `router` on a free port of this computer until the test ends, and
/// gives its address: `http://127.0.0.1:<port>`.
pub async fn serve(router: Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a free port");
    let addr = listener.local_addr().expect("the port");
    tokio::spawn(async move { axum::serve(listener, router).await });
    format!("http://{addr}")
}

/// An HTTP client with JSON bodies that keeps its cookies, as a browser does.
pub struct Client {
    to: To,
    cookies: BTreeMap<String, String>,
}

enum To {
    Socket(reqwest::Client, String),
    Router(Router),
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
        let (status, headers, text) = match &self.to {
            To::Socket(http, base) => {
                let method = method.parse().expect("a method");
                let mut req = http.request(method, format!("{base}{path}"));
                if let Some(c) = self.cookie() {
                    req = req.header(header::COOKIE, c);
                }
                if let Some(b) = &body {
                    req = req.json(b);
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
                let req = match &body {
                    Some(b) => req
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(Body::from(b.to_string())),
                    None => req.body(Body::empty()),
                };
                let r = router.clone().oneshot(req.expect("a request")).await;
                let (parts, body) = r.expect("a router never fails").into_parts();
                let body = axum::body::to_bytes(body, usize::MAX).await;
                (parts.status, parts.headers, body.expect("the body"))
            }
        };
        self.keep_all(&headers);
        (status, serde_json::from_slice(&text).unwrap_or(Value::Null))
    }

    /// [`Client::send`] for a call that must work (2xx): gives the body.
    pub async fn ok(&mut self, method: &str, path: &str, body: Option<Value>) -> Value {
        let (status, v) = self.send(method, path, body).await;
        assert!(status.is_success(), "{method} {path}: {status} {v}");
        v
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
