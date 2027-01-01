//! Private package feeds that an owner connects with a credential (GitHub
//! Packages, a company's own server). A sandbox reads them through the
//! egress gateway of `ether`, and no credential is in the sandbox.
//!
//! **Who reads.** One stored credential per feed, with the right to read only.
//! It is not the identity of the run: GitHub Packages takes only a classic
//! personal access token, and other servers have accounts of their own. So
//! the owner says which projects may read a feed
//! ([`PrivateFeed::projects`]), and the gateway holds each call to that. The
//! feeds of Azure Artifacts need no such credential ([`AdoFeeds`](crate::AdoFeeds)).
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
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::extract::Request;
use axum::http::{HeaderMap, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use percent_encoding::percent_decode_str;
use reqwest::Url;

use ether_core::Core;
use ether_core::spaces::Res;
use ether_data::model::DEPLOYMENT;
use ether_data::types::{
    FeedAuth, PrivateFeed, PublicHost, PublicHostChange, PublicPreset, PublicPresetChange, Run,
};
use ether_egress::public::PublicOnly;
use ether_egress::settings::ruled::host_matches;
use ether_egress::settings::{EgressConfig, FeedHost, feeds};
use ether_egress::{PublicHostCheck, PublicHostDecision, Reader, refuse};
use ether_http::{Gate, HasGate};

use crate::wire::{BACK, SENT};

/// How long a node uses the feeds that it read. A change on this node counts
/// at once.
const KNOWN_FOR: Duration = Duration::from_secs(5);
/// The most redirects that the gateway follows for one file.
const HOPS: usize = 3;
const MAX_CA: usize = 64 * 1024;

/// A feed with its credential.
#[derive(Clone)]
pub struct Open {
    pub(crate) feed: PrivateFeed,
    pub(crate) credential: Option<String>,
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

/// Current deployment-space choices that the gateway reads on each call.
struct PublicChoices {
    hosts: Vec<PublicHost>,
    presets: Vec<PublicPreset>,
}

impl PublicChoices {
    /// Whether a host or a preset is open for some projects only.
    fn for_projects(&self) -> bool {
        self.hosts.iter().any(|row| !row.projects.is_empty())
            || self.presets.iter().any(|row| !row.projects.is_empty())
    }
}

/// The preset choice and attribution shown on Network access.
#[derive(Clone, Debug)]
pub struct PublicPresetState {
    pub preset: String,
    pub hosts: Vec<String>,
    pub default_enabled: bool,
    pub enabled: bool,
    pub projects: Vec<String>,
    pub source: &'static str,
    pub changed_by_name: Option<String>,
    pub updated: Option<u64>,
}

/// The clients of one certificate authority: to the feed, and to its storage.
#[derive(Clone)]
pub(crate) struct Clients {
    pub(crate) feed: reqwest::Client,
    storage: reqwest::Client,
}

/// The private feeds, as one node uses them: the state of the routes, and what
/// the egress gateway asks.
pub struct PrivateFeeds {
    pub(crate) core: Arc<Core>,
    gate: Arc<Gate>,
    known: Mutex<Option<(Instant, Arc<Vec<Open>>)>>,
    public_known: Mutex<Option<(Instant, Arc<PublicChoices>)>>,
    /// One change of the public hosts at a time. Each route reads a record and
    /// writes it again, and two at once could bring back a closed project.
    pub(crate) public_writes: tokio::sync::Mutex<()>,
    /// The projects of the runs that read now.
    projects: Mutex<HashMap<Reader, (Instant, Option<String>)>>,
    clients: Mutex<HashMap<Option<String>, Clients>>,
    /// `egress.resolve` of the node's settings.
    resolve: BTreeMap<String, SocketAddr>,
    /// The node's starting values for public hosts and its explicit lock.
    public_config: PublicFeedsConfig,
}

impl HasGate for PrivateFeeds {
    fn gate(&self) -> &Gate {
        &self.gate
    }
}

pub struct PublicFeedsConfig {
    pub locked: bool,
    pub packages: String,
    pub feeds: Vec<FeedHost>,
}

impl From<&EgressConfig> for PublicFeedsConfig {
    fn from(config: &EgressConfig) -> Self {
        PublicFeedsConfig {
            locked: config.locked,
            packages: config.packages.clone(),
            feeds: config.feeds.clone(),
        }
    }
}

impl PrivateFeeds {
    /// `gate` is the one of the node. `resolve` has the addresses of feeds that
    /// the DNS of the node does not know.
    pub fn new(
        core: Arc<Core>,
        gate: Arc<Gate>,
        resolve: BTreeMap<String, SocketAddr>,
    ) -> Arc<PrivateFeeds> {
        Self::with_public_hosts(
            core,
            gate,
            resolve,
            PublicFeedsConfig {
                locked: false,
                packages: "none".into(),
                feeds: Vec::new(),
            },
        )
    }

    /// Constructs the feed service with the deployment's public host policy.
    pub fn with_public_hosts(
        core: Arc<Core>,
        gate: Arc<Gate>,
        resolve: BTreeMap<String, SocketAddr>,
        public_config: PublicFeedsConfig,
    ) -> Arc<PrivateFeeds> {
        Arc::new(PrivateFeeds {
            core,
            gate,
            known: Default::default(),
            public_known: Default::default(),
            public_writes: Default::default(),
            projects: Default::default(),
            clients: Default::default(),
            resolve,
            public_config,
        })
    }

    /// After a change on this node.
    pub(crate) fn forget(&self) {
        *self.known.lock().expect("lock") = None;
    }

    /// After an owner changes public host or preset settings on this node.
    pub(crate) fn forget_public(&self) {
        *self.public_known.lock().expect("lock") = None;
    }

    async fn all(&self) -> Res<Arc<Vec<Open>>> {
        if let Some((at, l)) = &*self.known.lock().expect("lock")
            && at.elapsed() < KNOWN_FOR
        {
            return Ok(l.clone());
        }
        let at = Instant::now();
        let mut out = Vec::new();
        for feed in self
            .core
            .spaces
            .every::<PrivateFeed>(DEPLOYMENT, None)
            .await?
        {
            let credential = match feed.auth {
                FeedAuth::None => None,
                _ => self.core.secret(&feed.id).await?,
            };
            out.push(Open { feed, credential });
        }
        let out = Arc::new(out);
        *self.known.lock().expect("lock") = Some((at, out.clone()));
        Ok(out)
    }

    async fn public_choices(&self) -> Res<Arc<PublicChoices>> {
        if let Some((at, choices)) = &*self.public_known.lock().expect("lock")
            && at.elapsed() < KNOWN_FOR
        {
            return Ok(choices.clone());
        }
        let at = Instant::now();
        let (hosts, presets) = tokio::try_join!(
            self.core.spaces.every::<PublicHost>(DEPLOYMENT, None),
            self.core.spaces.every::<PublicPreset>(DEPLOYMENT, None),
        )?;
        let choices = Arc::new(PublicChoices { hosts, presets });
        *self.public_known.lock().expect("lock") = Some((at, choices.clone()));
        Ok(choices)
    }

    async fn project_of(&self, reader: Option<&Reader>) -> Res<Option<String>> {
        let Some(reader) = reader else {
            return Ok(None);
        };
        if let Some((at, p)) = self.projects.lock().expect("lock").get(reader)
            && at.elapsed() < KNOWN_FOR
        {
            return Ok(p.clone());
        }
        let run = self.core.spaces.get::<Run>(&reader.space, &reader.run);
        let project = run.await?.and_then(|r| r.project);
        let mut known = self.projects.lock().expect("lock");
        known.retain(|_, (at, _)| at.elapsed() < KNOWN_FOR);
        known.insert(reader.clone(), (Instant::now(), project.clone()));
        Ok(project)
    }

    /// The project, if public hosts can be open for it: it exists and is not
    /// archived.
    async fn active_project(&self, project: Option<String>) -> Res<Option<String>> {
        let Some(project) = project else {
            return Ok(None);
        };
        let team = self
            .core
            .deployment()
            .await?
            .map(|d| d.team_space)
            .unwrap_or_default();
        let project = self
            .core
            .spaces
            .get::<ether_data::types::Project>(&team, &project)
            .await?;
        Ok(project
            .filter(|project| project.archived.is_none())
            .map(|project| project.id))
    }

    /// Whether deployment configuration explicitly locks the network page.
    pub fn public_hosts_locked(&self) -> bool {
        self.public_config.locked
    }

    /// The explicit host rules that remain set by the deployment.
    pub fn configured_public_feeds(&self) -> Vec<FeedHost> {
        let mut out = self.public_config.feeds.clone();
        for host in feeds::explicit_hosts(&self.public_config.packages).unwrap_or_default() {
            if !out.iter().any(|feed| feed.host.eq_ignore_ascii_case(&host)) {
                out.push(FeedHost {
                    host,
                    path: None,
                    upstream: None,
                });
            }
        }
        out
    }

    /// Whether an explicit deployment feed is responsible for `host`.
    pub fn configured_public_host(&self, host: &str) -> bool {
        self.configured_public_feeds()
            .iter()
            .any(|feed| host_matches(&feed.host, host))
    }

    /// Whether a preset is enabled in the node's initial package setting.
    pub fn default_preset_enabled(&self, preset: &str) -> bool {
        feeds::selected_presets(&self.public_config.packages)
            .unwrap_or_default()
            .contains(&preset)
    }

    /// The deployment's initial package setting.
    pub fn package_setting(&self) -> &str {
        &self.public_config.packages
    }

    /// Every owner-added public host, including closed entries.
    pub async fn public_hosts(&self) -> Res<Vec<PublicHost>> {
        Ok(self.public_choices().await?.hosts.clone())
    }

    /// The owner's saved choices for presets.
    pub async fn public_presets(&self) -> Res<Vec<PublicPreset>> {
        Ok(self.public_choices().await?.presets.clone())
    }

    fn preset_states(&self, choices: &PublicChoices) -> Vec<PublicPresetState> {
        let saved = &choices.presets;
        let defaults = feeds::selected_presets(&self.public_config.packages).unwrap_or_default();
        feeds::PRESETS
            .iter()
            .map(|preset| {
                let choice = saved.iter().find(|row| row.preset == preset.name);
                // A new preset can have a host that an owner closed earlier, or
                // opened for some projects only. An update does not open it.
                let limited = choices.hosts.iter().any(|row| {
                    !row.active && preset.hosts.iter().any(|(h, _)| host_matches(h, &row.host))
                });
                let default_enabled =
                    defaults.contains(&preset.name) && (self.public_config.locked || !limited);
                let enabled = if self.public_config.locked {
                    default_enabled
                } else {
                    choice.map_or(default_enabled, |row| row.enabled)
                };
                PublicPresetState {
                    preset: preset.name.into(),
                    hosts: preset
                        .hosts
                        .iter()
                        .map(|(host, path)| match path {
                            Some(path) => format!("{host}{path}"),
                            None => (*host).into(),
                        })
                        .collect(),
                    default_enabled,
                    enabled,
                    projects: if self.public_config.locked || enabled {
                        Vec::new()
                    } else {
                        choice.map(|row| row.projects.clone()).unwrap_or_default()
                    },
                    source: if self.public_config.locked {
                        "deployment"
                    } else if choice.is_some() {
                        "page"
                    } else {
                        "default"
                    },
                    changed_by_name: if self.public_config.locked {
                        None
                    } else {
                        choice.map(|row| row.changed_by_name.clone())
                    },
                    updated: if self.public_config.locked {
                        None
                    } else {
                        choice.map(|row| row.updated)
                    },
                }
            })
            .collect()
    }

    /// Current preset choices, calculated from the node defaults and saved owner changes.
    pub async fn public_preset_states(&self) -> Res<Vec<PublicPresetState>> {
        let choices = self.public_choices().await?;
        Ok(self.preset_states(&choices))
    }

    /// Every immutable public-host change, newest first.
    pub async fn public_host_changes(&self) -> Res<Vec<PublicHostChange>> {
        let mut changes = self
            .core
            .spaces
            .every::<PublicHostChange>(DEPLOYMENT, None)
            .await?;
        changes.sort_by_key(|change| std::cmp::Reverse(change.created));
        Ok(changes)
    }

    /// Every immutable preset change, newest first.
    pub async fn public_preset_changes(&self) -> Res<Vec<PublicPresetChange>> {
        let mut changes = self
            .core
            .spaces
            .every::<PublicPresetChange>(DEPLOYMENT, None)
            .await?;
        changes.sort_by_key(|change| std::cmp::Reverse(change.created));
        Ok(changes)
    }

    /// All current public-host records, including closed hosts.
    pub async fn public_host_records(&self) -> Res<Vec<PublicHost>> {
        self.public_hosts().await
    }

    /// Package feeds that the deployment and current preset choices allow.
    pub async fn effective_public_feeds(&self, project: Option<&str>) -> Res<Vec<FeedHost>> {
        let choices = self.public_choices().await?;
        let states = self.preset_states(&choices);
        let enabled = states
            .iter()
            .filter(|state| {
                state.enabled || project.is_some_and(|id| state.projects.iter().any(|p| p == id))
            })
            .map(|state| state.preset.as_str())
            .collect::<Vec<_>>();
        let mut out = self.configured_public_feeds();
        for feed in feeds::parse(&enabled.join(",")).unwrap_or_default() {
            if !out
                .iter()
                .any(|old| old.host.eq_ignore_ascii_case(&feed.host))
            {
                out.push(feed);
            }
        }
        if !self.public_config.locked {
            for host in choices.hosts.iter().filter(|host| {
                host.active || project.is_some_and(|id| host.projects.iter().any(|p| p == id))
            }) {
                if !out
                    .iter()
                    .any(|feed| feed.host.eq_ignore_ascii_case(&host.host))
                {
                    out.push(FeedHost {
                        host: host.host.clone(),
                        path: None,
                        upstream: None,
                    });
                }
            }
        }
        Ok(out)
    }

    /// The current public package host names, for Settings and new sandboxes.
    pub async fn public_host_names(&self) -> Res<Vec<String>> {
        self.public_host_names_for(None).await
    }

    /// The public hosts available to one project, or to projectless runs.
    pub async fn public_host_names_for(&self, project: Option<&str>) -> Res<Vec<String>> {
        let project = self.active_project(project.map(str::to_string)).await?;
        Ok(self
            .effective_public_feeds(project.as_deref())
            .await?
            .into_iter()
            .map(|feed| feed.host)
            .collect())
    }

    /// The live public-host choice that the gateway applies to `host`.
    pub async fn public_host(
        &self,
        host: &str,
        reader: Option<&Reader>,
    ) -> Res<PublicHostDecision> {
        if self.public_config.locked || self.configured_public_host(host) {
            return Ok(PublicHostDecision::Configured);
        }
        let choices = self.public_choices().await?;
        // Most deployments have no choice for one project: no lookup then.
        let project = if choices.for_projects() {
            self.active_project(self.project_of(reader).await?).await?
        } else {
            None
        };
        let states = self.preset_states(&choices);
        let matching: Vec<&str> = feeds::PRESETS
            .iter()
            .filter(|preset| {
                preset
                    .hosts
                    .iter()
                    .any(|(pattern, _)| host_matches(pattern, host))
            })
            .map(|preset| preset.name)
            .collect();
        let normalized = host.trim_end_matches('.');
        let row = choices
            .hosts
            .iter()
            .find(|row| row.host.eq_ignore_ascii_case(normalized));
        let open = row.filter(|row| {
            row.active || project.as_ref().is_some_and(|id| row.projects.contains(id))
        });
        let preset = states
            .iter()
            .filter(|state| {
                matching.contains(&state.preset.as_str())
                    && (state.enabled
                        || project
                            .as_ref()
                            .is_some_and(|id| state.projects.contains(id)))
            })
            .find_map(|state| {
                feeds::parse(&state.preset)
                    .ok()?
                    .into_iter()
                    .find(|feed| host_matches(&feed.host, host))
            });
        Ok(match (preset, open) {
            (Some(feed), _) => PublicHostDecision::Preset(feed),
            // Also a host that an owner opened before a preset had it.
            (None, Some(row)) => PublicHostDecision::Open(FeedHost {
                host: row.host.clone(),
                path: None,
                upstream: None,
            }),
            (None, None) if row.is_some() || !matching.is_empty() => PublicHostDecision::Closed,
            (None, None) => PublicHostDecision::Configured,
        })
    }

    /// The hosts of the feeds and public hosts that a run may read.
    pub async fn hosts(&self, project: Option<&str>) -> Res<Vec<String>> {
        let mut out: Vec<String> = Vec::new();
        for o in self.all().await?.iter() {
            if may_read(&o.feed, project)
                && !out.iter().any(|h| h.eq_ignore_ascii_case(&o.feed.host))
            {
                out.push(o.feed.host.clone());
            }
        }
        let active = self.active_project(project.map(str::to_string)).await?;
        for feed in self.effective_public_feeds(active.as_deref()).await? {
            if !out.iter().any(|host| host.eq_ignore_ascii_case(&feed.host)) {
                out.push(feed.host);
            }
        }
        Ok(out)
    }

    /// The feed for a call of `reader`. A call of no known run reads only the
    /// feeds that are for every run.
    pub async fn find(&self, reader: Option<&Reader>, host: &str, path: &str) -> Res<Found> {
        let all = self.all().await?;
        let on: Vec<&Open> = all.iter().filter(|o| same_host(&o.feed, host)).collect();
        if on.is_empty() {
            return Ok(Found::None);
        }
        let project = self.project_of(reader).await?;
        Ok(match pick(&on, project.as_deref(), path) {
            Some(o) => Found::Feed(Box::new(o.clone())),
            None => Found::Closed,
        })
    }

    /// Whether a run may read `url` through one of the feeds.
    async fn reads(&self, reader: Option<&Reader>, url: &Url) -> bool {
        let host = url.host_str().unwrap_or_default();
        matches!(
            self.find(reader, host, url.path()).await,
            Ok(Found::Feed(_))
        )
    }

    pub(crate) fn clients(&self, ca: Option<&str>) -> Result<Clients, String> {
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
            for (host, addr) in &self.resolve {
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

    /// Reads the feed `o` that [`PrivateFeeds::find`] gave for `reader`.
    /// `public` says whether the run may read a host by the other rules of the
    /// gateway.
    pub async fn read(
        &self,
        reader: Option<&Reader>,
        o: &Open,
        public: &PublicHostCheck,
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
            self.core.refusals.status(&feed.id, r.status().as_u16());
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
            if self.reads(reader, &u).await || public(&to_host).await {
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

pub(crate) fn public_host_id(host: &str) -> String {
    format!("ph_{}", &ether_data::util::sha256_hex(host)[..24])
}

pub(crate) fn public_preset_id(preset: &str) -> String {
    format!("pp_{}", &ether_data::util::sha256_hex(preset)[..24])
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

pub(crate) fn signed(req: reqwest::RequestBuilder, o: &Open) -> reqwest::RequestBuilder {
    match (o.feed.auth, &o.credential) {
        (FeedAuth::Bearer, Some(c)) => req.bearer_auth(c),
        (FeedAuth::Basic, Some(c)) => {
            req.basic_auth(o.feed.user.as_deref().unwrap_or_default(), Some(c))
        }
        _ => req,
    }
}

/// Why the feed did not take the credential.
pub(crate) fn refused(o: &Open, status: StatusCode) -> Option<String> {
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
pub(crate) fn cause(e: &reqwest::Error) -> String {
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

pub(crate) fn certs(pem: &str) -> Result<Vec<reqwest::Certificate>, String> {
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
            assert!(
                ether_egress::public::is_public_ip(a.parse().unwrap()),
                "{a}"
            );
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
            assert!(
                !ether_egress::public::is_public_ip(a.parse().unwrap()),
                "{a}"
            );
        }
    }
}
