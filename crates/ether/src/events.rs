//! The version of this node, and the event stream that tells an open page what
//! changed.
//!
//! No feature owns the stream: it needs the spaces, the pairing requests and the
//! updater. So it is not a slice.

use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;

use axum::Json;
use axum::extract::State;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum_extra::extract::CookieJar;
use futures_util::Stream;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::app::App;
use ether_api::setup::VersionInfo;
use ether_data::model::DEPLOYMENT;
use ether_data::types::{PairState, Pairing};
use ether_http::{Me, session_ended, session_id};

type S = State<Arc<App>>;

#[utoipa::path(get, path = "/version", tag = "node", responses((status = 200, body = VersionInfo)))]
pub(crate) async fn version(State(app): S) -> Json<VersionInfo> {
    Json(VersionInfo {
        version: app.version.into(),
        node: app.node_id.clone(),
        node_name: app.node_name.clone(),
    })
}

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
pub(crate) async fn events(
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
                    if let Ok(list) = app.spaces.every::<Pairing>(DEPLOYMENT, None).await {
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
