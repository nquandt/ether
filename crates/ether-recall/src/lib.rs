//! What a person or a run may read now: the search over the spaces, the text of
//! a thread, and who a run is when it calls a tool.
//!
//! The search page, the tools of a run, the helpers and the gateway ask the
//! same functions, so none of them can show more than another one. Nothing here
//! starts, writes or remembers anything.

mod access;
mod search;

pub use access::{Actor, Caller, caller};
pub use search::{
    Filter, Hit, Part, Reach, RecallError, SearchResult, as_text, parse_kinds, parse_time,
    read_thread, read_thread_in, search, search_in,
};

use axum::http::StatusCode;
use ether_core::spaces::SpaceError;
use ether_data::tool_types::ToolResult;

/// Why a tool did not do it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum No {
    /// No such tool, or not for this run.
    Unknown,
    /// The run may not do it, or the input does not fit. The text says why.
    Refused(String),
    /// Ether cannot do it now.
    Error(String),
}

pub type Out<T> = Result<T, No>;

pub fn no(why: impl Into<String>) -> No {
    No::Refused(why.into())
}

impl From<SpaceError> for No {
    fn from(e: SpaceError) -> Self {
        match e {
            SpaceError::Refused(w) => No::Refused(w),
            SpaceError::Unavailable(w) => No::Error(w),
        }
    }
}

impl From<ether_http::Fail> for No {
    fn from(f: ether_http::Fail) -> Self {
        match f.parts() {
            (s, w) if s.is_server_error() => No::Error(w),
            (_, w) => No::Refused(w),
        }
    }
}

impl No {
    /// The status of the answer, what the record of the call says, and why.
    pub fn parts(self) -> (StatusCode, ToolResult, String) {
        match self {
            No::Unknown => (
                StatusCode::NOT_FOUND,
                ToolResult::Refused,
                "no such tool".into(),
            ),
            No::Refused(w) => (StatusCode::BAD_REQUEST, ToolResult::Refused, w),
            No::Error(w) => (StatusCode::SERVICE_UNAVAILABLE, ToolResult::Error, w),
        }
    }
}
