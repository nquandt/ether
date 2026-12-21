use std::time::Duration;

use crate::{DATA_OWNER_ROLE, DATA_PLANE_SCOPE};

/// An error of a data-plane call. None carries a token or a request body.
#[derive(Debug, thiserror::Error)]
pub enum AcaError {
    /// 401: the token was refused.
    #[error(
        "ACA sandbox group: the token was refused (401{detail}); the data plane wants a Microsoft Entra token for {}",
        DATA_PLANE_SCOPE
    )]
    Unauthorized { detail: String },
    /// 403: the caller lacks the data-plane role.
    #[error(
        "ACA sandbox group: access denied (403{detail}); the caller needs the role \"{}\" on the sandbox group (a new role assignment can take a few minutes to apply)",
        DATA_OWNER_ROLE
    )]
    Forbidden { detail: String },
    /// 404: the sandbox (or the group) does not exist.
    #[error("ACA sandbox group: not found: {what} (404{detail})")]
    NotFound { what: String, detail: String },
    /// 400: the service refused the request as malformed.
    #[error("ACA sandbox group: bad request: {what} (400{detail})")]
    BadRequest { what: String, detail: String },
    /// 409: a conflict, such as an operation on a sandbox that is busy.
    #[error("ACA sandbox group: conflict: {what} (409{detail})")]
    Conflict { what: String, detail: String },
    /// 429: too many calls. `retry_after` is the service's `Retry-After`, if
    /// it sent one in seconds.
    #[error("ACA sandbox group: rate limited: {what} (429{detail}){}", wait_words(.retry_after))]
    RateLimited {
        what: String,
        retry_after: Option<Duration>,
        detail: String,
    },
    /// Any other status.
    #[error("ACA sandbox group: {what}: HTTP {status}{detail}")]
    Status {
        what: String,
        status: u16,
        detail: String,
    },
    /// No answer: the connection failed or timed out.
    #[error("ACA sandbox group: {what}: no answer: {reason}")]
    Transport { what: String, reason: String },
    /// No token: the token source failed.
    #[error("ACA sandbox group: no token: {0}")]
    Token(String),
    /// The answer did not have the documented shape.
    #[error("ACA sandbox group: {what}: unexpected answer: {reason}")]
    Decode { what: String, reason: String },
    /// The service answered, but said the operation failed (a file write
    /// with `success: false`, a keepalive with a nonzero exit code).
    #[error("ACA sandbox group: {what}: {reason}")]
    Failed { what: String, reason: String },
    /// A bad argument, refused before any call.
    #[error("ACA sandbox group: {0}")]
    Invalid(String),
}

impl AcaError {
    /// The sandbox or group does not exist (a delete of a gone sandbox).
    pub fn is_not_found(&self) -> bool {
        matches!(self, AcaError::NotFound { .. })
    }

    /// A status that may pass if the same read is sent again.
    pub(crate) fn is_transient(&self) -> bool {
        match self {
            AcaError::RateLimited { .. } | AcaError::Transport { .. } => true,
            AcaError::Status { status, .. } => matches!(status, 500 | 502 | 503 | 504),
            _ => false,
        }
    }

    /// The wait the service asked for, if any.
    pub(crate) fn retry_after(&self) -> Option<Duration> {
        match self {
            AcaError::RateLimited { retry_after, .. } => *retry_after,
            _ => None,
        }
    }

    /// The error for a status and the body of the answer.
    pub(crate) fn from_status(
        what: &str,
        status: u16,
        retry_after: Option<Duration>,
        body: &[u8],
    ) -> Self {
        let what = what.to_string();
        let detail = detail(body);
        match status {
            400 => AcaError::BadRequest { what, detail },
            401 => AcaError::Unauthorized { detail },
            403 => AcaError::Forbidden { detail },
            404 => AcaError::NotFound { what, detail },
            409 => AcaError::Conflict { what, detail },
            429 => AcaError::RateLimited {
                what,
                retry_after,
                detail,
            },
            _ => AcaError::Status {
                what,
                status,
                detail,
            },
        }
    }
}

fn wait_words(d: &Option<Duration>) -> String {
    match d {
        Some(d) => format!("; retry after {} s", d.as_secs()),
        None => String::new(),
    }
}

/// The longest error message kept from an answer.
const MAX_DETAIL: usize = 300;

/// `": <code>: <first line of the message>"` of an error answer in the
/// documented shape (`{"error": {"code", "message"}}`), else empty. Never
/// the whole body.
pub(crate) fn detail(body: &[u8]) -> String {
    let Ok(v) = serde_json::from_slice::<serde_json::Value>(body) else {
        return String::new();
    };
    let e = if v["error"].is_object() {
        &v["error"]
    } else {
        &v
    };
    let code = e["code"].as_str().unwrap_or_default();
    let message = e["message"]
        .as_str()
        .unwrap_or_default()
        .lines()
        .next()
        .unwrap_or_default();
    let mut s = match (code.is_empty(), message.is_empty()) {
        (true, true) => return String::new(),
        (false, true) => code.to_string(),
        (true, false) => message.to_string(),
        (false, false) => format!("{code}: {message}"),
    };
    if s.chars().count() > MAX_DETAIL {
        s = s.chars().take(MAX_DETAIL).collect::<String>() + "...";
    }
    format!(": {s}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn details_keep_the_code_and_the_first_line() {
        assert_eq!(
            detail(br#"{"error":{"code":"SandboxNotFound","message":"No sandbox.\nTrace: x"}}"#),
            ": SandboxNotFound: No sandbox."
        );
        assert_eq!(detail(b"<html>oops</html>"), "");
        assert_eq!(detail(br#"{"error":{}}"#), "");
        let long = format!(r#"{{"error":{{"message":"{}"}}}}"#, "a".repeat(1000));
        assert_eq!(detail(long.as_bytes()).len(), 2 + MAX_DETAIL + 3);
    }

    #[test]
    fn forbidden_names_the_role_and_unauthorized_the_scope() {
        let e = AcaError::from_status("create a sandbox", 403, None, b"");
        assert!(e.to_string().contains(DATA_OWNER_ROLE), "{e}");
        let e = AcaError::from_status("create a sandbox", 401, None, b"");
        assert!(e.to_string().contains(DATA_PLANE_SCOPE), "{e}");
        let e = AcaError::from_status("x", 429, Some(Duration::from_secs(7)), b"");
        assert!(e.to_string().contains("retry after 7 s"), "{e}");
        assert!(e.is_transient());
        assert!(!AcaError::from_status("x", 409, None, b"").is_transient());
    }
}
