//! The errors and the results of the handlers.

use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use ether_api::setup::ApiError;
use ether_core::spaces::SpaceError;
use ether_data::types::Project;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::ToSchema;

/// The `Retry-After` of a 503, the same as in `ether`.
const RETRY_AFTER_SECS: u64 = 2;

/// The answer to a save with an old `version` (409 `changed`): the object
/// as it is now, so the form can show what changed.
#[derive(Serialize, Deserialize, ToSchema)]
pub struct ChangedError {
    /// `changed`.
    pub code: String,
    pub message: String,
    /// The current object, with its current `version`.
    #[schema(value_type = Object)]
    pub current: Value,
}

#[derive(Debug)]
pub struct Fail(StatusCode, String, String, Option<Value>);

impl Fail {
    pub fn new(status: StatusCode, code: &str, msg: impl Into<String>) -> Self {
        Fail(status, code.into(), msg.into(), None)
    }

    /// The status and the words, for a caller that is not HTTP (a tool).
    pub fn parts(self) -> (StatusCode, String) {
        (self.0, self.2)
    }

    /// The words, for a caller that shows only them.
    pub fn words(self) -> String {
        self.2
    }

    /// Whether this is the answer of [`changed`].
    pub fn is_changed(&self) -> bool {
        self.1 == "changed" && self.3.is_some()
    }
}

/// 409 `changed`, with the current object.
pub fn changed(current: Value) -> Fail {
    Fail(
        StatusCode::CONFLICT,
        "changed".into(),
        "This changed since you opened it.".into(),
        Some(current),
    )
}

pub fn bad(msg: impl Into<String>) -> Fail {
    Fail::new(StatusCode::BAD_REQUEST, "refused", msg)
}

pub fn not_found(what: &str) -> Fail {
    Fail::new(
        StatusCode::NOT_FOUND,
        "not_found",
        format!("no such {what}"),
    )
}

pub fn forbidden(msg: impl Into<String>) -> Fail {
    Fail::new(StatusCode::FORBIDDEN, "forbidden", msg)
}

/// The answer to a write in an archived project.
pub const ARCHIVED: &str =
    "this project is archived, so it is read-only: unarchive it to change it";

/// Refuses a write in an archived project (409, code `archived`).
pub fn writable(pr: &Project) -> Result<(), Fail> {
    if pr.archived.is_some() {
        return Err(Fail::new(StatusCode::CONFLICT, "archived", ARCHIVED));
    }
    Ok(())
}

impl From<SpaceError> for Fail {
    fn from(e: SpaceError) -> Self {
        match e {
            SpaceError::Refused(w) => bad(w),
            SpaceError::Unavailable(w) => {
                Fail::new(StatusCode::SERVICE_UNAVAILABLE, "unavailable", w)
            }
        }
    }
}

impl IntoResponse for Fail {
    fn into_response(self) -> Response {
        let retry = (self.0 == StatusCode::SERVICE_UNAVAILABLE).then(|| {
            [(
                axum::http::header::RETRY_AFTER,
                RETRY_AFTER_SECS.to_string(),
            )]
        });
        if let Some(current) = self.3 {
            return (
                self.0,
                Json(ChangedError {
                    code: self.1,
                    message: self.2,
                    current,
                }),
            )
                .into_response();
        }
        (
            self.0,
            retry,
            Json(ApiError {
                code: self.1,
                message: self.2,
            }),
        )
            .into_response()
    }
}

pub type R<T> = Result<Json<T>, Fail>;
