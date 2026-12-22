//! Releases: the signed release manifest, its keys, and the archive names
//! live in the shared crate `ether-release` (the supervisor uses it too);
//! this module adds what only the CLI needs.

pub use ether_release::*;

/// The time now in RFC 3339 (UTC, seconds).
pub fn now_rfc3339() -> String {
    let t = time::OffsetDateTime::now_utc()
        .replace_nanosecond(0)
        .expect("0 is valid");
    t.format(&time::format_description::well_known::Rfc3339)
        .expect("RFC 3339 formats")
}
