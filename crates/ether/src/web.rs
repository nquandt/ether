//! The web client's files: the built app from `web/dist`.
//!
//! The browser keeps the app shell in a service worker, so it opens when no
//! node is on. For that, the files that name a build (`index.html`, `sw.js`,
//! the manifest and `version.json`) are never kept by the HTTP cache
//! (`no-store`) and carry no `Last-Modified` or `ETag`, and the hashed files
//! under `/assets/` are cached for good, because a new build gives them new
//! names.
//!
//! Why `no-store` and no validators: a proxy in front of the node (Cloudflare)
//! drops the `ETag`, so the browser checks its copy only by `Last-Modified`.
//! An update or a rollback can put a file in place whose time is not later
//! than the copy the browser has; the node then answers 304 and the browser
//! keeps the old page. These files are small, so they are sent in full.

use std::path::Path;

use axum::extract::Request;
use axum::http::HeaderValue;
use axum::http::header::{
    CACHE_CONTROL, CONTENT_SECURITY_POLICY, CONTENT_TYPE, ETAG, IF_MODIFIED_SINCE, IF_NONE_MATCH,
    LAST_MODIFIED, REFERRER_POLICY, X_CONTENT_TYPE_OPTIONS, X_FRAME_OPTIONS,
};
use axum::middleware::Next;
use axum::response::Response;
use tower_http::services::{ServeDir, ServeFile};

/// Serves the files of `dir`; a path with no file gets `index.html`, so the
/// client's own routes work on a reload (with 200, not 404).
pub fn service(dir: &Path) -> axum::Router {
    let files = ServeDir::new(dir).fallback(ServeFile::new(dir.join("index.html")));
    axum::Router::new()
        .fallback_service(files)
        .layer(axum::middleware::from_fn(headers))
}

async fn headers(mut req: Request, next: Next) -> Response {
    let path = req.uri().path().to_owned();
    if !is_asset(&path) {
        // No conditional answer (304) for the files that name a build.
        req.headers_mut().remove(IF_MODIFIED_SINCE);
        req.headers_mut().remove(IF_NONE_MATCH);
    }
    let mut res = next.run(req).await;
    let html = res
        .headers()
        .get(CONTENT_TYPE)
        .is_some_and(|v| v.as_bytes().starts_with(b"text/html"));
    if let Some(ct) = content_type(&path)
        && !html
    {
        res.headers_mut()
            .insert(CONTENT_TYPE, HeaderValue::from_static(ct));
    }
    let cache = cache_control(&path, html);
    if cache == NO_STORE {
        res.headers_mut().remove(LAST_MODIFIED);
        res.headers_mut().remove(ETAG);
    }
    res.headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static(cache));
    // No other site shows the app in a frame, a page that a run saved cannot
    // take its frame to another site (see `crate::files`), and the browser takes each file
    // only as its content type.
    for (k, v) in [
        (
            CONTENT_SECURITY_POLICY,
            "script-src 'self'; object-src 'none'; base-uri 'self'; frame-src 'self'; frame-ancestors 'none'",
        ),
        (X_FRAME_OPTIONS, "DENY"),
        (X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (REFERRER_POLICY, "strict-origin-when-cross-origin"),
    ] {
        res.headers_mut().insert(k, HeaderValue::from_static(v));
    }
    res
}

const NO_STORE: &str = "no-store";

fn is_asset(path: &str) -> bool {
    path.starts_with("/assets/")
}

/// The content types that the file service may not know or may name in an
/// older way.
fn content_type(path: &str) -> Option<&'static str> {
    if path.ends_with(".webmanifest") {
        Some("application/manifest+json")
    } else if path.ends_with(".js") {
        Some("text/javascript; charset=utf-8")
    } else {
        None
    }
}

/// `no-store` for the HTML page, the worker and the other small files, so a
/// new build reaches the browser at once; a year for the hashed assets. A
/// path under `/assets/` that is not a file gets the HTML page, and that must
/// not be kept.
fn cache_control(path: &str, html: bool) -> &'static str {
    if is_asset(path) && !html {
        "public, max-age=31536000, immutable"
    } else {
        NO_STORE
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::StatusCode;
    use tower::ServiceExt;

    struct Got {
        status: StatusCode,
        content_type: String,
        cache: String,
        last_modified: String,
    }

    async fn get(dir: &Path, path: &str) -> Got {
        get_with(dir, path, None).await
    }

    async fn get_with(dir: &Path, path: &str, since: Option<&str>) -> Got {
        let mut req = Request::get(path);
        if let Some(s) = since {
            req = req.header(IF_MODIFIED_SINCE, s);
        }
        let res = service(dir)
            .oneshot(req.body(Body::empty()).unwrap())
            .await
            .unwrap();
        let h = |n| {
            res.headers()
                .get(n)
                .map(|v: &HeaderValue| v.to_str().unwrap().to_string())
                .unwrap_or_default()
        };
        Got {
            status: res.status(),
            content_type: h(CONTENT_TYPE),
            cache: h(CACHE_CONTROL),
            last_modified: h(LAST_MODIFIED),
        }
    }

    #[tokio::test]
    async fn no_other_site_shows_the_app_in_a_frame() {
        let tmp = tempfile::TempDir::new().unwrap();
        std::fs::write(tmp.path().join("index.html"), "<!doctype html>").unwrap();
        let res = service(tmp.path())
            .oneshot(Request::get("/").body(Body::empty()).unwrap())
            .await
            .unwrap();
        let h = |n| res.headers().get(n).unwrap().to_str().unwrap().to_string();
        assert!(h(CONTENT_SECURITY_POLICY).contains("frame-ancestors 'none'"));
        assert_eq!(h(X_FRAME_OPTIONS), "DENY");
        assert_eq!(h(X_CONTENT_TYPE_OPTIONS), "nosniff");
    }

    #[tokio::test]
    async fn shell_files_have_the_right_type_and_cache_rule() {
        let tmp = tempfile::TempDir::new().unwrap();
        let d = tmp.path();
        std::fs::write(d.join("index.html"), "<!doctype html>").unwrap();
        std::fs::write(d.join("sw.js"), "self.addEventListener('fetch', () => {});").unwrap();
        std::fs::write(d.join("manifest.webmanifest"), "{}").unwrap();
        std::fs::write(d.join("version.json"), r#"{"build":"b1"}"#).unwrap();
        std::fs::create_dir(d.join("assets")).unwrap();
        std::fs::write(d.join("assets").join("index-abc123.js"), "1").unwrap();

        let index = get(d, "/").await;
        assert_eq!(index.status, StatusCode::OK);
        assert!(index.content_type.starts_with("text/html"));
        assert_eq!(index.cache, "no-store");

        let route = get(d, "/threads/default/t1").await;
        assert_eq!(route.status, StatusCode::OK);
        assert!(route.content_type.starts_with("text/html"));
        assert_eq!(route.cache, "no-store");

        let sw = get(d, "/sw.js").await;
        assert_eq!(sw.content_type, "text/javascript; charset=utf-8");
        assert_eq!(sw.cache, "no-store");

        let manifest = get(d, "/manifest.webmanifest").await;
        assert_eq!(manifest.content_type, "application/manifest+json");
        assert_eq!(manifest.cache, "no-store");

        // The build id: never kept, or the app would not see a new build.
        let version = get(d, "/version.json").await;
        assert_eq!(version.status, StatusCode::OK);
        assert_eq!(version.content_type, "application/json");
        assert_eq!(version.cache, "no-store");

        let asset = get(d, "/assets/index-abc123.js").await;
        assert_eq!(asset.content_type, "text/javascript; charset=utf-8");
        assert_eq!(asset.cache, "public, max-age=31536000, immutable");

        // A missing asset falls back to the page; that answer is not kept.
        let missing = get(d, "/assets/gone-000.js").await;
        assert!(missing.content_type.starts_with("text/html"));
        assert_eq!(missing.cache, "no-store");
    }

    /// A browser that asks with the time of an older copy always gets the
    /// whole page: an update or a rollback can put a file in place whose time
    /// is not later than that copy, and a 304 would keep the old page.
    #[tokio::test]
    async fn the_page_never_answers_not_modified() {
        let tmp = tempfile::TempDir::new().unwrap();
        let d = tmp.path();
        std::fs::write(d.join("index.html"), "<!doctype html>").unwrap();
        std::fs::write(d.join("sw.js"), "1").unwrap();
        std::fs::create_dir(d.join("assets")).unwrap();
        std::fs::write(d.join("assets").join("index-abc123.js"), "1").unwrap();
        let later = "Fri, 01 Jan 2100 00:00:00 GMT";
        for path in ["/", "/settings", "/index.html", "/sw.js"] {
            let got = get_with(d, path, Some(later)).await;
            assert_eq!(got.status, StatusCode::OK, "{path}");
            assert_eq!(got.last_modified, "", "{path}");
            assert_eq!(got.cache, "no-store", "{path}");
        }
        // The hashed assets keep their validators: their names change.
        let asset = get_with(d, "/assets/index-abc123.js", Some(later)).await;
        assert_eq!(asset.status, StatusCode::NOT_MODIFIED);
    }
}
