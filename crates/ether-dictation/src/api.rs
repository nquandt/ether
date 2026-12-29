//! The routes, and the types that go over them.

use std::sync::Arc;
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path, Query, State};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::{Extension, Json};
use axum_extra::extract::CookieJar;
use ether_api::setup::ApiError;
use ether_core::Core;
use ether_data::model::DEPLOYMENT;
use ether_data::types::Deployment;
use ether_http::{Fail, ForwardedFor, Me, NodeRequest, R};
use ether_mesh::PEER_PING_LIMIT;
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use crate::speech::{Speech, failed};
use crate::{CAP_SPEECH, Dictations, MAX_PART, SPEECH, chosen};

/// How long the end of a dictation waits for its last text, in one request.
const END_WAIT: Duration = Duration::from_secs(5);

type S = State<Arc<Dictations>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum SpeechState {
    /// No node runs the engine.
    Off,
    /// The node downloads the engine and the model.
    Downloading,
    Ready,
    /// It did not download or start; `problem` says why.
    Failed,
    /// The node with the engine does not answer.
    Away,
    /// The node cannot run the engine.
    Unsupported,
}

/// Voice to text in this deployment.
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct SpeechInfo {
    pub state: SpeechState,
    /// The node of the engine.
    pub node: Option<String>,
    pub node_name: Option<String>,
    /// The bytes of the download, and those that came.
    pub size: u64,
    pub done: u64,
    pub problem: Option<String>,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct SpeechPlace {
    /// The node that runs the engine; null turns voice to text off and
    /// deletes the engine.
    pub node: Option<String>,
}

/// A node that could run the engine.
#[derive(Serialize, ToSchema)]
pub struct SpeechNode {
    pub id: String,
    pub name: String,
    pub this_node: bool,
    pub can: bool,
}

#[derive(Serialize, ToSchema)]
pub struct NewDictation {
    pub id: String,
}

#[derive(Deserialize, IntoParams)]
pub struct Part {
    /// The number of this part, from 0. A part that comes twice counts once.
    pub seq: u32,
    /// The last piece of text that the browser has, 0 for none.
    #[serde(default)]
    pub have: u32,
}

#[derive(Deserialize, IntoParams)]
pub struct Have {
    /// The last piece of text that the browser has, 0 for none.
    #[serde(default)]
    pub have: u32,
}

/// Text that does not change any more, between two pauses.
#[derive(Serialize, ToSchema)]
pub struct Piece {
    /// From 1.
    pub n: u32,
    pub text: String,
}

/// The text of a dictation so far.
#[derive(Serialize, ToSchema)]
pub struct Dictated {
    /// The number of the part that comes next. If it is the number of the
    /// part that this request had, the node did not take it: the text is too
    /// far behind. Send it again a little later.
    pub next: u32,
    /// The samples from the start of the dictation that are text now. The
    /// browser keeps the audio after them, for the case that the engine
    /// stops.
    pub settled: u64,
    /// The pieces after `have`.
    pub pieces: Vec<Piece>,
    /// The text after the last piece. It still changes.
    pub partial: String,
    /// The engine loads the model.
    pub loading: bool,
    /// The dictation ended and all its audio is text.
    pub ended: bool,
}

fn info(core: &Core, state: SpeechState, node: Option<String>) -> SpeechInfo {
    let node_name = node.as_ref().and_then(|n| name_of(core, n));
    SpeechInfo {
        state,
        node,
        node_name,
        size: 0,
        done: 0,
        problem: None,
    }
}

fn name_of(core: &Core, node: &str) -> Option<String> {
    if node == core.node_id {
        return Some(core.node_name.clone());
    }
    let peers = core.spaces.mesh().peers();
    peers
        .into_iter()
        .find(|p| p.id.to_string() == node)
        .map(|p| p.name)
}

fn here(state: &Dictations) -> SpeechInfo {
    let (core, speech) = (&state.core, &state.speech);
    let now = speech.state();
    SpeechInfo {
        size: speech.size(),
        done: speech.done(),
        problem: speech.problem(),
        ..info(core, now, Some(core.node_id.clone()))
    }
}

/// Asks the node of the engine for its state.
async fn ask(
    state: &Dictations,
    node: &str,
    how: Method,
    body: Vec<u8>,
    h: &HeaderMap,
) -> SpeechInfo {
    let proof = ether_http::session_token(&CookieJar::from_headers(h)).unwrap_or_default();
    let req = NodeRequest {
        method: how,
        path: SPEECH.into(),
        body,
        proof,
    };
    let answer = state.nodes.ask(node, CAP_SPEECH, req).await;
    match answer.and_then(|b| serde_json::from_slice::<SpeechInfo>(&b).ok()) {
        Some(i) => SpeechInfo {
            node_name: i.node_name.or_else(|| name_of(&state.core, node)),
            ..i
        },
        None => info(&state.core, SpeechState::Away, Some(node.to_string())),
    }
}

/// Voice to text: whether it works, and where the engine is.
#[utoipa::path(get, path = "/speech", tag = "speech", responses((status = 200, body = SpeechInfo)))]
async fn speech(
    State(state): S,
    _me: Me,
    forwarded: Option<Extension<ForwardedFor>>,
    headers: HeaderMap,
) -> R<SpeechInfo> {
    Ok(Json(match chosen(&state.core).await? {
        None => info(&state.core, SpeechState::Off, None),
        Some(n) if n == state.core.node_id => here(&state),
        // This node read the setting before it changed.
        Some(n) if forwarded.is_some() => info(&state.core, SpeechState::Away, Some(n)),
        Some(n) => ask(&state, &n, Method::GET, vec![], &headers).await,
    }))
}

/// Turns voice to text on for one node, or off. That node downloads the
/// engine and the model, about 500 MB. The same node again: it tries again
/// after a failure.
#[utoipa::path(put, path = "/speech", tag = "speech", request_body = SpeechPlace,
    responses((status = 200, body = SpeechInfo), (status = 400, body = ApiError), (status = 403, body = ApiError)))]
async fn put_speech(
    State(state): S,
    Me(p): Me,
    forwarded: Option<Extension<ForwardedFor>>,
    headers: HeaderMap,
    Json(b): Json<SpeechPlace>,
) -> R<SpeechInfo> {
    if !p.owner {
        return Err(ether_http::forbidden(
            "only an owner can change the deployment",
        ));
    }
    if state.core.company() {
        return Err(ether_http::forbidden(NOT_HERE));
    }
    let mine = b.node.as_ref() == Some(&state.core.node_id);
    // Another node saved the setting, and tells this one.
    if forwarded.is_some() {
        if mine {
            state.speech.prepare(true);
            return Ok(Json(here(&state)));
        }
        state.speech.turn_off();
        return Ok(Json(info(&state.core, SpeechState::Off, None)));
    }
    if mine && !state.speech.supported() {
        return Err(ether_http::bad(CANNOT));
    }
    if let Some(n) = b.node.as_ref().filter(|_| !mine)
        && !state.nodes.can(n, CAP_SPEECH).await
    {
        return Err(ether_http::bad(CANNOT));
    }
    let before = state
        .core
        .deployment()
        .await?
        .ok_or_else(|| ether_http::not_found("deployment"))?;
    let after = Deployment {
        speech_node: b.node.clone(),
        ..before.clone()
    };
    ether_http::save_edit(&state.core, DEPLOYMENT, &before, &after, None).await?;
    let body = serde_json::to_vec(&b).expect("settings serialize");
    if before.speech_node != b.node
        && let Some(old) = &before.speech_node
    {
        if *old == state.core.node_id {
            state.speech.turn_off();
        } else {
            ask(&state, old, Method::PUT, body.clone(), &headers).await;
        }
    }
    Ok(Json(match &b.node {
        None => info(&state.core, SpeechState::Off, None),
        Some(_) if mine => {
            state.speech.prepare(true);
            here(&state)
        }
        Some(n) => ask(&state, n, Method::PUT, body, &headers).await,
    }))
}

/// Its services are containers, and its people see no nodes.
const NOT_HERE: &str = "a company's Ether has no voice to text yet";
const CANNOT: &str = "This node cannot run the speech engine. It needs Windows, macOS or Linux on x64 or arm64, not a container, and a current version of Ether.";

/// The nodes that could run the engine, for the settings page.
#[utoipa::path(get, path = "/speech/nodes", tag = "speech",
    responses((status = 200, body = Vec<SpeechNode>), (status = 403, body = ApiError)))]
async fn speech_nodes(State(state): S, Me(p): Me) -> R<Vec<SpeechNode>> {
    if !p.owner {
        return Err(ether_http::forbidden(
            "only an owner can change the deployment",
        ));
    }
    if state.core.company() {
        return Err(ether_http::forbidden(NOT_HERE));
    }
    let mesh = state.core.spaces.mesh();
    let mut nodes = vec![SpeechNode {
        id: state.core.node_id.clone(),
        name: state.core.node_name.clone(),
        this_node: true,
        can: state.speech.supported(),
    }];
    for (peer, answer) in mesh.ping_peers(PEER_PING_LIMIT).await {
        if answer.is_ok() {
            nodes.push(SpeechNode {
                can: mesh
                    .caps(&peer.id)
                    .is_some_and(|c| c.iter().any(|c| c == CAP_SPEECH)),
                id: peer.id.to_string(),
                name: peer.name,
                this_node: false,
            });
        }
    }
    Ok(Json(nodes))
}

/// The engine of this node, if the deployment uses it.
async fn mine(state: &Dictations) -> Result<&Arc<Speech>, Fail> {
    if chosen(&state.core).await?.as_ref() == Some(&state.core.node_id) {
        Ok(&state.speech)
    } else {
        Err(failed("Voice to text is off."))
    }
}

/// Starts a dictation. It ends by itself two minutes after its last request.
#[utoipa::path(post, path = "/speech/dictations", tag = "speech",
    responses((status = 200, body = NewDictation), (status = 429, body = ApiError), (status = 503, body = ApiError)))]
async fn open(State(state): S, Me(p): Me) -> R<NewDictation> {
    let id = mine(&state).await?.open(&state.core, &p)?;
    Ok(Json(NewDictation { id }))
}

/// One part of the audio: 16-bit little-endian samples, mono, 16000 per
/// second, at most 64000 bytes. The answer has the text that came.
#[utoipa::path(post, path = "/speech/dictations/{id}/audio", tag = "speech",
    params(("id" = String, Path), Part),
    request_body(content = String, content_type = "application/octet-stream"),
    responses((status = 200, body = Dictated), (status = 404, body = ApiError), (status = 409, body = ApiError)))]
async fn audio(
    State(state): S,
    Me(p): Me,
    Path(id): Path<String>,
    Query(q): Query<Part>,
    body: Bytes,
) -> R<Dictated> {
    if body.is_empty() || !body.len().is_multiple_of(2) {
        return Err(ether_http::bad("a part has whole samples of 16 bits"));
    }
    let s = mine(&state).await?;
    let d = s.of(&state.core, &p, &id)?;
    s.take(&d, q.seq, &body)?;
    Ok(Json(s.text(&d, q.have)))
}

/// Says that no more audio comes, and gives the last text. Ask again until
/// `ended` is true.
#[utoipa::path(post, path = "/speech/dictations/{id}/end", tag = "speech",
    params(("id" = String, Path), Have),
    responses((status = 200, body = Dictated), (status = 404, body = ApiError)))]
async fn end(
    State(state): S,
    Me(p): Me,
    Path(id): Path<String>,
    Query(q): Query<Have>,
) -> R<Dictated> {
    let s = mine(&state).await?;
    let d = s.of(&state.core, &p, &id)?;
    s.end(&d, END_WAIT).await;
    // It may have gone with the engine.
    s.of(&state.core, &p, &id)?;
    Ok(Json(s.text(&d, q.have)))
}

/// Ends a dictation at once. The text that did not come yet is lost.
#[utoipa::path(delete, path = "/speech/dictations/{id}", tag = "speech",
    params(("id" = String, Path)), responses((status = 204)))]
async fn cancel(State(state): S, Me(p): Me, Path(id): Path<String>) -> Result<StatusCode, Fail> {
    let s = mine(&state).await?;
    if s.of(&state.core, &p, &id).is_ok() {
        s.cancel(&id);
    }
    Ok(StatusCode::NO_CONTENT)
}

/// The routes, with their part of the API document. `ether` gives them their
/// state where it merges them.
pub fn routes() -> OpenApiRouter<Arc<Dictations>> {
    OpenApiRouter::new()
        .routes(routes!(speech, put_speech))
        .routes(routes!(speech_nodes))
        .routes(routes!(open))
        .routes(routes!(audio))
        .routes(routes!(end))
        .routes(routes!(cancel))
        .layer(DefaultBodyLimit::max(MAX_PART))
}
