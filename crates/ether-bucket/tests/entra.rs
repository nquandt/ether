//! Azure Blob with Microsoft Entra and no secret, against fakes on loopback
//! (no call leaves the computer):
//!
//! - a managed identity from a fake IMDS, and from a fake App Service
//!   identity endpoint;
//! - workload identity federation against a fake token endpoint, with a
//!   stub signer (the real issuer and its JWKS are checked in the `ether`
//!   crate);
//! - every blob call carries `Authorization: Bearer` and `x-ms-version`, and
//!   the token is fetched once while it is fresh.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use ether_bucket::token::Clock;
use ether_bucket::{AssertionSigner, Location, OpenCtx};
use ether_lease::{Cond, ObjectStore};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

/// One request as the fake saw it: the head (lower-case header names) and
/// the body.
#[derive(Clone, Debug)]
struct Seen {
    head: String,
    body: String,
}

impl Seen {
    fn header(&self, name: &str) -> Option<String> {
        self.head.lines().find_map(|l| {
            let (k, v) = l.split_once(':')?;
            (k.trim().eq_ignore_ascii_case(name)).then(|| v.trim().to_string())
        })
    }

    fn line(&self) -> &str {
        self.head.lines().next().unwrap_or_default()
    }
}

type Answer = Arc<dyn Fn(&Seen) -> (u16, Vec<(String, String)>, String) + Send + Sync>;

/// A one-route HTTP fake. Returns its base URL and the requests it saw.
async fn fake(answer: Answer) -> (String, Arc<Mutex<Vec<Seen>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let log = Arc::new(Mutex::new(Vec::new()));
    let seen = log.clone();
    tokio::spawn(async move {
        loop {
            let (mut conn, _) = listener.accept().await.unwrap();
            let (seen, answer) = (seen.clone(), answer.clone());
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let (head, end) = loop {
                    let mut chunk = [0u8; 4096];
                    let n = conn.read(&mut chunk).await.unwrap();
                    if n == 0 {
                        return;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                    if let Some(end) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        break (String::from_utf8_lossy(&buf[..end]).to_string(), end + 4);
                    }
                };
                let len: usize = head
                    .lines()
                    .find_map(|l| {
                        let (k, v) = l.split_once(':')?;
                        k.eq_ignore_ascii_case("content-length")
                            .then(|| v.trim().parse().ok())?
                    })
                    .unwrap_or(0);
                while buf.len() < end + len {
                    let mut chunk = [0u8; 4096];
                    let n = conn.read(&mut chunk).await.unwrap();
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                }
                let s = Seen {
                    head,
                    body: String::from_utf8_lossy(&buf[end..]).to_string(),
                };
                let (status, headers, body) = answer(&s);
                seen.lock().unwrap().push(s);
                let mut out = format!("HTTP/1.1 {status} X\r\n");
                for (k, v) in headers {
                    out.push_str(&format!("{k}: {v}\r\n"));
                }
                out.push_str(&format!(
                    "content-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                ));
                let _ = conn.write_all(out.as_bytes()).await;
            });
        }
    });
    (format!("http://{addr}"), log)
}

/// A fake Azure that takes any `PUT` of a blob when the bearer token is
/// `good-token`, and refuses it with 403 else.
async fn fake_blob() -> (String, Arc<Mutex<Vec<Seen>>>) {
    fake(Arc::new(|s: &Seen| {
        if s.header("authorization").as_deref() != Some("Bearer good-token") {
            return (
                403,
                vec![("x-ms-error-code".into(), "AuthenticationFailed".into())],
                String::new(),
            );
        }
        (201, vec![("etag".into(), "\"1\"".into())], String::new())
    }))
    .await
}

fn token_answer(expires_in: u64) -> String {
    format!(r#"{{"access_token":"good-token","expires_in":{expires_in},"token_type":"Bearer"}}"#)
}

fn test_clock(now: Arc<AtomicU64>) -> Clock {
    Arc::new(move || now.load(Ordering::SeqCst))
}

#[tokio::test]
async fn a_managed_identity_from_imds_gives_the_bearer_token() {
    let (imds, imds_log) = fake(Arc::new(|_: &Seen| {
        (
            200,
            vec![],
            r#"{"access_token":"good-token","expires_on":"1800003600","resource":"https://storage.azure.com/"}"#.into(),
        )
    }))
    .await;
    let (blob, blob_log) = fake_blob().await;
    let loc: Location = format!("azure+{blob}/acct/c?auth=managed&client=uai-1")
        .parse()
        .unwrap();
    let imds_url = format!("{imds}/metadata/identity/oauth2/token");
    let env = move |k: &str| (k == "ETHER_AZURE_IMDS").then(|| imds_url.clone());
    let now = Arc::new(AtomicU64::new(1_800_000_000));
    let ctx = OpenCtx {
        signer: None,
        clock: Some(test_clock(now.clone())),
    };
    let b = loc.open_ctx(env, &ctx).unwrap();
    b.put("a", b"1", Cond::IfAbsent).await.unwrap();
    b.put("b", b"2", Cond::IfAbsent).await.unwrap();

    let imds = imds_log.lock().unwrap().clone();
    assert_eq!(imds.len(), 1, "the token is fetched once while it is fresh");
    let r = &imds[0];
    assert_eq!(r.header("metadata").as_deref(), Some("true"));
    assert!(
        r.line()
            .starts_with("GET /metadata/identity/oauth2/token?api-version=2018-02-01&"),
        "{}",
        r.line()
    );
    assert!(
        r.line()
            .contains("resource=https%3A%2F%2Fstorage.azure.com%2F"),
        "{}",
        r.line()
    );
    assert!(r.line().contains("client_id=uai-1"), "{}", r.line());

    let blob = blob_log.lock().unwrap().clone();
    assert_eq!(blob.len(), 2);
    for s in &blob {
        assert_eq!(
            s.header("authorization").as_deref(),
            Some("Bearer good-token")
        );
        assert_eq!(s.header("x-ms-version").as_deref(), Some("2021-12-02"));
        assert!(!s.line().contains("sig="), "no SAS: {}", s.line());
    }

    // Five minutes before the token expires, the node fetches a new one.
    now.store(1_800_003_600 - 300, Ordering::SeqCst);
    b.put("c", b"3", Cond::IfAbsent).await.unwrap();
    assert_eq!(imds_log.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn a_managed_identity_on_app_service_uses_the_identity_endpoint() {
    let (ep, log) = fake(Arc::new(|_: &Seen| {
        (
            200,
            vec![],
            r#"{"access_token":"good-token","expires_on":1800003600}"#.into(),
        )
    }))
    .await;
    let (blob, _) = fake_blob().await;
    let loc: Location = format!("azure+{blob}/acct/c").parse().unwrap();
    let url = format!("{ep}/msi/token");
    let env = move |k: &str| match k {
        "ETHER_AZURE_AUTH" => Some("managed".to_string()),
        "IDENTITY_ENDPOINT" => Some(url.clone()),
        "IDENTITY_HEADER" => Some("header-value".to_string()),
        _ => None,
    };
    let ctx = OpenCtx {
        signer: None,
        clock: Some(test_clock(Arc::new(AtomicU64::new(1_800_000_000)))),
    };
    let b = loc.open_ctx(env, &ctx).unwrap();
    b.put("a", b"1", Cond::IfAbsent).await.unwrap();
    let r = log.lock().unwrap()[0].clone();
    assert_eq!(
        r.header("x-identity-header").as_deref(),
        Some("header-value")
    );
    assert!(
        r.line()
            .starts_with("GET /msi/token?api-version=2019-08-01&resource="),
        "{}",
        r.line()
    );
}

/// Signs nothing real: the assertion names its claims, so the fake token
/// endpoint can check what the bucket asked for.
struct Stub;

impl AssertionSigner for Stub {
    fn issuer(&self) -> String {
        "https://ether.example.com".into()
    }
    fn subject(&self) -> String {
        "ether:dep:storage".into()
    }
    fn sign(&self, sub: &str, aud: &str, now: u64, life: u64) -> Result<String, String> {
        Ok(format!("stub.{sub}.{aud}.{now}.{life}"))
    }
}

#[tokio::test]
async fn federation_trades_the_assertion_at_the_tenant_endpoint() {
    let (login, log) = fake(Arc::new(|_: &Seen| (200, vec![], token_answer(3599)))).await;
    let (blob, blob_log) = fake_blob().await;
    let loc: Location = format!(
        "azure+{blob}/acct/c/prefix?auth=federated&tenant=tenant-1&client=client-1&authority={login}"
    )
    .parse()
    .unwrap();
    let ctx = OpenCtx {
        signer: Some(Arc::new(Stub)),
        clock: Some(test_clock(Arc::new(AtomicU64::new(1_800_000_000)))),
    };
    let b = loc.open_ctx(|_: &str| None, &ctx).unwrap();
    b.put("a", b"1", Cond::IfAbsent).await.unwrap();
    b.put("b", b"1", Cond::IfAbsent).await.unwrap();

    let reqs = log.lock().unwrap().clone();
    assert_eq!(reqs.len(), 1);
    let r = &reqs[0];
    assert!(
        r.line().starts_with("POST /tenant-1/oauth2/v2.0/token "),
        "{}",
        r.line()
    );
    assert_eq!(
        r.header("content-type").as_deref(),
        Some("application/x-www-form-urlencoded")
    );
    let form: Vec<(&str, &str)> = r
        .body
        .split('&')
        .filter_map(|p| p.split_once('='))
        .collect();
    let get = |k: &str| form.iter().find(|(n, _)| *n == k).map(|(_, v)| *v);
    assert_eq!(get("client_id"), Some("client-1"));
    assert_eq!(get("grant_type"), Some("client_credentials"));
    assert_eq!(
        get("scope"),
        Some("https%3A%2F%2Fstorage.azure.com%2F.default")
    );
    assert_eq!(
        get("client_assertion_type"),
        Some("urn%3Aietf%3Aparams%3Aoauth%3Aclient-assertion-type%3Ajwt-bearer")
    );
    assert_eq!(
        get("client_assertion"),
        Some("stub.ether%3Adep%3Astorage.api%3A%2F%2FAzureADTokenExchange.1800000000.300")
    );
    for s in blob_log.lock().unwrap().iter() {
        assert_eq!(
            s.header("authorization").as_deref(),
            Some("Bearer good-token")
        );
        assert!(s.line().starts_with("PUT /acct/c/prefix/"), "{}", s.line());
    }
}

#[tokio::test]
async fn subject_and_audience_can_be_set_for_another_trust() {
    let (login, log) = fake(Arc::new(|_: &Seen| (200, vec![], token_answer(3599)))).await;
    let (blob, _) = fake_blob().await;
    let loc: Location = format!(
        "azure+{blob}/acct/c?auth=federated&tenant=t&client=c&subject=custom&audience=aud-x&authority={login}"
    )
    .parse()
    .unwrap();
    let ctx = OpenCtx {
        signer: Some(Arc::new(Stub)),
        clock: Some(test_clock(Arc::new(AtomicU64::new(1_800_000_000)))),
    };
    loc.open_ctx(|_: &str| None, &ctx)
        .unwrap()
        .put("a", b"1", Cond::IfAbsent)
        .await
        .unwrap();
    let body = log.lock().unwrap()[0].body.clone();
    assert!(
        body.contains("client_assertion=stub.custom.aud-x.1800000000.300"),
        "{body}"
    );
}

#[tokio::test]
async fn a_refused_assertion_is_an_error_with_the_entra_code() {
    let (login, _) = fake(Arc::new(|_: &Seen| {
        (
            400,
            vec![],
            r#"{"error":"invalid_client","error_description":"AADSTS700211: No matching federated identity record found for presented assertion issuer.\r\nTrace ID: x"}"#.into(),
        )
    }))
    .await;
    let (blob, blob_log) = fake_blob().await;
    let loc: Location =
        format!("azure+{blob}/acct/c?auth=federated&tenant=t&client=c&authority={login}")
            .parse()
            .unwrap();
    let ctx = OpenCtx {
        signer: Some(Arc::new(Stub)),
        clock: None,
    };
    let e = loc
        .open_ctx(|_: &str| None, &ctx)
        .unwrap()
        .get("a")
        .await
        .unwrap_err()
        .to_string();
    assert!(e.contains("entra token: 400"), "{e}");
    assert!(e.contains("AADSTS700211"), "{e}");
    assert!(!e.contains("Trace ID"), "{e}");
    assert!(
        blob_log.lock().unwrap().is_empty(),
        "no blob call without a token"
    );
}
