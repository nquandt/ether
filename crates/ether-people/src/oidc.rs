//! Sign-in with a provider: the one that an owner set (OpenID Connect), or the
//! Microsoft Entra ID of the deployment (`entra.rs` has what is only of it).

use std::sync::Arc;

use axum::Json;
use axum::extract::{Query as Q, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum_extra::extract::CookieJar;
use axum_extra::extract::cookie::{Cookie, SameSite};
use ether_api::setup::ApiError;
use ether_core::Core;
use ether_core::spaces::SpaceError;
use ether_data::model::{Cmd, DEPLOYMENT};
use ether_data::obj;
use ether_data::types::{Claim, Person};
use ether_data::util::{now_ms, random_hex, sha256_hex};
use ether_http::{ChangedError, Fail, Me, R, bad, changed, forbidden, save_edit, session_of};
use ether_sign_in::entra_sign_in::CLAIM_OFF;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::{IntoParams, ToSchema};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use crate::entra::entra_login;
use crate::session::{label_of, new_session};
use crate::setup::{CLAIM_LIFE_MS, admit};
use crate::{People, S};

/// The OpenID Connect provider that people sign in with (one object, ID
/// `oidc`). The client secret, if any, is the secret `oidc`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct OidcProvider {
    pub id: String,
    /// The name on the sign-in button, for example `Google`.
    pub name: String,
    /// The issuer URL, exactly as the provider's discovery document gives it.
    pub issuer: String,
    pub client_id: String,
    pub has_secret: bool,
    pub created: u64,
    /// Goes up by one with each save from an edit form. Send it back as
    /// `version` in the PATCH: if the object changed since, the answer is
    /// 409 `changed` with the current object.
    #[serde(default)]
    pub version: u64,
}
obj!(OidcProvider, "oidc", sort: created);

/// A sign-in that went to the provider and has not come back yet. The ID is
/// the SHA-256 of the `state` value; the browser holds `state` in a cookie.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct OidcLogin {
    pub id: String,
    pub nonce: String,
    /// The PKCE code verifier.
    pub verifier: String,
    /// The SHA-256 of a claim code (an owner code or an invite) to use if
    /// the subject is not linked yet.
    pub claim: Option<String>,
    /// A signed-in person who links this sign-in to themselves.
    pub link_person: Option<String>,
    pub expires: u64,
    pub used: bool,
}
obj!(OidcLogin, "oidclogin", sort: expires);

/// A person's OIDC subject. The ID is the SHA-256 of `issuer`, a newline
/// and `subject`, so one subject maps to one person.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct OidcLink {
    pub id: String,
    pub person: String,
    pub issuer: String,
    pub subject: String,
    pub created: u64,
    /// Entra: the user's object ID (the token's `oid`), for the group check
    /// at a session renewal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub object_id: Option<String>,
    /// Entra: when Entra last said which groups the person is in (ms).
    #[serde(default)]
    pub checked: u64,
}
obj!(OidcLink, "oidclink", parent: person, sort: created);

/// The cookie that holds the `state` of a sign-in at the provider.
const OIDC_COOKIE: &str = "ether_oidc";
/// The ID of the provider object and of its client secret.
const OIDC_ID: &str = "oidc";

#[derive(Serialize, ToSchema)]
pub struct OidcInfo {
    /// People can sign in with an OIDC provider.
    pub configured: bool,
    /// The name on the sign-in button.
    pub name: Option<String>,
    pub issuer: Option<String>,
    pub client_id: Option<String>,
    pub has_secret: bool,
    /// The redirect URL to register at the provider.
    pub redirect_url: String,
    /// The version of the provider settings: send it back in `PUT /oidc`.
    pub version: u64,
    /// The deployment sets the provider (Microsoft Entra ID): Settings shows
    /// it read-only, and `PUT` and `DELETE /oidc` are refused.
    pub fixed: bool,
    /// With Entra: how the node proves itself as the app registration,
    /// `managed_identity` (a federated credential, no secret) or
    /// `key_vault_secret`.
    pub credential: Option<String>,
}

fn oidc_redirect_url(app: &Core) -> String {
    format!(
        "{}/api/v1/oidc/callback",
        app.base_url.trim_end_matches('/')
    )
}

/// The OIDC provider that people sign in with. Anyone may read it: the
/// sign-in page shows its button.
#[utoipa::path(get, path = "/oidc", tag = "setup", responses((status = 200, body = OidcInfo)))]
async fn oidc_info(State(app): S) -> R<OidcInfo> {
    if let Some(e) = &app.credentials.entra {
        return Ok(Json(OidcInfo {
            configured: true,
            name: Some(ether_sign_in::entra_sign_in::BUTTON.into()),
            issuer: Some(e.cfg.issuer.clone()),
            client_id: Some(e.cfg.client_id.clone()),
            has_secret: matches!(
                e.cfg.credential,
                ether_sign_in::entra_sign_in::EntraCredential::KeyVaultSecret { .. }
            ),
            redirect_url: oidc_redirect_url(&app),
            version: 0,
            fixed: true,
            credential: Some(e.cfg.credential.kind().into()),
        }));
    }
    let p = app.spaces.get::<OidcProvider>(DEPLOYMENT, OIDC_ID).await?;
    Ok(Json(oidc_view(&app, p.as_ref())))
}

fn oidc_view(app: &Core, p: Option<&OidcProvider>) -> OidcInfo {
    OidcInfo {
        configured: p.is_some(),
        has_secret: p.is_some_and(|p| p.has_secret),
        name: p.map(|p| p.name.clone()),
        issuer: p.map(|p| p.issuer.clone()),
        client_id: p.map(|p| p.client_id.clone()),
        redirect_url: oidc_redirect_url(app),
        version: p.map(|p| p.version).unwrap_or(0),
        fixed: false,
        credential: None,
    }
}

/// The current OIDC settings as `GET /oidc` gives them, for a 409.
fn oidc_value(app: &Core, p: &OidcProvider) -> Value {
    serde_json::to_value(oidc_view(app, Some(p))).expect("views serialize")
}

/// Why `PUT` and `DELETE /oidc` are refused with Entra sign-in.
const OIDC_FIXED: &str = "the deployment sets sign-in with Microsoft Entra ID: change it in the deployment's settings (ETHER_ENTRA_*), not here";

#[derive(Deserialize, ToSchema)]
pub struct OidcSettings {
    /// The name on the sign-in button, for example `Google`.
    pub name: String,
    /// The issuer URL. Ether reads `{issuer}/.well-known/openid-configuration`.
    pub issuer: String,
    pub client_id: String,
    /// The client secret, stored as a secret and never returned. Leave it out
    /// to keep the stored one; an empty value removes it (a public client).
    pub client_secret: Option<String>,
    /// The `version` of the object when the form opened. If it changed
    /// since, nothing is saved: 409 `changed` with the current object. Leave
    /// it out to save anyway (the last write wins).
    pub version: Option<u64>,
}

/// Sets the OIDC provider (owners only). Ether reads the provider's
/// discovery document first. Refused when the deployment sets Entra
/// sign-in.
#[utoipa::path(put, path = "/oidc", tag = "setup", request_body = OidcSettings,
    responses((status = 200, body = OidcInfo), (status = 400, body = ApiError), (status = 409, body = ChangedError)))]
async fn set_oidc(State(app): S, p: Me, Json(b): Json<OidcSettings>) -> R<OidcInfo> {
    if !p.owner {
        return Err(forbidden("only an owner can set the sign-in provider"));
    }
    if app.credentials.entra.is_some() {
        return Err(bad(OIDC_FIXED));
    }
    let (name, issuer, client_id) = (b.name.trim(), b.issuer.trim(), b.client_id.trim());
    if name.is_empty() || issuer.is_empty() || client_id.is_empty() {
        return Err(bad("enter the name, the issuer URL and the client ID"));
    }
    let old = app.spaces.get::<OidcProvider>(DEPLOYMENT, OIDC_ID).await?;
    if let (Some(v), Some(o)) = (b.version, &old)
        && v != o.version
    {
        return Err(changed(oidc_value(&app, o)));
    }
    ether_sign_in::oidc::discover(&ether_sign_in::oidc::http(), issuer)
        .await
        .map_err(bad)?;
    let has_secret = match b.client_secret.as_deref().map(str::trim) {
        Some("") => {
            app.spaces
                .write(
                    DEPLOYMENT,
                    Cmd::Delete {
                        kind: "secret".into(),
                        id: OIDC_ID.into(),
                    },
                )
                .await?;
            false
        }
        Some(s) => {
            app.set_secret(OIDC_ID, s).await?;
            true
        }
        None => old.as_ref().is_some_and(|o| o.has_secret),
    };
    let provider = OidcProvider {
        version: old.as_ref().map(|o| o.version).unwrap_or(0),
        id: OIDC_ID.into(),
        name: name.into(),
        issuer: issuer.into(),
        client_id: client_id.into(),
        has_secret,
        created: old.as_ref().map(|o| o.created).unwrap_or_else(now_ms),
    };
    let before = old.unwrap_or_else(|| provider.clone());
    // The check of the version is in the write too: a save in between
    // (while the discovery document loaded) is not overwritten.
    let version = b.version.or(Some(before.version));
    match save_edit(&app, DEPLOYMENT, &before, &provider, version).await {
        Ok(_) => {}
        Err(e) if e.is_changed() => {
            let now = app.spaces.get::<OidcProvider>(DEPLOYMENT, OIDC_ID).await?;
            return Err(changed(oidc_value(&app, now.as_ref().unwrap_or(&before))));
        }
        Err(e) => return Err(e),
    }
    oidc_info(State(app)).await
}

/// Removes the OIDC provider (owners only). Claim codes still sign people in.
/// Refused when the deployment sets Entra sign-in.
#[utoipa::path(delete, path = "/oidc", tag = "setup", responses((status = 204)))]
async fn delete_oidc(State(app): S, p: Me) -> Result<StatusCode, Fail> {
    if !p.owner {
        return Err(forbidden("only an owner can remove the sign-in provider"));
    }
    if app.credentials.entra.is_some() {
        return Err(bad(OIDC_FIXED));
    }
    for kind in ["oidc", "secret"] {
        app.spaces
            .write(
                DEPLOYMENT,
                Cmd::Delete {
                    kind: kind.into(),
                    id: OIDC_ID.into(),
                },
            )
            .await?;
    }
    Ok(StatusCode::NO_CONTENT)
}

/// The provider that people sign in with now: the deployment's Entra
/// settings, else the one that an owner set.
struct SignInProvider {
    issuer: String,
    client_id: String,
    has_secret: bool,
}

async fn sign_in_provider(app: &People) -> Result<SignInProvider, String> {
    if let Some(e) = &app.credentials.entra {
        return Ok(SignInProvider {
            issuer: e.cfg.issuer.clone(),
            client_id: e.cfg.client_id.clone(),
            has_secret: false,
        });
    }
    let p = app
        .spaces
        .get::<OidcProvider>(DEPLOYMENT, OIDC_ID)
        .await
        .map_err(|e| Fail::from(e).words())?
        .ok_or("no sign-in provider is set up")?;
    Ok(SignInProvider {
        issuer: p.issuer,
        client_id: p.client_id,
        has_secret: p.has_secret,
    })
}

/// How this node proves itself at the provider's token endpoint.
async fn client_auth(
    app: &People,
    p: &SignInProvider,
) -> Result<ether_sign_in::oidc::ClientAuth, String> {
    use ether_sign_in::oidc::ClientAuth;
    if let Some(e) = &app.credentials.entra {
        return e.client_auth().await;
    }
    if !p.has_secret {
        return Ok(ClientAuth::Public);
    }
    match app
        .secret(OIDC_ID)
        .await
        .map_err(|e| Fail::from(e).words())?
    {
        Some(s) => Ok(ClientAuth::Secret(s)),
        None => Ok(ClientAuth::Public),
    }
}

/// A redirect to the web client: home, or the sign-in page with a reason.
fn to_web(app: &Core, error: Option<&str>) -> Response {
    let mut u = reqwest::Url::parse(&app.base_url)
        .and_then(|u| u.join("/"))
        .expect("the base URL is a URL");
    if let Some(e) = error {
        u.query_pairs_mut().append_pair("oidc_error", e);
    }
    see_other(u.as_str())
}

fn see_other(to: &str) -> Response {
    (StatusCode::SEE_OTHER, [(axum::http::header::LOCATION, to)]).into_response()
}

fn oidc_cookie(app: &Core, state: String) -> Cookie<'static> {
    Cookie::build((OIDC_COOKIE, state))
        .path("/api/v1/oidc")
        .http_only(true)
        .secure(app.base_url.starts_with("https://"))
        .same_site(SameSite::Lax)
        .max_age(time::Duration::milliseconds(CLAIM_LIFE_MS as i64))
        .build()
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct OidcStart {
    /// A claim code (an owner code or an invite). If the provider's account
    /// is not linked to anyone yet, the code links it. Refused with Entra
    /// sign-in.
    pub code: Option<String>,
    /// Link the account to the signed-in person.
    #[serde(default)]
    pub link: bool,
}

/// Starts a sign-in at the OIDC provider: a redirect to the provider.
/// Problems redirect to the web client with `oidc_error`.
#[utoipa::path(get, path = "/oidc/start", tag = "setup", params(OidcStart),
    responses((status = 303, description = "To the provider, or back with `oidc_error`")))]
async fn oidc_start(State(app): S, jar: CookieJar, Q(q): Q<OidcStart>) -> (CookieJar, Response) {
    match start_login(&app, &jar, q).await {
        Ok((state, to)) => (jar.add(oidc_cookie(&app, state)), see_other(&to)),
        Err(e) => (jar, to_web(&app, Some(&e))),
    }
}

/// Removes sign-ins that nobody finished in time: anyone can start one.
async fn drop_expired_logins(app: &Core) -> Result<(), SpaceError> {
    let now = now_ms();
    let cmds: Vec<_> = app
        .spaces
        .every::<OidcLogin>(DEPLOYMENT, None)
        .await?
        .into_iter()
        .filter(|l| l.expires <= now)
        .map(|l| Cmd::Delete {
            kind: "oidclogin".into(),
            id: l.id,
        })
        .collect();
    if cmds.is_empty() {
        return Ok(());
    }
    let effects = Vec::new();
    app.spaces
        .write(DEPLOYMENT, Cmd::Batch { cmds, effects })
        .await
        .map(|_| ())
}

/// Saves a new sign-in and returns its `state` and the provider URL.
async fn start_login(
    app: &People,
    jar: &CookieJar,
    q: OidcStart,
) -> Result<(String, String), String> {
    let p = sign_in_provider(app).await?;
    let link_person = if q.link {
        #[expect(
            clippy::disallowed_methods,
            reason = "a browser opens this: the answer is a page"
        )]
        let (_, me) = session_of(&app.gate, jar)
            .await
            .map_err(|e| e.words())?
            .ok_or("sign in first, then link your account")?;
        Some(me.id)
    } else {
        None
    };
    let claim = match q.code.as_deref().map(|c| c.trim().to_uppercase()) {
        Some(c) if !c.is_empty() => {
            if app.credentials.entra.is_some() {
                return Err(CLAIM_OFF.into());
            }
            let hash = sha256_hex(&c);
            let ok = app
                .spaces
                .get::<Claim>(DEPLOYMENT, &hash)
                .await
                .map_err(|e| Fail::from(e).words())?
                .is_some_and(|c| !c.used && c.expires > now_ms());
            if !ok {
                return Err("this code is not valid, was used or expired".into());
            }
            Some(hash)
        }
        _ => None,
    };
    let d = ether_sign_in::oidc::discover(&ether_sign_in::oidc::http(), &p.issuer).await?;
    let (verifier, challenge) = ether_sign_in::oidc::pkce();
    let state = random_hex(32);
    let nonce = random_hex(16);
    let scope = match &app.credentials.entra {
        Some(e) => e.cfg.sign_in_scope(),
        None => ether_sign_in::oidc::SIGN_IN_SCOPE.to_string(),
    };
    let to = ether_sign_in::oidc::authorize_url(
        &d,
        &p.client_id,
        &oidc_redirect_url(app),
        &state,
        &nonce,
        &challenge,
        &scope,
    )?;
    drop_expired_logins(app)
        .await
        .map_err(|e| Fail::from(e).words())?;
    let login = OidcLogin {
        id: sha256_hex(&state),
        nonce,
        verifier,
        claim,
        link_person,
        expires: now_ms() + CLAIM_LIFE_MS,
        used: false,
    };
    app.spaces
        .insert(DEPLOYMENT, &login)
        .await
        .map_err(|e| Fail::from(e).words())?;
    Ok((state, to))
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct OidcCallback {
    pub code: Option<String>,
    pub state: Option<String>,
    pub error: Option<String>,
    pub error_description: Option<String>,
}

/// The provider sends the browser back here. On success Ether signs the
/// person in and redirects home; else it redirects with `oidc_error`.
#[utoipa::path(get, path = "/oidc/callback", tag = "setup", params(OidcCallback),
    responses((status = 303, description = "Home, or back with `oidc_error`")))]
async fn oidc_callback(
    State(app): S,
    jar: CookieJar,
    headers: HeaderMap,
    Q(q): Q<OidcCallback>,
) -> (CookieJar, Response) {
    let done = finish_login(&app, &jar, q).await;
    let jar = jar.remove(Cookie::build(OIDC_COOKIE).path("/api/v1/oidc"));
    match done {
        Ok(person) => match new_session(&app, &person, label_of(&headers), jar.clone()).await {
            Ok(jar) => (jar, to_web(&app, None)),
            Err(e) => (jar, to_web(&app, Some(&e.words()))),
        },
        Err(e) => (jar, to_web(&app, Some(&e))),
    }
}

/// Checks the provider's answer and returns the person to sign in.
async fn finish_login(app: &People, jar: &CookieJar, q: OidcCallback) -> Result<String, String> {
    let fail = |e: SpaceError| Fail::from(e).words();
    if let Some(e) = q.error {
        return Err(format!(
            "the provider refused the sign-in: {}",
            q.error_description.unwrap_or(e)
        ));
    }
    let (Some(code), Some(state)) = (q.code, q.state) else {
        return Err("the provider sent no code".into());
    };
    // The state must come back to the browser that started the sign-in.
    if jar.get(OIDC_COOKIE).map(|c| c.value()) != Some(state.as_str()) {
        return Err("this sign-in started in another browser: start again".into());
    }
    let login = app
        .spaces
        .write(
            DEPLOYMENT,
            Cmd::UseOnce {
                kind: "oidclogin".into(),
                id: sha256_hex(&state),
                now: now_ms(),
            },
        )
        .await
        .map_err(fail)?;
    let login: OidcLogin = serde_json::from_value(login).map_err(|e| e.to_string())?;
    let p = sign_in_provider(app).await?;
    let auth = client_auth(app, &p).await?;
    let http = ether_sign_in::oidc::http();
    let d = ether_sign_in::oidc::discover(&http, &p.issuer).await?;
    let tokens = ether_sign_in::oidc::exchange(
        &http,
        &d,
        &p.client_id,
        &auth,
        &code,
        &login.verifier,
        &oidc_redirect_url(app),
    )
    .await?;
    let keys = ether_sign_in::oidc::jwks(&http, &d).await?;
    let claims = ether_sign_in::oidc::verify(
        &tokens.id_token,
        &keys,
        &p.issuer,
        &p.client_id,
        Some(&login.nonce),
        now_ms() / 1000,
    )?;

    if let Some(entra) = &app.credentials.entra {
        return entra_login(
            app,
            entra,
            &d,
            &claims,
            login.link_person,
            tokens.refresh_token.as_deref(),
        )
        .await;
    }

    let link_id = ether_sign_in::oidc::link_id(&claims.iss, &claims.sub);
    if let Some(link) = app
        .spaces
        .get::<OidcLink>(DEPLOYMENT, &link_id)
        .await
        .map_err(fail)?
    {
        if login
            .link_person
            .as_ref()
            .is_some_and(|p| *p != link.person)
        {
            return Err("this account is linked to another person".into());
        }
        let known = app
            .spaces
            .get::<Person>(DEPLOYMENT, &link.person)
            .await
            .map_err(fail)?;
        return known
            .map(|p| p.id)
            .ok_or_else(|| "the person of this account is gone".into());
    }
    let person = if let Some(p) = login.link_person {
        p
    } else if let Some(hash) = login.claim {
        let owner_code = app
            .spaces
            .get::<Claim>(DEPLOYMENT, &hash)
            .await
            .map_err(fail)?
            .is_some_and(|c| c.owner);
        app.spaces
            .write(
                DEPLOYMENT,
                Cmd::UseClaim {
                    code_hash: hash,
                    now: now_ms(),
                },
            )
            .await
            .map_err(fail)?;
        admit(
            app,
            owner_code,
            &claims.display_name(),
            claims.email.clone(),
        )
        .await
        .map_err(|e| e.words())?
        .id
    } else {
        return Err(
            "nobody in this Ether signs in with this account: ask an owner for an invite and open its link".into(),
        );
    };
    link_subject(app, &person, &claims.iss, &claims.sub, None)
        .await
        .map_err(fail)?;
    Ok(person)
}

/// Links a subject to a person. A person has one subject: an older link of
/// the person goes, so an owner code also moves the owner to a new account.
pub(crate) async fn link_subject(
    app: &Core,
    person: &str,
    issuer: &str,
    subject: &str,
    object_id: Option<String>,
) -> Result<(), SpaceError> {
    for old in app
        .spaces
        .every::<OidcLink>(DEPLOYMENT, Some(person))
        .await?
    {
        app.spaces
            .write(
                DEPLOYMENT,
                Cmd::Delete {
                    kind: "oidclink".into(),
                    id: old.id,
                },
            )
            .await?;
    }
    let link = OidcLink {
        id: ether_sign_in::oidc::link_id(issuer, subject),
        person: person.into(),
        issuer: issuer.into(),
        subject: subject.into(),
        created: now_ms(),
        object_id,
        checked: 0,
    };
    app.spaces.put(DEPLOYMENT, &link).await
}

pub(crate) fn routes() -> OpenApiRouter<Arc<People>> {
    OpenApiRouter::new()
        .routes(routes!(oidc_info, set_oidc, delete_oidc))
        .routes(routes!(oidc_start))
        .routes(routes!(oidc_callback))
}
