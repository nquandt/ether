//! The routes: an owner connects, changes, checks and removes a private feed.

use std::sync::Arc;
use std::time::Duration;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use ether_api::setup::ApiError;
use ether_core::Core;
use ether_data::model::{Cmd, DEPLOYMENT};
use ether_data::types::{
    FeedAuth, Person, PrivateFeed, Project, PublicHost, PublicHostAction, PublicHostChange,
    PublicPreset, PublicPresetChange,
};
use ether_data::util::{new_id, now_ms};
use ether_http::{Fail, Me, R, bad, forbidden, not_found};

use crate::private::{
    Open, PrivateFeeds, cause, public_host_id, public_preset_id, refused, signed,
};

type S = State<Arc<PrivateFeeds>>;

const MAX_CREDENTIAL: usize = 16 * 1024;
const CHECK_LIMIT: Duration = Duration::from_secs(20);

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
    ether_git::hosts::check_feed_host(&h)?;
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
        Err(forbidden("only an owner can manage package hosts"))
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

/// The part of the feature in the API.
pub fn routes() -> OpenApiRouter<Arc<PrivateFeeds>> {
    OpenApiRouter::new()
        .routes(routes!(list_private_feeds, add_private_feed))
        .routes(routes!(
            list_public_hosts,
            add_public_host,
            close_public_host
        ))
        .routes(routes!(add_project_public_host))
        .routes(routes!(close_project_public_host))
        .routes(routes!(set_public_preset))
        .routes(routes!(set_project_public_preset))
        .routes(routes!(change_private_feed, remove_private_feed))
        .routes(routes!(check_private_feed))
}

/// The owner-managed public hosts and whether deployment settings lock them.
#[derive(Serialize, ToSchema)]
pub struct PublicHostSettings {
    pub locked: bool,
    /// Package setting used as the starting value on this node.
    pub package_setting: String,
    /// Feed rules from deployment or container settings.
    pub configured_feeds: Vec<DeploymentFeed>,
    /// Host names allowed by the deployment and current page choices.
    pub hosts: Vec<String>,
    /// Each known preset, its hosts, and the source of its current choice.
    pub presets: Vec<PublicPresetSetting>,
    /// The immutable audit entries for preset changes.
    pub preset_changes: Vec<PublicPresetChange>,
    /// Current owner-managed host entries.
    pub entries: Vec<PublicHost>,
    /// Existing project names for project-scoped host choices.
    pub projects: Vec<PublicProjectChoice>,
    /// The immutable audit entries for every change.
    pub changes: Vec<PublicHostChange>,
}

/// One deployment-defined feed, including any path and upstream.
#[derive(Serialize, ToSchema)]
pub struct DeploymentFeed {
    pub host: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub upstream: Option<String>,
}

/// A preset as its current value appears on Network access.
#[derive(Serialize, ToSchema)]
pub struct PublicPresetSetting {
    pub preset: String,
    pub hosts: Vec<String>,
    pub default_enabled: bool,
    pub enabled: bool,
    /// Project IDs allowed when the preset is not open to all projects.
    pub projects: Vec<String>,
    /// `default`, `page`, or `deployment`.
    pub source: String,
    pub changed_by_name: Option<String>,
    pub updated: Option<u64>,
}

/// Changes one preset in Settings.
#[derive(Deserialize, ToSchema)]
pub struct SetPublicPreset {
    pub enabled: bool,
}

/// A project name returned only to an owner of the deployment.
#[derive(Serialize, ToSchema)]
pub struct PublicProjectChoice {
    pub id: String,
    pub name: String,
}

/// One host to add to the public list.
#[derive(Deserialize, ToSchema)]
pub struct NewPublicHost {
    /// A single full DNS name, without a scheme, port or path.
    pub host: String,
}

/// One host to allow for a selected project.
#[derive(Deserialize, ToSchema)]
pub struct NewProjectPublicHost {
    /// A single full DNS name, without a scheme, port or path.
    pub host: String,
    pub project: String,
}

/// Opens or closes a preset for one selected project.
#[derive(Deserialize, ToSchema)]
pub struct SetProjectPublicPreset {
    pub enabled: bool,
}

pub fn checked_public_host(host: &str) -> Result<String, String> {
    let h = host.trim().trim_end_matches('.').to_ascii_lowercase();
    if h.starts_with("*.") {
        return Err("give one full host name, with no *".into());
    }
    if h.len() > 253 {
        return Err("the host name is too long".into());
    }
    ether_git::hosts::check_feed_host(&h)?;
    if ether_git::ado_feeds::is_host(&h)
        || ether_egress::settings::github::FILE_HOSTS.contains(&h.as_str())
        || ether_egress::settings::github::SIGNING_HOSTS.contains(&h.as_str())
    {
        return Err(format!("{h} already has its own egress rules"));
    }
    Ok(h)
}

fn checked_public_host_add(
    feeds: &PrivateFeeds,
    raw: &str,
    private: &[PrivateFeed],
) -> Result<String, String> {
    let host = checked_public_host(raw)?;
    if private
        .iter()
        .any(|feed| feed.host.eq_ignore_ascii_case(&host))
    {
        return Err(
            "this host already has a private feed; close that feed before opening it publicly"
                .into(),
        );
    }
    if feeds.configured_public_host(&host) {
        return Err("this host is already in the deployment's package settings".into());
    }
    if ether_egress::settings::feeds::PRESETS.iter().any(|preset| {
        preset
            .hosts
            .iter()
            .any(|(pattern, _)| ether_egress::settings::ruled::host_matches(pattern, &host))
    }) {
        return Err("this host is part of a package preset; change that preset instead".into());
    }
    Ok(host)
}

/// The eligibility and current state of a refused host, from one settings
/// snapshot shared by all hosts in a thread view.
#[derive(Clone, Debug)]
pub struct RefusedPublicHostStatus {
    pub locked: bool,
    pub open: bool,
    /// An owner can allow the host through one of the existing settings routes.
    pub eligible: bool,
    pub preset: Option<String>,
}

/// Current statuses for candidate refusals. Settings and private feeds are read
/// once for the batch, not once per host.
pub async fn refused_public_host_statuses(
    feeds: &PrivateFeeds,
    hosts: &[String],
    project: Option<&str>,
) -> Result<Vec<RefusedPublicHostStatus>, Fail> {
    let locked = feeds.public_hosts_locked();
    let open_hosts = feeds.public_host_names_for(project).await?;
    let private = feeds
        .core
        .spaces
        .every::<PrivateFeed>(DEPLOYMENT, None)
        .await?;
    Ok(hosts
        .iter()
        .map(|host| {
            let preset = ether_egress::settings::feeds::PRESETS
                .iter()
                .find(|preset| {
                    preset.hosts.iter().any(|(pattern, _)| {
                        ether_egress::settings::ruled::host_matches(pattern, host)
                    })
                })
                .map(|preset| preset.name.to_string());
            let eligible =
                preset.is_some() || checked_public_host_add(feeds, host, &private).is_ok();
            let open = open_hosts
                .iter()
                .any(|pattern| ether_egress::settings::ruled::host_matches(pattern, host));
            RefusedPublicHostStatus {
                locked,
                open,
                eligible,
                preset,
            }
        })
        .collect())
}

/// The host checks shared by the owner route and thread Allow eligibility.
pub async fn public_host_add_check(feeds: &PrivateFeeds, raw: &str) -> Result<String, Fail> {
    let host = checked_public_host(raw).map_err(bad)?;
    let private = feeds
        .core
        .spaces
        .every::<PrivateFeed>(DEPLOYMENT, None)
        .await?;
    checked_public_host_add(feeds, &host, &private).map_err(bad)
}

/// The public package hosts that new runs may read, and the changes that added them.
#[utoipa::path(get, path = "/public-hosts", tag = "feeds",
    responses((status = 200, body = PublicHostSettings), (status = 403, body = ApiError)))]
async fn list_public_hosts(State(feeds): S, p: Me) -> R<PublicHostSettings> {
    owner(&p)?;
    let locked = feeds.public_hosts_locked();
    let team = feeds
        .core
        .deployment()
        .await?
        .map(|d| d.team_space)
        .unwrap_or_default();
    let projects = feeds
        .core
        .spaces
        .every::<Project>(&team, None)
        .await?
        .into_iter()
        .filter(|project| project.archived.is_none())
        .map(|project| PublicProjectChoice {
            id: project.id,
            name: project.name,
        })
        .collect();
    let presets = feeds
        .public_preset_states()
        .await?
        .into_iter()
        .map(|state| PublicPresetSetting {
            preset: state.preset,
            hosts: state.hosts,
            default_enabled: state.default_enabled,
            enabled: state.enabled,
            projects: state.projects,
            source: state.source.into(),
            changed_by_name: state.changed_by_name,
            updated: state.updated,
        })
        .collect();
    let configured_feeds = feeds
        .configured_public_feeds()
        .into_iter()
        .map(|feed| DeploymentFeed {
            host: feed.host,
            path: feed.path,
            upstream: feed.upstream,
        })
        .collect();
    Ok(Json(PublicHostSettings {
        locked,
        package_setting: feeds.package_setting().to_string(),
        configured_feeds,
        hosts: feeds.public_host_names().await?,
        presets,
        preset_changes: feeds.public_preset_changes().await?,
        entries: feeds.public_host_records().await?,
        projects,
        changes: feeds.public_host_changes().await?,
    }))
}

/// Adds a public host for the next run. The change is also written to the audit history.
#[utoipa::path(post, path = "/public-hosts", tag = "feeds", request_body = NewPublicHost,
    responses((status = 200, body = PublicHost), (status = 400, body = ApiError), (status = 403, body = ApiError)))]
async fn add_public_host(State(feeds): S, p: Me, Json(body): Json<NewPublicHost>) -> R<PublicHost> {
    owner(&p)?;
    if feeds.public_hosts_locked() {
        return Err(forbidden("the public host list is set by the deployment"));
    }
    let _one = feeds.public_writes.lock().await;
    let host = public_host_add_check(&feeds, &body.host).await?;
    let id = public_host_id(&host);
    let old = feeds.core.spaces.get::<PublicHost>(DEPLOYMENT, &id).await?;
    if let Some(old) = old.as_ref()
        && old.active
        && old.projects.is_empty()
    {
        return Ok(Json(old.clone()));
    }
    let who = p.into_person();
    let record = PublicHost {
        id,
        host: host.clone(),
        active: true,
        projects: Vec::new(),
        added_by: old
            .as_ref()
            .map(|old| old.added_by.clone())
            .unwrap_or_else(|| who.id.clone()),
        added_by_name: old
            .as_ref()
            .map(|old| old.added_by_name.clone())
            .unwrap_or_else(|| who.name.clone()),
        created: old.as_ref().map_or_else(now_ms, |old| old.created),
    };
    let change = PublicHostChange {
        id: new_id("phc"),
        host,
        action: PublicHostAction::Allowed,
        project: None,
        project_name: None,
        changed_by: who.id,
        changed_by_name: who.name,
        created: now_ms(),
    };
    feeds
        .core
        .spaces
        .write(
            DEPLOYMENT,
            Cmd::Batch {
                cmds: vec![
                    ether_data::model::put_cmd(&record),
                    ether_data::model::insert_cmd(&change),
                ],
                effects: vec![],
            },
        )
        .await?;
    feeds.forget_public();
    Ok(Json(record))
}

/// The selected, existing project of a project-only host grant.
async fn checked_public_project(app: &Core, id: &str) -> Result<Project, Fail> {
    checked_projects(app, false, &[id.to_string()]).await?;
    let team = app
        .deployment()
        .await?
        .map(|d| d.team_space)
        .unwrap_or_default();
    let project = app
        .spaces
        .get::<Project>(&team, id)
        .await?
        .ok_or_else(|| bad("choose an existing project"))?;
    if project.archived.is_some() {
        return Err(bad("an archived project cannot get a public host"));
    }
    Ok(project)
}

/// Adds a public host for one project. The legacy `active` field stays false.
#[utoipa::path(post, path = "/public-hosts/project", tag = "feeds", request_body = NewProjectPublicHost,
    responses((status = 200, body = PublicHost), (status = 400, body = ApiError), (status = 403, body = ApiError)))]
async fn add_project_public_host(
    State(feeds): S,
    p: Me,
    Json(body): Json<NewProjectPublicHost>,
) -> R<PublicHost> {
    owner(&p)?;
    if feeds.public_hosts_locked() {
        return Err(forbidden("the public host list is set by the deployment"));
    }
    let _one = feeds.public_writes.lock().await;
    let project = checked_public_project(&feeds.core, &body.project).await?;
    let host = public_host_add_check(&feeds, &body.host).await?;
    let id = public_host_id(&host);
    let old = feeds.core.spaces.get::<PublicHost>(DEPLOYMENT, &id).await?;
    if let Some(old) = old.as_ref()
        && (old.active || old.projects.contains(&project.id))
    {
        return Ok(Json(old.clone()));
    }
    let who = p.into_person();
    let mut projects = old
        .as_ref()
        .map(|old| old.projects.clone())
        .unwrap_or_default();
    projects.push(project.id.clone());
    let record = PublicHost {
        id,
        host: host.clone(),
        active: false,
        projects,
        added_by: old
            .as_ref()
            .map(|old| old.added_by.clone())
            .unwrap_or_else(|| who.id.clone()),
        added_by_name: old
            .as_ref()
            .map(|old| old.added_by_name.clone())
            .unwrap_or_else(|| who.name.clone()),
        created: old.as_ref().map_or_else(now_ms, |old| old.created),
    };
    let change = PublicHostChange {
        id: new_id("phc"),
        host,
        action: PublicHostAction::Allowed,
        project: Some(project.id),
        project_name: Some(project.name),
        changed_by: who.id,
        changed_by_name: who.name,
        created: now_ms(),
    };
    feeds
        .core
        .spaces
        .write(
            DEPLOYMENT,
            Cmd::Batch {
                cmds: vec![
                    ether_data::model::put_cmd(&record),
                    ether_data::model::insert_cmd(&change),
                ],
                effects: vec![],
            },
        )
        .await?;
    feeds.forget_public();
    Ok(Json(record))
}

/// Closes one project grant without changing grants for other projects.
#[utoipa::path(delete, path = "/public-hosts/{id}/projects/{project}", tag = "feeds", params(("id" = String, Path), ("project" = String, Path)),
    responses((status = 204), (status = 403, body = ApiError), (status = 404, body = ApiError)))]
async fn close_project_public_host(
    State(feeds): S,
    p: Me,
    Path((id, project_id)): Path<(String, String)>,
) -> Result<StatusCode, Fail> {
    owner(&p)?;
    if feeds.public_hosts_locked() {
        return Err(forbidden("the public host list is set by the deployment"));
    }
    let _one = feeds.public_writes.lock().await;
    let mut record = feeds
        .core
        .spaces
        .get::<PublicHost>(DEPLOYMENT, &id)
        .await?
        .ok_or_else(|| not_found("public host"))?;
    if record.active || !record.projects.contains(&project_id) {
        return Err(not_found("open project host"));
    }
    record.projects.retain(|project| project != &project_id);
    let team = feeds
        .core
        .deployment()
        .await?
        .map(|d| d.team_space)
        .unwrap_or_default();
    let project_name = feeds
        .core
        .spaces
        .get::<Project>(&team, &project_id)
        .await?
        .map(|project| project.name);
    let who = p.into_person();
    let change = PublicHostChange {
        id: new_id("phc"),
        host: record.host.clone(),
        action: PublicHostAction::Closed,
        project: Some(project_id),
        project_name,
        changed_by: who.id,
        changed_by_name: who.name,
        created: now_ms(),
    };
    feeds
        .core
        .spaces
        .write(
            DEPLOYMENT,
            Cmd::Batch {
                cmds: vec![
                    ether_data::model::put_cmd(&record),
                    ether_data::model::insert_cmd(&change),
                ],
                effects: vec![],
            },
        )
        .await?;
    feeds.forget_public();
    Ok(StatusCode::NO_CONTENT)
}

/// Closes an owner-added host. Configured package hosts cannot be changed here.
#[utoipa::path(delete, path = "/public-hosts/{id}", tag = "feeds", params(("id" = String, Path)),
    responses((status = 204), (status = 403, body = ApiError), (status = 404, body = ApiError)))]
async fn close_public_host(
    State(feeds): S,
    p: Me,
    Path(id): Path<String>,
) -> Result<StatusCode, Fail> {
    owner(&p)?;
    if feeds.public_hosts_locked() {
        return Err(forbidden("the public host list is set by the deployment"));
    }
    let _one = feeds.public_writes.lock().await;
    let mut record = feeds
        .core
        .spaces
        .get::<PublicHost>(DEPLOYMENT, &id)
        .await?
        .ok_or_else(|| not_found("public host"))?;
    if feeds.configured_public_host(&record.host) {
        return Err(forbidden(
            "this host is set by the deployment and cannot be changed here",
        ));
    }
    if !record.active && record.projects.is_empty() {
        return Err(not_found("open public host"));
    }
    let who = p.into_person();
    record.active = false;
    record.projects.clear();
    let change = PublicHostChange {
        id: new_id("phc"),
        host: record.host.clone(),
        action: PublicHostAction::Closed,
        project: None,
        project_name: None,
        changed_by: who.id,
        changed_by_name: who.name,
        created: now_ms(),
    };
    feeds
        .core
        .spaces
        .write(
            DEPLOYMENT,
            Cmd::Batch {
                cmds: vec![
                    ether_data::model::put_cmd(&record),
                    ether_data::model::insert_cmd(&change),
                ],
                effects: vec![],
            },
        )
        .await?;
    feeds.forget_public();
    Ok(StatusCode::NO_CONTENT)
}

/// Changes whether one package preset is available to sandbox runs.
#[utoipa::path(post, path = "/public-presets/{preset}", tag = "feeds", params(("preset" = String, Path)), request_body = SetPublicPreset,
    responses((status = 200, body = PublicPreset), (status = 400, body = ApiError), (status = 403, body = ApiError)))]
async fn set_public_preset(
    State(feeds): S,
    p: Me,
    Path(preset): Path<String>,
    Json(body): Json<SetPublicPreset>,
) -> R<PublicPreset> {
    owner(&p)?;
    if feeds.public_hosts_locked() {
        return Err(forbidden("package presets are set by the deployment"));
    }
    let _one = feeds.public_writes.lock().await;
    let preset = preset.trim().to_ascii_lowercase();
    if !ether_egress::settings::feeds::PRESETS
        .iter()
        .any(|known| known.name == preset)
    {
        return Err(bad("this package preset is not known"));
    }
    let id = public_preset_id(&preset);
    if let Some(old) = feeds
        .core
        .spaces
        .get::<PublicPreset>(DEPLOYMENT, &id)
        .await?
        && old.enabled == body.enabled
        && old.projects.is_empty()
    {
        return Ok(Json(old));
    }
    let who = p.into_person();
    let record = PublicPreset {
        id,
        preset: preset.clone(),
        enabled: body.enabled,
        projects: Vec::new(),
        changed_by: who.id.clone(),
        changed_by_name: who.name.clone(),
        updated: now_ms(),
    };
    let change = PublicPresetChange {
        id: new_id("ppc"),
        preset,
        enabled: body.enabled,
        project: None,
        project_name: None,
        changed_by: who.id,
        changed_by_name: who.name,
        created: record.updated,
    };
    feeds
        .core
        .spaces
        .write(
            DEPLOYMENT,
            Cmd::Batch {
                cmds: vec![
                    ether_data::model::put_cmd(&record),
                    ether_data::model::insert_cmd(&change),
                ],
                effects: vec![],
            },
        )
        .await?;
    feeds.forget_public();
    Ok(Json(record))
}

/// Changes a package preset for one project. Scoped records keep `enabled` false for older nodes.
#[utoipa::path(post, path = "/public-presets/{preset}/projects/{project}", tag = "feeds", params(("preset" = String, Path), ("project" = String, Path)), request_body = SetProjectPublicPreset,
    responses((status = 200, body = PublicPreset), (status = 400, body = ApiError), (status = 403, body = ApiError)))]
async fn set_project_public_preset(
    State(feeds): S,
    p: Me,
    Path((raw_preset, project_id)): Path<(String, String)>,
    Json(body): Json<SetProjectPublicPreset>,
) -> R<PublicPreset> {
    owner(&p)?;
    if feeds.public_hosts_locked() {
        return Err(forbidden("package presets are set by the deployment"));
    }
    let _one = feeds.public_writes.lock().await;
    let preset = raw_preset.trim().to_ascii_lowercase();
    if !ether_egress::settings::feeds::PRESETS
        .iter()
        .any(|known| known.name == preset)
    {
        return Err(bad("this package preset is not known"));
    }
    let project = if body.enabled {
        Some(checked_public_project(&feeds.core, &project_id).await?)
    } else {
        None
    };
    let id = public_preset_id(&preset);
    let old = feeds
        .core
        .spaces
        .get::<PublicPreset>(DEPLOYMENT, &id)
        .await?;
    feeds.forget_public();
    // The state, not the record: a preset that is on by default has no record,
    // and a record for one project would close it for all the others.
    if feeds
        .public_preset_states()
        .await?
        .iter()
        .any(|state| state.preset == preset && state.enabled)
    {
        return Err(bad(
            "this preset is open for all projects; change it for all projects",
        ));
    }
    let mut projects = old
        .as_ref()
        .map(|old| old.projects.clone())
        .unwrap_or_default();
    let project_id = project
        .as_ref()
        .map_or(project_id, |project| project.id.clone());
    let already = projects.contains(&project_id);
    if body.enabled && !already {
        projects.push(project_id.clone());
    } else if !body.enabled && already {
        projects.retain(|id| id != &project_id);
    } else {
        return old
            .map(Json)
            .ok_or_else(|| not_found("project preset grant"));
    }
    let project_name = if let Some(project) = project {
        Some(project.name)
    } else {
        let team = feeds
            .core
            .deployment()
            .await?
            .map(|deployment| deployment.team_space)
            .unwrap_or_default();
        feeds
            .core
            .spaces
            .get::<Project>(&team, &project_id)
            .await?
            .map(|project| project.name)
    };
    let who = p.into_person();
    let now = now_ms();
    let record = PublicPreset {
        id,
        preset: preset.clone(),
        enabled: false,
        projects,
        changed_by: who.id.clone(),
        changed_by_name: who.name.clone(),
        updated: now,
    };
    let change = PublicPresetChange {
        id: new_id("ppc"),
        preset,
        enabled: body.enabled,
        project: Some(project_id),
        project_name,
        changed_by: who.id,
        changed_by_name: who.name,
        created: now,
    };
    feeds
        .core
        .spaces
        .write(
            DEPLOYMENT,
            Cmd::Batch {
                cmds: vec![
                    ether_data::model::put_cmd(&record),
                    ether_data::model::insert_cmd(&change),
                ],
                effects: vec![],
            },
        )
        .await?;
    feeds.forget_public();
    Ok(Json(record))
}

/// The private package feeds, with no credential.
#[utoipa::path(get, path = "/private-feeds", tag = "feeds",
    responses((status = 200, body = Vec<PrivateFeed>), (status = 403, body = ApiError)))]
async fn list_private_feeds(State(feeds): S, p: Me) -> R<Vec<PrivateFeed>> {
    owner(&p)?;
    Ok(Json(feeds.core.spaces.every(DEPLOYMENT, None).await?))
}

/// Connects a private package feed. Runs that start later can read it.
#[utoipa::path(post, path = "/private-feeds", tag = "feeds", request_body = NewPrivateFeed,
    responses((status = 200, body = PrivateFeed), (status = 400, body = ApiError), (status = 403, body = ApiError)))]
async fn add_private_feed(State(feeds): S, p: Me, Json(b): Json<NewPrivateFeed>) -> R<PrivateFeed> {
    owner(&p)?;
    let text = |t: &Option<String>| t.clone().unwrap_or_default();
    let host = checked_host(&b.host).map_err(bad)?;
    // Also a host that is open for some projects only.
    let open_for_projects = !feeds.public_hosts_locked()
        && feeds
            .public_hosts()
            .await?
            .iter()
            .any(|row| row.host.eq_ignore_ascii_case(&host) && !row.projects.is_empty());
    if open_for_projects
        || matches!(
            feeds.public_host(&host, None).await?,
            ether_egress::PublicHostDecision::Open(_)
        )
    {
        return Err(bad(
            "close this host in Settings, Network access before adding a private feed",
        ));
    }
    let credential = checked_credential(b.auth, &text(&b.credential)).map_err(bad)?;
    let ca = checked_ca(&feeds, &text(&b.ca)).map_err(bad)?;
    let feed = PrivateFeed {
        id: new_id("pf"),
        name: checked_name(&b.name).map_err(bad)?,
        host,
        path: checked_path(&text(&b.path)).map_err(bad)?,
        auth: b.auth,
        user: checked_user(b.auth, &text(&b.user)).map_err(bad)?,
        ca,
        everywhere: b.everywhere,
        projects: checked_projects(&feeds.core, b.everywhere, &b.projects).await?,
        created: now_ms(),
    };
    // The credential first: a feed is never there without it.
    if let Some(c) = &credential {
        feeds.core.set_secret(&feed.id, c).await?;
    }
    feeds.core.spaces.put(DEPLOYMENT, &feed).await?;
    feeds.forget();
    Ok(Json(feed))
}

fn checked_ca(feeds: &PrivateFeeds, ca: &str) -> Result<Option<String>, String> {
    let ca = ca.trim();
    if ca.is_empty() {
        return Ok(None);
    }
    // The clients must take it, so no run finds out first.
    feeds.clients(Some(ca))?;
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
    State(feeds): S,
    p: Me,
    Path(id): Path<String>,
    Json(b): Json<PrivateFeedPatch>,
) -> R<PrivateFeed> {
    owner(&p)?;
    let mut f = one(&feeds.core, &id).await?;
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
        f.ca = checked_ca(&feeds, ca).map_err(bad)?;
    }
    if b.everywhere.is_some() || b.projects.is_some() {
        f.everywhere = b.everywhere.unwrap_or(f.everywhere);
        let chosen = b.projects.as_ref().unwrap_or(&f.projects);
        f.projects = checked_projects(&feeds.core, f.everywhere, chosen).await?;
    }
    if let Some(c) = &b.credential
        && let Some(c) = checked_credential(f.auth, c).map_err(bad)?
    {
        feeds.core.set_secret(&f.id, &c).await?;
    }
    feeds.core.spaces.put(DEPLOYMENT, &f).await?;
    feeds.forget();
    feeds.core.refusals.wake();
    Ok(Json(f))
}

/// Removes a private feed and its credential. Runs cannot read it any more,
/// also those that run now.
#[utoipa::path(delete, path = "/private-feeds/{id}", tag = "feeds", params(("id" = String, Path)),
    responses((status = 204), (status = 403, body = ApiError)))]
async fn remove_private_feed(
    State(feeds): S,
    p: Me,
    Path(id): Path<String>,
) -> Result<StatusCode, Fail> {
    owner(&p)?;
    // The ID of another object must not delete that one's secret.
    if feeds
        .core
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
        feeds.core.spaces.write(DEPLOYMENT, cmd).await?;
    }
    feeds.forget();
    feeds.core.refusals.wake();
    Ok(StatusCode::NO_CONTENT)
}

/// Calls the feed one time from this node, with its credential.
#[utoipa::path(post, path = "/private-feeds/{id}/check", tag = "feeds", params(("id" = String, Path)),
    responses((status = 200, body = FeedCheck), (status = 403, body = ApiError), (status = 404, body = ApiError)))]
async fn check_private_feed(State(feeds): S, p: Me, Path(id): Path<String>) -> R<FeedCheck> {
    owner(&p)?;
    let feed = one(&feeds.core, &id).await?;
    let credential = match feed.auth {
        FeedAuth::None => None,
        _ => feeds.core.secret(&feed.id).await?,
    };
    let o = Open { feed, credential };
    let c = feeds.clients(o.feed.ca.as_deref()).map_err(bad)?;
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
        feeds.core.refusals.status(&o.feed.id, status.as_u16());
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
    use crate::private::certs;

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
