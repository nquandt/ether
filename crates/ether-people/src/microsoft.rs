//! The Microsoft account of a person: the refresh token of their last sign-in,
//! sealed in the deployment space, and what Ether makes from it. That is a new
//! ID token (the groups of `entra.rs`), and a token to act as them on Azure
//! DevOps ([`person_token`]).

use ether_bucket::token::{REFRESH_BEFORE, Token};
use ether_core::Core;
use ether_core::facts::refused;
use ether_core::spaces::Res;
use ether_data::model::{Cmd, DEPLOYMENT, Obj};
use ether_data::types::{MsAccount, Person};
use ether_data::util::now_ms;
use ether_sign_in::entra_sign_in::{Entra, RedeemError};
use ether_sign_in::oidc;

use crate::People;

/// Why a person's run cannot reach Azure DevOps: no Microsoft account.
const CONNECT_ACCOUNT: &str = "connect your Microsoft account: sign out and sign in again with Microsoft (Settings, My accounts), so that Ether can act as you on Azure DevOps";

/// The delegated token of `person` for `scope`, from the refresh token of their
/// last sign-in with Microsoft. Refused with none: they sign in again.
pub async fn person_token(app: &Core, entra: &Entra, person: &str, scope: &str) -> Res<String> {
    let key = format!("{person} {scope}");
    let mut cache = entra.delegated().lock().await;
    let now = entra.now_s();
    if let Some(t) = cache.get(&key)
        && now + REFRESH_BEFORE < t.expires
    {
        return Ok(t.value.clone());
    }
    let p = app
        .spaces
        .get::<Person>(DEPLOYMENT, person)
        .await?
        .ok_or_else(|| refused("the person is gone"))?;
    let acct = app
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
                let _ = forget_refused(app, &p, &acct).await;
            }
            return Err(refused(e.words()));
        }
    };
    if let Some(new) = &r.refresh_token
        && *new != rt
    {
        // The cache is locked here: keep the account only (the new token
        // goes into the cache below).
        keep(app, entra, &p, new, acct.account.clone()).await?;
    }
    let t: Token = r.token;
    let v = t.value.clone();
    cache.insert(key, t);
    Ok(v)
}

/// Why there are no new claims of a person.
pub(crate) enum NoClaims {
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
pub(crate) async fn renewed_claims(
    app: &Core,
    entra: &Entra,
    p: &Person,
    subject: &str,
) -> Result<oidc::IdClaims, NoClaims> {
    let failed = |e: String| NoClaims::Failed(e);
    // The lock of the delegated tokens: one redemption of a refresh token at
    // a time, because each one may rotate it.
    let _one = entra.delegated().lock().await;
    let acct = app
        .spaces
        .get::<MsAccount>(DEPLOYMENT, &p.id)
        .await
        .map_err(|e| failed(e.to_string()))?
        .ok_or(NoClaims::SignIn)?;
    let rt = entra
        .open(&p.id, &acct.sealed)
        .await
        .map_err(NoClaims::Failed)?;
    let http = oidc::http();
    let d = oidc::discover(&http, &entra.cfg.issuer)
        .await
        .map_err(NoClaims::Failed)?;
    let r = match entra
        .redeem(&d.token_endpoint, &rt, &entra.cfg.renew_scope())
        .await
    {
        Ok(r) => r,
        Err(RedeemError::Failed(e)) => return Err(NoClaims::Failed(e)),
        Err(e) => {
            let _ = forget_refused(app, p, &acct).await;
            return Err(match e {
                RedeemError::Gone(_) => NoClaims::Gone,
                _ => NoClaims::SignIn,
            });
        }
    };
    if let Some(new) = &r.refresh_token
        && *new != rt
    {
        keep(app, entra, p, new, acct.account.clone())
            .await
            .map_err(|e| failed(e.to_string()))?;
    }
    let id_token = r
        .id_token
        .ok_or_else(|| failed("Entra sent no new ID token".into()))?;
    let keys = oidc::jwks(&http, &d).await.map_err(NoClaims::Failed)?;
    let c = oidc::verify(
        &id_token,
        &keys,
        &entra.cfg.issuer,
        &entra.cfg.client_id,
        None,
        now_ms() / 1000,
    )
    .map_err(NoClaims::Failed)?;
    if c.sub != subject {
        return Err(failed("the new ID token is of another account".into()));
    }
    Ok(c)
}

/// Keeps `refresh_token` of `person`, sealed, and
/// drops their cached tokens (a new sign-in).
pub(crate) async fn store(
    app: &Core,
    entra: &Entra,
    person: &Person,
    refresh_token: &str,
    account: Option<String>,
) -> Res<()> {
    keep(app, entra, person, refresh_token, account).await?;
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
    app: &Core,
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
        updated: app.now(),
    };
    app.spaces.put(DEPLOYMENT, &a).await?;
    Ok(())
}

/// Forgets the account that Entra refused, unless a sign-in stored a new
/// refresh token in the meantime.
async fn forget_refused(app: &Core, person: &Person, refused: &MsAccount) -> Res<()> {
    match app.spaces.get::<MsAccount>(DEPLOYMENT, &person.id).await? {
        Some(a) if a.sealed == refused.sealed => forget(app, person).await,
        _ => Ok(()),
    }
}

/// Forgets the Microsoft account of `person` and the tokens made from it.
pub(crate) async fn forget_all(app: &People, person: &Person) -> Res<()> {
    match &app.entra {
        Some(e) => forget_with_tokens(app, e, person).await,
        None => forget(app, person).await,
    }
}

/// [`forget_all`] in a deployment with Entra sign-in.
pub(crate) async fn forget_with_tokens(app: &Core, entra: &Entra, person: &Person) -> Res<()> {
    forget(app, person).await?;
    entra
        .delegated()
        .lock()
        .await
        .retain(|k, _| !k.starts_with(&format!("{} ", person.id)));
    Ok(())
}

/// Forgets the Microsoft account of `person`.
async fn forget(app: &Core, person: &Person) -> Res<()> {
    if app
        .spaces
        .get::<MsAccount>(DEPLOYMENT, &person.id)
        .await?
        .is_none()
    {
        return Ok(());
    }
    app.spaces
        .write(
            DEPLOYMENT,
            Cmd::Delete {
                kind: MsAccount::KIND.into(),
                id: person.id.clone(),
            },
        )
        .await
        .map(|_| ())
}

/// Whether `person` has a Microsoft account connected, and its name.
pub(crate) async fn account(app: &People, person: &Person) -> Res<Option<MsAccount>> {
    if app.entra.is_none() {
        return Ok(None);
    }
    app.spaces.get::<MsAccount>(DEPLOYMENT, &person.id).await
}
