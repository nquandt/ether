//! Public GitHub for every sandbox, to read: what a call may be, and how
//! the egress gateway answers it ([`crate::egress_gw`]).
//!
//! **What.** Clone and fetch (`git-upload-pack`), the files of releases, raw
//! files and archives on `github.com`, `raw.githubusercontent.com` and
//! `codeload.github.com`, and `GET`/`HEAD` on
//! `api.github.com/repos/<owner>/<repo>`. Nothing that writes. A
//! deployment turns it off or limits it to owners and repositories
//! ([`PublicGithub`], `ETHER_EGRESS_GITHUB`).
//!
//! **No private repository opens.** GitHub decides what is public, so the
//! rule is about the credential: Git and files go out with none. A REST read
//! goes out with none too, or, when the run's own connection is a GitHub App,
//! with an installation token of that app made for the run's own repository
//! and only `metadata: read` ([`crate::github_app::public_token`]): it opens
//! no other private repository, and it raises GitHub's limit from 60 calls
//! an hour for each address to the app's own (5,000 or more). A person's
//! token, or the token that the run's own repository gets, is never used here.
//! What GitHub answers with 401 or 404 is one answer of ours
//! ([`not_found`]), so a private repository looks like one that does not
//! exist.
//!
//! **Redirects.** GitHub sends a release file to a signed URL on a storage
//! host ([`STORAGE`]). The node follows that one itself, with no credential,
//! so the sandbox cannot call the storage hosts (a signed URL of a private
//! file from elsewhere is no use in it). A redirect to a host that the
//! sandbox may call goes back to it, and the next call is checked like any
//! other. Any other target is refused.

use axum::body::Body;
use axum::extract::Request;
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use reqwest::Url;
use serde::{Deserialize, Serialize};

use crate::config::GitHosts;
use crate::egress_gw::{GITHUB, GITHUB_API, hop_by_hop};
use crate::git_route::Target;

/// Raw files: `/<owner>/<repo>/<ref>/<path>`.
pub const RAW: &str = "raw.githubusercontent.com";
/// Archives: `/<owner>/<repo>/<kind>/<ref>`.
pub const CODELOAD: &str = "codeload.github.com";
/// The ruled hosts that public read adds.
pub const FILE_HOSTS: [&str; 2] = [RAW, CODELOAD];
/// The public roots that a signature of a release file is checked against:
/// Sigstore's own and GitHub's. mise reads them for tools with a build
/// attestation (Python). Open for reads, as a feed is.
pub const SIGNING_HOSTS: [&str; 2] = ["tuf-repo-cdn.sigstore.dev", "tuf-repo.github.com"];
/// Where GitHub redirects to for the files of a release. Never open to a
/// sandbox: only the node goes there, after a redirect from GitHub.
pub const STORAGE: [&str; 2] = [
    "release-assets.githubusercontent.com",
    "objects.githubusercontent.com",
];
/// The redirects that the node follows for one call.
const MAX_HOPS: usize = 3;
/// What `github.com/<owner>/<repo>/` serves as files.
const FILE_PATHS: [&str; 5] = ["releases", "archive", "raw", "zipball", "tarball"];

/// Which public repositories the sandboxes may read: `on` (every one),
/// `off`, or a list of owners and repositories (`rust-lang,acme/app`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub enum PublicGithub {
    #[default]
    On,
    Off,
    /// `owner` or `owner/repo`, in lower case.
    Only(Vec<String>),
}

impl PublicGithub {
    pub fn parse(s: &str) -> Result<PublicGithub, String> {
        let mut items: Vec<String> = Vec::new();
        for i in s.split(',') {
            let i = i.trim().to_ascii_lowercase();
            if !i.is_empty() && !items.contains(&i) {
                items.push(i);
            }
        }
        match items.as_slice() {
            [] => return Ok(PublicGithub::Off),
            [one] if one == "on" => return Ok(PublicGithub::On),
            [one] if one == "off" || one == "none" => return Ok(PublicGithub::Off),
            _ => {}
        }
        for i in &items {
            let ok = match i.split_once('/') {
                Some((o, r)) => is_name(o) && is_name(r),
                None => is_name(i) && !["on", "off", "none"].contains(&i.as_str()),
            };
            if !ok {
                return Err(format!(
                    "{i:?} is not a GitHub owner or repository: give `on`, `off`, or a list such as rust-lang,acme/app"
                ));
            }
        }
        Ok(PublicGithub::Only(items))
    }

    pub fn is_on(&self) -> bool {
        *self != PublicGithub::Off
    }

    fn allows(&self, owner: &str, repo: &str) -> bool {
        match self {
            PublicGithub::On => true,
            PublicGithub::Off => false,
            PublicGithub::Only(list) => {
                let full = format!("{owner}/{repo}").to_ascii_lowercase();
                list.iter()
                    .any(|i| *i == full || i.eq_ignore_ascii_case(owner))
            }
        }
    }
}

impl std::fmt::Display for PublicGithub {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PublicGithub::On => f.write_str("on"),
            PublicGithub::Off => f.write_str("off"),
            PublicGithub::Only(l) => f.write_str(&l.join(",")),
        }
    }
}

impl From<PublicGithub> for String {
    fn from(p: PublicGithub) -> String {
        p.to_string()
    }
}

impl TryFrom<String> for PublicGithub {
    type Error = String;
    fn try_from(s: String) -> Result<Self, String> {
        PublicGithub::parse(&s)
    }
}

/// A name of an owner or a repository, as a path segment.
fn is_name(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 100
        && s != "."
        && s != ".."
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

/// What a public read is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Git(Target),
    Rest,
    File,
}

/// A read of a repository that is not the run's own.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PublicRead {
    pub owner: String,
    pub repo: String,
    pub kind: Kind,
}

impl PublicRead {
    pub fn full_name(&self) -> String {
        format!("{}/{}", self.owner, self.repo)
    }
}

/// Whether the path has a `.` or `..` segment once it is decoded, or what no
/// GitHub path has (a backslash, a control character).
fn odd_path(path: &str) -> bool {
    let b = path.as_bytes();
    let hex = |i: usize| b.get(i).and_then(|c| (*c as char).to_digit(16));
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let (Some(h), Some(l)) = (hex(i + 1), hex(i + 2)) else {
                return true;
            };
            out.push((h * 16 + l) as u8);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    out.iter().any(|c| *c == b'\\' || c.is_ascii_control())
        || out.split(|c| *c == b'/').any(|s| s == b"." || s == b"..")
}

/// What a call on a GitHub host reads, if a sandbox may make it on a
/// repository that is not its run's own. `Err` says why not; it depends
/// only on the call and the setting, never on what the repository is.
pub fn check(
    allow: &PublicGithub,
    host: &str,
    method: &Method,
    path: &str,
    query: Option<&str>,
) -> Result<PublicRead, String> {
    if odd_path(path) {
        return Err("the egress layer does not take this path".into());
    }
    let read = method == Method::GET || method == Method::HEAD;
    let mut segs = path.strip_prefix('/').unwrap_or(path).split('/');
    let api = host.eq_ignore_ascii_case(GITHUB_API);
    if api && segs.next() != Some("repos") {
        return Err(format!(
            "on {GITHUB_API} a run may read only /repos/<owner>/<repo>"
        ));
    }
    let owner = segs.next().unwrap_or_default();
    let repo = segs.next().unwrap_or_default();
    let repo = repo.strip_suffix(".git").unwrap_or(repo);
    if !is_name(owner) || !is_name(repo) {
        return Err(format!("{host}{path} names no GitHub repository"));
    }
    let rest: Vec<&str> = segs.collect();
    let tail = rest.join("/");
    let write = || {
        format!(
            "{owner}/{repo} is not the repository of this run: a run may read it if it is public, not write to it"
        )
    };
    let kind = if api {
        if !read {
            return Err(write());
        }
        Kind::Rest
    } else if host.eq_ignore_ascii_case(GITHUB) {
        match tail.as_str() {
            "git-receive-pack" => return Err(write()),
            "info/refs" if query == Some("service=git-receive-pack") => return Err(write()),
            "info/refs" if method == Method::GET && query == Some("service=git-upload-pack") => {
                Kind::Git(Target::RefsFetch)
            }
            "git-upload-pack" if method == Method::POST && query.unwrap_or_default().is_empty() => {
                Kind::Git(Target::Fetch)
            }
            _ if !read => return Err(write()),
            _ if FILE_PATHS.contains(rest.first().unwrap_or(&"")) => Kind::File,
            _ => {
                return Err(format!(
                    "on {GITHUB} a run may clone and fetch, and read releases, archives and raw files; not {path}"
                ));
            }
        }
    } else if !read {
        return Err(write());
    } else if rest.is_empty() {
        return Err(format!("{host}{path} names no file"));
    } else {
        Kind::File
    };
    if !allow.allows(owner, repo) {
        return Err(format!(
            "{owner}/{repo} is not the repository of this run, and this deployment does not open it (ETHER_EGRESS_GITHUB: {allow})"
        ));
    }
    Ok(PublicRead {
        owner: owner.into(),
        repo: repo.into(),
        kind,
    })
}

/// Where a redirect of GitHub goes.
#[derive(Debug, PartialEq, Eq)]
pub enum Next {
    /// The node follows it.
    Follow(Url),
    /// The sandbox gets it, and its next call is checked.
    Back,
    Refused,
}

/// What to do with a redirect to `to`, given in the answer to `from` (both as
/// the public URLs).
pub fn next(from: &Url, to: &str) -> Next {
    let Ok(u) = from.join(to) else {
        return Next::Refused;
    };
    if u.scheme() != "https"
        || u.port().is_some()
        || !u.username().is_empty()
        || u.password().is_some()
    {
        return Next::Refused;
    }
    let host = u.host_str().unwrap_or_default().to_string();
    if STORAGE.contains(&host.as_str()) {
        Next::Follow(u)
    } else if host == GITHUB_API
        && from.host_str() == Some(GITHUB_API)
        && u.path().starts_with("/repositories/")
    {
        // A repository that has moved: by its number, which no list names.
        Next::Follow(u)
    } else if host == GITHUB || host == GITHUB_API || FILE_HOSTS.contains(&host.as_str()) {
        Next::Back
    } else {
        Next::Refused
    }
}

/// The query without what carries a credential in it (`token` on raw files).
fn clean_query(q: &str) -> String {
    q.split('&')
        .filter(|p| {
            let k = p.split('=').next().unwrap_or_default().to_ascii_lowercase();
            !["token", "access_token", "client_id", "client_secret"].contains(&k.as_str())
                && !k.contains('%')
        })
        .collect::<Vec<_>>()
        .join("&")
}

/// GitHub's page links name a repository by its number
/// (`api.github.com/repositories/42/releases?page=2`): put the name back, so
/// that the next page is a call that the rule can check.
fn name_links(link: &str, full_name: &str) -> String {
    let mark = format!("https://{GITHUB_API}/repositories/");
    let mut out = String::new();
    let mut rest = link;
    while let Some((before, after)) = rest.split_once(&mark) {
        out.push_str(before);
        out.push_str(&format!("https://{GITHUB_API}/repos/{full_name}"));
        rest = after.trim_start_matches(|c: char| c.is_ascii_digit());
    }
    out.push_str(rest);
    out
}

/// The one answer for a repository or a file that is not there and for a
/// private one.
pub fn not_found(api: bool) -> Response {
    const WHY: &str = "Not Found: there is no such public repository or file";
    if api {
        (
            StatusCode::NOT_FOUND,
            axum::Json(serde_json::json!({"message": WHY})),
        )
            .into_response()
    } else {
        (StatusCode::NOT_FOUND, format!("egress: {WHY}\n")).into_response()
    }
}

/// The request headers that go out: what a read needs, so that nothing else
/// that a sandbox sends can be a credential.
const SENT: [&str; 9] = [
    "accept",
    "accept-encoding",
    "accept-language",
    "user-agent",
    "range",
    "if-range",
    "if-none-match",
    "if-modified-since",
    "x-github-api-version",
];

fn limited(r: &reqwest::Response) -> bool {
    let h = |n: &str| r.headers().get(n);
    matches!(r.status().as_u16(), 403 | 429)
        && (h("retry-after").is_some()
            || h("x-ratelimit-remaining").is_some_and(|v| v.as_bytes() == b"0"))
}

/// Reads a file or REST on GitHub. `http` follows no redirect. `token` is a
/// token that opens no private repository but the run's own, for REST only.
pub(crate) async fn read(
    http: &reqwest::Client,
    hosts: &GitHosts,
    host: &str,
    call: &PublicRead,
    req: Request,
    token: Option<String>,
) -> Response {
    let bad = |why: String| {
        crate::log_line(&format!("egress: {host}: {why}"));
        (StatusCode::BAD_GATEWAY, format!("egress: {why}\n")).into_response()
    };
    let api = call.kind == Kind::Rest;
    let q = clean_query(req.uri().query().unwrap_or_default());
    let q = if q.is_empty() { q } else { format!("?{q}") };
    let Ok(mut at) = Url::parse(&format!("https://{host}{}{q}", req.uri().path())) else {
        return bad("a bad path".into());
    };
    let mut token = token.filter(|_| api);
    let mut hops = 0;
    let r = loop {
        let mut out = http.request(req.method().clone(), hosts.github_url(&at));
        for n in SENT {
            if let Some(v) = req.headers().get(n) {
                out = out.header(n, v);
            }
        }
        if !req.headers().contains_key(header::USER_AGENT) {
            // GitHub's REST API wants one.
            out = out.header(header::USER_AGENT, "ether");
        }
        if let Some(t) = &token {
            out = out.bearer_auth(t);
        }
        let r = match out.send().await {
            Ok(r) => r,
            Err(e) => return bad(format!("GitHub does not answer: {}", e.without_url())),
        };
        if token.is_some() && matches!(r.status().as_u16(), 401 | 403 | 429) {
            // The token does not do, or its limit is used up: as anyone.
            token = None;
            continue;
        }
        if !matches!(r.status().as_u16(), 301 | 302 | 303 | 307 | 308) {
            break r;
        }
        let to = r
            .headers()
            .get(header::LOCATION)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default();
        match next(&at, to) {
            Next::Back => break r,
            Next::Follow(u) if hops < MAX_HOPS => {
                hops += 1;
                if u.host_str() != at.host_str() {
                    token = None;
                }
                at = u;
            }
            _ => return bad("GitHub redirects to a place that a run may not read".into()),
        }
    };
    let status = r.status();
    if matches!(status.as_u16(), 401 | 404) {
        return not_found(api);
    }
    let over = limited(&r);
    let mut h = HeaderMap::new();
    for (k, v) in r.headers() {
        let n = k.as_str();
        // Nothing about the node's token, and no session.
        if hop_by_hop(k)
            || k == header::SET_COOKIE
            || n.starts_with("x-oauth-")
            || n.starts_with("x-accepted-")
            || n.starts_with("github-authentication-")
        {
            continue;
        }
        let v = match v.to_str() {
            Ok(l) if k == header::LINK => {
                HeaderValue::from_str(&name_links(l, &call.full_name())).unwrap_or(v.clone())
            }
            _ => v.clone(),
        };
        h.append(k.clone(), v);
    }
    if over {
        crate::log_line(&format!("egress: {host}: GitHub's limit is used up"));
        h.remove(header::CONTENT_TYPE);
        h.remove(header::CONTENT_ENCODING);
        let why = "GitHub's rate limit for public reads of this Ether node is used up (60 REST calls an hour without a GitHub App). Clone, fetch, release files and raw files do not count: use them, or wait for x-ratelimit-reset.";
        // Always 429: a 403 of the egress layer says that a rule refused.
        return (
            StatusCode::TOO_MANY_REQUESTS,
            h,
            axum::Json(serde_json::json!({"message": why})),
        )
            .into_response();
    }
    (status, h, Body::from_stream(r.bytes_stream())).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn on(host: &str, method: Method, path: &str) -> Result<PublicRead, String> {
        let (p, q) = match path.split_once('?') {
            Some((p, q)) => (p, Some(q)),
            None => (path, None),
        };
        check(&PublicGithub::On, host, &method, p, q)
    }

    #[test]
    fn the_setting_is_on_off_or_a_list() {
        let p = |s: &str| PublicGithub::parse(s);
        assert_eq!(PublicGithub::default(), PublicGithub::On);
        assert_eq!(p(" On "), Ok(PublicGithub::On));
        for s in ["off", "none", "", " , "] {
            assert_eq!(p(s), Ok(PublicGithub::Off), "{s:?}");
        }
        let l = p("Rust-Lang, acme/App ,rust-lang").unwrap();
        assert_eq!(l.to_string(), "rust-lang,acme/app");
        assert!(l.allows("rust-lang", "cargo") && l.allows("Acme", "app"));
        assert!(!l.allows("acme", "other") && !l.allows("rust", "lang"));
        for s in [
            "on,acme",
            "off,acme",
            "https://github.com/acme",
            "acme/*",
            "a/b/c",
            "acme/..",
            "/app",
            "a b",
        ] {
            assert!(p(s).is_err(), "{s:?}");
        }
        // As config.json carries it.
        let j = serde_json::to_string(&l).unwrap();
        assert_eq!(j, "\"rust-lang,acme/app\"");
        assert_eq!(serde_json::from_str::<PublicGithub>(&j).unwrap(), l);
        assert!(serde_json::from_str::<PublicGithub>("\"a b\"").is_err());
    }

    #[test]
    fn reads_of_any_repository_pass_and_writes_do_not() {
        for (host, path, kind) in [
            (
                GITHUB,
                "/o/r.git/info/refs?service=git-upload-pack",
                Kind::Git(Target::RefsFetch),
            ),
            (
                GITHUB,
                "/o/r/info/refs?service=git-upload-pack",
                Kind::Git(Target::RefsFetch),
            ),
            (GITHUB, "/o/r/releases/download/v1/a.tar.gz", Kind::File),
            (GITHUB, "/o/r/releases/latest", Kind::File),
            (GITHUB, "/o/r/archive/refs/tags/v1.zip", Kind::File),
            (GITHUB, "/o/r/raw/main/a%20b", Kind::File),
            (RAW, "/o/r/main/README.md", Kind::File),
            (CODELOAD, "/o/r/tar.gz/refs/heads/main", Kind::File),
            (GITHUB_API, "/repos/o/r", Kind::Rest),
            (GITHUB_API, "/repos/o/r/releases/tags/v1%2Fx", Kind::Rest),
        ] {
            let c = on(host, Method::GET, path).unwrap();
            assert_eq!((c.full_name().as_str(), c.kind), ("o/r", kind), "{path}");
        }
        assert_eq!(
            on(GITHUB, Method::POST, "/o/r.git/git-upload-pack")
                .unwrap()
                .kind,
            Kind::Git(Target::Fetch)
        );
        for (m, host, path) in [
            (Method::POST, GITHUB, "/o/r.git/git-receive-pack"),
            (
                Method::GET,
                GITHUB,
                "/o/r.git/info/refs?service=git-receive-pack",
            ),
            (Method::POST, GITHUB, "/o/r.git/info/lfs/objects/batch"),
            (Method::POST, GITHUB, "/o/r/releases"),
            (Method::POST, GITHUB_API, "/repos/o/r/issues"),
            (Method::PUT, GITHUB_API, "/repos/o/r/contents/a"),
            (Method::PATCH, GITHUB_API, "/repos/o/r"),
            (Method::DELETE, GITHUB_API, "/repos/o/r"),
            (Method::OPTIONS, GITHUB_API, "/repos/o/r"),
            (Method::PUT, RAW, "/o/r/main/a"),
        ] {
            let e = on(host, m.clone(), path).unwrap_err();
            assert!(e.contains("not write"), "{m} {path}: {e}");
        }
        // Not a repository's own paths, or a path that hides another one.
        for (host, path) in [
            (GITHUB, "/o/r.git/info/refs"),
            (GITHUB, "/o/r.git/HEAD"),
            (GITHUB, "/o/r"),
            (GITHUB, "/o/r/settings"),
            (GITHUB, "/login/oauth/authorize"),
            (GITHUB, "/%6f/r/releases/latest"),
            (GITHUB, "//r/releases/latest"),
            (GITHUB, "/o/r/releases/../../x/y/releases"),
            (GITHUB_API, "/user"),
            (GITHUB_API, "/graphql"),
            (GITHUB_API, "/repositories/42"),
            (GITHUB_API, "/installation/repositories"),
            (GITHUB_API, "/repos/o"),
            (GITHUB_API, "/repos/o/r/%2e%2e/x"),
            (GITHUB_API, "/repos/o/r/a%2f..%2f..%2fx"),
            (GITHUB_API, "/repos/o/r/%5c"),
            (GITHUB_API, "/repos/o/r/%zz"),
            (RAW, "/o/r"),
        ] {
            assert!(on(host, Method::GET, path).is_err(), "{host}{path}");
        }
    }

    #[test]
    fn a_list_opens_only_what_it_names() {
        let l = PublicGithub::parse("rust-lang,acme/app").unwrap();
        let get = |p: &PublicGithub, path: &str| check(p, GITHUB_API, &Method::GET, path, None);
        assert!(get(&l, "/repos/Rust-Lang/cargo").is_ok());
        assert!(get(&l, "/repos/acme/app/releases").is_ok());
        let e = get(&l, "/repos/acme/apple").unwrap_err();
        assert!(e.contains("ETHER_EGRESS_GITHUB"), "{e}");
        assert!(get(&PublicGithub::Off, "/repos/acme/app").is_err());
    }

    #[test]
    fn a_redirect_goes_only_to_github() {
        let web = Url::parse("https://github.com/o/r/releases/download/v1/a").unwrap();
        let api = Url::parse("https://api.github.com/repos/o/r/releases").unwrap();
        for s in STORAGE {
            assert!(matches!(
                next(&web, &format!("https://{s}/x?sig=1")),
                Next::Follow(_)
            ));
        }
        let by_id = "https://api.github.com/repositories/42/releases";
        assert!(matches!(next(&api, by_id), Next::Follow(_)));
        assert_eq!(next(&web, by_id), Next::Back);
        for to in [
            "/o/r/releases/tag/v1",
            "https://codeload.github.com/o/r/tar.gz/v1",
            "https://raw.githubusercontent.com/o/r/main/a",
            "https://api.github.com/user",
        ] {
            assert_eq!(next(&web, to), Next::Back, "{to}");
        }
        for to in [
            "http://release-assets.githubusercontent.com/x",
            "https://release-assets.githubusercontent.com:8443/x",
            "https://a@release-assets.githubusercontent.com/x",
            "https://release-assets.githubusercontent.com.evil.example/x",
            "https://169.254.169.254/metadata",
            "http://127.0.0.1/",
            "https://dev.azure.com/acme",
            "https://registry.npmjs.org/x",
            "file:///etc/passwd",
        ] {
            assert_eq!(next(&web, to), Next::Refused, "{to}");
        }
    }

    #[test]
    fn a_credential_in_the_query_goes_and_page_links_get_the_name() {
        assert_eq!(
            clean_query("token=x&page=2&access_token=y&TOKEN=z&%74oken=q"),
            "page=2"
        );
        assert_eq!(
            name_links(
                "<https://api.github.com/repositories/42/releases?page=2>; rel=\"next\", <https://api.github.com/repositories/42/releases?page=9>; rel=\"last\"",
                "o/r"
            ),
            "<https://api.github.com/repos/o/r/releases?page=2>; rel=\"next\", <https://api.github.com/repos/o/r/releases?page=9>; rel=\"last\""
        );
    }
}
