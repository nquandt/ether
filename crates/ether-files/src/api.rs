//! The routes, and how a browser gets a file that nobody trusts.

use std::sync::Arc;

use axum::Json;
use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, header};
use axum::response::Response;
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use serde::Deserialize;
use utoipa::IntoParams;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use crate::Files;
use ether_api::file_names::clean_name;
use ether_api::setup::ApiError;
use ether_core::pieces;
use ether_core::spaces::SpaceError;
use ether_data::file_kind::{FileKind, kind_of};
use ether_data::saved_files::{SavedFile, ThreadFile};
use ether_http::threads::readable_thread;
use ether_http::{Fail, Me, R, not_found};

type S = State<Arc<Files>>;

pub(crate) fn routes() -> OpenApiRouter<Arc<Files>> {
    OpenApiRouter::new()
        .routes(routes!(list))
        .routes(routes!(content))
}

/// The files that the runs of a thread saved for people, the oldest first:
/// one entry for each version. Who can read the thread can read them.
#[utoipa::path(get, path = "/s/{space}/threads/{id}/files", tag = "threads",
    params(("space" = String, Path), ("id" = String, Path)),
    responses((status = 200, body = Vec<ThreadFile>), (status = 403, body = ApiError), (status = 404, body = ApiError)))]
async fn list(
    State(files): S,
    p: Me,
    Path((space, id)): Path<(String, String)>,
) -> R<Vec<ThreadFile>> {
    let app = &files.core;
    let thread = readable_thread(app, &p, &space, &id).await?;
    let all = app.spaces.every::<SavedFile>(&space, Some(&thread.id));
    Ok(Json(all.await?.into_iter().map(|f| f.file).collect()))
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ContentQuery {
    /// Any value: the browser saves the file and does not show it.
    pub download: Option<String>,
    /// Any value: the person chose to run the scripts of this page. It counts
    /// only in the frame of the web app.
    pub scripts: Option<String>,
}

/// The content of one version. It is untrusted: a page runs in a sandbox
/// with no origin and no network, and most kinds are only for download.
#[utoipa::path(get, path = "/s/{space}/threads/{id}/files/{file}/content", tag = "threads",
    params(("space" = String, Path), ("id" = String, Path), ("file" = String, Path), ContentQuery),
    responses((status = 200, body = String, content_type = "application/octet-stream"), (status = 403, body = ApiError), (status = 404, body = ApiError)))]
async fn content(
    State(files): S,
    p: Me,
    Path((space, id, file)): Path<(String, String, String)>,
    Query(q): Query<ContentQuery>,
    headers: HeaderMap,
) -> Result<Response, Fail> {
    let app = &files.core;
    let thread = readable_thread(app, &p, &space, &id).await?;
    let f = app.spaces.get::<SavedFile>(&space, &file).await?;
    let f = f
        .filter(|f| f.file.thread == thread.id)
        .ok_or_else(|| not_found("file"))?;
    let data = pieces::read_out(app, &space, &thread.id, &f.pieces).await;
    let data = data
        .map_err(|e| {
            eprintln!("a file of {}: {e}", thread.id);
            SpaceError::Unavailable("Ether cannot read this file now".into())
        })?
        .ok_or_else(|| not_found("file"))?;
    let framed = headers.get("sec-fetch-dest").is_some_and(|d| d == "iframe");
    let scripts = q.scripts.is_some() && framed;
    Ok(answer(&f.file, data, q.download.is_some(), scripts))
}

/// The parts of the policy that each answer has: no origin of Ether, no
/// program, no network, no form, and only Ether may show it in a frame.
const CLOSED: &str = "default-src 'none'; style-src 'unsafe-inline'; img-src data:; font-src data:; \
     base-uri 'none'; form-action 'none'; frame-ancestors 'self'; webrtc 'block'; ";

/// The content security policy of a file. `sandbox` with no
/// `allow-same-origin` takes away the origin, so no cookie, no storage and no
/// call to the API.
///
/// Only a page gets to run its own scripts, only after the person chose it,
/// and only in the frame of the web app: there the policy of the app stops a
/// page that goes to another address (`frame-src`). It is a choice because
/// browsers have no rule yet that stops WebRTC (they do not know `webrtc`
/// here): a script can send what is in its page that way.
fn policy(kind: FileKind, scripts: bool) -> String {
    match (kind, scripts) {
        (FileKind::Html, true) => {
            format!("{CLOSED}script-src 'unsafe-inline'; media-src data:; sandbox allow-scripts")
        }
        _ => format!("{CLOSED}sandbox"),
    }
}

/// What `filename*` keeps as it is (RFC 8187).
const KEEP: &AsciiSet = &NON_ALPHANUMERIC.remove(b'-').remove(b'.').remove(b'_');

fn disposition(name: &str, inline: bool) -> String {
    let plain: String = name
        .chars()
        .map(|c| match c {
            '"' | '\\' | '%' => '_',
            c if c.is_ascii_graphic() || c == ' ' => c,
            _ => '_',
        })
        .collect();
    format!(
        "{}; filename=\"{plain}\"; filename*=UTF-8''{}",
        if inline { "inline" } else { "attachment" },
        utf8_percent_encode(name, KEEP)
    )
}

fn answer(f: &ThreadFile, data: Vec<u8>, download: bool, scripts: bool) -> Response {
    let shown = matches!(f.kind, FileKind::Image | FileKind::Svg | FileKind::Html);
    // Of a record that another version of Ether wrote, only what this one
    // finds in the bytes counts.
    let (kind, content_type) = kind_of(&f.name, &data);
    let inline = shown && kind == f.kind && !download;
    let mut res = Response::new(Body::from(data));
    let h = res.headers_mut();
    let mut set = |k: header::HeaderName, v: &str| {
        // Names have only visible characters here; see `disposition`.
        if let Ok(v) = HeaderValue::from_str(v) {
            h.insert(k, v);
        }
    };
    set(header::CONTENT_TYPE, content_type);
    set(
        header::CONTENT_DISPOSITION,
        &disposition(&clean_name(&f.name), inline),
    );
    set(header::CONTENT_SECURITY_POLICY, &policy(kind, scripts));
    set(header::X_CONTENT_TYPE_OPTIONS, "nosniff");
    // Each open asks again: the person may have lost the thread.
    set(header::CACHE_CONTROL, "no-store");
    set(header::VARY, "cookie, sec-fetch-dest");
    set(header::REFERRER_POLICY, "no-referrer");
    set(header::X_DNS_PREFETCH_CONTROL, "off");
    set(
        header::HeaderName::from_static("cross-origin-resource-policy"),
        "same-origin",
    );
    res
}

#[cfg(test)]
mod tests {
    use super::*;

    fn head(name: &str, data: &[u8], download: bool, scripts: bool) -> (String, String, String) {
        let (kind, content_type) = kind_of(name, data);
        let f = ThreadFile {
            id: "sf_1".into(),
            thread: "th_1".into(),
            run: "r_1".into(),
            worker: "Rook".into(),
            name: name.into(),
            version: 1,
            kind,
            content_type: content_type.into(),
            size: data.len() as u64,
            sha256: String::new(),
            created: 0,
        };
        let r = answer(&f, data.to_vec(), download, scripts);
        let get = |k: &str| r.headers()[k].to_str().unwrap().to_string();
        assert_eq!(get("x-content-type-options"), "nosniff");
        assert_eq!(get("cache-control"), "no-store");
        assert!(!get("content-security-policy").contains("allow-same-origin"));
        assert!(get("content-security-policy").starts_with("default-src 'none'"));
        (
            get("content-type"),
            get("content-disposition"),
            get("content-security-policy"),
        )
    }

    #[test]
    fn a_page_runs_its_scripts_only_by_choice() {
        let (t, d, csp) = head("a.html", b"<p>", false, true);
        assert_eq!(t, "text/html; charset=utf-8");
        assert!(d.starts_with("inline; "), "{d}");
        assert!(csp.ends_with("sandbox allow-scripts"), "{csp}");
        let (_, _, csp) = head("a.html", b"<p>", false, false);
        assert!(csp.ends_with("; sandbox"), "{csp}");
        assert!(!csp.contains("script-src"), "{csp}");
        // A drawing never runs them.
        let (_, d, csp) = head("a.svg", b"<svg/>", false, true);
        assert!(d.starts_with("inline; ") && csp.ends_with("; sandbox"));
    }

    #[test]
    fn everything_else_is_a_download() {
        for (name, data) in [
            ("a.md", b"# a".as_slice()),
            ("a.json", b"{}"),
            ("a.txt", b"a"),
            ("a.pdf", b"%PDF-1.7"),
            ("a.zip", b"PK\x03\x04\xff\x00"),
        ] {
            let (_, d, csp) = head(name, data, false, true);
            assert!(d.starts_with("attachment; "), "{name}: {d}");
            assert!(csp.ends_with("; sandbox"), "{name}: {csp}");
        }
        let (_, d, _) = head("a.html", b"<p>", true, true);
        assert!(d.starts_with("attachment; "), "{d}");
        let d = disposition("Ü %b.txt", false);
        assert_eq!(
            d,
            "attachment; filename=\"_ _b.txt\"; filename*=UTF-8''%C3%9C%20%25b.txt"
        );
    }

    #[test]
    fn a_kind_of_a_later_version_is_only_for_download() {
        let k: FileKind = serde_json::from_str("\"movie\"").unwrap();
        assert_eq!(k, FileKind::Other);
    }
}
