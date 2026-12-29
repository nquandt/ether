//! Whole requests to the leader. A node that does not lead the space of an
//! API request sends the whole HTTP request to the leader in one mesh call,
//! and streams the answer back: one round trip, in place of one for each
//! read and write that the handler makes.
//!
//! - The caller's identity: the person's own session credential (the
//!   proof) goes in the mesh message, and the leader checks it against the
//!   session store, as it checks a cookie. The leader never takes a person ID
//!   from the forwarding node, and never takes the proof from a header (a
//!   request extension carries it, which no client can set). So a node can
//!   act as a person only with that person's own session. The mesh checked
//!   the calling node's certificate.
//! - Only the paths that serve shared data go (see [`target`]). What is
//!   about this node (its version, its updates, its storage, the Nodes
//!   page), the event stream, the sign-in steps that set cookies or build
//!   links from this node's base URL, and the Copilot sign-in (kept in this
//!   node's memory) stay here.
//! - A leader of an earlier version (no `http/1` and [`CAP_PROOF`] in its
//!   hello) gets the calls of each read and write, as before. A request from
//!   a follower of an earlier version (no proof) does not run on the leader:
//!   the answer says `moved`, and that follower serves the request itself.
//! - A request that the leader may have run is never sent twice: a GET goes
//!   again on a new connection if the kept one is dead; anything else gets a
//!   503 with `Retry-After`.

use std::sync::{Arc, OnceLock};

use axum::body::{Body, Bytes};
use axum::extract::{Request, State};
use axum::http::{HeaderName, HeaderValue, Method, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use ether_mesh::{BodyStream, CAP_HTTP, CertBody, EndpointId, HttpAnswer, HttpHandler, MeshError};
use futures_util::StreamExt;
use futures_util::future::BoxFuture;
use serde::{Deserialize, Serialize};
use tower::ServiceExt;

use crate::app::App;
use ether_core::facts::Core;
use ether_core::spaces::FORWARD_LIMIT;
use ether_data::model::DEPLOYMENT;
use ether_http::ForwardedFor;

/// The capability of a node that takes whole requests with the person's
/// proof (see `Envelope::proof`).
pub const CAP_PROOF: &str = "proof/1";

/// A forwarded request, as it goes in the mesh message.
#[derive(Serialize, Deserialize)]
struct Envelope {
    /// The space that the leader must lead.
    space: String,
    method: String,
    /// The path and query under `/api/v1`.
    uri: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
    /// The person's own session credential, as the client sent it (empty
    /// with no session). The leader checks it. None from a node of an
    /// earlier version, which sent a person ID that the leader no longer
    /// takes.
    #[serde(default)]
    proof: Option<String>,
}

/// The head of the answer.
#[derive(Serialize, Deserialize)]
struct Head {
    status: u16,
    headers: Vec<(String, String)>,
    /// The node does not lead the space (any more): nothing ran, and the
    /// forwarding node serves the request itself.
    #[serde(default)]
    moved: bool,
}

/// The header on an answer that the leader gave to a whole forwarded
/// request (for checks and measurements).
pub const FORWARDED_HEADER: &str = "ether-forwarded";

/// The largest request body that is forwarded.
const MAX_BODY: usize = 8 * 1024 * 1024;

/// The headers that do not go to the leader: the connection's own, and the
/// cookie (the proof goes in the message, not as a header).
fn hop(name: &str) -> bool {
    matches!(
        name,
        "connection" | "keep-alive" | "transfer-encoding" | "upgrade" | "te" | "trailer" | "cookie"
    )
}

/// The space whose leader serves the request at `path` (under `/api/v1`),
/// or None if it is served on this node.
pub fn target(method: &Method, path: &str) -> Option<String> {
    let seg: Vec<&str> = path.trim_start_matches('/').split('/').collect();
    match seg.as_slice() {
        ["s", space, ..] if !space.is_empty() => Some((*space).to_string()),
        ["me"] if method == Method::GET || method == Method::PATCH => Some(DEPLOYMENT.into()),
        ["me", "space-nodes", _] => Some(DEPLOYMENT.into()),
        // The return addresses are of this node's base URL, and the way back
        // needs the cookie.
        ["git", "github-app", ..] => None,
        // The deletion of a model also forgets this node's Copilot tokens.
        ["backends", _] if method == Method::DELETE => None,
        // This node calls the feed.
        ["private-feeds", _, "check"] => None,
        [
            "people" | "backends" | "git" | "private-feeds" | "projects" | "agents" | "threads"
            | "quick" | "work" | "inbox",
            ..,
        ] => Some(DEPLOYMENT.into()),
        _ => None,
    }
}

/// What the leader must know besides whole requests, for the request at
/// `path`: a leader of an earlier version answers a path that it does not
/// know with the page of the web app.
fn needs(path: &str) -> Option<&'static str> {
    let seg: Vec<&str> = path.trim_start_matches('/').split('/').collect();
    match seg.as_slice() {
        ["s", _, "threads", _, "files", ..] => Some(crate::files::CAP_FILES),
        ["s", _, "local", ..] => Some(crate::local_session::CAP_LOCAL),
        ["s", _, "computers", ..] => Some(crate::computers::CAP_COMPUTERS),
        ["projects", _, "import", ..] => Some(crate::import::server::CAP_IMPORT),
        ["private-feeds", ..] => Some(crate::private_feeds::CAP_PRIVATE_FEEDS),
        ["projects", _, "join"] => Some(crate::directory::CAP_DIRECTORY),
        ["projects", _, "work-source", ..] | ["work", _, "source-comments"] => {
            Some(crate::work_source::CAP_WORK_SOURCE)
        }
        _ => None,
    }
}

fn unavailable(msg: impl Into<String>) -> Response {
    let body = ether_api::setup::ApiError {
        code: "unavailable".into(),
        message: msg.into(),
    };
    (
        StatusCode::SERVICE_UNAVAILABLE,
        [(
            axum::http::header::RETRY_AFTER,
            ether_api::setup::RETRY_AFTER_SECS.to_string(),
        )],
        axum::Json(body),
    )
        .into_response()
}

/// The layer on `/api/v1`: sends the request to the leader of its space if
/// that is another node that takes whole requests; else serves it here.
///
/// While the request waits for the leader, this node watches the lease:
/// when it changes hands, a GET goes at once to the new leader (or is
/// served here when this node took the lease), and any other request gets
/// a 503 at once (the old leader may have run it), in place of a wait for
/// the time limit.
pub async fn layer(State(app): State<Arc<App>>, req: Request, next: Next) -> Response {
    if req.extensions().get::<ForwardedFor>().is_some() {
        return next.run(req).await;
    }
    if let Some(node) = ether_dictation::elsewhere(&app, req.uri().path()).await {
        return to_node(&app, &node, req).await;
    }
    let Some(space) = target(req.method(), req.uri().path()) else {
        return next.run(req).await;
    };
    let needs = needs(req.uri().path());
    let role = app.spaces.role_of(&space);
    let Some(id) = whole_leader(&app, &space, needs).await else {
        return next.run(req).await;
    };
    let id = match id {
        Ok(id) => id,
        Err(fail) => return fail,
    };
    // The identity: the person's own session credential, which the leader
    // checks.
    let jar = axum_extra::extract::CookieJar::from_headers(req.headers());
    let proof = ether_http::session_token(&jar).unwrap_or_default();
    let (parts, body) = req.into_parts();
    let body = match axum::body::to_bytes(body, MAX_BODY).await {
        Ok(b) => b,
        Err(e) => {
            return (StatusCode::PAYLOAD_TOO_LARGE, e.to_string()).into_response();
        }
    };
    let env = Envelope {
        space: space.clone(),
        method: parts.method.to_string(),
        uri: parts
            .uri
            .path_and_query()
            .map(|p| p.as_str().to_string())
            .unwrap_or_else(|| parts.uri.path().to_string()),
        headers: parts
            .headers
            .iter()
            .filter(|(n, _)| !hop(n.as_str()))
            .filter_map(|(n, v)| Some((n.to_string(), v.to_str().ok()?.to_string())))
            .collect(),
        body: body.to_vec(),
        proof: Some(proof),
    };
    let again = parts.method == Method::GET || parts.method == Method::HEAD;
    let raw = serde_json::to_vec(&env).expect("envelopes serialize");
    let mesh = app.spaces.mesh();
    let (mut id, mut role, mut tries) = (id, role, 1);
    let (head, stream) = loop {
        let leader = id.to_string();
        let call = tokio::time::timeout(FORWARD_LIMIT, mesh.http_call(id, raw.clone(), again));
        let res = tokio::select! {
            r = call => r,
            // The lease changed hands while the request waited.
            _ = app.spaces.role_moved(&space, role.clone()) => {
                if !again {
                    return unavailable(format!(
                        "the leader of space {space} changed while the request waited; it may have run there: send it again"
                    ));
                }
                role = app.spaces.role_of(&space);
                match whole_leader(&app, &space, needs).await {
                    Some(Ok(next_id)) if tries < ROUTE_TRIES => {
                        id = next_id;
                        tries += 1;
                        continue;
                    }
                    Some(Err(fail)) => return fail,
                    Some(Ok(_)) => {
                        return unavailable(format!("the leader of space {space} keeps changing"));
                    }
                    // This node leads the space now, or the new leader
                    // takes no whole requests: serve it here.
                    None => return next.run(Request::from_parts(parts, Body::from(body))).await,
                }
            }
        };
        match res {
            Ok(Ok(answer)) => break answer,
            // Refused before the request ran (a certificate, a bad message):
            // serve it here, with the calls of each read and write.
            Ok(Err(MeshError::Refused(_) | MeshError::UnknownPeer)) => {
                return next.run(Request::from_parts(parts, Body::from(body))).await;
            }
            Ok(Err(e)) => {
                app.spaces.went_silent(&leader);
                return unavailable(format!("the leader of space {space} does not answer: {e}"));
            }
            Err(_) => {
                app.spaces.went_silent(&leader);
                return unavailable(format!(
                    "the leader of space {space} does not answer: no answer within {} s",
                    FORWARD_LIMIT.as_secs()
                ));
            }
        }
    };
    let head: Head = match serde_json::from_slice(&head) {
        Ok(h) => h,
        Err(e) => return unavailable(format!("bad answer from the leader: {e}")),
    };
    if head.moved {
        return next.run(Request::from_parts(parts, Body::from(body))).await;
    }
    // The answer of a leader that dies while it streams never ends (a dead
    // peer goes quiet; the mesh connection times out after 30 s or more).
    // When the lease moves, the answer ends with an error, so the client
    // sees a broken answer at once and sends the write again.
    let moved = {
        let (app, space) = (app.clone(), space.clone());
        async move { app.spaces.role_moved(&space, role).await }
    };
    let mut resp = Response::new(Body::from_stream(until_moved(
        stream.map(|c| c.map(Bytes::from).map_err(std::io::Error::other)),
        moved,
    )));
    *resp.status_mut() = StatusCode::from_u16(head.status).unwrap_or(StatusCode::BAD_GATEWAY);
    for (n, v) in head.headers {
        if hop(&n) {
            continue;
        }
        if let (Ok(n), Ok(v)) = (HeaderName::try_from(n), HeaderValue::try_from(v)) {
            resp.headers_mut().append(n, v);
        }
    }
    resp.headers_mut()
        .insert(FORWARDED_HEADER, HeaderValue::from_static("1"));
    resp
}

/// The chunks of `stream` until `moved` ends; then one error, and no more.
fn until_moved<S, M>(
    stream: S,
    moved: M,
) -> impl futures_util::Stream<Item = Result<Bytes, std::io::Error>> + Send + 'static
where
    S: futures_util::Stream<Item = Result<Bytes, std::io::Error>> + Send + 'static,
    M: Future<Output = ()> + Send + 'static,
{
    let state = Some((Box::pin(stream), Box::pin(moved)));
    futures_util::stream::unfold(state, |state| async move {
        let (mut stream, mut moved) = state?;
        tokio::select! {
            item = stream.next() => item.map(|item| (item, Some((stream, moved)))),
            _ = &mut moved => Some((
                Err(std::io::Error::other(
                    "the leader changed while its answer came",
                )),
                None,
            )),
        }
    })
}

/// How many leaders one GET tries when the lease changes hands while it
/// waits.
const ROUTE_TRIES: u32 = 3;

/// The leader of `space` if it is another node that takes whole requests;
/// None to serve the request here (this node leads, no leader is known, or
/// the leader is of an earlier version); a 503 if that leader did not
/// answer just now.
/// `needs` is one more capability that the request needs (see [`needs`]).
async fn whole_leader(
    app: &Core,
    space: &str,
    needs: Option<&str>,
) -> Option<Result<EndpointId, Response>> {
    if app.spaces.leads(space) {
        return None;
    }
    let leader = app.spaces.leader_or_observed(space).await?;
    let id = leader.parse::<EndpointId>().ok()?;
    if app.spaces.silent(&leader) {
        return Some(Err(unavailable(format!(
            "the leader of space {space} did not answer just now; if it is gone, another node takes over when its lease ends"
        ))));
    }
    if !app.spaces.know(id).await {
        return None;
    }
    let mesh = app.spaces.mesh();
    if mesh.caps(&id).is_none() {
        let _ = tokio::time::timeout(FORWARD_LIMIT, mesh.ping(id)).await;
    }
    let has = |caps: &[String], want: &str| caps.iter().any(|c| c == want);
    if !mesh.caps(&id).is_some_and(|c| {
        has(&c, CAP_HTTP) && has(&c, CAP_PROOF) && needs.is_none_or(|n| has(&c, n))
    }) {
        return None;
    }
    Some(Ok(id))
}

/// The leader's side: runs a forwarded request through the API, as the
/// person whose session credential (the proof) it carries.
pub struct Leader {
    app: Arc<App>,
    router: OnceLock<axum::Router>,
}

impl Leader {
    pub fn new(app: Arc<App>) -> Self {
        Leader {
            app,
            router: OnceLock::new(),
        }
    }

    async fn run(&self, caller: CertBody, raw: Vec<u8>) -> Result<(Vec<u8>, BodyStream), String> {
        let env: Envelope = serde_json::from_slice(&raw).map_err(|e| e.to_string())?;
        // Every member serves the deployment space; a node that may not
        // does not speak for its people.
        if !caller.allows(DEPLOYMENT) || !caller.allows(&env.space) {
            return Err(format!(
                "the certificate of {} does not allow space {}",
                caller.name, env.space
            ));
        }
        // No proof: a follower of an earlier version, which sends a person
        // ID. Nothing runs here; it serves the request itself.
        let Some(proof) = env.proof else {
            return Ok(moved());
        };
        // A hint and a dictation are for this node, whoever leads (see
        // [`tell`] and [`to_node`]).
        let here = env.uri == HINT || ether_dictation::forwards(&env.uri);
        if !here && !self.app.spaces.leads(&env.space) {
            return Ok(moved());
        }
        let mut req = Request::builder()
            .method(env.method.as_str())
            .uri(format!("/api/v1{}", env.uri));
        for (n, v) in &env.headers {
            if !hop(&n.to_ascii_lowercase()) {
                req = req.header(n.as_str(), v.as_str());
            }
        }
        let mut req = req.body(Body::from(env.body)).map_err(|e| e.to_string())?;
        ForwardedFor::mark(&mut req, proof);
        let router = self
            .router
            .get_or_init(|| crate::api::service(self.app.clone()))
            .clone();
        // A router never fails: its error type is `Infallible`.
        let resp = router.oneshot(req).await.unwrap_or_else(|e| match e {});
        let (parts, body) = resp.into_parts();
        let head = Head {
            status: parts.status.as_u16(),
            headers: parts
                .headers
                .iter()
                .filter_map(|(n, v)| Some((n.to_string(), v.to_str().ok()?.to_string())))
                .collect(),
            moved: false,
        };
        let stream: BodyStream = Box::pin(
            body.into_data_stream()
                .map(|c| c.map(|b| b.to_vec()).map_err(|e| e.to_string())),
        );
        Ok((serde_json::to_vec(&head).expect("heads serialize"), stream))
    }
}

/// The hint that goes to a node which does not lead its space.
const HINT: &str = "/typing";

/// Passes the hint of a person ([`crate::typing`]) to `node`, which can start
/// a sandbox. Nobody hears of a failure: an older node knows no such path.
pub async fn tell(app: Arc<Core>, node: String, body: Vec<u8>, proof: String) {
    let Ok(id) = node.parse::<EndpointId>() else {
        return;
    };
    let env = Envelope {
        space: DEPLOYMENT.into(),
        method: Method::POST.to_string(),
        uri: HINT.into(),
        headers: vec![("content-type".into(), "application/json".into())],
        body,
        proof: Some(proof),
    };
    let raw = serde_json::to_vec(&env).expect("envelopes serialize");
    if app.spaces.know(id).await {
        let call = app.spaces.mesh().http_call(id, raw, false);
        let _ = tokio::time::timeout(FORWARD_LIMIT, call).await;
    }
}

/// The node `node`, if it answers and says that it has `cap`.
async fn node_with(app: &Core, node: &str, cap: &str) -> Option<EndpointId> {
    let id = node.parse::<EndpointId>().ok()?;
    if !app.spaces.know(id).await {
        return None;
    }
    let mesh = app.spaces.mesh();
    if mesh.caps(&id).is_none() {
        let _ = tokio::time::timeout(FORWARD_LIMIT, mesh.ping(id)).await;
    }
    let caps = mesh.caps(&id)?;
    caps.iter().any(|c| c == cap).then_some(id)
}

/// Sends one request to `node`, which need not lead the deployment space
/// ([`ether_dictation`]). Its answer, or why there is none.
async fn send_to(
    app: &Core,
    node: &str,
    env: &Envelope,
    again: bool,
) -> Result<(Head, BodyStream), String> {
    let id = node_with(app, node, ether_dictation::CAP_SPEECH)
        .await
        .ok_or("it does not answer")?;
    let raw = serde_json::to_vec(env).expect("envelopes serialize");
    let call = app.spaces.mesh().http_call(id, raw, again);
    let (head, body) = tokio::time::timeout(FORWARD_LIMIT, call)
        .await
        .map_err(|_| "it does not answer")?
        .map_err(|e| e.to_string())?;
    let head: Head = serde_json::from_slice(&head).map_err(|e| e.to_string())?;
    if head.moved {
        return Err("it does not take the request".into());
    }
    Ok((head, body))
}

/// The way of voice to text to the other nodes.
pub struct SpeechNodes(pub Arc<Core>);

impl ether_dictation::Nodes for SpeechNodes {
    fn can<'a>(&'a self, node: &'a str) -> BoxFuture<'a, bool> {
        let there = node_with(&self.0, node, ether_dictation::CAP_SPEECH);
        Box::pin(async { there.await.is_some() })
    }

    fn ask<'a>(
        &'a self,
        node: &'a str,
        method: Method,
        path: &'a str,
        body: Vec<u8>,
        proof: String,
    ) -> BoxFuture<'a, Option<Vec<u8>>> {
        Box::pin(ask(&self.0, node, method, path, body, proof))
    }
}

/// Asks `node` as the person of `proof`. The body of its answer, if that is
/// a 200.
async fn ask(
    app: &Core,
    node: &str,
    method: Method,
    uri: &str,
    body: Vec<u8>,
    proof: String,
) -> Option<Vec<u8>> {
    let again = method == Method::GET;
    let env = Envelope {
        space: DEPLOYMENT.into(),
        method: method.to_string(),
        uri: uri.into(),
        headers: vec![("content-type".into(), "application/json".into())],
        body,
        proof: Some(proof),
    };
    let (head, mut stream) = send_to(app, node, &env, again).await.ok()?;
    let mut all = Vec::new();
    while let Some(c) = stream.next().await {
        all.extend(c.ok()?);
    }
    (head.status == 200).then_some(all)
}

/// Passes the request of a dictation to `node`, which has the engine.
async fn to_node(app: &Core, node: &str, req: Request) -> Response {
    let (parts, body) = req.into_parts();
    let body = match axum::body::to_bytes(body, ether_dictation::MAX_PART).await {
        Ok(b) => b,
        Err(e) => return (StatusCode::PAYLOAD_TOO_LARGE, e.to_string()).into_response(),
    };
    let jar = axum_extra::extract::CookieJar::from_headers(&parts.headers);
    let env = Envelope {
        space: DEPLOYMENT.into(),
        method: parts.method.to_string(),
        uri: parts
            .uri
            .path_and_query()
            .map_or_else(|| parts.uri.path().to_string(), |p| p.as_str().to_string()),
        headers: vec![("content-type".into(), "application/octet-stream".into())],
        body: body.to_vec(),
        proof: Some(ether_http::session_token(&jar).unwrap_or_default()),
    };
    match send_to(app, node, &env, false).await {
        Ok((head, stream)) => {
            let body = Body::from_stream(
                stream.map(|c| c.map(Bytes::from).map_err(std::io::Error::other)),
            );
            let mut resp = Response::new(body);
            *resp.status_mut() =
                StatusCode::from_u16(head.status).unwrap_or(StatusCode::BAD_GATEWAY);
            for (n, v) in head.headers {
                if let (false, Ok(n), Ok(v)) =
                    (hop(&n), HeaderName::try_from(n), HeaderValue::try_from(v))
                {
                    resp.headers_mut().append(n, v);
                }
            }
            resp.headers_mut()
                .insert(FORWARDED_HEADER, HeaderValue::from_static("1"));
            resp
        }
        Err(e) => unavailable(format!("the node with the speech engine: {e}")),
    }
}

/// The answer "this node does not run it": the follower serves the request
/// itself.
fn moved() -> (Vec<u8>, BodyStream) {
    let head = Head {
        status: 503,
        headers: Vec::new(),
        moved: true,
    };
    let none: BodyStream = Box::pin(futures_util::stream::empty());
    (serde_json::to_vec(&head).expect("heads serialize"), none)
}

impl HttpHandler for Leader {
    fn handle(&self, caller: CertBody, req: Vec<u8>) -> HttpAnswer<'_> {
        Box::pin(self.run(caller, req))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An answer that stops coming (its leader died) ends with an error
    /// when the lease moves; an answer that ends, ends as it is.
    #[tokio::test]
    async fn an_answer_that_stops_coming_ends_when_the_lease_moves() {
        let (tx, rx) = tokio::sync::oneshot::channel::<()>();
        let chunk = Ok(Bytes::from_static(b"{\"a\":"));
        let quiet = futures_util::stream::iter([chunk]).chain(futures_util::stream::pending());
        let mut answer = Box::pin(until_moved(quiet, async move {
            let _ = rx.await;
        }));
        assert_eq!(answer.next().await.unwrap().unwrap(), &b"{\"a\":"[..]);
        tx.send(()).unwrap();
        assert!(answer.next().await.unwrap().is_err());
        assert!(answer.next().await.is_none());

        let whole = futures_util::stream::iter([Ok(Bytes::from_static(b"{}"))]);
        let answer: Vec<_> = until_moved(whole, std::future::pending()).collect().await;
        assert_eq!(answer.len(), 1);
        assert_eq!(answer[0].as_ref().unwrap(), &b"{}"[..]);
    }

    #[test]
    fn only_the_paths_of_shared_data_go_to_the_leader() {
        let get = Method::GET;
        assert_eq!(target(&get, "/s/sam/threads/th_1").as_deref(), Some("sam"));
        assert_eq!(target(&get, "/threads").as_deref(), Some(DEPLOYMENT));
        assert_eq!(target(&get, "/quick").as_deref(), Some(DEPLOYMENT));
        assert_eq!(target(&get, "/me").as_deref(), Some(DEPLOYMENT));
        assert_eq!(target(&Method::PATCH, "/me").as_deref(), Some(DEPLOYMENT));
        assert_eq!(
            target(&Method::POST, "/projects/p1/schedules").as_deref(),
            Some(DEPLOYMENT)
        );
        assert_eq!(target(&Method::DELETE, "/backends/be_1"), None);
        for local in [
            "/version",
            "/nodes",
            "/system",
            "/events",
            "/me/devices",
            "/sign-out",
            "/claim",
            "/pair",
            "/pair/status",
            "/pairings/x",
            "/oidc/start",
            "/oidc/callback",
            "/updates",
            "/deployment/storage",
            "/deployment/updates",
            "/copilot/sign-in",
            "/search",
            "/setup",
            "/git/github-app",
            "/git/github-app/created",
            "/git/github-app/installed",
            "/git/github-app/git_1/install",
        ] {
            assert_eq!(target(&get, local), None, "{local}");
        }
    }

    #[test]
    fn a_leader_without_a_part_of_the_api_does_not_get_it() {
        let files = Some(crate::files::CAP_FILES);
        assert_eq!(needs("/s/sam/threads/th_1/files"), files);
        assert_eq!(needs("/s/sam/threads/th_1/files/sf_1/content"), files);
        let computers = Some(crate::computers::CAP_COMPUTERS);
        assert_eq!(needs("/s/sam/computers"), computers);
        assert_eq!(needs("/s/sam/computers/c1/starts/s1/take"), computers);
        assert_eq!(needs("/s/sam/threads/th_1"), None);
        assert_eq!(needs("/threads"), None);
    }

    /// Where a request goes, as text: `here`; the space whose leader serves
    /// it, with what that leader must know; the capability of the node that
    /// the settings choose. `, asked`: a node that does not lead the
    /// deployment space takes it too, from another node.
    fn way(method: &str, path: &str) -> String {
        let method = method.parse().unwrap();
        let chosen = path.starts_with("/speech/dictations");
        let to = match target(&method, path) {
            _ if chosen => format!("chosen {}", ether_dictation::CAP_SPEECH),
            Some(space) => match needs(path) {
                Some(cap) => format!("{space} {cap}"),
                None => space,
            },
            None => "here".into(),
        };
        let asked = path == HINT || ether_dictation::forwards(path);
        if asked { format!("{to}, asked") } else { to }
    }

    #[test]
    fn each_request_goes_to_its_node() {
        let all = "GET POST PUT PATCH DELETE";
        let table = [
            // The leader of the space of the path.
            (all, "/s/sam/threads", "sam"),
            (all, "/s/sam/threads/th_1", "sam"),
            (all, "/s/sam/threads/th_1/messages", "sam"),
            (all, "/s/sam", "sam"),
            (all, "/s/sam/threads/th_1/files", "sam files/1"),
            (all, "/s/sam/threads/th_1/files/f_1/content", "sam files/1"),
            (all, "/s/sam/local", "sam local/1"),
            (all, "/s/sam/local/th_1/turn", "sam local/1"),
            (all, "/s/sam/localhost", "sam"),
            (all, "/s/sam/computers", "sam computers/1"),
            (
                all,
                "/s/sam/computers/c_1/starts/s_1/take",
                "sam computers/1",
            ),
            (all, "/s/", "here"),
            (all, "/s//threads", "here"),
            (all, "/s//local", "here"),
            (all, "/s", "here"),
            // The leader of the deployment space.
            ("GET PATCH", "/me", "deployment"),
            ("POST PUT DELETE", "/me", "here"),
            (all, "/me/space-nodes/n_1", "deployment"),
            (all, "/me/space-nodes", "here"),
            (all, "/me/space-nodes/n_1/more", "here"),
            (all, "/me/devices", "here"),
            (all, "/me/push", "here"),
            (all, "/people", "deployment"),
            (all, "/people/p_1/access", "deployment"),
            (all, "/agents/a_1/runs", "deployment"),
            (all, "/threads", "deployment"),
            (all, "/quick/th_1/keep", "deployment"),
            (all, "/inbox/i_1", "deployment"),
            (all, "//threads", "deployment"),
            (all, "/threadsX", "here"),
            (all, "/backends", "deployment"),
            ("GET POST PUT PATCH", "/backends/be_1", "deployment"),
            ("DELETE", "/backends/be_1", "here"),
            ("DELETE", "/backends", "deployment"),
            ("DELETE", "/backends/be_1/models", "deployment"),
            (all, "/git", "deployment"),
            (all, "/git/git_1/repos", "deployment"),
            (all, "/git/github-app", "here"),
            (all, "/git/github-app/created", "here"),
            (all, "/git/github-app/git_1/install", "here"),
            (all, "/git/github-apps", "deployment"),
            (all, "/private-feeds", "deployment private-feeds/1"),
            (all, "/private-feeds/pf_1", "deployment private-feeds/1"),
            (all, "/private-feeds/pf_1/check", "here"),
            (
                all,
                "/private-feeds/pf_1/check/x",
                "deployment private-feeds/1",
            ),
            (all, "/projects", "deployment"),
            (all, "/projects/p_1", "deployment"),
            (all, "/projects/p_1/schedules", "deployment"),
            (all, "/projects/p_1/join", "deployment directory/1"),
            (all, "/projects/p_1/join/x", "deployment"),
            (all, "/projects/p_1/import", "deployment import/1"),
            (all, "/projects/p_1/import/work", "deployment import/1"),
            (all, "/projects/p_1/work-source", "deployment work-source/1"),
            (
                all,
                "/projects/p_1/work-source/items",
                "deployment work-source/1",
            ),
            (all, "/work", "deployment"),
            (all, "/work/w_1", "deployment"),
            (all, "/work/w_1/source-comments", "deployment work-source/1"),
            (all, "/work/w_1/source-comments/x", "deployment"),
            // Voice to text, and the hint that a person types.
            (all, "/speech", "here, asked"),
            (all, "/speech/", "here"),
            (all, "/speech/nodes", "here"),
            (all, "/speech/dictations", "chosen speech/1, asked"),
            (all, "/speech/dictations/dc_1", "chosen speech/1, asked"),
            (
                all,
                "/speech/dictations/dc_1/audio",
                "chosen speech/1, asked",
            ),
            (all, "/typing", "here, asked"),
            (all, "/typing/x", "here"),
            // With no session, and what is about this node.
            (all, "/version", "here"),
            (all, "/setup", "here"),
            (all, "/claim", "here"),
            (all, "/claim/check", "here"),
            (all, "/sign-out", "here"),
            (all, "/pair", "here"),
            (all, "/pair/status", "here"),
            (all, "/pairings/x", "here"),
            (all, "/oidc", "here"),
            (all, "/oidc/start", "here"),
            (all, "/oidc/callback", "here"),
            (all, "/reach", "here"),
            (all, "/deployment", "here"),
            (all, "/deployment/storage", "here"),
            (all, "/nodes", "here"),
            (all, "/system", "here"),
            (all, "/updates", "here"),
            (all, "/events", "here"),
            (all, "/search", "here"),
            (all, "/audit", "here"),
            (all, "/certificates", "here"),
            (all, "/cards", "here"),
            (all, "/copilot/sign-in", "here"),
            (all, "/", "here"),
            (all, "/none", "here"),
        ];
        for (methods, path, want) in table {
            for method in methods.split(' ') {
                assert_eq!(way(method, path), want, "{method} {path}");
            }
        }
    }

    /// Nodes of other versions read these, and write them.
    #[test]
    fn the_messages_keep_their_form() {
        let env = Envelope {
            space: "sam".into(),
            method: "POST".into(),
            uri: "/s/sam/threads?a=1".into(),
            headers: vec![("content-type".into(), "application/json".into())],
            body: b"{}".to_vec(),
            proof: Some("p".into()),
        };
        let form = r#"{"space":"sam","method":"POST","uri":"/s/sam/threads?a=1","headers":[["content-type","application/json"]],"body":[123,125],"proof":"p"}"#;
        assert_eq!(serde_json::to_string(&env).unwrap(), form);
        // An earlier version names a person, and has no proof.
        let old = form.replace(r#""proof":"p""#, r#""person":"p_1""#);
        let old: Envelope = serde_json::from_str(&old).unwrap();
        assert_eq!((old.uri.as_str(), old.proof), ("/s/sam/threads?a=1", None));

        let head = Head {
            status: 200,
            headers: vec![("etag".into(), "1".into())],
            moved: false,
        };
        let form = r#"{"status":200,"headers":[["etag","1"]],"moved":false}"#;
        assert_eq!(serde_json::to_string(&head).unwrap(), form);
        let old: Head = serde_json::from_str(r#"{"status":200,"headers":[]}"#).unwrap();
        assert!(!old.moved);
    }

    #[test]
    fn the_cookie_does_not_go_to_the_leader() {
        assert!(hop("cookie"));
        assert!(hop("connection"));
        assert!(!hop("content-type"));
    }
}
