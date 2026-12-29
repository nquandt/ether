//! A fake Microsoft Entra ID for the Agent ID and delegated Azure DevOps
//! tests: discovery, JWKS, the authorization endpoint, the token endpoint
//! and the managed identity endpoint (IMDS form), on loopback.
//!
//! The token endpoint takes:
//!
//! - `authorization_code`: the sign-in app with the deployment's assertion;
//!   an ID token with `oid` and `groups`, and a refresh token when the
//!   sign-in asked for `offline_access`.
//! - `refresh_token`: the person's refresh token for the Azure DevOps scope,
//!   or for a new ID token (`openid`) with the groups that the person is in
//!   now, with the sign-in app's assertion. Each one works once: the answer has a
//!   new (rotated) refresh token and a delegated access token.
//! - The Agent ID chain: T1 (`client_credentials` of the blueprint with
//!   `fmi_path`), T2 (`client_credentials` of the agent identity with T1)
//!   and T3 (`user_fic` of the agent identity with T1 and T2, for the agent
//!   user). T3 is a JWT with the claims of an agent user token
//!   (`xms_sub_fct` 13, `idtyp` user, `oid` the agent user, `azp` the agent
//!   identity, `xms_par_app_azp` the blueprint).
//!
//! Each parameter is checked. A wrong one is recorded in `errors` (the test
//! asserts it stays empty) and refused, so a mistake fails the test with a
//! reason instead of a panic in a server task.
//!
//! The managed identity endpoint gives only the federated credential
//! audience (`api://AzureADTokenExchange`) and Key Vault; it refuses and
//! counts an ask for Azure DevOps: the deployment's identity is never an
//! Azure DevOps identity.

#![allow(dead_code)]

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair};
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::{Form, Json, Router};
use data_encoding::{BASE64, BASE64URL_NOPAD};
use ether_sign_in::entra_sign_in::{EntraConfig, EntraCredential, TokenKeySource};
use jsonwebtoken::{Algorithm, EncodingKey, Header};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::sync::Semaphore;

pub const CLIENT: &str = "ether-test-client";
/// The sign-in app's own permission.
pub const OWN_SCOPE: &str = "api://ether-test-client/sign-in";
pub const ADMIN: &str = "00000000-0000-0000-0000-0000000000a1";
pub const USERS: &str = "00000000-0000-0000-0000-0000000000b2";
/// The client ID of the deployment's managed identity.
pub const MI_CLIENT: &str = "mi-client-1";
/// The deployment identity's token for the federated credentials.
pub const MI_ASSERTION: &str = "mi-token-for-api://AzureADTokenExchange";
pub const MI_VAULT: &str = "mi-token-for-https://vault.azure.net";
/// The deployment's Agent ID blueprint.
pub const BLUEPRINT: &str = "00000000-0000-0000-0000-00000000b100";
/// Azure DevOps.
pub const ADO: &str = "499b84ac-1321-427f-aa17-267ca6975798";
pub const ADO_SCOPE: &str = "499b84ac-1321-427f-aa17-267ca6975798/.default";
pub const EXCHANGE_SCOPE: &str = "api://AzureADTokenExchange/.default";
pub const JWT_BEARER: &str = "urn:ietf:params:oauth:client-assertion-type:jwt-bearer";
/// The token key of the test deployment (32 bytes).
pub const TOKEN_KEY: [u8; 32] = [42u8; 32];

/// An agent of the fake tenant: its agent identity and agent user.
#[derive(Clone, Debug)]
pub struct AgentUser {
    pub identity: String,
    pub user_oid: String,
    pub upn: String,
}

struct Pending {
    nonce: String,
    challenge: String,
    redirect: String,
    offline: bool,
    oid: String,
    sub: String,
    name: String,
    groups: Vec<String>,
}

#[derive(Default)]
pub struct Log {
    /// Every refused or wrong request, with the reason.
    pub errors: Vec<String>,
    pub t1: u32,
    pub t2: u32,
    pub t3: u32,
    /// Refresh tokens redeemed.
    pub redeemed: u32,
    /// Asks of the managed identity endpoint for Azure DevOps (refused).
    pub msi_ado: u32,
    /// The scope of each authorization request.
    pub scopes: Vec<String>,
}

/// Stops each redemption of a refresh token until the test lets it go.
pub struct Hold {
    /// One permit for each redemption that came.
    pub came: Semaphore,
    /// One permit for each redemption that may go on.
    pub go: Semaphore,
}

impl Hold {
    pub fn new() -> Arc<Self> {
        Arc::new(Hold {
            came: Semaphore::new(0),
            go: Semaphore::new(0),
        })
    }
}

pub struct State0 {
    pub base: String,
    key: Vec<u8>,
    jwk: Value,
    /// The next sign-in: subject, name, `oid`, groups.
    pub sub: String,
    pub name: String,
    pub oid: String,
    pub groups: Vec<String>,
    codes: HashMap<String, Pending>,
    /// The directory now: `oid` → subject, name and groups. A sign-in
    /// writes it; a test changes the groups.
    pub directory: HashMap<String, (String, String, Vec<String>)>,
    /// What a refresh token answers instead: status, error, description.
    pub refresh_error: Option<(u16, &'static str, &'static str)>,
    /// How often it answered `refresh_error`.
    pub refresh_errors: u32,
    /// The next redemptions of a refresh token wait here.
    pub hold: Option<Arc<Hold>>,
    /// ID tokens renewed from a refresh token.
    pub renewed: u32,
    /// Live refresh tokens: token → the person's `oid`.
    pub refresh: HashMap<String, String>,
    n: u64,
    /// T1 and T2 tokens: token → the agent identity it was given for.
    t1s: HashMap<String, String>,
    t2s: HashMap<String, String>,
    pub agents: Vec<AgentUser>,
    /// The `expires_in` of a delegated token and of an agent user token.
    pub delegated_life: u64,
    pub agent_life: u64,
    pub log: Log,
}

pub type F = Arc<Mutex<State0>>;

fn ec_key() -> (Vec<u8>, Value) {
    let pkcs8 =
        EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &SystemRandom::new())
            .unwrap();
    let kp = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, pkcs8.as_ref()).unwrap();
    let p = kp.public_key().as_ref();
    let jwk = json!({
        "kty": "EC", "crv": "P-256", "use": "sig", "alg": "ES256", "kid": "test-key",
        "x": BASE64URL_NOPAD.encode(&p[1..33]), "y": BASE64URL_NOPAD.encode(&p[33..65]),
    });
    (pkcs8.as_ref().to_vec(), jwk)
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

async fn discovery(State(f): State<F>) -> Json<Value> {
    let b = f.lock().unwrap().base.clone();
    Json(json!({
        "issuer": b,
        "authorization_endpoint": format!("{b}/authorize"),
        "token_endpoint": format!("{b}/token"),
        "jwks_uri": format!("{b}/jwks"),
        "response_types_supported": ["code"],
        "subject_types_supported": ["public"],
        "id_token_signing_alg_values_supported": ["ES256"],
        "token_endpoint_auth_methods_supported": ["private_key_jwt"],
    }))
}

async fn jwks(State(f): State<F>) -> Json<Value> {
    Json(json!({"keys": [f.lock().unwrap().jwk.clone()]}))
}

async fn authorize(State(f): State<F>, Query(q): Query<HashMap<String, String>>) -> Response {
    let mut f = f.lock().unwrap();
    assert_eq!(q["client_id"], CLIENT);
    let scope = q["scope"].clone();
    // Without the app's own permission Entra wants a consent.
    assert!(
        scope.starts_with(&format!("{OWN_SCOPE} openid profile")),
        "consent_required: {scope}"
    );
    f.log.scopes.push(scope.clone());
    let code = format!("code-{}", q["state"]);
    let p = Pending {
        nonce: q["nonce"].clone(),
        challenge: q["code_challenge"].clone(),
        redirect: q["redirect_uri"].clone(),
        offline: scope.split(' ').any(|s| s == "offline_access"),
        oid: f.oid.clone(),
        sub: f.sub.clone(),
        name: f.name.clone(),
        groups: f.groups.clone(),
    };
    f.directory.insert(
        p.oid.clone(),
        (p.sub.clone(), p.name.clone(), p.groups.clone()),
    );
    f.codes.insert(code.clone(), p);
    let mut to = reqwest::Url::parse(&q["redirect_uri"]).unwrap();
    to.query_pairs_mut()
        .append_pair("code", &code)
        .append_pair("state", &q["state"]);
    (StatusCode::FOUND, [("location", to.to_string())]).into_response()
}

fn refuse(f: &mut State0, why: String) -> Response {
    f.log.errors.push(why.clone());
    (
        StatusCode::BAD_REQUEST,
        Json(json!({"error": "invalid_request", "error_description": why})),
    )
        .into_response()
}

/// A refusal that is part of a test (not a mistake of Ether).
fn deny(error: &str, why: &str) -> Response {
    (
        StatusCode::BAD_REQUEST,
        Json(json!({"error": error, "error_description": why})),
    )
        .into_response()
}

fn want(form: &HashMap<String, String>, k: &str, v: &str) -> Result<(), String> {
    match form.get(k) {
        Some(x) if x == v => Ok(()),
        other => Err(format!("{k} is {other:?}, want {v:?}")),
    }
}

/// The sign-in app with the deployment's assertion, never a secret.
fn app_auth(form: &HashMap<String, String>, headers: &HeaderMap) -> Result<(), String> {
    if headers.get("authorization").is_some() || form.contains_key("client_secret") {
        return Err("the sign-in app sent a secret".into());
    }
    want(form, "client_id", CLIENT)?;
    want(form, "client_assertion_type", JWT_BEARER)?;
    want(form, "client_assertion", MI_ASSERTION)
}

/// A token for `aud` as a JWT (not signed: the fake hosts read the claims).
pub fn jwt(claims: &Value) -> String {
    let h = BASE64URL_NOPAD.encode(br#"{"alg":"none","typ":"JWT"}"#);
    let p = BASE64URL_NOPAD.encode(claims.to_string().as_bytes());
    format!("{h}.{p}.")
}

/// The claims of a JWT, if it is one.
pub fn claims_of(token: &str) -> Option<Value> {
    let p = token.split('.').nth(1)?;
    let b = BASE64URL_NOPAD.decode(p.as_bytes()).ok()?;
    serde_json::from_slice(&b).ok()
}

async fn token(
    State(f): State<F>,
    headers: HeaderMap,
    Form(form): Form<HashMap<String, String>>,
) -> Response {
    let grant = form.get("grant_type").cloned().unwrap_or_default();
    let hold = f.lock().unwrap().hold.clone();
    if grant == "refresh_token"
        && let Some(h) = hold
    {
        h.came.add_permits(1);
        h.go.acquire().await.unwrap().forget();
    }
    let mut f = f.lock().unwrap();
    let f = &mut *f;
    match grant.as_str() {
        "authorization_code" => {
            if let Err(e) = app_auth(&form, &headers) {
                return refuse(f, format!("authorization_code: {e}"));
            }
            let Some(p) = f.codes.remove(&form["code"]) else {
                return refuse(f, "authorization_code: unknown code".into());
            };
            let challenge =
                BASE64URL_NOPAD.encode(&Sha256::digest(form["code_verifier"].as_bytes()));
            if challenge != p.challenge || form["redirect_uri"] != p.redirect {
                return refuse(f, "authorization_code: PKCE or redirect".into());
            }
            let now = now();
            let claims = json!({
                "iss": f.base, "sub": p.sub, "aud": CLIENT, "iat": now, "exp": now + 300,
                "nonce": p.nonce, "name": p.name, "oid": p.oid,
                "preferred_username": format!("{}@example.test", p.name.to_lowercase()),
                "groups": p.groups,
            });
            let mut h = Header::new(Algorithm::ES256);
            h.kid = Some("test-key".into());
            let id_token =
                jsonwebtoken::encode(&h, &claims, &EncodingKey::from_ec_der(&f.key)).unwrap();
            let mut out = json!({"access_token": "graph-at", "token_type": "Bearer",
                "expires_in": 300, "id_token": id_token});
            if p.offline {
                f.n += 1;
                let rt = format!("rt-{}-{}", p.oid, f.n);
                f.refresh.insert(rt.clone(), p.oid.clone());
                out["refresh_token"] = json!(rt);
            }
            Json(out).into_response()
        }
        "refresh_token" => {
            if let Err(e) = app_auth(&form, &headers) {
                return refuse(f, format!("refresh_token: {e}"));
            }
            let renew = form.get("scope").map(String::as_str)
                == Some(format!("{OWN_SCOPE} openid profile offline_access").as_str());
            if !renew && let Err(e) = want(&form, "scope", &format!("{ADO_SCOPE} offline_access")) {
                return refuse(f, format!("refresh_token: {e}"));
            }
            if let Some((s, error, why)) = f.refresh_error {
                f.refresh_errors += 1;
                let s = StatusCode::from_u16(s).unwrap();
                return (s, Json(json!({"error": error, "error_description": why})))
                    .into_response();
            }
            let rt = form.get("refresh_token").cloned().unwrap_or_default();
            // A refresh token works once: the old one after a rotation is
            // refused (the test then sees "sign in again").
            let Some(oid) = f.refresh.remove(&rt) else {
                return deny(
                    "invalid_grant",
                    "AADSTS70000: the refresh token is not valid",
                );
            };
            f.n += 1;
            f.log.redeemed += 1;
            let new = format!("rt-{oid}-{}", f.n);
            f.refresh.insert(new.clone(), oid.clone());
            if renew {
                f.renewed += 1;
                let (sub, name, groups) = f.directory[&oid].clone();
                let now = now();
                // No nonce: only a sign-in has one.
                let mut claims = json!({
                    "iss": f.base, "sub": sub, "aud": CLIENT, "iat": now, "exp": now + 300,
                    "name": name, "oid": oid,
                });
                // As Entra: no claim at all for a person in none of them.
                if !groups.is_empty() {
                    claims["groups"] = json!(groups);
                }
                let mut h = Header::new(Algorithm::ES256);
                h.kid = Some("test-key".into());
                let id_token =
                    jsonwebtoken::encode(&h, &claims, &EncodingKey::from_ec_der(&f.key)).unwrap();
                return Json(json!({
                    "access_token": "own-at", "refresh_token": new, "id_token": id_token,
                    "token_type": "Bearer", "expires_in": 300,
                }))
                .into_response();
            }
            Json(json!({
                "access_token": format!("ado-user-{oid}-{}", f.n),
                "refresh_token": new,
                "token_type": "Bearer",
                "expires_in": f.delegated_life,
                "scope": ADO_SCOPE,
            }))
            .into_response()
        }
        "client_credentials" if form.contains_key("fmi_path") => {
            // T1: the blueprint, for the agent identity.
            let check = (|| {
                want(&form, "client_id", BLUEPRINT)?;
                want(&form, "scope", EXCHANGE_SCOPE)?;
                want(&form, "client_assertion_type", JWT_BEARER)?;
                want(&form, "client_assertion", MI_ASSERTION)?;
                if headers.get("authorization").is_some() || form.contains_key("client_secret") {
                    return Err("a secret".to_string());
                }
                Ok(())
            })();
            if let Err(e) = check {
                return refuse(f, format!("T1: {e}"));
            }
            let identity = form["fmi_path"].clone();
            if !f.agents.iter().any(|a| a.identity == identity) {
                return deny(
                    "unauthorized_client",
                    "AADSTS700211: no agent identity of this blueprint",
                );
            }
            f.n += 1;
            f.log.t1 += 1;
            let t1 = format!("t1-{identity}-{}", f.n);
            f.t1s.insert(t1.clone(), identity);
            Json(json!({"access_token": t1, "token_type": "Bearer", "expires_in": 3600}))
                .into_response()
        }
        "client_credentials" => {
            let id = form.get("client_id").cloned().unwrap_or_default();
            if !f.agents.iter().any(|a| a.identity == id) {
                return refuse(f, format!("client_credentials: unknown client {id}"));
            }
            // T2: the agent identity, with T1.
            let check = (|| {
                want(&form, "scope", EXCHANGE_SCOPE)?;
                want(&form, "client_assertion_type", JWT_BEARER)?;
                match form.get("client_assertion").and_then(|a| f.t1s.get(a)) {
                    Some(i) if *i == id => Ok(()),
                    _ => Err("the assertion is not a T1 of this identity".to_string()),
                }
            })();
            if let Err(e) = check {
                return refuse(f, format!("T2: {e}"));
            }
            f.n += 1;
            f.log.t2 += 1;
            let t2 = format!("t2-{id}-{}", f.n);
            f.t2s.insert(t2.clone(), id);
            Json(json!({"access_token": t2, "token_type": "Bearer", "expires_in": 3600}))
                .into_response()
        }
        "user_fic" => {
            let id = form.get("client_id").cloned().unwrap_or_default();
            let Some(agent) = f.agents.iter().find(|a| a.identity == id).cloned() else {
                return refuse(f, format!("user_fic: unknown client {id}"));
            };
            let check = (|| {
                want(&form, "scope", ADO_SCOPE)?;
                want(&form, "client_assertion_type", JWT_BEARER)?;
                want(&form, "requested_token_use", "on_behalf_of")?;
                match form.get("client_assertion").and_then(|a| f.t1s.get(a)) {
                    Some(i) if *i == id => {}
                    _ => return Err("the assertion is not a T1 of this identity".to_string()),
                }
                match form
                    .get("user_federated_identity_credential")
                    .and_then(|a| f.t2s.get(a))
                {
                    Some(i) if *i == id => {}
                    _ => return Err("the user credential is not a T2 of this identity".into()),
                }
                match (form.get("user_id"), form.get("username")) {
                    (Some(u), None) if *u == agent.user_oid => Ok(()),
                    (None, Some(u)) if *u == agent.upn => Ok(()),
                    other => Err(format!("the user is {other:?}, not the agent's user")),
                }
            })();
            if let Err(e) = check {
                return refuse(f, format!("T3: {e}"));
            }
            f.n += 1;
            f.log.t3 += 1;
            let now = now();
            let at = jwt(&json!({
                "aud": ADO, "iss": f.base, "iat": now, "exp": now + f.agent_life,
                "oid": agent.user_oid, "upn": agent.upn, "idtyp": "user",
                "xms_sub_fct": "13", "xms_act_fct": "11",
                "azp": agent.identity, "xms_par_app_azp": BLUEPRINT,
                "n": f.n,
            }));
            Json(json!({"access_token": at, "token_type": "Bearer", "expires_in": f.agent_life}))
                .into_response()
        }
        g => refuse(f, format!("unknown grant {g:?}")),
    }
}

/// The managed identity endpoint (IMDS form).
async fn msi(
    State(f): State<F>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let mut f = f.lock().unwrap();
    if headers.get("metadata").and_then(|h| h.to_str().ok()) != Some("true")
        || q.get("client_id").map(String::as_str) != Some(MI_CLIENT)
    {
        return refuse(&mut f, format!("msi: {q:?}"));
    }
    let token = match q.get("resource").map(String::as_str) {
        Some("api://AzureADTokenExchange") => MI_ASSERTION,
        Some("https://vault.azure.net") => MI_VAULT,
        Some(r) if r.contains(ADO) => {
            f.log.msi_ado += 1;
            return deny(
                "invalid_resource",
                "the deployment's identity is no Azure DevOps identity",
            );
        }
        r => return refuse(&mut f, format!("msi: resource {r:?}")),
    };
    Json(json!({"access_token": token, "expires_in": 3600})).into_response()
}

/// Starts the fake on loopback.
pub async fn start() -> F {
    let (key, jwk) = ec_key();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let f = Arc::new(Mutex::new(State0 {
        base,
        key,
        jwk,
        sub: String::new(),
        name: String::new(),
        oid: String::new(),
        groups: Vec::new(),
        codes: HashMap::new(),
        directory: HashMap::new(),
        refresh_error: None,
        refresh_errors: 0,
        hold: None,
        renewed: 0,
        refresh: HashMap::new(),
        n: 0,
        t1s: HashMap::new(),
        t2s: HashMap::new(),
        agents: Vec::new(),
        delegated_life: 3600,
        agent_life: 3600,
        log: Log::default(),
    }));
    let app = Router::new()
        .route(
            "/.well-known/openid-configuration",
            axum::routing::get(discovery),
        )
        .route("/jwks", axum::routing::get(jwks))
        .route("/authorize", axum::routing::get(authorize))
        .route("/token", axum::routing::post(token))
        .route("/msi", axum::routing::get(msi))
        .with_state(f.clone());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    f
}

/// The deployment's Entra config against the fake, with Agent ID and a
/// token key.
pub fn config(f: &F) -> EntraConfig {
    let base = f.lock().unwrap().base.clone();
    EntraConfig {
        issuer: base.clone(),
        client_id: CLIENT.into(),
        admin_group: ADMIN.into(),
        users_group: USERS.into(),
        credential: EntraCredential::ManagedIdentity {
            identity_client_id: Some(MI_CLIENT.into()),
        },
        // No Graph: the fake has none, so a call to it would fail.
        graph: Some(base.clone()),
        graph_groups: false,
        identity_endpoint: Some(format!("{base}/msi")),
        agent_id_blueprint: Some(BLUEPRINT.into()),
        token_key: Some(TokenKeySource::Value {
            base64: BASE64.encode(&TOKEN_KEY),
        }),
    }
}

/// The next sign-in: a person with `oid` in `group`.
pub fn next_person(f: &F, sub: &str, name: &str, oid: &str, group: &str) {
    let mut f = f.lock().unwrap();
    f.sub = sub.into();
    f.name = name.into();
    f.oid = oid.into();
    f.groups = vec![group.into()];
}

/// Adds an agent to the fake tenant.
pub fn add_agent(f: &F, identity: &str, user_oid: &str, upn: &str) -> AgentUser {
    let a = AgentUser {
        identity: identity.into(),
        user_oid: user_oid.into(),
        upn: upn.into(),
    };
    f.lock().unwrap().agents.push(a.clone());
    a
}

/// Who an Azure DevOps `Authorization` header acts as: `agent-user:<oid>`
/// for an agent user token (checked as one), `person:<oid>` for a delegated
/// token, None for anything else (a managed identity token, a PAT, none).
pub fn ado_who(header: &str) -> Option<String> {
    let t = header.strip_prefix("Bearer ")?;
    if let Some(rest) = t.strip_prefix("ado-user-") {
        let oid = rest.rsplit_once('-')?.0;
        return Some(format!("person:{oid}"));
    }
    let c = claims_of(t)?;
    let ok = c["aud"] == ADO
        && c["idtyp"] == "user"
        && c["xms_sub_fct"] == "13"
        && c["xms_par_app_azp"] == BLUEPRINT
        && c["exp"].as_u64().is_some_and(|e| e > now());
    ok.then(|| format!("agent-user:{}", c["oid"].as_str().unwrap_or_default()))
}

/// A browser: cookies by name, no automatic redirects.
pub struct Browser {
    http: reqwest::Client,
    pub base: String,
    cookies: HashMap<String, String>,
}

impl Browser {
    pub fn new(base: &str) -> Self {
        Browser {
            http: reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .unwrap(),
            base: base.into(),
            cookies: HashMap::new(),
        }
    }

    /// The session cookie's value, once signed in.
    pub fn session(&self) -> Option<String> {
        self.cookies.get("ether_session").cloned()
    }

    async fn get(&mut self, url: &str) -> reqwest::Response {
        let mut req = self.http.get(url);
        if !self.cookies.is_empty() {
            let c: Vec<String> = self
                .cookies
                .iter()
                .map(|(k, v)| format!("{k}={v}"))
                .collect();
            req = req.header("cookie", c.join("; "));
        }
        let resp = req.send().await.unwrap();
        for h in resp.headers().get_all("set-cookie") {
            let first = h.to_str().unwrap().split(';').next().unwrap();
            let (k, v) = first.split_once('=').unwrap();
            if v.is_empty() {
                self.cookies.remove(k);
            } else {
                self.cookies.insert(k.into(), v.into());
            }
        }
        resp
    }

    pub async fn api(&mut self, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
        let mut req = self.http.request(
            method.parse().unwrap(),
            format!("{}/api/v1{path}", self.base),
        );
        if let Some(c) = self.cookies.get("ether_session") {
            req = req.header("cookie", format!("ether_session={c}"));
        }
        if let Some(b) = body {
            req = req.json(&b);
        }
        let resp = req.send().await.unwrap();
        let s = resp.status().as_u16();
        (
            s,
            serde_json::from_str(&resp.text().await.unwrap()).unwrap_or(Value::Null),
        )
    }

    /// Signs in with Microsoft: start, the provider, the callback. Ok when
    /// the node sends the browser home, else the `oidc_error`.
    pub async fn sign_in(&mut self) -> Result<(), String> {
        let resp = self.get(&format!("{}/api/v1/oidc/start", self.base)).await;
        assert_eq!(resp.status().as_u16(), 303);
        let to = location(&resp);
        let resp = self.get(&to).await;
        assert_eq!(resp.status().as_u16(), 302);
        let back = location(&resp);
        let resp = self.get(&back).await;
        assert_eq!(resp.status().as_u16(), 303);
        let u = reqwest::Url::parse(&location(&resp)).unwrap();
        match u.query_pairs().find(|(k, _)| k == "oidc_error") {
            Some((_, v)) => Err(v.into_owned()),
            None => Ok(()),
        }
    }
}

fn location(r: &reqwest::Response) -> String {
    r.headers()["location"].to_str().unwrap().to_string()
}
