//! The routes of the audit, and who may read it.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Query as Q, State};
use axum::response::{IntoResponse, Response};
use ether_api::setup::ApiError;
use ether_core::Core;
use ether_data::audit::{AuditEntry, AuditFilter, Cursor};
use ether_data::types::{Person, Project};
use ether_http::projects::team;
use ether_http::{Fail, Me, R, bad, forbidden};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use crate::view::{Names, export, page};
use crate::{Audit, AuditFormat};

pub(crate) fn routes() -> OpenApiRouter<Arc<Audit>> {
    OpenApiRouter::new()
        .routes(routes!(audit_page))
        .routes(routes!(audit_export))
}

/// One page of the audit.
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct AuditPage {
    pub entries: Vec<AuditEntry>,
    /// Send it as `cursor` for the next page. None: this is the end.
    pub next: Option<String>,
    /// Ether deletes a record after this number of days. 0: never.
    pub keep_days: u32,
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct AuditPlace {
    /// `next` of the page before.
    pub cursor: Option<String>,
    /// 1 to 200. Default 50.
    pub limit: Option<usize>,
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct AuditFile {
    /// Default `csv`.
    pub format: Option<AuditFormat>,
}

/// The team space, if `p` may read the audit: an owner all of it, the person
/// who made a project that project.
async fn may_audit(app: &Core, p: &Person, f: &AuditFilter) -> Result<String, Fail> {
    let t = team(app).await?;
    if p.owner {
        return Ok(t);
    }
    let pr = match &f.project {
        Some(id) => app.spaces.get::<Project>(&t, id).await?,
        None => None,
    };
    if !pr.is_some_and(|pr| pr.admin() == Some(p.id.as_str())) {
        return Err(forbidden(
            "only an owner, or the person who made the project, reads the audit",
        ));
    }
    Ok(t)
}

/// The model calls, Git calls and network connections of the runs in the
/// team space, newest first. An owner reads all of them; the person who made
/// a project reads those of that project (send `project`).
#[utoipa::path(get, path = "/audit", tag = "deployment", params(AuditFilter, AuditPlace),
    responses((status = 200, body = AuditPage), (status = 403, body = ApiError)))]
async fn audit_page(
    State(app): State<Arc<Audit>>,
    p: Me,
    Q(f): Q<AuditFilter>,
    Q(at): Q<AuditPlace>,
) -> R<AuditPage> {
    let t = may_audit(&app.core, &p, &f).await?;
    let cursor = match at.cursor.as_deref() {
        Some(c) => Some(Cursor::parse(c).ok_or_else(|| bad("this cursor is not valid"))?),
        None => None,
    };
    let limit = at.limit.unwrap_or(50).clamp(1, 200);
    let names = Names::read(&app.core, &t).await?;
    let (entries, next) = page(&app.core, &t, &names, &f, cursor, limit).await?;
    Ok(Json(AuditPage {
        entries,
        next: next.map(|c| c.text()),
        keep_days: app.keep_days,
    }))
}

/// All records of the filter as one file.
#[utoipa::path(get, path = "/audit/export", tag = "deployment", params(AuditFilter, AuditFile),
    responses((status = 200, body = String, content_type = "text/csv"), (status = 403, body = ApiError)))]
async fn audit_export(
    State(app): State<Arc<Audit>>,
    p: Me,
    Q(f): Q<AuditFilter>,
    Q(file): Q<AuditFile>,
) -> Result<Response, Fail> {
    let t = may_audit(&app.core, &p, &f).await?;
    let names = Names::read(&app.core, &t).await?;
    let (kind, name) = match file.format.unwrap_or_default() {
        AuditFormat::Csv => (
            "text/csv; charset=utf-8",
            "attachment; filename=\"ether-audit.csv\"",
        ),
        AuditFormat::Json => (
            "application/json",
            "attachment; filename=\"ether-audit.json\"",
        ),
    };
    let body = export(
        app.core.clone(),
        t,
        names,
        f,
        file.format.unwrap_or_default(),
    );
    Ok((
        [("content-type", kind), ("content-disposition", name)],
        axum::body::Body::from_stream(body),
    )
        .into_response())
}
