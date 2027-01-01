//! The private package feeds, as the egress gateway asks for them. The feeds
//! and their credentials belong to another part of the node.

use axum::extract::Request;
use axum::http::{HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use std::future::Future;
use std::pin::Pin;

use crate::settings::FeedHost;

/// The run whose sandbox makes a call: its space and its ID. Its project says
/// which feeds it reads.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Reader {
    pub space: String,
    pub run: String,
}

/// What the private feeds say about a call.
pub enum Found {
    /// This feed serves it.
    Feed(Box<dyn Feed>),
    /// A feed is on this host, but none that this run may read at this path:
    /// [`closed`] is the answer.
    Closed,
    /// No private feed is on this host.
    None,
}

/// How the deployment-space public host settings affect a host.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PublicHostDecision {
    /// No owner setting applies; use this node's configured rules.
    Configured,
    /// An owner explicitly closed this host or its preset.
    Closed,
    /// An enabled package preset. Keep the configured feed client and registry token rules.
    Preset(FeedHost),
    /// A host the owner added on the Network access page.
    Open(FeedHost),
}

/// Which private feeds a run reads, and the reads of them.
///
/// An implementation promises, and `testing::private_packages_contract`
/// checks:
/// - A run reads only the feeds of its own project, and the ones that are for
///   every run. A call of no known run reads only the latter.
/// - The credential of a feed goes only to that feed. It is in no answer.
/// - A read is `GET` or `HEAD`; anything else gets 405, and nothing goes out.
/// - A feed of Azure Artifacts is read with the identity of the sandbox alone,
///   and only if the settings of the node open it.
#[async_trait::async_trait]
pub trait PrivatePackages: Send + Sync {
    /// The feed that an owner connected for a call of `reader`. An error says
    /// why the feeds are not known now.
    async fn find(&self, reader: Option<&Reader>, host: &str, path: &str) -> Result<Found, String>;

    /// Whether deployment-space public host choices override this node's
    /// configured rules for `host`.
    async fn public_host(
        &self,
        _host: &str,
        _reader: Option<&Reader>,
    ) -> Result<PublicHostDecision, String> {
        Ok(PublicHostDecision::Configured)
    }

    /// Whether the settings open this call to Azure Artifacts as it is, with no
    /// lookup: `Ok(true)`. `Ok(false)`: the path has IDs, which
    /// [`PrivatePackages::read_azure`] must find. An error is a refusal, for
    /// [`refuse`].
    fn azure(&self, host: &str, method: &Method, path: &str) -> Result<bool, (StatusCode, String)>;

    /// Reads a feed of Azure Artifacts as the identity of `sandbox`. The call
    /// passed [`PrivatePackages::azure`], which said whether the path has
    /// `names`.
    async fn read_azure(
        &self,
        ids: &dyn AdoIdentity,
        sandbox: &str,
        host: &str,
        names: bool,
        req: Request,
    ) -> Response;
}

/// Whether a private-feed redirect target is public under the live settings.
pub type PublicHostCheck =
    dyn Fn(&str) -> Pin<Box<dyn Future<Output = bool> + Send + 'static>> + Send + Sync;

/// A feed that [`PrivatePackages::find`] gave for a run.
#[async_trait::async_trait]
pub trait Feed: Send + Sync {
    /// Reads it for the same `reader`. `public` says whether the run may read a
    /// host by the other rules of the gateway.
    async fn read(
        &self,
        reader: Option<&Reader>,
        public: &PublicHostCheck,
        req: Request,
    ) -> Response;
}

/// Gives the Azure DevOps identity of a sandbox.
///
/// Each implementation keeps these promises. `testing::identity_contract`
/// checks them, for the fake and, in `ether-e2e`, for the real one.
///
/// - The value is a whole `Authorization` header (`Bearer` or `Basic`), of the
///   identity that the sandbox acts as: never of the deployment itself.
/// - A sandbox with no such identity gets an error, and so does one that is not
///   known. Its text says what is missing, and a person reads it: it has no
///   credential.
#[async_trait::async_trait]
pub trait AdoIdentity: Send + Sync {
    /// The value for reads of the feeds of the organization `org` by `sandbox`.
    /// By default there is none.
    async fn authorization(&self, _sandbox: &str, _org: &str) -> Result<String, String> {
        Err("this node has no Azure DevOps identity for a sandbox".into())
    }
}

/// A refusal that the clients print: npm the `error` of a JSON body, NuGet
/// (and npm for a package file) only the reason phrase of the status line.
/// Over HTTP/2 there is no such phrase: NuGet then shows only the status.
pub fn refuse(host: &str, status: StatusCode, why: &str) -> Response {
    ether_data::log::log_line(&format!("egress: {host} refused: {why}"));
    let text = format!("egress: {why}");
    let line: String = text
        .chars()
        .map(|c| if (' '..='~').contains(&c) { c } else { '?' })
        .collect();
    let mut r = (status, axum::Json(serde_json::json!({ "error": text }))).into_response();
    if let Ok(p) = hyper::ext::ReasonPhrase::try_from(line) {
        r.extensions_mut().insert(p);
    }
    if status == StatusCode::METHOD_NOT_ALLOWED {
        r.headers_mut()
            .insert(header::ALLOW, HeaderValue::from_static("GET, HEAD"));
    }
    r
}

/// The answer to a call that [`Found::Closed`] is about.
pub fn closed(host: &str) -> Response {
    refuse(
        host,
        StatusCode::FORBIDDEN,
        "no private feed at this address is open to this project: an owner opens it in Settings, Private packages",
    )
}

/// A public-host refusal marker for the node proxy audit. The marker is never
/// serialized to the sandbox.
pub fn refused_public_host(host: &str, why: &str) -> Response {
    let mut response = refuse(host, StatusCode::FORBIDDEN, why);
    let host = host.trim().trim_end_matches('.').to_ascii_lowercase();
    if host.len() <= 253
        && !host.starts_with("*.")
        && ether_git::hosts::check_feed_host(&host).is_ok()
    {
        response
            .extensions_mut()
            .insert(ether_sandbox::sandbox::egress::PublicHostRefused);
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_route_valid_public_hosts_get_the_internal_marker() {
        let valid = refused_public_host("Packages.Example.com.", "closed");
        assert!(
            valid
                .extensions()
                .get::<ether_sandbox::sandbox::egress::PublicHostRefused>()
                .is_some()
        );
        let invalid = refused_public_host("bad..example.com", "closed");
        assert!(
            invalid
                .extensions()
                .get::<ether_sandbox::sandbox::egress::PublicHostRefused>()
                .is_none()
        );
    }

    #[test]
    fn a_refusal_is_text_that_the_clients_print() {
        let r = refuse(
            "packages.example.com",
            StatusCode::FORBIDDEN,
            "n\u{e9}ver\n",
        );
        let p = r.extensions().get::<hyper::ext::ReasonPhrase>().unwrap();
        assert_eq!(p.as_bytes(), b"egress: n?ver?");
        assert_eq!(r.headers()["content-type"], "application/json");
    }
}
