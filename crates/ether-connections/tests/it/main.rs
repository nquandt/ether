//! The tests of the Git connections, as one program. They start no node: the
//! router has a `Core` of `ether-testkit`, and GitHub and Azure DevOps are fakes
//! on this computer. The clone, the push and the PR with these connections are
//! in `crates/ether-e2e/tests/runpath.rs`.

mod connections;
mod github_app;

use std::sync::Arc;

use aws_lc_rs::encoding::AsDer;
use aws_lc_rs::rsa::{KeyPair, KeySize};
use axum::Router;
use axum::http::HeaderMap;
use data_encoding::{BASE64, BASE64URL_NOPAD};
use ether_connections::{Connections, routes};
use ether_data::types::ActsAs;
use ether_git::hosts::GitHosts;
use ether_identity::Credentials;
use ether_testkit::{Someone, TestCore, gate, person};
use serde_json::Value;

/// What a node makes for the routes, an owner and a member.
struct Parts {
    core: TestCore,
    creds: Arc<Credentials>,
    router: Router,
    /// Ana is an owner of the deployment, Ben is a member.
    ana: Someone,
    ben: Someone,
}

/// `hub` is the address of the fake GitHub.
async fn parts(core: TestCore, hub: &str) -> Parts {
    let hosts = GitHosts {
        github_api: Some(hub.into()),
        github_git: Some(hub.into()),
        ..Default::default()
    };
    let creds = Credentials::new(core.clone(), hosts, None, Default::default(), true);
    let state = Connections::new(gate(&core), creds.clone());
    Parts {
        router: routes().with_state(state).split_for_parts().0,
        ana: person(&core, "Ana", true).await,
        ben: person(&core, "Ben", false).await,
        core,
        creds,
    }
}

fn agent() -> ActsAs {
    ActsAs::Agent {
        agent: "ag-1".into(),
    }
}

/// The private key of a GitHub App.
fn pem() -> String {
    let key = KeyPair::generate(KeySize::Rsa2048).unwrap();
    let der = key.as_der().unwrap();
    format!(
        "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
        BASE64.encode(der.as_ref())
    )
}

fn bearer(h: &HeaderMap) -> String {
    let v = h.get("authorization").and_then(|v| v.to_str().ok());
    v.and_then(|v| v.strip_prefix("Bearer "))
        .unwrap_or_default()
        .to_string()
}

/// The app ID in an app JWT (githost.rs of ether-e2e checks the signature).
fn app_of(h: &HeaderMap) -> String {
    let jwt = bearer(h);
    let claims = jwt.split('.').nth(1).unwrap_or_default();
    let claims = BASE64URL_NOPAD.decode(claims.as_bytes()).unwrap();
    let claims: Value = serde_json::from_slice(&claims).unwrap();
    claims["iss"].to_string()
}
