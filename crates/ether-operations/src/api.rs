//! The routes of the storage, the updates, the nodes and the system view.

use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use ether_api::setup::*;
use ether_core::Core;
use ether_data::model::DEPLOYMENT;
use ether_data::types::Person;
use ether_data::util::now_ms;
use ether_http::{ChangedError, Fail, Me, R, bad, forbidden, not_found, save_edit};

use crate::Operations;
use crate::issuer::{DISCOVERY_PATH, JWKS_PATH};

pub(crate) type S = State<Arc<Operations>>;

/// The routes of this crate, under `/api/v1`.
pub fn routes() -> OpenApiRouter<Arc<Operations>> {
    OpenApiRouter::new()
        .routes(routes!(nodes))
        .routes(routes!(system))
        .routes(routes!(update_settings, patch_update_settings))
        .routes(routes!(updates))
        .routes(routes!(check_updates))
        .routes(routes!(apply_update))
        .routes(routes!(storage_info))
        .routes(routes!(storage_test))
        .routes(routes!(storage_move))
        .routes(routes!(storage_trust_key))
        .merge(crate::reach::routes())
        .merge(crate::certs::routes())
}

/// The documents of the deployment as an OpenID Connect issuer. They need no
/// session: Entra reads them from any node.
pub fn issuer_documents() -> axum::Router<Arc<Operations>> {
    axum::Router::new()
        .route(DISCOVERY_PATH, axum::routing::get(openid_configuration))
        .route(JWKS_PATH, axum::routing::get(jwks))
}

// ---- Storage ----

/// Where the data of the deployment lives (owner only). Never with a secret.
#[utoipa::path(get, path = "/deployment/storage", tag = "setup",
    responses((status = 200, body = ether_api::storage::StorageInfo), (status = 403, body = ApiError)))]
async fn storage_info(State(app): S, p: Me) -> R<ether_api::storage::StorageInfo> {
    if !p.owner {
        return Err(forbidden("only an owner can see the storage"));
    }
    Ok(Json(crate::storage::info(&app).await))
}

/// Tests a storage location and its credential: write, conditional write,
/// list, read, delete and a lease, under a temporary prefix. The answer says
/// what failed; the credential is not kept.
#[utoipa::path(post, path = "/deployment/storage/test", tag = "setup",
    request_body = ether_api::storage::Candidate,
    responses((status = 200, body = ether_api::storage::CheckReport), (status = 400, body = ApiError), (status = 403, body = ApiError)))]
async fn storage_test(
    State(app): S,
    p: Me,
    Json(c): Json<ether_api::storage::Candidate>,
) -> R<ether_api::storage::CheckReport> {
    if !p.owner {
        return Err(forbidden("only an owner can test storage"));
    }
    Ok(Json(
        crate::storage::test(&c, &app.storage.ctx())
            .await
            .map_err(bad)?,
    ))
}

/// The issuer key of a node, as `ether issuer-key` prints it.
#[derive(Deserialize, ToSchema)]
struct TrustKey {
    key: String,
}

/// The node whose issuer key is now published.
#[derive(Serialize, ToSchema)]
struct TrustedKey {
    node: String,
}

/// Publishes the issuer key of a node that could not publish it itself (a
/// new node that knew no peer). The key must be signed by a member of this
/// deployment. Needed only for a store with Entra federation.
#[utoipa::path(post, path = "/deployment/storage/issuer-keys", tag = "setup",
    request_body = TrustKey,
    responses((status = 200, body = TrustedKey), (status = 400, body = ApiError), (status = 403, body = ApiError)))]
async fn storage_trust_key(State(app): S, p: Me, Json(t): Json<TrustKey>) -> R<TrustedKey> {
    if !p.owner {
        return Err(forbidden("only an owner can publish an issuer key"));
    }
    let k = crate::issuer::trust(&app, &t.key).await.map_err(bad)?;
    Ok(Json(TrustedKey { node: k.node }))
}

/// An issuer document, public by design, with a short cache life.
fn issuer_doc(v: Value) -> Response {
    (
        [
            ("content-type", "application/json".to_string()),
            (
                "cache-control",
                format!("public, max-age={}", crate::issuer::CACHE_SECONDS),
            ),
        ],
        v.to_string(),
    )
        .into_response()
}

async fn openid_configuration(State(app): S) -> Response {
    match app.storage.issuer() {
        Some(i) => issuer_doc(i.discovery()),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn jwks(State(app): S) -> Response {
    match app.storage.issuer() {
        Some(i) => issuer_doc(i.jwks(&app.spaces.mesh().removals())),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

/// Starts moving the store (the bucket and the referee) to a new location.
/// Poll `GET /deployment/storage` for its state; a failed move leaves the
/// old store in use.
#[utoipa::path(post, path = "/deployment/storage/move", tag = "setup",
    request_body = ether_api::storage::Candidate,
    responses((status = 200, body = ether_api::storage::MoveState), (status = 400, body = ApiError), (status = 403, body = ApiError)))]
async fn storage_move(
    State(app): S,
    p: Me,
    Json(c): Json<ether_api::storage::Candidate>,
) -> R<ether_api::storage::MoveState> {
    if !p.owner {
        return Err(forbidden("only an owner can move the storage"));
    }
    Ok(Json(app.storage.start(&c).map_err(bad)?))
}

// ---- Updates ----

/// A change to the update settings; fields left out stay.
#[derive(Deserialize, ToSchema)]
pub struct UpdateSettingsPatch {
    pub source: Option<crate::updates::UpdateSource>,
    pub policy: Option<crate::updates::UpdatePolicy>,
    pub channel: Option<ether_release::Channel>,
    /// Extra trusted public keys (base64): the whole list.
    pub keys: Option<Vec<String>>,
    /// The `version` of the object when the form opened. If it changed
    /// since, nothing is saved: 409 `changed` with the current object. Leave
    /// it out to save anyway (the last write wins).
    pub version: Option<u64>,
}

/// The update settings of the deployment.
#[utoipa::path(get, path = "/deployment/updates", tag = "updates",
    responses((status = 200, body = crate::updates::UpdateSettings)))]
async fn update_settings(State(app): S, _me: Me) -> R<crate::updates::UpdateSettings> {
    Ok(Json(crate::updates::settings(&app).await?))
}

/// Changes the update settings (owner).
#[utoipa::path(patch, path = "/deployment/updates", tag = "updates", request_body = UpdateSettingsPatch,
    responses((status = 200, body = crate::updates::UpdateSettings), (status = 403, body = ApiError), (status = 409, body = ChangedError)))]
async fn patch_update_settings(
    State(app): S,
    p: Me,
    Json(b): Json<UpdateSettingsPatch>,
) -> R<crate::updates::UpdateSettings> {
    if !p.owner {
        return Err(forbidden("only an owner can change how Ether updates"));
    }
    let mut s = crate::updates::settings(&app).await?;
    let before = s.clone();
    if let Some(src) = b.source {
        s.source = src;
    }
    if let Some(pol) = b.policy {
        s.policy = pol;
    }
    if let Some(c) = b.channel {
        s.channel = c;
    }
    if let Some(k) = b.keys {
        s.keys = k.into_iter().map(|k| k.trim().to_string()).collect();
    }
    if let crate::updates::UpdateSource::Mirror { url } = &mut s.source {
        *url = url.trim().to_string();
    }
    s.check().map_err(bad)?;
    s.updated = now_ms();
    let s = save_edit(&app, DEPLOYMENT, &before, &s, b.version).await?;
    app.updater.wake.notify_one();
    Ok(Json(s))
}

/// The update state of every node (with Microsoft Entra sign-in: owners
/// only).
#[utoipa::path(get, path = "/updates", tag = "updates",
    responses((status = 200, body = Vec<crate::updates::NodeUpdate>), (status = 403, body = ApiError)))]
async fn updates(State(app): S, p: Me) -> R<Vec<crate::updates::NodeUpdate>> {
    may_see_services(&app, &p)?;
    all_updates(&app).await
}

async fn all_updates(app: &Core) -> R<Vec<crate::updates::NodeUpdate>> {
    Ok(Json(
        app.spaces
            .every::<crate::updates::NodeUpdate>(DEPLOYMENT, None)
            .await?,
    ))
}

/// Asks the update source now: this node at once, the others at their
/// next turn (within a minute).
#[utoipa::path(post, path = "/updates/check", tag = "updates",
    responses((status = 200, body = Vec<crate::updates::NodeUpdate>), (status = 403, body = ApiError)))]
async fn check_updates(State(app): S, p: Me) -> R<Vec<crate::updates::NodeUpdate>> {
    may_see_services(&app, &p)?;
    let now = now_ms();
    let mut ask = app
        .spaces
        .get::<crate::updates::UpdateAsk>(DEPLOYMENT, crate::updates::SETTINGS_ID)
        .await?
        .unwrap_or_default();
    ask.check = now;
    app.spaces.put(DEPLOYMENT, &ask).await?;
    (app.updater.check)(now).await;
    all_updates(&app).await
}

#[derive(Deserialize, ToSchema)]
pub struct ApplyBody {
    /// Default: the newest version that a node shows as available.
    pub version: Option<String>,
}

/// Updates every node to a version now, one node at a time (owner). Each
/// node updates when its runs end (at most an hour of waiting).
#[utoipa::path(post, path = "/updates/apply", tag = "updates", request_body = ApplyBody,
    responses((status = 200, body = crate::updates::UpdateAsk), (status = 403, body = ApiError)))]
async fn apply_update(
    State(app): S,
    p: Me,
    Json(b): Json<ApplyBody>,
) -> R<crate::updates::UpdateAsk> {
    if !p.owner {
        return Err(forbidden("only an owner can update Ether"));
    }
    let version = match b.version {
        Some(v) => v.trim().to_string(),
        None => app
            .spaces
            .every::<crate::updates::NodeUpdate>(DEPLOYMENT, None)
            .await?
            .into_iter()
            .filter_map(|n| n.available)
            .filter_map(|v| semver::Version::parse(&v).ok().map(|s| (s, v)))
            .max_by(|a, b| a.0.cmp(&b.0))
            .map(|(_, v)| v)
            .ok_or_else(|| bad("no node shows a version to update to: check first"))?,
    };
    semver::Version::parse(&version).map_err(|e| bad(format!("version {version}: {e}")))?;
    let mut ask = app
        .spaces
        .get::<crate::updates::UpdateAsk>(DEPLOYMENT, crate::updates::SETTINGS_ID)
        .await?
        .unwrap_or_default();
    ask.apply = Some(crate::updates::ApplyAsk {
        version,
        at: now_ms(),
    });
    app.spaces.put(DEPLOYMENT, &ask).await?;
    app.updater.wake.notify_one();
    Ok(Json(ask))
}

// ---- Nodes ----

/// In a company's deployment only an owner sees its services (see
/// [`crate::system`]).
fn may_see_services(app: &Core, p: &Person) -> Result<(), Fail> {
    if app.company() && !p.owner {
        return Err(forbidden("only an owner can see the system"));
    }
    Ok(())
}

/// The state of a company's deployment (Microsoft Entra sign-in), for its
/// owners: the services, the sandboxes, the store and the problems. A
/// personal deployment has `GET /nodes` instead.
#[utoipa::path(get, path = "/system", tag = "nodes",
    responses((status = 200, body = crate::system::SystemView), (status = 403, body = ApiError), (status = 404, body = ApiError)))]
async fn system(State(app): S, p: Me) -> R<crate::system::SystemView> {
    if !app.company() {
        return Err(not_found("system view"));
    }
    may_see_services(&app, &p)?;
    Ok(Json(crate::system::view(&app).await))
}

/// The nodes and a join ticket. Refused with Microsoft Entra sign-in: such a
/// deployment pairs no computer, and its owners have `GET /system`.
#[utoipa::path(get, path = "/nodes", tag = "nodes",
    responses((status = 200, body = NodesView), (status = 403, body = ApiError)))]
async fn nodes(State(app): S, _me: Me) -> R<NodesView> {
    Ok(Json(nodes_of(&app).await?))
}

pub async fn nodes_of(app: &Operations) -> Result<NodesView, Fail> {
    if app.company() {
        return Err(forbidden(ether_sign_in::entra_sign_in::JOIN_OFF));
    }
    let mesh = app.spaces.mesh();
    let roles = app.spaces.roles.lock().expect("lock").clone();
    let leads_of = |id: &str| -> Vec<String> {
        roles
            .iter()
            .filter_map(|(s, r)| match r {
                ether_lease::Role::Leader { .. } if id == app.node_id => Some(s.clone()),
                ether_lease::Role::Follower { leader: Some(l) } if l == id => Some(s.clone()),
                _ => None,
            })
            .collect()
    };
    let mut nodes = vec![NodeInfo {
        id: app.node_id.clone(),
        name: app.node_name.clone(),
        this_node: true,
        online: true,
        problem: None,
        leads: leads_of(&app.node_id),
        cert_expires: Some(mesh.cert().expires * 1000),
        slots: Some(app.slots),
        running: Some(app.sandboxes.running()),
    }];
    // What each other node says of itself (none from an older node).
    let reports: Vec<crate::updates::NodeUpdate> =
        app.spaces.every(DEPLOYMENT, None).await.unwrap_or_default();
    let gateways = app.sandboxes.others();
    for (p, r) in mesh.ping_peers(ether_mesh::PEER_PING_LIMIT).await {
        let problem = r.err().map(|e| e.to_string());
        let id = p.id.to_string();
        let report = reports.iter().find(|x| x.id == id);
        let room = gateways.iter().find(|(n, _)| *n == id).map(|(_, c)| c);
        nodes.push(NodeInfo {
            leads: leads_of(&id),
            id,
            name: p.name,
            this_node: false,
            online: problem.is_none(),
            problem,
            cert_expires: report.and_then(|x| x.cert_expires),
            slots: room.map(|c| c.slots as usize),
            running: room.map(|c| c.slots.saturating_sub(c.free) as usize),
        });
    }
    Ok(NodesView {
        nodes,
        deployment_id: mesh.cert().deployment.clone(),
        ticket: mesh.ticket().to_string(),
    })
}
