//! GitHub App auth: the app JWT (RS256) that the app signs with its private
//! key, and the installation access tokens that runs use. Ether caches an
//! installation token until shortly before it expires.
//!
//! GitHub's rules for the JWT: `iat` may be back-dated for clock drift, `exp`
//! must be at most 10 minutes after the time GitHub receives it, and `iss` is
//! the app ID (or the client ID).

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{RSA_PKCS1_SHA256, RsaKeyPair};
use data_encoding::{BASE64, BASE64URL_NOPAD};
use serde_json::{Value, json};

use crate::config::GitHosts;
use crate::github::{GhError, Github};
use crate::triggers::ms_of_iso;

/// `iat` is this far in the past, for clock drift.
pub const JWT_BACKDATE_S: u64 = 60;
/// `exp` is this far in the future: under GitHub's limit of 10 minutes.
pub const JWT_LIFE_S: u64 = 9 * 60;
/// A cached installation token is renewed when less than this is left.
pub const TOKEN_MARGIN_S: u64 = 5 * 60;

type Res<T> = Result<T, GhError>;

/// The app ID and private key of a GitHub App.
pub struct AppKey {
    app_id: String,
    key: RsaKeyPair,
}

impl AppKey {
    /// Reads the private key that GitHub gives (PEM, PKCS#1 `RSA PRIVATE
    /// KEY`) or a PKCS#8 `PRIVATE KEY`.
    pub fn from_pem(app_id: &str, pem: &str) -> Res<Self> {
        let app_id = app_id.trim();
        if app_id.is_empty() {
            return Err(GhError("enter the app ID".into()));
        }
        let (label, der) = pem_der(pem)?;
        let key = match label.as_str() {
            "RSA PRIVATE KEY" => RsaKeyPair::from_der(&der),
            "PRIVATE KEY" => RsaKeyPair::from_pkcs8(&der),
            other => return Err(GhError(format!("not an RSA private key: {other}"))),
        }
        .map_err(|e| GhError(format!("the private key is not valid: {e}")))?;
        Ok(AppKey {
            app_id: app_id.into(),
            key,
        })
    }

    /// The app JWT at `now_s` (seconds since 1970).
    pub fn jwt(&self, now_s: u64) -> Res<String> {
        let header =
            BASE64URL_NOPAD.encode(json!({"alg": "RS256", "typ": "JWT"}).to_string().as_bytes());
        let claims = BASE64URL_NOPAD.encode(jwt_claims(&self.app_id, now_s).to_string().as_bytes());
        let msg = format!("{header}.{claims}");
        let mut sig = vec![0u8; self.key.public_modulus_len()];
        self.key
            .sign(
                &RSA_PKCS1_SHA256,
                &SystemRandom::new(),
                msg.as_bytes(),
                &mut sig,
            )
            .map_err(|_| GhError("signing the app JWT failed".into()))?;
        Ok(format!("{msg}.{}", BASE64URL_NOPAD.encode(&sig)))
    }
}

/// The JWT claims: a numeric app ID goes as a number, a client ID as text.
pub fn jwt_claims(app_id: &str, now_s: u64) -> Value {
    let iss = match app_id.parse::<u64>() {
        Ok(n) => json!(n),
        Err(_) => json!(app_id),
    };
    json!({
        "iat": now_s.saturating_sub(JWT_BACKDATE_S),
        "exp": now_s + JWT_LIFE_S,
        "iss": iss,
    })
}

/// The label and the bytes of the first PEM block.
fn pem_der(pem: &str) -> Res<(String, Vec<u8>)> {
    // A key pasted into one line of JSON may carry `\n` as text.
    let pem = pem.trim().replace("\\n", "\n");
    let bad = || GhError("the private key is not PEM (-----BEGIN ... KEY-----)".into());
    let start = pem.find("-----BEGIN ").ok_or_else(bad)?;
    let rest = &pem[start + "-----BEGIN ".len()..];
    let end_label = rest.find("-----").ok_or_else(bad)?;
    let label = rest[..end_label].to_string();
    let body = &rest[end_label + 5..];
    let end = body.find("-----END ").ok_or_else(bad)?;
    let b64: String = body[..end].chars().filter(|c| !c.is_whitespace()).collect();
    let der = BASE64.decode(b64.as_bytes()).map_err(|_| bad())?;
    Ok((label, der))
}

/// Installation tokens by connection, installation and repository, with
/// their expiry (seconds since 1970).
#[derive(Default)]
pub struct TokenCache {
    map: Mutex<HashMap<String, (String, u64)>>,
}

impl TokenCache {
    /// The cached token if more than [`TOKEN_MARGIN_S`] is left at `now_s`.
    pub fn get(&self, key: &str, now_s: u64) -> Option<String> {
        let map = self.map.lock().expect("the token cache lock");
        map.get(key)
            .filter(|(_, exp)| *exp > now_s + TOKEN_MARGIN_S)
            .map(|(t, _)| t.clone())
    }

    pub fn put(&self, key: &str, token: &str, expires_s: u64) {
        self.map
            .lock()
            .expect("the token cache lock")
            .insert(key.into(), (token.into(), expires_s));
    }
}

/// The node's cache of installation tokens.
pub static TOKENS: LazyLock<TokenCache> = LazyLock::new(TokenCache::default);

/// A GitHub App connection: the app, its private key and the installation.
pub struct AppAuth {
    pub app_id: String,
    pub pem: String,
    pub installation: u64,
}

/// An installation access token for `auth`, from the cache or a new one.
/// With `repo` (`owner/name`), the token is narrowed to that repository.
pub async fn installation_token(
    hosts: &GitHosts,
    cache: &TokenCache,
    conn_id: &str,
    auth: &AppAuth,
    repo: Option<&str>,
    now_s: u64,
) -> Res<String> {
    minted(hosts, cache, conn_id, auth, repo, false, now_s).await
}

/// A token for the reads of public repositories
/// ([`crate::github_public`]): of `auth`'s installation, but only for `repo`
/// (the run's own) and only `metadata: read`. It opens no other private
/// repository; what it gives is the app's rate limit.
pub async fn public_token(
    hosts: &GitHosts,
    cache: &TokenCache,
    conn_id: &str,
    auth: &AppAuth,
    repo: &str,
    now_s: u64,
) -> Res<String> {
    // Without a repository, GitHub would give a token for all of them.
    if !repo.split_once('/').is_some_and(|(_, n)| !n.is_empty()) {
        return Err(GhError("a public token needs the run's repository".into()));
    }
    minted(hosts, cache, conn_id, auth, Some(repo), true, now_s).await
}

async fn minted(
    hosts: &GitHosts,
    cache: &TokenCache,
    conn_id: &str,
    auth: &AppAuth,
    repo: Option<&str>,
    metadata_only: bool,
    now_s: u64,
) -> Res<String> {
    let key = format!(
        "{conn_id}:{}:{}{}",
        auth.installation,
        repo.unwrap_or("*"),
        if metadata_only { ":metadata" } else { "" }
    );
    if let Some(t) = cache.get(&key, now_s) {
        return Ok(t);
    }
    let jwt = AppKey::from_pem(&auth.app_id, &auth.pem)?.jwt(now_s)?;
    let names: Vec<&str> = repo
        .and_then(|r| r.split_once('/'))
        .map(|(_, n)| vec![n])
        .unwrap_or_default();
    let (token, expires_at) = Github::new(hosts, &jwt)
        .create_installation_token(
            auth.installation,
            &names,
            metadata_only.then(|| json!({"metadata": "read"})),
        )
        .await?;
    // GitHub gives an hour; with no readable expiry, keep it for 10 minutes.
    let expires_s = ms_of_iso(&expires_at)
        .map(|ms| ms / 1000)
        .unwrap_or(now_s + TOKEN_MARGIN_S + 5 * 60);
    cache.put(&key, &token, expires_s);
    Ok(token)
}

#[cfg(test)]
mod tests {
    use super::*;
    use aws_lc_rs::encoding::AsDer;
    use aws_lc_rs::rsa::{KeyPair, KeySize};
    use aws_lc_rs::signature::{KeyPair as _, RSA_PKCS1_2048_8192_SHA256, UnparsedPublicKey};

    fn pem(label: &str, der: &[u8]) -> String {
        let b64 = BASE64.encode(der);
        let lines: Vec<&str> = b64
            .as_bytes()
            .chunks(64)
            .map(|c| std::str::from_utf8(c).unwrap())
            .collect();
        format!(
            "-----BEGIN {label}-----\n{}\n-----END {label}-----\n",
            lines.join("\n")
        )
    }

    /// The RSAPrivateKey (PKCS#1) inside a PKCS#8 key: the content of its
    /// OCTET STRING, after the version and the algorithm.
    fn pkcs1_of(pkcs8: &[u8]) -> Vec<u8> {
        // SEQUENCE (30 82 len len), INTEGER 0 (02 01 00), the algorithm
        // SEQUENCE (30 0d ...), OCTET STRING (04 82 len len).
        assert_eq!(&pkcs8[..2], &[0x30, 0x82]);
        assert_eq!(&pkcs8[4..7], &[0x02, 0x01, 0x00]);
        assert_eq!(&pkcs8[7..9], &[0x30, 0x0d]);
        assert_eq!(&pkcs8[22..24], &[0x04, 0x82]);
        let len = ((pkcs8[24] as usize) << 8) | pkcs8[25] as usize;
        pkcs8[26..26 + len].to_vec()
    }

    fn claims_of(jwt: &str) -> (Value, Value) {
        let parts: Vec<&str> = jwt.split('.').collect();
        assert_eq!(parts.len(), 3);
        let h = BASE64URL_NOPAD.decode(parts[0].as_bytes()).unwrap();
        let c = BASE64URL_NOPAD.decode(parts[1].as_bytes()).unwrap();
        (
            serde_json::from_slice(&h).unwrap(),
            serde_json::from_slice(&c).unwrap(),
        )
    }

    #[test]
    fn the_jwt_is_rs256_with_github_claims_and_verifies() {
        let kp = KeyPair::generate(KeySize::Rsa2048).unwrap();
        let pkcs8 = kp.as_der().unwrap();
        let public = kp.public_key().as_ref().to_vec();
        let now = 1_900_000_000;
        // GitHub gives PKCS#1; PKCS#8 works too.
        for p in [
            pem("RSA PRIVATE KEY", &pkcs1_of(pkcs8.as_ref())),
            pem("PRIVATE KEY", pkcs8.as_ref()),
        ] {
            let key = AppKey::from_pem("12345", &p).unwrap();
            let jwt = key.jwt(now).unwrap();
            let (h, c) = claims_of(&jwt);
            assert_eq!(h, json!({"alg": "RS256", "typ": "JWT"}));
            assert_eq!(c["iss"], json!(12345));
            assert_eq!(c["iat"], json!(now - 60));
            assert_eq!(c["exp"], json!(now + 540));
            // At most 10 minutes from iat to exp.
            assert!(c["exp"].as_u64().unwrap() - c["iat"].as_u64().unwrap() <= 600);
            let (msg, sig) = jwt.rsplit_once('.').unwrap();
            let sig = BASE64URL_NOPAD.decode(sig.as_bytes()).unwrap();
            UnparsedPublicKey::new(&RSA_PKCS1_2048_8192_SHA256, &public)
                .verify(msg.as_bytes(), &sig)
                .expect("the signature verifies with the public key");
        }
        // A client ID goes as text; a pasted key with `\n` as text works.
        let one_line = pem("PRIVATE KEY", pkcs8.as_ref()).replace('\n', "\\n");
        let jwt = AppKey::from_pem("Iv1.abc", &one_line)
            .unwrap()
            .jwt(now)
            .unwrap();
        assert_eq!(claims_of(&jwt).1["iss"], json!("Iv1.abc"));
    }

    #[test]
    fn a_bad_key_or_app_id_is_refused() {
        assert!(AppKey::from_pem("1", "not a key").is_err());
        assert!(AppKey::from_pem("1", &pem("RSA PRIVATE KEY", b"junk")).is_err());
        assert!(AppKey::from_pem("1", &pem("EC PRIVATE KEY", b"junk")).is_err());
        let kp = KeyPair::generate(KeySize::Rsa2048).unwrap();
        let p = pem("PRIVATE KEY", kp.as_der().unwrap().as_ref());
        assert!(AppKey::from_pem(" ", &p).is_err());
    }

    #[test]
    fn a_cached_token_is_renewed_shortly_before_it_expires() {
        let c = TokenCache::default();
        let t0 = 1_900_000_000;
        assert_eq!(c.get("k", t0), None);
        c.put("k", "ghs_1", t0 + 3600);
        assert_eq!(c.get("k", t0).as_deref(), Some("ghs_1"));
        // Up to the margin before the expiry, the token is kept.
        let last = t0 + 3600 - TOKEN_MARGIN_S - 1;
        assert_eq!(c.get("k", last).as_deref(), Some("ghs_1"));
        // Inside the margin it is not: the caller gets a new one.
        assert_eq!(c.get("k", last + 1), None);
        assert_eq!(c.get("k", t0 + 4000), None);
        // Another key (another repository) has its own token.
        assert_eq!(c.get("k2", t0), None);
        c.put("k", "ghs_2", t0 + 7200);
        assert_eq!(c.get("k", last + 1).as_deref(), Some("ghs_2"));
    }
}
