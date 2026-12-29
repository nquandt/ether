//! A fake of Azure Artifacts. It answers as the real one: 401 with a
//! challenge, a service index with IDs, and a 303 to a storage host that
//! refuses a call with a credential.

use std::sync::{Arc, Mutex};

use axum::extract::Request;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use ether_git::ado_feeds::PKGS;
use ether_git::hosts::GitHosts;
use serde_json::json;

use super::{Calls, nupkg, tgz};

/// The older host of the organization `acme`.
pub const OLD: &str = "acme.pkgs.visualstudio.com";
/// Where the package files are.
pub const STORE: &str = "x1vsblobprod.vsblob.vsassets.io";
/// The project `web`.
pub const PROJECT_ID: &str = "0c6b4f63-5b0e-4f39-9d0e-2a3f6d1c7a11";
/// Its feed `packages`.
pub const FEED_ID: &str = "7d1f0a52-90c4-4c0b-8a53-0b1a5d2e6f77";
/// Its feed `secret`.
pub const SECRET_ID: &str = "11111111-2222-4333-8444-555555555555";

/// The project `web` of the organization `acme`, with the feeds `packages` and
/// `secret`.
pub struct FakeAzure {
    pub base: String,
    seen: Arc<Mutex<Calls>>,
}

impl FakeAzure {
    /// `takes` says whether the feed knows an `Authorization` header.
    pub async fn start(takes: fn(&str) -> bool) -> FakeAzure {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let seen = Arc::new(Mutex::new(Calls::new()));
        let s = seen.clone();
        let app = axum::Router::new().fallback(move |req: Request| {
            let s = s.clone();
            async move {
                let creds: Vec<&str> = req
                    .headers()
                    .iter()
                    .filter(|(k, _)| {
                        let k = k.as_str();
                        ["authorization", "cookie", "private-token"].contains(&k)
                            || k.starts_with("x-forged")
                            || k.starts_with("x-nuget-apikey")
                    })
                    .map(|(_, v)| v.to_str().unwrap())
                    .collect();
                let creds = creds.join("|");
                let path = req.uri().path().to_string();
                let (host, rest) = path[1..].split_once('/').unwrap();
                s.lock()
                    .unwrap()
                    .push((format!("{} {host} /{rest}", req.method()), creds.clone()));
                if host == STORE {
                    // As Azure Blob: a signed URL and a credential do not go
                    // together.
                    return if !creds.is_empty() || req.uri().query() != Some("sig=s1") {
                        StatusCode::FORBIDDEN.into_response()
                    } else if rest == "nupkg" {
                        nupkg().into_response()
                    } else {
                        tgz().into_response()
                    };
                }
                if rest.starts_with("open/") {
                    return "public".into_response();
                }
                if !takes(&creds) {
                    return (
                        StatusCode::UNAUTHORIZED,
                        [
                            ("www-authenticate", "Bearer authorization_uri=https://login"),
                            ("x-tfs-fedauthredirect", "https://signin.example.test"),
                        ],
                        "",
                    )
                        .into_response();
                }
                let mut r = feed(host, rest);
                r.headers_mut()
                    .insert("set-cookie", "session=azure".parse().unwrap());
                r.headers_mut()
                    .insert("x-vss-userdata", "someone".parse().unwrap());
                r
            }
        });
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        FakeAzure { base, seen }
    }

    /// The addresses for a node that calls this one in place of Azure.
    pub fn hosts(&self) -> GitHosts {
        GitHosts {
            ado_pkgs: Some(self.base.clone()),
            ..Default::default()
        }
    }

    /// The calls since the last `take`.
    pub fn take(&self) -> Calls {
        std::mem::take(&mut self.seen.lock().unwrap())
    }
}

/// The feed `packages` of the project `web` of `acme`, and `secret` next to
/// it, by names and by IDs.
fn feed(host: &str, rest: &str) -> Response {
    let rest = &*rest.to_lowercase();
    let to = |l: String| (StatusCode::SEE_OTHER, [("location", l)]).into_response();
    // The old host has the organization in its name.
    let (root, path) = match host {
        OLD => (format!("https://{OLD}"), rest),
        _ => match rest.split_once('/') {
            Some(("acme", p)) => (format!("https://{PKGS}/acme"), p),
            _ => return StatusCode::NOT_FOUND.into_response(),
        },
    };
    let mut segs = path.splitn(4, '/');
    let (project, feed) = (segs.next().unwrap(), segs.nth(1).unwrap_or_default());
    let call = segs.next().unwrap_or_default();
    let (feed_name, id) = match feed {
        "packages" | FEED_ID => ("packages", FEED_ID),
        "secret" | SECRET_ID => ("secret", SECRET_ID),
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    if project != "web" && project != PROJECT_ID {
        return StatusCode::NOT_FOUND.into_response();
    }
    let by_id = format!("{root}/{PROJECT_ID}/_packaging/{id}/nuget/v3");
    let by_name = format!("{root}/web/_packaging/{feed_name}/npm/registry");
    match call {
        "nuget/v3/index.json" => axum::Json(json!({"version": "3.0.0", "resources": [
            {"@id": format!("{by_id}/registrations2/"), "@type": "RegistrationsBaseUrl/3.6.0"},
            {"@id": format!("{by_id}/flat2/"), "@type": "PackageBaseAddress/3.0.0"},
        ]}))
        .into_response(),
        "nuget/v3/flat2/demo.lib/index.json" => {
            axum::Json(json!({"versions": ["1.0.0"]})).into_response()
        }
        "nuget/v3/flat2/demo.lib/1.0.0/demo.lib.1.0.0.nupkg" => {
            to(format!("https://{STORE}/nupkg?sig=s1"))
        }
        "npm/registry/@acme%2fui" | "npm/registry/@acme/ui" => axum::Json(json!({
            "name": "@acme/ui", "dist-tags": {"latest": "1.0.0"},
            "versions": {"1.0.0": {"name": "@acme/ui", "version": "1.0.0", "dist": {
                "tarball": format!("{by_name}/@acme/ui/-/ui-1.0.0.tgz")}}},
        }))
        .into_response(),
        "npm/registry/@acme/ui/-/ui-1.0.0.tgz" => to(format!("https://{STORE}/tgz?sig=s1")),
        "npm/registry/expired" => to(format!("https://{STORE}/tgz?sig=old")),
        "npm/registry/signin" => to("https://login.example.test/?token=t1".into()),
        "npm/registry/moved" => to(format!("{root}/web/_packaging/secret/npm/registry/x")),
        _ => StatusCode::NOT_FOUND.into_response(),
    }
}
