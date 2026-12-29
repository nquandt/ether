//! OIDC sign-in against an in-process fake provider (discovery, JWKS with a
//! test EC key, an authorization endpoint and a token endpoint that checks
//! PKCE and the client credential). It proves: the owner links an account
//! with an owner code, an invite links a member, an unknown account is
//! refused, and a bad signature, audience, nonce or an expired token is
//! refused.
//!
//! The fake also plays Microsoft Entra ID for enterprise sign-in: the ID
//! token carries `oid` and `groups` (or the groups overage marker), a
//! managed identity endpoint gives the node its token, Graph answers
//! `checkMemberGroups`, and Key Vault holds a client secret. Those tests
//! prove: the admin group makes an owner with no claim, the users group
//! makes a member at the first sign-in, anyone else is refused, leaving a
//! group demotes or refuses at the next sign-in or session renewal, the
//! overage path asks Graph (and refuses with a reason when Graph is not
//! granted), claims and invites are refused, and the federated client
//! assertion goes to the token endpoint instead of a secret.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair};
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode as AxStatus};
use axum::response::IntoResponse;
use axum::{Form, Json, Router};
use data_encoding::{BASE64, BASE64URL_NOPAD};
use ether::Node;
use ether_config::config::{NetworkKind, NodeConfig};
use ether_mesh::node_id;
use ether_sign_in::entra_sign_in::{EntraConfig, EntraCredential};
use ether_trust::{CertBody, ManualWall, Membership, OwnerKey, Spaces, TrustRoot};
use jsonwebtoken::{Algorithm, EncodingKey, Header};
use reqwest::StatusCode;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tempfile::TempDir;

const T0: u64 = 1_800_000_000;
const CLIENT: &str = "ether-test-client";
const SECRET: &str = "test-secret";
const ADMIN: &str = "00000000-0000-0000-0000-0000000000a1";
const USERS: &str = "00000000-0000-0000-0000-0000000000b2";
const OTHER: &str = "00000000-0000-0000-0000-0000000000c3";
/// The client ID of the node's user-assigned managed identity.
const MI_CLIENT: &str = "mi-client-1";
/// The managed identity token for the federated credential: the assertion.
const MI_ASSERTION: &str = "mi-token-for-api://AzureADTokenExchange";
const MI_VAULT: &str = "mi-token-for-https://vault.azure.net";
const GRAPH_TOKEN: &str = "graph-token";
const VAULT_SECRET_NAME: &str = "entra-client-secret";

/// How the client must prove itself at the token endpoint.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Want {
    /// `client_secret_basic` with [`SECRET`].
    Basic,
    /// A client assertion: the managed identity token, never a secret.
    Assertion,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Mode {
    Good,
    BadSignature,
    BadAudience,
    BadNonce,
    Expired,
}

struct Pending {
    nonce: String,
    challenge: String,
    redirect: String,
}

struct Fake {
    base: String,
    key: Vec<u8>,
    /// A key that the JWKS does not hold, for a bad signature.
    other: Vec<u8>,
    jwk: Value,
    sub: String,
    name: String,
    mode: Mode,
    codes: HashMap<String, Pending>,
    want: Want,
    /// Entra: the `oid` claim of the next token, and its `groups` claim
    /// (None: no claim).
    oid: String,
    groups: Option<Vec<String>>,
    /// Entra: the groups did not fit (`_claim_names`), so no `groups`.
    overage: bool,
    /// Graph: the groups of each `oid`, and whether the app may read them.
    members: HashMap<String, Vec<String>>,
    graph_granted: bool,
    /// What reached the token endpoint: assertions and secrets.
    assertions: u32,
    secrets: u32,
    graph_calls: u32,
}

type F = Arc<Mutex<Fake>>;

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
        "token_endpoint_auth_methods_supported": ["client_secret_basic"],
    }))
}

async fn jwks(State(f): State<F>) -> Json<Value> {
    Json(json!({"keys": [f.lock().unwrap().jwk.clone()]}))
}

async fn authorize(
    State(f): State<F>,
    Query(q): Query<HashMap<String, String>>,
) -> impl IntoResponse {
    assert_eq!(q["response_type"], "code");
    assert_eq!(q["client_id"], CLIENT);
    assert_eq!(q["code_challenge_method"], "S256");
    assert!(q["scope"].split(' ').any(|s| s == "openid"));
    let code = format!("code-{}", q["state"]);
    f.lock().unwrap().codes.insert(
        code.clone(),
        Pending {
            nonce: q["nonce"].clone(),
            challenge: q["code_challenge"].clone(),
            redirect: q["redirect_uri"].clone(),
        },
    );
    let mut to = reqwest::Url::parse(&q["redirect_uri"]).unwrap();
    to.query_pairs_mut()
        .append_pair("code", &code)
        .append_pair("state", &q["state"]);
    (AxStatus::FOUND, [("location", to.to_string())])
}

fn form_auth(
    f: &mut Fake,
    headers: &HeaderMap,
    form: &HashMap<String, String>,
) -> Result<(), &'static str> {
    let basic = format!(
        "Basic {}",
        BASE64.encode(format!("{CLIENT}:{SECRET}").as_bytes())
    );
    let header = headers.get("authorization").and_then(|h| h.to_str().ok());
    match f.want {
        Want::Basic => {
            if header != Some(basic.as_str()) || form.contains_key("client_assertion") {
                return Err("invalid_client");
            }
            f.secrets += 1;
        }
        Want::Assertion => {
            if header.is_some()
                || form.contains_key("client_secret")
                || form.get("client_id").map(String::as_str) != Some(CLIENT)
                || form.get("client_assertion_type").map(String::as_str)
                    != Some("urn:ietf:params:oauth:client-assertion-type:jwt-bearer")
                || form.get("client_assertion").map(String::as_str) != Some(MI_ASSERTION)
            {
                return Err("invalid_client");
            }
            f.assertions += 1;
        }
    }
    Ok(())
}

async fn token(
    State(f): State<F>,
    headers: HeaderMap,
    Form(form): Form<HashMap<String, String>>,
) -> axum::response::Response {
    let refuse = |e: &str| (AxStatus::BAD_REQUEST, Json(json!({"error": e}))).into_response();
    let mut f = f.lock().unwrap();
    if let Err(e) = form_auth(&mut f, &headers, &form) {
        return refuse(e);
    }
    // An app-only token for Graph.
    if form.get("grant_type").map(String::as_str) == Some("client_credentials") {
        if form.get("scope") != Some(&format!("{}/.default", f.base)) {
            return refuse("invalid_scope");
        }
        return Json(
            json!({"access_token": GRAPH_TOKEN, "token_type": "Bearer", "expires_in": 3600}),
        )
        .into_response();
    }
    let Some(p) = f.codes.remove(&form["code"]) else {
        return refuse("invalid_grant");
    };
    let challenge = BASE64URL_NOPAD.encode(&Sha256::digest(form["code_verifier"].as_bytes()));
    if challenge != p.challenge || form["redirect_uri"] != p.redirect {
        return refuse("invalid_grant");
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let mut claims = json!({
        "iss": f.base, "sub": f.sub, "aud": CLIENT, "iat": now, "exp": now + 300,
        "nonce": p.nonce, "name": f.name,
    });
    if !f.oid.is_empty() {
        claims["oid"] = json!(f.oid);
        claims["preferred_username"] = json!(format!("{}@example.test", f.name.to_lowercase()));
    }
    if f.overage {
        claims["_claim_names"] = json!({"groups": "src1"});
        claims["_claim_sources"] = json!({"src1": {"endpoint": format!("{}/v1.0/users/{}/getMemberObjects", f.base, f.oid)}});
    } else if let Some(g) = &f.groups {
        claims["groups"] = json!(g);
    }
    match f.mode {
        Mode::Good | Mode::BadSignature => {}
        Mode::BadAudience => claims["aud"] = json!("another-client"),
        Mode::BadNonce => claims["nonce"] = json!("another-nonce"),
        // An hour ago: far past the leeway, whatever the clock says now.
        Mode::Expired => claims["exp"] = json!(now - 3600),
    }
    let key = if f.mode == Mode::BadSignature {
        &f.other
    } else {
        &f.key
    };
    let mut h = Header::new(Algorithm::ES256);
    h.kid = Some("test-key".into());
    let id_token = jsonwebtoken::encode(&h, &claims, &EncodingKey::from_ec_der(key)).unwrap();
    Json(json!({"access_token": "at", "token_type": "Bearer", "expires_in": 300, "id_token": id_token}))
        .into_response()
}

/// The managed identity endpoint (the IMDS form): a token per resource.
async fn msi(
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> axum::response::Response {
    if headers.get("metadata").and_then(|h| h.to_str().ok()) != Some("true")
        || q.get("client_id").map(String::as_str) != Some(MI_CLIENT)
    {
        return (
            AxStatus::BAD_REQUEST,
            Json(json!({"error": "invalid_request"})),
        )
            .into_response();
    }
    let token = match q.get("resource").map(String::as_str) {
        Some("api://AzureADTokenExchange") => MI_ASSERTION,
        Some("https://vault.azure.net") => MI_VAULT,
        _ => {
            return (
                AxStatus::BAD_REQUEST,
                Json(json!({"error": "invalid_resource"})),
            )
                .into_response();
        }
    };
    Json(json!({"access_token": token, "expires_in": 3600})).into_response()
}

/// Key Vault: the client secret.
async fn vault_secret(
    headers: HeaderMap,
    axum::extract::Path(name): axum::extract::Path<String>,
) -> axum::response::Response {
    if headers.get("authorization").and_then(|h| h.to_str().ok())
        != Some(&format!("Bearer {MI_VAULT}"))
    {
        return AxStatus::UNAUTHORIZED.into_response();
    }
    if name != VAULT_SECRET_NAME {
        return AxStatus::NOT_FOUND.into_response();
    }
    Json(json!({"value": SECRET})).into_response()
}

/// Graph `checkMemberGroups`: the asked groups that the user is in.
async fn check_member_groups(
    State(f): State<F>,
    headers: HeaderMap,
    axum::extract::Path(oid): axum::extract::Path<String>,
    Json(b): Json<Value>,
) -> axum::response::Response {
    let mut f = f.lock().unwrap();
    f.graph_calls += 1;
    if headers.get("authorization").and_then(|h| h.to_str().ok())
        != Some(&format!("Bearer {GRAPH_TOKEN}"))
    {
        return AxStatus::UNAUTHORIZED.into_response();
    }
    if !f.graph_granted {
        return (
            AxStatus::FORBIDDEN,
            Json(json!({"error": {"code": "Authorization_RequestDenied", "message": "Insufficient privileges to complete the operation."}})),
        )
            .into_response();
    }
    let mine = f.members.get(&oid).cloned().unwrap_or_default();
    let asked: Vec<String> = serde_json::from_value(b["groupIds"].clone()).unwrap();
    let value: Vec<String> = asked.into_iter().filter(|g| mine.contains(g)).collect();
    Json(json!({"value": value})).into_response()
}

async fn start_fake() -> F {
    let (key, jwk) = ec_key();
    let (other, _) = ec_key();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let f = Arc::new(Mutex::new(Fake {
        base,
        key,
        other,
        jwk,
        sub: String::new(),
        name: String::new(),
        mode: Mode::Good,
        codes: HashMap::new(),
        want: Want::Basic,
        oid: String::new(),
        groups: None,
        overage: false,
        members: HashMap::new(),
        graph_granted: true,
        assertions: 0,
        secrets: 0,
        graph_calls: 0,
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
        .route("/secrets/{name}", axum::routing::get(vault_secret))
        .route(
            "/v1.0/users/{oid}/checkMemberGroups",
            axum::routing::post(check_member_groups),
        )
        .with_state(f.clone());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    f
}

async fn start_node(tmp: &TempDir) -> Node {
    start_node_with(tmp, None).await
}

async fn start_node_with(tmp: &TempDir, entra: Option<EntraConfig>) -> Node {
    let owner = OwnerKey::generate();
    let trust = TrustRoot {
        deployment: "dep-1".into(),
        owners: vec![owner.id()],
    };
    let dir = tmp.path().join("node-1");
    let id = node_id(&dir).unwrap().to_string();
    let body = CertBody::new("dep-1", &id, "node-1", Spaces::All, T0);
    let member = Membership {
        trust,
        cert: owner.certify(&body),
    };
    let mut cfg = NodeConfig::new(
        tmp.path().join("referee"),
        vec!["default".into()],
        NetworkKind::Direct,
    );
    cfg.http = "127.0.0.1:0".into();
    cfg.slots = 0;
    cfg.entra = entra;
    Node::start(&dir, &cfg, Some(member), ManualWall::new(T0))
        .await
        .expect("node starts")
}

/// A browser: cookies by name, no automatic redirects.
struct Browser {
    http: reqwest::Client,
    base: String,
    cookies: HashMap<String, String>,
}

impl Browser {
    fn new(base: &str) -> Self {
        Browser {
            http: reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .unwrap(),
            base: base.into(),
            cookies: HashMap::new(),
        }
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

    async fn api(&mut self, method: &str, path: &str, body: Option<Value>) -> (StatusCode, Value) {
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
        if let Some(c) = resp.headers().get("set-cookie") {
            let (k, v) = c
                .to_str()
                .unwrap()
                .split(';')
                .next()
                .unwrap()
                .split_once('=')
                .unwrap();
            self.cookies.insert(k.into(), v.into());
        }
        let s = resp.status();
        (
            s,
            serde_json::from_str(&resp.text().await.unwrap()).unwrap_or(Value::Null),
        )
    }

    /// Signs in with the provider: start, the provider, the callback. Ok
    /// when the node sends the browser home, else the `oidc_error`.
    async fn oidc(&mut self, query: &str) -> Result<(), String> {
        let resp = self
            .get(&format!("{}/api/v1/oidc/start{query}", self.base))
            .await;
        assert_eq!(resp.status(), StatusCode::SEE_OTHER);
        let to = location(&resp);
        if to.starts_with(&self.base) {
            return web_result(&to);
        }
        let resp = self.get(&to).await;
        assert_eq!(resp.status(), StatusCode::FOUND);
        let back = location(&resp);
        assert!(back.starts_with(&format!("{}/api/v1/oidc/callback", self.base)));
        let resp = self.get(&back).await;
        assert_eq!(resp.status(), StatusCode::SEE_OTHER);
        web_result(&location(&resp))
    }
}

fn location(r: &reqwest::Response) -> String {
    r.headers()["location"].to_str().unwrap().to_string()
}

fn web_result(to: &str) -> Result<(), String> {
    let u = reqwest::Url::parse(to).unwrap();
    assert_eq!(u.path(), "/");
    match u.query_pairs().find(|(k, _)| k == "oidc_error") {
        Some((_, v)) => Err(v.into_owned()),
        None => Ok(()),
    }
}

fn set(f: &F, sub: &str, name: &str, mode: Mode) {
    let mut f = f.lock().unwrap();
    f.sub = sub.into();
    f.name = name.into();
    f.mode = mode;
}

#[tokio::test(flavor = "multi_thread")]
async fn oidc_sign_in_links_people_and_refuses_bad_tokens() {
    let fake = start_fake().await;
    let issuer = fake.lock().unwrap().base.clone();
    let tmp = TempDir::new().unwrap();
    let node = start_node(&tmp).await;
    let base = format!("http://{}", node.http());

    // The owner claims Ether with a code, then sets the provider.
    let mut ana = Browser::new(&base);
    let (code, _) = node.app().new_claim(true).await.unwrap();
    let (s, v) = ana
        .api("POST", "/claim", Some(json!({"code": code, "name": "Ana"})))
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let ana_id = v["id"].clone();

    let (s, v) = ana.api("GET", "/oidc", None).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v["configured"], false);
    assert_eq!(v["redirect_url"], format!("{base}/api/v1/oidc/callback"));

    let settings = |iss: &str| json!({"name": "Test ID", "issuer": iss, "client_id": CLIENT, "client_secret": SECRET});
    let (s, v) = ana
        .api("PUT", "/oidc", Some(settings(&format!("{issuer}/other"))))
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "a wrong issuer is refused: {v}");
    let (s, v) = ana.api("PUT", "/oidc", Some(settings(&issuer))).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["configured"], true);
    assert_eq!(v["has_secret"], true);
    assert!(v.get("client_secret").is_none());

    // Anyone sees the button.
    let mut stranger = Browser::new(&base);
    let (_, v) = stranger.api("GET", "/oidc", None).await;
    assert_eq!(v["name"], "Test ID");

    // An account that nobody has linked, without an invite: refused.
    set(&fake, "sub-stranger", "Stranger", Mode::Good);
    let e = stranger.oidc("").await.unwrap_err();
    assert!(e.contains("invite"), "{e}");
    let (s, _) = stranger.api("GET", "/me", None).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);

    // An owner code links the owner's account; then the account alone
    // signs the owner in.
    set(&fake, "sub-ana", "Ana A.", Mode::Good);
    let mut ana2 = Browser::new(&base);
    let (code, _) = node.app().new_claim(true).await.unwrap();
    ana2.oidc(&format!("?code={code}")).await.unwrap();
    let (s, me) = ana2.api("GET", "/me", None).await;
    assert_eq!(s, StatusCode::OK, "{me}");
    assert_eq!(me["person"]["id"], ana_id);
    assert_eq!(me["oidc_linked"], true);
    let mut ana3 = Browser::new(&base);
    ana3.oidc("").await.unwrap();
    let (_, me) = ana3.api("GET", "/me", None).await;
    assert_eq!(me["person"]["id"], ana_id);

    // The code was used.
    let mut x = Browser::new(&base);
    let e = x.oidc(&format!("?code={code}")).await.unwrap_err();
    assert!(e.contains("code"), "{e}");

    // An invite links a new member; the member's name comes from the token.
    let (s, inv) = ana.api("POST", "/invites", None).await;
    assert_eq!(s, StatusCode::OK);
    set(&fake, "sub-ben", "Ben", Mode::Good);
    let mut ben = Browser::new(&base);
    let invite = inv["code"].as_str().unwrap();
    ben.oidc(&format!("?code={invite}")).await.unwrap();
    let (_, me) = ben.api("GET", "/me", None).await;
    assert_eq!(me["person"]["name"], "Ben");
    assert_eq!(me["person"]["owner"], false);
    let ben_id = me["person"]["id"].clone();
    let mut ben2 = Browser::new(&base);
    ben2.oidc("").await.unwrap();
    let (_, me) = ben2.api("GET", "/me", None).await;
    assert_eq!(me["person"]["id"], ben_id);

    // Only an owner sets the provider.
    let (s, _) = ben.api("PUT", "/oidc", Some(settings(&issuer))).await;
    assert_eq!(s, StatusCode::FORBIDDEN);

    // Bad tokens for a linked account: refused, and no session.
    for (mode, why) in [
        (Mode::BadSignature, "signature"),
        (Mode::BadAudience, "another client"),
        (Mode::BadNonce, "nonce"),
        (Mode::Expired, "expired"),
    ] {
        set(&fake, "sub-ana", "Ana", mode);
        let mut b = Browser::new(&base);
        let e = b.oidc("").await.unwrap_err();
        assert!(e.contains(why), "{mode:?}: {e}");
        let (s, _) = b.api("GET", "/me", None).await;
        assert_eq!(s, StatusCode::UNAUTHORIZED, "{mode:?}");
    }

    // The callback in a browser that did not start the sign-in: refused.
    set(&fake, "sub-ana", "Ana", Mode::Good);
    let mut starter = Browser::new(&base);
    let resp = starter.get(&format!("{base}/api/v1/oidc/start")).await;
    let resp = starter.get(&location(&resp)).await;
    let back = location(&resp);
    let mut thief = Browser::new(&base);
    let resp = thief.get(&back).await;
    let e = web_result(&location(&resp)).unwrap_err();
    assert!(e.contains("another browser"), "{e}");
    let (s, _) = thief.api("GET", "/me", None).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);

    // A signed-in person links an account to themselves.
    set(&fake, "sub-ben-new", "Ben", Mode::Good);
    ben.oidc("?link=true").await.unwrap();
    let mut ben3 = Browser::new(&base);
    ben3.oidc("").await.unwrap();
    let (_, me) = ben3.api("GET", "/me", None).await;
    assert_eq!(me["person"]["id"], ben_id);
    // A person has one account: the old one no longer signs Ben in.
    set(&fake, "sub-ben", "Ben", Mode::Good);
    assert!(Browser::new(&base).oidc("").await.is_err());

    // Claim codes still work with a provider set.
    let (code, _) = node.app().new_claim(true).await.unwrap();
    let mut ana4 = Browser::new(&base);
    let (s, v) = ana4
        .api("POST", "/claim", Some(json!({"code": code, "name": "Ana"})))
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["id"], ana_id);
}

fn entra_config(issuer: &str, credential: EntraCredential) -> EntraConfig {
    EntraConfig {
        issuer: issuer.into(),
        client_id: CLIENT.into(),
        admin_group: ADMIN.into(),
        users_group: USERS.into(),
        credential,
        graph: Some(issuer.into()),
        graph_groups: true,
        identity_endpoint: Some(format!("{issuer}/msi")),
        agent_id_blueprint: None,
        token_key: None,
    }
}

/// The next token of the fake: subject, name, `oid` and `groups`.
fn person(f: &F, sub: &str, name: &str, oid: &str, groups: Option<&[&str]>) {
    let mut f = f.lock().unwrap();
    f.sub = sub.into();
    f.name = name.into();
    f.mode = Mode::Good;
    f.oid = oid.into();
    f.groups = groups.map(|g| g.iter().map(|s| s.to_string()).collect());
    f.overage = false;
}

fn graph_groups(f: &F, oid: &str, groups: &[&str]) {
    f.lock()
        .unwrap()
        .members
        .insert(oid.into(), groups.iter().map(|s| s.to_string()).collect());
}

#[tokio::test(flavor = "multi_thread")]
async fn entra_groups_make_owners_and_members_and_claims_are_off() {
    let fake = start_fake().await;
    let issuer = fake.lock().unwrap().base.clone();
    fake.lock().unwrap().want = Want::Assertion;
    let tmp = TempDir::new().unwrap();
    let node = start_node_with(
        &tmp,
        Some(entra_config(
            &issuer,
            EntraCredential::ManagedIdentity {
                identity_client_id: Some(MI_CLIENT.into()),
            },
        )),
    )
    .await;
    let base = format!("http://{}", node.http());

    // The deployment says that Entra owns it, and the provider is fixed.
    let mut anon = Browser::new(&base);
    let (s, v) = anon.api("GET", "/setup", None).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["claimed"], true);
    assert_eq!(v["entra"], true);
    let (_, v) = anon.api("GET", "/oidc", None).await;
    assert_eq!(v["configured"], true);
    assert_eq!(v["fixed"], true);
    assert_eq!(v["credential"], "managed_identity");
    assert_eq!(v["issuer"], issuer.as_str());

    // No claim: no owner code (`ether node claim` asks the node for one),
    // and POST /claim refuses any code with the reason.
    let e = node.app().new_claim(true).await.unwrap_err().to_string();
    assert!(e.contains("Microsoft Entra ID"), "{e}");
    let (s, v) = anon
        .api(
            "POST",
            "/claim",
            Some(json!({"code": "ABCD-EFGH", "name": "X"})),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert!(
        v["message"]
            .as_str()
            .unwrap()
            .contains("Microsoft Entra ID"),
        "{v}"
    );
    let (s, _) = anon
        .api("POST", "/claim/check", Some(json!({"code": "ABCD-EFGH"})))
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let e = anon.oidc("?code=ABCD-EFGH").await.unwrap_err();
    assert!(e.contains("claim codes"), "{e}");
    // A new device signs in at Microsoft itself: no other device approves it.
    let (s, v) = anon.api("POST", "/pair", None).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    assert!(
        v["message"]
            .as_str()
            .unwrap()
            .contains("sign in with Microsoft"),
        "{v}"
    );

    // The admin group: an owner at the first sign-in, with no claim. The
    // token endpoint got the managed identity token as the client
    // assertion, never a secret.
    person(&fake, "sub-ana", "Ana", "oid-ana", Some(&[OTHER, ADMIN]));
    let mut ana = Browser::new(&base);
    ana.oidc("").await.unwrap();
    let (s, me) = ana.api("GET", "/me", None).await;
    assert_eq!(s, StatusCode::OK, "{me}");
    // Nobody chose a mode: a company's deployment is for a team.
    assert_eq!(me["deployment"]["mode"], "team", "{me}");
    assert_eq!(me["person"]["owner"], true);
    assert_eq!(me["person"]["name"], "Ana");
    assert_eq!(me["person"]["email"], "ana@example.test");
    {
        let f = fake.lock().unwrap();
        assert_eq!(f.secrets, 0);
        assert!(f.assertions >= 1);
        // The token listed the groups: Graph was not asked.
        assert_eq!(f.graph_calls, 0);
    }

    // The provider cannot change, and there are no invites.
    let (s, v) = ana
        .api(
            "PUT",
            "/oidc",
            Some(json!({"name": "X", "issuer": issuer, "client_id": CLIENT})),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    let (s, _) = ana.api("DELETE", "/oidc", None).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (s, v) = ana.api("POST", "/invites", None).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");

    // The users group: a member at the first sign-in, no invite.
    person(&fake, "sub-ben", "Ben", "oid-ben", Some(&[USERS]));
    let mut ben = Browser::new(&base);
    ben.oidc("").await.unwrap();
    let (_, me) = ben.api("GET", "/me", None).await;
    assert_eq!(me["person"]["owner"], false);
    assert_eq!(me["person"]["name"], "Ben");
    let ben_id = me["person"]["id"].clone();
    let (s, v) = ana
        .api(
            "POST",
            "/backends",
            Some(json!({ "name": "Try-out", "kind": "echo", "models": ["echo"], "default_model": "echo" })),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    // The company's servers hold each person's space: a member's own thread
    // starts, and there is no node to choose.
    let (s, v) = ben
        .api("POST", "/threads", Some(json!({ "text": "hello" })))
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["thread"]["space"], me["person"]["space"], "{v}");
    let here = node.app().node_id.clone();
    let (s, v) = ben
        .api("PUT", &format!("/me/space-nodes/{here}"), None)
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    // The same account again: the same person.
    let mut ben2 = Browser::new(&base);
    ben2.oidc("").await.unwrap();
    let (_, me) = ben2.api("GET", "/me", None).await;
    assert_eq!(me["person"]["id"], ben_id);

    // Neither group: refused, and nobody is made.
    person(&fake, "sub-cy", "Cy", "oid-cy", Some(&[OTHER]));
    let mut cy = Browser::new(&base);
    let e = cy.oidc("").await.unwrap_err();
    assert!(e.contains("neither"), "{e}");
    let (s, _) = cy.api("GET", "/me", None).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let (_, people) = ana.api("GET", "/people", None).await;
    assert_eq!(people.as_array().unwrap().len(), 2, "{people}");

    // The overage case: the token says the groups did not fit; Graph has
    // them.
    person(&fake, "sub-dee", "Dee", "oid-dee", None);
    fake.lock().unwrap().overage = true;
    graph_groups(&fake, "oid-dee", &[OTHER, USERS]);
    let mut dee = Browser::new(&base);
    dee.oidc("").await.unwrap();
    let (_, me) = dee.api("GET", "/me", None).await;
    assert_eq!(me["person"]["owner"], false);
    assert_eq!(me["person"]["name"], "Dee");
    assert_eq!(fake.lock().unwrap().graph_calls, 1);

    // No groups claim at all (the account is in none of the groups that
    // the app registration sends): Graph too.
    person(&fake, "sub-fay", "Fay", "oid-fay", None);
    graph_groups(&fake, "oid-fay", &[ADMIN]);
    let mut fay = Browser::new(&base);
    fay.oidc("").await.unwrap();
    let (_, me) = fay.api("GET", "/me", None).await;
    assert_eq!(me["person"]["owner"], true);

    // Overage while the app may not read Graph: refused, with what to grant.
    fake.lock().unwrap().graph_granted = false;
    person(&fake, "sub-eve", "Eve", "oid-eve", None);
    fake.lock().unwrap().overage = true;
    graph_groups(&fake, "oid-eve", &[USERS]);
    let mut eve = Browser::new(&base);
    let e = eve.oidc("").await.unwrap_err();
    assert!(e.contains("more groups"), "{e}");
    assert!(e.contains("GroupMember.Read.All"), "{e}");
    let (s, _) = eve.api("GET", "/me", None).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    fake.lock().unwrap().graph_granted = true;

    // Each sign-in checks the groups again: Ana left the admin group, so
    // she signs in as a member; back in it, an owner again; in neither
    // group, refused.
    person(&fake, "sub-ana", "Ana", "oid-ana", Some(&[USERS]));
    let mut ana2 = Browser::new(&base);
    ana2.oidc("").await.unwrap();
    let (_, me) = ana2.api("GET", "/me", None).await;
    assert_eq!(me["person"]["owner"], false);
    person(&fake, "sub-ana", "Ana", "oid-ana", Some(&[ADMIN]));
    Browser::new(&base).oidc("").await.unwrap();
    let (_, me) = ana2.api("GET", "/me", None).await;
    assert_eq!(me["person"]["owner"], true);
    person(&fake, "sub-ana", "Ana", "oid-ana", Some(&[OTHER]));
    let e = Browser::new(&base).oidc("").await.unwrap_err();
    assert!(e.contains("neither"), "{e}");

    // A session renewal (a day after the last one) reads the groups from
    // Graph: Ana is now only in the users group, so she is a member; Ben
    // is in no group, so his session ends.
    graph_groups(&fake, "oid-ana", &[USERS]);
    graph_groups(&fake, "oid-ben", &[]);
    let day = 25 * 3600 * 1000;
    node.app()
        .set_clock(move || ether_data::util::now_ms() + day);
    let (s, me) = ana.api("GET", "/me", None).await;
    assert_eq!(s, StatusCode::OK, "{me}");
    assert_eq!(me["person"]["owner"], false);
    let (s, _) = ben.api("GET", "/me", None).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    // His other session ends with it, and nothing starts for him.
    let (s, _) = ben2.api("GET", "/me", None).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let (_, people) = ana.api("GET", "/people", None).await;
    let gone = people
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == ben_id);
    assert_eq!(gone.unwrap()["inactive"], true, "{people}");
    // The session is gone, not only refused once.
    let (s, _) = ben.api("GET", "/me", None).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);

    // Back in a group, a sign-in makes him active again.
    person(&fake, "sub-ben", "Ben", "oid-ben", Some(&[USERS]));
    ben.oidc("").await.unwrap();
    let (_, me) = ben.api("GET", "/me", None).await;
    assert_eq!(me["person"]["id"], ben_id);
    assert_eq!(me["person"]["inactive"], false, "{me}");

    // A renewal while Graph refuses the app ends the session: the next
    // sign-in reads the groups from the token.
    fake.lock().unwrap().graph_granted = false;
    let two_days = 2 * day;
    node.app()
        .set_clock(move || ether_data::util::now_ms() + two_days);
    let (s, _) = dee.api("GET", "/me", None).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
}

#[tokio::test(flavor = "multi_thread")]
async fn entra_with_a_key_vault_secret_sends_the_secret() {
    let fake = start_fake().await;
    let issuer = fake.lock().unwrap().base.clone();
    let tmp = TempDir::new().unwrap();
    let node = start_node_with(
        &tmp,
        Some(entra_config(
            &issuer,
            EntraCredential::KeyVaultSecret {
                vault: issuer.clone(),
                secret: VAULT_SECRET_NAME.into(),
                identity_client_id: Some(MI_CLIENT.into()),
            },
        )),
    )
    .await;
    let base = format!("http://{}", node.http());
    let (_, v) = Browser::new(&base).api("GET", "/oidc", None).await;
    assert_eq!(v["credential"], "key_vault_secret");

    person(&fake, "sub-ana", "Ana", "oid-ana", Some(&[ADMIN]));
    let mut ana = Browser::new(&base);
    ana.oidc("").await.unwrap();
    let (_, me) = ana.api("GET", "/me", None).await;
    assert_eq!(me["person"]["owner"], true);
    let f = fake.lock().unwrap();
    assert_eq!(f.assertions, 0);
    assert_eq!(f.secrets, 1);
}
