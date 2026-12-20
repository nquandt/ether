//! OIDC sign-in against an in-process fake provider (discovery, JWKS with a
//! test EC key, an authorization endpoint and a token endpoint that checks
//! PKCE and the client secret). It proves: the owner links an account with
//! an owner code, an invite links a member, an unknown account is refused,
//! and a bad signature, audience, nonce or an expired token is refused.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair};
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode as AxStatus};
use axum::response::IntoResponse;
use axum::{Form, Json, Router};
use data_encoding::{BASE64, BASE64URL_NOPAD};
use ether::{NetworkKind, Node, NodeConfig};
use ether_mesh::node_id;
use ether_trust::{CertBody, ManualWall, Membership, OwnerKey, Spaces, TrustRoot};
use jsonwebtoken::{Algorithm, EncodingKey, Header};
use reqwest::StatusCode;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tempfile::TempDir;

const T0: u64 = 1_800_000_000;
const CLIENT: &str = "ether-test-client";
const SECRET: &str = "test-secret";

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

async fn token(
    State(f): State<F>,
    headers: HeaderMap,
    Form(form): Form<HashMap<String, String>>,
) -> axum::response::Response {
    let refuse = |e: &str| (AxStatus::BAD_REQUEST, Json(json!({"error": e}))).into_response();
    let basic = format!(
        "Basic {}",
        BASE64.encode(format!("{CLIENT}:{SECRET}").as_bytes())
    );
    if headers.get("authorization").and_then(|h| h.to_str().ok()) != Some(basic.as_str()) {
        return refuse("invalid_client");
    }
    let mut f = f.lock().unwrap();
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
    }));
    let app = Router::new()
        .route(
            "/.well-known/openid-configuration",
            axum::routing::get(discovery),
        )
        .route("/jwks", axum::routing::get(jwks))
        .route("/authorize", axum::routing::get(authorize))
        .route("/token", axum::routing::post(token))
        .with_state(f.clone());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    f
}

async fn start_node(tmp: &TempDir) -> Node {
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
