//! Azure Blob with Microsoft Entra and no secret, with the deployment as its
//! own OpenID Connect issuer (workload identity federation).
//!
//! No live Azure: a fake Entra token endpoint checks each client assertion
//! the way Entra does (the RS256 signature against the JWKS that the node
//! publishes, then iss, sub, aud and exp), and a fake blob service in memory
//! takes only its token. No test sleeps or retries.

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use axum::Form;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use ether::Node;
use ether_config::config::{NetworkKind, NodeConfig};
use ether_mesh::node_id;
use ether_trust::{CertBody, ManualWall, Membership, OwnerKey, Spaces, TrustRoot};
use jsonwebtoken::{Algorithm, DecodingKey, Validation};
use serde_json::{Value, json};
use tempfile::TempDir;

const T0: u64 = 1_800_000_000;
const SUBJECT: &str = "ether:dep-1:storage";
const AUDIENCE: &str = "api://AzureADTokenExchange";

struct Setup {
    owner: OwnerKey,
    trust: TrustRoot,
}

fn member(s: &Setup, dir: &std::path::Path, name: &str) -> Membership {
    let id = node_id(dir).unwrap().to_string();
    Membership {
        trust: s.trust.clone(),
        cert: s
            .owner
            .certify(&CertBody::new("dep-1", &id, name, Spaces::All, T0)),
    }
}

async fn start(tmp: &TempDir) -> (Setup, Node) {
    let owner = OwnerKey::generate();
    let s = Setup {
        trust: TrustRoot {
            deployment: "dep-1".into(),
            owners: vec![owner.id()],
        },
        owner,
    };
    let dir = tmp.path().join("node-1");
    let m = member(&s, &dir, "node-1");
    let mut cfg = NodeConfig::new(
        tmp.path().join("referee"),
        vec!["default".into()],
        NetworkKind::Direct,
    );
    cfg.http = "127.0.0.1:0".into();
    cfg.slots = 0;
    let node = Node::start(&dir, &cfg, Some(m), ManualWall::new(T0))
        .await
        .expect("node starts");
    (s, node)
}

/// The owner's session cookie.
async fn claim(node: &Node, http: &reqwest::Client, base: &str) -> String {
    let (code, _) = node.app().new_claim(true).await.unwrap();
    let r = http
        .post(format!("{base}/api/v1/claim"))
        .json(&json!({"code": code, "name": "Ana"}))
        .send()
        .await
        .unwrap();
    assert!(r.status().is_success());
    let c = r.headers()["set-cookie"].to_str().unwrap();
    c.split(';').next().unwrap().to_string()
}

async fn serve(router: axum::Router) -> String {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(l, router).await.unwrap() });
    format!("http://{addr}")
}

// ---- A fake Entra token endpoint ----

struct Entra {
    /// The issuer that the federated credential names (the node's base URL).
    issuer: String,
    /// The access token it gives.
    token: String,
    http: reqwest::Client,
    asked: AtomicUsize,
    issued: AtomicUsize,
}

fn refuse(code: &str, words: &str) -> Response {
    (
        StatusCode::BAD_REQUEST,
        axum::Json(json!({
            "error": "invalid_client",
            "error_description": format!("{code}: {words}\r\nTrace ID: 0000\r\nCorrelation ID: 0000"),
        })),
    )
        .into_response()
}

/// Checks the client assertion as Entra does for a federated credential with
/// issuer `issuer`, subject `ether:dep-1:storage` and the Azure audience.
async fn token(
    State(e): State<Arc<Entra>>,
    Path(tenant): Path<String>,
    Form(f): Form<HashMap<String, String>>,
) -> Response {
    e.asked.fetch_add(1, Ordering::SeqCst);
    let field = |k: &str| f.get(k).map(String::as_str).unwrap_or_default();
    assert_eq!(tenant, "tenant-1");
    assert_eq!(field("client_id"), "client-1");
    assert_eq!(field("grant_type"), "client_credentials");
    assert_eq!(field("scope"), "https://storage.azure.com/.default");
    assert_eq!(
        field("client_assertion_type"),
        "urn:ietf:params:oauth:client-assertion-type:jwt-bearer"
    );
    let jwt = field("client_assertion");
    // Entra reads the issuer's documents over HTTP, without a session.
    let disco: Value = e
        .http
        .get(format!("{}/.well-known/openid-configuration", e.issuer))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(disco["issuer"], e.issuer.as_str());
    let jwks: Value = e
        .http
        .get(disco["jwks_uri"].as_str().unwrap())
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let Ok(header) = jsonwebtoken::decode_header(jwt) else {
        return refuse("AADSTS50027", "JWT token is invalid or malformed.");
    };
    assert_eq!(header.alg, Algorithm::RS256);
    let Some(key) = jwks["keys"]
        .as_array()
        .unwrap()
        .iter()
        .find(|k| Some(k["kid"].as_str().unwrap()) == header.kid.as_deref())
    else {
        return refuse(
            "AADSTS700027",
            "the key was not found in the issuer's keys.",
        );
    };
    let dk =
        DecodingKey::from_rsa_components(key["n"].as_str().unwrap(), key["e"].as_str().unwrap())
            .unwrap();
    let mut v = Validation::new(Algorithm::RS256);
    v.set_issuer(&[&e.issuer]);
    v.set_audience(&[AUDIENCE]);
    v.set_required_spec_claims(&["exp", "iss", "aud", "sub"]);
    v.leeway = 0;
    let claims = match jsonwebtoken::decode::<Value>(jwt, &dk, &v) {
        Ok(d) => d.claims,
        Err(err) => return refuse("AADSTS700024", &format!("bad assertion: {err}")),
    };
    if claims["sub"] != SUBJECT {
        return refuse(
            "AADSTS700211",
            "No matching federated identity record found for presented assertion.",
        );
    }
    // A short life, as Entra wants (at most a day; Ether uses minutes).
    let life = claims["exp"].as_u64().unwrap() - claims["iat"].as_u64().unwrap();
    assert!(life <= 600, "assertion life {life}");
    e.issued.fetch_add(1, Ordering::SeqCst);
    axum::Json(json!({
        "token_type": "Bearer",
        "expires_in": 3599,
        "access_token": e.token,
    }))
    .into_response()
}

async fn fake_entra(issuer: &str, gives: &str) -> (Arc<Entra>, String) {
    let e = Arc::new(Entra {
        issuer: issuer.to_string(),
        token: gives.to_string(),
        http: reqwest::Client::new(),
        asked: AtomicUsize::new(0),
        issued: AtomicUsize::new(0),
    });
    let r = axum::Router::new()
        .route("/{tenant}/oauth2/v2.0/token", axum::routing::post(token))
        .with_state(e.clone());
    (e, serve(r).await)
}

// ---- A fake blob service in memory ----

#[derive(Default)]
struct Blob {
    objects: Mutex<BTreeMap<String, (Vec<u8>, u64)>>,
    next: AtomicUsize,
    calls: AtomicUsize,
}

fn azure_err(s: StatusCode, code: &str) -> Response {
    (s, [("x-ms-error-code", code.to_string())]).into_response()
}

async fn blob(
    State(b): State<Arc<Blob>>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let h = |k: &str| headers.get(k).and_then(|v| v.to_str().ok()).unwrap_or("");
    let q: HashMap<String, String> = reqwest::Url::parse(&format!("http://x{uri}"))
        .unwrap()
        .query_pairs()
        .into_owned()
        .collect();
    // The unauthenticated clock probe of the test.
    if q.contains_key("restype") && !q.contains_key("comp") && h("authorization").is_empty() {
        return StatusCode::FORBIDDEN.into_response();
    }
    b.calls.fetch_add(1, Ordering::SeqCst);
    assert_eq!(
        h("x-ms-version"),
        "2021-12-02",
        "every call names the version"
    );
    if h("authorization") != "Bearer good-token" {
        return azure_err(StatusCode::FORBIDDEN, "AuthorizationPermissionMismatch");
    }
    let key = uri.path().trim_start_matches("/acct/c/").to_string();
    let mut objects = b.objects.lock().unwrap();
    if q.get("comp").map(String::as_str) == Some("list") {
        let prefix = q.get("prefix").cloned().unwrap_or_default();
        let names: String = objects
            .keys()
            .filter(|k| k.starts_with(&prefix))
            .map(|k| format!("<Blob><Name>{k}</Name></Blob>"))
            .collect();
        return format!(
            "<EnumerationResults><Blobs>{names}</Blobs><NextMarker/></EnumerationResults>"
        )
        .into_response();
    }
    let etag = |v: u64| format!("\"{v}\"");
    match method {
        Method::GET => match objects.get(&key) {
            Some((data, v)) => ([("etag", etag(*v))], data.clone()).into_response(),
            None => azure_err(StatusCode::NOT_FOUND, "BlobNotFound"),
        },
        Method::PUT => {
            let now = objects.get(&key).map(|(_, v)| etag(*v));
            if h("if-none-match") == "*" && now.is_some() {
                return azure_err(StatusCode::CONFLICT, "BlobAlreadyExists");
            }
            let m = h("if-match");
            if !m.is_empty() {
                match &now {
                    None => return azure_err(StatusCode::NOT_FOUND, "BlobNotFound"),
                    Some(t) if t != m => {
                        return azure_err(StatusCode::PRECONDITION_FAILED, "ConditionNotMet");
                    }
                    _ => {}
                }
            }
            let v = b.next.fetch_add(1, Ordering::SeqCst) as u64 + 1;
            objects.insert(key, (body.to_vec(), v));
            (StatusCode::CREATED, [("etag", etag(v))]).into_response()
        }
        Method::DELETE => match objects.remove(&key) {
            Some(_) => StatusCode::ACCEPTED.into_response(),
            None => azure_err(StatusCode::NOT_FOUND, "BlobNotFound"),
        },
        _ => StatusCode::METHOD_NOT_ALLOWED.into_response(),
    }
}

async fn fake_blob() -> (Arc<Blob>, String) {
    let b = Arc::new(Blob::default());
    let r = axum::Router::new().fallback(blob).with_state(b.clone());
    (b, serve(r).await)
}

// ---- Tests ----

#[tokio::test(flavor = "multi_thread")]
async fn the_issuer_documents_are_public_and_cacheable() {
    let tmp = TempDir::new().unwrap();
    let (_, node) = start(&tmp).await;
    let base = format!("http://{}", node.http());
    let r = reqwest::get(format!("{base}/.well-known/openid-configuration"))
        .await
        .unwrap();
    assert_eq!(r.status(), 200, "no session needed");
    assert_eq!(r.headers()["cache-control"], "public, max-age=300");
    assert_eq!(r.headers()["content-type"], "application/json");
    let d: Value = r.json().await.unwrap();
    assert_eq!(d["issuer"], base.as_str());
    assert_eq!(d["jwks_uri"], format!("{base}/.well-known/jwks.json"));
    assert_eq!(d["id_token_signing_alg_values_supported"], json!(["RS256"]));

    let r = reqwest::get(format!("{base}/.well-known/jwks.json"))
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    assert_eq!(r.headers()["cache-control"], "public, max-age=300");
    let j: Value = r.json().await.unwrap();
    let keys = j["keys"].as_array().unwrap();
    assert_eq!(keys.len(), 1);
    let own = node.app().storage.issuer().unwrap().own().clone();
    assert_eq!(keys[0]["kid"], own.jwk.kid.as_str());
    assert_eq!(keys[0]["kty"], "RSA");
    assert_eq!(keys[0]["alg"], "RS256");
    assert_eq!(keys[0]["use"], "sig");
    assert!(keys[0].get("d").is_none(), "no private part");
    node.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_federated_location_passes_the_test_with_no_secret() {
    let tmp = TempDir::new().unwrap();
    let (_, node) = start(&tmp).await;
    let base = format!("http://{}", node.http());
    let http = reqwest::Client::new();
    let cookie = claim(&node, &http, &base).await;
    let (entra, authority) = fake_entra(&base, "good-token").await;
    let (blob, blob_url) = fake_blob().await;
    let test = |location: String| {
        let (http, cookie, base) = (http.clone(), cookie.clone(), base.clone());
        async move {
            let r = http
                .post(format!("{base}/api/v1/deployment/storage/test"))
                .header("cookie", cookie)
                .json(&json!({
                    "location": location,
                    "credential": {
                        "kind": "entra",
                        "mode": "federated",
                        "tenant_id": "tenant-1",
                        "client_id": "client-1",
                    },
                }))
                .send()
                .await
                .unwrap();
            assert_eq!(r.status(), 200);
            r.json::<Value>().await.unwrap()
        }
    };
    let loc = format!("azure+{blob_url}/acct/c/pre?authority={authority}");
    let report = test(loc.clone()).await;
    assert_eq!(report["ok"], true, "{report}");
    let passed: Vec<&str> = report["passed"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p.as_str().unwrap())
        .collect();
    assert!(passed.contains(&"lease"), "{passed:?}");
    let notes = report["notes"].to_string();
    assert!(notes.contains(&format!("issuer {base}")), "{notes}");
    assert!(notes.contains(SUBJECT), "{notes}");
    assert!(
        notes.contains("HTTPS"),
        "a plain http issuer is named: {notes}"
    );
    // One token for the whole test: it is kept until shortly before it ends.
    assert_eq!(entra.issued.load(Ordering::SeqCst), 1);
    assert!(blob.calls.load(Ordering::SeqCst) > 5);
    assert!(!report.to_string().contains("good-token"));

    // A federated credential for another subject: Entra refuses, and the
    // report says what to check, without Entra's trace IDs.
    let report = test(format!("{loc}&subject=ether:other:storage")).await;
    assert_eq!(report["ok"], false);
    let error = report["error"].as_str().unwrap();
    assert!(
        error.contains("no federated credential that matches"),
        "{error}"
    );
    assert!(!error.contains("Trace ID"), "{error}");

    // A token that the blob service refuses: the identity has no role.
    let (_, other) = fake_entra(&base, "other-token").await;
    let report = test(format!("azure+{blob_url}/acct/c/pre?authority={other}")).await;
    assert_eq!(report["ok"], false);
    let error = report["error"].as_str().unwrap();
    assert!(error.contains("Storage Blob Data Contributor"), "{error}");
    node.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_owner_publishes_the_key_of_a_new_node() {
    let tmp = TempDir::new().unwrap();
    let (s, node) = start(&tmp).await;
    let base = format!("http://{}", node.http());
    let http = reqwest::Client::new();
    let cookie = claim(&node, &http, &base).await;
    // A new node that knows no peer yet: its membership is on disk.
    let dir2 = tmp.path().join("node-2");
    let m2 = member(&s, &dir2, "node-2");
    std::fs::write(dir2.join("member.json"), serde_json::to_vec(&m2).unwrap()).unwrap();
    let offer = ether::issuer::offer(&dir2).unwrap();
    let text = offer.to_string();
    assert!(text.starts_with("etherissuerkey1"));
    let post = |key: String, cookie: Option<String>| {
        let (http, base) = (http.clone(), base.clone());
        async move {
            let mut r = http
                .post(format!("{base}/api/v1/deployment/storage/issuer-keys"))
                .json(&json!({ "key": key }));
            if let Some(c) = cookie {
                r = r.header("cookie", c);
            }
            let r = r.send().await.unwrap();
            (r.status(), r.text().await.unwrap())
        }
    };
    let (st, _) = post(text.clone(), None).await;
    assert!(!st.is_success(), "only an owner");

    // A key of a node that another owner certified is refused.
    let stranger = OwnerKey::generate();
    let dir3 = tmp.path().join("node-3");
    let id3 = node_id(&dir3).unwrap().to_string();
    let m3 = Membership {
        trust: TrustRoot {
            deployment: "dep-1".into(),
            owners: vec![stranger.id()],
        },
        cert: stranger.certify(&CertBody::new("dep-1", &id3, "node-3", Spaces::All, T0)),
    };
    std::fs::write(dir3.join("member.json"), serde_json::to_vec(&m3).unwrap()).unwrap();
    let bad = ether::issuer::offer(&dir3).unwrap().to_string();
    let (st, body) = post(bad, Some(cookie.clone())).await;
    assert_eq!(st, 400, "{body}");
    assert!(body.contains("membership"), "{body}");

    let (st, body) = post(text, Some(cookie)).await;
    assert_eq!(st, 200, "{body}");
    assert!(body.contains(&offer.key.node));
    let j: Value = reqwest::get(format!("{base}/.well-known/jwks.json"))
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let kids: Vec<&str> = j["keys"]
        .as_array()
        .unwrap()
        .iter()
        .map(|k| k["kid"].as_str().unwrap())
        .collect();
    assert_eq!(kids.len(), 2);
    assert!(kids.contains(&offer.key.jwk.kid.as_str()));
    node.stop().await;
}
