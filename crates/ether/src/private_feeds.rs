//! Private package feeds that an owner connects with a credential (GitHub
//! Packages, a company's own server). A sandbox reads them through the
//! egress gateway ([`crate::egress_gw`]), and no credential is in the sandbox.
//!
//! **Who reads.** One stored credential per feed, with the right to read only.
//! It is not the identity of the run: GitHub Packages takes only a classic
//! personal access token, and other servers have accounts of their own. So
//! the owner says which projects may read a feed
//! ([`PrivateFeed::projects`]), and the gateway holds each call to that. The
//! feeds of Azure Artifacts need no such credential ([`crate::ado_feeds`]).
//!
//! **What passes.** `GET` and `HEAD` under the path of the feed. The
//! credential goes only to the host and the path of the feed, over HTTPS.
//!
//! **Files.** Many feeds answer a package file with a redirect to a signed
//! URL on a storage host. The gateway follows that one itself, with no
//! credential, and only to a public address, so a feed cannot send the node
//! into the company's network. A redirect to a host that the run may read
//! goes back to the sandbox, where the rules hold again.

use std::collections::{BTreeMap, HashMap};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use axum::Json;
use axum::body::Body;
use axum::extract::{Path, Request, State};
use axum::http::{HeaderMap, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use percent_encoding::percent_decode_str;
use reqwest::Url;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use crate::ado_feeds::{BACK, SENT, refuse};
use crate::api::S;
use crate::app::App;
use crate::problems::Ear;
use ether_api::setup::ApiError;
use ether_core::facts::Core;
use ether_core::spaces::Res;
use ether_data::model::{Cmd, DEPLOYMENT};
use ether_data::types::{FeedAuth, Person, PrivateFeed, Project, Run};
use ether_data::util::{new_id, now_ms};
use ether_http::{Fail, Me, R, bad, forbidden, not_found};

/// The capability of a node that knows the routes of this module.
pub const CAP_PRIVATE_FEEDS: &str = "private-feeds/1";

/// How long a node uses the feeds that it read. A change on this node counts
/// at once.
const KNOWN_FOR: Duration = Duration::from_secs(5);
/// The most redirects that the gateway follows for one file.
const HOPS: usize = 3;
const MAX_CA: usize = 64 * 1024;
const MAX_CREDENTIAL: usize = 16 * 1024;
const CHECK_LIMIT: Duration = Duration::from_secs(20);

/// A feed with its credential.
#[derive(Clone)]
pub struct Open {
    pub feed: PrivateFeed,
    credential: Option<String>,
}

/// What the private feeds say about a call.
pub enum Found {
    /// This feed serves it.
    Feed(Box<Open>),
    /// A feed is on this host, but none that this run may read at this path.
    Closed,
    /// No private feed is on this host.
    None,
}

/// The clients of one certificate authority: to the feed, and to its storage.
#[derive(Clone)]
struct Clients {
    feed: reqwest::Client,
    storage: reqwest::Client,
}

/// The private feeds, as one node uses them.
#[derive(Default)]
pub struct PrivateFeeds {
    known: Mutex<Option<(Instant, Arc<Vec<Open>>)>>,
    /// The project of a live run token.
    projects: Mutex<HashMap<String, (Instant, Option<String>)>>,
    clients: Mutex<HashMap<Option<String>, Clients>>,
    /// `egress.resolve` of the node's settings.
    resolve: OnceLock<BTreeMap<String, SocketAddr>>,
}

impl PrivateFeeds {
    pub(crate) fn set_resolve(&self, map: &BTreeMap<String, SocketAddr>) {
        let _ = self.resolve.set(map.clone());
    }

    fn forget(&self) {
        *self.known.lock().expect("lock") = None;
    }

    async fn all(&self, app: &Core) -> Res<Arc<Vec<Open>>> {
        if let Some((at, l)) = &*self.known.lock().expect("lock")
            && at.elapsed() < KNOWN_FOR
        {
            return Ok(l.clone());
        }
        let at = Instant::now();
        let mut out = Vec::new();
        for feed in app.spaces.every::<PrivateFeed>(DEPLOYMENT, None).await? {
            let credential = match feed.auth {
                FeedAuth::None => None,
                _ => app.secret(&feed.id).await?,
            };
            out.push(Open { feed, credential });
        }
        let out = Arc::new(out);
        *self.known.lock().expect("lock") = Some((at, out.clone()));
        Ok(out)
    }

    /// The project of the run that `token` belongs to.
    async fn project_of(&self, app: &Core, token: &str) -> Res<Option<String>> {
        if let Some((at, p)) = self.projects.lock().expect("lock").get(token)
            && at.elapsed() < KNOWN_FOR
        {
            return Ok(p.clone());
        }
        let project = match crate::gateway::run_of(token) {
            Some((space, run)) => app
                .spaces
                .get::<Run>(&space, &run)
                .await?
                .and_then(|r| r.project),
            None => None,
        };
        let mut known = self.projects.lock().expect("lock");
        known.retain(|_, (at, _)| at.elapsed() < KNOWN_FOR);
        known.insert(token.into(), (Instant::now(), project.clone()));
        Ok(project)
    }

    /// The hosts of the feeds that a run of `project` may read.
    pub async fn hosts(&self, app: &Core, project: Option<&str>) -> Res<Vec<String>> {
        let mut out: Vec<String> = Vec::new();
        for o in self.all(app).await?.iter() {
            if may_read(&o.feed, project) && !out.contains(&o.feed.host) {
                out.push(o.feed.host.clone());
            }
        }
        Ok(out)
    }

    /// The feed for a call of the run with the live token `token`.
    pub(crate) async fn find(&self, app: &Core, token: &str, host: &str, path: &str) -> Res<Found> {
        let all = self.all(app).await?;
        let on: Vec<&Open> = all.iter().filter(|o| same_host(&o.feed, host)).collect();
        if on.is_empty() {
            return Ok(Found::None);
        }
        let project = self.project_of(app, token).await?;
        Ok(match pick(&on, project.as_deref(), path) {
            Some(o) => Found::Feed(Box::new(o.clone())),
            None => Found::Closed,
        })
    }

    /// Whether a run may read `url` through one of the feeds.
    async fn reads(&self, app: &Core, token: &str, url: &Url) -> bool {
        let host = url.host_str().unwrap_or_default();
        matches!(
            self.find(app, token, host, url.path()).await,
            Ok(Found::Feed(_))
        )
    }

    fn clients(&self, ca: Option<&str>) -> Result<Clients, String> {
        let key = ca.map(String::from);
        if let Some(c) = self.clients.lock().expect("lock").get(&key) {
            return Ok(c.clone());
        }
        let certs = match ca {
            Some(pem) => certs(pem)?,
            None => Vec::new(),
        };
        let build = |storage: bool| {
            let mut b = reqwest::Client::builder()
                .connect_timeout(Duration::from_secs(10))
                .redirect(reqwest::redirect::Policy::none());
            for (host, addr) in self.resolve.get().into_iter().flatten() {
                b = b.resolve(host, *addr);
            }
            if storage {
                b = b.dns_resolver(PublicOnly);
            }
            if !certs.is_empty() {
                // The feed is trusted by its own authority alone; its storage
                // can be a public one.
                b = if storage {
                    b.tls_certs_merge(certs.clone())
                } else {
                    b.tls_certs_only(certs.clone())
                };
            }
            b.build()
                .map_err(|e| format!("the certificate is not usable: {}", cause(&e)))
        };
        let c = Clients {
            feed: build(false)?,
            storage: build(true)?,
        };
        let mut known = self.clients.lock().expect("lock");
        // A certificate that an owner replaced is not needed any more.
        if known.len() > 32 {
            known.clear();
        }
        known.insert(key, c.clone());
        Ok(c)
    }

    /// Reads a feed for the run with the live token `token`. `public` says
    /// whether the run may read a host by the other rules of the gateway.
    pub(crate) async fn read(
        &self,
        app: &App,
        token: &str,
        o: &Open,
        public: impl Fn(&str) -> bool,
        req: Request,
    ) -> Response {
        let feed = &o.feed;
        let host = feed.host.as_str();
        // A read has no body to pass on.
        let req = req.into_parts().0;
        if req.method != Method::GET && req.method != Method::HEAD {
            return refuse(
                host,
                StatusCode::METHOD_NOT_ALLOWED,
                &format!(
                    "{host} is a package feed: it is read only (GET and HEAD), not {}",
                    req.method
                ),
            );
        }
        let bad = |why: String| refuse(host, StatusCode::BAD_GATEWAY, &why);
        let clients = match self.clients(feed.ca.as_deref()) {
            Ok(c) => c,
            Err(e) => return bad(format!("the feed {}: {e}", feed.name)),
        };
        let pq = req.uri.path_and_query().map_or("/", |p| p.as_str());
        let Ok(mut at) = Url::parse(&format!("https://{host}{pq}")) else {
            return refuse(host, StatusCode::BAD_REQUEST, "a bad path");
        };
        let call = |http: &reqwest::Client, u: &Url| {
            let mut out = http.request(req.method.clone(), u.clone());
            for n in SENT {
                if let Some(v) = req.headers.get(n) {
                    out = out.header(n, v);
                }
            }
            out
        };
        let mut r = match signed(call(&clients.feed, &at), o).send().await {
            Ok(r) => r,
            Err(e) => {
                return bad(format!(
                    "the feed {} does not answer: {}",
                    feed.name,
                    cause(&e)
                ));
            }
        };
        if o.credential.is_some() {
            Ear::new(app, &feed.id).status(r.status().as_u16());
        }
        if let Some(why) = refused(o, r.status()) {
            return refuse(host, StatusCode::FORBIDDEN, &why);
        }
        let mut back = None;
        let mut hops = 0;
        while r.status().is_redirection() && r.status() != StatusCode::NOT_MODIFIED {
            let to = r
                .headers()
                .get(header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .unwrap_or_default();
            let Some(u) = next(&at, to) else {
                return bad(format!(
                    "the feed {} redirects to an address that Ether does not follow",
                    feed.name
                ));
            };
            let to_host = u.host_str().unwrap_or_default().to_string();
            if self.reads(app, token, &u).await || public(&to_host) {
                back = Some(u);
                break;
            }
            if same_host(feed, &to_host) {
                return bad(format!(
                    "the feed {} redirects to a path that is not open to this project",
                    feed.name
                ));
            }
            if hops == HOPS {
                return bad(format!("the feed {} redirects too often", feed.name));
            }
            hops += 1;
            r = match call(&clients.storage, &u).send().await {
                Ok(r) => r,
                // The URL is signed: only its host is in the text.
                Err(e) => {
                    return bad(format!(
                        "the feed {} keeps this file on {to_host}, which does not answer: {}. If the host is in your own network, an owner adds it as a feed too",
                        feed.name,
                        cause(&e)
                    ));
                }
            };
            at = u;
        }
        let status = r.status();
        if hops > 0
            && back.is_none()
            && !status.is_success()
            && status != StatusCode::NOT_MODIFIED
            && status != StatusCode::RANGE_NOT_SATISFIABLE
        {
            return bad(format!(
                "the storage of the feed {} ({}) answers {}",
                feed.name,
                at.host_str().unwrap_or_default(),
                status.as_u16()
            ));
        }
        let mut h = HeaderMap::new();
        for n in BACK.into_iter().filter(|n| *n != "location") {
            for v in r.headers().get_all(n) {
                h.append(n, v.clone());
            }
        }
        if let Some(v) = back.and_then(|u| u.as_str().parse().ok()) {
            h.insert(header::LOCATION, v);
        }
        (status, h, Body::from_stream(r.bytes_stream())).into_response()
    }
}

fn same_host(f: &PrivateFeed, host: &str) -> bool {
    f.host.eq_ignore_ascii_case(host.trim_end_matches('.'))
}

/// Whether a run of `project` may read `f`.
fn may_read(f: &PrivateFeed, project: Option<&str>) -> bool {
    f.everywhere || project.is_some_and(|p| f.projects.iter().any(|x| x == p))
}

/// The feed for a path: the longest path wins, then a feed for chosen
/// projects, then the older one.
fn pick<'a>(on: &[&'a Open], project: Option<&str>, path: &str) -> Option<&'a Open> {
    on.iter()
        .filter(|o| may_read(&o.feed, project) && under(path, o.feed.path.as_deref()))
        .min_by_key(|o| {
            let path = o.feed.path.as_deref().map_or(0, str::len);
            (
                std::cmp::Reverse(path),
                o.feed.everywhere,
                o.feed.created,
                o.feed.id.clone(),
            )
        })
        .copied()
}

/// Whether `path`, as the client sent it, is `prefix` or under it. The feed
/// decodes the path too, so one that could name another place after that is
/// under no prefix.
fn under(path: &str, prefix: Option<&str>) -> bool {
    let Ok(decoded) = percent_decode_str(path).decode_utf8() else {
        return false;
    };
    if !path.starts_with('/')
        || decoded.contains(['%', '\\'])
        || decoded.chars().any(char::is_control)
        || decoded.split('/').any(|s| s == "." || s == "..")
    {
        return false;
    }
    // Segment by segment: `%2f` does not end one.
    let mut segs = path[1..]
        .split('/')
        .map(|s| percent_decode_str(s).decode_utf8_lossy());
    prefix
        .unwrap_or_default()
        .split('/')
        .skip(1)
        .all(|want| segs.next().is_some_and(|s| s.eq_ignore_ascii_case(want)))
}

/// The address of a redirect: HTTPS on a name, with no port and no user.
fn next(at: &Url, to: &str) -> Option<Url> {
    let u = at.join(to).ok()?;
    let named = u
        .host_str()
        .is_some_and(|h| !h.starts_with('[') && h.parse::<IpAddr>().is_err());
    (!to.is_empty()
        && u.scheme() == "https"
        && u.port().is_none()
        && u.username().is_empty()
        && u.password().is_none()
        && named)
        .then_some(u)
}

fn signed(req: reqwest::RequestBuilder, o: &Open) -> reqwest::RequestBuilder {
    match (o.feed.auth, &o.credential) {
        (FeedAuth::Bearer, Some(c)) => req.bearer_auth(c),
        (FeedAuth::Basic, Some(c)) => {
            req.basic_auth(o.feed.user.as_deref().unwrap_or_default(), Some(c))
        }
        _ => req,
    }
}

/// Why the feed did not take the credential.
fn refused(o: &Open, status: StatusCode) -> Option<String> {
    let name = &o.feed.name;
    match (status.as_u16(), o.credential.is_some()) {
        (401, true) => Some(format!(
            "the feed {name} refuses the credential of Ether (401): an owner gives a new one in Settings, Private packages"
        )),
        (401, false) => Some(format!(
            "the feed {name} wants a credential, and Ether has none for it: an owner adds the feed again in Settings, Private packages"
        )),
        (403, _) => Some(format!(
            "the feed {name} does not let Ether read this package (403): the account of the credential needs the right to read it"
        )),
        _ => None,
    }
}

/// The last cause of an error of a call: the first ones say only that the
/// call failed. With no URL, which can be signed.
fn cause(e: &reqwest::Error) -> String {
    let mut at: &dyn std::error::Error = e;
    while let Some(s) = at.source() {
        at = s;
    }
    match at.downcast_ref::<reqwest::Error>() {
        Some(_) if e.is_timeout() => "no answer in time".into(),
        Some(_) => "the call failed".into(),
        None => at.to_string(),
    }
}

/// Finds only public addresses: a feed must not send the node to a service
/// in the network of the node.
struct PublicOnly;

impl reqwest::dns::Resolve for PublicOnly {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        Box::pin(async move {
            let all = tokio::net::lookup_host((name.as_str(), 0)).await?;
            let public: Vec<SocketAddr> = all.filter(|a| is_public(a.ip())).collect();
            if public.is_empty() {
                return Err("its address is not public".into());
            }
            Ok(Box::new(public.into_iter()) as reqwest::dns::Addrs)
        })
    }
}

fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(a) => {
            let [x, y, z, _] = a.octets();
            !(a.is_private()
                || a.is_loopback()
                || a.is_link_local()
                || a.is_multicast()
                || x == 0
                || x >= 240
                || (x == 100 && (64..128).contains(&y))
                || (x == 192 && y == 0 && z == 0)
                || (x == 198 && (y == 18 || y == 19))
                // The platform service of an Azure machine.
                || a == Ipv4Addr::new(168, 63, 129, 16))
        }
        IpAddr::V6(a) => {
            let s = a.segments();
            // An IPv4 address in an IPv6 one: mapped, NAT64 and 6to4.
            let v4 = |hi: u16, lo: u16| {
                let ([a, b], [c, d]) = (hi.to_be_bytes(), lo.to_be_bytes());
                is_public(Ipv4Addr::new(a, b, c, d).into())
            };
            match s {
                [0, 0, 0, 0, 0, 0xffff, h, l] | [0x64, 0xff9b, 0, 0, 0, 0, h, l] => v4(h, l),
                [0x2002, h, l, ..] => v4(h, l),
                // Global unicast, without the ranges for tunnels and tests.
                _ => s[0] & 0xe000 == 0x2000 && !(s[0] == 0x2001 && s[1] < 0x200),
            }
        }
    }
}

// ---- The settings ----

fn certs(pem: &str) -> Result<Vec<reqwest::Certificate>, String> {
    const FORM: &str = "the certificate must be text in PEM form, with -----BEGIN CERTIFICATE-----";
    if pem.contains("PRIVATE KEY") {
        return Err("this has a private key: give only the certificate of the authority".into());
    }
    if pem.len() > MAX_CA {
        return Err("the certificate is too large: give only the authority of the feed".into());
    }
    match reqwest::Certificate::from_pem_bundle(pem.as_bytes()) {
        Ok(c) if !c.is_empty() => Ok(c),
        _ => Err(FORM.into()),
    }
}

fn checked_path(path: &str) -> Result<Option<String>, String> {
    let p = path.trim().trim_matches('/');
    if p.is_empty() {
        return Ok(None);
    }
    let good = |s: &str| {
        !s.is_empty()
            && s != "."
            && s != ".."
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || "-._~@+".contains(c))
    };
    if !p.split('/').all(good) {
        return Err(format!(
            "{path:?} is not a path: give for example /packages/npm, with no address and no spaces"
        ));
    }
    Ok(Some(format!("/{p}")))
}

fn checked_host(host: &str) -> Result<String, String> {
    let h = host.trim().trim_end_matches('.').to_ascii_lowercase();
    if h.starts_with("*.") {
        return Err("a private feed has one full host name, with no *".into());
    }
    ether_config::feeds::check_host(&h)?;
    Ok(h)
}

fn checked_credential(auth: FeedAuth, c: &str) -> Result<Option<String>, String> {
    let c = c.trim();
    match auth {
        FeedAuth::None if c.is_empty() => Ok(None),
        FeedAuth::None => Err("a feed with no sign-in takes no credential".into()),
        _ if c.is_empty() => Err("give the token or the password".into()),
        _ if c.len() > MAX_CREDENTIAL || !c.chars().all(|c| (' '..='~').contains(&c)) => {
            Err("this is not a token or a password that a feed can take".into())
        }
        _ => Ok(Some(c.into())),
    }
}

fn checked_user(auth: FeedAuth, user: &str) -> Result<Option<String>, String> {
    let u = user.trim();
    match auth {
        FeedAuth::Basic if u.is_empty() => Err("give the user name".into()),
        FeedAuth::Basic if u.contains(':') || u.chars().any(char::is_control) => {
            Err("a user name has no colon".into())
        }
        FeedAuth::Basic => Ok(Some(u.into())),
        _ => Ok(None),
    }
}

fn checked_name(name: &str) -> Result<String, String> {
    let n = name.trim();
    if n.is_empty() || n.chars().count() > 80 || n.chars().any(char::is_control) {
        return Err("give the feed a name of at most 80 characters".into());
    }
    Ok(n.into())
}

/// The projects of the choice that exist.
async fn checked_projects(
    app: &Core,
    everywhere: bool,
    projects: &[String],
) -> Result<Vec<String>, Fail> {
    if everywhere {
        return Ok(Vec::new());
    }
    let team = app
        .deployment()
        .await?
        .map(|d| d.team_space)
        .unwrap_or_default();
    let all = app.spaces.every::<Project>(&team, None).await?;
    let out: Vec<String> = all
        .into_iter()
        .map(|p| p.id)
        .filter(|id| projects.contains(id))
        .collect();
    if out.is_empty() {
        return Err(bad("choose one project or more, or every project"));
    }
    Ok(out)
}

fn owner(p: &Person) -> Result<(), Fail> {
    if p.owner {
        Ok(())
    } else {
        Err(forbidden("only an owner can see and change private feeds"))
    }
}

#[derive(Deserialize, ToSchema)]
pub struct NewPrivateFeed {
    pub name: String,
    /// One full host name, for example `npm.pkg.github.com`.
    pub host: String,
    /// Only the paths under this one. None or empty: every path.
    pub path: Option<String>,
    pub auth: FeedAuth,
    /// The user name, for `basic`.
    pub user: Option<String>,
    /// The token or the password. No answer has it.
    pub credential: Option<String>,
    /// The certificate authority of the feed (PEM), if it is not a public one.
    pub ca: Option<String>,
    /// Every run may read the feed, also a personal chat.
    #[serde(default)]
    pub everywhere: bool,
    /// The projects whose runs may read the feed.
    #[serde(default)]
    pub projects: Vec<String>,
}

/// The host and the kind of the sign-in stay: a credential must not go to
/// another host than the one that it was given for.
#[derive(Deserialize, ToSchema)]
pub struct PrivateFeedPatch {
    pub name: Option<String>,
    /// An empty text opens every path.
    pub path: Option<String>,
    pub user: Option<String>,
    /// A new token or password.
    pub credential: Option<String>,
    /// An empty text removes it.
    pub ca: Option<String>,
    pub everywhere: Option<bool>,
    pub projects: Option<Vec<String>>,
}

/// What a feed answered to the check.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum FeedCheckResult {
    /// The feed answers, and it did not refuse the credential.
    Good,
    /// The feed refuses the credential.
    Refused,
    /// The certificate of the feed is not from a known authority.
    Certificate,
    NoAnswer,
}

#[derive(Serialize, ToSchema)]
pub struct FeedCheck {
    pub result: FeedCheckResult,
    /// The HTTP status, if there was an answer.
    pub status: Option<u16>,
    /// What to do, in words.
    pub text: String,
}

/// Where the requests run.
pub const FORWARD: &[ether_http::Rule] = &[
    // This node calls the feed.
    ether_http::Rule {
        paths: &["/private-feeds/*/check"],
        runs: ether_http::Runs::Here,
    },
    ether_http::Rule {
        paths: &["/private-feeds/**"],
        runs: ether_http::Runs::Leader {
            cap: Some(CAP_PRIVATE_FEEDS),
        },
    },
];

pub(crate) fn routes() -> OpenApiRouter<Arc<App>> {
    OpenApiRouter::new()
        .routes(routes!(list_private_feeds, add_private_feed))
        .routes(routes!(change_private_feed, remove_private_feed))
        .routes(routes!(check_private_feed))
}

/// The private package feeds, with no credential.
#[utoipa::path(get, path = "/private-feeds", tag = "feeds",
    responses((status = 200, body = Vec<PrivateFeed>), (status = 403, body = ApiError)))]
async fn list_private_feeds(State(app): S, Me(p): Me) -> R<Vec<PrivateFeed>> {
    owner(&p)?;
    Ok(Json(app.spaces.every(DEPLOYMENT, None).await?))
}

/// Connects a private package feed. Runs that start later can read it.
#[utoipa::path(post, path = "/private-feeds", tag = "feeds", request_body = NewPrivateFeed,
    responses((status = 200, body = PrivateFeed), (status = 400, body = ApiError), (status = 403, body = ApiError)))]
async fn add_private_feed(
    State(app): S,
    Me(p): Me,
    Json(b): Json<NewPrivateFeed>,
) -> R<PrivateFeed> {
    owner(&p)?;
    let text = |t: &Option<String>| t.clone().unwrap_or_default();
    let credential = checked_credential(b.auth, &text(&b.credential)).map_err(bad)?;
    let ca = checked_ca(&app, &text(&b.ca)).map_err(bad)?;
    let feed = PrivateFeed {
        id: new_id("pf"),
        name: checked_name(&b.name).map_err(bad)?,
        host: checked_host(&b.host).map_err(bad)?,
        path: checked_path(&text(&b.path)).map_err(bad)?,
        auth: b.auth,
        user: checked_user(b.auth, &text(&b.user)).map_err(bad)?,
        ca,
        everywhere: b.everywhere,
        projects: checked_projects(&app, b.everywhere, &b.projects).await?,
        created: now_ms(),
    };
    // The credential first: a feed is never there without it.
    if let Some(c) = &credential {
        app.set_secret(&feed.id, c).await?;
    }
    app.spaces.put(DEPLOYMENT, &feed).await?;
    app.private_feeds.forget();
    Ok(Json(feed))
}

fn checked_ca(app: &App, ca: &str) -> Result<Option<String>, String> {
    let ca = ca.trim();
    if ca.is_empty() {
        return Ok(None);
    }
    // The clients must take it, so no run finds out first.
    app.private_feeds.clients(Some(ca))?;
    Ok(Some(ca.into()))
}

async fn one(app: &Core, id: &str) -> Result<PrivateFeed, Fail> {
    app.spaces
        .get::<PrivateFeed>(DEPLOYMENT, id)
        .await?
        .ok_or_else(|| not_found("private feed"))
}

/// Changes a private feed, or gives it a new credential.
#[utoipa::path(patch, path = "/private-feeds/{id}", tag = "feeds", params(("id" = String, Path)), request_body = PrivateFeedPatch,
    responses((status = 200, body = PrivateFeed), (status = 400, body = ApiError), (status = 403, body = ApiError), (status = 404, body = ApiError)))]
async fn change_private_feed(
    State(app): S,
    Me(p): Me,
    Path(id): Path<String>,
    Json(b): Json<PrivateFeedPatch>,
) -> R<PrivateFeed> {
    owner(&p)?;
    let mut f = one(&app, &id).await?;
    if let Some(n) = &b.name {
        f.name = checked_name(n).map_err(bad)?;
    }
    if let Some(x) = &b.path {
        f.path = checked_path(x).map_err(bad)?;
    }
    if let Some(u) = &b.user {
        f.user = checked_user(f.auth, u).map_err(bad)?;
    }
    if let Some(ca) = &b.ca {
        f.ca = checked_ca(&app, ca).map_err(bad)?;
    }
    if b.everywhere.is_some() || b.projects.is_some() {
        f.everywhere = b.everywhere.unwrap_or(f.everywhere);
        let chosen = b.projects.as_ref().unwrap_or(&f.projects);
        f.projects = checked_projects(&app, f.everywhere, chosen).await?;
    }
    if let Some(c) = &b.credential
        && let Some(c) = checked_credential(f.auth, c).map_err(bad)?
    {
        app.set_secret(&f.id, &c).await?;
    }
    app.spaces.put(DEPLOYMENT, &f).await?;
    app.private_feeds.forget();
    app.problems.wake();
    Ok(Json(f))
}

/// Removes a private feed and its credential. Runs cannot read it any more,
/// also those that run now.
#[utoipa::path(delete, path = "/private-feeds/{id}", tag = "feeds", params(("id" = String, Path)),
    responses((status = 204), (status = 403, body = ApiError)))]
async fn remove_private_feed(
    State(app): S,
    Me(p): Me,
    Path(id): Path<String>,
) -> Result<StatusCode, Fail> {
    owner(&p)?;
    // The ID of another object must not delete that one's secret.
    if app
        .spaces
        .get::<PrivateFeed>(DEPLOYMENT, &id)
        .await?
        .is_none()
    {
        return Ok(StatusCode::NO_CONTENT);
    }
    for kind in ["secret", "privatefeed"] {
        let cmd = Cmd::Delete {
            kind: kind.into(),
            id: id.clone(),
        };
        app.spaces.write(DEPLOYMENT, cmd).await?;
    }
    app.private_feeds.forget();
    app.problems.wake();
    Ok(StatusCode::NO_CONTENT)
}

/// Calls the feed one time from this node, with its credential.
#[utoipa::path(post, path = "/private-feeds/{id}/check", tag = "feeds", params(("id" = String, Path)),
    responses((status = 200, body = FeedCheck), (status = 403, body = ApiError), (status = 404, body = ApiError)))]
async fn check_private_feed(State(app): S, Me(p): Me, Path(id): Path<String>) -> R<FeedCheck> {
    owner(&p)?;
    let feed = one(&app, &id).await?;
    let credential = match feed.auth {
        FeedAuth::None => None,
        _ => app.secret(&feed.id).await?,
    };
    let o = Open { feed, credential };
    let c = app
        .private_feeds
        .clients(o.feed.ca.as_deref())
        .map_err(bad)?;
    let path = o.feed.path.clone().unwrap_or_default();
    let mut said = None;
    // Many feeds have no page at their root: the index of NuGet is next.
    for tail in ["/", "/index.json"] {
        let url = format!("https://{}{path}{tail}", o.feed.host);
        let call = signed(c.feed.get(url).timeout(CHECK_LIMIT), &o);
        match call.send().await {
            Ok(r) => {
                let s = r.status();
                said = Some(s);
                if s.is_success() || refused(&o, s).is_some() {
                    break;
                }
            }
            Err(e) => return Ok(Json(no_answer(&o.feed, &cause(&e)))),
        }
    }
    let status = said.expect("a feed was called");
    if o.credential.is_some() {
        Ear::new(&app, &o.feed.id).status(status.as_u16());
    }
    let (result, text) = match refused(&o, status) {
        Some(_) if o.credential.is_none() => (
            FeedCheckResult::Refused,
            "The feed wants a sign-in. Remove it, and add it with a token or a password.".into(),
        ),
        Some(_) => (
            FeedCheckResult::Refused,
            format!(
                "The feed refuses the credential ({}). Give a new one that may read packages.",
                status.as_u16()
            ),
        ),
        None if status.is_success() => (
            FeedCheckResult::Good,
            "The feed takes the credential.".into(),
        ),
        // Not proof: a feed can answer 404 to everybody.
        None => (
            FeedCheckResult::Good,
            format!(
                "The feed answers ({}) and does not refuse the credential. A run that gets a package is the full proof.",
                status.as_u16()
            ),
        ),
    };
    Ok(Json(FeedCheck {
        result,
        status: Some(status.as_u16()),
        text,
    }))
}

fn no_answer(f: &PrivateFeed, why: &str) -> FeedCheck {
    let trust = why.contains("certificate") || why.contains("UnknownIssuer");
    let (result, text) = if trust {
        (
            FeedCheckResult::Certificate,
            format!(
                "Ether does not trust the certificate of {} ({why}). Add the certificate authority of your company to this feed.",
                f.host
            ),
        )
    } else {
        (
            FeedCheckResult::NoAnswer,
            format!("{} does not answer: {why}", f.host),
        )
    };
    FeedCheck {
        result,
        status: None,
        text,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn open(id: &str, path: Option<&str>, projects: &[&str]) -> Open {
        Open {
            feed: PrivateFeed {
                id: id.into(),
                name: id.into(),
                host: "packages.example.com".into(),
                path: path.map(String::from),
                auth: FeedAuth::Bearer,
                user: None,
                ca: None,
                everywhere: projects.is_empty(),
                projects: projects.iter().map(|p| p.to_string()).collect(),
                created: 1,
            },
            credential: Some("t".into()),
        }
    }

    #[test]
    fn a_run_gets_the_closest_feed_that_its_project_may_read() {
        let l = [
            open("all", None, &[]),
            open("web", None, &["web"]),
            open("deep", Some("/team/npm"), &["web"]),
        ];
        let on: Vec<&Open> = l.iter().collect();
        let of = |p: Option<&str>, path: &str| pick(&on, p, path).map(|o| o.feed.id.as_str());
        assert_eq!(of(Some("web"), "/Team/npm/x"), Some("deep"));
        assert_eq!(of(Some("web"), "/team/npmx"), Some("web"));
        assert_eq!(of(Some("api"), "/team/npm/x"), Some("all"));
        assert_eq!(of(None, "/x"), Some("all"));
        let only = [&l[1]];
        assert!(pick(&only, Some("api"), "/x").is_none());
        assert!(pick(&only, None, "/x").is_none());
    }

    #[test]
    fn a_path_cannot_leave_the_feed() {
        let feed = Some("/team/npm");
        for p in [
            "/team/npm",
            "/team/npm/",
            "/team/npm/@a%2fui",
            "/%74eam/npm/x",
        ] {
            assert!(under(p, feed), "{p}");
        }
        for p in [
            "/team",
            "/team/npm2/x",
            "/team%2fnpm/x",
            "//team/npm/x",
            "/team/npm/../secret",
            "/team/npm/%2e%2e/secret",
            "/team/npm/%252e%252e/secret",
            "/team/npm/..%5csecret",
            "/team/npm/a%0d%0ab",
            "team/npm/x",
        ] {
            assert!(!under(p, feed), "{p}");
        }
        assert!(under("/x", None) && !under("/a/../x", None));
    }

    #[test]
    fn a_redirect_is_https_on_a_name() {
        let at = Url::parse("https://packages.example.com/npm/x").unwrap();
        let ok = |to: &str| next(&at, to).map(String::from);
        assert_eq!(ok("/y").as_deref(), Some("https://packages.example.com/y"));
        assert!(ok("https://files.example.net/a?sig=1").is_some());
        for to in [
            "",
            "http://files.example.net/a",
            "https://files.example.net:8443/a",
            "https://u@files.example.net/a",
            "https://:p@files.example.net/a",
            "https://169.254.169.254/metadata",
            "https://0x7f000001/",
            "https://[::1]/",
            "file:///etc/passwd",
        ] {
            assert_eq!(ok(to), None, "{to}");
        }
    }

    #[test]
    fn only_public_addresses_are_public() {
        for a in ["8.8.8.8", "140.82.112.3", "2606:4700::1", "::ffff:8.8.8.8"] {
            assert!(is_public(a.parse().unwrap()), "{a}");
        }
        for a in [
            "0.0.0.0",
            "10.0.0.1",
            "100.64.0.1",
            "127.0.0.1",
            "168.63.129.16",
            "169.254.169.254",
            "172.16.0.1",
            "192.168.1.1",
            "198.18.0.1",
            "224.0.0.1",
            "255.255.255.255",
            "::",
            "::1",
            "fc00::1",
            "fd12::1",
            "fe80::1",
            "ff02::1",
            "2001::1",
            "::ffff:10.0.0.1",
            "::7f00:1",
            "64:ff9b::a9fe:a9fe",
            "2002:7f00:1::1",
        ] {
            assert!(!is_public(a.parse().unwrap()), "{a}");
        }
    }

    #[test]
    fn the_settings_say_what_is_wrong() {
        assert_eq!(checked_path(" /a/b/ ").unwrap().as_deref(), Some("/a/b"));
        assert_eq!(checked_path("/").unwrap(), None);
        for p in ["/a//b", "/a/../b", "/a b", "/a?x", "https://x/y", "/a%2fb"] {
            assert!(checked_path(p).is_err(), "{p}");
        }
        assert_eq!(
            checked_host(" NPM.pkg.github.com. ").unwrap(),
            "npm.pkg.github.com"
        );
        for h in [
            "*.example.com",
            "github.com",
            "api.github.com",
            "dev.azure.com",
            "localhost",
            "10.0.0.1",
            "a.example.com:8443",
            "https://a.example.com",
        ] {
            assert!(checked_host(h).is_err(), "{h}");
        }
        assert!(checked_credential(FeedAuth::Bearer, " ").is_err());
        assert!(checked_credential(FeedAuth::Bearer, "a\nb").is_err());
        assert!(checked_credential(FeedAuth::None, "x").is_err());
        assert!(checked_user(FeedAuth::Basic, "a:b").is_err());
        assert!(certs("-----BEGIN PRIVATE KEY-----").is_err());
        assert!(certs("text").is_err());
    }
}
