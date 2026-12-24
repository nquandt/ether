//! Private package feeds of Azure Artifacts (NuGet and npm) for the
//! sandboxes: `dotnet restore` and `npm ci` read them through the egress
//! gateway, and no credential is in the sandbox.
//!
//! **Who reads.** The run's own acting identity
//! ([`crate::identity::ado_authorization`]): the same Azure DevOps token as
//! for Git, also when the run's repository is on GitHub. So the permissions
//! of the feed in Azure decide. The setting (`egress.ado_feeds`,
//! `ETHER_EGRESS_ADO_FEEDS`) is a second limit: the feeds that a token may be
//! used for at all, because an Azure DevOps token opens more than a feed.
//!
//! **What passes.** `GET` and `HEAD` on `[<project>/]_packaging/<feed>/nuget`
//! and `/npm` of an allowed feed, on `pkgs.dev.azure.com/<org>` and
//! `<org>.pkgs.visualstudio.com`. Anything else is refused before a token is
//! asked for.
//!
//! **IDs.** After its service index, NuGet calls the feed by IDs
//! (`/<org>/<project ID>/_packaging/<feed ID>/…`). For IDs that it does not
//! know, the gateway reads the service index of each allowed feed of that
//! organization, as the run's identity, and takes the IDs from it. They are
//! kept for an hour. Only the mapping is shared between runs: each call still
//! has its own run's token.
//!
//! **Files.** Azure answers a package file with a redirect to a signed URL on
//! a storage host ([`STORAGE`]). The gateway follows that one itself, with no
//! credential (the storage refuses a call that has one), so the storage hosts,
//! which are the same for every customer of Azure, stay closed to the
//! sandbox.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::extract::Request;
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use percent_encoding::percent_decode_str;
use reqwest::Url;
use serde::{Deserialize, Serialize};

use crate::config::GitHosts;

/// The package host, with the organization in the path.
pub const PKGS: &str = "pkgs.dev.azure.com";
/// The older one: `<org>.pkgs.visualstudio.com`.
const PKGS_OLD: &str = ".pkgs.visualstudio.com";
/// Where the package files are, as suffixes of a host. Never open to a
/// sandbox: only the gateway goes there, after a redirect from the feed.
const STORAGE: [&str; 2] = [".vsblob.vsassets.io", ".blob.core.windows.net"];
/// The protocols of a feed that pass.
const PROTOCOLS: [&str; 2] = ["nuget", "npm"];
/// How long the IDs of a feed are kept.
const IDS_FOR: Duration = Duration::from_secs(3600);
/// The most that is read of a service index (a real one has 3 KB).
const MAX_INDEX: usize = 256 * 1024;

/// The feeds that a deployment allows: one feed, or every feed of an
/// organization. As text: `<org>`, `<org>/<feed>` (a feed of the
/// organization) or `<org>/<project>/<feed>`. In lower case.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct AdoFeed {
    org: String,
    project: Option<String>,
    /// None: every feed of the organization.
    feed: Option<String>,
}

impl TryFrom<String> for AdoFeed {
    type Error = String;
    fn try_from(s: String) -> Result<AdoFeed, String> {
        let t = s.trim().to_lowercase();
        let parts: Vec<&str> = t.split('/').map(str::trim).collect();
        let (org, project, feed) = match parts.as_slice() {
            [o] => (*o, None, None),
            [o, f] => (*o, None, Some(*f)),
            [o, p, f] => (*o, Some(*p), Some(*f)),
            _ => ("", None, None),
        };
        if !is_org(org) || !project.iter().chain(&feed).all(|n| is_name(n)) {
            return Err(format!(
                "{s:?} is not an Azure Artifacts feed: give <organization>/<project>/<feed>, <organization>/<feed> for a feed of the organization, or <organization> for all its feeds, with no URL"
            ));
        }
        Ok(AdoFeed {
            org: org.into(),
            project: project.map(String::from),
            feed: feed.map(String::from),
        })
    }
}

impl From<AdoFeed> for String {
    fn from(f: AdoFeed) -> String {
        f.to_string()
    }
}

impl std::fmt::Display for AdoFeed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.org)?;
        for part in self.project.iter().chain(&self.feed) {
            write!(f, "/{part}")?;
        }
        Ok(())
    }
}

/// The feeds of a comma-separated list. `none` or an empty list is no feed.
pub fn parse(list: &str) -> Result<Vec<AdoFeed>, String> {
    let mut out: Vec<AdoFeed> = Vec::new();
    for i in list.split(',').map(str::trim).filter(|i| !i.is_empty()) {
        let f = AdoFeed::try_from(i.to_string())?;
        if !out.contains(&f) {
            out.push(f);
        }
    }
    let none = |f: &AdoFeed| f.org == "none" && f.feed.is_none();
    match out.as_slice() {
        [one] if none(one) => Ok(Vec::new()),
        l if l.iter().any(none) => Err("none is not a feed: give it alone, for no feed".into()),
        _ => Ok(out),
    }
}

fn is_org(s: &str) -> bool {
    !s.is_empty()
        && !s.starts_with('-')
        && !s.ends_with('-')
        && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

/// A name of a project or a feed (decoded): it may have spaces and dots.
fn is_name(s: &str) -> bool {
    !s.is_empty()
        && s != "."
        && s != ".."
        && !s.starts_with('_')
        && !s
            .chars()
            .any(|c| c.is_control() || "/\\%?#@*:;<>|\"".contains(c))
}

/// Whether `host` serves Azure Artifacts feeds.
pub fn is_host(host: &str) -> bool {
    org_of(host).is_some() || host.eq_ignore_ascii_case(PKGS)
}

/// The organization in the older host name.
fn org_of(host: &str) -> Option<String> {
    let h = host.trim_end_matches('.').to_ascii_lowercase();
    h.strip_suffix(PKGS_OLD)
        .filter(|o| is_org(o))
        .map(String::from)
}

/// The ruled hosts of the allowed feeds, by their full names.
pub fn hosts(allowed: &[AdoFeed]) -> Vec<String> {
    let mut v = Vec::new();
    if !allowed.is_empty() {
        v.push(PKGS.to_string());
    }
    for f in allowed {
        let h = format!("{}{PKGS_OLD}", f.org);
        if !v.contains(&h) {
            v.push(h);
        }
    }
    v
}

/// The feed that a path names, by names or by IDs, in lower case and with no
/// view (`feed@Release` is `feed`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FeedPath {
    /// The organization, in lower case.
    pub(crate) org: String,
    project: Option<String>,
    feed: String,
}

impl std::fmt::Display for FeedPath {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.org)?;
        if let Some(p) = &self.project {
            write!(f, "/{p}")?;
        }
        write!(f, "/{}", self.feed)
    }
}

/// Reads `path` as the client sent it. Azure decodes it too, so a path that
/// could name another place after a decode is refused.
pub fn feed_path(host: &str, path: &str) -> Result<FeedPath, String> {
    let decoded = percent_decode_str(path)
        .decode_utf8()
        .map_err(|_| "the path is not UTF-8")?;
    if decoded.contains(['%', '\\'])
        || decoded.chars().any(char::is_control)
        || decoded.split('/').any(|s| s == "." || s == "..")
    {
        return Err("the egress layer does not take this path".into());
    }
    const FORM: &str = "only the NuGet and npm paths of a feed are open: <project>/_packaging/<feed>/nuget/... and /npm/...";
    let mut segs = path
        .split('/')
        .skip(1)
        .map(|s| percent_decode_str(s).decode_utf8_lossy().to_lowercase());
    let mut next = || segs.next().ok_or(FORM);
    let org = match org_of(host) {
        Some(o) => o,
        None => next()?,
    };
    let first = next()?;
    let project = if first == "_packaging" {
        None
    } else {
        if next()? != "_packaging" {
            return Err(FORM.into());
        }
        Some(first)
    };
    let feed = next()?;
    let (feed, view) = match feed.split_once('@') {
        Some((f, v)) => (f.to_string(), Some(v.to_string())),
        None => (feed, None),
    };
    let protocol = next()?;
    if !is_org(&org)
        || !project
            .iter()
            .chain([&feed])
            .chain(&view)
            .all(|n| is_name(n))
        || !PROTOCOLS.contains(&protocol.as_str())
        || next().is_err()
    {
        return Err(FORM.into());
    }
    Ok(FeedPath { org, project, feed })
}

fn is_guid(s: &str) -> bool {
    s.len() == 36
        && s.char_indices().all(|(i, c)| match i {
            8 | 13 | 18 | 23 => c == '-',
            _ => c.is_ascii_hexdigit(),
        })
}

/// The project and the feed of a service index's URLs: their IDs.
type Ids = (Option<String>, String);

/// Whether the setting `f` names the feed of `p`, with the feed's IDs if
/// they are known.
fn names(f: &AdoFeed, p: &FeedPath, ids: Option<&Ids>) -> bool {
    if f.org != p.org {
        return false;
    }
    let Some(feed) = &f.feed else {
        return true;
    };
    (p.project == f.project || ids.is_some_and(|i| i.0 == p.project))
        && (p.feed == *feed || ids.is_some_and(|i| i.1 == p.feed))
}

/// The IDs in the service index of the feed `of`.
fn ids_in(index: &serde_json::Value, of: &AdoFeed) -> Option<Ids> {
    let flat = index["resources"].as_array()?.iter().find(|r| {
        r["@type"]
            .as_str()
            .is_some_and(|t| t.starts_with("PackageBaseAddress/"))
    })?;
    let url = Url::parse(flat["@id"].as_str()?).ok()?;
    let p = feed_path(url.host_str()?, url.path()).ok()?;
    (p.org == of.org).then_some((p.project, p.feed))
}

/// A refusal that the clients print: npm the `error` of a JSON body, NuGet
/// (and npm for a package file) only the reason phrase of the status line.
/// Over HTTP/2 there is no such phrase: NuGet then shows only the status.
pub(crate) fn refuse(host: &str, status: StatusCode, why: &str) -> Response {
    crate::log_line(&format!("egress: {host} refused: {why}"));
    let text = format!("egress: {why}");
    let line: String = text
        .chars()
        .map(|c| if (' '..='~').contains(&c) { c } else { '?' })
        .collect();
    let mut r = (status, axum::Json(serde_json::json!({ "error": text }))).into_response();
    if let Ok(p) = hyper::ext::ReasonPhrase::try_from(line) {
        r.extensions_mut().insert(p);
    }
    if status == StatusCode::METHOD_NOT_ALLOWED {
        r.headers_mut()
            .insert(header::ALLOW, HeaderValue::from_static("GET, HEAD"));
    }
    r
}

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

enum Next {
    /// To the storage: the gateway goes there itself.
    Storage(Url),
    /// To a feed: the sandbox calls it, and the rules hold there.
    Back,
    No,
}

fn next(at: &Url, to: &str) -> Next {
    let Ok(u) = at.join(to) else { return Next::No };
    let host = u.host_str().unwrap_or_default().to_ascii_lowercase();
    if u.scheme() != "https" || u.port().is_some() || !u.username().is_empty() {
        Next::No
    } else if STORAGE.iter().any(|s| host.ends_with(s)) {
        Next::Storage(u)
    } else if is_host(&host) {
        Next::Back
    } else {
        Next::No
    }
}

/// The feeds of one node's egress gateway.
pub struct AdoFeeds {
    allowed: Vec<AdoFeed>,
    /// Follows no redirect.
    http: reqwest::Client,
    ids: tokio::sync::Mutex<HashMap<AdoFeed, (Ids, Instant)>>,
}

impl AdoFeeds {
    pub fn new(allowed: Vec<AdoFeed>, http: reqwest::Client) -> AdoFeeds {
        AdoFeeds {
            allowed,
            http,
            ids: Default::default(),
        }
    }

    pub fn serves(&self, host: &str) -> bool {
        !self.allowed.is_empty() && is_host(host)
    }

    /// Whether the setting opens this call as it is, with no lookup:
    /// `Ok(true)`. `Ok(false)`: the path has IDs, which [`AdoFeeds::by_id`]
    /// must find.
    pub fn check(
        &self,
        host: &str,
        method: &Method,
        path: &str,
    ) -> Result<bool, (StatusCode, String)> {
        let no = |why: String| (StatusCode::FORBIDDEN, why);
        if method != Method::GET && method != Method::HEAD {
            return Err((
                StatusCode::METHOD_NOT_ALLOWED,
                format!("{host} is a package feed: it is read only (GET and HEAD), not {method}"),
            ));
        }
        let p = feed_path(host, path).map_err(no)?;
        if self.allowed.iter().any(|f| names(f, &p, None)) {
            return Ok(true);
        }
        if is_guid(&p.feed) && self.allowed.iter().any(|f| f.org == p.org) {
            return Ok(false);
        }
        Err(no(self.not_open(&p)))
    }

    fn not_open(&self, p: &FeedPath) -> String {
        let list: Vec<String> = self.allowed.iter().map(ToString::to_string).collect();
        format!(
            "the feed {p} is not open to runs. This deployment opens: {} (ETHER_EGRESS_ADO_FEEDS)",
            list.join(", ")
        )
    }

    /// Finds the IDs of `path` in the allowed feeds of its organization, as
    /// the identity of `authorization` sees them.
    async fn by_id(
        &self,
        hosts: &GitHosts,
        p: &FeedPath,
        authorization: &str,
    ) -> Result<(), String> {
        // One lookup at a time: a restore makes many calls at once, and the
        // others find the first one's answer.
        let mut ids = self.ids.lock().await;
        let known = |f: &AdoFeed, ids: &HashMap<AdoFeed, (Ids, Instant)>| {
            ids.get(f)
                .is_some_and(|(i, at)| at.elapsed() < IDS_FOR && names(f, p, Some(i)))
        };
        let of_org: Vec<&AdoFeed> = self.allowed.iter().filter(|f| f.org == p.org).collect();
        if of_org.iter().any(|f| known(f, &ids)) {
            return Ok(());
        }
        let mut faults = Vec::new();
        for f in of_org {
            match self.look_up(hosts, f, authorization).await {
                Ok(i) => {
                    ids.insert(f.clone(), (i, Instant::now()));
                    if known(f, &ids) {
                        return Ok(());
                    }
                }
                Err(e) => faults.push(format!("{f}: {e}")),
            }
        }
        let mut why = self.not_open(p);
        if !faults.is_empty() {
            why.push_str(&format!(
                ". Its IDs could not be compared with {}",
                faults.join("; ")
            ));
        }
        Err(why)
    }

    async fn look_up(
        &self,
        hosts: &GitHosts,
        f: &AdoFeed,
        authorization: &str,
    ) -> Result<Ids, String> {
        let mut url = Url::parse(&format!("https://{PKGS}")).expect("a fixed URL");
        url.path_segments_mut()
            .expect("an https URL has a path")
            .push(&f.org)
            .extend(&f.project)
            .push("_packaging")
            .extend(&f.feed)
            .extend(["nuget", "v3", "index.json"]);
        let mut r = self
            .http
            .get(hosts.ado_pkgs_url(&url))
            .timeout(Duration::from_secs(30))
            .header(header::AUTHORIZATION, authorization)
            .header(header::ACCEPT, "application/json")
            .send()
            .await
            .map_err(|e| format!("no answer: {}", e.without_url()))?;
        if r.status() != StatusCode::OK {
            return Err(format!(
                "this run's identity does not get its service index ({})",
                r.status().as_u16()
            ));
        }
        let mut body = Vec::new();
        while let Some(c) = r.chunk().await.map_err(|e| e.without_url().to_string())? {
            body.extend_from_slice(&c);
            if body.len() > MAX_INDEX {
                return Err("its service index is too large".into());
            }
        }
        serde_json::from_slice(&body)
            .ok()
            .and_then(|v| ids_in(&v, f))
            .ok_or_else(|| "its service index names no feed".into())
    }

    /// Reads a feed with `authorization`, the run's own. The call passed
    /// [`AdoFeeds::check`], which said whether the path has `names`.
    pub async fn read(
        &self,
        hosts: &GitHosts,
        host: &str,
        names: bool,
        req: Request,
        authorization: &str,
    ) -> Response {
        let bad = |why: &str| refuse(host, StatusCode::BAD_GATEWAY, why);
        // A read has no body to pass on.
        let req = req.into_parts().0;
        let p = match feed_path(host, req.uri.path()) {
            Ok(p) => p,
            Err(e) => return refuse(host, StatusCode::FORBIDDEN, &e),
        };
        if !names && let Err(e) = self.by_id(hosts, &p, authorization).await {
            return refuse(host, StatusCode::FORBIDDEN, &e);
        }
        let pq = req.uri.path_and_query().map_or("/", |p| p.as_str());
        let Ok(at) = Url::parse(&format!("https://{host}{pq}")) else {
            return refuse(host, StatusCode::BAD_REQUEST, "a bad path");
        };
        let call = |u: &Url| {
            let mut out = self.http.request(req.method.clone(), hosts.ado_pkgs_url(u));
            for n in SENT {
                if let Some(v) = req.headers.get(n) {
                    out = out.header(n, v);
                }
            }
            out
        };
        let first = call(&at).header(header::AUTHORIZATION, authorization);
        let mut r = match first.send().await {
            Ok(r) => r,
            Err(e) => return bad(&format!("the feed does not answer: {}", e.without_url())),
        };
        if r.status().is_redirection() && r.status() != StatusCode::NOT_MODIFIED {
            let to = r
                .headers()
                .get(header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .unwrap_or_default();
            match next(&at, to) {
                Next::Back => {}
                Next::No => return bad("the feed redirects to a place that a run may not read"),
                Next::Storage(u) => {
                    r = match call(&u).send().await {
                        Ok(r) => r,
                        // The URL is signed: it stays out of the text.
                        Err(e) => {
                            let e = e.without_url();
                            return bad(&format!("the feed's storage does not answer: {e}"));
                        }
                    };
                    if !r.status().is_success() && r.status() != StatusCode::NOT_MODIFIED {
                        return bad(&format!(
                            "the feed's storage answers {}",
                            r.status().as_u16()
                        ));
                    }
                }
            }
        }
        let status = r.status();
        // 203 is Azure DevOps' sign-in page: the token is not taken.
        if matches!(status.as_u16(), 203 | 401 | 403) {
            return refuse(
                host,
                StatusCode::FORBIDDEN,
                &format!(
                    "Azure DevOps does not let this run's identity read the feed {p} ({}). Give the identity (the agent user of a project run, the person of a personal run, or the account of the token) the role Feed and Upstream Reader (Collaborator) on the feed; Feed Reader is enough only for packages that the feed has already saved",
                    status.as_u16()
                ),
            );
        }
        let mut h = HeaderMap::new();
        for n in BACK {
            for v in r.headers().get_all(n) {
                h.append(n, v.clone());
            }
        }
        (status, h, Body::from_stream(r.bytes_stream())).into_response()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PROJECT_ID: &str = "0c6b4f63-5b0e-4f39-9d0e-2a3f6d1c7a11";
    const FEED_ID: &str = "7d1f0a52-90c4-4c0b-8a53-0b1a5d2e6f77";

    fn feeds(list: &str) -> AdoFeeds {
        AdoFeeds::new(parse(list).unwrap(), reqwest::Client::new())
    }

    #[test]
    fn the_setting_names_feeds_and_organizations() {
        let l = parse(" Acme/Web App/Packages , acme/shared,other, acme/shared").unwrap();
        let text: Vec<String> = l.iter().map(ToString::to_string).collect();
        assert_eq!(text, ["acme/web app/packages", "acme/shared", "other"]);
        let json = serde_json::to_string(&l).unwrap();
        assert_eq!(serde_json::from_str::<Vec<AdoFeed>>(&json).unwrap(), l);
        for s in ["", " , ", "none", " None "] {
            assert_eq!(parse(s).unwrap(), vec![], "{s:?}");
        }
        for bad in [
            "none,acme",
            "https://pkgs.dev.azure.com/acme",
            "pkgs.dev.azure.com/acme/web",
            "acme/web/packages/nuget",
            "acme/",
            "acme//packages",
            "acme/web/..",
            "acme/*",
            "acme/web/packages@release",
            "ac me",
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_hosts_are_full_names_and_only_with_the_setting() {
        assert!(hosts(&[]).is_empty());
        assert_eq!(
            hosts(&parse("acme/a,acme/b,other").unwrap()),
            [
                "pkgs.dev.azure.com",
                "acme.pkgs.visualstudio.com",
                "other.pkgs.visualstudio.com"
            ]
        );
        assert!(is_host("PKGS.dev.azure.com") && is_host("acme.pkgs.visualstudio.com"));
        for h in [
            "dev.azure.com",
            "acme.visualstudio.com",
            "a.b.pkgs.visualstudio.com",
            "pkgs.visualstudio.com",
            "pkgs.dev.azure.com.example.com",
        ] {
            assert!(!is_host(h), "{h}");
        }
    }

    #[test]
    fn a_path_names_its_feed_on_both_hosts() {
        let of = |h: &str, p: &str| feed_path(h, p).map(|f| f.to_string());
        let new = |p: &str| of(PKGS, p);
        for (p, want) in [
            (
                "/Acme/Web%20App/_packaging/Packages/nuget/v3/index.json",
                "acme/web app/packages",
            ),
            (
                "/acme/web/_packaging/packages@Release/nuget/v3/index.json",
                "acme/web/packages",
            ),
            (
                "/acme/_packaging/shared/npm/registry/@acme%2fui",
                "acme/shared",
            ),
            (
                "/acme/_packaging/shared/npm/registry/@acme/ui/-/ui-1.0.0.tgz",
                "acme/shared",
            ),
        ] {
            assert_eq!(new(p).as_deref(), Ok(want), "{p}");
        }
        assert_eq!(
            of(
                "acme.pkgs.visualstudio.com",
                "/web/_packaging/packages/npm/registry/"
            )
            .as_deref(),
            Ok("acme/web/packages")
        );
        for p in [
            "/",
            "/acme",
            "/acme/_apis/packaging/feeds",
            "/acme/web/_apis/packaging/feeds/packages/npm/packages/x/versions/1/content",
            "/acme/_packaging/shared",
            "/acme/_packaging/shared/nuget",
            "/acme/_packaging/shared/pypi/simple/",
            "/acme/_packaging/shared/nuget/../../secret/nuget/v3/index.json",
            "/acme/_packaging/shared/nuget/%2e%2e/%2e%2e/secret/nuget/v3/index.json",
            "/acme/_packaging/shared/nuget/%2e%2e%2f%2e%2e%2fsecret/nuget/v3/index.json",
            "/acme/_packaging/shared/nuget/%252e%252e/x",
            "/acme/_packaging/shared/nuget/..%5cx",
            "/acme/_packaging/shared%2fnuget%2fx/nuget/v3/index.json",
            "/acme/web%2f_packaging/shared/nuget/v3/index.json",
            "/acme//_packaging/shared/nuget/v3/index.json",
            "/acme/_packaging/shared%0d%0a/nuget/v3/index.json",
        ] {
            assert!(new(p).is_err(), "{p}");
        }
    }

    #[test]
    fn only_allowed_feeds_pass_and_only_reads() {
        let f = feeds("acme/web/packages,acme/shared,open");
        let on = |p: &str| f.check(PKGS, &Method::GET, p);
        assert_eq!(
            on("/acme/web/_packaging/packages/nuget/v3/index.json"),
            Ok(true)
        );
        assert_eq!(on("/ACME/_packaging/Shared/npm/registry/x"), Ok(true));
        assert_eq!(on("/open/any/_packaging/thing/npm/registry/x"), Ok(true));
        // IDs need the lookup, and only in an organization of the setting.
        let by_id = |org: &str| format!("/{org}/{PROJECT_ID}/_packaging/{FEED_ID}/nuget/v3/flat2/");
        assert_eq!(on(&by_id("acme")), Ok(false));
        assert!(on(&by_id("else")).is_err());
        for p in [
            "/acme/web/_packaging/secret/nuget/v3/index.json",
            // The same name in another scope is another feed.
            "/acme/_packaging/packages/nuget/v3/index.json",
            "/acme/web/_packaging/shared/nuget/v3/index.json",
            "/other/web/_packaging/packages/nuget/v3/index.json",
        ] {
            let (s, why) = on(p).unwrap_err();
            assert_eq!(s, 403, "{p}");
            assert!(why.contains("ETHER_EGRESS_ADO_FEEDS"), "{why}");
        }
        let path = "/acme/_packaging/shared/npm/registry/x";
        for m in [Method::POST, Method::PUT, Method::DELETE, Method::OPTIONS] {
            assert_eq!(f.check(PKGS, &m, path).unwrap_err().0, 405);
        }
    }

    #[test]
    fn ids_come_from_the_feeds_own_index() {
        let index = |id: &str| {
            serde_json::json!({"resources": [
                {"@id": "https://example.com/", "@type": "SearchQueryService"},
                {"@id": id, "@type": "PackageBaseAddress/3.0.0"},
            ]})
        };
        let f = &parse("acme/web/packages").unwrap()[0];
        let ids = ids_in(
            &index(&format!(
                "https://{PKGS}/acme/{PROJECT_ID}/_packaging/{FEED_ID}/nuget/v3/flat2/"
            )),
            f,
        );
        assert_eq!(ids, Some((Some(PROJECT_ID.into()), FEED_ID.into())));
        let call = |p: &str| feed_path(PKGS, p).unwrap();
        let yes = |p: &str| names(f, &call(p), ids.as_ref());
        assert!(yes(&format!(
            "/acme/{PROJECT_ID}/_packaging/{FEED_ID}@{PROJECT_ID}/nuget/v3/x"
        )));
        assert!(yes(&format!("/acme/web/_packaging/{FEED_ID}/nuget/v3/x")));
        assert!(!yes(&format!("/acme/_packaging/{FEED_ID}/nuget/v3/x")));
        assert!(!yes(&format!(
            "/acme/{PROJECT_ID}/_packaging/{PROJECT_ID}/nuget/v3/x"
        )));
        // Another organization or another host in the index is no answer.
        for id in [
            format!("https://{PKGS}/else/{PROJECT_ID}/_packaging/{FEED_ID}/nuget/v3/flat2/"),
            "https://example.com/acme/x".into(),
        ] {
            assert_eq!(ids_in(&index(&id), f), None);
        }
    }

    #[test]
    fn a_redirect_goes_to_the_storage_or_back_and_nowhere_else() {
        let at = Url::parse("https://pkgs.dev.azure.com/acme/_packaging/s/nuget/v3/x").unwrap();
        assert!(matches!(
            next(&at, "https://x1.vsblob.vsassets.io/b-1/2.blob?sig=s"),
            Next::Storage(_)
        ));
        assert!(matches!(
            next(&at, "/acme/_packaging/t/nuget/v3/x"),
            Next::Back
        ));
        for to in [
            "http://x1.vsblob.vsassets.io/b",
            "https://x1.vsblob.vsassets.io:8443/b",
            "https://u@x1.vsblob.vsassets.io/b",
            "https://evilvsblob.vsassets.io/b",
            "https://vsblob.vsassets.io.example.com/b",
            "https://169.254.169.254/metadata",
            "https://login.microsoftonline.com/x",
        ] {
            assert!(matches!(next(&at, to), Next::No), "{to}");
        }
    }

    #[test]
    fn a_refusal_is_text_that_the_clients_print() {
        let r = refuse(PKGS, StatusCode::FORBIDDEN, "n\u{e9}ver\n");
        let p = r.extensions().get::<hyper::ext::ReasonPhrase>().unwrap();
        assert_eq!(p.as_bytes(), b"egress: n?ver?");
        assert_eq!(r.headers()["content-type"], "application/json");
    }
}
