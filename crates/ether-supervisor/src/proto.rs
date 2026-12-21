//! The messages between the supervisor and the app: JSON lines, each with
//! the protocol version (`"v": 1`).
//!
//! Changes are additive only: new operations and new optional fields. An
//! unknown operation gets the answer `{"ok": false, "error": "unknown"}` and
//! nothing breaks. Both sides list their operations in `hello`.
//!
//! The app never sends a path, a command line or a setting to apply: it
//! names versions and addresses. An `offer` line is followed by exactly
//! `size` bytes of the archive.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// The protocol version of this build.
pub const PROTOCOL: u32 = 1;

/// The operations of protocol 1 that this supervisor serves.
pub const OPS: &[&str] = &[
    "hello", "status", "offer", "switch", "ready", "listen", "repair", "rollback",
];

/// The operations that the supervisor may send to the app on its session.
pub const APP_OPS: &[&str] = &["stop"];

/// The largest archive that an `offer` may carry.
pub const MAX_ARCHIVE: u64 = 512 * 1024 * 1024;

/// A request to the supervisor.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Request {
    /// Opens the app's session: the connection stays open, and the
    /// supervisor sends `stop` on it when the app should stop.
    Hello {
        #[serde(default)]
        version: String,
        #[serde(default)]
        ops: Vec<String>,
    },
    Status,
    /// A release that the app downloaded: the manifest bytes (base64) and
    /// its signature; `size` bytes of the archive follow the line.
    Offer {
        manifest: String,
        sig: String,
        size: u64,
    },
    /// Switch to a version that is in place (after an `offer`).
    Switch {
        version: String,
    },
    /// The app serves (`serving`) or is warm (`warm`, for the switch with no
    /// downtime, later).
    Ready {
        state: String,
    },
    /// Listening sockets for these addresses (`IP:port`), in order.
    Listen {
        addresses: Vec<String>,
    },
    /// Set the service settings again (no input: they are built in).
    Repair,
    /// Go back to the previous version.
    Rollback,
}

/// A line with an operation that this build does not know, or that does not
/// parse.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Bad {
    Unknown(String),
    Malformed(String),
}

/// Parses one request line.
pub fn parse(line: &str) -> Result<Request, Bad> {
    let v: Value =
        serde_json::from_str(line).map_err(|e| Bad::Malformed(format!("not JSON: {e}")))?;
    let op = v
        .get("op")
        .and_then(Value::as_str)
        .ok_or_else(|| Bad::Malformed("no op".into()))?
        .to_string();
    if !OPS.contains(&op.as_str()) {
        return Err(Bad::Unknown(op));
    }
    serde_json::from_value(v).map_err(|e| Bad::Malformed(format!("{op}: {e}")))
}

/// A request as a line (without the newline).
pub fn line(r: &Request) -> String {
    let mut v = serde_json::to_value(r).expect("a request serializes");
    v["v"] = json!(PROTOCOL);
    v.to_string()
}

/// A good answer with these fields.
pub fn ok(mut fields: Value) -> Value {
    if !fields.is_object() {
        fields = json!({});
    }
    fields["v"] = json!(PROTOCOL);
    fields["ok"] = json!(true);
    fields
}

/// An answer with an error.
pub fn err(e: impl Into<String>) -> Value {
    json!({"v": PROTOCOL, "ok": false, "error": e.into()})
}

/// The answer to an unknown operation.
pub fn unknown(op: &str) -> Value {
    json!({"v": PROTOCOL, "ok": false, "error": "unknown", "op": op})
}

/// The error of an answer, if it has one.
pub fn answer_error(a: &Value) -> Option<String> {
    if a.get("ok").and_then(Value::as_bool) == Some(true) {
        return None;
    }
    Some(
        a.get("error")
            .and_then(Value::as_str)
            .unwrap_or("the supervisor gave no answer")
            .to_string(),
    )
}

/// What the supervisor says about itself and its versions.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Status {
    /// The version in `current.json`.
    pub current: Option<String>,
    /// The version kept for a rollback.
    pub previous: Option<String>,
    /// The version of the app that runs now.
    pub running: Option<String>,
    /// Versions in `versions/`.
    pub versions: Vec<String>,
    /// Versions that did not start, newest last.
    pub failed: Vec<String>,
    /// The public keys (base64) that the supervisor trusts.
    pub keys: Vec<String>,
    /// The supervisor's own version.
    pub supervisor: String,
    /// What the last repair changed, in words.
    #[serde(default)]
    pub repaired: Vec<String>,
    /// The last error of a switch, if any.
    #[serde(default)]
    pub error: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_round_trips_with_the_version() {
        let r = Request::Switch {
            version: "0.3.0".into(),
        };
        let l = line(&r);
        let v: Value = serde_json::from_str(&l).unwrap();
        assert_eq!(v["v"], 1);
        assert_eq!(v["op"], "switch");
        assert_eq!(parse(&l).unwrap(), r);
        assert_eq!(
            parse(r#"{"v":1,"op":"listen","addresses":["127.0.0.1:0"]}"#).unwrap(),
            Request::Listen {
                addresses: vec!["127.0.0.1:0".into()]
            }
        );
    }

    #[test]
    fn an_unknown_operation_gets_a_clear_answer() {
        assert_eq!(
            parse(r#"{"v":1,"op":"fly"}"#),
            Err(Bad::Unknown("fly".into()))
        );
        let a = unknown("fly");
        assert_eq!(a["error"], "unknown");
        assert_eq!(answer_error(&a).as_deref(), Some("unknown"));
        assert!(matches!(parse("{"), Err(Bad::Malformed(_))));
        assert!(matches!(
            parse(r#"{"v":1,"op":"switch"}"#),
            Err(Bad::Malformed(_))
        ));
        // A new optional field from a newer app is fine.
        assert_eq!(
            parse(r#"{"v":1,"op":"status","later":true}"#).unwrap(),
            Request::Status
        );
    }
}
