//! Runner tokens: self-verifying, so any gateway node can check one with no
//! state of its own (design/remote-runner.md, section 14).
//!
//! A token is `ert1.<claims>.<mac>`: the claims as base64url JSON, and an
//! HMAC-SHA256 over `ert1.<claims>` with the deployment's runner key. The
//! claims name the deployment, the space, the run, the sandbox and the
//! sandbox's epoch, with an end time. The key is a secret of the deployment
//! space (`runner-key`), made once by the first node that needs it.
//!
//! The token only says which sandbox the caller is. What it may do comes
//! from the store: the run must be running with this sandbox as its
//! current one ([`crate::runner_conn`]).

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::app::App;
use crate::model::{Cmd, DEPLOYMENT};
use crate::spaces::{Res, SpaceError};
use crate::types::Secret;

/// The prefix of a signed runner token.
pub const PREFIX: &str = "ert1";
/// How long a token is good: longer than any sandbox lives.
pub const LIFE_MS: u64 = 7 * 24 * 3600 * 1000;
/// The secret that holds the runner key.
const KEY_ID: &str = "runner-key";

/// What a token says.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Claims {
    /// The deployment.
    pub d: String,
    /// The run's space.
    pub s: String,
    /// The run.
    pub r: String,
    /// The sandbox.
    pub b: String,
    /// The sandbox's epoch: the lease epoch that created it.
    pub e: u64,
    /// The end time, ms since 1970.
    pub x: u64,
}

/// Why a token is not taken.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Bad {
    /// Not a signed token at all.
    NotSigned,
    /// The MAC does not match, or the token does not parse.
    Forged,
    Expired,
    /// Another deployment's token.
    Deployment,
    /// The deployment's runner key cannot be read now (no leader of the
    /// deployment space, as while a gateway hands over): try again.
    Unavailable,
}

/// HMAC-SHA256 (RFC 2104).
pub fn hmac(key: &[u8], msg: &[u8]) -> [u8; 32] {
    const BLOCK: usize = 64;
    let mut k = [0u8; BLOCK];
    if key.len() > BLOCK {
        k[..32].copy_from_slice(&Sha256::digest(key));
    } else {
        k[..key.len()].copy_from_slice(key);
    }
    let mut inner = Sha256::new();
    inner.update(k.map(|b| b ^ 0x36));
    inner.update(msg);
    let inner = inner.finalize();
    let mut outer = Sha256::new();
    outer.update(k.map(|b| b ^ 0x5c));
    outer.update(inner);
    outer.finalize().into()
}

fn b64(b: &[u8]) -> String {
    data_encoding::BASE64URL_NOPAD.encode(b)
}

/// Equal in constant time.
fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// Whether `token` has the shape of a signed token (not whether it is good).
pub fn looks_signed(token: &str) -> bool {
    token.starts_with(&format!("{PREFIX}."))
}

/// A token for `claims`, signed with `key`.
pub fn sign(key: &[u8], claims: &Claims) -> String {
    let body = b64(&serde_json::to_vec(claims).expect("claims serialize"));
    let signed = format!("{PREFIX}.{body}");
    let mac = hmac(key, signed.as_bytes());
    format!("{signed}.{}", b64(&mac))
}

/// The claims of a good token: the MAC matches, it is not past its end
/// time at `now`, and it is of `deployment`.
pub fn verify(key: &[u8], token: &str, deployment: &str, now: u64) -> Result<Claims, Bad> {
    if !looks_signed(token) {
        return Err(Bad::NotSigned);
    }
    let (signed, mac) = token.rsplit_once('.').ok_or(Bad::Forged)?;
    let mac = data_encoding::BASE64URL_NOPAD
        .decode(mac.as_bytes())
        .map_err(|_| Bad::Forged)?;
    if !same(&hmac(key, signed.as_bytes()), &mac) {
        return Err(Bad::Forged);
    }
    let body = signed
        .strip_prefix(&format!("{PREFIX}."))
        .ok_or(Bad::Forged)?;
    let raw = data_encoding::BASE64URL_NOPAD
        .decode(body.as_bytes())
        .map_err(|_| Bad::Forged)?;
    let c: Claims = serde_json::from_slice(&raw).map_err(|_| Bad::Forged)?;
    if c.d != deployment {
        return Err(Bad::Deployment);
    }
    if c.x <= now {
        return Err(Bad::Expired);
    }
    Ok(c)
}

/// The deployment's runner key: made once (the first writer wins), then
/// read.
pub async fn key(app: &App) -> Res<Vec<u8>> {
    // The key never changes once made: read it once per process.
    if let Some(k) = app.runner_key.get() {
        return Ok(k.clone());
    }
    let k = read_or_make(app).await?;
    Ok(app.runner_key.get_or_init(|| k).clone())
}

async fn read_or_make(app: &App) -> Res<Vec<u8>> {
    if let Some(k) = app.secret(KEY_ID).await? {
        return decode_key(&k);
    }
    let s = Secret {
        id: KEY_ID.into(),
        value: crate::app::random_hex(32),
        created: crate::app::now_ms(),
    };
    app.spaces
        .write(
            DEPLOYMENT,
            Cmd::Ensure {
                kind: "secret".into(),
                id: KEY_ID.into(),
                parent: None,
                sort: s.created as i64,
                data: serde_json::to_value(&s).expect("secrets serialize"),
            },
        )
        .await?;
    let k = app
        .secret(KEY_ID)
        .await?
        .ok_or_else(|| SpaceError::Refused("the runner key was not saved".into()))?;
    decode_key(&k)
}

fn decode_key(hex: &str) -> Res<Vec<u8>> {
    data_encoding::HEXLOWER
        .decode(hex.as_bytes())
        .map_err(|_| SpaceError::Refused("the runner key is not hex".into()))
}

/// A token for the sandbox `sandbox` of `run`, made at lease epoch `epoch`.
pub async fn issue(
    app: &App,
    deployment: &str,
    space: &str,
    run: &str,
    sandbox: &str,
    epoch: u64,
) -> Res<String> {
    let key = key(app).await?;
    Ok(sign(
        &key,
        &Claims {
            d: deployment.into(),
            s: space.into(),
            r: run.into(),
            b: sandbox.into(),
            e: epoch,
            x: app.now() + LIFE_MS,
        },
    ))
}

/// The claims of `token` if it is a good token of `deployment` now.
pub async fn check(app: &App, deployment: &str, token: &str) -> Result<Claims, Bad> {
    if !looks_signed(token) {
        return Err(Bad::NotSigned);
    }
    let key = key(app).await.map_err(|_| Bad::Unavailable)?;
    verify(&key, token, deployment, app.now())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn claims() -> Claims {
        Claims {
            d: "dep".into(),
            s: "default".into(),
            r: "run-1".into(),
            b: "ether-dep-run-1-1".into(),
            e: 1,
            x: 2_000,
        }
    }

    #[test]
    fn hmac_matches_rfc_4231_case_2() {
        let mac = hmac(b"Jefe", b"what do ya want for nothing?");
        assert_eq!(
            data_encoding::HEXLOWER.encode(&mac),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
    }

    #[test]
    fn a_token_is_taken_only_whole_unexpired_and_of_its_deployment() {
        let key = [7u8; 32];
        let t = sign(&key, &claims());
        assert!(looks_signed(&t));
        assert_eq!(verify(&key, &t, "dep", 1_000), Ok(claims()));
        assert_eq!(verify(&key, &t, "dep", 2_000), Err(Bad::Expired));
        assert_eq!(verify(&key, &t, "other", 1_000), Err(Bad::Deployment));
        assert_eq!(verify(&[8u8; 32], &t, "dep", 1_000), Err(Bad::Forged));
        // Claims changed after the signature: another run.
        let mut other = claims();
        other.r = "run-2".into();
        let forged_body = sign(&[9u8; 32], &other);
        let (_, mac) = t.rsplit_once('.').unwrap();
        let (body, _) = forged_body.rsplit_once('.').unwrap();
        assert_eq!(
            verify(&key, &format!("{body}.{mac}"), "dep", 1_000),
            Err(Bad::Forged)
        );
        assert_eq!(verify(&key, "0123abcd", "dep", 1_000), Err(Bad::NotSigned));
        assert_eq!(verify(&key, "ert1.x", "dep", 1_000), Err(Bad::Forged));
    }
}
