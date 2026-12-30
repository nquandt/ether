//! What passes between a sandbox and a feed, for both kinds of feeds.

/// The request headers that go out: what a read needs, so that nothing else
/// that a sandbox sends can be a credential.
pub(crate) const SENT: [&str; 10] = [
    "accept",
    "accept-encoding",
    "accept-language",
    "user-agent",
    "range",
    "if-range",
    "if-none-match",
    "if-modified-since",
    "x-nuget-client-version",
    "x-nuget-session-id",
];

/// The response headers that go to the sandbox: no session cookie, no
/// challenge (Azure sends one with a 200 too), nothing about the identity.
pub(crate) const BACK: [&str; 12] = [
    "content-type",
    "content-encoding",
    "content-disposition",
    "content-range",
    "accept-ranges",
    "cache-control",
    "expires",
    "etag",
    "last-modified",
    "vary",
    "retry-after",
    "location",
];
