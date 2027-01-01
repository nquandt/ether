//! The devices of a person: each session is one.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum_extra::extract::CookieJar;
use ether_api::setup::ApiError;
use ether_core::Core;
use ether_data::model::{Cmd, DEPLOYMENT};
use ether_data::types::{Person, Session};
use ether_http::{Fail, Me, R, me_and_session, not_found};
use serde::{Deserialize, Serialize};
use serde_json::json;
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use crate::session::without_session;
use crate::{People, S};

/// A device where the person is signed in: one session. The ID is not the
/// cookie: it cannot sign anyone in.
#[derive(Serialize, ToSchema)]
pub struct Device {
    pub id: String,
    /// From the user agent at sign-in: "Chrome on Windows".
    pub label: String,
    /// A name that the person gave it.
    pub name: Option<String>,
    pub created: u64,
    /// The last renewal: the device was used then or within a day after.
    pub last_used: u64,
    /// The session ends then, unless the device is used before.
    pub expires: u64,
    /// The device of this request.
    pub this_device: bool,
    /// It takes notifications.
    pub notifications: bool,
}

/// The person's own sessions that have not expired. Expired ones go.
async fn my_sessions(app: &Core, person: &str) -> Result<Vec<Session>, Fail> {
    let now = app.now();
    let mut out = Vec::new();
    for s in app
        .spaces
        .every::<Session>(DEPLOYMENT, Some(person))
        .await?
    {
        if s.expires > now {
            out.push(s);
        } else {
            delete_session(app, &s.id).await?;
        }
    }
    Ok(out)
}

async fn delete_session(app: &Core, id: &str) -> Result<(), Fail> {
    app.spaces
        .write(
            DEPLOYMENT,
            Cmd::Delete {
                kind: "session".into(),
                id: id.into(),
            },
        )
        .await?;
    Ok(())
}

/// The devices where the signed-in person is signed in, newest first. Only
/// the person's own: an owner too never sees another person's devices.
#[utoipa::path(get, path = "/me/devices", tag = "setup",
    responses((status = 200, body = Vec<Device>), (status = 401, body = ApiError)))]
async fn devices(State(app): S, jar: CookieJar) -> R<Vec<Device>> {
    let (this, p) = me_and_session(&app.gate, &jar).await?;
    let mut list: Vec<Device> = my_sessions(&app, &p.id)
        .await?
        .into_iter()
        .map(|s| Device {
            this_device: s.id == this.id,
            notifications: s.push.is_some(),
            id: s.id,
            label: if s.label.is_empty() {
                "A browser".into()
            } else {
                s.label
            },
            name: s.name,
            created: s.created,
            last_used: if s.last_used == 0 {
                s.created
            } else {
                s.last_used
            },
            expires: s.expires,
        })
        .collect();
    list.sort_by_key(|d| std::cmp::Reverse((d.this_device, d.last_used)));
    Ok(Json(list))
}

#[derive(Deserialize, ToSchema)]
pub struct DevicePatch {
    /// A name for the device; empty removes it.
    pub name: String,
}

/// Names one of the person's own devices.
#[utoipa::path(patch, path = "/me/devices/{id}", tag = "setup", params(("id" = String, Path)),
    request_body = DevicePatch, responses((status = 204), (status = 404, body = ApiError)))]
async fn name_device(
    State(app): S,
    p: Me,
    Path(id): Path<String>,
    Json(b): Json<DevicePatch>,
) -> Result<StatusCode, Fail> {
    own_session(&app, &p, &id).await?;
    let name = b.name.trim();
    let name: Option<String> = (!name.is_empty()).then(|| name.chars().take(60).collect());
    app.spaces
        .write(
            DEPLOYMENT,
            Cmd::Touch {
                kind: "session".into(),
                id,
                parent: Some(p.id.clone()),
                patch: json!({ "name": name }),
            },
        )
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// A session of the person; another person's is "not found", as if it did
/// not exist.
async fn own_session(app: &Core, p: &Person, id: &str) -> Result<Session, Fail> {
    app.spaces
        .get::<Session>(DEPLOYMENT, id)
        .await?
        .filter(|s| s.person == p.id && s.expires > app.now())
        .ok_or_else(|| not_found("device"))
}

/// Signs one of the person's own devices out. This device too: then the
/// cookie goes.
#[utoipa::path(delete, path = "/me/devices/{id}", tag = "setup", params(("id" = String, Path)),
    responses((status = 204), (status = 404, body = ApiError)))]
async fn sign_out_device(
    State(app): S,
    jar: CookieJar,
    Path(id): Path<String>,
) -> Result<(CookieJar, StatusCode), Fail> {
    let (this, p) = me_and_session(&app.gate, &jar).await?;
    own_session(&app, &p, &id).await?;
    delete_session(&app, &id).await?;
    let jar = if id == this.id {
        without_session(jar)
    } else {
        jar
    };
    Ok((jar, StatusCode::NO_CONTENT))
}

#[derive(Serialize, ToSchema)]
pub struct SignedOut {
    /// How many devices were signed out.
    pub count: usize,
}

/// Signs the person out on every device but this one.
#[utoipa::path(post, path = "/me/devices/sign-out-others", tag = "setup",
    responses((status = 200, body = SignedOut), (status = 401, body = ApiError)))]
async fn sign_out_others(State(app): S, jar: CookieJar) -> R<SignedOut> {
    let (this, p) = me_and_session(&app.gate, &jar).await?;
    let mut count = 0;
    for s in my_sessions(&app, &p.id).await? {
        if s.id != this.id {
            delete_session(&app, &s.id).await?;
            count += 1;
        }
    }
    Ok(Json(SignedOut { count }))
}

pub(crate) fn routes() -> OpenApiRouter<Arc<People>> {
    OpenApiRouter::new()
        .routes(routes!(devices))
        .routes(routes!(name_device, sign_out_device))
        .routes(routes!(sign_out_others))
}
