//! The routes of a device: the notifications on and off, and a test.

use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use axum_extra::extract::cookie::CookieJar;
use ether_api::setup::ApiError;
use ether_data::model::DEPLOYMENT;
use ether_data::types::{PushTo, Session};
use ether_http::{Fail, R, bad, me_and_session};
use serde::{Deserialize, Serialize};
use serde_json::json;
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use crate::Notifications;
use crate::sender::forget;
use crate::web_push::{Sent, keys_of, note, public_key, signer};

type S = State<Arc<Notifications>>;

/// The notifications of the device of this request.
#[derive(Serialize, ToSchema)]
pub struct PushView {
    /// The key that the browser ties the address to.
    pub key: String,
    /// The address of this device; none when the notifications are off.
    pub endpoint: Option<String>,
    /// The device also gets a notification when an agent finishes.
    pub finished: bool,
}

/// What this device gets a notification for, besides what needs the person.
#[derive(Deserialize, ToSchema)]
pub struct PushChange {
    /// The end of a turn that the person started.
    pub finished: bool,
}

/// What the browser gives for this device.
#[derive(Deserialize, ToSchema)]
pub struct PushOn {
    pub endpoint: String,
    pub p256dh: String,
    pub auth: String,
    /// The address of the web app on this device, for the link of a
    /// notification.
    pub origin: String,
}

/// Whether this device takes notifications, and the key to turn them on.
#[utoipa::path(get, path = "/me/push", tag = "setup",
    responses((status = 200, body = PushView), (status = 401, body = ApiError)))]
async fn my_push(State(state): S, jar: CookieJar) -> R<PushView> {
    let (s, _) = me_and_session(&state.gate, &jar).await?;
    Ok(Json(PushView {
        key: public_key(&signer(&state.core).await?),
        finished: s.push.as_ref().is_some_and(|p| p.finished),
        endpoint: s.push.map(|p| p.endpoint),
    }))
}

/// Turns the notifications on for this device.
#[utoipa::path(put, path = "/me/push", tag = "setup", request_body = PushOn,
    responses((status = 204), (status = 400, body = ApiError), (status = 401, body = ApiError)))]
async fn turn_push_on(
    State(state): S,
    jar: CookieJar,
    Json(b): Json<PushOn>,
) -> Result<StatusCode, Fail> {
    let (s, _) = me_and_session(&state.gate, &jar).await?;
    if b.endpoint.len() > 2000 || !state.services.may_call(&b.endpoint) {
        return Err(bad(
            "Ether does not know the push service of this browser. It knows those of Apple, Google, Mozilla and Microsoft",
        ));
    }
    keys_of(&b.p256dh, &b.auth).map_err(bad)?;
    let origin = reqwest::Url::parse(&b.origin)
        .ok()
        .filter(|u| matches!(u.scheme(), "http" | "https"))
        .ok_or_else(|| bad("the address of the web app is not right"))?
        .origin()
        .ascii_serialization();
    // One browser has one address: a session that ended here without a
    // sign-out, also of another person, must not get notifications on it.
    for other in state.core.spaces.every::<Session>(DEPLOYMENT, None).await? {
        if other.id != s.id && other.push.is_some_and(|p| p.endpoint == b.endpoint) {
            forget(&state.core, &other.id).await?;
        }
    }
    // A new address of a device that had one: it misses nothing.
    let (since, finished) = s
        .push
        .map_or_else(|| (state.core.now(), false), |p| (p.since, p.finished));
    let to = PushTo {
        endpoint: b.endpoint,
        p256dh: b.p256dh,
        auth: b.auth,
        origin,
        since,
        finished,
    };
    state
        .core
        .spaces
        .patch::<Session>(DEPLOYMENT, &s.id, json!({ "push": to }))
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Changes what this device gets a notification for.
#[utoipa::path(patch, path = "/me/push", tag = "setup", request_body = PushChange,
    responses((status = 204), (status = 400, body = ApiError), (status = 401, body = ApiError)))]
async fn change_push(
    State(state): S,
    jar: CookieJar,
    Json(b): Json<PushChange>,
) -> Result<StatusCode, Fail> {
    let (s, _) = me_and_session(&state.gate, &jar).await?;
    let Some(to) = s.push else {
        return Err(bad("the notifications are off on this device"));
    };
    let to = PushTo {
        finished: b.finished,
        ..to
    };
    state
        .core
        .spaces
        .patch::<Session>(DEPLOYMENT, &s.id, json!({ "push": to }))
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Turns the notifications off for this device.
#[utoipa::path(delete, path = "/me/push", tag = "setup",
    responses((status = 204), (status = 401, body = ApiError)))]
async fn turn_push_off(State(state): S, jar: CookieJar) -> Result<StatusCode, Fail> {
    let (s, _) = me_and_session(&state.gate, &jar).await?;
    forget(&state.core, &s.id).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Sends a notification to this device now, so the person sees that it
/// works, or why not.
#[utoipa::path(post, path = "/me/push/test", tag = "setup",
    responses((status = 204), (status = 400, body = ApiError), (status = 401, body = ApiError)))]
async fn test_push(State(state): S, jar: CookieJar) -> Result<StatusCode, Fail> {
    let (s, _) = me_and_session(&state.gate, &jar).await?;
    let to = s
        .push
        .ok_or_else(|| bad("the notifications are off on this device"))?;
    let key = signer(&state.core).await?;
    let n = note(
        &to.origin,
        "Ether",
        "Notifications work on this device.",
        "/settings/my-devices",
        "test",
        None,
    );
    match state
        .services
        .send(&key, &to, &format!("test-{}", s.id), &n)
        .await
    {
        Sent::Yes => Ok(StatusCode::NO_CONTENT),
        Sent::Gone => {
            forget(&state.core, &s.id).await?;
            Err(bad(
                "This browser takes the notifications no more. Turn them on again",
            ))
        }
        Sent::Refused(why) | Sent::Later(why) => {
            Err(bad(format!("The notification did not go out: {why}")))
        }
    }
}

/// The routes, with their part of the API document. `ether` gives them their
/// state where it merges them.
pub fn routes() -> OpenApiRouter<Arc<Notifications>> {
    OpenApiRouter::new()
        .routes(routes!(my_push, turn_push_on, change_push, turn_push_off))
        .routes(routes!(test_push))
}
