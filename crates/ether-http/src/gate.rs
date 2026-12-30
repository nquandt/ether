//! Who may ask: the session of a request and its person.

use std::sync::Arc;
use std::time::Duration;

use axum::extract::FromRequestParts;
use axum::http::StatusCode;
use axum::http::request::Parts;
use axum::response::{IntoResponse, Response};
use axum_extra::extract::CookieJar;
use ether_core::Core;
use ether_core::people::{SESSION_COOKIE as COOKIE, SESSION_LIFE_MS};
use ether_core::spaces::SpaceError;
use ether_data::model::DEPLOYMENT;
use ether_data::types::{Person, Session};
use ether_data::util::sha256_hex;
use futures_util::future::BoxFuture;
use serde_json::json;

use crate::fail::Fail;

/// A session in use is renewed at most once in this time.
const SESSION_RENEW_MS: u64 = 24 * 3600 * 1000;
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
    /// The only way to make a gate, for `node/start.rs` only (`clippy.toml`). A company with no check of its groups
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
    /// forwarding calls it (`clippy.toml`): from then on the cookie of `req`
    /// does not count.
    pub fn mark(req: &mut axum::extract::Request, proof: String) {
        req.extensions_mut().insert(ForwardedFor { proof });
    }
}

/// The signed-in person: it reads as a [`Person`]. A handler that takes it runs
/// only for a person who is signed in. This works:
///
/// ```
/// # use {axum::{Router, routing::get}, ether_http::{HasGate, Me}};
/// async fn handler(me: Me) {
///     let name: &str = &me.name;
/// }
/// fn routes<S: HasGate + Clone + Send + Sync + 'static>() -> Router<S> {
///     Router::new().route("/", get(handler))
/// }
/// ```
///
/// A handler cannot make it optional and go on with nobody:
///
/// ```compile_fail
/// # use {axum::{Router, routing::get}, ether_http::{HasGate, Me}};
/// async fn handler(person: Option<Me>) {}
/// fn routes<S: HasGate + Clone + Send + Sync + 'static>() -> Router<S> {
///     Router::new().route("/", get(handler))
/// }
/// ```
///
/// Also not with `Result`. axum gives that to each extractor, but the handler
/// must name the error, and the error of `Me` has no public name:
///
/// ```compile_fail,E0277
/// # use {axum::{Router, routing::get}, ether_http::{Fail, HasGate, Me}};
/// async fn handler(person: Result<Me, Fail>) {}
/// fn routes<S: HasGate + Clone + Send + Sync + 'static>() -> Router<S> {
///     Router::new().route("/", get(handler))
/// }
/// ```
///
/// Nobody makes one of a [`Person`], also not a test:
///
/// ```compile_fail,E0423
/// # use {ether_data::types::Person, ether_http::Me};
/// fn me(person: Person) -> Me {
///     Me(person)
/// }
/// ```
pub struct Me(Person);

/// The error of [`Me`]. `lib.rs` does not export it, so that no handler can
/// name it and go on with nobody.
pub struct NotSignedIn(Fail);

impl<E: Into<Fail>> From<E> for NotSignedIn {
    fn from(e: E) -> Self {
        NotSignedIn(e.into())
    }
}

impl IntoResponse for NotSignedIn {
    fn into_response(self) -> Response {
        self.0.into_response()
    }
}

impl Me {
    /// The person, to keep or to change.
    pub fn into_person(self) -> Person {
        self.0
    }
}

impl std::ops::Deref for Me {
    type Target = Person;
    fn deref(&self) -> &Person {
        &self.0
    }
}

impl<S: HasGate + Send + Sync> FromRequestParts<S> for Me {
    type Rejection = NotSignedIn;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, NotSignedIn> {
        let app = state.gate();
        let unauth = || Fail::new(StatusCode::UNAUTHORIZED, "unauthorized", "sign in first");
        // A request that another node forwarded: it carries the person's own
        // session credential (the proof), in the mesh message, never in a
        // header. This node checks it against the session store, as for a
        // cookie; it never takes a person ID from the forwarding node.
        if let Some(f) = parts.extensions.get::<ForwardedFor>() {
            let Some(s) = checked_token(app, &f.proof).await? else {
                return Err(unauth().into());
            };
            return app
                .core
                .spaces
                .get::<Person>(DEPLOYMENT, &s.person)
                .await?
                .filter(|p| !p.removed)
                .map(Me)
                .ok_or_else(|| unauth().into());
        }
        let jar = CookieJar::from_headers(&parts.headers);
        let person = signed_in(app, &jar).await?;
        person.map(Me).ok_or_else(|| unauth().into())
    }
}

/// The session credential of a person. Who has it is that person, so it has no
/// `Debug`, no `Display` and no `Serialize`: a log or an answer cannot show it.
///
/// ```compile_fail,E0277
/// fn log(token: ether_http::SessionToken) {
///     println!("{token:?}");
/// }
/// ```
pub struct SessionToken(String);

impl SessionToken {
    /// The credential as text. Only to send it to another node of the
    /// deployment, as the proof of who asks. Never log it or store it.
    pub fn expose(self) -> String {
        self.0
    }
}

/// The session credential of the cookie, with no check of it. Which session it
/// is, without the credential: [`session_id`].
pub fn session_token(jar: &CookieJar) -> Option<SessionToken> {
    jar.get(COOKIE).map(|c| SessionToken(c.value().to_string()))
}

/// The ID of the session that asks: of the proof of a forwarded request, else
/// of the cookie. For a stream that ends with its session, see
/// [`session_over`].
pub fn session_id(jar: &CookieJar, forwarded: Option<&ForwardedFor>) -> String {
    let token = match forwarded {
        Some(f) => Some(f.proof.clone()),
        None => session_token(jar).map(|t| t.0),
    };
    sha256_hex(&token.unwrap_or_default())
}

/// The person of the session cookie, if it is valid.
async fn signed_in(app: &Gate, jar: &CookieJar) -> Result<Option<Person>, Fail> {
    Ok(of_cookie(app, jar).await?.map(|(_, p)| p))
}

/// The session of the cookie and its person, if it is valid. A session in
/// use renews: at most once a day it gets a new `last_used` and expires 30
/// days after it, so only a session idle for 30 days expires.
///
/// It is right only for a route that answers a person who is not signed in
/// with something else than a 401, such as a page that a provider sends the
/// browser to. The caller must handle `None`. Each other route takes [`Me`],
/// or calls [`me_and_session`] if it needs the session too. It reads the
/// cookie only, never the proof of a forwarded request.
pub async fn session_of(app: &Gate, jar: &CookieJar) -> Result<Option<(Session, Person)>, Fail> {
    of_cookie(app, jar).await
}

async fn of_cookie(app: &Gate, jar: &CookieJar) -> Result<Option<(Session, Person)>, Fail> {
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
        Some(token) => checked_token(app, &token.0).await,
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

/// The signed-in person and the session of this request.
pub async fn me_and_session(app: &Gate, jar: &CookieJar) -> Result<(Session, Person), Fail> {
    of_cookie(app, jar)
        .await?
        .ok_or_else(|| Fail::new(StatusCode::UNAUTHORIZED, "unauthorized", "sign in first"))
}

/// Whether the session of an open stream is gone, or an owner removed its
/// person. No answer of the store now is no reason to end the stream.
pub async fn session_ended(app: &Core, session: &str, person: &str) -> bool {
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
pub async fn session_over(app: &Core, session: &str, person: &str) {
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

/// A personal object (a login, a token) belongs to its person: only they see
/// and change it, an owner included. A shared one has no person.
pub fn visible_to(person: Option<&str>, personal_kind: bool, me: &Person) -> bool {
    match person {
        Some(x) => x == me.id,
        None => !personal_kind,
    }
}
