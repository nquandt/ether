//! A fake of a company's own package server: HTTPS with a certificate of its own
//! authority. Its package files are on another host, which refuses a call with a
//! credential.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use axum::extract::Request;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde_json::json;

use super::{Calls, nupkg, tgz};

// A feed is an `https://` name with no port, so these are names, and
// [`FakeCompany::resolve`] gives their address on this computer. They are names
// of a cluster, because a computer with a proxy calls those with no proxy.
/// The feed.
pub const FEED: &str = "packages.example.svc.cluster.local";
/// Where it keeps its files.
pub const FILES: &str = "files.example.svc.cluster.local";
/// A host that every run may read.
pub const PUBLIC: &str = "public.example.svc.cluster.local";
/// No DNS knows it: the gateway would have to look it up.
pub const INNER: &str = "inner.invalid";
/// The credential that the feed takes.
pub const TOKEN: &str = "pkg-token-7c21";
/// `reader:pkg-token-7c21`.
pub const BASIC: &str = "Basic cmVhZGVyOnBrZy10b2tlbi03YzIx";

pub struct FakeCompany {
    addr: SocketAddr,
    /// The certificate of its authority (PEM).
    pub ca: String,
    seen: Arc<Mutex<Calls>>,
}

impl FakeCompany {
    pub async fn start() -> FakeCompany {
        let ca_key = rcgen::KeyPair::generate().unwrap();
        let mut p = rcgen::CertificateParams::new(vec![]).unwrap();
        p.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
        p.key_usages = vec![rcgen::KeyUsagePurpose::KeyCertSign];
        p.distinguished_name
            .push(rcgen::DnType::CommonName, "Example company CA");
        let ca = p.self_signed(&ca_key).unwrap();
        let issuer = rcgen::Issuer::from_params(&p, &ca_key);
        let key = rcgen::KeyPair::generate().unwrap();
        let mut leaf =
            rcgen::CertificateParams::new(vec![FEED.into(), FILES.into(), PUBLIC.into()]).unwrap();
        leaf.extended_key_usages = vec![rcgen::ExtendedKeyUsagePurpose::ServerAuth];
        leaf.use_authority_key_identifier_extension = true;
        let leaf = leaf.signed_by(&key, &issuer).unwrap();
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let tls = rustls::ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(
                vec![leaf.der().clone()],
                rustls::pki_types::PrivateKeyDer::try_from(key.serialize_der()).unwrap(),
            )
            .unwrap();
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        let seen = Arc::new(Mutex::new(Calls::new()));
        let s = seen.clone();
        let app = axum::Router::new().fallback(move |req: Request| {
            let s = s.clone();
            async move { answer(&s, req) }
        });
        let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(tls));
        tokio::spawn(async move {
            while let Ok((s, _)) = l.accept().await {
                let (acceptor, app) = (acceptor.clone(), app.clone());
                tokio::spawn(async move {
                    let Ok(s) = acceptor.accept(s).await else {
                        return;
                    };
                    let app = hyper_util::service::TowerToHyperService::new(app);
                    let _ = hyper::server::conn::http1::Builder::new()
                        .serve_connection(hyper_util::rt::TokioIo::new(s), app)
                        .await;
                });
            }
        });
        FakeCompany {
            addr,
            ca: ca.pem(),
            seen,
        }
    }

    /// The calls since the last `take`.
    pub fn take(&self) -> Calls {
        std::mem::take(&mut self.seen.lock().unwrap())
    }

    /// The addresses of the hosts, for `egress.resolve`.
    pub fn resolve(&self) -> BTreeMap<String, SocketAddr> {
        [FEED, FILES, PUBLIC]
            .map(|h| (h.to_string(), self.addr))
            .into()
    }
}

fn answer(seen: &Mutex<Calls>, req: Request) -> Response {
    let get = |n: &str| {
        let v = req.headers().get(n).map(|v| v.to_str().unwrap());
        v.unwrap_or_default().to_string()
    };
    let creds: String = ["authorization", "cookie", "x-forged", "x-nuget-apikey"]
        .iter()
        .map(|n| get(n))
        .collect();
    let host = get("host");
    let path = req.uri().path().to_string();
    let what = format!("{} {host} {path}", req.method());
    seen.lock().unwrap().push((what, creds.clone()));
    let to = |l: String| (StatusCode::FOUND, [("location", l)]).into_response();
    if host == FILES {
        return match (creds.is_empty(), req.uri().query(), &*path) {
            (true, Some("sig=s1"), "/nupkg") => nupkg().into_response(),
            (true, Some("sig=s1"), "/tgz") => tgz().into_response(),
            (true, Some("sig=s1"), "/more") => to("/more?sig=s1".into()),
            _ => StatusCode::FORBIDDEN.into_response(),
        };
    }
    if creds != format!("Bearer {TOKEN}") && creds != BASIC {
        let h = [("www-authenticate", "Basic realm=packages")];
        return (StatusCode::UNAUTHORIZED, h, "").into_response();
    }
    let root = format!("https://{FEED}");
    let mut r = match &*path {
        "/npm/@acme%2fui" | "/npm/@acme/ui" => axum::Json(json!({
            "name": "@acme/ui", "dist-tags": {"latest": "1.0.0"},
            "versions": {"1.0.0": {"name": "@acme/ui", "version": "1.0.0", "dist": {
                "tarball": format!("{root}/npm/@acme/ui/-/ui-1.0.0.tgz")}}},
        }))
        .into_response(),
        "/npm/@acme/ui/-/ui-1.0.0.tgz" => to(format!("https://{FILES}/tgz?sig=s1")),
        "/nuget/index.json" => axum::Json(json!({"version": "3.0.0", "resources": [
            {"@id": format!("{root}/nuget/flat2/"), "@type": "PackageBaseAddress/3.0.0"},
        ]}))
        .into_response(),
        "/nuget/flat2/demo.lib/index.json" => {
            axum::Json(json!({"versions": ["1.0.0"]})).into_response()
        }
        "/nuget/flat2/demo.lib/1.0.0/demo.lib.1.0.0.nupkg" => {
            to(format!("https://{FILES}/nupkg?sig=s1"))
        }
        "/npm/old" => to(format!("https://{FILES}/tgz?sig=old")),
        "/npm/loop" => to(format!("https://{FILES}/more?sig=s1")),
        "/npm/inner" => to(format!("https://{INNER}/x?sig=s1")),
        "/npm/address" => to("https://169.254.169.254/x".into()),
        "/npm/plain" => to(format!("http://{FILES}/tgz?sig=s1")),
        "/npm/moved" => to("/npm/@acme/ui".into()),
        "/redirect/npm" => to("https://registry.npmjs.org/artifact".into()),
        "/redirect/owner" => to("https://packages.example.invalid/artifact".into()),
        "/npm/outside" => to("/other/x".into()),
        "/npm/public" => to(format!("https://{PUBLIC}/x")),
        "/npm/forbidden" => StatusCode::FORBIDDEN.into_response(),
        _ => StatusCode::NOT_FOUND.into_response(),
    };
    r.headers_mut()
        .insert("set-cookie", "session=feed".parse().unwrap());
    r
}
