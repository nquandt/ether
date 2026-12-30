//! `ether doctor` checks the public address of this Ether (`base_url`) from
//! this computer: the name is in DNS, the TLS certificate is good, the answer
//! comes from this deployment, and the proxy in front passes an event stream
//! on at once.
//!
//! - `stream` is the node's side, `GET /reach`: an event stream that needs
//!   no session. It gives an answer to the caller's random value that only a
//!   node of the deployment can give ([`answer`]); the deployment's ID itself
//!   is not in it. Then it stays open. So a proxy that keeps an answer back
//!   until it is complete shows itself: the first event comes only together
//!   with the last one.
//! - `check` in `ether-install` is the doctor's side. It reads the deployment's ID from the
//!   data folder, so no node has to run on this computer, and any node of the
//!   deployment may answer.
//!
//! This finds a wrong setting. It is no proof against an attacker: somebody
//! who passes requests on to this Ether passes the check.

use std::sync::Arc;
use std::time::Duration;

use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::sse::{Event, Sse};
use axum::response::{IntoResponse, Response};
use futures_util::StreamExt;
use serde::Deserialize;
use utoipa::IntoParams;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use crate::Operations;
use crate::api::S;
use ether_api::setup::ApiError;
use ether_data::util::sha256_hex;
use ether_http::{Fail, bad};

/// How long the node keeps the stream open after the first event.
const HOLD: Duration = Duration::from_secs(10);
/// The streams at one time: anybody can open one.
static OPEN: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(16);

pub(crate) fn routes() -> OpenApiRouter<Arc<Operations>> {
    OpenApiRouter::new().routes(routes!(stream))
}

/// The answer of a node of `deployment` to the caller's random value.
pub fn answer(deployment: &str, nonce: &str) -> String {
    sha256_hex(&format!("ether-reach/1:{deployment}:{nonce}"))
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct Nonce {
    /// 16 to 64 letters and digits, new for each check.
    pub nonce: String,
}

/// For `ether doctor`: an event stream with an answer that only a node of
/// this deployment gives. `end` comes some seconds after it.
#[utoipa::path(get, path = "/reach", tag = "node", params(Nonce),
    responses((status = 200, description = "text/event-stream of `reach` and `end`"),
        (status = 400, body = ApiError), (status = 503, body = ApiError)))]
async fn stream(State(app): S, Query(q): Query<Nonce>) -> Result<Response, Fail> {
    let n = &q.nonce;
    if !(16..=64).contains(&n.len()) || !n.chars().all(|c| c.is_ascii_alphanumeric()) {
        return Err(bad("the nonce must be 16 to 64 letters and digits"));
    }
    let open = OPEN.try_acquire().map_err(|_| {
        let many = "too many checks run now: try again in a moment";
        Fail::new(StatusCode::SERVICE_UNAVAILABLE, "unavailable", many)
    })?;
    let first = Event::default()
        .event("reach")
        .data(answer(&app.deployment_id, n));
    let mut stopped = app.stopped.clone();
    let end = async move {
        let _open = open;
        tokio::select! {
            () = tokio::time::sleep(HOLD) => {}
            _ = stopped.wait_for(|s| *s) => {}
        }
        Event::default().event("end").data("{}")
    };
    let events = futures_util::stream::once(async { first })
        .chain(futures_util::stream::once(end))
        .map(Ok::<_, std::convert::Infallible>);
    Ok(Sse::new(events).into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_answer_needs_the_deployment_and_the_nonce() {
        let a = answer("dep-1", "n1");
        assert_ne!(a, answer("dep-2", "n1"));
        assert_ne!(a, answer("dep-1", "n2"));
        assert!(!a.contains("dep-1"));
    }
}
