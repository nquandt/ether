//! The sandbox listener: the model gateway ([`ether_model_gateway`]), the Git
//! route ([`ether_egress`]), and the connections of the runner and of Docker.
//!
//! It is a listener of its own (`gateway_http` in the node config, loopback
//! by default), apart from the web app and the API. A tunnel or a proxy in
//! front of the node therefore never reaches it, and a leaked run token does
//! not work from outside the computer.

use std::net::SocketAddr;
use std::sync::Arc;

use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::response::Response;
use ether_run_sandboxes::services;
use ether_run_tokens::Caller;
use tokio::net::TcpListener;

use crate::app::App;

/// The service of the gateway listener (the sandbox listener):
/// `/gw/<run token>/...`, `/git/<run token>/...`, the runner's WebSocket
/// `/runner` and the connections of Docker ([`services`]), nothing
/// else (no web app, no API).
/// `egress` takes the calls that the ACA egress proxy rewrote from a ruled
/// host (see [`ether_egress::middleware`]).
///
/// A node with no gateway role runs no runs: every path is a 404.
pub fn service(app: Arc<App>, egress: Option<Arc<ether_egress::NodeEgress>>) -> axum::Router {
    if !app.roles.gateway {
        return axum::Router::new()
            .fallback(|| async { StatusCode::NOT_FOUND })
            .with_state(app);
    }
    axum::Router::new()
        .route("/gw/{token}/{*rest}", axum::routing::post(handle))
        .route(
            "/runner",
            axum::routing::get(ether_runner_link::upgrade).with_state(app.runner_link.clone()),
        )
        .route(
            "/docker",
            axum::routing::get(services::docker).with_state(app.sandboxes.clone()),
        )
        .route(
            "/services",
            axum::routing::get(services::services).with_state(app.sandboxes.clone()),
        )
        .route(
            "/services/stream/{id}",
            axum::routing::get(services::stream).with_state(app.sandboxes.clone()),
        )
        .route("/git/{token}/{*rest}", axum::routing::get(git).post(git))
        .fallback(|| async { StatusCode::NOT_FOUND })
        // A call that the ACA egress proxy rewrote from a ruled host.
        .layer(axum::middleware::from_fn_with_state(
            egress,
            ether_egress::middleware,
        ))
        .layer(axum::middleware::from_fn_with_state(
            app.traffic.clone(),
            ether_cluster::handover::layer,
        ))
        .with_state(app)
}

/// Binds the gateway listener on each of `addrs`. They share one port: a
/// later address with port 0 takes the port of the first.
pub async fn bind(addrs: &[String]) -> Result<Vec<TcpListener>, crate::Error> {
    let mut out: Vec<TcpListener> = Vec::new();
    for a in addrs {
        let mut addr: SocketAddr = match a.trim().parse() {
            Ok(x) => x,
            Err(_) => tokio::net::lookup_host(a.trim())
                .await
                .ok()
                .and_then(|mut i| i.next())
                .ok_or_else(|| {
                    format!("gateway_http: {a} is not an address (for example 127.0.0.1:4748)")
                })?,
        };
        if let Some(first) = out.first() {
            let port = first.local_addr()?.port();
            if addr.port() == 0 {
                addr.set_port(port);
            } else if addr.port() != port {
                return Err(format!(
                    "gateway_http: all addresses must use one port ({a} is not on port {port})"
                )
                .into());
            }
        }
        match ether_install::supervised::bind(addr).await {
            Ok(l) => out.push(l),
            Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => {
                return Err(format!(
                    "the model gateway cannot listen on {addr}: the port is in use. Stop what uses it, or set \"gateway_http\" in config.json to another loopback address (for example [\"127.0.0.1:4758\"])"
                )
                .into());
            }
            Err(e) => {
                return Err(format!("the model gateway cannot listen on {addr}: {e}").into());
            }
        }
    }
    if out.is_empty() {
        return Err("gateway_http: no address for the model gateway".into());
    }
    Ok(out)
}

/// The answer on the main listener for `/gw/...`: the gateway is not there.
pub async fn not_here() -> StatusCode {
    StatusCode::NOT_FOUND
}

async fn handle(State(app): State<Arc<App>>, req: Request) -> Response {
    // A caller that hangs up drops this call.
    app.model_gateway
        .serve(Caller::Http, req, std::future::pending())
        .await
}

async fn git(State(app): State<Arc<App>>, req: Request) -> Response {
    app.git_gateway.serve(Caller::Http, req).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_port_in_use_is_a_clear_error() {
        let taken = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = taken.local_addr().unwrap().to_string();
        let e = bind(std::slice::from_ref(&addr))
            .await
            .expect_err("the port is taken")
            .to_string();
        assert!(e.contains("the port is in use"), "{e}");
        assert!(e.contains("gateway_http"), "{e}");
        assert!(e.contains(&addr), "{e}");
    }

    #[tokio::test]
    async fn the_addresses_share_the_port_of_the_first() {
        let ls = bind(&["127.0.0.1:0".into()]).await.unwrap();
        assert_eq!(ls.len(), 1);
        let port = ls[0].local_addr().unwrap().port();
        assert_ne!(port, 0);
        drop(ls);

        let e = bind(&["127.0.0.1:0".into(), "127.0.0.1:1".into()])
            .await
            .expect_err("two ports")
            .to_string();
        assert!(e.contains("one port"), "{e}");
    }
}
