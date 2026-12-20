//! The web client's files: the built app from `web/dist`.
//!
//! The browser keeps the app shell in a service worker, so it opens when no
//! node is on. For that, `index.html` and `sw.js` are never cached by the
//! HTTP cache (`no-cache`: the browser asks again each time), and the hashed
//! files under `/assets/` are cached for good, because a new build gives
//! them new names. `version.json` (the build id that the running app checks
//! to find a new build) is `no-cache` too.

use std::path::Path;

use axum::extract::Request;
use axum::http::HeaderValue;
use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE};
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

async fn headers(req: Request, next: Next) -> Response {
    let path = req.uri().path().to_owned();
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
    res.headers_mut().insert(
        CACHE_CONTROL,
        HeaderValue::from_static(cache_control(&path, html)),
    );
    res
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

/// `no-cache` for the HTML page and the worker, so a new build reaches the
/// browser at once; a year for the hashed assets. A path under `/assets/` that
/// is not a file gets the HTML page, and that must not be kept.
fn cache_control(path: &str, html: bool) -> &'static str {
    if path.starts_with("/assets/") && !html {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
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
    }

    async fn get(dir: &Path, path: &str) -> Got {
        let res = service(dir)
            .oneshot(Request::get(path).body(Body::empty()).unwrap())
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
        }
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
        assert_eq!(index.cache, "no-cache");

        let route = get(d, "/threads/default/t1").await;
        assert_eq!(route.status, StatusCode::OK);
        assert!(route.content_type.starts_with("text/html"));
        assert_eq!(route.cache, "no-cache");

        let sw = get(d, "/sw.js").await;
        assert_eq!(sw.content_type, "text/javascript; charset=utf-8");
        assert_eq!(sw.cache, "no-cache");

        let manifest = get(d, "/manifest.webmanifest").await;
        assert_eq!(manifest.content_type, "application/manifest+json");
        assert_eq!(manifest.cache, "no-cache");

        // The build id: never kept, or the app would not see a new build.
        let version = get(d, "/version.json").await;
        assert_eq!(version.status, StatusCode::OK);
        assert_eq!(version.content_type, "application/json");
        assert_eq!(version.cache, "no-cache");

        let asset = get(d, "/assets/index-abc123.js").await;
        assert_eq!(asset.content_type, "text/javascript; charset=utf-8");
        assert_eq!(asset.cache, "public, max-age=31536000, immutable");

        // A missing asset falls back to the page; that answer is not kept.
        let missing = get(d, "/assets/gone-000.js").await;
        assert!(missing.content_type.starts_with("text/html"));
        assert_eq!(missing.cache, "no-cache");
    }
}
