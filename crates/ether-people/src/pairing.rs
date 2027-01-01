//! Device pairing.
//!
//! A new device asks the node for a pairing request and shows its short code
//! and a QR code of the approval link. Every signed-in device sees the
//! request; a signed-in person who sees the same code on both screens
//! approves it, and the new device is signed in as that person. The new
//! device holds a secret in an HttpOnly cookie: only it can pick up the
//! session. See "Sign in on a new device" in docs/v1-progress.md for the
//! threat model.

use std::sync::Arc;
use std::time::Duration;

use axum::Json;
use axum::extract::{Path, Query as Q, State};
use axum::http::{HeaderMap, StatusCode};
use axum_extra::extract::CookieJar;
use axum_extra::extract::cookie::{Cookie, SameSite};
use ether_api::setup::{ApiError, PairOutcome, PairStart, PairStatus};
use ether_core::Core;
use ether_data::model::{Cmd, DEPLOYMENT};
use ether_data::types::{PairState, Pairing, Person};
use ether_data::util::{new_id, new_pair_code, random_hex, sha256_hex};
use ether_http::{Fail, Me, R, bad, not_found};
use ether_sign_in::entra_sign_in::PAIR_OFF;
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use crate::session::{label_of, new_session};
use crate::{People, S};

/// A pairing request waits this long for an approval.
const PAIR_LIFE_MS: u64 = 10 * 60 * 1000;
/// At most this many pairing requests wait at one time in a deployment.
const PAIR_OPEN_MAX: usize = 20;

/// The cookie of the requesting browser: `<request id>.<secret>`.
const PAIR_COOKIE: &str = "ether_pair";
const PAIR_PATH: &str = "/api/v1/pair";

/// A pairing request as signed-in people see it: never its secret.
#[derive(Serialize, ToSchema)]
pub struct PairRequest {
    pub id: String,
    pub code: String,
    pub label: String,
    pub created: u64,
    pub expires: u64,
    pub state: PairState,
    /// It expired before anyone answered.
    pub expired: bool,
    /// The signed-in person approved it.
    pub approved_by_you: bool,
}

fn pair_view(p: Pairing, me: &Person, now: u64) -> PairRequest {
    PairRequest {
        expired: p.state == PairState::Pending && p.expires <= now,
        approved_by_you: p.person.as_deref() == Some(me.id.as_str()),
        id: p.id,
        code: p.code,
        label: p.label,
        created: p.created,
        expires: p.expires,
        state: p.state,
    }
}

/// The request and secret in this browser's pairing cookie.
fn pair_cookie(jar: &CookieJar) -> Option<(String, String)> {
    let v = jar.get(PAIR_COOKIE)?.value().to_string();
    let (id, secret) = v.split_once('.')?;
    Some((id.into(), secret.into()))
}

fn remove_pair_cookie(jar: CookieJar) -> CookieJar {
    jar.remove(Cookie::build(PAIR_COOKIE).path(PAIR_PATH))
}

async fn delete_pairing(app: &Core, id: &str) -> Result<(), Fail> {
    app.spaces
        .write(
            DEPLOYMENT,
            Cmd::Delete {
                kind: "pairing".into(),
                id: id.into(),
            },
        )
        .await?;
    Ok(())
}

/// A new device asks to be signed in by a signed-in one. It gets a short
/// code and the request ID for the QR link; its secret goes into an
/// HttpOnly cookie. A new request from the same browser replaces the old
/// one. At most 20 requests wait at one time (429 after that).
#[utoipa::path(post, path = "/pair", tag = "setup",
    responses((status = 200, body = PairStart), (status = 400, body = ApiError), (status = 429, body = ApiError)))]
async fn pair_start(
    State(app): S,
    jar: CookieJar,
    headers: HeaderMap,
) -> Result<(CookieJar, Json<PairStart>), Fail> {
    if app.credentials.entra.is_some() {
        return Err(bad(PAIR_OFF));
    }
    if app.deployment().await?.is_none() {
        return Err(bad(
            "nobody has claimed this Ether yet: run `ether setup` on the node",
        ));
    }
    let now = app.now();
    // A new request from this browser replaces its old one. The request ID
    // is public, so only the secret proves the old one is this browser's.
    if let Some((old, secret)) = pair_cookie(&jar)
        && let Some(o) = app.spaces.get::<Pairing>(DEPLOYMENT, &old).await?
        && o.secret_hash == sha256_hex(&secret)
    {
        delete_pairing(&app, &old).await?;
    }
    // Requests that nobody will pick up any more go.
    let mut open = 0;
    for p in app.spaces.every::<Pairing>(DEPLOYMENT, None).await? {
        if p.expires <= now || p.used {
            delete_pairing(&app, &p.id).await?;
        } else if p.state == PairState::Pending {
            open += 1;
        }
    }
    if open >= PAIR_OPEN_MAX {
        return Err(Fail::new(
            StatusCode::TOO_MANY_REQUESTS,
            "too_many",
            "too many devices wait to sign in: try again in a few minutes, or enter a code",
        ));
    }
    let secret = random_hex(32);
    let p = Pairing {
        id: new_id("pair"),
        secret_hash: sha256_hex(&secret),
        code: new_pair_code(),
        label: label_of(&headers),
        created: now,
        expires: now + PAIR_LIFE_MS,
        state: PairState::Pending,
        person: None,
        used: false,
    };
    app.spaces.insert(DEPLOYMENT, &p).await?;
    let c = Cookie::build((PAIR_COOKIE, format!("{}.{secret}", p.id)))
        .path(PAIR_PATH)
        .http_only(true)
        .secure(app.base_url.starts_with("https://"))
        .same_site(SameSite::Strict)
        .max_age(time::Duration::milliseconds(PAIR_LIFE_MS as i64));
    let link = app
        .base_url_set
        .then(|| format!("{}/pair/{}", app.base_url.trim_end_matches('/'), p.id));
    Ok((
        jar.add(c),
        Json(PairStart {
            link,
            id: p.id,
            code: p.code,
            label: p.label,
            expires: p.expires,
        }),
    ))
}

/// The new device stops waiting: its request goes.
#[utoipa::path(delete, path = "/pair", tag = "setup", responses((status = 204)))]
async fn pair_cancel(State(app): S, jar: CookieJar) -> Result<(CookieJar, StatusCode), Fail> {
    if let Some((id, secret)) = pair_cookie(&jar)
        && let Some(p) = app.spaces.get::<Pairing>(DEPLOYMENT, &id).await?
        && p.secret_hash == sha256_hex(&secret)
    {
        delete_pairing(&app, &id).await?;
    }
    Ok((remove_pair_cookie(jar), StatusCode::NO_CONTENT))
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct PairWait {
    /// Wait up to this many seconds (at most 25) for an answer. 0 answers
    /// at once.
    #[serde(default)]
    pub wait: u64,
}

/// The new device asks how its request is. When it is approved, this answer
/// signs the browser in (the session cookie) and uses the request. Only the
/// browser with the request's secret cookie gets the session. With `wait`,
/// the node answers when the request changes, or after `wait` seconds.
#[utoipa::path(post, path = "/pair/status", tag = "setup", params(PairWait),
    responses((status = 200, body = PairStatus)))]
async fn pair_status(
    State(app): S,
    jar: CookieJar,
    headers: HeaderMap,
    Q(q): Q<PairWait>,
) -> Result<(CookieJar, Json<PairStatus>), Fail> {
    let gone = |jar: CookieJar| {
        Ok((
            remove_pair_cookie(jar),
            Json(PairStatus {
                outcome: PairOutcome::Expired,
                person: None,
            }),
        ))
    };
    let Some((id, secret)) = pair_cookie(&jar) else {
        return gone(jar);
    };
    let secret_hash = sha256_hex(&secret);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(q.wait.min(25));
    let mut changes = app.spaces.subscribe();
    let p = loop {
        let Some(p) = app.spaces.get::<Pairing>(DEPLOYMENT, &id).await? else {
            return gone(jar);
        };
        if p.secret_hash != secret_hash || p.used || p.expires <= app.now() {
            return gone(jar);
        }
        if p.state != PairState::Pending {
            break p;
        }
        if tokio::time::Instant::now() >= deadline {
            return Ok((
                jar,
                Json(PairStatus {
                    outcome: PairOutcome::Pending,
                    person: None,
                }),
            ));
        }
        // A write on this node wakes the wait at once; a write that another
        // node leads shows at the next check, within a second.
        let next = (tokio::time::Instant::now() + Duration::from_secs(1)).min(deadline);
        tokio::select! {
            _ = changes.recv() => {}
            _ = tokio::time::sleep_until(next) => {}
        }
    };
    if p.state == PairState::Denied {
        delete_pairing(&app, &id).await?;
        return Ok((
            remove_pair_cookie(jar),
            Json(PairStatus {
                outcome: PairOutcome::Denied,
                person: None,
            }),
        ));
    }
    let used = app
        .spaces
        .write(
            DEPLOYMENT,
            Cmd::UsePairing {
                id,
                secret_hash,
                now: app.now(),
            },
        )
        .await?;
    let used: Pairing = serde_json::from_value(used).map_err(|e| bad(e.to_string()))?;
    let person_id = used
        .person
        .ok_or_else(|| bad("the request has no approver"))?;
    let person = app
        .spaces
        .get::<Person>(DEPLOYMENT, &person_id)
        .await?
        .ok_or_else(|| not_found("person"))?;
    let jar = new_session(&app, &person.id, label_of(&headers), jar).await?;
    Ok((
        remove_pair_cookie(jar),
        Json(PairStatus {
            outcome: PairOutcome::SignedIn,
            person: Some(person),
        }),
    ))
}

/// The pairing requests that wait for an answer, newest first. Every
/// signed-in person sees them: approval signs the device in as the approver.
#[utoipa::path(get, path = "/pairings", tag = "setup",
    responses((status = 200, body = Vec<PairRequest>), (status = 401, body = ApiError)))]
async fn pairings(State(app): S, p: Me) -> R<Vec<PairRequest>> {
    let now = app.now();
    let mut out: Vec<PairRequest> = app
        .spaces
        .every::<Pairing>(DEPLOYMENT, None)
        .await?
        .into_iter()
        .filter(|x| x.state == PairState::Pending && x.expires > now)
        .map(|x| pair_view(x, &p, now))
        .collect();
    out.sort_by_key(|x| std::cmp::Reverse(x.created));
    Ok(Json(out))
}

/// One pairing request: the page that the QR link opens.
#[utoipa::path(get, path = "/pairings/{id}", tag = "setup", params(("id" = String, Path)),
    responses((status = 200, body = PairRequest), (status = 404, body = ApiError)))]
async fn get_pairing(State(app): S, p: Me, Path(id): Path<String>) -> R<PairRequest> {
    let x = app
        .spaces
        .get::<Pairing>(DEPLOYMENT, &id)
        .await?
        .ok_or_else(|| not_found("sign-in request"))?;
    Ok(Json(pair_view(x, &p, app.now())))
}

#[derive(Deserialize, ToSchema)]
pub struct PairAnswer {
    pub approve: bool,
    /// The code that the approver saw: it must be the request's code.
    pub code: String,
}

/// Approves or denies a pairing request. Approval signs the new device in
/// as the signed-in person, and nobody else: the body names no person.
#[utoipa::path(post, path = "/pairings/{id}", tag = "setup", params(("id" = String, Path)),
    request_body = PairAnswer,
    responses((status = 200, body = PairRequest), (status = 400, body = ApiError)))]
async fn answer_pairing(
    State(app): S,
    p: Me,
    Path(id): Path<String>,
    Json(b): Json<PairAnswer>,
) -> R<PairRequest> {
    if app.credentials.entra.is_some() {
        return Err(bad(PAIR_OFF));
    }
    let x = app
        .spaces
        .write(
            DEPLOYMENT,
            Cmd::DecidePairing {
                id,
                person: p.id.clone(),
                approve: b.approve,
                code: b.code.trim().to_uppercase(),
                now: app.now(),
            },
        )
        .await?;
    let x: Pairing = serde_json::from_value(x).map_err(|e| bad(e.to_string()))?;
    Ok(Json(pair_view(x, &p, app.now())))
}

pub(crate) fn routes() -> OpenApiRouter<Arc<People>> {
    OpenApiRouter::new()
        .routes(routes!(pair_start, pair_cancel))
        .routes(routes!(pair_status))
        .routes(routes!(pairings))
        .routes(routes!(get_pairing, answer_pairing))
}
