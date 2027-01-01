//! Makes the deployment's GitHub App with one click: GitHub's App manifest
//! flow. An owner no longer copies an App ID and a private key by hand.
//!
//! 1. The owner selects "Create the GitHub App". `start` gives the web
//!    client the form that it posts to GitHub: the manifest (the name, the
//!    permissions, the return addresses) and a `state`.
//! 2. The owner confirms on GitHub. GitHub sends the browser back to
//!    `created` with a temporary code. The node changes the code for the
//!    app's ID and secrets, keeps them, and sends the browser on to the page
//!    of GitHub that installs the app, with a new `state`.
//! 3. After the installation, GitHub sends the browser back to
//!    `installed`. The node asks GitHub, as the app, which account that
//!    installation is on: the number in the address proves nothing.
//!
//! - **`state`.** 32 random bytes, for one use, for one hour (GitHub's own
//!   limit for this flow), and for the session of the owner who started the
//!   step. The store holds only its SHA-256 ([`GithubAppStep`]).
//! - **The person** must still be an owner at each step. Ether asks before it
//!   takes the code, so somebody who lost the right in the middle connects
//!   nothing.
//! - **The secrets.** The private key is the connection's secret, as a pasted
//!   one is. The client secret and the webhook secret are a second secret
//!   (`extra_secret`). The browser and the log get none of them.
//! - **GitHub does not have to reach this Ether.** Only the browser follows
//!   the return addresses, so they may be `http://localhost`. The manifest
//!   names no webhook: Ether polls, and GitHub refuses a webhook address that
//!   it cannot reach.
//! - **What a manifest cannot say:** "Enable Device Flow", which the sign-in
//!   of people needs (`sign_in.rs`). The owner turns it on.

use std::sync::Arc;
use std::time::Duration;

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum_extra::extract::CookieJar;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use utoipa::{IntoParams, ToSchema};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use crate::{Connections, S};
use ether_api::setup::ApiError;
use ether_core::Core;
use ether_core::spaces::SpaceError;
use ether_data::model::{Cmd, DEPLOYMENT, put_cmd};
use ether_data::types::{
    Deployment, GitAuth, GitConn, GitHost, GithubAppStep, GithubAppStepKind, Secret,
};
use ether_data::util::{new_id, now_ms, random_hex, sha256_hex};
use ether_git::github::Github;
use ether_git::github_app::AppKey;
use ether_git::hosts::GitHosts;
use ether_http::{Fail, Me, R, bad, forbidden, not_found, session_id, session_of};
use ether_identity::Credentials;
use ether_identity::connections::keep_owners;

/// How long a step may take. GitHub's limit for the whole flow is one hour.
/// With less, an app could be made on GitHub whose key Ether then refuses.
pub const STEP_LIFE_MS: u64 = 60 * 60 * 1000;
/// The longest name that GitHub takes for an app.
const NAME_LIMIT: usize = 34;
const CALL_LIMIT: Duration = Duration::from_secs(20);
/// How often the node tries to keep the new secrets, and the wait between:
/// GitHub shows them one time only.
const STORE_TRIES: u32 = 10;
const STORE_AGAIN: Duration = Duration::from_secs(1);
/// The homepage of the app when this Ether has no public address.
const PROJECT_PAGE: &str = "https://github.com/nquandt/ether";

/// The return address after the app is made, under the base URL.
pub const CREATED_PATH: &str = "/api/v1/git/github-app/created";
/// The return address after an installation, under the base URL.
pub const INSTALLED_PATH: &str = "/api/v1/git/github-app/installed";

pub(crate) fn routes() -> OpenApiRouter<Arc<Connections>> {
    OpenApiRouter::new()
        .routes(routes!(start))
        .routes(routes!(created))
        .routes(routes!(installed))
        .routes(routes!(install))
}

/// The secret that holds the client secret and the webhook secret of an app
/// that Ether made. No call needs them today; GitHub shows them one time.
pub(crate) fn extra_secret(conn: &str) -> String {
    format!("{conn}-app")
}

/// How the flow ended, in the address of the page that shows it. The words
/// are in the web client, so a link cannot make Ether say something else.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Note {
    /// The app is made, installed and connected.
    Installed,
    /// The person may not install the app: GitHub asked an owner of the
    /// organization.
    Asked,
    /// Installed, but not from a step of Ether: "Refresh" reads it.
    Refresh,
    /// No session, or not the one that started the step.
    OtherSession,
    /// No such step, or its hour is over.
    Old,
    /// The step was done before.
    Used,
    /// The person is no longer an owner.
    NotOwner,
    /// GitHub gave an error, or an answer that is not usable.
    Github,
    /// Ether could not read or write its store.
    Store,
}

impl Note {
    fn code(self) -> &'static str {
        match self {
            Note::Installed => "installed",
            Note::Asked => "asked",
            Note::Refresh => "refresh",
            Note::OtherSession => "other_session",
            Note::Old => "old",
            Note::Used => "used",
            Note::NotOwner => "not_owner",
            Note::Github => "github",
            Note::Store => "store",
        }
    }
}

impl From<SpaceError> for Note {
    fn from(e: SpaceError) -> Self {
        ether_data::log::log_line(&format!("git: the new GitHub App: {e}"));
        Note::Store
    }
}

// ---- Start ----

#[derive(Deserialize, ToSchema)]
pub struct NewGithubApp {
    /// The GitHub organization that owns the app. If not given, the app
    /// belongs to the GitHub account of the person.
    pub org: Option<String>,
    /// Started from the setup list: the person comes back there.
    #[serde(default)]
    pub first_run: bool,
}

/// What the browser posts to GitHub: a form with the one field `manifest`.
#[derive(Serialize, ToSchema)]
pub struct GithubAppForm {
    /// The address of the form, with its `state`.
    pub action: String,
    /// The value of the field `manifest` (JSON).
    pub manifest: String,
}

/// The name of an organization goes into a path of GitHub.
fn org_name(raw: Option<&str>) -> Result<Option<&str>, String> {
    let Some(o) = raw.map(str::trim).filter(|o| !o.is_empty()) else {
        return Ok(None);
    };
    let ok = o.len() <= 39
        && !o.starts_with('-')
        && o.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    if ok {
        Ok(Some(o))
    } else {
        Err(
            "enter the name of the organization as it is in its GitHub address, for example acme"
                .into(),
        )
    }
}

/// A name that is free on GitHub: app names are unique there, so it ends in
/// four random characters. The owner can change it on GitHub's page.
fn app_name(ether: &str, random: &str) -> String {
    let room = NAME_LIMIT - 1 - random.len();
    let ether: String = ether.trim().chars().take(room).collect();
    let ether = match ether.trim() {
        "" => "Ether",
        e => e,
    };
    format!("{ether} {random}")
}

/// The manifest: what Ether documents that the app needs, and no more.
fn manifest(name: &str, base_url: &str) -> Value {
    let base = base_url.trim_end_matches('/');
    json!({
        "name": name,
        "url": if base.starts_with("https://") { base } else { PROJECT_PAGE },
        "description": "The agents of an Ether open pull requests with this app.",
        "redirect_url": format!("{base}{CREATED_PATH}"),
        "setup_url": format!("{base}{INSTALLED_PATH}"),
        // Only the account that owns the app can install it.
        "public": false,
        "default_permissions": {
            "contents": "write",
            "pull_requests": "write",
            "checks": "read",
            "issues": "read",
            "metadata": "read",
        },
        // No webhook (`hook_attributes`), so no events: Ether polls.
        "default_events": [],
    })
}

/// The browser must come back to the address that it has now: the session
/// cookie is for that address only.
fn same_address(headers: &HeaderMap, base_url: &str) -> Result<(), String> {
    let Some(from) = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()) else {
        return Ok(());
    };
    let origin = |u: &str| reqwest::Url::parse(u).ok().map(|u| u.origin());
    if origin(from).is_some() && origin(from) == origin(base_url) {
        return Ok(());
    }
    Err(format!(
        "GitHub sends you back to the address of this Ether, {base_url}, and you use another one now. Open {base_url} and start there"
    ))
}

/// Keeps a new step of `person` in `session` and gives its `state`.
async fn new_step(
    core: &Core,
    person: &str,
    session: &str,
    kind: GithubAppStepKind,
    connection: Option<String>,
    first_run: bool,
) -> Result<String, SpaceError> {
    let now = core.now();
    let old = core
        .spaces
        .every::<GithubAppStep>(DEPLOYMENT, None)
        .await?
        .into_iter()
        .filter(|s| s.expires <= now)
        .map(|s| Cmd::Delete {
            kind: "githubappstep".into(),
            id: s.id,
        });
    let state = random_hex(32);
    let step = GithubAppStep {
        id: sha256_hex(&state),
        person: person.into(),
        session: session.into(),
        kind,
        connection,
        first_run,
        expires: now + STEP_LIFE_MS,
        used: false,
    };
    let cmds = old.chain([put_cmd(&step)]).collect();
    core.spaces.write(DEPLOYMENT, batch(cmds)).await?;
    Ok(state)
}

fn batch(cmds: Vec<Cmd>) -> Cmd {
    Cmd::Batch {
        cmds,
        effects: Vec::new(),
    }
}

const OWNERS_ONLY: &str = "only an owner can make a GitHub App for this Ether";

/// Starts to make a GitHub App for this Ether (owner). The browser posts
/// `manifest` to `action`, and GitHub sends it back to Ether.
#[utoipa::path(post, path = "/git/github-app", tag = "git", request_body = NewGithubApp,
    responses((status = 200, body = GithubAppForm), (status = 400, body = ApiError), (status = 403, body = ApiError)))]
async fn start(
    State(conns): S,
    p: Me,
    jar: CookieJar,
    headers: HeaderMap,
    Json(b): Json<NewGithubApp>,
) -> R<GithubAppForm> {
    if !p.owner {
        return Err(forbidden(OWNERS_ONLY));
    }
    let org = org_name(b.org.as_deref()).map_err(bad)?;
    same_address(&headers, &conns.creds.core.base_url).map_err(bad)?;
    let name = conns
        .creds
        .core
        .deployment()
        .await?
        .map(|d: Deployment| d.name);
    let name = app_name(name.as_deref().unwrap_or_default(), &random_hex(2));
    let kind = GithubAppStepKind::Create;
    let state = new_step(
        &conns.creds.core,
        &p.id,
        &session_id(&jar, None),
        kind,
        None,
        b.first_run,
    )
    .await?;
    let of = org
        .map(|o| format!("/organizations/{o}"))
        .unwrap_or_default();
    Ok(Json(GithubAppForm {
        action: format!(
            "{}{of}/settings/apps/new?state={state}",
            conns.creds.git_hosts.github_git()
        ),
        manifest: manifest(&name, &conns.creds.core.base_url).to_string(),
    }))
}

#[derive(Deserialize, ToSchema)]
pub struct InstallApp {
    /// Started from the setup list: the person comes back there.
    #[serde(default)]
    pub first_run: bool,
}

#[derive(Serialize, ToSchema)]
pub struct InstallPage {
    /// The page of GitHub that installs the app.
    pub url: String,
}

/// The page of GitHub where an owner installs the GitHub App of a
/// connection, for an app that is on no account yet.
#[utoipa::path(post, path = "/git/github-app/{id}/install", tag = "git", params(("id" = String, Path)), request_body = InstallApp,
    responses((status = 200, body = InstallPage), (status = 403, body = ApiError), (status = 404, body = ApiError)))]
async fn install(
    State(conns): S,
    p: Me,
    jar: CookieJar,
    Path(id): Path<String>,
    Json(b): Json<InstallApp>,
) -> R<InstallPage> {
    if !p.owner {
        return Err(forbidden("only an owner can install the GitHub App"));
    }
    let conn = conns
        .creds
        .core
        .spaces
        .get::<GitConn>(DEPLOYMENT, &id)
        .await?
        .filter(|c| c.auth == GitAuth::App)
        .ok_or_else(|| not_found("GitHub App"))?;
    let said = |e: String| Fail::new(StatusCode::BAD_GATEWAY, "unavailable", e);
    let (slug, html) = as_app(&conns.creds, &conn)
        .await
        .map_err(said)?
        .app_page()
        .await
        .map_err(|e| said(format!("GitHub did not say where the app is: {e}")))?;
    let page = app_page(&conns.creds.git_hosts, &slug, html.as_deref())
        .ok_or_else(|| said("GitHub gave an app name that is not usable".into()))?;
    let kind = GithubAppStepKind::Install;
    let state = new_step(
        &conns.creds.core,
        &p.id,
        &session_id(&jar, None),
        kind,
        Some(id),
        b.first_run,
    )
    .await?;
    Ok(Json(InstallPage {
        url: install_url(&page, &state),
    }))
}

/// GitHub's API as the app of `conn`.
async fn as_app(creds: &Credentials, conn: &GitConn) -> Result<Github, String> {
    let pem = creds
        .core
        .secret(&conn.id)
        .await
        .map_err(|e| e.to_string())?
        .ok_or("the key of the GitHub App is gone")?;
    let jwt = AppKey::from_pem(conn.app_id.as_deref().unwrap_or_default(), &pem)
        .and_then(|k| k.jwt(now_ms() / 1000))
        .map_err(|e| e.to_string())?;
    Ok(Github::new(&creds.git_hosts, &jwt))
}

/// The public page of an app. GitHub names it itself (GitHub Enterprise
/// Server has another path), but only an address on this Ether's GitHub
/// counts. None: the slug is not one.
fn app_page(hosts: &GitHosts, slug: &str, html_url: Option<&str>) -> Option<String> {
    let plain = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
    if slug.is_empty() || !slug.chars().all(plain) {
        return None;
    }
    let web = hosts.github_git();
    let named = html_url.filter(|u| {
        u.strip_prefix(&web)
            .and_then(|p| p.strip_prefix('/'))
            .is_some_and(|p| p.chars().all(|c| plain(c) || c == '/'))
    });
    Some(named.map_or_else(|| format!("{web}/apps/{slug}"), String::from))
}

fn install_url(page: &str, state: &str) -> String {
    format!("{page}/installations/new?state={state}")
}

// ---- Back from GitHub ----

/// Sends the browser on. The address that it had holds a code or a `state`,
/// so no page gets it as the referrer and no cache keeps it.
fn go(to: &str) -> Response {
    let headers = [
        (header::LOCATION, to),
        (header::CACHE_CONTROL, "no-store"),
        (header::REFERRER_POLICY, "no-referrer"),
    ];
    (StatusCode::SEE_OTHER, headers).into_response()
}

fn to_web(core: &Core, first_run: bool, note: Note) -> Response {
    let page = if first_run { "" } else { "settings/shared-git" };
    go(&format!(
        "{}/{page}?github_app={}",
        core.base_url.trim_end_matches('/'),
        note.code()
    ))
}

/// The step of `state` that the browser of `jar` may do now. It is used
/// after this.
async fn take_step(
    conns: &Connections,
    jar: &CookieJar,
    state: Option<&str>,
    kind: GithubAppStepKind,
) -> Result<GithubAppStep, (bool, Note)> {
    let core = &conns.creds.core;
    let no = |n: Note| (false, n);
    let store = |e: SpaceError| no(e.into());
    let id = sha256_hex(state.unwrap_or_default());
    let step = core
        .spaces
        .get::<GithubAppStep>(DEPLOYMENT, &id)
        .await
        .map_err(store)?
        .filter(|s| s.kind == kind)
        .ok_or(no(Note::Old))?;
    let no = |n: Note| (step.first_run, n);
    #[expect(
        clippy::disallowed_methods,
        reason = "GitHub sends the browser here: the answer is a page"
    )]
    let (session, person) = session_of(&conns.gate, jar)
        .await
        .map_err(|_| no(Note::Store))?
        .ok_or(no(Note::OtherSession))?;
    if session.id != step.session || person.id != step.person {
        return Err(no(Note::OtherSession));
    }
    if step.used {
        return Err(no(Note::Used));
    }
    if step.expires <= core.now() {
        return Err(no(Note::Old));
    }
    if !person.owner {
        return Err(no(Note::NotOwner));
    }
    let used = Cmd::UseOnce {
        kind: "githubappstep".into(),
        id,
        now: core.now(),
    };
    match core.spaces.write(DEPLOYMENT, used).await {
        Ok(_) => Ok(step),
        // Another request came first.
        Err(SpaceError::Refused(_)) => Err(no(Note::Used)),
        Err(e) => Err(no(e.into())),
    }
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct AppCreated {
    /// The temporary code for the app's ID and secrets.
    pub code: Option<String>,
    pub state: Option<String>,
}

/// GitHub sends the browser back here with the code of the new app. On
/// success Ether keeps the app and redirects to GitHub to install it; else it
/// redirects to the web client with `github_app`.
#[utoipa::path(get, path = "/git/github-app/created", tag = "git", params(AppCreated),
    responses((status = 303, description = "To GitHub, to install the app, or back with `github_app`")))]
async fn created(State(conns): S, jar: CookieJar, Query(q): Query<AppCreated>) -> Response {
    let kind = GithubAppStepKind::Create;
    let step = match take_step(&conns, &jar, q.state.as_deref(), kind).await {
        Ok(s) => s,
        Err((first_run, n)) => return to_web(&conns.creds.core, first_run, n),
    };
    let back = |n: Note| to_web(&conns.creds.core, step.first_run, n);
    let code = q.code.unwrap_or_default();
    // A task of its own: GitHub gives the key one time, so Ether keeps it
    // also when the browser is gone.
    let work = {
        let creds = conns.creds.clone();
        tokio::spawn(async move { take_app(&creds, &code).await })
    };
    let (conn, page) = match work.await {
        Ok(Ok(x)) => x,
        Ok(Err(n)) => return back(n),
        Err(_) => return back(Note::Store),
    };
    let next = GithubAppStepKind::Install;
    let (person, session) = (&step.person, &step.session);
    match new_step(
        &conns.creds.core,
        person,
        session,
        next,
        Some(conn),
        step.first_run,
    )
    .await
    {
        Ok(state) => go(&install_url(&page, &state)),
        Err(e) => back(e.into()),
    }
}

/// What GitHub gives for the code. No `Debug`: it holds secrets.
#[derive(Deserialize)]
struct NewApp {
    id: u64,
    slug: String,
    pem: String,
    #[serde(default)]
    html_url: Option<String>,
    #[serde(default)]
    client_id: Option<String>,
    #[serde(default)]
    client_secret: Option<String>,
    #[serde(default)]
    webhook_secret: Option<String>,
}

/// Changes the code for the app, keeps it as a connection that covers no
/// account yet, and gives the connection's ID and the app's page.
async fn take_app(creds: &Credentials, code: &str) -> Result<(String, String), Note> {
    let made = convert(&creds.git_hosts, code).await.map_err(|e| {
        ether_data::log::log_line(&format!("git: GitHub gave no new GitHub App: {e}"));
        Note::Github
    })?;
    let unusable = |what: &str| {
        ether_data::log::log_line(&format!("git: the new GitHub App has {what}"));
        Note::Github
    };
    let app_id = made.id.to_string();
    let page = app_page(&creds.git_hosts, &made.slug, made.html_url.as_deref())
        .ok_or_else(|| unusable("a name that is not usable"))?;
    AppKey::from_pem(&app_id, &made.pem).map_err(|_| unusable("a key that is not usable"))?;
    let now = now_ms();
    let conn = GitConn {
        id: new_id("git"),
        host: GitHost::Github,
        auth: GitAuth::App,
        login: format!("{}[bot]", made.slug),
        org: None,
        person: None,
        app_id: Some(app_id),
        installation_id: None,
        account: None,
        // Known: on no account yet.
        owners: Some(Vec::new()),
        ended: false,
        created: now,
    };
    let secret = |id: String, value: String| Secret {
        id,
        value,
        created: now,
    };
    let extra = json!({
        "client_id": made.client_id,
        "client_secret": made.client_secret,
        "webhook_secret": made.webhook_secret,
    });
    let cmds = vec![
        put_cmd(&secret(conn.id.clone(), made.pem.trim().into())),
        put_cmd(&secret(extra_secret(&conn.id), extra.to_string())),
        put_cmd(&conn),
    ];
    let mut tries = 0;
    loop {
        match creds
            .core
            .spaces
            .write(DEPLOYMENT, batch(cmds.clone()))
            .await
        {
            Ok(_) => return Ok((conn.id, page)),
            Err(SpaceError::Unavailable(_)) if tries < STORE_TRIES => {
                tries += 1;
                tokio::time::sleep(STORE_AGAIN).await;
            }
            Err(e) => return Err(e.into()),
        }
    }
}

/// `POST /app-manifests/{code}/conversions`: needs no sign-in, and works one
/// time. The error names no secret and not the code.
async fn convert(hosts: &GitHosts, code: &str) -> Result<NewApp, String> {
    let plain = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
    if code.is_empty() || code.len() > 256 || !code.chars().all(plain) {
        return Err("it sent no usable code".into());
    }
    let http = reqwest::Client::builder()
        .user_agent("ether-node")
        .timeout(CALL_LIMIT)
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .expect("the HTTP client builds");
    let resp = http
        .post(format!(
            "{}/app-manifests/{code}/conversions",
            hosts.github_api()
        ))
        .header("accept", "application/vnd.github+json")
        .header("x-github-api-version", "2022-11-28")
        .send()
        .await
        .map_err(|e| format!("no answer: {}", e.without_url()))?;
    let status = resp.status();
    let text = resp
        .text()
        .await
        .map_err(|e| format!("no whole answer: {}", e.without_url()))?;
    if !status.is_success() {
        let v: Value = serde_json::from_str(&text).unwrap_or_default();
        let msg: String = v["message"]
            .as_str()
            .unwrap_or_default()
            .chars()
            .filter(|c| !c.is_control())
            .take(200)
            .collect();
        return Err(format!("{status} {msg}"));
    }
    // The error of the parser could show a part of the answer.
    serde_json::from_str(&text).map_err(|_| "the answer is not a new app".into())
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct AppInstalled {
    /// The installation, as text: anybody can write one into the address.
    pub installation_id: Option<String>,
    /// `install`, `update`, or `request` when an owner of the organization
    /// must approve.
    pub setup_action: Option<String>,
    pub state: Option<String>,
}

/// GitHub sends the browser back here after an installation. It redirects to
/// the web client with `github_app`.
#[utoipa::path(get, path = "/git/github-app/installed", tag = "git", params(AppInstalled),
    responses((status = 303, description = "To the web client with `github_app`")))]
async fn installed(State(conns): S, jar: CookieJar, Query(q): Query<AppInstalled>) -> Response {
    // Installed from GitHub's own pages, not from a step of Ether: nothing
    // says who asks, so nothing changes here.
    if q.state.as_deref().unwrap_or_default().is_empty() {
        return to_web(&conns.creds.core, false, Note::Refresh);
    }
    let kind = GithubAppStepKind::Install;
    match take_step(&conns, &jar, q.state.as_deref(), kind).await {
        Ok(step) => {
            let note = keep_installation(&conns.creds, &step, &q)
                .await
                .unwrap_or_else(|n| n);
            to_web(&conns.creds.core, step.first_run, note)
        }
        Err((first_run, n)) => to_web(&conns.creds.core, first_run, n),
    }
}

async fn keep_installation(
    creds: &Credentials,
    step: &GithubAppStep,
    q: &AppInstalled,
) -> Result<Note, Note> {
    if q.setup_action.as_deref() == Some("request") {
        return Ok(Note::Asked);
    }
    let id: u64 = q
        .installation_id
        .as_deref()
        .and_then(|i| i.parse().ok())
        .ok_or(Note::Github)?;
    let conn = creds
        .core
        .spaces
        .get::<GitConn>(DEPLOYMENT, step.connection.as_deref().unwrap_or_default())
        .await?
        // Removed in the meantime.
        .ok_or(Note::Old)?;
    let said = |e: String| {
        ether_data::log::log_line(&format!("git: the installation of {}: {e}", conn.login));
        Note::Github
    };
    // GitHub answers the app only for its own installations.
    let owner = as_app(creds, &conn)
        .await
        .map_err(said)?
        .installation(id)
        .await
        .map_err(|e| said(e.to_string()))?;
    let mut owners = conn.owners.clone().unwrap_or_default();
    owners.retain(|o| !o.name.eq_ignore_ascii_case(&owner.name));
    owners.push(owner);
    keep_owners(&creds.core, &conn, owners).await?;
    creds.core.refusals.wake();
    Ok(Note::Installed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_manifest_asks_for_what_the_docs_say_and_names_no_webhook() {
        let m = manifest("Ether 1a2b", "http://localhost:4747");
        assert_eq!(
            m["default_permissions"],
            json!({"contents": "write", "pull_requests": "write", "checks": "read",
                "issues": "read", "metadata": "read"})
        );
        assert_eq!(m["public"], json!(false));
        // GitHub refuses a webhook address that it cannot reach.
        assert!(m.get("hook_attributes").is_none());
        assert_eq!(m["default_events"], json!([]));
        assert_eq!(
            m["redirect_url"],
            "http://localhost:4747/api/v1/git/github-app/created"
        );
        assert_eq!(
            m["setup_url"],
            "http://localhost:4747/api/v1/git/github-app/installed"
        );
        // The homepage is a page that others can open.
        assert_eq!(m["url"], PROJECT_PAGE);
        let m = manifest("Ether 1a2b", "https://ether.example.com/");
        assert_eq!(m["url"], "https://ether.example.com");
    }

    #[test]
    fn the_name_of_the_app_fits_githubs_limit() {
        assert_eq!(app_name("Ether", "1a2b"), "Ether 1a2b");
        assert_eq!(app_name("  ", "1a2b"), "Ether 1a2b");
        let long = app_name(&"ä".repeat(60), "1a2b");
        assert_eq!(long.chars().count(), NAME_LIMIT);
        assert!(long.ends_with(" 1a2b"));
    }

    #[test]
    fn an_organization_name_cannot_leave_its_place_in_the_path() {
        assert_eq!(org_name(None), Ok(None));
        assert_eq!(org_name(Some("  ")), Ok(None));
        assert_eq!(org_name(Some(" acme-2 ")), Ok(Some("acme-2")));
        for no in [
            "acme/../x",
            "https://github.com/acme",
            "a b",
            "a?b",
            "-acme",
            &"a".repeat(40),
        ] {
            assert!(org_name(Some(no)).is_err(), "{no}");
        }
    }

    #[test]
    fn the_page_of_the_app_is_on_this_ethers_github() {
        let hosts = GitHosts {
            github_git: Some("https://ghe.example.com".into()),
            ..Default::default()
        };
        let page = |slug: &str, html| app_page(&hosts, slug, html);
        // GitHub Enterprise Server names another path.
        let own = "https://ghe.example.com/github-apps/ether";
        assert_eq!(page("ether", Some(own)).as_deref(), Some(own));
        let plain = Some("https://ghe.example.com/apps/ether".to_string());
        for strange in [
            "https://ghe.example.com.evil.example/apps/ether",
            "https://evil.example/apps/ether",
            "https://ghe.example.com/apps/ether?x=1",
        ] {
            assert_eq!(page("ether", Some(strange)), plain, "{strange}");
        }
        assert_eq!(page("ether", None), plain);
        assert_eq!(page("../x", None), None);
        assert_eq!(page("", None), None);
    }

    #[test]
    fn a_start_from_another_address_is_refused() {
        let from = |o: &str| {
            let mut h = HeaderMap::new();
            h.insert(header::ORIGIN, o.parse().unwrap());
            same_address(&h, "http://localhost:4747").is_ok()
        };
        assert!(from("http://localhost:4747"));
        assert!(!from("http://127.0.0.1:4747"));
        assert!(!from("http://localhost:4748"));
        assert!(!from("null"));
        assert!(same_address(&HeaderMap::new(), "http://localhost:4747").is_ok());
    }
}
