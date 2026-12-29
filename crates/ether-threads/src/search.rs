//! The search over all that a person may read.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Query as Q, State};
use serde::Deserialize;
use utoipa::IntoParams;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use crate::{S, Threads};
use ether_api::setup::ApiError;
use ether_http::{Me, R, bad};

pub fn routes() -> OpenApiRouter<Arc<Threads>> {
    OpenApiRouter::new().routes(routes!(search))
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct SearchParams {
    /// The words to find: every word must match (a word or its start).
    pub q: String,
    /// From this day (`YYYY-MM-DD`, UTC) or time (ms), included.
    pub from: Option<String>,
    /// Up to this day (`YYYY-MM-DD`, the whole day included) or time (ms).
    pub to: Option<String>,
    /// One space: your own space, the team space, or a project ID.
    pub space: Option<String>,
    /// Kinds, split by commas: `message`, `thread`, `decision`, `plan`,
    /// `work_item`, `pr`.
    pub kind: Option<String>,
    /// At most this many hits (default 20, at most 50).
    pub limit: Option<usize>,
}

impl SearchParams {
    pub fn filter(&self) -> Result<ether_recall::Filter, String> {
        Ok(ether_recall::Filter {
            q: self.q.clone(),
            from: match &self.from {
                Some(v) if !v.trim().is_empty() => Some(ether_recall::parse_time(v, false)?),
                _ => None,
            },
            to: match &self.to {
                Some(v) if !v.trim().is_empty() => Some(ether_recall::parse_time(v, true)?),
                _ => None,
            },
            space: self.space.clone(),
            kinds: ether_recall::parse_kinds(self.kind.as_deref().unwrap_or_default())?,
            limit: self.limit,
        })
    }
}

/// Searches every space that you can read now: your own space and the
/// projects that you are a member of, archived ones included. Each hit links
/// to its thread.
#[utoipa::path(get, path = "/search", tag = "search", params(SearchParams),
    responses((status = 200, body = ether_recall::SearchResult), (status = 400, body = ApiError),
        (status = 403, body = ApiError)))]
async fn search(State(app): S, p: Me, Q(q): Q<SearchParams>) -> R<ether_recall::SearchResult> {
    let f = q.filter().map_err(bad)?;
    Ok(Json(ether_recall::search(&app, &p, &f).await?))
}
