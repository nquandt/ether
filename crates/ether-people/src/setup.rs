//! The first start of a deployment and its settings, and the codes: the first
//! owner claims it with one, and an invite is one.

use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use axum::http::HeaderMap;
use axum_extra::extract::CookieJar;
use ether_api::setup::ApiError;
use ether_core::Core;
use ether_core::spaces::{Res, SpaceError};
use ether_data::model::{Cmd, DEPLOYMENT};
use ether_data::types::*;
use ether_data::util::{hex_color, new_code, now_ms, sha256_hex};
use ether_http::{ChangedError, Fail, Me, R, bad, forbidden, not_found, save_edit};
use ether_sign_in::entra_sign_in::CLAIM_OFF;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use crate::session::{label_of, new_session};
use crate::{People, S};

/// A code, and a sign-in at a provider, end after this time.
pub(crate) const CLAIM_LIFE_MS: u64 = 10 * 60 * 1000;

impl People {
    /// Makes a one-time code: an owner code (from the machine) or an invite.
    /// Before anyone claimed the deployment the link opens the claim page;
    /// after, the sign-in page.
    /// With Entra sign-in there are no codes: refused.
    pub async fn new_claim(&self, owner: bool) -> Res<(String, String)> {
        if self.credentials.entra.is_some() {
            return Err(SpaceError::Refused(CLAIM_OFF.into()));
        }
        let code = new_code();
        let claim = Claim {
            id: sha256_hex(&code),
            expires: now_ms() + CLAIM_LIFE_MS,
            used: false,
            owner,
        };
        self.spaces.insert(DEPLOYMENT, &claim).await?;
        let page = if self.deployment().await?.is_some() {
            "sign-in"
        } else {
            "claim"
        };
        let link = format!("{}/{page}?code={code}", self.base_url);
        Ok((code, link))
    }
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
        .every::<Backend>(DEPLOYMENT, None)
        .await?
        .iter()
        .any(|b| !team || !b.is_personal());
    // A GitHub App that is on no account yet connects nothing.
    let has_git = app
        .spaces
        .every::<GitConn>(DEPLOYMENT, None)
        .await?
        .iter()
        .any(|c| c.auth != GitAuth::App || c.owners.as_ref().is_none_or(|o| !o.is_empty()));
    let has_project = match &d {
        Some(d) => !app
            .spaces
            .every::<Project>(&d.team_space, None)
            .await?
            .is_empty(),
        None => false,
    };
    Ok(Json(SetupState {
        claimed: d.is_some() || app.credentials.entra.is_some(),
        entra: app.credentials.entra.is_some(),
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
    if app.credentials.entra.is_some() {
        return Err(bad(CLAIM_OFF));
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
            Cmd::UseClaim {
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
    if app.credentials.entra.is_some() {
        return Err(bad(CLAIM_OFF));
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
pub(crate) async fn admit(
    app: &Core,
    owner_code: bool,
    name: &str,
    email: Option<String>,
) -> Result<Person, Fail> {
    let first = app.deployment().await?.is_none();
    if owner_code && !first {
        let people = app.spaces.every::<Person>(DEPLOYMENT, None).await?;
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
    /// The most subagents that may work at the same time for one thread, 0 to
    /// 3. With 0, no agent starts one, also in projects that allow them.
    pub helpers_max: Option<u32>,
    /// The `version` of the object when the form opened. If it changed
    /// since, nothing is saved: 409 `changed` with the current object. Leave
    /// it out to save anyway (the last write wins).
    pub version: Option<u64>,
}

#[utoipa::path(patch, path = "/deployment", tag = "setup", request_body = DeploymentPatch,
    responses((status = 200, body = Deployment), (status = 409, body = ChangedError)))]
async fn patch_deployment(State(app): S, p: Me, Json(b): Json<DeploymentPatch>) -> R<Deployment> {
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
            let color =
                |c: &str| hex_color(c).ok_or_else(|| bad("a color of the logo is like #1a2b3c"));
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
            return Err(bad("at most 3 subagents can work at the same time"));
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
async fn invite(State(app): S, p: Me) -> R<Invite> {
    if !p.owner {
        return Err(forbidden("only an owner can invite people"));
    }
    if app.credentials.entra.is_some() {
        return Err(bad(CLAIM_OFF));
    }
    let (code, link) = app.new_claim(false).await?;
    Ok(Json(Invite {
        code,
        link,
        expires: now_ms() + CLAIM_LIFE_MS,
    }))
}

pub(crate) fn routes() -> OpenApiRouter<Arc<People>> {
    OpenApiRouter::new()
        .routes(routes!(setup_state))
        .routes(routes!(claim))
        .routes(routes!(claim_check))
        .routes(routes!(patch_deployment))
        .routes(routes!(invite))
}
