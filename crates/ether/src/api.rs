//! The HTTP API of a node (`/api/v1`), its OpenAPI document, the event
//! stream, and the web client files.
//!
//! Every node serves the same API. A request for a space that another node
//! leads goes to that node over iroh (see [`ether_core::spaces`]).

use ether_git::hosts::Repo;
use std::collections::HashSet;
use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;

use axum::Json;
use axum::extract::{FromRequestParts, Path, Query as Q, State};
use axum::http::request::Parts;
use axum::http::{HeaderMap, StatusCode};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum_extra::extract::CookieJar;
use axum_extra::extract::cookie::{Cookie, SameSite};
use futures_util::Stream;
use futures_util::future::BoxFuture;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use utoipa::{IntoParams, OpenApi, ToSchema};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use crate::app::*;
use crate::audit::{self, AuditFormat, AuditPage};
use crate::progress::{self, ListedAgent, ListedItem, Progress};
use ether_core::facts::Core;
use ether_core::people::{SESSION_COOKIE as COOKIE, SESSION_LIFE_MS};
use ether_core::spaces::SpaceError;
use ether_data::audit::AuditFilter;
use ether_data::model::{DEPLOYMENT, Obj, Query};
use ether_data::types::*;
use ether_data::util::{new_id, new_pair_code, now_ms, random_hex, sha256_hex};
use ether_sign_in::entra_sign_in::Entra;

pub(crate) type S = State<Arc<App>>;

use ether_api::setup::*;

// ---- Errors ----

/// The answer to a save with an old `version` (409 `changed`): the object
/// as it is now, so the form can show what changed.
#[derive(Serialize, Deserialize, ToSchema)]
pub struct ChangedError {
    /// `changed`.
    pub code: String,
    pub message: String,
    /// The current object, with its current `version`.
    #[schema(value_type = Object)]
    pub current: Value,
}

#[derive(Debug)]
pub struct Fail(StatusCode, String, String, Option<Value>);

impl Fail {
    pub(crate) fn new(status: StatusCode, code: &str, msg: impl Into<String>) -> Self {
        Fail(status, code.into(), msg.into(), None)
    }

    /// The status and the words, for a caller that is not HTTP (a tool).
    pub(crate) fn parts(self) -> (StatusCode, String) {
        (self.0, self.2)
    }

    /// The words, for a caller that shows only them.
    pub(crate) fn words(self) -> String {
        self.2
    }

    /// Whether this is the answer of [`changed`].
    pub(crate) fn is_changed(&self) -> bool {
        self.1 == "changed" && self.3.is_some()
    }
}

/// 409 `changed`, with the current object.
fn changed(current: Value) -> Fail {
    Fail(
        StatusCode::CONFLICT,
        "changed".into(),
        "This changed since you opened it.".into(),
        Some(current),
    )
}

/// The fields of `after` that differ from `before`, as a merge patch.
fn changed_fields<T: Serialize>(before: &T, after: &T) -> Value {
    let (b, a) = (
        serde_json::to_value(before).expect("objects serialize"),
        serde_json::to_value(after).expect("objects serialize"),
    );
    let mut patch = serde_json::Map::new();
    if let Some(a) = a.as_object() {
        for (k, v) in a {
            if k != "version" && b.get(k) != Some(v) {
                patch.insert(k.clone(), v.clone());
            }
        }
        // A field that the form cleared (an `Option` that is no longer
        // serialized) is cleared in the store too.
        for k in b.as_object().map(|b| b.keys()).into_iter().flatten() {
            if k != "version" && !a.contains_key(k) {
                patch.insert(k.clone(), Value::Null);
            }
        }
    }
    Value::Object(patch)
}

/// Saves an edit form: only the fields that the form changed, and the
/// object's `version` goes up. With `version` (what the form opened at), an
/// object that changed since is not saved: 409 `changed` with the current
/// object. Without one (an older client) the last write wins.
pub(crate) async fn save_edit<T: ether_data::model::Obj>(
    app: &Core,
    space: &str,
    before: &T,
    after: &T,
    version: Option<u64>,
) -> Result<T, Fail> {
    use ether_data::model::Cmd;
    let cmd = Cmd::Batch {
        cmds: vec![
            // An object that is not stored yet (its defaults) is stored first.
            Cmd::Ensure {
                kind: T::KIND.into(),
                id: before.id().into(),
                parent: before.parent().map(String::from),
                sort: before.sort(),
                data: serde_json::to_value(before).expect("objects serialize"),
            },
            Cmd::Edit {
                kind: T::KIND.into(),
                id: before.id().into(),
                patch: changed_fields(before, after),
                version,
            },
        ],
        effects: Vec::new(),
    };
    match app.spaces.write(space, cmd).await {
        Ok(v) => serde_json::from_value(v[1].clone()).map_err(|e| bad(e.to_string())),
        Err(SpaceError::Refused(w)) if w.contains(ether_data::model::CHANGED) => {
            let now = app
                .spaces
                .query(space, ether_data::model::get_q::<T>(before.id()))
                .await?;
            Err(changed(now))
        }
        Err(e) => Err(e.into()),
    }
}

pub(crate) fn bad(msg: impl Into<String>) -> Fail {
    Fail::new(StatusCode::BAD_REQUEST, "refused", msg)
}

pub(crate) fn not_found(what: &str) -> Fail {
    Fail::new(
        StatusCode::NOT_FOUND,
        "not_found",
        format!("no such {what}"),
    )
}

pub(crate) fn forbidden(msg: impl Into<String>) -> Fail {
    Fail::new(StatusCode::FORBIDDEN, "forbidden", msg)
}

/// The answer to a write in an archived project.
pub const ARCHIVED: &str =
    "this project is archived, so it is read-only: unarchive it to change it";

/// Refuses a write in an archived project (409, code `archived`).
pub(crate) fn writable(pr: &Project) -> Result<(), Fail> {
    if pr.archived.is_some() {
        return Err(Fail::new(StatusCode::CONFLICT, "archived", ARCHIVED));
    }
    Ok(())
}

/// Refuses a write in a thread of an archived project.
async fn writable_thread(app: &Core, project: Option<&str>) -> Result<(), Fail> {
    let Some(id) = project else {
        return Ok(());
    };
    let t = team(app).await?;
    if let Some(pr) = app.spaces.get::<Project>(&t, id).await? {
        writable(&pr)?;
    }
    Ok(())
}

impl From<SpaceError> for Fail {
    fn from(e: SpaceError) -> Self {
        match e {
            SpaceError::Refused(w) => bad(w),
            SpaceError::Unavailable(w) => {
                Fail::new(StatusCode::SERVICE_UNAVAILABLE, "unavailable", w)
            }
        }
    }
}

/// The `Retry-After` of a 503: no node can answer for a space now, for
/// example while a lease changes hands. A new request is routed again.
pub const RETRY_AFTER_SECS: u64 = 2;

impl IntoResponse for Fail {
    fn into_response(self) -> Response {
        let retry = (self.0 == StatusCode::SERVICE_UNAVAILABLE).then(|| {
            [(
                axum::http::header::RETRY_AFTER,
                RETRY_AFTER_SECS.to_string(),
            )]
        });
        if let Some(current) = self.3 {
            return (
                self.0,
                Json(ChangedError {
                    code: self.1,
                    message: self.2,
                    current,
                }),
            )
                .into_response();
        }
        (
            self.0,
            retry,
            Json(ApiError {
                code: self.1,
                message: self.2,
            }),
        )
            .into_response()
    }
}

pub(crate) type R<T> = Result<Json<T>, Fail>;

// ---- Sign-in ----

/// Who may ask: the check of the session of each request. A node makes one,
/// at its start, and each feature holds that one.
pub struct Gate {
    /// The same `Core` as the features have: a session ends on its clock.
    core: Arc<Core>,
    sign_in: SignIn,
}

/// How the people of a deployment sign in.
pub enum SignIn {
    /// A code or a provider that an owner set: a session renews by itself.
    Personal,
    /// Microsoft Entra: a session renews only while the person is in a group.
    Company(Arc<dyn Recheck>),
}

/// The deployment and its sign-in do not match, so no session may renew.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct WrongGate(&'static str);

impl Gate {
    /// The only way to make a gate. A company with no check of its groups
    /// would keep each person who left, so the node does not start with one.
    pub fn new(core: Arc<Core>, sign_in: SignIn) -> Result<Arc<Gate>, WrongGate> {
        match (core.company(), &sign_in) {
            (true, SignIn::Personal) => Err(WrongGate(
                "a company's deployment must check the groups of its people",
            )),
            (false, SignIn::Company(_)) => Err(WrongGate(
                "only a company's deployment checks the groups of its people",
            )),
            _ => Ok(Arc::new(Gate { core, sign_in })),
        }
    }
}

/// The state of a router whose handlers take [`Me`].
pub trait HasGate {
    /// The gate of the node, never a new one.
    fn gate(&self) -> &Gate;
}

impl<T: HasGate> HasGate for Arc<T> {
    fn gate(&self) -> &Gate {
        (**self).gate()
    }
}

/// Asks the sign-in of a company again, before a session renews.
pub trait Recheck: Send + Sync {
    /// The groups of `person`. An answer that is at most `fresh_ms` old is
    /// good enough. An error is the answer to the request, as it is.
    fn recheck<'a>(&'a self, person: &'a str, fresh_ms: u64)
    -> BoxFuture<'a, Result<Groups, Fail>>;
}

/// The proof of the person, on a request that came from another node: the
/// person's own session credential. [`Me`] checks it against the session
/// store. It has no `Debug`, so that no log can show it.
#[derive(Clone)]
pub struct ForwardedFor {
    proof: String,
}

impl ForwardedFor {
    /// Marks a request that came over the mesh. Only the leader's side of the
    /// forwarding calls it: from then on the cookie of `req` does not count.
    pub fn mark(req: &mut axum::extract::Request, proof: String) {
        req.extensions_mut().insert(ForwardedFor { proof });
    }
}

/// The signed-in person.
pub struct Me(pub Person);

impl<S: HasGate + Send + Sync> FromRequestParts<S> for Me {
    type Rejection = Fail;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Fail> {
        let app = state.gate();
        let unauth = || Fail::new(StatusCode::UNAUTHORIZED, "unauthorized", "sign in first");
        // A request that another node forwarded: it carries the person's own
        // session credential (the proof), in the mesh message, never in a
        // header. This node checks it against the session store, as for a
        // cookie; it never takes a person ID from the forwarding node.
        if let Some(f) = parts.extensions.get::<ForwardedFor>() {
            let Some(s) = checked_token(app, &f.proof).await? else {
                return Err(unauth());
            };
            return app
                .core
                .spaces
                .get::<Person>(DEPLOYMENT, &s.person)
                .await?
                .filter(|p| !p.removed)
                .map(Me)
                .ok_or_else(unauth);
        }
        let jar = CookieJar::from_headers(&parts.headers);
        signed_in(app, &jar).await?.map(Me).ok_or_else(unauth)
    }
}

/// The session credential of the cookie, as it is: the proof that a
/// follower forwards with a whole request. Never log it or store it.
pub(crate) fn session_token(jar: &CookieJar) -> Option<String> {
    jar.get(COOKIE).map(|c| c.value().to_string())
}

/// The ID of the session that asks: of the proof of a forwarded request, else
/// of the cookie. For a stream that ends with its session, see
/// [`session_over`].
pub(crate) fn session_id(jar: &CookieJar, forwarded: Option<&ForwardedFor>) -> String {
    let token = match forwarded {
        Some(f) => Some(f.proof.clone()),
        None => session_token(jar),
    };
    sha256_hex(&token.unwrap_or_default())
}

/// The person of the session cookie, if it is valid.
async fn signed_in(app: &Gate, jar: &CookieJar) -> Result<Option<Person>, Fail> {
    Ok(session_of(app, jar).await?.map(|(_, p)| p))
}

/// The session of the cookie and its person, if it is valid. A session in
/// use renews: at most once a day it gets a new `last_used` and expires 30
/// days after it, so only a session idle for 30 days expires.
pub(crate) async fn session_of(
    app: &Gate,
    jar: &CookieJar,
) -> Result<Option<(Session, Person)>, Fail> {
    let Some(s) = checked_session(app, jar).await? else {
        return Ok(None);
    };
    let Some(person) = app.core.spaces.get::<Person>(DEPLOYMENT, &s.person).await? else {
        return Ok(None);
    };
    // A session that a removal did not reach yet.
    if person.removed {
        return Ok(None);
    }
    Ok(Some((s, person)))
}

/// The session of the cookie if it is valid (not expired), renewed when it
/// is due. One read of the store (and a write once a day).
async fn checked_session(app: &Gate, jar: &CookieJar) -> Result<Option<Session>, Fail> {
    match session_token(jar) {
        Some(token) => checked_token(app, &token).await,
        None => Ok(None),
    }
}

/// The session of a session credential, if it is valid; see
/// [`checked_session`].
async fn checked_token(app: &Gate, token: &str) -> Result<Option<Session>, Fail> {
    if token.is_empty() {
        return Ok(None);
    }
    let Some(mut s) = app
        .core
        .spaces
        .get::<Session>(DEPLOYMENT, &sha256_hex(token))
        .await?
    else {
        return Ok(None);
    };
    let now = app.core.now();
    if s.expires <= now {
        return Ok(None);
    }
    if now.saturating_sub(s.last_used) >= SESSION_RENEW_MS {
        // Entra: the groups are checked again before the session renews. A
        // person in neither group, or who must sign in again at Microsoft, is
        // signed out of this session; the next sign-in reads them again.
        let groups = match &app.sign_in {
            SignIn::Company(groups) => groups.recheck(&s.person, RECHECK_FRESH_MS).await?,
            SignIn::Personal => Groups::In,
        };
        if groups == Groups::LastKnown {
            // Entra gives no answer now: the session goes on, does not renew,
            // and asks again in a while.
            let patch = json!({ "last_used": now - SESSION_RENEW_MS + RECHECK_RETRY_MS });
            let later = ether_data::model::Cmd::Touch {
                kind: "session".into(),
                id: s.id.clone(),
                parent: Some(s.person.clone()),
                patch,
            };
            return match app.core.spaces.write(DEPLOYMENT, later).await {
                Ok(_) => Ok(Some(s)),
                // Signed out in the meantime.
                Err(SpaceError::Refused(_)) => Ok(None),
                Err(e) => Err(e.into()),
            };
        }
        if groups != Groups::In {
            match app
                .core
                .spaces
                .write(
                    DEPLOYMENT,
                    ether_data::model::Cmd::Delete {
                        kind: "session".into(),
                        id: s.id.clone(),
                    },
                )
                .await
            {
                Ok(_) | Err(SpaceError::Refused(_)) => return Ok(None),
                Err(e) => return Err(e.into()),
            }
        }
        s.last_used = now;
        s.expires = now + SESSION_LIFE_MS;
        let renew = ether_data::model::Cmd::Touch {
            kind: "session".into(),
            id: s.id.clone(),
            // Sessions from before renewal have no parent: this adds it, so
            // they are in the person's device list.
            parent: Some(s.person.clone()),
            patch: json!({"last_used": s.last_used, "expires": s.expires}),
        };
        match app.core.spaces.write(DEPLOYMENT, renew).await {
            Ok(_) => {}
            // Signed out in the meantime.
            Err(SpaceError::Refused(_)) => return Ok(None),
            Err(e) => return Err(e.into()),
        }
    }
    Ok(Some(s))
}

/// Makes a session for a person and puts its cookie into the jar. `label`
/// names the device: see [`device_label`].
async fn new_session(
    app: &Core,
    person: &str,
    label: String,
    jar: CookieJar,
) -> Result<CookieJar, Fail> {
    if app
        .spaces
        .get::<Person>(DEPLOYMENT, person)
        .await?
        .is_some_and(|p| p.removed)
    {
        return Err(forbidden(REMOVED));
    }
    let token = app.new_session(person, label).await?;
    // The node decides when a session ends (30 days after its last use), so
    // the cookie lives as long as browsers allow.
    let c = Cookie::build((COOKIE, token))
        .path("/")
        .http_only(true)
        .secure(app.base_url.starts_with("https://"))
        .same_site(SameSite::Lax)
        .max_age(time_days(400));
    Ok(jar.add(c))
}

/// The device label of a request, from its `User-Agent` header.
fn label_of(headers: &HeaderMap) -> String {
    device_label(
        headers
            .get(axum::http::header::USER_AGENT)
            .and_then(|v| v.to_str().ok())
            .unwrap_or(""),
    )
}

fn time_days(d: i64) -> time::Duration {
    time::Duration::days(d)
}

#[utoipa::path(get, path = "/version", tag = "node", responses((status = 200, body = VersionInfo)))]
async fn version(State(app): S) -> Json<VersionInfo> {
    Json(VersionInfo {
        version: app.version.into(),
        node: app.node_id.clone(),
        node_name: app.node_name.clone(),
    })
}

#[derive(Serialize, ToSchema)]
pub struct SetupState {
    /// Someone claimed this Ether. Always true with Entra sign-in: the
    /// deployment's Entra groups own it, and nobody claims it with a code.
    pub claimed: bool,
    /// People sign in with Microsoft Entra ID, set by the deployment: the
    /// admin group's members are owners, the users group's members are
    /// members, and claim codes and invites are off.
    pub entra: bool,
    pub mode: Option<Mode>,
    pub has_model: bool,
    pub has_git: bool,
    pub has_project: bool,
    pub checklist_done: bool,
    /// The colors of the logo, also for the page before the sign-in.
    pub logo: Option<LogoColors>,
}

#[utoipa::path(get, path = "/setup", tag = "setup", responses((status = 200, body = SetupState)))]
async fn setup_state(State(app): S) -> R<SetupState> {
    let d = app.deployment().await?;
    // In a team, projects act as agents, and an agent cannot use a personal
    // login: only a shared model counts. Just me: a personal login counts.
    let team = d.as_ref().and_then(|d| d.mode) == Some(Mode::Team);
    let has_model = app
        .spaces
        .list::<Backend>(DEPLOYMENT, None)
        .await?
        .iter()
        .any(|b| !team || !b.is_personal());
    // A GitHub App that is on no account yet connects nothing.
    let has_git = app
        .spaces
        .list::<GitConn>(DEPLOYMENT, None)
        .await?
        .iter()
        .any(|c| c.auth != GitAuth::App || c.owners.as_ref().is_none_or(|o| !o.is_empty()));
    let has_project = match &d {
        Some(d) => !app
            .spaces
            .list::<Project>(&d.team_space, None)
            .await?
            .is_empty(),
        None => false,
    };
    Ok(Json(SetupState {
        claimed: d.is_some() || app.entra.is_some(),
        entra: app.entra.is_some(),
        mode: d.as_ref().and_then(|d| d.mode),
        has_model,
        has_git,
        has_project,
        checklist_done: d.as_ref().is_some_and(|d| d.checklist_done),
        logo: d.and_then(|d| d.logo),
    }))
}

#[derive(Deserialize, ToSchema)]
pub struct ClaimBody {
    pub code: String,
    /// The name of a new person (first claim or invite); an owner code on a
    /// claimed deployment ignores it (see `POST /claim/check`).
    #[serde(default)]
    pub name: String,
    pub email: Option<String>,
}

/// Uses a one-time code from `ether setup` (the first owner) or from an
/// invite (a team member), and signs in.
#[utoipa::path(post, path = "/claim", tag = "setup", request_body = ClaimBody,
    responses((status = 200, body = Person), (status = 400, body = ApiError)))]
async fn claim(
    State(app): S,
    jar: CookieJar,
    headers: HeaderMap,
    Json(b): Json<ClaimBody>,
) -> Result<(CookieJar, Json<Person>), Fail> {
    if app.entra.is_some() {
        return Err(bad(ether_sign_in::entra_sign_in::CLAIM_OFF));
    }
    let name = b.name.trim();
    let code = b.code.trim().to_uppercase();
    let hash = sha256_hex(&code);
    let owner_code = app
        .spaces
        .get::<Claim>(DEPLOYMENT, &hash)
        .await?
        .is_some_and(|c| c.owner);
    // The name is for a new person only: an owner code on a claimed
    // deployment signs the existing owner in.
    let returning = owner_code && app.deployment().await?.is_some();
    if name.is_empty() && !returning {
        return Err(bad("enter your name"));
    }
    app.spaces
        .write(
            DEPLOYMENT,
            ether_data::model::Cmd::UseClaim {
                code_hash: hash,
                now: now_ms(),
            },
        )
        .await?;
    let person = admit(&app, owner_code, name, b.email).await?;
    let jar = new_session(&app, &person.id, label_of(&headers), jar).await?;
    Ok((jar, Json(person)))
}

#[derive(Deserialize, ToSchema)]
pub struct ClaimCheckBody {
    pub code: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ClaimKind {
    /// The first claim: it makes the owner and the deployment.
    NewOwner,
    /// An owner code on a claimed deployment: it signs the owner in again.
    OwnerSignIn,
    /// An invite: it makes a member.
    Invite,
}

#[derive(Serialize, ToSchema)]
pub struct ClaimCheck {
    pub kind: ClaimKind,
}

/// What a claim code does, without using it, so the sign-in form asks for a
/// name only when the code makes a new person. Only a valid, unused code that
/// has not expired gets an answer; any other code gets the same refusal as
/// `POST /claim`.
#[utoipa::path(post, path = "/claim/check", tag = "setup", request_body = ClaimCheckBody,
    responses((status = 200, body = ClaimCheck), (status = 400, body = ApiError)))]
async fn claim_check(State(app): S, Json(b): Json<ClaimCheckBody>) -> R<ClaimCheck> {
    if app.entra.is_some() {
        return Err(bad(ether_sign_in::entra_sign_in::CLAIM_OFF));
    }
    let hash = sha256_hex(&b.code.trim().to_uppercase());
    let Some(c) = app.spaces.get::<Claim>(DEPLOYMENT, &hash).await? else {
        return Err(bad("this code is not valid"));
    };
    if c.used {
        return Err(bad("this code was used"));
    }
    if c.expires <= now_ms() {
        return Err(bad(
            "this code expired: run `ether setup` again for a new one",
        ));
    }
    let kind = match (c.owner, app.deployment().await?.is_some()) {
        (true, true) => ClaimKind::OwnerSignIn,
        (true, false) => ClaimKind::NewOwner,
        (false, _) => ClaimKind::Invite,
    };
    Ok(Json(ClaimCheck { kind }))
}

/// The person that a used claim code stands for. An owner code signs the
/// owner in again (a new browser), or makes the first owner and the
/// deployment; an invite makes a member.
async fn admit(
    app: &Core,
    owner_code: bool,
    name: &str,
    email: Option<String>,
) -> Result<Person, Fail> {
    let first = app.deployment().await?.is_none();
    if owner_code && !first {
        let people = app.spaces.list::<Person>(DEPLOYMENT, None).await?;
        if let Some(o) = people
            .into_iter()
            .filter(|p| p.owner && !p.removed)
            .min_by_key(|p| p.created)
        {
            return Ok(o);
        }
    }
    Ok(app.new_person(first, name, email).await?)
}

#[utoipa::path(post, path = "/sign-out", tag = "setup", responses((status = 204)))]
async fn sign_out(State(app): S, jar: CookieJar) -> Result<(CookieJar, StatusCode), Fail> {
    if let Some(c) = jar.get(COOKIE) {
        let id = sha256_hex(c.value());
        app.spaces
            .write(
                DEPLOYMENT,
                ether_data::model::Cmd::Delete {
                    kind: "session".into(),
                    id,
                },
            )
            .await?;
    }
    Ok((jar.remove(Cookie::from(COOKIE)), StatusCode::NO_CONTENT))
}

#[utoipa::path(get, path = "/me", tag = "setup", responses((status = 200, body = MeInfo), (status = 401, body = ApiError)))]
async fn me(State(app): S, Me(p): Me) -> R<MeInfo> {
    let d = app
        .deployment()
        .await?
        .ok_or_else(|| not_found("deployment"))?;
    let spaces = app.spaces_of(&p).await?;
    let oidc_linked = !app
        .spaces
        .list::<OidcLink>(DEPLOYMENT, Some(&p.id))
        .await?
        .is_empty();
    let microsoft = match &app.entra {
        Some(e) => {
            let acct = crate::identity::account(&app, &p).await?;
            Some(MicrosoftInfo {
                keeps_accounts: e.keeps_refresh_tokens(),
                connected: acct.is_some(),
                account: acct.and_then(|a| a.account),
                agent_id: e.agent_id.is_some(),
            })
        }
        None => None,
    };
    Ok(Json(MeInfo {
        person: p,
        deployment: d,
        spaces,
        oidc_linked,
        microsoft,
        store_unsaved_ms: app.spaces.health().unsaved_ms(now_ms()),
    }))
}

/// Disconnects the person's Microsoft account: Ether forgets its token, and
/// their personal runs no longer reach Azure DevOps until they sign in
/// again.
#[utoipa::path(delete, path = "/me/microsoft", tag = "setup",
    responses((status = 204, description = "Forgotten")))]
async fn forget_microsoft(State(app): S, Me(p): Me) -> Result<StatusCode, Fail> {
    crate::identity::forget_all(&app, &p).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize, ToSchema)]
pub struct MePatch {
    pub name: Option<String>,
    /// An empty string removes the email.
    pub email: Option<String>,
    /// Hide (or show again) the nudge to add cloud storage.
    pub storage_nudge_dismissed: Option<bool>,
    /// The Assistant may start helpers: second agents, each with one task
    /// and its own sandbox.
    pub helpers: Option<bool>,
    /// The theme of the web client: `system`, `light` or `dark`.
    pub theme: Option<Theme>,
    /// The `version` of the object when the form opened. If it changed
    /// since, nothing is saved: 409 `changed` with the current object. Leave
    /// it out to save anyway (the last write wins).
    pub version: Option<u64>,
}

/// Changes the signed-in person's own name, email or settings.
#[utoipa::path(patch, path = "/me", tag = "setup", request_body = MePatch,
    responses((status = 200, body = Person), (status = 400, body = ApiError), (status = 409, body = ChangedError)))]
async fn patch_me(State(app): S, Me(mut p): Me, Json(b): Json<MePatch>) -> R<Person> {
    let before = p.clone();
    if let Some(n) = b.name {
        let n = n.trim();
        if n.is_empty() {
            return Err(bad("enter your name"));
        }
        p.name = n.into();
    }
    if let Some(e) = b.email {
        let e = e.trim();
        p.email = (!e.is_empty()).then(|| e.to_string());
    }
    if let Some(d) = b.storage_nudge_dismissed {
        p.storage_nudge_dismissed = d;
    }
    if let Some(h) = b.helpers {
        p.helpers = h;
    }
    if let Some(t) = b.theme {
        p.theme = t;
    }
    Ok(Json(
        save_edit(&app, DEPLOYMENT, &before, &p, b.version).await?,
    ))
}

/// The nodes that the person opted in to hold their personal space, as a
/// list: none yet (a person from before the opt-in) counts as the node that
/// leads the space now.
async fn space_nodes_of(app: &Core, p: &Person) -> Vec<String> {
    match &p.space_nodes {
        Some(list) => list.clone(),
        None => app
            .spaces
            .leader_or_observed(&p.space)
            .await
            .into_iter()
            .collect(),
    }
}

/// Opts a node in to hold the signed-in person's personal space: it may
/// lead or follow it (if its certificate allows the space too).
#[utoipa::path(put, path = "/me/space-nodes/{node}", tag = "setup", params(("node" = String, Path)),
    responses((status = 200, body = Person), (status = 404, body = ApiError)))]
async fn add_space_node(State(app): S, Me(p): Me, Path(node): Path<String>) -> R<Person> {
    let known = node == app.node_id
        || app
            .spaces
            .mesh()
            .peers()
            .iter()
            .any(|x| x.id.to_string() == node);
    if !known {
        return Err(not_found("node"));
    }
    let mut list = space_nodes_of(&app, &p).await;
    if !list.contains(&node) {
        list.push(node);
    }
    set_space_nodes(&app, p, list).await
}

/// Takes a node's opt-in back: it no longer leads or follows the signed-in
/// person's personal space. The last node stays.
#[utoipa::path(delete, path = "/me/space-nodes/{node}", tag = "setup", params(("node" = String, Path)),
    responses((status = 200, body = Person), (status = 400, body = ApiError)))]
async fn remove_space_node(State(app): S, Me(p): Me, Path(node): Path<String>) -> R<Person> {
    let mut list = space_nodes_of(&app, &p).await;
    if !list.contains(&node) {
        return Ok(Json(p));
    }
    list.retain(|n| *n != node);
    if list.is_empty() {
        return Err(bad(
            "your personal space needs at least one node: opt another node in first",
        ));
    }
    set_space_nodes(&app, p, list).await
}

async fn set_space_nodes(app: &App, mut p: Person, list: Vec<String>) -> R<Person> {
    if app.entra.is_some() {
        return Err(bad(
            "this deployment's servers hold everyone's personal space: there is nothing to choose",
        ));
    }
    app.spaces
        .patch::<Person>(DEPLOYMENT, &p.id, json!({ "space_nodes": list }))
        .await?;
    // The next request for the space finds it here, if this node may hold it.
    if list.contains(&app.node_id) {
        app.spaces.wanted(&p.space).await;
    }
    p.space_nodes = Some(list);
    Ok(Json(p))
}

#[derive(Deserialize, ToSchema)]
pub struct DeploymentPatch {
    pub mode: Option<Mode>,
    pub checklist_done: Option<bool>,
    pub name: Option<String>,
    /// The colors of the logo, each as `#rrggbb`. Two empty texts put
    /// Ether's own colors back.
    pub logo: Option<LogoColors>,
    /// The most that a project may set for its sandboxes. Runs that start
    /// later keep to it, also in projects with a higher value.
    pub sandbox_limits: Option<ether_data::sandbox_settings::SandboxLimits>,
    /// The most helpers that may work at the same time for one thread, 0 to
    /// 3. With 0, no agent starts one, also in projects that allow them.
    pub helpers_max: Option<u32>,
    /// The `version` of the object when the form opened. If it changed
    /// since, nothing is saved: 409 `changed` with the current object. Leave
    /// it out to save anyway (the last write wins).
    pub version: Option<u64>,
}

#[utoipa::path(patch, path = "/deployment", tag = "setup", request_body = DeploymentPatch,
    responses((status = 200, body = Deployment), (status = 409, body = ChangedError)))]
async fn patch_deployment(
    State(app): S,
    Me(p): Me,
    Json(b): Json<DeploymentPatch>,
) -> R<Deployment> {
    if !p.owner {
        return Err(forbidden("only an owner can change the deployment"));
    }
    let before = app
        .deployment()
        .await?
        .ok_or_else(|| not_found("deployment"))?;
    let mut d = before.clone();
    if let Some(m) = b.mode {
        d.mode = Some(m);
    }
    if let Some(c) = b.checklist_done {
        d.checklist_done = c;
    }
    if let Some(n) = b.name {
        d.name = n;
    }
    if let Some(l) = b.logo {
        d.logo = if l.background.is_empty() && l.mark.is_empty() {
            None
        } else {
            let color = |c: &str| {
                crate::logo::hex(c).ok_or_else(|| bad("a color of the logo is like #1a2b3c"))
            };
            Some(LogoColors {
                background: color(&l.background)?,
                mark: color(&l.mark)?,
            })
        };
    }
    if let Some(l) = b.sandbox_limits {
        l.check().map_err(bad)?;
        d.sandbox_limits = l;
    }
    if let Some(n) = b.helpers_max {
        if n > ether_data::parts::MOST {
            return Err(bad("at most 3 helpers can work at the same time"));
        }
        d.helpers_max = n;
    }
    Ok(Json(
        save_edit(&app, DEPLOYMENT, &before, &d, b.version).await?,
    ))
}

#[derive(Serialize, ToSchema)]
pub struct Invite {
    pub code: String,
    pub link: String,
    pub expires: u64,
}

/// Makes a one-time invite for a team member (10 minutes).
#[utoipa::path(post, path = "/invites", tag = "setup", responses((status = 200, body = Invite)))]
async fn invite(State(app): S, Me(p): Me) -> R<Invite> {
    if !p.owner {
        return Err(forbidden("only an owner can invite people"));
    }
    if app.entra.is_some() {
        return Err(bad(ether_sign_in::entra_sign_in::CLAIM_OFF));
    }
    let (code, link) = app.new_claim(false).await?;
    Ok(Json(Invite {
        code,
        link,
        expires: now_ms() + CLAIM_LIFE_MS,
    }))
}

#[utoipa::path(get, path = "/people", tag = "setup", responses((status = 200, body = Vec<Person>)))]
async fn people(State(app): S, _me: Me) -> R<Vec<Person>> {
    Ok(Json(app.spaces.list::<Person>(DEPLOYMENT, None).await?))
}

/// Why a removed person cannot sign in.
const REMOVED: &str = "an owner removed you from this Ether: ask an owner to let you back in";

impl From<crate::offboard::No> for Fail {
    fn from(n: crate::offboard::No) -> Self {
        use crate::offboard::No;
        match n {
            No::NotOwner => forbidden("only an owner can remove people"),
            No::Yourself => bad("you cannot remove yourself: another owner does it"),
            No::LastOwner => bad(
                "this person is the last owner, and an Ether keeps at least one: make another person an owner first",
            ),
            No::NotFound => not_found("person"),
            No::Space(e) => e.into(),
        }
    }
}

/// What the removal of a person would do now (owners only), for the dialog
/// before it.
#[utoipa::path(get, path = "/people/{id}/removal", tag = "setup",
    params(("id" = String, Path, description = "The person's ID")),
    responses((status = 200, body = crate::offboard::RemovalPlan), (status = 403, body = ApiError), (status = 404, body = ApiError)))]
async fn removal_plan(
    State(app): S,
    Me(me): Me,
    Path(id): Path<String>,
) -> R<crate::offboard::RemovalPlan> {
    if !me.owner {
        return Err(forbidden("only an owner can remove people"));
    }
    Ok(Json(crate::offboard::plan(&app, &id).await?))
}

/// Removes a person in one step (owners only). All their sessions and
/// waiting sign-ins end, their work stops, they leave every project, and
/// Ether deletes their own models, Git accounts and Microsoft account with
/// the secrets. They cannot sign in, whatever their Entra groups say, until
/// an owner lets them back in. What they made stays, with their name.
/// `cleared` in the answer says that nothing is left to do; without it Ether
/// goes on by itself. The same call again is safe.
#[utoipa::path(delete, path = "/people/{id}/access", tag = "setup",
    params(("id" = String, Path, description = "The person's ID")),
    responses((status = 200, body = Person), (status = 400, body = ApiError), (status = 403, body = ApiError), (status = 404, body = ApiError)))]
async fn remove_person(State(app): S, Me(me): Me, Path(id): Path<String>) -> R<Person> {
    Ok(Json(crate::offboard::remove(&app, &me, &id).await?))
}

/// Lets a removed person back in (owners only): they can sign in again. With
/// Entra sign-in their groups still decide. Memberships and accounts do not
/// come back.
#[utoipa::path(put, path = "/people/{id}/access", tag = "setup",
    params(("id" = String, Path, description = "The person's ID")),
    responses((status = 200, body = Person), (status = 403, body = ApiError), (status = 404, body = ApiError)))]
async fn restore_person(State(app): S, Me(me): Me, Path(id): Path<String>) -> R<Person> {
    if !me.owner {
        return Err(forbidden("only an owner can let people back in"));
    }
    Ok(Json(crate::offboard::restore(&app, &id).await?))
}

// ---- Your devices ----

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
    for s in app.spaces.list::<Session>(DEPLOYMENT, Some(person)).await? {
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
            ether_data::model::Cmd::Delete {
                kind: "session".into(),
                id: id.into(),
            },
        )
        .await?;
    Ok(())
}

/// The signed-in person and the session of this request.
pub(crate) async fn me_and_session(app: &Gate, jar: &CookieJar) -> Result<(Session, Person), Fail> {
    session_of(app, jar)
        .await?
        .ok_or_else(|| Fail::new(StatusCode::UNAUTHORIZED, "unauthorized", "sign in first"))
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
    Me(p): Me,
    Path(id): Path<String>,
    Json(b): Json<DevicePatch>,
) -> Result<StatusCode, Fail> {
    own_session(&app, &p, &id).await?;
    let name = b.name.trim();
    let name: Option<String> = (!name.is_empty()).then(|| name.chars().take(60).collect());
    app.spaces
        .write(
            DEPLOYMENT,
            ether_data::model::Cmd::Touch {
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
        jar.remove(Cookie::build(COOKIE).path("/"))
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

// ---- Device pairing ----
//
// A new device asks the node for a pairing request and shows its short code
// and a QR code of the approval link. Every signed-in device sees the
// request; a signed-in person who sees the same code on both screens
// approves it, and the new device is signed in as that person. The new
// device holds a secret in an HttpOnly cookie: only it can pick up the
// session. See "Sign in on a new device" in docs/v1-progress.md for the
// threat model.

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
            ether_data::model::Cmd::Delete {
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
    if app.entra.is_some() {
        return Err(bad(ether_sign_in::entra_sign_in::PAIR_OFF));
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
    for p in app.spaces.list::<Pairing>(DEPLOYMENT, None).await? {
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
            ether_data::model::Cmd::UsePairing {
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
async fn pairings(State(app): S, Me(p): Me) -> R<Vec<PairRequest>> {
    let now = app.now();
    let mut out: Vec<PairRequest> = app
        .spaces
        .list::<Pairing>(DEPLOYMENT, None)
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
async fn get_pairing(State(app): S, Me(p): Me, Path(id): Path<String>) -> R<PairRequest> {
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
    Me(p): Me,
    Path(id): Path<String>,
    Json(b): Json<PairAnswer>,
) -> R<PairRequest> {
    if app.entra.is_some() {
        return Err(bad(ether_sign_in::entra_sign_in::PAIR_OFF));
    }
    let x = app
        .spaces
        .write(
            DEPLOYMENT,
            ether_data::model::Cmd::DecidePairing {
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

// ---- OIDC sign-in ----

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
    if let Some(e) = &app.entra {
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
async fn set_oidc(State(app): S, Me(p): Me, Json(b): Json<OidcSettings>) -> R<OidcInfo> {
    if !p.owner {
        return Err(forbidden("only an owner can set the sign-in provider"));
    }
    if app.entra.is_some() {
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
                    ether_data::model::Cmd::Delete {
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
async fn delete_oidc(State(app): S, Me(p): Me) -> Result<StatusCode, Fail> {
    if !p.owner {
        return Err(forbidden("only an owner can remove the sign-in provider"));
    }
    if app.entra.is_some() {
        return Err(bad(OIDC_FIXED));
    }
    for kind in ["oidc", "secret"] {
        app.spaces
            .write(
                DEPLOYMENT,
                ether_data::model::Cmd::Delete {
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

async fn sign_in_provider(app: &App) -> Result<SignInProvider, String> {
    if let Some(e) = &app.entra {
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
    app: &App,
    p: &SignInProvider,
) -> Result<ether_sign_in::oidc::ClientAuth, String> {
    use ether_sign_in::oidc::ClientAuth;
    if let Some(e) = &app.entra {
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
        .list::<OidcLogin>(DEPLOYMENT, None)
        .await?
        .into_iter()
        .filter(|l| l.expires <= now)
        .map(|l| ether_data::model::Cmd::Delete {
            kind: "oidclogin".into(),
            id: l.id,
        })
        .collect();
    if cmds.is_empty() {
        return Ok(());
    }
    let effects = Vec::new();
    app.spaces
        .write(DEPLOYMENT, ether_data::model::Cmd::Batch { cmds, effects })
        .await
        .map(|_| ())
}

/// Saves a new sign-in and returns its `state` and the provider URL.
async fn start_login(app: &App, jar: &CookieJar, q: OidcStart) -> Result<(String, String), String> {
    let p = sign_in_provider(app).await?;
    let link_person = if q.link {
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
            if app.entra.is_some() {
                return Err(ether_sign_in::entra_sign_in::CLAIM_OFF.into());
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
    let scope = match &app.entra {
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
async fn finish_login(app: &App, jar: &CookieJar, q: OidcCallback) -> Result<String, String> {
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
            ether_data::model::Cmd::UseOnce {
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

    if let Some(entra) = &app.entra {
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
                ether_data::model::Cmd::UseClaim {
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

/// Why a person in neither Entra group is refused.
const NOT_IN_GROUPS: &str = "your Microsoft Entra account is in neither of this Ether's groups: ask an admin to add you to its users group";

/// Why a token with too many groups is refused.
const TOO_MANY_GROUPS: &str = "your account is in more groups than the sign-in token can list: an admin sets the groups claim of Ether's app registration to the groups assigned to the application (deploy/azure/entra-setup.sh --groups-claim ApplicationGroup)";

/// An Entra sign-in: the groups (from the token; from Graph when the token
/// has no list and the deployment turned Graph on) make the person an owner
/// or a member, or refuse them.
/// A new account in a group gets a new person, with no invite.
async fn entra_login(
    app: &Core,
    entra: &ether_sign_in::entra_sign_in::Entra,
    d: &ether_sign_in::oidc::Discovery,
    claims: &ether_sign_in::oidc::IdClaims,
    link_person: Option<String>,
    refresh_token: Option<&str>,
) -> Result<String, String> {
    use ether_sign_in::entra_sign_in::role_of;
    let fail = |e: SpaceError| Fail::from(e).words();
    let groups = match &claims.groups {
        Some(g) if !claims.groups_overage() => g.clone(),
        _ if !entra.cfg.graph_groups => {
            if claims.groups_overage() {
                return Err(TOO_MANY_GROUPS.into());
            }
            // None of the groups that the app registration sends.
            Vec::new()
        }
        _ => {
            // No list in the token: more groups than fit (the overage
            // claim), or none of the groups that the app registration
            // sends. Graph has the answer.
            let oid = claims.oid.as_deref().ok_or(
                "the Entra token has no oid claim: the sign-in must ask for the profile scope",
            )?;
            match entra.member_groups(&d.token_endpoint, oid).await {
                Ok(g) => g,
                Err(e) if claims.groups_overage() => {
                    return Err(format!(
                        "your account is in more groups than the sign-in token can list, and {}",
                        e.words()
                    ));
                }
                Err(e) => return Err(format!("{NOT_IN_GROUPS} ({})", e.words())),
            }
        }
    };
    let role = role_of(&entra.cfg, &groups).ok_or(NOT_IN_GROUPS)?;
    let link_id = ether_sign_in::oidc::link_id(&claims.iss, &claims.sub);
    let link = app
        .spaces
        .get::<OidcLink>(DEPLOYMENT, &link_id)
        .await
        .map_err(fail)?;
    let person = match (&link, link_person) {
        (Some(l), Some(p)) if l.person != p => {
            return Err("this account is linked to another person".into());
        }
        (Some(l), _) => app
            .spaces
            .get::<Person>(DEPLOYMENT, &l.person)
            .await
            .map_err(fail)?
            .ok_or("the person of this account is gone")?,
        (None, Some(p)) => app
            .spaces
            .get::<Person>(DEPLOYMENT, &p)
            .await
            .map_err(fail)?
            .ok_or("you were signed out: sign in again")?,
        (None, None) => app
            .new_person(
                role == ether_sign_in::entra_sign_in::Role::Owner,
                &claims.display_name(),
                claims.email_guess(),
            )
            .await
            .map_err(|e| Fail::from(e).words())?,
    };
    if person.removed {
        return Err(REMOVED.into());
    }
    set_role(app, &person, role).await.map_err(fail)?;
    if link.as_ref().map(|l| l.object_id.as_deref()) != Some(claims.oid.as_deref()) {
        link_subject(
            app,
            &person.id,
            &claims.iss,
            &claims.sub,
            claims.oid.clone(),
        )
        .await
        .map_err(fail)?;
    }
    checked_now(app, &link_id, &person.id).await.map_err(fail)?;
    // The person's Microsoft account, for their delegated Azure DevOps
    // calls and for the next checks of their groups: the refresh token,
    // sealed, in the deployment space. A sign-in still works without it;
    // Settings then says to connect again.
    if let Some(rt) = refresh_token
        && entra.keeps_refresh_tokens()
        && let Err(e) =
            crate::identity::store(app, entra, &person, rt, claims.preferred_username.clone()).await
    {
        eprintln!(
            "the Microsoft account of {} is not kept: {}",
            person.id,
            Fail::from(e).words()
        );
    }
    Ok(person.id)
}

/// Makes a person an owner or a member, as their Entra groups say.
async fn set_role(
    app: &Core,
    person: &Person,
    role: ether_sign_in::entra_sign_in::Role,
) -> Result<(), SpaceError> {
    let owner = role == ether_sign_in::entra_sign_in::Role::Owner;
    if person.owner == owner && !person.inactive {
        return Ok(());
    }
    app.spaces
        .write(
            DEPLOYMENT,
            ether_data::model::Cmd::Touch {
                kind: "person".into(),
                id: person.id.clone(),
                parent: None,
                patch: json!({ "owner": owner, "inactive": false }),
            },
        )
        .await
        .map(|_| ())
}

/// The groups of a company, for its [`Gate`]. It has the `Entra` of the node:
/// a second one would redeem the same refresh token at the same time.
pub(crate) struct EntraGroups {
    pub core: Arc<Core>,
    pub entra: Arc<Entra>,
}

impl Recheck for EntraGroups {
    fn recheck<'a>(
        &'a self,
        person: &'a str,
        fresh_ms: u64,
    ) -> BoxFuture<'a, Result<Groups, Fail>> {
        Box::pin(entra_recheck(&self.core, &self.entra, person, fresh_ms))
    }
}

/// What the groups of a company say of a person now.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Groups {
    /// In a group.
    In,
    /// In neither group, or no longer let in by Entra or an owner.
    Out,
    /// No answer now, and the last one is not too old: it counts.
    LastKnown,
    /// No Entra account, the person must sign in again, or no answer for
    /// too long.
    Unknown,
}

/// A session renewal takes an answer of Entra that is at most this old: the
/// other requests of the same page, or another device.
const RECHECK_FRESH_MS: u64 = 10 * 60 * 1000;
/// A session asks again after this time when Entra gave no answer.
const RECHECK_RETRY_MS: u64 = 15 * 60 * 1000;
/// For this time after no answer, other sessions do not ask.
const RECHECK_OUTAGE_MS: u64 = 60 * 1000;

/// Records that Entra said now which groups the person is in.
async fn checked_now(app: &Core, link: &str, person: &str) -> Result<(), SpaceError> {
    app.spaces
        .write(
            DEPLOYMENT,
            ether_data::model::Cmd::Touch {
                kind: "oidclink".into(),
                id: link.into(),
                parent: Some(person.into()),
                patch: json!({ "checked": app.now() }),
            },
        )
        .await
        .map(|_| ())
}

/// Whether a schedule or a trigger, which starts work with no session, may
/// start work for a person.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MayStart {
    Yes,
    /// The person is in neither Entra group any more.
    No,
    /// Ether could not check the person for too long: they sign in again.
    SignIn,
}

/// Checks the person's Entra groups before a schedule or a trigger starts
/// work for them.
pub async fn may_start(app: &App, person: &str) -> MayStart {
    let Some(e) = &app.entra else {
        return MayStart::Yes;
    };
    match entra_recheck(app, e, person, 0).await {
        Ok(Groups::In | Groups::LastKnown) => MayStart::Yes,
        Ok(Groups::Out) => MayStart::No,
        // The person signed in a short time ago, but must do it again.
        Ok(Groups::Unknown) | Err(_) => match entra_link(app, e, person).await {
            Ok(Some(l)) if in_grace(app, &l) => MayStart::Yes,
            _ => MayStart::SignIn,
        },
    }
}

/// The person's link to their Entra account.
async fn entra_link(
    app: &Core,
    entra: &ether_sign_in::entra_sign_in::Entra,
    person: &str,
) -> Result<Option<OidcLink>, SpaceError> {
    Ok(app
        .spaces
        .list::<OidcLink>(DEPLOYMENT, Some(person))
        .await?
        .into_iter()
        .find(|l| l.issuer == entra.cfg.issuer))
}

/// The last answer of Entra about the person still counts. A link from
/// before the record of it counts from when it was made.
fn in_grace(app: &Core, l: &OidcLink) -> bool {
    app.now().saturating_sub(l.checked.max(l.created)) <= ether_sign_in::entra_sign_in::GRACE_MS
}

/// The person left both Entra groups: nothing starts for them any more,
/// all their sessions end, and Ether forgets their Microsoft account.
async fn deactivate(app: &Core, entra: &Entra, p: &Person) -> Result<(), Fail> {
    end_access(app, entra, p, json!({ "inactive": true, "owner": false })).await
}

/// Patches the person (first, so that nothing new starts), ends all their
/// sessions and forgets their Microsoft account.
async fn end_access(app: &Core, entra: &Entra, p: &Person, patch: Value) -> Result<(), Fail> {
    use ether_data::model::Cmd;
    app.spaces
        .write(
            DEPLOYMENT,
            Cmd::Touch {
                kind: "person".into(),
                id: p.id.clone(),
                parent: None,
                patch,
            },
        )
        .await?;
    for s in app.spaces.list::<Session>(DEPLOYMENT, Some(&p.id)).await? {
        app.spaces
            .write(
                DEPLOYMENT,
                Cmd::Delete {
                    kind: "session".into(),
                    id: s.id,
                },
            )
            .await?;
    }
    Ok(crate::identity::forget_with_tokens(app, entra, p).await?)
}

/// At a session renewal, and before a schedule or a trigger starts work: the
/// person's Entra groups, read again. The role follows them. An answer that
/// is at most `fresh_ms` old is good enough.
///
/// The groups come from a new ID token, made with the person's kept refresh
/// token. A deployment that turned Graph on asks Graph instead.
async fn entra_recheck(
    app: &Core,
    entra: &Entra,
    person: &str,
    fresh_ms: u64,
) -> Result<Groups, Fail> {
    use crate::identity::NoClaims;
    use ether_sign_in::entra_sign_in::{GraphError, role_of};
    let mut no_answer = entra.recheck.lock().await;
    let Some(link) = entra_link(app, entra, person).await? else {
        return Ok(Groups::Unknown);
    };
    let Some(p) = app.spaces.get::<Person>(DEPLOYMENT, person).await? else {
        return Ok(Groups::Unknown);
    };
    if p.removed {
        return Ok(Groups::Out);
    }
    if fresh_ms > 0 && !p.inactive && app.now().saturating_sub(link.checked) <= fresh_ms {
        return Ok(Groups::In);
    }
    let kept = if in_grace(app, &link) {
        Groups::LastKnown
    } else {
        Groups::Unknown
    };
    if fresh_ms > 0 && app.now().saturating_sub(*no_answer) <= RECHECK_OUTAGE_MS {
        return Ok(kept);
    }
    let mut last_known = |why: &str| {
        eprintln!("entra: the groups of {person} could not be read again: {why}");
        *no_answer = app.now();
        kept
    };
    let mut groups = None;
    if entra.cfg.graph_groups
        && let Some(oid) = &link.object_id
    {
        let endpoint = match entra.token_endpoint().await {
            Ok(e) => e,
            Err(e) => return Ok(last_known(&e)),
        };
        match entra.member_groups(&endpoint, oid).await {
            Ok(g) => groups = Some(g),
            // Not granted: the token has the answer, as without Graph.
            Err(GraphError::NotGranted) => {}
            Err(e) => return Ok(last_known(&e.words())),
        }
    }
    let groups = match groups {
        Some(g) => g,
        None => match crate::identity::renewed_claims(app, entra, &p, &link.subject).await {
            Ok(c) if c.groups_overage() => {
                eprintln!("entra: the groups of {person}: {TOO_MANY_GROUPS}");
                return Ok(kept);
            }
            Ok(c) => c.groups.unwrap_or_default(),
            Err(NoClaims::Gone) => Vec::new(),
            Err(NoClaims::SignIn) => return Ok(Groups::Unknown),
            Err(NoClaims::Failed(e)) => return Ok(last_known(&e)),
        },
    };
    checked_now(app, &link.id, &p.id).await?;
    match role_of(&entra.cfg, &groups) {
        Some(role) => {
            set_role(app, &p, role).await?;
            Ok(Groups::In)
        }
        None => {
            deactivate(app, entra, &p).await?;
            Ok(Groups::Out)
        }
    }
}

/// Links a subject to a person. A person has one subject: an older link of
/// the person goes, so an owner code also moves the owner to a new account.
async fn link_subject(
    app: &Core,
    person: &str,
    issuer: &str,
    subject: &str,
    object_id: Option<String>,
) -> Result<(), SpaceError> {
    for old in app
        .spaces
        .list::<OidcLink>(DEPLOYMENT, Some(person))
        .await?
    {
        app.spaces
            .write(
                DEPLOYMENT,
                ether_data::model::Cmd::Delete {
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

// ---- Model backends ----

#[derive(Deserialize, ToSchema)]
pub struct NewBackend {
    pub name: String,
    pub kind: BackendKind,
    pub base_url: Option<String>,
    pub models: Vec<String>,
    pub default_model: String,
    pub provider: Option<String>,
    /// The API key. It is stored as a secret and never returned.
    pub secret: Option<String>,
    /// For `azure_openai`: the connection. `base_url` must be an address of
    /// that service.
    pub azure: Option<AzureMode>,
    /// For `azure_openai`: the model behind each of `models`, one of
    /// `GET /azure-models`. Leave out a model whose name is in that list.
    #[serde(default)]
    pub catalog: std::collections::BTreeMap<String, String>,
    /// The person's own model, for their own chats only: with their own
    /// Anthropic or OpenAI API key. Every person may add one.
    #[serde(default)]
    pub personal: bool,
}

/// A personal object (a login, a token) belongs to its person: only they see
/// and change it, an owner included. A shared one has no person.
pub(crate) fn visible_to(person: Option<&str>, personal_kind: bool, me: &Person) -> bool {
    match person {
        Some(x) => x == me.id,
        None => !personal_kind,
    }
}

/// The shared models and the signed-in person's own personal logins. Other
/// people's personal logins are not listed.
#[utoipa::path(get, path = "/backends", tag = "models", responses((status = 200, body = Vec<Backend>)))]
async fn backends(State(app): S, Me(p): Me) -> R<Vec<Backend>> {
    let all = app.spaces.list::<Backend>(DEPLOYMENT, None).await?;
    Ok(Json(
        all.into_iter()
            .filter(|b| visible_to(b.person.as_deref(), b.kind.is_personal(), &p))
            .collect(),
    ))
}

/// May the person change or remove the backend: their own personal login,
/// or (an owner) a shared model. Nobody else's personal login.
fn may_change_backend(be: &Backend, p: &Person) -> Result<(), Fail> {
    match be.person.as_deref() {
        Some(x) if x == p.id => Ok(()),
        Some(_) => Err(forbidden(
            "a personal login belongs to its person: only they can change it",
        )),
        None if p.owner => Ok(()),
        None => Err(forbidden("only an owner can change a shared model")),
    }
}

/// The endpoint and the catalog names of a new `azure_openai` backend. It
/// asks each model for a few words: a wrong name or a missing role is an
/// error here, not in the first run.
async fn check_azure(
    app: &App,
    b: &NewBackend,
) -> Result<(String, std::collections::BTreeMap<String, String>), Fail> {
    let Some(mode) = b.azure else {
        return Err(bad(
            "choose the connection: direct to Foundry, or through an Azure AI Gateway",
        ));
    };
    if b.secret.as_deref().is_some_and(|s| !s.trim().is_empty()) {
        return Err(bad(
            "this model uses the managed identity of Ether and takes no API key",
        ));
    }
    let base = crate::azure_models::endpoint(mode, b.base_url.as_deref().unwrap_or_default())
        .map_err(bad)?;
    let mut models: Vec<&str> = b.models.iter().map(String::as_str).collect();
    if models.is_empty() {
        models.push(&b.default_model);
    }
    if !models.contains(&b.default_model.as_str()) || models.iter().any(|m| m.trim().is_empty()) {
        return Err(bad("enter the deployment name or the alias"));
    }
    let known = crate::pi_models::azure();
    let mut catalog = std::collections::BTreeMap::new();
    for m in &models {
        let name = b.catalog.get(*m).map_or(*m, String::as_str);
        if !known.contains(&name) {
            return Err(bad(format!("choose which Azure OpenAI model {m} is")));
        }
        catalog.insert(m.to_string(), name.to_string());
    }
    for m in &models {
        app.azure_models.check(mode, &base, m).await.map_err(bad)?;
    }
    Ok((base, catalog))
}

/// The Azure OpenAI models that Ether knows the settings of.
#[utoipa::path(get, path = "/azure-models", tag = "models", responses((status = 200, body = Vec<String>)))]
async fn azure_models(_me: Me) -> Json<Vec<&'static str>> {
    Json(crate::pi_models::azure())
}

/// Adds a model backend. A `pi_login` backend needs a ready Pi login on this
/// node (see `GET /pi-logins`).
#[utoipa::path(post, path = "/backends", tag = "models", request_body = NewBackend,
    responses((status = 200, body = Backend), (status = 400, body = ApiError)))]
async fn add_backend(State(app): S, Me(p): Me, Json(b): Json<NewBackend>) -> R<Backend> {
    if b.kind == BackendKind::GithubCopilot {
        return Err(bad(
            "sign in with GitHub Copilot instead (POST /copilot/sign-in)",
        ));
    }
    let needs_key = matches!(b.kind, BackendKind::Anthropic | BackendKind::Openai);
    let personal = b.personal || b.kind.is_personal();
    // Not an endpoint of the person's choice: the node calls it from inside
    // the deployment's network.
    if personal && !needs_key && !b.kind.is_personal() {
        return Err(bad(
            "a model of your own is an Anthropic or OpenAI API key, or a login",
        ));
    }
    if !personal && !p.owner {
        return Err(forbidden("only an owner can add a shared model"));
    }
    let azure = match b.kind {
        BackendKind::AzureOpenai => Some(check_azure(&app, &b).await?),
        _ => None,
    };
    let secret = b.secret.filter(|s| !s.trim().is_empty());
    if needs_key && secret.is_none() {
        return Err(bad("enter the API key"));
    }
    if b.kind == BackendKind::OpenaiCompatible && b.base_url.is_none() {
        return Err(bad("enter the endpoint URL"));
    }
    if b.kind == BackendKind::PiLogin {
        let Some(provider) = b.provider.as_deref() else {
            return Err(bad("choose the Pi provider"));
        };
        if !ether_sandbox::harness::pi_ready(provider).await {
            return Err(bad(format!(
                "Pi on this node has no ready login for {provider}: run `pi auth login {provider}` on the node, then add it again"
            )));
        }
    }
    let azure_mode = azure.as_ref().and(b.azure);
    let (base_url, catalog) = match azure {
        Some((base, catalog)) => (Some(base), catalog),
        None if personal => (None, Default::default()),
        None => (b.base_url, Default::default()),
    };
    let mut backend = Backend {
        version: 0,
        id: new_id("be"),
        name: b.name,
        kind: b.kind,
        base_url,
        azure: azure_mode,
        catalog,
        models: if b.models.is_empty() {
            vec![b.default_model.clone()]
        } else {
            b.models
        },
        default_model: b.default_model,
        provider: b.provider,
        person: personal.then(|| p.id.clone()),
        account: None,
        has_secret: secret.is_some(),
        created: now_ms(),
    };
    if let Some(s) = &secret {
        // A new key for a model whose key was refused: it stays that model.
        if let Some(old) = crate::problems::replaced_backend(&app, &backend).await? {
            (backend.id, backend.created) = (old.id, old.created);
        }
        app.set_secret(&backend.id, s.trim()).await?;
    }
    app.spaces.put(DEPLOYMENT, &backend).await?;
    app.problems.renewed(&backend.id);
    Ok(Json(backend))
}

#[utoipa::path(delete, path = "/backends/{id}", tag = "models", params(("id" = String, Path)),
    responses((status = 204)))]
async fn delete_backend(
    State(app): S,
    Me(p): Me,
    Path(id): Path<String>,
) -> Result<StatusCode, Fail> {
    let be = app.spaces.get::<Backend>(DEPLOYMENT, &id).await?;
    match &be {
        Some(b) => may_change_backend(b, &p)?,
        None if !p.owner => return Err(forbidden("only an owner can remove a model")),
        None => {}
    }
    remove_backend(&app, &id).await?;
    app.problems.wake();
    if let Some(person) = be.and_then(|b| b.person) {
        app.copilot.forget(&person);
    }
    Ok(StatusCode::NO_CONTENT)
}

/// Deletes a backend and its secret.
async fn remove_backend(app: &Core, id: &str) -> Result<(), Fail> {
    for kind in ["backend", "secret"] {
        app.spaces
            .write(
                DEPLOYMENT,
                ether_data::model::Cmd::Delete {
                    kind: kind.into(),
                    id: id.into(),
                },
            )
            .await?;
    }
    Ok(())
}

#[derive(Deserialize, ToSchema)]
pub struct BackendPatch {
    /// The default model; one of the backend's models.
    pub default_model: Option<String>,
    /// The `version` of the object when the form opened. If it changed
    /// since, nothing is saved: 409 `changed` with the current object. Leave
    /// it out to save anyway (the last write wins).
    pub version: Option<u64>,
}

/// Changes a backend: its default model. A shared model: an owner. A
/// personal login: its person only (an owner too cannot).
#[utoipa::path(patch, path = "/backends/{id}", tag = "models", params(("id" = String, Path)),
    request_body = BackendPatch,
    responses((status = 200, body = Backend), (status = 400, body = ApiError), (status = 409, body = ChangedError)))]
async fn patch_backend(
    State(app): S,
    Me(p): Me,
    Path(id): Path<String>,
    Json(b): Json<BackendPatch>,
) -> R<Backend> {
    let mut be = app
        .spaces
        .get::<Backend>(DEPLOYMENT, &id)
        .await?
        .ok_or_else(|| not_found("model"))?;
    may_change_backend(&be, &p)?;
    let before = be.clone();
    if let Some(m) = b.default_model {
        if !be.models.contains(&m) {
            return Err(bad(format!("{m} is not one of the models of {}", be.name)));
        }
        be.default_model = m;
    }
    Ok(Json(
        save_edit(&app, DEPLOYMENT, &before, &be, b.version).await?,
    ))
}

// ---- GitHub Copilot sign-in ----

/// The code of a new device sign-in.
#[derive(Serialize, ToSchema)]
pub struct DeviceSignIn {
    /// The code that the person enters on GitHub.
    pub user_code: String,
    /// Where the person enters the code.
    pub verification_uri: String,
    /// Seconds that the code lives.
    pub expires_in: u64,
    /// Seconds between two polls of GitHub.
    pub interval: u64,
}

/// Starts a GitHub device sign-in for the signed-in person's Copilot
/// subscription. The node polls GitHub; follow it with
/// `GET /copilot/sign-in`. The login serves only this person's own runs.
#[utoipa::path(post, path = "/copilot/sign-in", tag = "models",
    responses((status = 200, body = DeviceSignIn), (status = 502, body = ApiError)))]
async fn copilot_sign_in(State(app): S, Me(p): Me) -> R<DeviceSignIn> {
    let s = crate::copilot::start_sign_in(&app, &p.id)
        .await
        .map_err(|e| Fail::new(StatusCode::BAD_GATEWAY, "unavailable", e))?;
    Ok(Json(DeviceSignIn {
        user_code: s.user_code,
        verification_uri: s.verification_uri,
        expires_in: s.expires_in,
        interval: s.interval,
    }))
}

/// The signed-in person's device sign-in on this node.
#[utoipa::path(get, path = "/copilot/sign-in", tag = "models",
    responses((status = 200, body = crate::copilot::CopilotSignIn), (status = 404, body = ApiError)))]
async fn copilot_status(State(app): S, Me(p): Me) -> R<crate::copilot::CopilotSignIn> {
    app.copilot
        .status(&p.id)
        .map(Json)
        .ok_or_else(|| not_found("sign-in"))
}

/// Stops the signed-in person's device sign-in.
#[utoipa::path(delete, path = "/copilot/sign-in", tag = "models", responses((status = 204)))]
async fn copilot_cancel(State(app): S, Me(p): Me) -> StatusCode {
    app.copilot.cancel(&p.id);
    StatusCode::NO_CONTENT
}

/// Signs the person out of GitHub Copilot: removes their `github_copilot`
/// backend and its GitHub token.
#[utoipa::path(delete, path = "/copilot", tag = "models", responses((status = 204)))]
async fn copilot_sign_out(State(app): S, Me(p): Me) -> Result<StatusCode, Fail> {
    app.copilot.cancel(&p.id);
    let mine: Vec<Backend> = app
        .spaces
        .list::<Backend>(DEPLOYMENT, None)
        .await?
        .into_iter()
        .filter(|b| {
            b.kind == BackendKind::GithubCopilot && b.person.as_deref() == Some(p.id.as_str())
        })
        .collect();
    for b in mine {
        remove_backend(&app, &b.id).await?;
    }
    app.copilot.forget(&p.id);
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Serialize, ToSchema)]
pub struct PiLogin {
    pub provider: String,
    pub ready: bool,
}

/// The Pi providers with a login on this node (`pi auth login <provider>`).
#[utoipa::path(get, path = "/pi-logins", tag = "models", responses((status = 200, body = Vec<PiLogin>)))]
async fn pi_logins(_me: Me) -> Json<Vec<PiLogin>> {
    let mut out = Vec::new();
    for p in [
        "anthropic",
        "github-copilot",
        "openai-codex",
        "google-gemini-cli",
    ] {
        let ready = ether_sandbox::harness::pi_ready(p).await;
        out.push(PiLogin {
            provider: p.into(),
            ready,
        });
    }
    Json(out)
}

// ---- Git ----

#[derive(Deserialize, ToSchema)]
pub struct NewGitConn {
    pub host: GitHost,
    /// `pat` (the default), `app` (a GitHub App of the deployment) or
    /// `entra` (Azure DevOps with Microsoft Entra: no token; each run acts
    /// as its own identity, see [`crate::identity`]).
    pub auth: Option<GitAuth>,
    /// For a token connection: the token.
    #[serde(default)]
    pub token: String,
    /// For Azure DevOps: the organization URL. With `entra`, the
    /// deployment's `ETHER_ADO_ORG` when not given.
    pub org: Option<String>,
    /// A personal connection of the signed-in person; else a shared one.
    #[serde(default)]
    pub personal: bool,
    /// For a GitHub App: the app ID (or client ID).
    pub app_id: Option<String>,
    /// For a GitHub App: the private key (PEM). Ether keeps it as a secret.
    pub private_key: Option<String>,
    /// For a GitHub App: one installation. If not given, Ether uses the
    /// installation on `repo`; with none of both, every installation that
    /// the app has now.
    pub installation_id: Option<u64>,
    /// For a GitHub App: a repository (`owner/name`) where the app is
    /// installed, to find the installation.
    pub repo: Option<String>,
}

#[utoipa::path(get, path = "/git", tag = "git", responses((status = 200, body = Vec<GitConn>)))]
async fn git_conns(State(app): S, Me(p): Me) -> R<Vec<GitConn>> {
    let all = app.spaces.list::<GitConn>(DEPLOYMENT, None).await?;
    Ok(Json(
        all.into_iter()
            .filter(|g| visible_to(g.person.as_deref(), false, &p))
            .map(|g| shown_git(g, &p))
            .collect(),
    ))
}

/// A connection as `p` sees it: the owners behind a shared GitHub connection
/// are for the owners of the deployment, as its repositories are.
fn shown_git(mut g: GitConn, p: &Person) -> GitConn {
    if g.host == GitHost::AzureDevops {
        g.owners = Some(crate::connections::org_owner(
            g.org.as_deref().unwrap_or_default(),
        ));
    } else if g.person.is_none() && !p.owner {
        g.owners = None;
    }
    g
}

/// Adds a Git host connection: a token, or a GitHub App (owner only). Ether
/// checks it first: for an app, it gets one installation token.
#[utoipa::path(post, path = "/git", tag = "git", request_body = NewGitConn,
    responses((status = 200, body = GitConn), (status = 400, body = ApiError)))]
async fn add_git(State(app): S, Me(p): Me, Json(b): Json<NewGitConn>) -> R<GitConn> {
    if b.auth == Some(GitAuth::App) {
        return add_github_app(&app, &p, b).await.map(Json);
    }
    if b.auth == Some(GitAuth::Entra) {
        return add_ado_entra(&app, &p, b).await.map(Json);
    }
    if b.auth == Some(GitAuth::User) {
        return Err(bad("sign in to GitHub: POST /git/sign-in"));
    }
    let token = b.token.trim().to_string();
    if token.is_empty() {
        return Err(bad("enter the token"));
    }
    let mut account = None;
    let login = match b.host {
        GitHost::Github => ether_git::github::Github::new(&app.git_hosts, &token)
            .login()
            .await
            .map_err(|e| bad(format!("GitHub refused the token: {e}")))?,
        GitHost::AzureDevops => {
            let org = b
                .org
                .clone()
                .ok_or_else(|| bad("enter the organization URL"))?;
            let ado = ether_git::ado::Ado::new(&app.git_hosts, &org, &token);
            let login = ado
                .login()
                .await
                .map_err(|e| bad(format!("Azure DevOps refused the token: {e}")))?;
            // Who it is, for the trusted authors of the person's projects.
            account = ado.me().await.ok();
            login
        }
    };
    let owners = match b.host {
        // A token that cannot list its repositories still works: Ether asks
        // for each repository then.
        GitHost::Github => ether_git::github::Github::new(&app.git_hosts, &token)
            .repos()
            .await
            .ok()
            .map(|r| crate::connections::token_owners(&login, &r)),
        GitHost::AzureDevops => b.org.as_deref().map(crate::connections::org_owner),
    };
    let person = (b.personal || !p.owner).then(|| p.id.clone());
    if let Some(org) = &b.org {
        crate::connections::keep_short(&app, person.as_deref(), Some(org)).await?;
    }
    let mut conn = GitConn {
        id: new_id("git"),
        host: b.host,
        auth: GitAuth::Pat,
        login,
        org: b.org,
        person,
        app_id: None,
        installation_id: None,
        account,
        owners,
        ended: false,
        created: now_ms(),
    };
    keep_git(&app, &mut conn, &token).await?;
    Ok(Json(conn))
}

/// Stores a new connection and its secret. When the host refused the
/// credential of the same account before, the connection keeps its ID.
async fn keep_git(app: &App, conn: &mut GitConn, secret: &str) -> Result<(), Fail> {
    if let Some(id) = crate::problems::replaced_git(app, conn).await? {
        conn.id = id;
    }
    app.set_secret(&conn.id, secret).await?;
    app.spaces.put(DEPLOYMENT, conn).await?;
    app.problems.renewed(&conn.id);
    Ok(())
}

/// The login of a Microsoft Entra connection: it acts as no one of its own.
pub const ENTRA_LOGIN: &str = "Microsoft Entra";

/// An Azure DevOps connection of the deployment with Microsoft Entra: no
/// stored secret. Each run acts as its own identity: a project run of an
/// agent as the agent's Agent ID agent user, a personal run as the person
/// (their delegated token). Ether checks it first with the owner's own
/// delegated token.
async fn add_ado_entra(app: &App, p: &Person, b: NewGitConn) -> Result<GitConn, Fail> {
    if !p.owner {
        return Err(forbidden(
            "only an owner can connect Azure DevOps with Microsoft Entra",
        ));
    }
    if b.host != GitHost::AzureDevops {
        return Err(bad(
            "a Microsoft Entra connection is for Azure DevOps; GitHub takes an app or a token",
        ));
    }
    if app.entra.is_none() {
        return Err(bad(
            "Azure DevOps with Microsoft Entra needs Entra sign-in on this deployment",
        ));
    }
    let org = b
        .org
        .map(|o| o.trim().trim_end_matches('/').to_string())
        .filter(|o| !o.is_empty())
        .or_else(|| app.git_hosts.ado_org())
        .ok_or_else(|| bad("enter the organization URL (or set ETHER_ADO_ORG in Ether's settings on the server)"))?;
    let me = ActsAs::Owner {
        person: p.id.clone(),
    };
    let token = crate::identity::entra_token(app, &me, &ether_git::ado::ado_scope())
        .await
        .map_err(|e| bad(Fail::from(e).words()))?;
    ether_git::ado::Ado::bearer(&app.git_hosts, &org, &token)
        .login()
        .await
        .map_err(|e| {
            bad(format!(
                "Azure DevOps refused your Microsoft account (are you in the organization?): {e}. Microsoft Entra reaches only organizations in the Entra tenant of this deployment: connect an organization of another tenant with a token"
            ))
        })?;
    crate::connections::keep_short(app, None, Some(&org)).await?;
    let conn = GitConn {
        id: new_id("git"),
        host: GitHost::AzureDevops,
        auth: GitAuth::Entra,
        login: ENTRA_LOGIN.into(),
        owners: Some(crate::connections::org_owner(&org)),
        org: Some(org),
        person: None,
        app_id: None,
        installation_id: None,
        account: None,
        ended: false,
        created: now_ms(),
    };
    app.spaces.put(DEPLOYMENT, &conn).await?;
    Ok(conn)
}

/// A GitHub App connection of the deployment: agents push and open PRs as
/// the app's bot.
async fn add_github_app(app: &App, p: &Person, b: NewGitConn) -> Result<GitConn, Fail> {
    if !p.owner {
        return Err(forbidden("only an owner can connect a GitHub App"));
    }
    if b.host != GitHost::Github {
        return Err(bad(
            "an app connection is for GitHub; Azure DevOps takes a token or the managed identity",
        ));
    }
    let app_id = b.app_id.unwrap_or_default().trim().to_string();
    let pem = b.private_key.unwrap_or_default();
    let key = ether_git::github_app::AppKey::from_pem(&app_id, &pem).map_err(|e| bad(e.0))?;
    let now_s = now_ms() / 1000;
    let jwt = key.jwt(now_s).map_err(|e| bad(e.0))?;
    let gh = ether_git::github::Github::new(&app.git_hosts, &jwt);
    let slug = gh
        .app_slug()
        .await
        .map_err(|e| bad(format!("GitHub refused the app ID or key: {e}")))?;
    let owners = match (b.installation_id, b.repo.as_deref().map(str::trim)) {
        (Some(i), _) => vec![gh.installation(i).await.map_err(|e| {
            bad(format!(
                "GitHub does not know the installation {i} of the app: {e}"
            ))
        })?],
        (None, Some(repo)) if !repo.is_empty() => vec![GitOwner {
            name: repo.split('/').next().unwrap_or_default().into(),
            installation: Some(
                gh.repo_installation(repo)
                    .await
                    .map_err(|e| bad(format!("the app is not installed on {repo}: {e}")))?,
            ),
        }],
        _ => gh.app_installations().await.map_err(|e| bad(e.0))?,
    };
    let Some(installation) = owners.first().and_then(|o| o.installation) else {
        return Err(bad("install the app on an account or repository first"));
    };
    let id = new_id("git");
    let auth = ether_git::github_app::AppAuth {
        app_id: app_id.clone(),
        pem: pem.clone(),
        installation,
    };
    ether_git::github_app::installation_token(
        &app.git_hosts,
        &ether_git::github_app::TOKENS,
        &id,
        &auth,
        None,
        now_s,
    )
    .await
    .map_err(|e| bad(format!("GitHub gave no installation token: {e}")))?;
    let mut conn = GitConn {
        id,
        host: GitHost::Github,
        auth: GitAuth::App,
        login: format!("{slug}[bot]"),
        org: None,
        person: None,
        app_id: Some(app_id),
        installation_id: Some(installation),
        account: None,
        owners: Some(owners),
        ended: false,
        created: now_ms(),
    };
    keep_git(app, &mut conn, pem.trim()).await?;
    Ok(conn)
}

#[derive(Deserialize, ToSchema)]
pub struct NewGithubSignIn {
    /// The connection of the GitHub App to sign in with. If not given, the
    /// first GitHub App of the deployment.
    pub app: Option<String>,
}

/// Starts a sign-in to GitHub with the deployment's GitHub App, for the
/// signed-in person: they enter the code on GitHub, and Ether waits for it
/// (follow it with `GET /git/sign-in`). It makes a personal connection.
#[utoipa::path(post, path = "/git/sign-in", tag = "git", request_body = NewGithubSignIn,
    responses((status = 200, body = GithubSignIn), (status = 502, body = ApiError)))]
async fn github_sign_in(
    State(app): S,
    Me(p): Me,
    Json(b): Json<NewGithubSignIn>,
) -> R<GithubSignIn> {
    crate::github_user::start(&app, &p.id, b.app.as_deref())
        .await
        .map(Json)
        .map_err(|e| Fail::new(StatusCode::BAD_GATEWAY, "unavailable", e))
}

/// The signed-in person's sign-in to GitHub.
#[utoipa::path(get, path = "/git/sign-in", tag = "git",
    responses((status = 200, body = GithubSignIn), (status = 404, body = ApiError)))]
async fn github_sign_in_status(State(app): S, Me(p): Me) -> R<GithubSignIn> {
    crate::github_user::status(&app, &p.id)
        .await?
        .map(Json)
        .ok_or_else(|| not_found("sign-in"))
}

/// Stops the signed-in person's sign-in to GitHub.
#[utoipa::path(delete, path = "/git/sign-in", tag = "git", responses((status = 204)))]
async fn github_sign_in_cancel(State(app): S, Me(p): Me) -> Result<StatusCode, Fail> {
    crate::github_user::cancel(&app, &p.id).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// A personal connection belongs to its person, a shared one to the owners.
fn may_change_git(c: &GitConn, p: &Person, what: &str) -> Result<(), Fail> {
    match c.person.as_deref() {
        Some(x) if x == p.id => Ok(()),
        Some(_) => Err(forbidden(format!(
            "a personal token belongs to its person: only they can {what} it"
        ))),
        None if p.owner => Ok(()),
        None => Err(forbidden(format!(
            "only an owner can {what} a shared Git connection"
        ))),
    }
}

/// Reads again which accounts and organizations a connection covers. For a
/// GitHub App: each installation that the app has now, so also the ones that
/// came after the connection was made.
#[utoipa::path(post, path = "/git/{id}/refresh", tag = "git", params(("id" = String, Path)),
    responses((status = 200, body = GitConn), (status = 400, body = ApiError)))]
async fn refresh_git(State(app): S, Me(p): Me, Path(id): Path<String>) -> R<GitConn> {
    let conn = app
        .spaces
        .get::<GitConn>(DEPLOYMENT, &id)
        .await?
        .filter(|c| visible_to(c.person.as_deref(), false, &p))
        .ok_or_else(|| not_found("connection"))?;
    may_change_git(&conn, &p, "refresh")?;
    let owners = crate::connections::read_owners(&app, &conn, true)
        .await
        .map_err(|e| bad(format!("the Git host did not say what it covers: {e}")))?;
    if owners.is_empty() {
        return Err(bad(match conn.auth {
            GitAuth::User => {
                "the GitHub App is on no account that you can reach: ask an owner of the organization to install it"
            }
            _ => "the GitHub App is on no account now: install it first",
        }));
    }
    let conn = crate::connections::keep_owners(&app, &conn, owners).await?;
    Ok(Json(shown_git(conn, &p)))
}

#[utoipa::path(delete, path = "/git/{id}", tag = "git", params(("id" = String, Path)), responses((status = 204)))]
async fn delete_git(State(app): S, Me(p): Me, Path(id): Path<String>) -> Result<StatusCode, Fail> {
    let conn = app.spaces.get::<GitConn>(DEPLOYMENT, &id).await?;
    if let Some(c) = &conn {
        may_change_git(c, &p, "remove")?;
        if c.host == GitHost::AzureDevops {
            crate::connections::keep_short(&app, c.person.as_deref(), None).await?;
        }
    } else if !p.owner {
        return Err(forbidden(
            "only an owner can remove a shared Git connection",
        ));
    }
    for (kind, id) in [
        ("gitconn", id.clone()),
        ("secret", id.clone()),
        // Of a GitHub App that Ether made.
        ("secret", crate::github_manifest::extra_secret(&id)),
    ] {
        app.spaces
            .write(
                DEPLOYMENT,
                ether_data::model::Cmd::Delete {
                    kind: kind.into(),
                    id,
                },
            )
            .await?;
    }
    app.problems.wake();
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(get, path = "/git/{id}/repos", tag = "git", params(("id" = String, Path)),
    responses((status = 200, body = Vec<Repo>)))]
async fn git_repos(State(app): S, Me(me): Me, Path(id): Path<String>) -> R<Vec<Repo>> {
    let conn = app
        .spaces
        .get::<GitConn>(DEPLOYMENT, &id)
        .await?
        .filter(|c| visible_to(c.person.as_deref(), false, &me))
        .ok_or_else(|| not_found("connection"))?;
    if conn.person.is_none() && conn.auth != GitAuth::Entra && !me.owner {
        return Err(forbidden(
            "only an owner lists the repositories of a shared connection",
        ));
    }
    // A Microsoft Entra connection lists what the signed-in person can see.
    let acts_as = ActsAs::Owner {
        person: me.id.clone(),
    };
    let repos = crate::connections::repos(&app, &conn, &acts_as).await?;
    Ok(Json(repos))
}

// ---- Projects and agents ----

pub(crate) async fn team(app: &Core) -> Result<String, Fail> {
    Ok(app
        .deployment()
        .await?
        .ok_or_else(|| not_found("deployment"))?
        .team_space)
}

/// The answer to a person who is not a member of a project.
pub(crate) const NOT_A_MEMBER: &str = "you are not a member of this project";

/// A project that `p` may read and change: as a member, or as the owner of
/// the deployment. 404 if it does not exist, 403 if `p` may not.
pub(crate) async fn readable_project(
    app: &Core,
    p: &Person,
    id: &str,
) -> Result<(String, Project), Fail> {
    let t = team(app).await?;
    let pr = app
        .spaces
        .get::<Project>(&t, id)
        .await?
        .ok_or_else(|| not_found("project"))?;
    if !pr.readable_by(p) {
        return Err(forbidden(NOT_A_MEMBER));
    }
    Ok((t, pr))
}

/// The IDs of the projects that `p` may read (all of them for the owner).
async fn readable_ids(app: &Core, p: &Person) -> Result<HashSet<String>, Fail> {
    let t = team(app).await?;
    Ok(app
        .spaces
        .list::<Project>(&t, None)
        .await?
        .into_iter()
        .filter(|pr| pr.readable_by(p))
        .map(|pr| pr.id)
        .collect())
}

/// 403 unless `p` may read the project `project` (no project: allowed).
pub(crate) async fn may_read(app: &Core, p: &Person, project: Option<&str>) -> Result<(), Fail> {
    if let Some(id) = project
        && !p.owner
    {
        let t = team(app).await?;
        if let Some(pr) = app.spaces.get::<Project>(&t, id).await?
            && !pr.readable_by(p)
        {
            return Err(forbidden(NOT_A_MEMBER));
        }
    }
    Ok(())
}

/// Whether `p` may see an object of the team space that belongs to
/// `project` (one with no project is for everyone in the team).
fn in_readable(project: Option<&str>, ids: &HashSet<String>) -> bool {
    project.is_none_or(|id| ids.contains(id))
}

/// The projects that the signed-in person is a member of (all of them for
/// the owner of the deployment).
#[utoipa::path(get, path = "/projects", tag = "projects", responses((status = 200, body = Vec<Project>)))]
async fn projects(State(app): S, Me(p): Me) -> R<Vec<Project>> {
    let t = team(&app).await?;
    let mut list = app.spaces.list::<Project>(&t, None).await?;
    list.retain(|pr| pr.readable_by(&p));
    Ok(Json(list))
}

/// Adds `project` to the agent's projects, if it is not there: the owner of
/// the deployment assigns the agent when they set it on a project.
async fn assign(app: &Core, t: &str, agent: &mut Agent, project: &str) -> Result<(), Fail> {
    if !agent.projects.iter().any(|x| x == project) {
        agent.projects.push(project.to_string());
        app.spaces.put(t, &*agent).await?;
    }
    Ok(())
}

#[derive(Deserialize, ToSchema)]
pub struct NewProject {
    pub name: String,
    pub key: Option<String>,
    /// The project's repositories: at least one, at most 20, each with a
    /// folder name (the last part of its name) of its own.
    #[serde(default)]
    pub repos: Vec<NewRepo>,
    /// `host`, `repo` and `default_branch`: one repository, for a client of
    /// an older version that sends no `repos`.
    pub host: Option<GitHost>,
    pub repo: Option<String>,
    pub default_branch: Option<String>,
    /// An agent ID; none means the project acts as its owner.
    pub agent: Option<String>,
}

/// A repository as a person gives it.
#[derive(Deserialize, ToSchema)]
pub struct NewRepo {
    pub host: GitHost,
    /// `owner/name` on GitHub; `project/repo` or `organization/project/repo`
    /// on Azure DevOps.
    pub name: String,
    /// `main` if it is left out.
    pub default_branch: Option<String>,
}

pub(crate) fn repo_name(name: &str) -> String {
    let n = name.trim();
    n.strip_suffix(".git").unwrap_or(n).to_string()
}

/// The list of a project, checked.
fn project_repos(list: Vec<NewRepo>) -> Result<Vec<ProjectRepo>, Fail> {
    let repos: Vec<ProjectRepo> = list
        .into_iter()
        .map(|r| ProjectRepo {
            host: r.host,
            name: repo_name(&r.name),
            default_branch: r
                .default_branch
                .map(|b| b.trim().to_string())
                .filter(|b| !b.is_empty())
                .unwrap_or_else(|| "main".into()),
        })
        .collect();
    if repos.is_empty() {
        return Err(bad("a project needs a repository"));
    }
    check_repos(repos.iter().map(|r| r.name.as_str())).map_err(bad)?;
    Ok(repos)
}

#[utoipa::path(post, path = "/projects", tag = "projects", request_body = NewProject,
    responses((status = 200, body = Project)))]
async fn add_project(State(app): S, Me(p): Me, Json(b): Json<NewProject>) -> R<Project> {
    Ok(Json(make_project(&app, &p, b, new_id("prj")).await?))
}

/// Makes the project with the ID `id`, once: a step that runs again finds
/// the project of its first run.
pub(crate) async fn make_project(
    app: &Core,
    p: &Person,
    b: NewProject,
    id: String,
) -> Result<Project, Fail> {
    let t = team(app).await?;
    if let Some(made) = app.spaces.get::<Project>(&t, &id).await? {
        return Ok(made);
    }
    let d = app
        .deployment()
        .await?
        .ok_or_else(|| not_found("deployment"))?;
    let mut agent = None;
    let acts_as = match b.agent {
        Some(a) => {
            agent = Some(
                app.spaces
                    .get::<Agent>(&t, &a)
                    .await?
                    .ok_or_else(|| not_found("agent"))?,
            );
            ActsAs::Agent { agent: a }
        }
        None if d.mode == Some(Mode::Team) => {
            return Err(bad("in a team, a project acts as an agent: choose one"));
        }
        None => ActsAs::Owner {
            person: p.id.clone(),
        },
    };
    let mut list = b.repos;
    if let (true, Some(name)) = (list.is_empty(), b.repo) {
        list.push(NewRepo {
            host: b.host.unwrap_or(GitHost::Github),
            name,
            default_branch: b.default_branch,
        });
    }
    let repos = project_repos(list)?;
    let key = b
        .key
        .filter(|k| !k.trim().is_empty())
        .unwrap_or_else(|| {
            b.name
                .chars()
                .filter(|c| c.is_ascii_alphabetic())
                .take(3)
                .collect::<String>()
        })
        .to_uppercase();
    let project = Project {
        version: 0,
        id,
        space: t.clone(),
        name: b.name.trim().into(),
        key,
        repos,
        acts_as,
        members: vec![p.id.clone()],
        next_item: 1,
        created: now_ms(),
        archived: None,
        git: None,
        needs: Default::default(),
        prefer_node: None,
        trusted_authors: Vec::new(),
        when_done: WhenDone::default(),
        sandbox: Default::default(),
        helpers: Default::default(),
        description: String::new(),
        hidden: false,
        work_source: None,
    };
    app.spaces.put(&t, &project).await?;
    // The owner assigns the agent at once; for anyone else, an owner adds
    // the project on the agent's page before the agent runs in it.
    if let (Some(a), true) = (agent.as_mut(), p.owner) {
        assign(app, &t, a, &project.id).await?;
    }
    Ok(project)
}

#[derive(Deserialize, ToSchema)]
pub struct ProjectPatch {
    pub name: Option<String>,
    pub agent: Option<String>,
    /// Acts as the signed-in owner (only while the project has one member).
    pub acts_as_owner: Option<bool>,
    /// Adds a person (by ID) as a member. Any member, or the owner, adds.
    pub add_member: Option<String>,
    /// Removes a member. The owner of the deployment and the person who made
    /// the project remove anyone; a member removes themselves. The last
    /// member stays.
    pub remove_member: Option<String>,
    /// The whole list of repositories. The owner or the person who made the
    /// project. New runs only: a run that works keeps its list.
    pub repos: Option<Vec<NewRepo>>,
    /// The default branch of a project with one repository.
    pub default_branch: Option<String>,
    /// The `version` of the object when the form opened. If it changed
    /// since, nothing is saved: 409 `changed` with the current object. Leave
    /// it out to save anyway (the last write wins).
    pub version: Option<u64>,
    /// What the project's runs need of a node (kind, image, labels); new
    /// runs only. The owner or the person who made the project.
    pub needs: Option<ether_data::parts::Needs>,
    /// The preferred machine for new runs (a node ID); "" clears it. The
    /// owner or the person who made the project.
    pub prefer_node: Option<String>,
    /// More accounts on the Git host whose issues, PRs, comments and reviews
    /// may start and steer agents: GitHub logins, or Azure DevOps sign-in
    /// names. The whole list. The owner or the person who made the project.
    pub trusted_authors: Option<Vec<String>>,
    /// What happens with the changes at the end of a message: `open_pr`
    /// pushes and opens the PR, `keep` keeps them until a person asks.
    pub when_done: Option<WhenDone>,
    /// The setup command and the size of the project's sandboxes, all of it.
    /// Inside the deployment's `sandbox_limits`. The owner or the person who
    /// made the project.
    pub sandbox: Option<ether_data::sandbox_settings::ProjectSandbox>,
    /// Whether the project's agents may start helpers, and how many can work
    /// at the same time for one thread (1 to 3). The owner or the person who
    /// made the project.
    pub helpers: Option<ProjectHelpers>,
    /// What the project is for: at most 300 characters.
    pub description: Option<String>,
    /// `true`: people who are not members do not find it in the directory.
    /// The owner or the person who made the project.
    pub hidden: Option<bool>,
}

/// The names as Ether keeps them: no `@`, no empty or double ones.
fn author_names(list: Vec<String>) -> Result<Vec<String>, Fail> {
    let mut out: Vec<String> = Vec::new();
    for n in list {
        let n = n.trim().trim_start_matches('@').to_string();
        if n.chars().count() > 200 || n.chars().any(char::is_control) {
            return Err(bad("a trusted author is a login of at most 200 characters"));
        }
        if !n.is_empty() && !out.iter().any(|o| o.to_lowercase() == n.to_lowercase()) {
            out.push(n);
        }
    }
    if out.len() > 100 {
        return Err(bad("a project takes at most 100 trusted authors"));
    }
    Ok(out)
}

/// Changes a project. Only a member, or the owner of the deployment.
#[utoipa::path(patch, path = "/projects/{id}", tag = "projects", params(("id" = String, Path)),
    request_body = ProjectPatch, responses((status = 200, body = Project), (status = 403, body = ApiError), (status = 409, body = ChangedError)))]
async fn patch_project(
    State(app): S,
    Me(p): Me,
    Path(id): Path<String>,
    Json(b): Json<ProjectPatch>,
) -> R<Project> {
    let (t, mut pr) = readable_project(&app, &p, &id).await?;
    writable(&pr)?;
    let before = pr.clone();
    let mut added = None;
    if let Some(n) = b.name {
        pr.name = n;
    }
    if let Some(d) = b.description {
        let d = d.trim();
        if d.chars().count() > 300 {
            return Err(bad("a description has at most 300 characters"));
        }
        pr.description = d.into();
    }
    if let Some(h) = b.hidden {
        if !admin_of(&p, &pr) {
            return Err(forbidden(
                "only the owner or the person who made the project hides it",
            ));
        }
        pr.hidden = h;
    }
    if let Some(bch) = b.default_branch {
        match pr.repos.as_mut_slice() {
            [r] => r.default_branch = bch,
            _ => return Err(bad("send `repos`: the project has several repositories")),
        }
    }
    if let Some(list) = b.repos {
        if !admin_of(&p, &pr) {
            return Err(forbidden(
                "only the owner or the person who made the project sets its repositories",
            ));
        }
        pr.repos = project_repos(list)?;
    }
    if let Some(w) = b.when_done {
        pr.when_done = w;
    }
    if let Some(h) = b.helpers {
        if !admin_of(&p, &pr) {
            return Err(forbidden(
                "only the owner or the person who made the project changes its helpers",
            ));
        }
        if !(1..=ether_data::parts::MOST).contains(&h.at_once) {
            return Err(bad("1, 2 or 3 helpers can work at the same time"));
        }
        pr.helpers = h;
    }
    if let Some(a) = b.agent {
        let mut agent = app
            .spaces
            .get::<Agent>(&t, &a)
            .await?
            .ok_or_else(|| not_found("agent"))?;
        if p.owner {
            assign(&app, &t, &mut agent, &pr.id).await?;
        }
        pr.acts_as = ActsAs::Agent { agent: a };
    }
    if b.acts_as_owner == Some(true) {
        if pr.members.len() > 1 {
            return Err(bad(
                "a project with more than one member acts as an agent, never as a person",
            ));
        }
        pr.acts_as = ActsAs::Owner {
            person: p.id.clone(),
        };
    }
    if let Some(m) = b.add_member {
        if matches!(pr.acts_as, ActsAs::Owner { .. }) {
            return Err(bad(
                "set an agent first: other members must never start runs on the owner's credentials",
            ));
        }
        app.spaces
            .get::<Person>(DEPLOYMENT, &m)
            .await?
            .ok_or_else(|| not_found("person"))?;
        if !pr.members.contains(&m) {
            pr.members.push(m.clone());
        }
        added = Some(m);
    }
    if let Some(m) = b.remove_member {
        if m != p.id && !admin_of(&p, &pr) {
            return Err(forbidden(
                "only the owner or the person who made the project removes other members",
            ));
        }
        if !pr.members.contains(&m) {
            return Err(not_found("member"));
        }
        if pr.members.len() == 1 {
            return Err(bad("a project keeps at least one member"));
        }
        pr.members.retain(|x| *x != m);
    }
    if (b.needs.is_some() || b.prefer_node.is_some()) && !admin_of(&p, &pr) {
        return Err(forbidden(
            "only the owner or the person who made the project sets where its runs go",
        ));
    }
    if let Some(list) = b.trusted_authors {
        if !admin_of(&p, &pr) {
            return Err(forbidden(
                "only the owner or the person who made the project sets its trusted authors",
            ));
        }
        pr.trusted_authors = author_names(list)?;
    }
    if let Some(s) = b.sandbox {
        if !admin_of(&p, &pr) {
            return Err(forbidden(
                "only the owner or the person who made the project sets its sandbox",
            ));
        }
        let limits = app
            .deployment()
            .await?
            .map(|d| d.sandbox_limits)
            .unwrap_or_default();
        pr.sandbox = s.checked(&limits).map_err(bad)?;
    }
    if let Some(n) = b.needs {
        pr.needs = n;
    }
    if let Some(n) = b.prefer_node {
        pr.prefer_node = Some(n).filter(|n| !n.is_empty());
    }
    let saved = save_edit(&app, &t, &before, &pr, b.version).await?;
    if let Some(m) = added {
        crate::directory::close(&app, &t, &saved.id, &m, true).await?;
    }
    // The events of a repository that is new in the list count from now.
    let had = |r: &ProjectRepo| {
        before
            .repos
            .iter()
            .any(|o| o.host == r.host && o.name.eq_ignore_ascii_case(&r.name))
    };
    for r in saved.repos.iter().filter(|r| !had(r)) {
        let id = crate::triggers::watermark_id(&saved.id, r.host, &r.name);
        let at = now_ms();
        app.spaces.put(&t, &Watermark { id, at, from: at }).await?;
    }
    Ok(Json(saved))
}

// ---- The audit (see `crate::audit`) ----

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
    State(app): S,
    Me(p): Me,
    Q(f): Q<AuditFilter>,
    Q(at): Q<AuditPlace>,
) -> R<AuditPage> {
    let t = may_audit(&app, &p, &f).await?;
    let cursor = match at.cursor.as_deref() {
        Some(c) => Some(
            ether_data::audit::Cursor::parse(c).ok_or_else(|| bad("this cursor is not valid"))?,
        ),
        None => None,
    };
    let limit = at.limit.unwrap_or(50).clamp(1, 200);
    let names = audit::Names::read(&app, &t).await?;
    let (entries, next) = audit::page(&app, &t, &names, &f, cursor, limit).await?;
    Ok(Json(AuditPage::new(&app, entries, next)))
}

/// All records of the filter as one file.
#[utoipa::path(get, path = "/audit/export", tag = "deployment", params(AuditFilter, AuditFile),
    responses((status = 200, body = String, content_type = "text/csv"), (status = 403, body = ApiError)))]
async fn audit_export(
    State(app): S,
    Me(p): Me,
    Q(f): Q<AuditFilter>,
    Q(file): Q<AuditFile>,
) -> Result<Response, Fail> {
    let t = may_audit(&app, &p, &f).await?;
    let names = audit::Names::read(&app, &t).await?;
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
    let body = audit::export(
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

/// The owner of the deployment, or the person who made the project.
pub(crate) fn admin_of(p: &Person, pr: &Project) -> bool {
    p.owner || pr.admin() == Some(p.id.as_str())
}

/// Archives a project: it becomes read-only and leaves the main project
/// list. Nothing is deleted; its threads, work items and search stay. Only
/// the owner of the deployment or the person who made the project archives
/// it, and only while none of its threads works.
#[utoipa::path(post, path = "/projects/{id}/archive", tag = "projects", params(("id" = String, Path)),
    responses((status = 200, body = Project), (status = 403, body = ApiError), (status = 409, body = ApiError)))]
async fn archive_project(State(app): S, Me(p): Me, Path(id): Path<String>) -> R<Project> {
    Ok(Json(archive(&app, &p, &id).await?))
}

pub(crate) async fn archive(app: &Core, p: &Person, id: &str) -> Result<Project, Fail> {
    let t = team(app).await?;
    let mut pr = app
        .spaces
        .get::<Project>(&t, id)
        .await?
        .ok_or_else(|| not_found("project"))?;
    if !admin_of(p, &pr) {
        return Err(forbidden(
            "only the owner or the person who made the project archives it",
        ));
    }
    if pr.archived.is_some() {
        return Ok(pr);
    }
    let q = Query::List {
        kind: "thread".into(),
        parent: None,
        after: None,
        limit: Some(10_000),
        desc: true,
    };
    let working = app
        .spaces
        .list_q::<Thread>(&t, q)
        .await?
        .into_iter()
        // A helper stops with the thread that it works for.
        .filter(|th| th.project.as_deref() == Some(id) && th.works() && th.helper.is_none())
        .count();
    if working > 0 {
        let what = if working == 1 {
            "1 thread still works".to_string()
        } else {
            format!("{working} threads still work")
        };
        return Err(Fail::new(
            StatusCode::CONFLICT,
            "refused",
            format!("{what} in this project: stop it first, then archive"),
        ));
    }
    pr.archived = Some(now_ms());
    app.spaces.put(&t, &pr).await?;
    Ok(pr)
}

/// Unarchives a project: it is writable again and back in the main list.
#[utoipa::path(post, path = "/projects/{id}/unarchive", tag = "projects", params(("id" = String, Path)),
    responses((status = 200, body = Project), (status = 403, body = ApiError)))]
async fn unarchive_project(State(app): S, Me(p): Me, Path(id): Path<String>) -> R<Project> {
    let t = team(&app).await?;
    let mut pr = app
        .spaces
        .get::<Project>(&t, &id)
        .await?
        .ok_or_else(|| not_found("project"))?;
    if !admin_of(&p, &pr) {
        return Err(forbidden(
            "only the owner or the person who made the project unarchives it",
        ));
    }
    pr.archived = None;
    app.spaces.put(&t, &pr).await?;
    Ok(Json(pr))
}

#[utoipa::path(get, path = "/agents", tag = "agents", responses((status = 200, body = Vec<ListedAgent>)))]
async fn agents(State(app): S, Me(p): Me) -> R<Vec<ListedAgent>> {
    let t = team(&app).await?;
    let ids = readable_ids(&app, &p).await?;
    let all = app.spaces.list::<Agent>(&t, None).await?;
    Ok(Json(progress::of_agents(&app, &t, all, &ids).await?))
}

#[derive(Deserialize, ToSchema)]
pub struct NewAgent {
    pub name: String,
    pub persona: Option<String>,
    pub backend: String,
    pub model: Option<String>,
    pub projects: Vec<String>,
    pub budget_cents: Option<i64>,
}

#[utoipa::path(post, path = "/agents", tag = "agents", request_body = NewAgent,
    responses((status = 200, body = Agent)))]
async fn add_agent(State(app): S, Me(p): Me, Json(b): Json<NewAgent>) -> R<Agent> {
    if !p.owner {
        return Err(forbidden("only an owner can add an agent"));
    }
    let t = team(&app).await?;
    let be = app
        .spaces
        .get::<Backend>(DEPLOYMENT, &b.backend)
        .await?
        .ok_or_else(|| not_found("model"))?;
    if be.is_personal() {
        return Err(bad(
            "a personal model is for its person only: give the agent an API key or an endpoint",
        ));
    }
    let a = Agent {
        version: 0,
        id: new_id("ag"),
        space: t.clone(),
        name: b.name.trim().into(),
        persona: b.persona.unwrap_or_default(),
        model: b.model.unwrap_or(be.default_model),
        backend: be.id,
        projects: b.projects,
        budget_cents: b.budget_cents.unwrap_or(5000),
        spent_cents: 0,
        month: crate::runner::month_of(now_ms()),
        stopped: false,
        created: now_ms(),
        warned: None,
        agent_id: None,
    };
    app.spaces.put(&t, &a).await?;
    Ok(Json(a))
}

#[derive(Deserialize, ToSchema)]
pub struct AgentPatch {
    pub persona: Option<String>,
    pub model: Option<String>,
    pub backend: Option<String>,
    pub projects: Option<Vec<String>>,
    pub budget_cents: Option<i64>,
    /// The kill switch: true stops every run of the agent.
    pub stopped: Option<bool>,
    /// The agent's Microsoft Entra Agent ID: its agent identity and agent
    /// user (from deploy/azure/agent-id-setup.sh). Both empty clears it.
    pub agent_id: Option<AgentIdSetup>,
    /// The `version` of the object when the form opened. If it changed
    /// since, nothing is saved: 409 `changed` with the current object. Leave
    /// it out to save anyway (the last write wins).
    pub version: Option<u64>,
}

#[utoipa::path(patch, path = "/agents/{id}", tag = "agents", params(("id" = String, Path)),
    request_body = AgentPatch, responses((status = 200, body = Agent), (status = 409, body = ChangedError)))]
async fn patch_agent(
    State(app): S,
    Me(p): Me,
    Path(id): Path<String>,
    Json(b): Json<AgentPatch>,
) -> R<Agent> {
    if !p.owner {
        return Err(forbidden("only an owner can change an agent"));
    }
    let t = team(&app).await?;
    let mut a = app
        .spaces
        .get::<Agent>(&t, &id)
        .await?
        .ok_or_else(|| not_found("agent"))?;
    let before = a.clone();
    if let Some(x) = b.persona {
        a.persona = x;
    }
    if let Some(x) = b.model {
        a.model = x;
    }
    if let Some(x) = b.backend {
        let be = app
            .spaces
            .get::<Backend>(DEPLOYMENT, &x)
            .await?
            .ok_or_else(|| not_found("model"))?;
        if be.is_personal() {
            return Err(bad(
                "a personal model is for its person only: give the agent an API key or an endpoint",
            ));
        }
        a.backend = x;
    }
    if let Some(x) = b.projects {
        a.projects = x;
    }
    if let Some(x) = b.budget_cents {
        a.budget_cents = x;
        // Ether stopped it at its budget: a higher budget starts it again.
        let month = crate::runner::month_of(now_ms());
        if a.stopped
            && crate::problems::over_budget(&before, &month)
            && !crate::problems::over_budget(&a, &month)
        {
            a.stopped = false;
        }
    }
    if let Some(x) = b.agent_id {
        let x = AgentIdSetup {
            identity_client_id: x.identity_client_id.trim().to_lowercase(),
            user: x.user.trim().to_string(),
        };
        a.agent_id = if x.identity_client_id.is_empty() && x.user.is_empty() {
            None
        } else {
            ether_sign_in::agent_id::check_setup(&x).map_err(bad)?;
            Some(x)
        };
    }
    if let Some(x) = b.stopped {
        a.stopped = x;
    }
    let saved = save_edit(&app, &t, &before, &a, b.version).await?;
    app.problems.wake();
    Ok(Json(saved))
}

/// What an agent's Agent ID reaches on Azure DevOps.
#[derive(Serialize, ToSchema)]
pub struct AgentIdCheck {
    /// The organization that was asked; with several, all of them, with
    /// commas between.
    pub org: String,
    /// The name that Azure DevOps gives the agent user.
    pub acts_as: String,
    /// The repositories that the agent user can read there, together.
    pub repos: usize,
}

/// Asks Entra for the agent user's token and Azure DevOps who it is: the
/// same tokens as a run's. An owner uses it after the setup, so a mistake
/// shows here and not in the first run.
#[utoipa::path(post, path = "/agents/{id}/check", tag = "agents", params(("id" = String, Path)),
    responses((status = 200, body = AgentIdCheck), (status = 400, body = ApiError)))]
async fn check_agent(State(app): S, Me(p): Me, Path(id): Path<String>) -> R<AgentIdCheck> {
    if !p.owner {
        return Err(forbidden("only an owner can check an agent"));
    }
    let mut orgs: Vec<String> = app
        .spaces
        .list::<GitConn>(DEPLOYMENT, None)
        .await?
        .into_iter()
        .filter(|c| c.host == GitHost::AzureDevops && c.auth == GitAuth::Entra)
        .filter_map(|c| c.org)
        .collect();
    if orgs.is_empty() {
        orgs.extend(app.git_hosts.ado_org());
    }
    let mut seen = HashSet::new();
    orgs.retain(|o| seen.insert(ether_git::ado::org_name(o).to_lowercase()));
    if orgs.is_empty() {
        return Err(bad(
            "connect Azure DevOps first (Settings, Shared Git), or set ETHER_ADO_ORG in Ether's settings on the server",
        ));
    }
    let agent = ActsAs::Agent { agent: id };
    let token = crate::identity::entra_token(&app, &agent, &ether_git::ado::ado_scope())
        .await
        .map_err(|e| bad(Fail::from(e).words()))?;
    let (mut acts_as, mut repos) = (String::new(), 0);
    for org in &orgs {
        let ado = ether_git::ado::Ado::bearer(&app.git_hosts, org, &token);
        let said = |e: ether_git::github::GhError| {
            bad(format!(
                "Entra gave the agent user a token, but Azure DevOps ({org}) refused it: {e}. Give the agent user access there (deploy/azure/ado-grant.sh)"
            ))
        };
        acts_as = ado.login().await.map_err(said)?;
        repos += ado.repos().await.map_err(said)?.len();
    }
    Ok(Json(AgentIdCheck {
        org: orgs.join(", "),
        acts_as,
        repos,
    }))
}

/// The most runs that `GET /agents/{id}/runs` returns.
const AGENT_RUNS: usize = 50;

/// The recent runs of an agent, newest first (at most 50).
/// Only the runs of projects that the signed-in person may read.
#[utoipa::path(get, path = "/agents/{id}/runs", tag = "agents", params(("id" = String, Path)),
    responses((status = 200, body = Vec<Run>), (status = 404, body = ApiError)))]
async fn agent_runs(State(app): S, Me(p): Me, Path(id): Path<String>) -> R<Vec<Run>> {
    let t = team(&app).await?;
    app.spaces
        .get::<Agent>(&t, &id)
        .await?
        .ok_or_else(|| not_found("agent"))?;
    // Agent runs are runs of team projects; a run's parent is its project.
    let mut out = Vec::new();
    for pr in app.spaces.list::<Project>(&t, None).await? {
        if !pr.readable_by(&p) {
            continue;
        }
        let q = Query::List {
            kind: "run".into(),
            parent: Some(pr.id),
            after: None,
            limit: Some(200),
            desc: true,
        };
        out.extend(
            app.spaces
                .list_q::<Run>(&t, q)
                .await?
                .into_iter()
                .filter(|r| matches!(&r.acts_as, ActsAs::Agent { agent } if *agent == id))
                .filter(|r| r.helper.is_none())
                .take(AGENT_RUNS),
        );
    }
    out.sort_by_key(|r| std::cmp::Reverse(r.started));
    out.truncate(AGENT_RUNS);
    Ok(Json(out))
}

// ---- Schedules and event triggers ----

/// A project that the signed-in person may change (a member, or the owner),
/// and that is not archived.
pub(crate) async fn member_project(
    app: &Core,
    p: &Person,
    id: &str,
) -> Result<(String, Project), Fail> {
    let (t, pr) = readable_project(app, p, id).await?;
    writable(&pr)?;
    Ok((t, pr))
}

#[utoipa::path(get, path = "/projects/{id}/schedules", tag = "projects", params(("id" = String, Path)),
    responses((status = 200, body = Vec<Schedule>), (status = 403, body = ApiError)))]
async fn schedules(State(app): S, Me(p): Me, Path(id): Path<String>) -> R<Vec<Schedule>> {
    let (t, _) = readable_project(&app, &p, &id).await?;
    Ok(Json(app.spaces.list::<Schedule>(&t, Some(&id)).await?))
}

#[derive(Deserialize, ToSchema)]
pub struct NewSchedule {
    pub name: String,
    /// The first message of each run's thread.
    pub task: String,
    /// The time between two runs, in minutes (at least 1).
    pub every_minutes: u64,
    /// The first time, in ms. Default: one interval from now.
    pub first: Option<u64>,
    /// Default: run once.
    pub missed: Option<MissedRun>,
}

/// Adds a schedule. Its runs start as the person who adds it, so only a
/// member of the project can.
#[utoipa::path(post, path = "/projects/{id}/schedules", tag = "projects", params(("id" = String, Path)),
    request_body = NewSchedule, responses((status = 200, body = Schedule), (status = 400, body = ApiError)))]
async fn add_schedule(
    State(app): S,
    Me(p): Me,
    Path(id): Path<String>,
    Json(b): Json<NewSchedule>,
) -> R<Schedule> {
    Ok(Json(make_schedule(&app, &p, &id, b, new_id("sch")).await?))
}

/// Makes the schedule with the ID `sid`, once.
pub(crate) async fn make_schedule(
    app: &Core,
    p: &Person,
    id: &str,
    b: NewSchedule,
    sid: String,
) -> Result<Schedule, Fail> {
    let (t, pr) = member_project(app, p, id).await?;
    if let Some(made) = app.spaces.get::<Schedule>(&t, &sid).await? {
        return Ok(made);
    }
    let every_ms = b.every_minutes.saturating_mul(60_000);
    if every_ms < crate::triggers::MIN_EVERY_MS {
        return Err(bad("a schedule runs at most once a minute"));
    }
    if b.task.trim().is_empty() || b.name.trim().is_empty() {
        return Err(bad("give the schedule a name and a task"));
    }
    let now = now_ms();
    let s = Schedule {
        id: sid,
        space: t.clone(),
        project: pr.id,
        name: b.name.trim().into(),
        task: b.task.trim().into(),
        every_ms,
        next: b.first.unwrap_or(now + every_ms),
        missed: b.missed.unwrap_or_default(),
        created_by: p.id.clone(),
        last_run: None,
        created: now,
    };
    app.spaces.insert(&t, &s).await?;
    Ok(s)
}

#[utoipa::path(delete, path = "/projects/{id}/schedules/{sid}", tag = "projects",
    params(("id" = String, Path), ("sid" = String, Path)), responses((status = 204)))]
async fn delete_schedule(
    State(app): S,
    Me(p): Me,
    Path((id, sid)): Path<(String, String)>,
) -> Result<StatusCode, Fail> {
    let (t, _) = member_project(&app, &p, &id).await?;
    app.spaces
        .get::<Schedule>(&t, &sid)
        .await?
        .filter(|s| s.project == id)
        .ok_or_else(|| not_found("schedule"))?;
    app.spaces
        .write(
            &t,
            ether_data::model::Cmd::Delete {
                kind: "schedule".into(),
                id: sid,
            },
        )
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(get, path = "/projects/{id}/triggers", tag = "projects", params(("id" = String, Path)),
    responses((status = 200, body = Vec<Trigger>), (status = 403, body = ApiError)))]
async fn triggers(State(app): S, Me(p): Me, Path(id): Path<String>) -> R<Vec<Trigger>> {
    let (t, _) = readable_project(&app, &p, &id).await?;
    Ok(Json(app.spaces.list::<Trigger>(&t, Some(&id)).await?))
}

#[derive(Deserialize, ToSchema)]
pub struct NewTrigger {
    pub name: String,
    pub on: EventKind,
    /// The first message of each run's thread; the event follows it.
    pub task: String,
    /// Default: deliver late.
    pub late: Option<LateEvent>,
}

/// Adds an event trigger. Events from before it are not delivered.
#[utoipa::path(post, path = "/projects/{id}/triggers", tag = "projects", params(("id" = String, Path)),
    request_body = NewTrigger, responses((status = 200, body = Trigger), (status = 400, body = ApiError)))]
async fn add_trigger(
    State(app): S,
    Me(p): Me,
    Path(id): Path<String>,
    Json(b): Json<NewTrigger>,
) -> R<Trigger> {
    Ok(Json(make_trigger(&app, &p, &id, b, new_id("trg")).await?))
}

/// Makes the trigger with the ID `tid`, once.
pub(crate) async fn make_trigger(
    app: &Core,
    p: &Person,
    id: &str,
    b: NewTrigger,
    tid: String,
) -> Result<Trigger, Fail> {
    let (t, pr) = member_project(app, p, id).await?;
    if let Some(made) = app.spaces.get::<Trigger>(&t, &tid).await? {
        return Ok(made);
    }
    if b.task.trim().is_empty() || b.name.trim().is_empty() {
        return Err(bad("give the trigger a name and a task"));
    }
    let agents = app.spaces.list::<Agent>(&t, None).await?;
    if !crate::triggers::assigned(&pr, &agents) {
        return Err(bad(format!(
            "the agent is not assigned to project {}: an owner adds the project on the agent's page",
            pr.name
        )));
    }
    let tr = Trigger {
        id: tid,
        space: t.clone(),
        project: pr.id,
        name: b.name.trim().into(),
        on: b.on,
        task: b.task.trim().into(),
        late: b.late.unwrap_or_default(),
        created_by: p.id.clone(),
        created: now_ms(),
    };
    app.spaces.insert(&t, &tr).await?;
    Ok(tr)
}

#[utoipa::path(delete, path = "/projects/{id}/triggers/{tid}", tag = "projects",
    params(("id" = String, Path), ("tid" = String, Path)), responses((status = 204)))]
async fn delete_trigger(
    State(app): S,
    Me(p): Me,
    Path((id, tid)): Path<(String, String)>,
) -> Result<StatusCode, Fail> {
    let (t, _) = member_project(&app, &p, &id).await?;
    app.spaces
        .get::<Trigger>(&t, &tid)
        .await?
        .filter(|x| x.project == id)
        .ok_or_else(|| not_found("trigger"))?;
    app.spaces
        .write(
            &t,
            ether_data::model::Cmd::Delete {
                kind: "trigger".into(),
                id: tid,
            },
        )
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// The new issues, work items and PRs from authors who are not trusted:
/// those that wait, newest first.
#[utoipa::path(get, path = "/projects/{id}/outside", tag = "projects", params(("id" = String, Path)),
    responses((status = 200, body = Vec<OutsideItem>), (status = 403, body = ApiError)))]
async fn outside_items(State(app): S, Me(p): Me, Path(id): Path<String>) -> R<Vec<OutsideItem>> {
    let (t, _) = readable_project(&app, &p, &id).await?;
    let mut list = app.spaces.list::<OutsideItem>(&t, Some(&id)).await?;
    list.retain(|i| i.resolved.is_none());
    list.sort_by_key(|i| std::cmp::Reverse(i.at));
    Ok(Json(list))
}

#[derive(Deserialize, ToSchema)]
pub struct OutsideAnswer {
    /// Start a run for each trigger of its kind, as the signed-in person;
    /// false dismisses the item.
    pub start: bool,
}

/// Starts a run for an item from outside by hand, or dismisses it. The agent
/// gets its text marked as data from outside.
#[utoipa::path(post, path = "/projects/{id}/outside/{oid}", tag = "projects",
    params(("id" = String, Path), ("oid" = String, Path)), request_body = OutsideAnswer,
    responses((status = 200, body = OutsideItem), (status = 400, body = ApiError), (status = 403, body = ApiError)))]
async fn answer_outside(
    State(app): S,
    Me(p): Me,
    Path((id, oid)): Path<(String, String)>,
    Json(b): Json<OutsideAnswer>,
) -> R<OutsideItem> {
    let (t, pr) = member_project(&app, &p, &id).await?;
    let mut item = app
        .spaces
        .get::<OutsideItem>(&t, &oid)
        .await?
        .filter(|i| i.project == pr.id)
        .ok_or_else(|| not_found("item"))?;
    if item.resolved.is_some() {
        return Ok(Json(item));
    }
    if b.start {
        let triggers = app.spaces.list::<Trigger>(&t, Some(&pr.id)).await?;
        if !triggers.iter().any(|x| x.on == item.on) {
            return Err(bad(
                "the project has no trigger for this kind of event: add one first",
            ));
        }
        item.threads = crate::outside::start(&app, &pr, &item, &triggers, &p).await?;
    }
    item.resolved = Some(now_ms());
    // Its text is not needed any more; the row stays, so it does not come
    // back.
    item.body = String::new();
    app.spaces.put(&t, &item).await?;
    let held = app.spaces.list::<OutsideItem>(&t, Some(&pr.id)).await?;
    crate::outside::sync_line(&app, &pr, &held, now_ms()).await?;
    Ok(Json(item))
}

// ---- Threads ----

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ThreadFilter {
    /// Only the threads of this project (or a personal space ID).
    pub project: Option<String>,
}

/// A thread as one person sees it in a list.
#[derive(Serialize, ToSchema)]
pub struct ListedThread {
    #[serde(flatten)]
    pub thread: Thread,
    /// The person archived it, and nothing happened in it since. Only this
    /// person's lists leave it out.
    pub archived: bool,
    #[serde(flatten)]
    pub progress: Progress,
}

#[utoipa::path(get, path = "/threads", tag = "threads", params(ThreadFilter),
    responses((status = 200, body = Vec<ListedThread>)))]
async fn threads(State(app): S, Me(p): Me, Q(f): Q<ThreadFilter>) -> R<Vec<ListedThread>> {
    let ids = readable_ids(&app, &p).await?;
    let mut out = Vec::new();
    for space in app.spaces_of(&p).await? {
        if let Some(pr) = &f.project
            && pr.starts_with("me-")
            && *pr != space
        {
            continue;
        }
        let q = Query::List {
            kind: "thread".into(),
            parent: None,
            after: None,
            // An import can bring many threads that no list shows.
            limit: Some(500),
            desc: true,
        };
        match app.spaces.list_q::<Thread>(&space, q).await {
            Ok(list) => out.extend(list.into_iter().filter(|t| !t.unlisted()).take(200)),
            // A personal space can be paused while the team space is on.
            Err(SpaceError::Unavailable(_)) if space == p.space => {}
            Err(e) => return Err(e.into()),
        }
    }
    if let Some(pr) = &f.project
        && !pr.starts_with("me-")
    {
        out.retain(|t| t.project.as_deref() == Some(pr));
    }
    // Only the threads of the projects that the person may read.
    out.retain(|t| in_readable(t.project.as_deref(), &ids));
    out.sort_by_key(|t| std::cmp::Reverse(t.updated));
    let marks: std::collections::BTreeMap<String, ArchivedThread> =
        match app.spaces.list::<ArchivedThread>(&p.space, None).await {
            Ok(l) => l.into_iter().map(|a| (a.id.clone(), a)).collect(),
            Err(SpaceError::Unavailable(_)) => Default::default(),
            Err(e) => return Err(e.into()),
        };
    let mut runs = progress::of_threads(&app, &out).await?;
    let out = out
        .into_iter()
        .map(|thread| ListedThread {
            archived: marks.get(&thread.id).is_some_and(|a| a.holds(&thread)),
            progress: thread
                .run
                .as_ref()
                .and_then(|r| runs.remove(r))
                .unwrap_or_default(),
            thread,
        })
        .collect();
    Ok(Json(out))
}

/// Archives a thread for the person who asks: it leaves their lists until
/// something new happens in it. Nothing is deleted, search still finds it,
/// and other people keep it in their lists.
#[utoipa::path(post, path = "/s/{space}/threads/{id}/archive", tag = "threads",
    params(("space" = String, Path), ("id" = String, Path)),
    responses((status = 200, body = ThreadView), (status = 409, body = ApiError)))]
async fn archive_thread(
    State(app): S,
    Me(p): Me,
    Path((space, id)): Path<(String, String)>,
) -> R<ThreadView> {
    let mut view = thread_view(&app, &p, &space, &id).await?;
    if view.thread.works() {
        return Err(Fail::new(
            StatusCode::CONFLICT,
            "refused",
            "this thread still works or waits for an answer: stop it first, then archive",
        ));
    }
    let mark = ArchivedThread {
        id,
        space,
        seen: view.thread.updated,
        at: now_ms(),
    };
    app.spaces.put(&p.space, &mark).await?;
    view.archived = true;
    Ok(Json(view))
}

/// Puts an archived thread back in the lists of the person who asks.
#[utoipa::path(post, path = "/s/{space}/threads/{id}/unarchive", tag = "threads",
    params(("space" = String, Path), ("id" = String, Path)),
    responses((status = 200, body = ThreadView)))]
async fn unarchive_thread(
    State(app): S,
    Me(p): Me,
    Path((space, id)): Path<(String, String)>,
) -> R<ThreadView> {
    let mut view = thread_view(&app, &p, &space, &id).await?;
    let cmd = ether_data::model::Cmd::Delete {
        kind: ArchivedThread::KIND.into(),
        id,
    };
    app.spaces.write(&p.space, cmd).await?;
    view.archived = false;
    Ok(Json(view))
}

#[derive(Deserialize, ToSchema)]
pub struct NewThread {
    /// A project ID; none means the person's own space.
    pub project: Option<String>,
    /// For a personal thread: the repositories to work on, at most 20, each
    /// with a folder name (the last part of its name) of its own.
    #[serde(default)]
    pub repos: Vec<ThreadRepo>,
    /// One GitHub repository (`owner/name`), for a client of an older version
    /// that sends no `repos`.
    pub repo: Option<String>,
    pub text: String,
    /// A model backend for a personal thread; else the first one.
    pub backend: Option<String>,
    pub model: Option<String>,
    pub from: Option<String>,
    /// For a project thread: the agent that works in it, one that has the
    /// project in its list. None: the agent of the project.
    pub agent: Option<String>,
}

#[derive(Serialize, ToSchema)]
pub struct ThreadView {
    pub thread: Thread,
    /// The person who asks archived it, and nothing happened in it since.
    pub archived: bool,
    pub messages: Vec<Message>,
    pub run: Option<Run>,
    pub steps: Vec<Step>,
    pub project: Option<Project>,
    pub work_item: Option<WorkItem>,
    /// The agents that help the one of this thread, in the order of their
    /// start.
    pub helpers: Vec<crate::helpers::HelperInfo>,
    /// For the thread of a helper: the thread that it works for.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent: Option<crate::helpers::ParentThread>,
}

/// Where a new thread of `p` goes: its space, its project, and for a
/// personal thread its repositories. An error if `p` may not start one
/// there.
pub(crate) async fn place_of(
    app: &Core,
    p: &Person,
    project: Option<&str>,
    agent: Option<&str>,
    repos: &[ThreadRepo],
) -> Result<(String, Option<Project>, Vec<ThreadRepo>), Fail> {
    let (space, project) = match project {
        Some(id) if !id.starts_with("me-") => {
            let (t, pr) = readable_project(app, p, id).await?;
            writable(&pr)?;
            (t, Some(pr))
        }
        _ => {
            // A company's servers hold everyone's space (Entra sign-in).
            if !app.company() && p.space_nodes.as_ref().is_some_and(|l| l.is_empty()) {
                return Err(Fail::new(
                    StatusCode::CONFLICT,
                    "no_space_node",
                    "no node holds your personal space yet: in Settings, My devices, let a node hold it",
                ));
            }
            (p.space.clone(), None)
        }
    };
    if let Some(a) = agent {
        let Some(pr) = &project else {
            return Err(bad(
                "an agent works in a project only: choose a project, or leave out the agent",
            ));
        };
        progress::agent_of(app, &space, a, pr).await?;
    }
    if project.is_some() {
        return Ok((space, project, Vec::new()));
    }
    let mut repos = repos.to_vec();
    for r in &mut repos {
        r.name = repo_name(&r.name);
    }
    check_repos(repos.iter().map(|r| r.name.as_str())).map_err(bad)?;
    Ok((space, None, repos))
}

#[utoipa::path(post, path = "/threads", tag = "threads", request_body = NewThread,
    responses((status = 200, body = ThreadView)))]
async fn new_thread(State(app): S, Me(p): Me, Json(b): Json<NewThread>) -> R<ThreadView> {
    let text = b.text.trim();
    if text.is_empty() {
        return Err(bad("describe the task"));
    }
    let mut repos = b.repos.clone();
    if let (true, Some(name)) = (repos.is_empty(), b.repo.filter(|r| r.contains('/'))) {
        repos.push(ThreadRepo {
            host: GitHost::Github,
            name,
        });
    }
    let (space, project, repos) =
        place_of(&app, &p, b.project.as_deref(), b.agent.as_deref(), &repos).await?;
    let title = crate::runner::title_of(text);
    let now = now_ms();
    let thread = Thread {
        source: None,
        id: new_id("th"),
        space: space.clone(),
        project: project.as_ref().map(|x| x.id.clone()),
        repos,
        title,
        created_by: p.id.clone(),
        worker: String::new(),
        state: ThreadState::Idle,
        run: None,
        work_item: None,
        prs: Vec::new(),
        created: now,
        updated: now,
        quick: false,
        expires: None,
        context: None,
        agent: b.agent,
        imported: None,
        local: None,
        helper: None,
    };
    app.spaces.put(&space, &thread).await?;
    app.add_message(
        &space,
        &thread.id,
        AuthorKind::Person,
        &p.id,
        &p.name,
        text,
        b.from.clone(),
    )
    .await?;
    crate::runner::start_run(&app, &p, &space, &thread.id, b.backend, b.model).await?;
    Ok(Json(thread_view(&app, &p, &space, &thread.id).await?))
}

/// A thread that `p` may read: in the team space or their own, and of a
/// project that they are a member of.
pub(crate) async fn readable_thread(
    app: &Core,
    p: &Person,
    space: &str,
    id: &str,
) -> Result<Thread, Fail> {
    let t = team(app).await?;
    if !app.can_see(p, space, &t) {
        return Err(forbidden("this space is private"));
    }
    let thread = app
        .spaces
        .get::<Thread>(space, id)
        .await?
        .ok_or_else(|| not_found("thread"))?;
    may_read(app, p, thread.project.as_deref()).await?;
    Ok(thread)
}

pub(crate) async fn thread_view(
    app: &Core,
    p: &Person,
    space: &str,
    id: &str,
) -> Result<ThreadView, Fail> {
    let t = team(app).await?;
    let thread = readable_thread(app, p, space, id).await?;
    let messages = app.spaces.every::<Message>(space, Some(id)).await?;
    let run = match &thread.run {
        Some(r) => app.spaces.get::<Run>(space, r).await?,
        None => None,
    };
    let steps = match &thread.run {
        Some(r) => app.spaces.list::<Step>(space, Some(r)).await?,
        None => Vec::new(),
    };
    let project = match &thread.project {
        Some(pid) => app.spaces.get::<Project>(&t, pid).await?,
        None => None,
    };
    let work_item = match &thread.work_item {
        Some(w) => app.spaces.get::<WorkItem>(&t, w).await?,
        None => None,
    };
    let archived = match app.spaces.get::<ArchivedThread>(&p.space, id).await {
        Ok(mark) => mark.is_some_and(|a| a.holds(&thread)),
        // A personal space can be paused while the team space is on.
        Err(SpaceError::Unavailable(_)) => false,
        Err(e) => return Err(e.into()),
    };
    let helpers = crate::helpers::infos(app, space, id).await?;
    let parent = crate::helpers::parent(app, &thread).await?;
    Ok(ThreadView {
        helpers,
        parent,
        archived,
        thread,
        messages,
        run,
        steps,
        project,
        work_item,
    })
}

#[utoipa::path(get, path = "/s/{space}/threads/{id}", tag = "threads",
    params(("space" = String, Path), ("id" = String, Path)), responses((status = 200, body = ThreadView)))]
async fn get_thread(
    State(app): S,
    Me(p): Me,
    Path((space, id)): Path<(String, String)>,
) -> R<ThreadView> {
    Ok(Json(thread_view(&app, &p, &space, &id).await?))
}

#[derive(Deserialize, ToSchema)]
pub struct NewMessage {
    pub text: String,
    pub from: Option<String>,
    /// An ID that the client makes for this message (at most 64 characters).
    /// A second post with the same ID in the same thread, by the same person,
    /// adds nothing and answers the thread as it is: a client can send a
    /// message again after it lost the answer.
    pub client_id: Option<String>,
}

/// Adds a message. While a run works, the message steers it; else it starts
/// a new run in the same thread. A repeated `client_id` adds nothing.
#[utoipa::path(post, path = "/s/{space}/threads/{id}/messages", tag = "threads",
    params(("space" = String, Path), ("id" = String, Path)), request_body = NewMessage,
    responses((status = 200, body = ThreadView)))]
async fn post_message(
    State(app): S,
    Me(p): Me,
    Path((space, id)): Path<(String, String)>,
    Json(b): Json<NewMessage>,
) -> R<ThreadView> {
    let view = thread_view(&app, &p, &space, &id).await?;
    if let Some(pr) = &view.project {
        writable(pr)?;
    }
    if let Some(why) = view.thread.read_only() {
        return Err(Fail::new(StatusCode::CONFLICT, "refused", why));
    }
    let text = b.text.trim();
    if text.is_empty() {
        return Err(bad("write a message"));
    }
    let client_id = b.client_id.filter(|c| !c.is_empty());
    if let Some(c) = &client_id {
        if c.len() > 64 {
            return Err(bad("client_id is longer than 64 characters"));
        }
        let seen = view
            .messages
            .iter()
            .any(|m| m.author_id == p.id && m.client_id.as_deref() == Some(c.as_str()));
        if seen {
            return Ok(Json(view));
        }
    }
    // Refused, not kept: a message must not act on the computer hours later.
    let terminal = match &view.thread.local {
        Some(l) => Some(crate::local_session::terminal(&id, l)?),
        None => None,
    };
    // Such a run has no turn, so nothing would read the message.
    if view
        .run
        .as_ref()
        .is_some_and(|r| r.ship_only && r.state.active())
    {
        return Err(Fail::new(
            StatusCode::CONFLICT,
            "refused",
            "Ether opens the PR of this thread now: send the message again when that is done",
        ));
    }
    let m = Message {
        id: new_id("msg"),
        thread: id.clone(),
        author: AuthorKind::Person,
        author_id: p.id.clone(),
        author_name: p.name.clone(),
        body: text.into(),
        from: b.from,
        client_id,
        created: now_ms(),
        tools: Vec::new(),
    };
    app.put_message(&space, &m).await?;
    if let Some(t) = terminal {
        t.send(ether_api::local::Order::Say { text: text.into() });
        return Ok(Json(thread_view(&app, &p, &space, &id).await?));
    }
    // Read again: the run can have ended since then, and it did not read this
    // message. The next run has the ID that the tick for late messages gives
    // it, so the two never start two runs for one message.
    let run = match &view.run {
        Some(r) => app.spaces.get::<Run>(&space, &r.id).await?,
        None => None,
    };
    match &run {
        None => drop(crate::runner::start_run(&app, &p, &space, &id, None, None).await?),
        Some(r) if !r.state.active() => {
            crate::runner::start_next(&app, &p, r).await?;
        }
        Some(r) if r.state == RunState::NeedsInput => match r.waits_on {
            // The message ends the wait: the run finds it in the thread.
            Some(_) => app.wake_runs.notify_one(),
            None => crate::runner::answer(&app, &space, &r.id, text).await?,
        },
        Some(_) => {}
    }
    Ok(Json(thread_view(&app, &p, &space, &id).await?))
}

/// Opens the PR (or updates the open one) with the changes that the thread
/// keeps. It starts a run that ships them with no turn of the model. For the
/// people who can send a message in the thread. 409 while the thread works,
/// or when it keeps no changes.
#[utoipa::path(post, path = "/s/{space}/threads/{id}/pr", tag = "threads",
    params(("space" = String, Path), ("id" = String, Path)),
    responses((status = 200, body = ThreadView), (status = 403, body = ApiError), (status = 409, body = ApiError)))]
async fn open_thread_pr(
    State(app): S,
    Me(p): Me,
    Path((space, id)): Path<(String, String)>,
) -> R<ThreadView> {
    let view = thread_view(&app, &p, &space, &id).await?;
    if let Some(pr) = &view.project {
        writable(pr)?;
    }
    if let Some(why) = view.thread.read_only() {
        return Err(Fail::new(StatusCode::CONFLICT, "refused", why));
    }
    crate::runner::open_pr(&app, &p, &space, &id)
        .await
        .map_err(|e| match e {
            SpaceError::Refused(w) => Fail::new(StatusCode::CONFLICT, "refused", w),
            e => e.into(),
        })?;
    Ok(Json(thread_view(&app, &p, &space, &id).await?))
}

#[utoipa::path(post, path = "/s/{space}/threads/{id}/stop", tag = "threads",
    params(("space" = String, Path), ("id" = String, Path)), responses((status = 200, body = ThreadView)))]
async fn stop_thread(
    State(app): S,
    Me(p): Me,
    Path((space, id)): Path<(String, String)>,
) -> R<ThreadView> {
    let view = thread_view(&app, &p, &space, &id).await?;
    if let Some(l) = &view.thread.local {
        crate::local_session::terminal(&id, l)?.send(ether_api::local::Order::Stop);
        return Ok(Json(view));
    }
    if let Some(r) = view.run {
        crate::runner::request_stop(&app, &space, &r.id).await?;
    }
    Ok(Json(thread_view(&app, &p, &space, &id).await?))
}

// ---- Quick chats ----

#[derive(Deserialize, ToSchema)]
pub struct NewQuickChat {
    pub text: String,
    /// The page that the person asks from, in words ("Billing · Work board
    /// · 29 items"). At most 200 characters are kept.
    pub context: Option<String>,
    /// A model backend; else the person's first one.
    pub backend: Option<String>,
    pub model: Option<String>,
    pub from: Option<String>,
}

/// The person's open quick chats, newest first. A quick chat is a thread of
/// the person's own space that closes 24 h after its last message.
#[utoipa::path(get, path = "/quick", tag = "threads",
    responses((status = 200, body = Vec<Thread>)))]
async fn quick_chats(State(app): S, Me(p): Me) -> R<Vec<Thread>> {
    match crate::quick::open_in(&app, &p.space, app.now()).await {
        Ok(list) => Ok(Json(list)),
        // The personal space can be paused while the team space is on.
        Err(SpaceError::Unavailable(_)) => Ok(Json(Vec::new())),
        Err(e) => Err(e.into()),
    }
}

/// Starts a quick chat with the Assistant in the person's own space: a
/// thread with `quick` set and the page context, and a run.
#[utoipa::path(post, path = "/quick", tag = "threads", request_body = NewQuickChat,
    responses((status = 200, body = ThreadView)))]
async fn new_quick_chat(State(app): S, Me(p): Me, Json(b): Json<NewQuickChat>) -> R<ThreadView> {
    let text = b.text.trim();
    if text.is_empty() {
        return Err(bad("write a question"));
    }
    let now = app.now();
    let space = p.space.clone();
    let thread = Thread {
        id: new_id("th"),
        space: space.clone(),
        project: None,
        repos: Vec::new(),
        title: crate::runner::title_of(text),
        created_by: p.id.clone(),
        worker: String::new(),
        state: ThreadState::Idle,
        run: None,
        work_item: None,
        prs: Vec::new(),
        created: now,
        updated: now,
        source: None,
        quick: true,
        expires: Some(ether_core::facts::expires_after(now)),
        context: crate::quick::clean_context(b.context.as_deref()),
        agent: None,
        imported: None,
        local: None,
        helper: None,
    };
    app.spaces.put(&space, &thread).await?;
    app.add_message(
        &space,
        &thread.id,
        AuthorKind::Person,
        &p.id,
        &p.name,
        text,
        b.from.clone(),
    )
    .await?;
    crate::runner::start_run(&app, &p, &space, &thread.id, b.backend, b.model).await?;
    Ok(Json(thread_view(&app, &p, &space, &thread.id).await?))
}

/// Keeps a quick chat as a thread of the person's space: it no longer
/// closes by itself, and it is in the thread lists. A thread that is not a
/// quick chat (any more) stays as it is.
#[utoipa::path(post, path = "/quick/{id}/keep", tag = "threads", params(("id" = String, Path)),
    responses((status = 200, body = ThreadView), (status = 404, body = ApiError)))]
async fn keep_quick_chat(State(app): S, Me(p): Me, Path(id): Path<String>) -> R<ThreadView> {
    let space = p.space.clone();
    let t = app
        .spaces
        .get::<Thread>(&space, &id)
        .await?
        .ok_or_else(|| not_found("quick chat"))?;
    if t.quick {
        crate::quick::keep(&app, &space, &id).await?;
    }
    Ok(Json(thread_view(&app, &p, &space, &id).await?))
}

#[derive(Serialize, ToSchema)]
pub struct Diff {
    /// The changes of all repositories as one text.
    pub text: String,
    /// One for each repository with a change.
    pub repos: Vec<RepoDiff>,
}

/// The change of one repository of a run against its base.
#[derive(Serialize, ToSchema)]
pub struct RepoDiff {
    pub host: GitHost,
    pub name: String,
    pub folder: String,
    pub text: String,
}

#[utoipa::path(get, path = "/s/{space}/runs/{id}/diff", tag = "threads",
    params(("space" = String, Path), ("id" = String, Path)), responses((status = 200, body = Diff)))]
async fn run_diff(State(app): S, Me(p): Me, Path((space, id)): Path<(String, String)>) -> R<Diff> {
    let t = team(&app).await?;
    if !app.can_see(&p, &space, &t) {
        return Err(forbidden("this space is private"));
    }
    let run = app
        .spaces
        .get::<Run>(&space, &id)
        .await?
        .ok_or_else(|| not_found("run"))?;
    may_read(&app, &p, run.project.as_deref()).await?;
    let v = app
        .spaces
        .query(
            &space,
            Query::Get {
                kind: "diff".into(),
                id,
            },
        )
        .await?;
    let text = |e: &Value| e["text"].as_str().unwrap_or_default().to_string();
    let mut repos = Vec::new();
    for e in crate::runner::diff_repos(&v, &run) {
        let Some(r) = run.repos.iter().find(|r| e["name"] == r.name.as_str()) else {
            continue;
        };
        if !text(&e).trim().is_empty() {
            repos.push(RepoDiff {
                host: r.host,
                name: r.name.clone(),
                folder: r.folder.clone(),
                text: text(&e),
            });
        }
    }
    Ok(Json(Diff {
        // A run with no repository can have a text only as seed data.
        text: match repos.is_empty() {
            true => text(&v),
            false => repos.iter().map(|r| r.text.as_str()).collect(),
        },
        repos,
    }))
}

#[derive(Deserialize, ToSchema)]
pub struct PrPatch {
    pub auto_fix: bool,
    /// The repository of the PR (its name); none: every PR of the run.
    pub repo: Option<String>,
}

#[derive(Serialize, ToSchema)]
pub struct GatewayCalls {
    /// The calls of the run on the model gateway, over all its resumes.
    pub count: u64,
    /// The last calls (at most 500), newest first.
    pub calls: Vec<ether_data::types::GatewayCall>,
    /// The Git calls of the run on the Git route (`/git`), over all its
    /// resumes.
    pub git_count: u64,
    /// The last Git calls (at most 500), newest first.
    pub git: Vec<ether_data::types::GitCall>,
}

/// The audit records of a run's calls on the model gateway and on the Git
/// route: what was called, sizes, status and time of each, never a header
/// or a body.
#[utoipa::path(get, path = "/s/{space}/runs/{id}/gateway", tag = "threads",
    params(("space" = String, Path), ("id" = String, Path)), responses((status = 200, body = GatewayCalls)))]
async fn run_gateway(
    State(app): S,
    Me(p): Me,
    Path((space, id)): Path<(String, String)>,
) -> R<GatewayCalls> {
    let t = team(&app).await?;
    if !app.can_see(&p, &space, &t) {
        return Err(forbidden("this space is private"));
    }
    let run = app
        .spaces
        .get::<Run>(&space, &id)
        .await?
        .ok_or_else(|| not_found("run"))?;
    may_read(&app, &p, run.project.as_deref()).await?;
    let v = app
        .spaces
        .query(
            &space,
            Query::List {
                kind: "gwcall".into(),
                parent: Some(id.clone()),
                after: None,
                limit: Some(500),
                desc: true,
            },
        )
        .await?;
    let calls: Vec<ether_data::types::GatewayCall> = serde_json::from_value(v).unwrap_or_default();
    let v = app
        .spaces
        .query(
            &space,
            Query::List {
                kind: "gitcall".into(),
                parent: Some(id),
                after: None,
                limit: Some(500),
                desc: true,
            },
        )
        .await?;
    let git: Vec<ether_data::types::GitCall> = serde_json::from_value(v).unwrap_or_default();
    Ok(Json(GatewayCalls {
        count: calls.first().map(|c| c.seq).unwrap_or(0),
        calls,
        git_count: git.first().map(|c| c.seq).unwrap_or(0),
        git,
    }))
}

#[utoipa::path(post, path = "/s/{space}/runs/{id}/auto-fix", tag = "threads",
    params(("space" = String, Path), ("id" = String, Path)), request_body = PrPatch,
    responses((status = 200, body = Run)))]
async fn set_auto_fix(
    State(app): S,
    Me(p): Me,
    Path((space, id)): Path<(String, String)>,
    Json(b): Json<PrPatch>,
) -> R<Run> {
    let t = team(&app).await?;
    if !app.can_see(&p, &space, &t) {
        return Err(forbidden("this space is private"));
    }
    let mut run = app
        .spaces
        .get::<Run>(&space, &id)
        .await?
        .ok_or_else(|| not_found("run"))?;
    may_read(&app, &p, run.project.as_deref()).await?;
    writable_thread(&app, run.project.as_deref()).await?;
    let mut set = Vec::new();
    for r in &mut run.repos {
        let mine = b.repo.as_ref().is_none_or(|n| *n == r.name);
        if let Some(pr) = r.pr.as_mut().filter(|_| mine) {
            pr.auto_fix = b.auto_fix;
            set.push(json!({"host": r.host, "name": r.name, "pr": pr}));
        }
    }
    if set.is_empty() {
        return Err(bad("the run has no PR yet"));
    }
    app.spaces
        .patch::<Run>(&space, &id, json!({"repos": {"set": set}}))
        .await?;
    Ok(Json(run))
}

// ---- Search ----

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
    pub fn filter(&self) -> Result<crate::recall::Filter, String> {
        Ok(crate::recall::Filter {
            q: self.q.clone(),
            from: match &self.from {
                Some(v) if !v.trim().is_empty() => Some(crate::recall::parse_time(v, false)?),
                _ => None,
            },
            to: match &self.to {
                Some(v) if !v.trim().is_empty() => Some(crate::recall::parse_time(v, true)?),
                _ => None,
            },
            space: self.space.clone(),
            kinds: crate::recall::parse_kinds(self.kind.as_deref().unwrap_or_default())?,
            limit: self.limit,
        })
    }
}

impl From<crate::recall::RecallError> for Fail {
    fn from(e: crate::recall::RecallError) -> Self {
        match e {
            crate::recall::RecallError::Bad(w) => bad(w),
            crate::recall::RecallError::Forbidden(w) => forbidden(w),
            crate::recall::RecallError::Space(e) => e.into(),
        }
    }
}

/// Searches every space that you can read now: your own space and the
/// projects that you are a member of, archived ones included. Each hit links
/// to its thread.
#[utoipa::path(get, path = "/search", tag = "search", params(SearchParams),
    responses((status = 200, body = crate::recall::SearchResult), (status = 400, body = ApiError),
        (status = 403, body = ApiError)))]
async fn search(State(app): S, Me(p): Me, Q(q): Q<SearchParams>) -> R<crate::recall::SearchResult> {
    let f = q.filter().map_err(bad)?;
    Ok(Json(crate::recall::search(&app, &p, &f).await?))
}

// ---- Work ----

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct WorkFilter {
    pub project: Option<String>,
}

/// The work items of the projects that the signed-in person may read.
#[utoipa::path(get, path = "/work", tag = "work", params(WorkFilter),
    responses((status = 200, body = Vec<ListedItem>)))]
async fn work(State(app): S, Me(p): Me, Q(f): Q<WorkFilter>) -> R<Vec<ListedItem>> {
    let t = team(&app).await?;
    let ids = readable_ids(&app, &p).await?;
    let mut items = app
        .spaces
        .list::<WorkItem>(&t, f.project.as_deref())
        .await?;
    items.retain(|i| ids.contains(&i.project));
    items.reverse();
    Ok(Json(progress::of_items(&app, &t, items).await?))
}

#[derive(Deserialize, ToSchema)]
pub struct NewWorkItem {
    pub project: String,
    pub title: String,
    pub body: Option<String>,
    /// Start a run for it at once.
    #[serde(default)]
    pub start: bool,
    /// An agent that may work in the project, or a person who may read it.
    pub assignee: Option<Assignee>,
}

#[utoipa::path(post, path = "/work", tag = "work", request_body = NewWorkItem,
    responses((status = 200, body = WorkItem)))]
async fn add_work(State(app): S, Me(p): Me, Json(b): Json<NewWorkItem>) -> R<WorkItem> {
    let (t, pr) = readable_project(&app, &p, &b.project).await?;
    if let Some(a) = &b.assignee {
        progress::check_assignee(&app, &t, &pr, a).await?;
    }
    let new = ItemText {
        title: b.title,
        body: b.body.unwrap_or_default(),
        assignee: b.assignee,
        by: Some(p.id.clone()),
    };
    let item = make_item(&app, &t, pr, new, new_id("wi")).await?;
    if b.start {
        let (item, _) = start_item(&app, &p, &t, item).await?;
        return Ok(Json(item));
    }
    Ok(Json(item))
}

/// What a new work item starts with. `by`: the person who adds it.
pub(crate) struct ItemText {
    pub title: String,
    pub body: String,
    pub assignee: Option<Assignee>,
    pub by: Option<String>,
}

/// Makes the work item with the ID `id` in the project, once. The number
/// and the item go in one write.
pub(crate) async fn make_item(
    app: &Core,
    t: &str,
    pr: Project,
    new: ItemText,
    id: String,
) -> Result<WorkItem, Fail> {
    use ether_data::model::{Cmd, insert_cmd, patch_cmd};
    writable(&pr)?;
    if let Some(made) = app.spaces.get::<WorkItem>(t, &id).await? {
        return Ok(made);
    }
    let n = pr.next_item;
    let now = now_ms();
    let item = WorkItem {
        version: 0,
        id,
        project: pr.id.clone(),
        key: format!("{}-{n}", pr.key),
        title: new.title.trim().into(),
        body: new.body,
        state: ItemState::Todo,
        thread: None,
        prs: Vec::new(),
        created: now,
        updated: now,
        assignee: new.assignee,
        created_by: new.by,
        source: None,
    };
    let cmds = vec![
        insert_cmd(&item),
        patch_cmd::<Project>(&pr.id, json!({"next_item": n + 1})),
    ];
    let effects = Vec::new();
    match app.spaces.write(t, Cmd::Batch { cmds, effects }).await {
        // The same request on another node made it just now.
        Err(SpaceError::Refused(w)) => match app.spaces.get(t, &item.id).await? {
            Some(made) => Ok(made),
            None => Err(bad(w)),
        },
        r => r.map(|_| item).map_err(Fail::from),
    }
}

/// Starts a thread and a run for a work item. Returns the item and the ID of
/// the new thread (in the team space).
async fn start_item(
    app: &Core,
    p: &Person,
    t: &str,
    mut item: WorkItem,
) -> Result<(WorkItem, String), Fail> {
    if item.thread.is_some() {
        return Err(bad("the work item has a thread"));
    }
    let project = app
        .spaces
        .get::<Project>(t, &item.project)
        .await?
        .ok_or_else(|| not_found("project"))?;
    // The agent that has the item works on it. With no assignee, the item
    // goes to the agent of the project.
    let chosen = match &item.assignee {
        Some(Assignee::Agent { agent }) => Some(agent.clone()),
        _ => None,
    };
    if let Some(a) = &chosen {
        progress::agent_of(app, t, a, &project).await?;
    }
    if let (None, ActsAs::Agent { agent }) = (&item.assignee, &project.acts_as) {
        item.assignee = Some(Assignee::Agent {
            agent: agent.clone(),
        });
    }
    let now = now_ms();
    let text = if item.body.is_empty() {
        format!("{}\n\nWork item {}.", item.title, item.key)
    } else {
        format!("{}\n\n{}\n\nWork item {}.", item.title, item.body, item.key)
    };
    let source = item.source.as_ref().filter(|s| s.live);
    let thread = Thread {
        source: source.map(crate::work_source::source_ref),
        id: new_id("th"),
        space: t.into(),
        project: Some(item.project.clone()),
        repos: Vec::new(),
        title: item.title.clone(),
        created_by: p.id.clone(),
        worker: String::new(),
        state: ThreadState::Idle,
        run: None,
        work_item: Some(item.id.clone()),
        prs: Vec::new(),
        created: now,
        updated: now,
        quick: false,
        expires: None,
        context: None,
        agent: chosen,
        imported: None,
        local: None,
        helper: None,
    };
    app.spaces.put(t, &thread).await?;
    app.add_message(
        t,
        &thread.id,
        AuthorKind::Person,
        &p.id,
        &p.name,
        &text,
        None,
    )
    .await?;
    item.thread = Some(thread.id.clone());
    item.state = match source {
        Some(s) => crate::work_source::shown(s.column, true, &item.prs),
        None => ItemState::Doing,
    };
    item.updated = now;
    app.spaces.put(t, &item).await?;
    crate::runner::start_run(app, p, t, &thread.id, None, None).await?;
    Ok((item, thread.id))
}

/// Starts a thread for the work item, and returns it like `POST /threads`.
#[utoipa::path(post, path = "/work/{id}/start", tag = "work", params(("id" = String, Path)),
    responses((status = 200, body = ThreadView), (status = 400, body = ApiError)))]
async fn start_work(State(app): S, Me(p): Me, Path(id): Path<String>) -> R<ThreadView> {
    let t = team(&app).await?;
    let item = app
        .spaces
        .get::<WorkItem>(&t, &id)
        .await?
        .ok_or_else(|| not_found("work item"))?;
    may_read(&app, &p, Some(&item.project)).await?;
    writable_thread(&app, Some(&item.project)).await?;
    let (_, thread) = start_item(&app, &p, &t, item).await?;
    Ok(Json(thread_view(&app, &p, &t, &thread).await?))
}

#[derive(Deserialize, ToSchema)]
pub struct WorkPatch {
    pub title: Option<String>,
    pub body: Option<String>,
    pub state: Option<ItemState>,
    /// An agent that may work in the project, or a person who may read it.
    pub assignee: Option<Assignee>,
    /// `true`: the item goes to nobody.
    pub unassign: Option<bool>,
    /// The `version` of the object when the form opened. If it changed
    /// since, nothing is saved: 409 `changed` with the current object. Leave
    /// it out to save anyway (the last write wins).
    pub version: Option<u64>,
}

#[utoipa::path(patch, path = "/work/{id}", tag = "work", params(("id" = String, Path)),
    request_body = WorkPatch, responses((status = 200, body = WorkItem), (status = 409, body = ChangedError)))]
async fn patch_work(
    State(app): S,
    Me(p): Me,
    Path(id): Path<String>,
    Json(b): Json<WorkPatch>,
) -> R<WorkItem> {
    let t = team(&app).await?;
    let mut item = app
        .spaces
        .get::<WorkItem>(&t, &id)
        .await?
        .ok_or_else(|| not_found("work item"))?;
    may_read(&app, &p, Some(&item.project)).await?;
    writable_thread(&app, Some(&item.project)).await?;
    let before = item.clone();
    if item.is_copy() && (b.title.is_some() || b.body.is_some() || b.state.is_some()) {
        return Err(bad(crate::work_source::CHANGE_THERE));
    }
    if let Some(x) = b.title {
        item.title = x;
    }
    if let Some(x) = b.body {
        item.body = x;
    }
    if let Some(x) = b.state {
        item.state = x;
    }
    if let Some(a) = b.assignee {
        let (_, project) = readable_project(&app, &p, &item.project).await?;
        progress::check_assignee(&app, &t, &project, &a).await?;
        item.assignee = Some(a);
    }
    if b.unassign == Some(true) {
        item.assignee = None;
    }
    item.updated = now_ms();
    Ok(Json(save_edit(&app, &t, &before, &item, b.version).await?))
}

// ---- Inbox ----

#[utoipa::path(get, path = "/inbox", tag = "inbox", responses((status = 200, body = Vec<InboxItem>)))]
async fn inbox(State(app): S, Me(p): Me) -> R<Vec<InboxItem>> {
    let t = team(&app).await?;
    let projects = app.spaces.list::<Project>(&t, None).await?;
    let mut out = Vec::new();
    for space in app.spaces_of(&p).await? {
        let q = Query::List {
            kind: "inbox".into(),
            parent: None,
            after: None,
            limit: Some(200),
            desc: true,
        };
        match app.spaces.list_q::<InboxItem>(&space, q).await {
            Ok(list) => out.extend(list),
            Err(SpaceError::Unavailable(_)) if space == p.space => {}
            Err(e) => return Err(e.into()),
        }
    }
    out.retain(|i| shows(i, &p, &projects));
    out.sort_by_key(|t| std::cmp::Reverse(t.created));
    Ok(Json(out))
}

/// Whether the Inbox of `p` shows the item, if they see its space.
pub(crate) fn shows(i: &InboxItem, p: &Person, projects: &[Project]) -> bool {
    i.person.as_ref().is_none_or(|x| *x == p.id)
        // A new member does not get their own request.
        && i.asker.as_ref() != Some(&p.id)
        && i.project.as_ref().is_none_or(|id| {
            projects.iter().any(|pr| pr.id == *id && pr.readable_by(p))
        })
}

#[derive(Deserialize, ToSchema)]
pub struct InboxAnswer {
    /// An answer to a question, or an option of the item. None dismisses it.
    pub answer: Option<String>,
    /// Snooze until this time (ms) instead.
    pub snooze_until: Option<u64>,
}

#[utoipa::path(post, path = "/s/{space}/inbox/{id}", tag = "inbox",
    params(("space" = String, Path), ("id" = String, Path)), request_body = InboxAnswer,
    responses((status = 200, body = InboxItem)))]
async fn answer_inbox(
    State(app): S,
    Me(p): Me,
    Path((space, id)): Path<(String, String)>,
    Json(b): Json<InboxAnswer>,
) -> R<InboxItem> {
    let t = team(&app).await?;
    if !app.can_see(&p, &space, &t) {
        return Err(forbidden("this space is private"));
    }
    let mut item = app
        .spaces
        .get::<InboxItem>(&space, &id)
        .await?
        .filter(|i| i.person.as_ref().is_none_or(|x| *x == p.id))
        .ok_or_else(|| not_found("inbox item"))?;
    may_read(&app, &p, item.project.as_deref()).await?;
    if item.resolved.is_some() {
        // Answered before (another device, a second click): once is enough.
        return Ok(Json(item));
    }
    if b.answer.is_some() {
        writable_thread(&app, item.project.as_deref()).await?;
    }
    if let Some(until) = b.snooze_until {
        item.snoozed_until = Some(until);
    } else {
        if item.kind == InboxKind::Join {
            crate::directory::answered(&app, &item, b.answer.as_deref()).await?;
        }
        item.answer = b.answer.clone();
        item.resolved = Some(now_ms());
        if let (Some(run), Some(a)) = (&item.run, &b.answer) {
            match item.kind {
                InboxKind::Question => {
                    if let Some(th) = &item.thread {
                        app.add_message(&space, th, AuthorKind::Person, &p.id, &p.name, a, None)
                            .await?;
                    }
                    crate::runner::answer(&app, &space, run, a).await?;
                }
                InboxKind::Failed
                    if a == ether_data::failure::RETRY
                        || a.starts_with(ether_data::failure::RETRY_WITH) =>
                {
                    let more = a != ether_data::failure::RETRY;
                    crate::runner::retry(&app, &p, &space, run, more).await?;
                }
                _ => {}
            }
        }
        if let (InboxKind::Problem, Some(key), Some("Retry")) =
            (item.kind, &item.effect, b.answer.as_deref())
        {
            crate::outbox::retry(&app, &space, key).await?;
        }
    }
    app.spaces.put(&space, &item).await?;
    Ok(Json(item))
}

// ---- Storage ----

/// Where the data of the deployment lives (owner only). Never with a secret.
#[utoipa::path(get, path = "/deployment/storage", tag = "setup",
    responses((status = 200, body = ether_api::storage::StorageInfo), (status = 403, body = ApiError)))]
async fn storage_info(State(app): S, Me(p): Me) -> R<ether_api::storage::StorageInfo> {
    if !p.owner {
        return Err(forbidden("only an owner can see the storage"));
    }
    Ok(Json(crate::storage::info(&app).await))
}

/// Tests a storage location and its credential: write, conditional write,
/// list, read, delete and a lease, under a temporary prefix. The answer says
/// what failed; the credential is not kept.
#[utoipa::path(post, path = "/deployment/storage/test", tag = "setup",
    request_body = ether_api::storage::Candidate,
    responses((status = 200, body = ether_api::storage::CheckReport), (status = 400, body = ApiError), (status = 403, body = ApiError)))]
async fn storage_test(
    State(app): S,
    Me(p): Me,
    Json(c): Json<ether_api::storage::Candidate>,
) -> R<ether_api::storage::CheckReport> {
    if !p.owner {
        return Err(forbidden("only an owner can test storage"));
    }
    Ok(Json(
        crate::storage::test(&c, &app.storage.ctx())
            .await
            .map_err(bad)?,
    ))
}

/// The issuer key of a node, as `ether issuer-key` prints it.
#[derive(Deserialize, ToSchema)]
struct TrustKey {
    key: String,
}

/// The node whose issuer key is now published.
#[derive(Serialize, ToSchema)]
struct TrustedKey {
    node: String,
}

/// Publishes the issuer key of a node that could not publish it itself (a
/// new node that knew no peer). The key must be signed by a member of this
/// deployment. Needed only for a store with Entra federation.
#[utoipa::path(post, path = "/deployment/storage/issuer-keys", tag = "setup",
    request_body = TrustKey,
    responses((status = 200, body = TrustedKey), (status = 400, body = ApiError), (status = 403, body = ApiError)))]
async fn storage_trust_key(State(app): S, Me(p): Me, Json(t): Json<TrustKey>) -> R<TrustedKey> {
    if !p.owner {
        return Err(forbidden("only an owner can publish an issuer key"));
    }
    let k = crate::issuer::trust(&app, &t.key).await.map_err(bad)?;
    Ok(Json(TrustedKey { node: k.node }))
}

/// An issuer document, public by design, with a short cache life.
fn issuer_doc(v: Value) -> Response {
    (
        [
            ("content-type", "application/json".to_string()),
            (
                "cache-control",
                format!("public, max-age={}", crate::issuer::CACHE_SECONDS),
            ),
        ],
        v.to_string(),
    )
        .into_response()
}

async fn openid_configuration(State(app): S) -> Response {
    match app.storage.issuer() {
        Some(i) => issuer_doc(i.discovery()),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn jwks(State(app): S) -> Response {
    match app.storage.issuer() {
        Some(i) => issuer_doc(i.jwks(&app.spaces.mesh().removals())),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

/// Starts moving the store (the bucket and the referee) to a new location.
/// Poll `GET /deployment/storage` for its state; a failed move leaves the
/// old store in use.
#[utoipa::path(post, path = "/deployment/storage/move", tag = "setup",
    request_body = ether_api::storage::Candidate,
    responses((status = 200, body = ether_api::storage::MoveState), (status = 400, body = ApiError), (status = 403, body = ApiError)))]
async fn storage_move(
    State(app): S,
    Me(p): Me,
    Json(c): Json<ether_api::storage::Candidate>,
) -> R<ether_api::storage::MoveState> {
    if !p.owner {
        return Err(forbidden("only an owner can move the storage"));
    }
    Ok(Json(app.storage.start(&c).map_err(bad)?))
}

// ---- Nodes ----

// ---- Updates ----

/// A change to the update settings; fields left out stay.
#[derive(Deserialize, ToSchema)]
pub struct UpdateSettingsPatch {
    pub source: Option<ether_config::updates::UpdateSource>,
    pub policy: Option<ether_config::updates::UpdatePolicy>,
    pub channel: Option<ether_release::Channel>,
    /// Extra trusted public keys (base64): the whole list.
    pub keys: Option<Vec<String>>,
    /// The `version` of the object when the form opened. If it changed
    /// since, nothing is saved: 409 `changed` with the current object. Leave
    /// it out to save anyway (the last write wins).
    pub version: Option<u64>,
}

/// The update settings of the deployment.
#[utoipa::path(get, path = "/deployment/updates", tag = "updates",
    responses((status = 200, body = ether_config::updates::UpdateSettings)))]
async fn update_settings(State(app): S, _me: Me) -> R<ether_config::updates::UpdateSettings> {
    Ok(Json(app.updater.settings(&app).await?))
}

/// Changes the update settings (owner).
#[utoipa::path(patch, path = "/deployment/updates", tag = "updates", request_body = UpdateSettingsPatch,
    responses((status = 200, body = ether_config::updates::UpdateSettings), (status = 403, body = ApiError), (status = 409, body = ChangedError)))]
async fn patch_update_settings(
    State(app): S,
    Me(p): Me,
    Json(b): Json<UpdateSettingsPatch>,
) -> R<ether_config::updates::UpdateSettings> {
    if !p.owner {
        return Err(forbidden("only an owner can change how Ether updates"));
    }
    let mut s = app.updater.settings(&app).await?;
    let before = s.clone();
    if let Some(src) = b.source {
        s.source = src;
    }
    if let Some(pol) = b.policy {
        s.policy = pol;
    }
    if let Some(c) = b.channel {
        s.channel = c;
    }
    if let Some(k) = b.keys {
        s.keys = k.into_iter().map(|k| k.trim().to_string()).collect();
    }
    if let ether_config::updates::UpdateSource::Mirror { url } = &mut s.source {
        *url = url.trim().to_string();
    }
    s.check().map_err(bad)?;
    s.updated = now_ms();
    let s = save_edit(&app, DEPLOYMENT, &before, &s, b.version).await?;
    app.updater.wake.notify_one();
    Ok(Json(s))
}

/// In a company's deployment only an owner sees its services (see
/// [`crate::system`]).
fn may_see_services(app: &Core, p: &Person) -> Result<(), Fail> {
    if app.company() && !p.owner {
        return Err(forbidden("only an owner can see the system"));
    }
    Ok(())
}

/// The state of a company's deployment (Microsoft Entra sign-in), for its
/// owners: the services, the sandboxes, the store and the problems. A
/// personal deployment has `GET /nodes` instead.
#[utoipa::path(get, path = "/system", tag = "nodes",
    responses((status = 200, body = crate::system::SystemView), (status = 403, body = ApiError), (status = 404, body = ApiError)))]
async fn system(State(app): S, Me(p): Me) -> R<crate::system::SystemView> {
    if !app.company() {
        return Err(not_found("system view"));
    }
    may_see_services(&app, &p)?;
    Ok(Json(crate::system::view(&app).await))
}

/// The update state of every node (with Microsoft Entra sign-in: owners
/// only).
#[utoipa::path(get, path = "/updates", tag = "updates",
    responses((status = 200, body = Vec<ether_install::update::NodeUpdate>), (status = 403, body = ApiError)))]
async fn updates(State(app): S, Me(p): Me) -> R<Vec<ether_install::update::NodeUpdate>> {
    may_see_services(&app, &p)?;
    Ok(Json(
        app.spaces
            .list::<ether_install::update::NodeUpdate>(DEPLOYMENT, None)
            .await?,
    ))
}

/// Asks the update source now: this node at once, the others at their
/// next turn (within a minute).
#[utoipa::path(post, path = "/updates/check", tag = "updates",
    responses((status = 200, body = Vec<ether_install::update::NodeUpdate>), (status = 403, body = ApiError)))]
async fn check_updates(State(app): S, Me(p): Me) -> R<Vec<ether_install::update::NodeUpdate>> {
    may_see_services(&app, &p)?;
    let now = now_ms();
    let mut ask = app
        .spaces
        .get::<ether_install::update::UpdateAsk>(DEPLOYMENT, ether_config::updates::SETTINGS_ID)
        .await?
        .unwrap_or_default();
    ask.check = now;
    app.spaces.put(DEPLOYMENT, &ask).await?;
    app.updater.check_now(&app, now).await;
    updates(State(app), Me(p)).await
}

#[derive(Deserialize, ToSchema)]
pub struct ApplyBody {
    /// Default: the newest version that a node shows as available.
    pub version: Option<String>,
}

/// Updates every node to a version now, one node at a time (owner). Each
/// node updates when its runs end (at most an hour of waiting).
#[utoipa::path(post, path = "/updates/apply", tag = "updates", request_body = ApplyBody,
    responses((status = 200, body = ether_install::update::UpdateAsk), (status = 403, body = ApiError)))]
async fn apply_update(
    State(app): S,
    Me(p): Me,
    Json(b): Json<ApplyBody>,
) -> R<ether_install::update::UpdateAsk> {
    if !p.owner {
        return Err(forbidden("only an owner can update Ether"));
    }
    let version = match b.version {
        Some(v) => v.trim().to_string(),
        None => app
            .spaces
            .list::<ether_install::update::NodeUpdate>(DEPLOYMENT, None)
            .await?
            .into_iter()
            .filter_map(|n| n.available)
            .filter_map(|v| semver::Version::parse(&v).ok().map(|s| (s, v)))
            .max_by(|a, b| a.0.cmp(&b.0))
            .map(|(_, v)| v)
            .ok_or_else(|| bad("no node shows a version to update to: check first"))?,
    };
    semver::Version::parse(&version).map_err(|e| bad(format!("version {version}: {e}")))?;
    let mut ask = app
        .spaces
        .get::<ether_install::update::UpdateAsk>(DEPLOYMENT, ether_config::updates::SETTINGS_ID)
        .await?
        .unwrap_or_default();
    ask.apply = Some(ether_install::update::ApplyAsk {
        version,
        at: now_ms(),
    });
    app.spaces.put(DEPLOYMENT, &ask).await?;
    app.updater.wake.notify_one();
    Ok(Json(ask))
}

/// The nodes and a join ticket. Refused with Microsoft Entra sign-in: such a
/// deployment pairs no computer, and its owners have `GET /system`.
#[utoipa::path(get, path = "/nodes", tag = "nodes",
    responses((status = 200, body = NodesView), (status = 403, body = ApiError)))]
async fn nodes(State(app): S, _me: Me) -> R<NodesView> {
    Ok(Json(nodes_of(&app).await?))
}

pub(crate) async fn nodes_of(app: &App) -> Result<NodesView, Fail> {
    if app.company() {
        return Err(forbidden(ether_sign_in::entra_sign_in::JOIN_OFF));
    }
    let mesh = app.spaces.mesh();
    let roles = app.spaces.roles.lock().expect("lock").clone();
    let leads_of = |id: &str| -> Vec<String> {
        roles
            .iter()
            .filter_map(|(s, r)| match r {
                ether_lease::Role::Leader { .. } if id == app.node_id => Some(s.clone()),
                ether_lease::Role::Follower { leader: Some(l) } if l == id => Some(s.clone()),
                _ => None,
            })
            .collect()
    };
    let mut nodes = vec![NodeInfo {
        id: app.node_id.clone(),
        name: app.node_name.clone(),
        this_node: true,
        online: true,
        problem: None,
        leads: leads_of(&app.node_id),
        cert_expires: Some(mesh.cert().expires * 1000),
        slots: Some(app.slots),
        running: Some(crate::runner::running_count(app)),
    }];
    // What each other node says of itself (none from an older node).
    let reports: Vec<ether_install::update::NodeUpdate> =
        app.spaces.list(DEPLOYMENT, None).await.unwrap_or_default();
    let gateways = app.board.live(ether_data::util::now_ms());
    for (p, r) in mesh.ping_peers(crate::node::PEER_PING_LIMIT).await {
        let problem = r.err().map(|e| e.to_string());
        let id = p.id.to_string();
        let report = reports.iter().find(|x| x.id == id);
        let room = gateways.iter().find(|(n, _)| *n == id).map(|(_, c)| c);
        nodes.push(NodeInfo {
            leads: leads_of(&id),
            id,
            name: p.name,
            this_node: false,
            online: problem.is_none(),
            problem,
            cert_expires: report.and_then(|x| x.cert_expires),
            slots: room.map(|c| c.slots as usize),
            running: room.map(|c| c.slots.saturating_sub(c.free) as usize),
        });
    }
    Ok(NodesView {
        nodes,
        deployment_id: mesh.cert().deployment.clone(),
        ticket: mesh.ticket().to_string(),
    })
}

// ---- Events ----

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
async fn events(
    State(app): S,
    Me(p): Me,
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
                    if let Ok(list) = app.spaces.list::<Pairing>(DEPLOYMENT, None).await {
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

/// Whether the session of an open stream is gone, or an owner removed its
/// person. No answer of the store now is no reason to end the stream.
async fn session_ended(app: &Core, session: &str, person: &str) -> bool {
    matches!(
        app.spaces.get::<Session>(DEPLOYMENT, session).await,
        Ok(None)
    ) || matches!(
        app.spaces.get::<Person>(DEPLOYMENT, person).await,
        Ok(None | Some(Person { removed: true, .. }))
    )
}

/// Waits until the session of an open stream is over. It looks when the
/// event stream does: after a change of the deployment space.
pub(crate) async fn session_over(app: &Core, session: &str, person: &str) {
    let mut rx = app.spaces.subscribe();
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    let mut seen = None;
    loop {
        if let Ok(seq) = app.spaces.seq(DEPLOYMENT).await
            && seen != Some(seq)
        {
            seen = Some(seq);
            if session_ended(app, session, person).await {
                return;
            }
        }
        tokio::select! {
            _ = tick.tick() => {}
            _ = rx.recv() => {}
        }
    }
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

// ---- Router ----

#[derive(OpenApi)]
#[openapi(
    info(title = "Ether node API", description = "The API of an Ether node. Every node serves it."),
    servers((url = "/api/v1")),
    // A schema that only a query uses is not found from the routes.
    components(schemas(ether_data::audit::AuditResult, audit::AuditFormat))
)]
struct ApiDoc;

pub fn router_and_doc() -> (axum::Router<Arc<App>>, utoipa::openapi::OpenApi) {
    OpenApiRouter::with_openapi(ApiDoc::openapi())
        .routes(routes!(version))
        .routes(routes!(setup_state))
        .routes(routes!(claim))
        .routes(routes!(claim_check))
        .routes(routes!(sign_out))
        .routes(routes!(me, patch_me))
        .routes(routes!(forget_microsoft))
        .routes(routes!(add_space_node, remove_space_node))
        .routes(routes!(patch_deployment))
        .routes(routes!(invite))
        .routes(routes!(people))
        .routes(routes!(remove_person, restore_person))
        .routes(routes!(removal_plan))
        .routes(routes!(audit_page))
        .routes(routes!(audit_export))
        .routes(routes!(devices))
        .routes(routes!(name_device, sign_out_device))
        .routes(routes!(sign_out_others))
        .routes(routes!(pair_start, pair_cancel))
        .routes(routes!(pair_status))
        .routes(routes!(pairings))
        .routes(routes!(get_pairing, answer_pairing))
        .routes(routes!(oidc_info, set_oidc, delete_oidc))
        .routes(routes!(oidc_start))
        .routes(routes!(oidc_callback))
        .routes(routes!(backends, add_backend))
        .routes(routes!(delete_backend, patch_backend))
        .routes(routes!(copilot_sign_in, copilot_status, copilot_cancel))
        .routes(routes!(copilot_sign_out))
        .routes(routes!(pi_logins))
        .routes(routes!(azure_models))
        .routes(routes!(git_conns, add_git))
        .routes(routes!(
            github_sign_in,
            github_sign_in_status,
            github_sign_in_cancel
        ))
        .routes(routes!(delete_git))
        .routes(routes!(git_repos))
        .routes(routes!(refresh_git))
        .merge(crate::github_manifest::routes())
        .merge(crate::private_feeds::routes())
        .merge(crate::directory::routes())
        .merge(crate::work_source::routes())
        .merge(crate::local_session::routes())
        .merge(crate::computers::routes())
        .merge(crate::push::routes())
        .merge(crate::speech::routes())
        .routes(routes!(projects, add_project))
        .routes(routes!(patch_project))
        .routes(routes!(archive_project))
        .routes(routes!(unarchive_project))
        .routes(routes!(search))
        .routes(routes!(agents, add_agent))
        .routes(routes!(patch_agent))
        .routes(routes!(check_agent))
        .routes(routes!(agent_runs))
        .routes(routes!(schedules, add_schedule))
        .routes(routes!(delete_schedule))
        .routes(routes!(triggers, add_trigger))
        .routes(routes!(outside_items))
        .routes(routes!(answer_outside))
        .routes(routes!(delete_trigger))
        .routes(routes!(threads, new_thread))
        .routes(routes!(get_thread))
        .routes(routes!(post_message))
        .routes(routes!(archive_thread))
        .routes(routes!(unarchive_thread))
        .routes(routes!(stop_thread))
        .routes(routes!(open_thread_pr))
        .routes(routes!(quick_chats, new_quick_chat))
        .routes(routes!(keep_quick_chat))
        .routes(routes!(run_diff))
        .routes(routes!(run_gateway))
        .routes(routes!(set_auto_fix))
        .routes(routes!(work, add_work))
        .routes(routes!(start_work))
        .routes(routes!(patch_work))
        .routes(routes!(inbox))
        .routes(routes!(answer_inbox))
        .routes(routes!(nodes))
        .routes(routes!(system))
        .routes(routes!(update_settings, patch_update_settings))
        .routes(routes!(updates))
        .routes(routes!(check_updates))
        .routes(routes!(apply_update))
        .routes(routes!(storage_info))
        .routes(routes!(storage_test))
        .routes(routes!(storage_move))
        .routes(routes!(storage_trust_key))
        .routes(routes!(events))
        .merge(crate::reach::routes())
        .merge(crate::tools::api::routes())
        .merge(crate::files::routes())
        .merge(crate::typing::routes())
        .merge(crate::certs::routes())
        .merge(crate::import::server::routes())
        .split_for_parts()
}

/// The OpenAPI document as JSON (for `ether openapi` and the client build).
pub fn openapi_json() -> String {
    router_and_doc()
        .1
        .to_pretty_json()
        .expect("the document serializes")
}

/// The HTTP service of a gateway-only node: the deployment's issuer
/// documents (Entra reads them from any node), nothing else.
pub fn gateway_only_service(app: Arc<App>) -> axum::Router {
    axum::Router::new()
        .route(
            crate::issuer::DISCOVERY_PATH,
            axum::routing::get(openid_configuration),
        )
        .route(crate::issuer::JWKS_PATH, axum::routing::get(jwks))
        // The health probe of the gateway app.
        .route("/api/v1/version", axum::routing::get(version))
        .fallback(|| async { StatusCode::NOT_FOUND })
        .layer(axum::middleware::from_fn_with_state(
            app.clone(),
            crate::handover::layer,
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
    let (api, doc) = router_and_doc();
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
        .route(
            crate::issuer::DISCOVERY_PATH,
            axum::routing::get(openid_configuration),
        )
        .route(crate::issuer::JWKS_PATH, axum::routing::get(jwks))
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
        app.clone(),
        crate::handover::layer,
    ))
    .with_state(app)
}
