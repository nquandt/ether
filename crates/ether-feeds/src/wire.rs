//! What passes between a sandbox and a feed, for both kinds of feeds.

use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};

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

/// The request headers that go out: what a read needs, so that nothing else
/// that a sandbox sends can be a credential.
pub(crate) const SENT: [&str; 10] = [
    "accept",
    "accept-encoding",
    "accept-language",
    "user-agent",
    "range",
    "if-range",
    "if-none-match",
    "if-modified-since",
    "x-nuget-client-version",
    "x-nuget-session-id",
];

/// The response headers that go to the sandbox: no session cookie, no
/// challenge (Azure sends one with a 200 too), nothing about the identity.
pub(crate) const BACK: [&str; 12] = [
    "content-type",
    "content-encoding",
    "content-disposition",
    "content-range",
    "accept-ranges",
    "cache-control",
    "expires",
    "etag",
    "last-modified",
    "vary",
    "retry-after",
    "location",
];

#[cfg(test)]
mod tests {
    use super::*;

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
