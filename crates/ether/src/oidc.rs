//! OpenID Connect sign-in for people: the local identity adapter.
//!
//! Authorization code flow with PKCE against any standard provider. Ether
//! reads the provider's discovery document, sends the browser to its
//! authorization endpoint, exchanges the code at the token endpoint, and
//! checks the ID token: the signature against the provider's JWKS, `iss`,
//! `aud` (and `azp` when there are more audiences), `exp` and `nonce`.
//!
//! The ID token comes straight from the token endpoint over TLS, but Ether
//! checks the signature anyway, so a wrong or spoofed token endpoint cannot
//! sign anyone in.

use std::time::Duration;

use data_encoding::BASE64URL_NOPAD;
use jsonwebtoken::jwk::{JwkSet, PublicKeyUse};
use jsonwebtoken::{Algorithm, DecodingKey, Validation};
use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};

/// The clock skew that `exp` allows, in seconds.
pub const LEEWAY_S: u64 = 60;

/// The signing algorithms that Ether accepts in an ID token. No HMAC: the
/// client secret must never be enough to make a token.
const ALGS: &[Algorithm] = &[
    Algorithm::RS256,
    Algorithm::RS384,
    Algorithm::RS512,
    Algorithm::PS256,
    Algorithm::PS384,
    Algorithm::PS512,
    Algorithm::ES256,
    Algorithm::ES384,
    Algorithm::EdDSA,
];

/// The parts of a provider's discovery document that Ether uses.
#[derive(Clone, Debug, Deserialize)]
pub struct Discovery {
    pub issuer: String,
    pub authorization_endpoint: String,
    pub token_endpoint: String,
    pub jwks_uri: String,
    #[serde(default)]
    pub token_endpoint_auth_methods_supported: Option<Vec<String>>,
}

/// The claims of a checked ID token that Ether uses.
#[derive(Clone, Debug, Deserialize)]
pub struct IdClaims {
    pub iss: String,
    pub sub: String,
    pub aud: Value,
    pub exp: u64,
    #[serde(default)]
    pub nonce: Option<String>,
    #[serde(default)]
    pub azp: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub preferred_username: Option<String>,
    #[serde(default)]
    pub email: Option<String>,
    /// Entra: the user's object ID in the tenant (Graph's user ID).
    #[serde(default)]
    pub oid: Option<String>,
    /// Entra: the object IDs of the user's groups, when the app registration
    /// sends the groups claim and they fit.
    #[serde(default)]
    pub groups: Option<Vec<String>>,
    /// Entra: the groups did not fit (implicit flow); ask Graph.
    #[serde(default)]
    pub hasgroups: Option<bool>,
    /// Entra: `{"groups": "src1"}` when the groups did not fit (more than 200
    /// in a JWT); ask Graph.
    #[serde(default, rename = "_claim_names")]
    pub claim_names: Option<Value>,
}

impl IdClaims {
    /// A name for a new person: `name`, else `preferred_username`, else
    /// `email`.
    pub fn display_name(&self) -> String {
        [&self.name, &self.preferred_username, &self.email]
            .into_iter()
            .flatten()
            .map(|s| s.trim())
            .find(|s| !s.is_empty())
            .unwrap_or("New person")
            .to_string()
    }

    /// An email for a new person: `email`, else `preferred_username` when it
    /// looks like one (Entra sends the email claim only when asked).
    pub fn email_guess(&self) -> Option<String> {
        self.email
            .clone()
            .or_else(|| self.preferred_username.clone().filter(|u| u.contains('@')))
            .map(|e| e.trim().to_string())
            .filter(|e| !e.is_empty())
    }

    /// The token says that the groups did not fit in it (the overage case):
    /// the list is at Graph.
    pub fn groups_overage(&self) -> bool {
        self.hasgroups == Some(true)
            || self
                .claim_names
                .as_ref()
                .is_some_and(|c| c.get("groups").is_some())
    }
}

/// How the client proves itself at the token endpoint.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClientAuth {
    /// A public client: the client ID only.
    Public,
    /// A client secret.
    Secret(String),
    /// A client assertion (a JWT, for example a managed identity token that a
    /// federated credential trusts): `client_assertion` with the type
    /// `jwt-bearer`, never a secret.
    Assertion(String),
}

/// The `client_assertion_type` of a JWT assertion (RFC 7523).
pub const JWT_BEARER: &str = "urn:ietf:params:oauth:client-assertion-type:jwt-bearer";

impl ClientAuth {
    /// Adds the credential to a token request form that already has
    /// `client_id` (`client_secret_post` for a secret).
    pub fn add_to_form<'a>(&'a self, form: &mut Vec<(&'a str, &'a str)>) {
        match self {
            ClientAuth::Public => {}
            ClientAuth::Secret(s) => form.push(("client_secret", s.as_str())),
            ClientAuth::Assertion(a) => {
                form.push(("client_assertion_type", JWT_BEARER));
                form.push(("client_assertion", a.as_str()));
            }
        }
    }
}

pub fn http() -> reqwest::Client {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(20))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .expect("the HTTP client builds")
}

/// An issuer must use HTTPS. Plain HTTP is allowed only on the loopback
/// address, for a provider on this computer (and for tests).
pub fn check_issuer_url(issuer: &str) -> Result<(), String> {
    let u = reqwest::Url::parse(issuer).map_err(|_| "the issuer is not a URL".to_string())?;
    match u.scheme() {
        "https" => Ok(()),
        "http"
            if matches!(
                u.host_str(),
                Some("127.0.0.1" | "localhost" | "[::1]" | "::1")
            ) =>
        {
            Ok(())
        }
        _ => Err("the issuer must be an https URL".into()),
    }
}

/// Reads `{issuer}/.well-known/openid-configuration`. The document's
/// `issuer` must equal the configured issuer exactly.
pub async fn discover(http: &reqwest::Client, issuer: &str) -> Result<Discovery, String> {
    check_issuer_url(issuer)?;
    let url = format!(
        "{}/.well-known/openid-configuration",
        issuer.trim_end_matches('/')
    );
    let resp = http
        .get(&url)
        .send()
        .await
        .map_err(|e| format!("the provider did not answer: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!(
            "the provider's discovery document answered {}",
            resp.status()
        ));
    }
    let d: Discovery = resp
        .json()
        .await
        .map_err(|e| format!("the provider's discovery document is not valid: {e}"))?;
    if d.issuer != issuer {
        return Err(format!(
            "the provider names its issuer {}, not {issuer}",
            d.issuer
        ));
    }
    Ok(d)
}

/// A PKCE code verifier and its S256 challenge.
pub fn pkce() -> (String, String) {
    let verifier = crate::app::random_hex(32);
    let challenge = challenge_of(&verifier);
    (verifier, challenge)
}

pub fn challenge_of(verifier: &str) -> String {
    BASE64URL_NOPAD.encode(&Sha256::digest(verifier.as_bytes()))
}

/// The scope of a sign-in: the person's ID.
pub const SIGN_IN_SCOPE: &str = "openid profile email";

/// The scope of an Entra sign-in: also `offline_access`, for the refresh
/// token that the person's delegated calls (Azure DevOps) redeem.
pub const ENTRA_SIGN_IN_SCOPE: &str = "openid profile email offline_access";

/// The URL that sends the browser to the provider, asking for `scope`.
#[allow(clippy::too_many_arguments)]
pub fn authorize_url(
    d: &Discovery,
    client_id: &str,
    redirect_uri: &str,
    state: &str,
    nonce: &str,
    challenge: &str,
    scope: &str,
) -> Result<String, String> {
    let mut u = reqwest::Url::parse(&d.authorization_endpoint)
        .map_err(|_| "the provider's authorization endpoint is not a URL".to_string())?;
    u.query_pairs_mut()
        .append_pair("response_type", "code")
        .append_pair("client_id", client_id)
        .append_pair("redirect_uri", redirect_uri)
        .append_pair("scope", scope)
        .append_pair("state", state)
        .append_pair("nonce", nonce)
        .append_pair("code_challenge", challenge)
        .append_pair("code_challenge_method", "S256");
    Ok(u.into())
}

/// What the token endpoint gave for a code.
pub struct Exchanged {
    pub id_token: String,
    /// With `offline_access`: the refresh token.
    pub refresh_token: Option<String>,
}

/// Exchanges the authorization code for tokens: the ID token, and the
/// refresh token if the provider gave one.
/// With a client secret, Ether uses `client_secret_basic`, or
/// `client_secret_post` if the provider supports only that. With an
/// assertion it sends `client_assertion` (`private_key_jwt` style).
pub async fn exchange(
    http: &reqwest::Client,
    d: &Discovery,
    client_id: &str,
    auth: &ClientAuth,
    code: &str,
    verifier: &str,
    redirect_uri: &str,
) -> Result<Exchanged, String> {
    let mut form = vec![
        ("grant_type", "authorization_code"),
        ("code", code),
        ("redirect_uri", redirect_uri),
        ("code_verifier", verifier),
    ];
    let mut req = http.post(&d.token_endpoint);
    match auth {
        ClientAuth::Secret(s) => {
            let methods = d
                .token_endpoint_auth_methods_supported
                .clone()
                .unwrap_or_default();
            let post_only = methods.iter().any(|m| m == "client_secret_post")
                && !methods.iter().any(|m| m == "client_secret_basic");
            if post_only {
                form.push(("client_id", client_id));
                form.push(("client_secret", s.as_str()));
            } else {
                // RFC 6749 2.3.1: form-encode both parts before Basic.
                let user = form_body(&[("", client_id)]);
                let pass = form_body(&[("", s.as_str())]);
                let (user, pass) = (&user[1..], &pass[1..]);
                req = req.basic_auth(user, Some(pass));
            }
        }
        ClientAuth::Public => form.push(("client_id", client_id)),
        ClientAuth::Assertion(_) => {
            form.push(("client_id", client_id));
            auth.add_to_form(&mut form);
        }
    }
    let resp = req
        .header("accept", "application/json")
        .header("content-type", "application/x-www-form-urlencoded")
        .body(form_body(&form))
        .send()
        .await
        .map_err(|e| format!("the provider's token endpoint did not answer: {e}"))?;
    let status = resp.status();
    let body: Value = resp
        .json()
        .await
        .map_err(|_| format!("the provider's token endpoint answered {status}"))?;
    if !status.is_success() {
        let why = body["error_description"]
            .as_str()
            .or(body["error"].as_str())
            .unwrap_or("no reason given");
        return Err(format!("the provider refused the code: {why}"));
    }
    let id_token = body["id_token"]
        .as_str()
        .map(str::to_string)
        .ok_or("the provider sent no ID token")?;
    Ok(Exchanged {
        id_token,
        refresh_token: body["refresh_token"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_string),
    })
}

/// `application/x-www-form-urlencoded` pairs.
pub(crate) fn form_body(pairs: &[(&str, &str)]) -> String {
    let mut u = reqwest::Url::parse("x:").expect("a URL");
    u.query_pairs_mut().extend_pairs(pairs);
    u.query().unwrap_or_default().to_string()
}

pub async fn jwks(http: &reqwest::Client, d: &Discovery) -> Result<JwkSet, String> {
    let resp = http
        .get(&d.jwks_uri)
        .send()
        .await
        .map_err(|e| format!("the provider's keys did not load: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("the provider's keys answered {}", resp.status()));
    }
    resp.json()
        .await
        .map_err(|e| format!("the provider's keys are not valid: {e}"))
}

/// Checks an ID token: signature (a key of `keys`, by `kid`), `iss`, `aud`,
/// `azp`, `exp` against `now_s` (seconds since 1970) and `nonce`. `nonce` is
/// None only for a renewed ID token (from a refresh token), which has none.
pub fn verify(
    token: &str,
    keys: &JwkSet,
    issuer: &str,
    client_id: &str,
    nonce: Option<&str>,
    now_s: u64,
) -> Result<IdClaims, String> {
    let bad = |why: &str| format!("the ID token is not valid: {why}");
    let header = jsonwebtoken::decode_header(token).map_err(|_| bad("not a JWT"))?;
    if !ALGS.contains(&header.alg) {
        return Err(bad("its signing algorithm is not allowed"));
    }
    let signing = |k: &&jsonwebtoken::jwk::Jwk| {
        !matches!(k.common.public_key_use, Some(PublicKeyUse::Encryption))
    };
    let jwk = match &header.kid {
        Some(kid) => keys.find(kid).filter(signing),
        None => {
            let mut sig = keys.keys.iter().filter(signing);
            match (sig.next(), sig.next()) {
                (Some(k), None) => Some(k),
                _ => None,
            }
        }
    }
    .ok_or_else(|| bad("no provider key matches it"))?;
    if let Some(a) = &jwk.common.key_algorithm
        && a.to_string() != format!("{:?}", header.alg)
    {
        return Err(bad("the key is for another algorithm"));
    }
    let key = DecodingKey::from_jwk(jwk).map_err(|_| bad("the provider key is not usable"))?;
    let mut v = Validation::new(header.alg);
    v.set_issuer(&[issuer]);
    v.set_audience(&[client_id]);
    v.set_required_spec_claims(&["exp", "iss", "aud", "sub"]);
    // Ether checks `exp` itself, against the time it is given.
    v.validate_exp = false;
    let data = jsonwebtoken::decode::<IdClaims>(token, &key, &v).map_err(|e| {
        use jsonwebtoken::errors::ErrorKind as K;
        match e.kind() {
            K::InvalidSignature => bad("the signature does not match"),
            K::InvalidIssuer => bad("another issuer made it"),
            K::InvalidAudience => bad("it is for another client"),
            K::MissingRequiredClaim(c) => bad(&format!("it has no {c}")),
            _ => bad(&e.to_string()),
        }
    })?;
    let c = data.claims;
    if now_s > c.exp.saturating_add(LEEWAY_S) {
        return Err(bad("it expired"));
    }
    if let Value::Array(a) = &c.aud
        && a.len() > 1
        && c.azp.as_deref() != Some(client_id)
    {
        return Err(bad("it is for another client"));
    }
    if nonce.is_some() && c.nonce.as_deref() != nonce {
        return Err(bad("the nonce does not match"));
    }
    if c.sub.is_empty() {
        return Err(bad("it has no subject"));
    }
    Ok(c)
}

/// The ID of the link object of a subject.
pub fn link_id(issuer: &str, subject: &str) -> String {
    crate::app::sha256_hex(&format!("{issuer}\n{subject}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use aws_lc_rs::rand::SystemRandom;
    use aws_lc_rs::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair};
    use jsonwebtoken::{EncodingKey, Header};
    use serde_json::json;

    struct Key {
        pkcs8: Vec<u8>,
        jwks: JwkSet,
    }

    fn key(kid: &str) -> Key {
        let pkcs8 =
            EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &SystemRandom::new())
                .unwrap();
        let kp =
            EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, pkcs8.as_ref()).unwrap();
        let p = kp.public_key().as_ref();
        let jwks = serde_json::from_value(json!({"keys": [{
            "kty": "EC", "crv": "P-256", "use": "sig", "alg": "ES256", "kid": kid,
            "x": BASE64URL_NOPAD.encode(&p[1..33]), "y": BASE64URL_NOPAD.encode(&p[33..65]),
        }]}))
        .unwrap();
        Key {
            pkcs8: pkcs8.as_ref().to_vec(),
            jwks,
        }
    }

    fn sign(k: &Key, kid: &str, claims: Value) -> String {
        let mut h = Header::new(Algorithm::ES256);
        h.kid = Some(kid.into());
        jsonwebtoken::encode(&h, &claims, &EncodingKey::from_ec_der(&k.pkcs8)).unwrap()
    }

    const ISS: &str = "https://id.example.test";
    const T: u64 = 1_800_000_000;

    fn claims() -> Value {
        json!({"iss": ISS, "sub": "s1", "aud": "client-1", "exp": T + 300, "iat": T, "nonce": "n1"})
    }

    #[test]
    fn a_good_token_passes() {
        let k = key("k1");
        let c = verify(
            &sign(&k, "k1", claims()),
            &k.jwks,
            ISS,
            "client-1",
            Some("n1"),
            T,
        )
        .unwrap();
        assert_eq!(c.sub, "s1");
    }

    #[test]
    fn exp_is_checked_against_the_given_time() {
        let k = key("k1");
        let t = sign(&k, "k1", claims());
        let ok = |now| verify(&t, &k.jwks, ISS, "client-1", Some("n1"), now);
        assert!(ok(T + 300 + LEEWAY_S).is_ok());
        assert!(ok(T + 300 + LEEWAY_S + 1).unwrap_err().contains("expired"));
    }

    #[test]
    fn wrong_signature_issuer_audience_nonce_and_azp_fail() {
        let k = key("k1");
        let other = key("k1");
        let t = sign(&other, "k1", claims());
        let e = verify(&t, &k.jwks, ISS, "client-1", Some("n1"), T).unwrap_err();
        assert!(e.contains("signature"), "{e}");

        let t = sign(&k, "k1", claims());
        let e = verify(&t, &k.jwks, "https://other.test", "client-1", Some("n1"), T).unwrap_err();
        assert!(e.contains("issuer"), "{e}");
        let e = verify(&t, &k.jwks, ISS, "client-2", Some("n1"), T).unwrap_err();
        assert!(e.contains("client"), "{e}");
        let e = verify(&t, &k.jwks, ISS, "client-1", Some("n2"), T).unwrap_err();
        assert!(e.contains("nonce"), "{e}");

        let mut c = claims();
        c["aud"] = json!(["client-1", "client-9"]);
        let t = sign(&k, "k1", c.clone());
        assert!(verify(&t, &k.jwks, ISS, "client-1", Some("n1"), T).is_err());
        c["azp"] = json!("client-1");
        let t = sign(&k, "k1", c);
        assert!(verify(&t, &k.jwks, ISS, "client-1", Some("n1"), T).is_ok());

        let t = sign(&k, "k-unknown", claims());
        let e = verify(&t, &k.jwks, ISS, "client-1", Some("n1"), T).unwrap_err();
        assert!(e.contains("no provider key"), "{e}");
    }

    #[test]
    fn an_hmac_token_is_refused() {
        let k = key("k1");
        let t = jsonwebtoken::encode(
            &Header::new(Algorithm::HS256),
            &claims(),
            &EncodingKey::from_secret(b"client-secret").unwrap(),
        )
        .unwrap();
        let e = verify(&t, &k.jwks, ISS, "client-1", Some("n1"), T).unwrap_err();
        assert!(e.contains("algorithm"), "{e}");
    }

    #[test]
    fn issuer_urls() {
        assert!(check_issuer_url("https://id.example.test").is_ok());
        assert!(check_issuer_url("http://127.0.0.1:9000").is_ok());
        assert!(check_issuer_url("http://id.example.test").is_err());
    }

    #[test]
    fn pkce_challenge_is_base64url_sha256() {
        assert_eq!(
            challenge_of("dBjftJeZ4CK1-mWjXzD4xbg0b2pT8QF6nHy1h2BHNeX"),
            "jr0CX0qLELEYOkMyBuOIl28hCAQMjDUnW3Csf8jvB-M"
        );
    }
}
