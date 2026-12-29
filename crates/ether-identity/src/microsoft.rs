//! The Entra token of who acts, and the Microsoft account of a person.
//!
//! Azure DevOps with Microsoft Entra ([`ether_data::types::GitAuth::Entra`]):
//!
//! - An agent: its agent user's token, from [`ether_sign_in::agent_id`]. No Agent ID
//!   set up: the run stops, "set up the agent".
//! - A person: their delegated token, from the refresh token of their last
//!   Entra sign-in (kept sealed in the deployment space). None: the run stops,
//!   "connect your Microsoft account".
//!
//! There is no fallback to the deployment's own identity: it is never an
//! Azure DevOps identity.

use ether_bucket::token::{REFRESH_BEFORE, Token};

use crate::Credentials;
use ether_core::facts::{Core, refused};
use ether_core::spaces::Res;
use ether_data::model::DEPLOYMENT;
use ether_data::types::{ActsAs, Agent, MsAccount, Person};
use ether_sign_in::entra_sign_in::{Entra, RedeemError};

/// An Entra token of `acts_as` for `scope`: the agent user's, or the
/// person's delegated token. Refused, before any call to the host, when the
/// identity is not set up.
pub async fn entra_token(creds: &Credentials, acts_as: &ActsAs, scope: &str) -> Res<String> {
    let entra = creds.entra.as_ref().ok_or_else(|| {
        refused("Azure DevOps with Microsoft Entra needs Entra sign-in on this deployment (ETHER_ENTRA_TENANT and the rest)")
    })?;
    match acts_as {
        ActsAs::Agent { agent } => {
            let team = creds
                .core
                .deployment()
                .await?
                .map(|d| d.team_space)
                .unwrap_or_default();
            let a = creds
                .core
                .spaces
                .get::<Agent>(&team, agent)
                .await?
                .ok_or_else(|| refused(format!("the agent {agent} is gone")))?;
            let Some(setup) = a.agent_id.as_ref() else {
                return Err(refused(ether_sign_in::agent_id::not_set_up(&a.name)));
            };
            let id = entra
                .agent_id
                .as_ref()
                .ok_or_else(|| refused(ether_sign_in::agent_id::NO_BLUEPRINT))?;
            id.user_token(setup, scope)
                .await
                .map_err(|e| refused(format!("the agent {}: {e}", a.name)))
        }
        ActsAs::Owner { person } => person_token(&creds.core, entra, person, scope).await,
    }
}

/// Why a person's run cannot reach Azure DevOps: no Microsoft account.
pub const CONNECT_ACCOUNT: &str = "connect your Microsoft account: sign out and sign in again with Microsoft (Settings, My accounts), so that Ether can act as you on Azure DevOps";

async fn person_token(core: &Core, entra: &Entra, person: &str, scope: &str) -> Res<String> {
    let key = format!("{person} {scope}");
    let mut cache = entra.delegated().lock().await;
    let now = entra.now_s();
    if let Some(t) = cache.get(&key)
        && now + REFRESH_BEFORE < t.expires
    {
        return Ok(t.value.clone());
    }
    let p = core
        .spaces
        .get::<Person>(DEPLOYMENT, person)
        .await?
        .ok_or_else(|| refused("the person is gone"))?;
    let acct = core
        .spaces
        .get::<MsAccount>(DEPLOYMENT, &p.id)
        .await?
        .ok_or_else(|| refused(CONNECT_ACCOUNT))?;
    let rt = entra
        .open(person, &acct.sealed)
        .await
        .map_err(|e| refused(format!("{e} ({CONNECT_ACCOUNT})")))?;
    let endpoint = entra.token_endpoint().await.map_err(refused)?;
    let r = match entra.redeem(&endpoint, &rt, scope).await {
        Ok(v) => v,
        Err(e) => {
            // The refresh token is no good any more: forget it, so that
            // Settings says to connect again. With no answer it stays.
            if !matches!(e, RedeemError::Failed(_)) {
                let _ = forget_refused(core, &p, &acct).await;
            }
            return Err(refused(e.words()));
        }
    };
    if let Some(new) = &r.refresh_token
        && *new != rt
    {
        // The cache is locked here: keep the account only (the new token
        // goes into the cache below).
        keep(core, entra, &p, new, acct.account.clone()).await?;
    }
    let t: Token = r.token;
    let v = t.value.clone();
    cache.insert(key, t);
    Ok(v)
}

/// Why there are no new claims of a person.
pub enum NoClaims {
    /// Entra no longer lets the account in.
    Gone,
    /// No kept refresh token, or Entra refuses it: the person signs in again.
    SignIn,
    /// No answer now.
    Failed(String),
}

/// The person's ID token claims as Entra gives them now, with no sign-in:
/// from their kept refresh token. The token is checked as at a sign-in, and
/// must be of the same `subject`.
pub async fn renewed_claims(
    core: &Core,
    entra: &Entra,
    p: &Person,
    subject: &str,
) -> Result<ether_sign_in::oidc::IdClaims, NoClaims> {
    let failed = |e: String| NoClaims::Failed(e);
    // The lock of the delegated tokens: one redemption of a refresh token at
    // a time, because each one may rotate it.
    let _one = entra.delegated().lock().await;
    let acct = core
        .spaces
        .get::<MsAccount>(DEPLOYMENT, &p.id)
        .await
        .map_err(|e| failed(e.to_string()))?
        .ok_or(NoClaims::SignIn)?;
    let rt = entra
        .open(&p.id, &acct.sealed)
        .await
        .map_err(NoClaims::Failed)?;
    let http = ether_sign_in::oidc::http();
    let d = ether_sign_in::oidc::discover(&http, &entra.cfg.issuer)
        .await
        .map_err(NoClaims::Failed)?;
    let r = match entra
        .redeem(&d.token_endpoint, &rt, &entra.cfg.renew_scope())
        .await
    {
        Ok(r) => r,
        Err(RedeemError::Failed(e)) => return Err(NoClaims::Failed(e)),
        Err(e) => {
            let _ = forget_refused(core, p, &acct).await;
            return Err(match e {
                RedeemError::Gone(_) => NoClaims::Gone,
                _ => NoClaims::SignIn,
            });
        }
    };
    if let Some(new) = &r.refresh_token
        && *new != rt
    {
        keep(core, entra, p, new, acct.account.clone())
            .await
            .map_err(|e| failed(e.to_string()))?;
    }
    let id_token = r
        .id_token
        .ok_or_else(|| failed("Entra sent no new ID token".into()))?;
    let keys = ether_sign_in::oidc::jwks(&http, &d)
        .await
        .map_err(NoClaims::Failed)?;
    let c = ether_sign_in::oidc::verify(
        &id_token,
        &keys,
        &entra.cfg.issuer,
        &entra.cfg.client_id,
        None,
        ether_data::util::now_ms() / 1000,
    )
    .map_err(NoClaims::Failed)?;
    if c.sub != subject {
        return Err(failed("the new ID token is of another account".into()));
    }
    Ok(c)
}

/// Keeps `refresh_token` of `person`, sealed, and
/// drops their cached tokens (a new sign-in).
pub async fn store(
    core: &Core,
    entra: &Entra,
    person: &Person,
    refresh_token: &str,
    account: Option<String>,
) -> Res<()> {
    keep(core, entra, person, refresh_token, account).await?;
    entra
        .delegated()
        .lock()
        .await
        .retain(|k, _| !k.starts_with(&format!("{} ", person.id)));
    Ok(())
}

/// Writes the sealed `refresh_token` of `person` to the deployment space
/// (every node holds it; a member's own space may be held by no node).
async fn keep(
    core: &Core,
    entra: &Entra,
    person: &Person,
    refresh_token: &str,
    account: Option<String>,
) -> Res<()> {
    let sealed = entra
        .seal(&person.id, refresh_token)
        .await
        .map_err(refused)?;
    let a = MsAccount {
        id: person.id.clone(),
        person: person.id.clone(),
        sealed,
        account,
        updated: core.now(),
    };
    core.spaces.put(DEPLOYMENT, &a).await?;
    Ok(())
}

/// Forgets the account that Entra refused, unless a sign-in stored a new
/// refresh token in the meantime.
async fn forget_refused(core: &Core, person: &Person, refused: &MsAccount) -> Res<()> {
    match core.spaces.get::<MsAccount>(DEPLOYMENT, &person.id).await? {
        Some(a) if a.sealed == refused.sealed => forget(core, person).await,
        _ => Ok(()),
    }
}

/// Forgets the Microsoft account of `person` and the tokens made from it.
pub async fn forget_all(creds: &Credentials, person: &Person) -> Res<()> {
    match &creds.entra {
        Some(e) => forget_with_tokens(&creds.core, e, person).await,
        None => forget(&creds.core, person).await,
    }
}

/// [`forget_all`] in a deployment with Entra sign-in.
pub async fn forget_with_tokens(core: &Core, entra: &Entra, person: &Person) -> Res<()> {
    forget(core, person).await?;
    entra
        .delegated()
        .lock()
        .await
        .retain(|k, _| !k.starts_with(&format!("{} ", person.id)));
    Ok(())
}

/// Forgets the Microsoft account of `person`.
pub async fn forget(core: &Core, person: &Person) -> Res<()> {
    use ether_data::model::Obj;
    if core
        .spaces
        .get::<MsAccount>(DEPLOYMENT, &person.id)
        .await?
        .is_none()
    {
        return Ok(());
    }
    core.spaces
        .write(
            DEPLOYMENT,
            ether_data::model::Cmd::Delete {
                kind: MsAccount::KIND.into(),
                id: person.id.clone(),
            },
        )
        .await
        .map(|_| ())
}

/// Whether `person` has a Microsoft account connected, and its name.
pub async fn account(creds: &Credentials, person: &Person) -> Res<Option<MsAccount>> {
    if creds.entra.is_none() {
        return Ok(None);
    }
    creds
        .core
        .spaces
        .get::<MsAccount>(DEPLOYMENT, &person.id)
        .await
}
