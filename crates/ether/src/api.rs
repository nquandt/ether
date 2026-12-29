//! The HTTP API of a node (`/api/v1`), its OpenAPI document, the event
//! stream, and the web client files.
//!
//! Every node serves the same API. A request for a space that another node
//! leads goes to that node over iroh (see [`ether_core::spaces`]).

use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum_extra::extract::CookieJar;
use futures_util::Stream;
use serde::{Deserialize, Serialize};
use utoipa::{OpenApi, ToSchema};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use crate::app::*;
use ether_data::model::DEPLOYMENT;
use ether_data::types::*;
use ether_http::{Me, forbidden, session_ended, session_id};

pub(crate) type S = State<Arc<App>>;

use ether_api::setup::*;

#[utoipa::path(get, path = "/version", tag = "node", responses((status = 200, body = VersionInfo)))]
async fn version(State(app): S) -> Json<VersionInfo> {
    Json(VersionInfo {
        version: app.version.into(),
        node: app.node_id.clone(),
        node_name: app.node_name.clone(),
    })
}

// ---- Events ----

#[derive(Serialize, ToSchema)]
pub struct Change {
    pub space: String,
    pub seq: u64,
}

/// The `restart` event: this node is about to stop for an update and come
/// back as `version` in a few seconds.
#[derive(Serialize, Deserialize, ToSchema)]
pub struct RestartNotice {
    pub version: String,
}

/// The `restart` event of the stream, when the node is about to restart.
pub fn restart_event(version: Option<&str>) -> Option<Event> {
    let version = version?.to_string();
    Some(
        Event::default()
            .event("restart")
            .json_data(RestartNotice { version })
            .expect("json"),
    )
}

/// Server-sent events: one `change` event when a space that the person sees
/// changes. The client then fetches again. A `pairing` event says that the
/// pairing requests changed (see `GET /pairings`). A `restart` event
/// ([`RestartNotice`]) says that this node is about to stop for an update to
/// `version`; the stream then ends, and the node is back in a few seconds.
#[utoipa::path(get, path = "/events", tag = "events",
    responses((status = 200, description = "text/event-stream of `change`, `pairing` and `restart` events", body = Change)))]
async fn events(
    State(app): S,
    p: Me,
    jar: CookieJar,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let session = session_id(&jar, None);
    let spaces = app.spaces_of(&p).await.unwrap_or_default();
    let mut rx = app.spaces.subscribe();
    let mut restart = app.updater.restart_requested();
    let mut stopped = app.stopped.clone();
    let stream = async_stream(move |tx| async move {
        let changes = async move {
            let mut seen: std::collections::HashMap<String, u64> = Default::default();
            let mut dep_seq = None;
            let mut open_pairs: Option<Vec<String>> = None;
            let mut told_restart = false;
            let mut tick = tokio::time::interval(Duration::from_secs(1));
            loop {
                // A planned restart goes first: the browser then shows an
                // update, not a failure, while the node is away.
                if !told_restart {
                    let next = restart_event(restart.borrow_and_update().as_deref());
                    if let Some(ev) = next {
                        told_restart = true;
                        if tx.send(Ok(ev)).await.is_err() {
                            return;
                        }
                    }
                }
                for s in &spaces {
                    if let Ok(seq) = app.spaces.seq(s).await
                        && seen.get(s) != Some(&seq)
                    {
                        seen.insert(s.clone(), seq);
                        let ev = Event::default()
                            .event("change")
                            .json_data(Change {
                                space: s.clone(),
                                seq,
                            })
                            .expect("json");
                        if tx.send(Ok(ev)).await.is_err() {
                            return;
                        }
                    }
                }
                // The deployment space changes for sessions too: only a change
                // of the waiting requests makes an event.
                if let Ok(seq) = app.spaces.seq(DEPLOYMENT).await
                    && dep_seq != Some(seq)
                {
                    dep_seq = Some(seq);
                    // Signed out, or removed: the stream ends too.
                    if session_ended(&app, &session, &p.id).await {
                        return;
                    }
                    if let Ok(list) = app.spaces.list::<Pairing>(DEPLOYMENT, None).await {
                        let now = app.now();
                        let ids: Vec<String> = list
                            .into_iter()
                            .filter(|x| x.state == PairState::Pending && x.expires > now)
                            .map(|x| x.id)
                            .collect();
                        if open_pairs.as_ref() != Some(&ids) {
                            let first = open_pairs.is_none();
                            open_pairs = Some(ids);
                            if !first {
                                let ev = Event::default().event("pairing").data("{}");
                                if tx.send(Ok(ev)).await.is_err() {
                                    return;
                                }
                            }
                        }
                    }
                }
                tokio::select! {
                    _ = tick.tick() => {}
                    _ = rx.recv() => {}
                    _ = restart.changed(), if !told_restart => {}
                }
            }
        };
        // The stream ends when the node stops (or is gone): the response
        // ends, so the graceful shutdown of the HTTP server can finish. The
        // client connects again, to this node after a restart or to another.
        tokio::select! {
            _ = changes => {}
            _ = stopped.wait_for(|s| *s) => {}
        }
    });
    Sse::new(stream).keep_alive(KeepAlive::default())
}

/// A small stream from a task that sends into a channel.
fn async_stream<F, Fut>(f: F) -> impl Stream<Item = Result<Event, Infallible>>
where
    F: FnOnce(tokio::sync::mpsc::Sender<Result<Event, Infallible>>) -> Fut,
    Fut: Future<Output = ()> + Send + 'static,
{
    let (tx, rx) = tokio::sync::mpsc::channel(16);
    tokio::spawn(f(tx));
    tokio_stream::wrappers::ReceiverStream::new(rx)
}

// ---- Router ----

#[derive(OpenApi)]
#[openapi(
    info(title = "Ether node API", description = "The API of an Ether node. Every node serves it."),
    servers((url = "/api/v1")),
    // A schema that only a query uses is not found from the routes.
    components(schemas(ether_data::audit::AuditResult, ether_audit::AuditFormat))
)]
struct ApiDoc;

/// Where the requests of each feature run: the first rule that has the path
/// counts. A feature that merges its routes in `router_and_doc` and has rules
/// has a line here. See [`crate::forward`].
pub const FORWARD: &[&[ether_http::Rule]] = &[
    ether_people::FORWARD,
    ether_dictation::FORWARD,
    ether_models::FORWARD,
    ether_connections::FORWARD,
    ether_feeds::FORWARD,
    ether_projects::FORWARD,
    ether_automation::FORWARD,
    ether_local_sessions::FORWARD,
    ether_files::FORWARD,
    crate::typing::FORWARD,
    ether_import::FORWARD,
    OWN_FORWARD,
];

/// The rules of the routes in this file, and of each other path of a space.
const OWN_FORWARD: &[ether_http::Rule] = &[ether_http::Rule {
    paths: &[
        "/s/*/**",
        "/projects/**",
        "/agents/**",
        "/threads/**",
        "/quick/**",
        "/work/**",
        "/inbox/**",
    ],
    runs: ether_http::Runs::Leader { cap: None },
}];

/// The router of a feature crate, with the state of that crate. Without an
/// `app` there is no state, and only its part of the document counts.
fn slice<S: Clone + Send + Sync + 'static>(
    routes: OpenApiRouter<S>,
    state: Option<S>,
) -> OpenApiRouter<Arc<App>> {
    match state {
        Some(state) => routes.with_state(state),
        None => OpenApiRouter::with_openapi(routes.into_openapi()),
    }
}

/// All routes under `/api/v1`, and their document. For the document alone,
/// `app` is `None`: it needs no node.
fn router_and_doc(app: Option<&App>) -> (axum::Router<Arc<App>>, utoipa::openapi::OpenApi) {
    OpenApiRouter::with_openapi(ApiDoc::openapi())
        .routes(routes!(version))
        .merge(slice(ether_audit::routes(), app.map(|a| a.audit.clone())))
        .merge(slice(ether_models::routes(), app.map(|a| a.models.clone())))
        .merge(slice(
            ether_connections::routes(),
            app.map(|a| a.connections.clone()),
        ))
        .merge(slice(
            ether_feeds::routes(),
            app.map(|a| a.private_feeds.clone()),
        ))
        .merge(slice(
            ether_projects::routes(),
            app.map(|a| a.projects.clone()),
        ))
        .merge(slice(
            ether_local_sessions::routes(),
            app.map(|a| a.local_sessions.clone()),
        ))
        .merge(slice(ether_people::routes(), app.map(|a| a.people.clone())))
        .merge(slice(
            ether_notifications::routes(),
            app.map(|a| a.notifications.clone()),
        ))
        .merge(slice(
            ether_dictation::routes(),
            app.map(|a| a.dictations.clone()),
        ))
        .merge(slice(
            ether_automation::routes(),
            app.map(|a| a.automation.clone()),
        ))
        .merge(slice(
            ether_threads::routes(),
            app.map(|a| a.threads.clone()),
        ))
        .routes(routes!(events))
        .merge(slice(ether_tools::routes(), app.map(|a| a.tools.clone())))
        .merge(slice(ether_files::routes(), app.map(|a| a.files.clone())))
        .merge(crate::typing::routes())
        .merge(slice(
            ether_operations::routes(),
            app.map(|a| a.operations.clone()),
        ))
        .merge(slice(ether_import::routes(), app.map(|a| a.import.clone())))
        .split_for_parts()
}

/// The OpenAPI document as JSON (for `ether openapi` and the client build).
pub fn openapi_json() -> String {
    router_and_doc(None)
        .1
        .to_pretty_json()
        .expect("the document serializes")
}

/// The HTTP service of a gateway-only node: the deployment's issuer
/// documents (Entra reads them from any node), nothing else.
pub fn gateway_only_service(app: Arc<App>) -> axum::Router {
    axum::Router::new()
        .merge(ether_operations::issuer_documents().with_state(app.operations.clone()))
        // The health probe of the gateway app.
        .route("/api/v1/version", axum::routing::get(version))
        .fallback(|| async { StatusCode::NOT_FOUND })
        .layer(axum::middleware::from_fn_with_state(
            app.clone(),
            crate::handover::layer,
        ))
        .with_state(app)
}

/// Refuses a change that a page of another origin asks for with the person's
/// cookie, also one of a sibling subdomain, which `SameSite=Lax` lets
/// through. Browsers send `Sec-Fetch-Site`; other clients do not.
async fn same_origin(req: axum::extract::Request, next: axum::middleware::Next) -> Response {
    let site = req.headers().get("sec-fetch-site");
    if !req.method().is_safe() && site.is_some_and(|s| s != "same-origin" && s != "none") {
        return forbidden("this request comes from another site").into_response();
    }
    next.run(req).await
}

/// The whole HTTP service: `/api/v1`, `/api/openapi.json`, and the web
/// client. The model gateway is not part of it (see [`crate::gateway::service`]).
pub fn service(app: Arc<App>) -> axum::Router {
    let (api, doc) = router_and_doc(Some(&app));
    let doc = Arc::new(doc.to_pretty_json().expect("the document serializes"));
    // A request for a space that another node leads goes there whole.
    let api = api.layer(axum::middleware::from_fn_with_state(
        app.clone(),
        crate::forward::layer,
    ));
    let api = api.layer(axum::middleware::from_fn(same_origin));
    let mut r = axum::Router::new()
        .nest("/api/v1", api)
        // The model gateway has a listener of its own (`gateway_http`), never
        // this one, which a tunnel may serve. Here `/gw` is 404, not the web
        // app's page.
        .route("/gw", axum::routing::any(crate::gateway::not_here))
        .route("/gw/{*rest}", axum::routing::any(crate::gateway::not_here))
        .merge(crate::get::routes())
        // The runner's WebSocket is on the sandbox listener only.
        .route("/runner", axum::routing::any(crate::gateway::not_here))
        .route(
            "/runner/{*rest}",
            axum::routing::any(crate::gateway::not_here),
        )
        // And so are the connections of Docker.
        .route("/docker", axum::routing::any(crate::gateway::not_here))
        .route("/services", axum::routing::any(crate::gateway::not_here))
        .route(
            "/services/{*rest}",
            axum::routing::any(crate::gateway::not_here),
        )
        .route("/git", axum::routing::any(crate::gateway::not_here))
        .route("/git/{*rest}", axum::routing::any(crate::gateway::not_here))
        // The deployment's OpenID Connect issuer, for workload identity
        // federation. No session: Entra reads them.
        .merge(ether_operations::issuer_documents().with_state(app.operations.clone()))
        // Demo data, only with `--allow-seed` (see `crate::seed`).
        .route(
            "/api/seed",
            axum::routing::post(crate::seed::put).delete(crate::seed::remove),
        )
        .route(
            "/api/openapi.json",
            axum::routing::get(move || {
                let d = doc.clone();
                async move { ([("content-type", "application/json")], (*d).clone()) }
            }),
        );
    if let Some(dir) = &app.web_dir {
        r = r.fallback_service(crate::web::service(dir).layer(
            axum::middleware::from_fn_with_state(app.clone(), crate::logo::layer),
        ));
    } else {
        r = r.fallback(|| async {
            (
                StatusCode::NOT_FOUND,
                "The web client is not built on this node. Build it with `npm run build` in web/, and put `web/dist` next to the program.",
            )
        });
    }
    r.layer(axum::middleware::from_fn_with_state(
        app.clone(),
        crate::handover::layer,
    ))
    .with_state(app)
}
