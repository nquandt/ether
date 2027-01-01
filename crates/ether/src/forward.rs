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
//! - Each feature says where its requests run, as a [`Rule`](ether_http::Rule) beside its
//!   routes; `api.rs` collects them. No feature has its name in this file.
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
use tower::ServiceExt;

use crate::app::App;
use ether_core::facts::Core;
use ether_core::spaces::FORWARD_LIMIT;
use ether_data::model::DEPLOYMENT;
use ether_http::{Chosen, Envelope, ForwardedFor, Head, Runs};

/// The capability of a node that takes whole requests with the person's
/// proof (see `Envelope::proof`).
pub const CAP_PROOF: &str = "proof/1";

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

/// The rule of a feature for the request at `path` (under `/api/v1`).
fn rule_of(method: &Method, path: &str) -> Option<Runs> {
    let rules = crate::api::FORWARD.iter().copied().flatten();
    Some(ether_http::rule(rules, method, path)?.runs)
}

/// The space whose leader serves the request at `path` (under `/api/v1`),
/// or None if it is served on this node.
pub fn target(method: &Method, path: &str) -> Option<String> {
    to_leader(method, path).map(|(space, _)| space)
}

/// As [`target`], and what the leader must know besides whole requests.
fn to_leader(method: &Method, path: &str) -> Option<(String, Option<&'static str>)> {
    // More than one slash in front counts as one.
    let path = format!("/{}", path.trim_start_matches('/'));
    let Runs::Leader { cap } = rule_of(method, &path)? else {
        return None;
    };
    let space = match path.strip_prefix("/s/") {
        Some(rest) => rest.split('/').next().unwrap_or_default(),
        None => DEPLOYMENT,
    };
    (!space.is_empty()).then(|| (space.to_string(), cap))
}

/// Whether a request that another node sent here runs here, whoever leads.
fn takes(method: &Method, path: &str) -> bool {
    matches!(rule_of(method, path), Some(Runs::Asked | Runs::Chosen(_)))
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
    if let Some(Runs::Chosen(chosen)) = rule_of(req.method(), req.uri().path())
        && let Some(node) = chosen.other(&app).await
    {
        return to_node(&app, &node, &chosen, req).await;
    }
    let Some((space, needs)) = to_leader(req.method(), req.uri().path()) else {
        return next.run(req).await;
    };
    let role = app.spaces.role_of(&space);
    let Some(id) = whole_leader(&app, &space, needs).await else {
        if needs == Some(ether_feeds::CAP_PUBLIC_HOSTS_PROJECTS) && !app.spaces.leads(&space) {
            return unavailable(
                "the space leader does not support project-scoped public host choices yet; update the leader and try again",
            );
        }
        return next.run(req).await;
    };
    let id = match id {
        Ok(id) => id,
        Err(fail) => return fail,
    };
    // The identity: the person's own session credential, which the leader
    // checks.
    let jar = axum_extra::extract::CookieJar::from_headers(req.headers());
    #[expect(
        clippy::disallowed_methods,
        reason = "the proof for the node that answers"
    )]
    let proof = ether_http::session_token(&jar)
        .map(|t| t.expose())
        .unwrap_or_default();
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
                    None if needs == Some(ether_feeds::CAP_PUBLIC_HOSTS_PROJECTS)
                        && !app.spaces.leads(&space) => {
                            return unavailable("the new space leader does not support project-scoped public host choices yet; update the leader and try again");
                        }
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
/// `needs` is one more capability that the request needs ([`Runs::Leader`]).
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
    let caps = ether_http::caps(app, id).await?;
    supports_whole_requests(&caps, needs).then_some(Ok(id))
}

/// Whether a node can safely take a forwarded request, including the feature
/// capability that keeps new fields away from older leaders.
fn supports_whole_requests(caps: &[String], needs: Option<&str>) -> bool {
    let has = |want: &str| caps.iter().any(|cap| cap == want);
    has(CAP_HTTP) && has(CAP_PROOF) && needs.is_none_or(has)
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
        let method: Method = env.method.parse().map_err(|_| "a bad method")?;
        let path = env.uri.split('?').next().unwrap_or_default();
        // Some requests are for this node, whoever leads. Each other one is for
        // the leader of the space that its path has: the checks above were for
        // the space that the message names, so the two must be the same.
        let ours = || {
            self.app.spaces.leads(&env.space) && target(&method, path).as_ref() == Some(&env.space)
        };
        if !takes(&method, path) && !ours() {
            return Ok(moved());
        }
        let mut req = Request::builder()
            .method(method)
            .uri(format!("/api/v1{}", env.uri));
        for (n, v) in &env.headers {
            if !hop(&n.to_ascii_lowercase()) {
                req = req.header(n.as_str(), v.as_str());
            }
        }
        let mut req = req.body(Body::from(env.body)).map_err(|e| e.to_string())?;
        #[expect(
            clippy::disallowed_methods,
            reason = "the request came from another node"
        )]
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

/// The request of [`to_node`] on the mesh.
fn for_node(parts: &axum::http::request::Parts, body: Vec<u8>) -> Envelope {
    let jar = axum_extra::extract::CookieJar::from_headers(&parts.headers);
    #[expect(
        clippy::disallowed_methods,
        reason = "the proof for the node that answers"
    )]
    let proof = ether_http::session_token(&jar)
        .map(|t| t.expose())
        .unwrap_or_default();
    Envelope {
        space: DEPLOYMENT.into(),
        method: parts.method.to_string(),
        uri: parts
            .uri
            .path_and_query()
            .map_or_else(|| parts.uri.path().to_string(), |p| p.as_str().to_string()),
        // One form for each request: a node of an earlier version sends this
        // too, and no route here reads the one of the browser.
        headers: vec![("content-type".into(), "application/octet-stream".into())],
        body,
        proof: Some(proof),
    }
}

/// Passes a request to `node`, the one that the settings choose for it.
async fn to_node(app: &Core, node: &str, chosen: &Chosen, req: Request) -> Response {
    let (parts, body) = req.into_parts();
    let body = match axum::body::to_bytes(body, chosen.max_body).await {
        Ok(b) => b,
        Err(e) => return (StatusCode::PAYLOAD_TOO_LARGE, e.to_string()).into_response(),
    };
    let env = for_node(&parts, body.to_vec());
    match ether_http::send(app, node, chosen.cap, &env, false).await {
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
        Err(e) => unavailable(format!("{}: {e}", chosen.name)),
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

    #[test]
    fn project_public_host_requests_require_the_new_leader_capability() {
        let old_leader = vec![
            CAP_HTTP.to_string(),
            CAP_PROOF.to_string(),
            ether_feeds::CAP_PUBLIC_HOSTS.to_string(),
        ];
        assert!(supports_whole_requests(
            &old_leader,
            Some(ether_feeds::CAP_PUBLIC_HOSTS)
        ));
        assert!(!supports_whole_requests(
            &old_leader,
            Some(ether_feeds::CAP_PUBLIC_HOSTS_PROJECTS)
        ));
        let new_leader = [
            old_leader,
            vec![ether_feeds::CAP_PUBLIC_HOSTS_PROJECTS.to_string()],
        ]
        .concat();
        assert!(supports_whole_requests(
            &new_leader,
            Some(ether_feeds::CAP_PUBLIC_HOSTS_PROJECTS)
        ));
    }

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

    /// Where a request goes, as text: `here`; the space whose leader serves
    /// it, with what that leader must know; the capability of the node that
    /// the settings choose. `, asked`: a node that does not lead the
    /// deployment space takes it too, from another node.
    fn way(method: &str, path: &str) -> String {
        let method = method.parse().unwrap();
        let to = match (rule_of(&method, path), to_leader(&method, path)) {
            (Some(Runs::Chosen(c)), None) => format!("chosen {}", c.cap),
            (_, Some((space, Some(cap)))) => format!("{space} {cap}"),
            (_, Some((space, None))) => space,
            (_, None) => "here".into(),
        };
        if takes(&method, path) {
            format!("{to}, asked")
        } else {
            to
        }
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
            (all, "/public-hosts", "deployment public-hosts/1"),
            (all, "/public-hosts/ph_1", "deployment public-hosts/1"),
            (all, "/public-hosts/project", "deployment public-hosts/2"),
            (
                all,
                "/public-hosts/ph_1/projects/p_1",
                "deployment public-hosts/2",
            ),
            (
                all,
                "/public-presets/npm/projects/p_1",
                "deployment public-hosts/2",
            ),
            (all, "/public-presets/npm", "deployment public-hosts/1"),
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

    /// A node of an earlier version reads this, and sends it.
    #[test]
    fn a_request_for_a_chosen_node_keeps_its_form() {
        let req = axum::http::Request::post("/speech/dictations/dc_1/audio?have=2")
            .header("content-type", "audio/webm")
            .header("accept", "*/*");
        let (parts, ()) = req.body(()).unwrap().into_parts();
        let env = serde_json::to_value(for_node(&parts, vec![1, 2])).unwrap();
        assert_eq!(
            env,
            serde_json::json!({
                "space": DEPLOYMENT,
                "method": "POST",
                "uri": "/speech/dictations/dc_1/audio?have=2",
                "headers": [["content-type", "application/octet-stream"]],
                "body": [1, 2],
                "proof": "",
            })
        );
    }

    #[test]
    fn the_cookie_does_not_go_to_the_leader() {
        assert!(hop("cookie"));
        assert!(hop("connection"));
        assert!(!hop("content-type"));
    }
}
