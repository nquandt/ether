//! Microsoft Entra ID of a company: the groups make an owner or a member, at a
//! sign-in, at the renewal of a session, and before work starts by itself.

use std::sync::Arc;

use ether_core::Core;
use ether_core::spaces::SpaceError;
use ether_data::model::{Cmd, DEPLOYMENT};
use ether_data::types::{Person, Session};
use ether_http::{Fail, Groups, Recheck};
use ether_sign_in::entra_sign_in::{Entra, GRACE_MS, GraphError, Role, role_of};
use futures_util::future::BoxFuture;
use serde_json::{Value, json};

use crate::People;
use crate::oidc::{OidcLink, link_subject};
use crate::session::REMOVED;
use ether_identity::microsoft::{self, NoClaims};

/// Why a person in neither Entra group is refused.
const NOT_IN_GROUPS: &str = "your Microsoft Entra account is in neither of this Ether's groups: ask an admin to add you to its users group";

/// Why a token with too many groups is refused.
const TOO_MANY_GROUPS: &str = "your account is in more groups than the sign-in token can list: an admin sets the groups claim of Ether's app registration to the groups assigned to the application (deploy/azure/entra-setup.sh --groups-claim ApplicationGroup)";

/// An Entra sign-in: the groups (from the token; from Graph when the token
/// has no list and the deployment turned Graph on) make the person an owner
/// or a member, or refuse them.
/// A new account in a group gets a new person, with no invite.
pub(crate) async fn entra_login(
    app: &Core,
    entra: &Entra,
    d: &ether_sign_in::oidc::Discovery,
    claims: &ether_sign_in::oidc::IdClaims,
    link_person: Option<String>,
    refresh_token: Option<&str>,
) -> Result<String, String> {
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
                role == Role::Owner,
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
            microsoft::store(app, entra, &person, rt, claims.preferred_username.clone()).await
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
async fn set_role(app: &Core, person: &Person, role: Role) -> Result<(), SpaceError> {
    let owner = role == Role::Owner;
    if person.owner == owner && !person.inactive {
        return Ok(());
    }
    app.spaces
        .write(
            DEPLOYMENT,
            Cmd::Touch {
                kind: "person".into(),
                id: person.id.clone(),
                parent: None,
                patch: json!({ "owner": owner, "inactive": false }),
            },
        )
        .await
        .map(|_| ())
}

/// The groups of a company, for its [`Gate`](ether_http::Gate). It has the `Entra` of the node:
/// a second one would redeem the same refresh token at the same time.
pub struct EntraGroups {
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

/// For this time after no answer, other sessions do not ask.
const RECHECK_OUTAGE_MS: u64 = 60 * 1000;

/// Records that Entra said now which groups the person is in.
async fn checked_now(app: &Core, link: &str, person: &str) -> Result<(), SpaceError> {
    app.spaces
        .write(
            DEPLOYMENT,
            Cmd::Touch {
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
pub async fn may_start(app: &People, person: &str) -> MayStart {
    let Some(e) = &app.credentials.entra else {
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
    entra: &Entra,
    person: &str,
) -> Result<Option<OidcLink>, SpaceError> {
    Ok(app
        .spaces
        .every::<OidcLink>(DEPLOYMENT, Some(person))
        .await?
        .into_iter()
        .find(|l| l.issuer == entra.cfg.issuer))
}

/// The last answer of Entra about the person still counts. A link from
/// before the record of it counts from when it was made.
fn in_grace(app: &Core, l: &OidcLink) -> bool {
    app.now().saturating_sub(l.checked.max(l.created)) <= GRACE_MS
}

/// The person left both Entra groups: nothing starts for them any more,
/// all their sessions end, and Ether forgets their Microsoft account.
async fn deactivate(app: &Core, entra: &Entra, p: &Person) -> Result<(), Fail> {
    end_access(app, entra, p, json!({ "inactive": true, "owner": false })).await
}

/// Patches the person (first, so that nothing new starts), ends all their
/// sessions and forgets their Microsoft account.
async fn end_access(app: &Core, entra: &Entra, p: &Person, patch: Value) -> Result<(), Fail> {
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
    for s in app.spaces.every::<Session>(DEPLOYMENT, Some(&p.id)).await? {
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
    Ok(microsoft::forget_with_tokens(app, entra, p).await?)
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
        None => match microsoft::renewed_claims(app, entra, &p, &link.subject).await {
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
