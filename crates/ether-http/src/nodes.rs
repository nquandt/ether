//! The way of a request to another node: its form in the mesh message, and how
//! a feature asks one node. The side that gets it checks the calling node, the
//! space and the person; that is `forward.rs` of `ether`.

use std::sync::Arc;

use axum::http::{HeaderMap, Method};
use axum_extra::extract::CookieJar;
use ether_core::Core;
use ether_core::spaces::FORWARD_LIMIT;
use ether_data::model::DEPLOYMENT;
use ether_data::util::sha256_hex;
use ether_mesh::{BodyStream, EndpointId};
use futures_util::StreamExt;
use futures_util::future::BoxFuture;
use serde::{Deserialize, Serialize};

/// A forwarded request, as it goes in the mesh message. Nodes of other
/// versions read it and write it, so its form in JSON stays. It has no
/// `Debug`, so that no log can show the proof.
#[derive(Serialize, Deserialize)]
pub struct Envelope {
    /// The space that the leader must lead.
    pub space: String,
    pub method: String,
    /// The path and query under `/api/v1`.
    pub uri: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    /// The person's own session credential, as the client sent it (empty
    /// with no session). The leader checks it. None from a node of an
    /// earlier version, which sent a person ID that the leader no longer
    /// takes.
    #[serde(default)]
    pub proof: Option<String>,
}

/// The head of the answer.
#[derive(Serialize, Deserialize)]
pub struct Head {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    /// The node does not lead the space (any more): nothing ran, and the
    /// forwarding node serves the request itself.
    #[serde(default)]
    pub moved: bool,
}

/// A request of a feature to one node, as the person who asks this node now. It
/// has no `Debug`, as [`Envelope`].
#[derive(Clone)]
pub struct NodeRequest {
    pub method: Method,
    /// As in the routes, with no `/api/v1`.
    pub path: String,
    /// JSON.
    pub body: Vec<u8>,
    proof: String,
}

impl NodeRequest {
    /// `headers` are those of the request that the feature answers: the session
    /// of their cookie goes with this one, as its proof. The rule of `path` is
    /// [`Runs::Asked`](crate::Runs::Asked), or the node refuses it.
    pub fn new(headers: &HeaderMap, method: Method, path: &str, body: Vec<u8>) -> NodeRequest {
        let token = crate::session_token(&CookieJar::from_headers(headers));
        NodeRequest {
            method,
            path: path.into(),
            body,
            proof: token.map(|t| t.expose()).unwrap_or_default(),
        }
    }

    /// The ID of the session that asks, for a fake of the other nodes.
    pub fn session_id(&self) -> String {
        sha256_hex(&self.proof)
    }
}

/// The way to the other nodes of the deployment, for each feature. The one of a
/// node is [`MeshNodes`]; a test takes the fake of `ether-testkit`.
///
/// Each implementation keeps these promises. `ether_testkit::nodes_contract`
/// checks them, for the fake and, in `ether-e2e`, for real nodes.
///
/// - A node that is not there, or that does not answer, is no error: `can` is
///   false and `ask` gives `None`. Both give up after a time.
/// - A node that does not say `cap` gets no request of `ask`.
/// - The request runs as the person of the proof. The node checks it, as it
///   checks a cookie.
/// - It runs there, whoever leads the deployment space, with the mark
///   [`ForwardedFor`](crate::ForwardedFor). So a handler can see it, and does
///   not send it on.
/// - Only a GET is sent again by itself.
pub trait Nodes: Send + Sync {
    /// Whether `node` answers and says that it has `cap`. Text that is no ID of
    /// a node is false too.
    fn can<'a>(&'a self, node: &'a str, cap: &'a str) -> BoxFuture<'a, bool>;

    /// Runs `req` on `node`, and gives the body of its answer, or `None` if the
    /// status is not 200. After `None`, a request may have run.
    fn ask<'a>(
        &'a self,
        node: &'a str,
        cap: &'a str,
        req: NodeRequest,
    ) -> BoxFuture<'a, Option<Vec<u8>>>;

    /// Runs `req` on `node`, and nobody hears of a failure: for a hint. It asks
    /// for no capability: an older node knows no such path.
    fn tell<'a>(&'a self, node: &'a str, req: NodeRequest) -> BoxFuture<'a, ()>;
}

/// The real nodes, over the mesh.
pub struct MeshNodes(pub Arc<Core>);

impl Nodes for MeshNodes {
    fn can<'a>(&'a self, node: &'a str, cap: &'a str) -> BoxFuture<'a, bool> {
        Box::pin(async move { node_with(&self.0, node, cap).await.is_some() })
    }

    fn ask<'a>(
        &'a self,
        node: &'a str,
        cap: &'a str,
        req: NodeRequest,
    ) -> BoxFuture<'a, Option<Vec<u8>>> {
        Box::pin(async move {
            let again = req.method == Method::GET;
            let env = envelope(req);
            let (head, mut stream) = send(&self.0, node, cap, &env, again).await.ok()?;
            let mut all = Vec::new();
            while let Some(c) = stream.next().await {
                all.extend(c.ok()?);
            }
            (head.status == 200).then_some(all)
        })
    }

    fn tell<'a>(&'a self, node: &'a str, req: NodeRequest) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            let Ok(id) = node.parse::<EndpointId>() else {
                return;
            };
            if self.0.spaces.know(id).await {
                let raw = serde_json::to_vec(&envelope(req)).expect("envelopes serialize");
                let call = self.0.spaces.mesh().http_call(id, raw, false);
                let _ = tokio::time::timeout(FORWARD_LIMIT, call).await;
            }
        })
    }
}

fn envelope(req: NodeRequest) -> Envelope {
    Envelope {
        space: DEPLOYMENT.into(),
        method: req.method.to_string(),
        uri: req.path,
        headers: vec![("content-type".into(), "application/json".into())],
        body: req.body,
        proof: Some(req.proof),
    }
}

/// What the node `id` says that it can do. None: it is not known, or it does
/// not answer.
pub async fn caps(core: &Core, id: EndpointId) -> Option<Vec<String>> {
    if !core.spaces.know(id).await {
        return None;
    }
    let mesh = core.spaces.mesh();
    if mesh.caps(&id).is_none() {
        let _ = tokio::time::timeout(FORWARD_LIMIT, mesh.ping(id)).await;
    }
    mesh.caps(&id)
}

/// The node `node`, if it answers and says that it has `cap`.
async fn node_with(core: &Core, node: &str, cap: &str) -> Option<EndpointId> {
    let id = node.parse::<EndpointId>().ok()?;
    let caps = caps(core, id).await?;
    caps.iter().any(|c| c == cap).then_some(id)
}

/// Sends `env` to `node`, which must have `cap` and need not lead the space.
/// Its answer, or why there is none. `again`: the request changes nothing, so
/// it may go twice.
pub async fn send(
    core: &Core,
    node: &str,
    cap: &str,
    env: &Envelope,
    again: bool,
) -> Result<(Head, BodyStream), String> {
    let id = node_with(core, node, cap)
        .await
        .ok_or("it does not answer")?;
    let raw = serde_json::to_vec(env).expect("envelopes serialize");
    let call = core.spaces.mesh().http_call(id, raw, again);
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

#[cfg(test)]
mod tests {
    use super::*;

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
}
