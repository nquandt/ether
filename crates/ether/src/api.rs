//! The HTTP listener of a node: the API (`/api/v1`) with the routes of each
//! feature, its OpenAPI document, and the web client files.
//!
//! Every node serves the same API. A request for a space that another node
//! leads goes to that node over iroh (see [`ether_core::spaces`]).

use std::sync::Arc;

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use utoipa::OpenApi;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use crate::app::App;
use crate::events;
use ether_http::forbidden;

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
    ether_run::typing::FORWARD,
    ether_import::FORWARD,
    OWN_FORWARD,
];

/// The paths that several features share, after the rules of each one: they run
/// on the leader.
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
        .routes(routes!(events::version))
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
        .routes(routes!(events::events))
        .merge(slice(ether_tools::routes(), app.map(|a| a.tools.clone())))
        .merge(slice(ether_files::routes(), app.map(|a| a.files.clone())))
        .merge(slice(
            ether_run::typing::routes(),
            app.map(|a| a.runs.clone()),
        ))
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
        .route("/api/v1/version", axum::routing::get(events::version))
        .fallback(|| async { StatusCode::NOT_FOUND })
        .layer(axum::middleware::from_fn_with_state(
            app.traffic.clone(),
            ether_cluster::handover::layer,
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
        app.traffic.clone(),
        ether_cluster::handover::layer,
    ))
    .with_state(app)
}
