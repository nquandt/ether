//! The session of a browser: its cookie, the name of its device, the sign-out.

use std::sync::Arc;

use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum_extra::extract::CookieJar;
use axum_extra::extract::cookie::{Cookie, SameSite};
use ether_api::setup::CLI_AGENT;
use ether_core::Core;
use ether_core::people::SESSION_COOKIE as COOKIE;
use ether_data::model::{Cmd, DEPLOYMENT};
use ether_data::types::Person;
use ether_data::util::sha256_hex;
use ether_http::{Fail, forbidden};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use crate::{People, S};

/// Why a removed person cannot sign in.
pub(crate) const REMOVED: &str =
    "an owner removed you from this Ether: ask an owner to let you back in";

/// Makes a session for a person and puts its cookie into the jar. `label`
/// names the device: see [`device_label`].
pub(crate) async fn new_session(
    app: &Core,
    person: &str,
    label: String,
    jar: CookieJar,
) -> Result<CookieJar, Fail> {
    if app
        .spaces
        .get::<Person>(DEPLOYMENT, person)
        .await?
        .is_some_and(|p| p.removed)
    {
        return Err(forbidden(REMOVED));
    }
    let token = app.new_session(person, label).await?;
    // The node decides when a session ends (30 days after its last use), so
    // the cookie lives as long as browsers allow.
    let c = Cookie::build((COOKIE, token))
        .path("/")
        .http_only(true)
        .secure(app.base_url.starts_with("https://"))
        .same_site(SameSite::Lax)
        .max_age(time_days(400));
    Ok(jar.add(c))
}

/// Removes the cookie of [`new_session`] in the browser. The browser finds it by
/// its name and its path, so both are the same here.
pub(crate) fn without_session(jar: CookieJar) -> CookieJar {
    jar.remove(Cookie::build(COOKIE).path("/"))
}

/// The device label of a request, from its `User-Agent` header.
pub(crate) fn label_of(headers: &HeaderMap) -> String {
    device_label(
        headers
            .get(axum::http::header::USER_AGENT)
            .and_then(|v| v.to_str().ok())
            .unwrap_or(""),
    )
}

fn time_days(d: i64) -> time::Duration {
    time::Duration::days(d)
}

#[utoipa::path(post, path = "/sign-out", tag = "setup", responses((status = 204)))]
pub(crate) async fn sign_out(
    State(app): S,
    jar: CookieJar,
) -> Result<(CookieJar, StatusCode), Fail> {
    if let Some(c) = jar.get(COOKIE) {
        let id = sha256_hex(c.value());
        app.spaces
            .write(
                DEPLOYMENT,
                Cmd::Delete {
                    kind: "session".into(),
                    id,
                },
            )
            .await?;
    }
    Ok((without_session(jar), StatusCode::NO_CONTENT))
}

/// A short name of a device from its user agent: "Chrome on Windows",
/// "Safari on iPhone". Unknown parts fall back to "A browser" and "a
/// device"; a client that is not a browser keeps its first word.
fn device_label(ua: &str) -> String {
    // The Ether CLI says `ether-cli/<version> (<host>)`: "CLI on <host>".
    if let Some(rest) = ua.strip_prefix(CLI_AGENT) {
        let host: String = rest
            .split_once('(')
            .and_then(|(_, h)| h.split_once(')'))
            .map(|(h, _)| h)
            .unwrap_or("")
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_'))
            .take(40)
            .collect();
        return if host.is_empty() {
            "CLI".into()
        } else {
            format!("CLI on {host}")
        };
    }
    let has = |s: &str| ua.contains(s);
    let os = if has("iPhone") {
        "iPhone"
    } else if has("iPad") {
        "iPad"
    } else if has("Android") {
        "Android"
    } else if has("Windows") {
        "Windows"
    } else if has("CrOS") {
        "ChromeOS"
    } else if has("Mac OS X") || has("Macintosh") {
        "Mac"
    } else if has("Linux") {
        "Linux"
    } else {
        ""
    };
    // The order matters: Edge and Opera also say Chrome, Chrome also says
    // Safari, and browsers on iOS say Safari with their own token.
    let browser = if has("Edg/") || has("EdgiOS") || has("EdgA/") {
        "Edge"
    } else if has("OPR/") || has("OPiOS") {
        "Opera"
    } else if has("Firefox/") || has("FxiOS") {
        "Firefox"
    } else if has("SamsungBrowser") {
        "Samsung Internet"
    } else if has("Chrome/") || has("CriOS") {
        "Chrome"
    } else if has("Safari/") {
        "Safari"
    } else {
        ""
    };
    match (browser, os) {
        ("", "") => {
            let first = ua.split(['/', ' ']).next().unwrap_or("").trim();
            if first.is_empty() || first == "Mozilla" {
                "A browser".into()
            } else {
                first.chars().take(40).collect()
            }
        }
        ("", os) => format!("A browser on {os}"),
        (b, "") => b.into(),
        (b, os) => format!("{b} on {os}"),
    }
}

pub(crate) fn routes() -> OpenApiRouter<Arc<People>> {
    OpenApiRouter::new().routes(routes!(sign_out))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_labels() {
        let cases = [
            (
                "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.0.0 Safari/537.36",
                "Chrome on Windows",
            ),
            (
                "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.0.0 Safari/537.36 Edg/140.0.0.0",
                "Edge on Windows",
            ),
            (
                "Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.0 Mobile/15E148 Safari/604.1",
                "Safari on iPhone",
            ),
            (
                "Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) CriOS/140.0 Mobile/15E148 Safari/604.1",
                "Chrome on iPhone",
            ),
            (
                "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.0 Safari/605.1.15",
                "Safari on Mac",
            ),
            (
                "Mozilla/5.0 (X11; Linux x86_64; rv:140.0) Gecko/20100101 Firefox/140.0",
                "Firefox on Linux",
            ),
            (
                "Mozilla/5.0 (Linux; Android 15; Pixel 9) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.0.0 Mobile Safari/537.36",
                "Chrome on Android",
            ),
            ("curl/8.9.1", "curl"),
            ("ether-cli/0.9.0 (build-box)", "CLI on build-box"),
            ("ether-cli/0.9.0 (Windows-PC <x>)", "CLI on Windows-PCx"),
            ("ether-cli/0.9.0", "CLI"),
            ("", "A browser"),
        ];
        for (ua, want) in cases {
            assert_eq!(device_label(ua), want, "{ua}");
        }
    }
}
