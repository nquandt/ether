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
    /// 404: the sandbox (or the group) does not exist. `code` is the
    /// service's error code (`SandboxNotFound`), if it sent one.
    #[error("ACA sandbox group: not found: {what} (404{detail})")]
    NotFound {
        what: String,
        code: String,
        detail: String,
    },
    /// 400: the service refused the request as malformed. The service's
    /// reason is in `error.details`, which `detail` keeps.
    #[error("ACA sandbox group: bad request: {what} (400{detail})")]
    BadRequest {
        what: String,
        code: String,
        detail: String,
    },
    /// 409: the sandbox is in the wrong state for the call. Seen on the
    /// service: `SandboxNotRunning` (stop, exec or a file call on a sandbox
    /// that is not running) and `InvalidSandboxState` (resume of a sandbox
    /// that is not stopped).
    #[error("ACA sandbox group: conflict: {what} (409{detail})")]
    Conflict {
        what: String,
        code: String,
        detail: String,
    },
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

    /// The service's error code of a 400, 404 or 409 (such as
    /// `SandboxNotRunning`), if it sent one.
    pub fn code(&self) -> Option<&str> {
        match self {
            AcaError::NotFound { code, .. }
            | AcaError::BadRequest { code, .. }
            | AcaError::Conflict { code, .. } => Some(code.as_str()).filter(|c| !c.is_empty()),
            _ => None,
        }
    }

    /// A 409 because the sandbox is not running (it is stopped, or still
    /// starting): a stop of a stopped sandbox, an exec or a keepalive on one.
    pub fn is_not_running(&self) -> bool {
        matches!(self, AcaError::Conflict { .. }) && self.code() == Some(CODE_NOT_RUNNING)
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

    /// The error for a status, the body of the answer and its
    /// `WWW-Authenticate` header (read only on a 401 with no body).
    pub(crate) fn from_status(
        what: &str,
        status: u16,
        retry_after: Option<Duration>,
        www_authenticate: Option<&str>,
        body: &[u8],
    ) -> Self {
        let what = what.to_string();
        let code = error_code(body);
        let mut detail = detail(body);
        if status == 401 && detail.is_empty() {
            detail = www_authenticate.map(auth_detail).unwrap_or_default();
        }
        match status {
            400 => AcaError::BadRequest { what, code, detail },
            401 => AcaError::Unauthorized { detail },
            403 => AcaError::Forbidden { detail },
            404 => AcaError::NotFound { what, code, detail },
            409 => AcaError::Conflict { what, code, detail },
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

/// The code of a 409 on a sandbox that is not running.
const CODE_NOT_RUNNING: &str = "SandboxNotRunning";

/// The longest error message kept from an answer.
const MAX_DETAIL: usize = 300;

fn error_object(body: &[u8]) -> Option<serde_json::Value> {
    let v = serde_json::from_slice::<serde_json::Value>(body).ok()?;
    Some(if v["error"].is_object() {
        v["error"].clone()
    } else {
        v
    })
}

fn first_line(v: &serde_json::Value) -> &str {
    v.as_str()
        .unwrap_or_default()
        .lines()
        .next()
        .unwrap_or_default()
        .trim()
}

fn error_code(body: &[u8]) -> String {
    error_object(body)
        .and_then(|e| e["code"].as_str().map(str::to_string))
        .unwrap_or_default()
}

fn cap(mut s: String) -> String {
    if s.chars().count() > MAX_DETAIL {
        s = s.chars().take(MAX_DETAIL).collect::<String>() + "...";
    }
    s
}

/// `": <code>: <first line of the message> (<first line of each detail>)"`
/// of an error answer in the documented shape (`{"error": {"code",
/// "message", "details": [{"message"}]}}`), else empty. The service puts the
/// useful reason of a 400 in `details` ("'resources' is required ...").
/// Never the whole body; at most 300 characters.
pub(crate) fn detail(body: &[u8]) -> String {
    let Some(e) = error_object(body) else {
        return String::new();
    };
    let code = e["code"].as_str().unwrap_or_default();
    let message = first_line(&e["message"]);
    let mut s = match (code.is_empty(), message.is_empty()) {
        (true, true) => return String::new(),
        (false, true) => code.to_string(),
        (true, false) => message.to_string(),
        (false, false) => format!("{code}: {message}"),
    };
    let reasons: Vec<&str> = e["details"]
        .as_array()
        .map(|d| {
            d.iter()
                .map(|x| first_line(&x["message"]))
                .filter(|m| !m.is_empty() && *m != message)
                .collect()
        })
        .unwrap_or_default();
    if !reasons.is_empty() {
        s = format!("{s} ({})", reasons.join("; "));
    }
    format!(": {}", cap(s))
}

/// The `error_description` of a `WWW-Authenticate` header (the service
/// sends a 401 with no body and says why there). Only that part: the
/// header's `authorization_uri` names the tenant.
fn auth_detail(h: &str) -> String {
    let Some(i) = h.find("error_description=\"") else {
        return String::new();
    };
    let rest = &h[i + "error_description=\"".len()..];
    let d = rest.split('"').next().unwrap_or_default().trim();
    if d.is_empty() {
        String::new()
    } else {
        format!(": {}", cap(d.to_string()))
    }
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
        assert_eq!(
            detail(
                br#"{"error":{"code":"InvalidRequest","message":"The request is invalid or malformed.","details":[{"code":"InvalidRequest","message":"'resources' is required when creating a sandbox from a disk image, pod, or artifact version","target":"Resources"}]}}"#
            ),
            ": InvalidRequest: The request is invalid or malformed. ('resources' is required when creating a sandbox from a disk image, pod, or artifact version)"
        );
        assert_eq!(detail(b"<html>oops</html>"), "");
        assert_eq!(detail(br#"{"error":{}}"#), "");
        let long = format!(r#"{{"error":{{"message":"{}"}}}}"#, "a".repeat(1000));
        assert_eq!(detail(long.as_bytes()).len(), 2 + MAX_DETAIL + 3);
    }

    #[test]
    fn forbidden_names_the_role_and_unauthorized_the_scope() {
        let e = AcaError::from_status("create a sandbox", 403, None, None, b"");
        assert!(e.to_string().contains(DATA_OWNER_ROLE), "{e}");
        let e = AcaError::from_status("create a sandbox", 401, None, None, b"");
        assert!(e.to_string().contains(DATA_PLANE_SCOPE), "{e}");
        let e = AcaError::from_status("x", 429, Some(Duration::from_secs(7)), None, b"");
        assert!(e.to_string().contains("retry after 7 s"), "{e}");
        assert!(e.is_transient());
        assert!(!AcaError::from_status("x", 409, None, None, b"").is_transient());
    }

    #[test]
    fn a_401_with_no_body_says_why_from_the_header_and_never_the_tenant() {
        let h = r#"Bearer authorization_uri="https://login.example/tenant-x", error="invalid_token", error_description="The audience '(null)' is invalid""#;
        let e = AcaError::from_status("list sandboxes", 401, None, Some(h), b"");
        let s = e.to_string();
        assert!(s.contains("(401: The audience '(null)' is invalid)"), "{s}");
        assert!(!s.contains("tenant-x"), "{s}");
        // A body wins over the header.
        let e = AcaError::from_status(
            "x",
            401,
            None,
            Some(h),
            br#"{"error":{"code":"InvalidToken","message":"no"}}"#,
        );
        assert!(e.to_string().contains("(401: InvalidToken: no)"), "{e}");
    }

    #[test]
    fn a_409_keeps_the_service_code() {
        let e = AcaError::from_status(
            "stop a sandbox",
            409,
            None,
            None,
            br#"{"error":{"code":"SandboxNotRunning","message":"Sandbox 'x' is not in Running state"}}"#,
        );
        assert_eq!(e.code(), Some("SandboxNotRunning"));
        assert!(e.is_not_running());
        let e = AcaError::from_status(
            "resume a sandbox",
            409,
            None,
            None,
            br#"{"error":{"code":"InvalidSandboxState","message":"Sandbox must be in Stopped state to resume."}}"#,
        );
        assert_eq!(e.code(), Some("InvalidSandboxState"));
        assert!(!e.is_not_running());
        assert_eq!(
            AcaError::from_status("x", 500, None, None, b"").code(),
            None
        );
    }
}
