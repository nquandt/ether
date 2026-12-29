//! Which Git connection a call uses, and its token.
//!
//! A deployment can have several connections to one Git host: a GitHub App
//! with several installations, a second app, tokens, and several Azure DevOps
//! organizations. The owner of the repository of each call chooses:
//!
//! 1. Who acts says which connections it may use (`scope`). A person uses
//!    their own ones, and an owner of the deployment the shared ones too. A
//!    shared Microsoft Entra connection is for everyone, because it acts as
//!    them. An agent uses the shared ones only.
//! 2. Of these, the first one that covers the repository's owner
//!    ([`GitConn::owners`]): a person's own ones first, then the shared ones,
//!    each the oldest first. If several cover it, a token must also see the
//!    repository.
//! 3. On GitHub, if none covers it: a token (or a sign-in) that can see the repository (a
//!    public one of somebody else, or an organization that the account came
//!    into later).
//! 4. Else the call stops, and the text names the owner and says what to do.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

use serde_json::json;

use crate::app::App;
use ether_core::facts::{Core, refused};
use ether_core::refusals::{Ear, Fault, faulty};
use ether_core::spaces::Res;
use ether_data::model::DEPLOYMENT;
use ether_data::types::*;
use ether_data::util::now_ms;

/// The connection whose refused credential `new` replaces: the same account
/// of the same person on the same host. The caller keeps its ID, so the
/// problem closes and nothing points to a dead connection.
pub async fn replaced_git(app: &Core, new: &GitConn) -> Res<Option<String>> {
    let faults = app.spaces.list::<Fault>(DEPLOYMENT, None).await?;
    for c in app.spaces.list::<GitConn>(DEPLOYMENT, None).await? {
        let same = (c.host, c.auth, &c.login, &c.org, &c.person, &c.app_id)
            == (
                new.host,
                new.auth,
                &new.login,
                &new.org,
                &new.person,
                &new.app_id,
            );
        if same && faulty(app, &faults, &c.id).await? {
            return Ok(Some(c.id));
        }
    }
    Ok(None)
}
use ether_git::github::{GhError, Github};
use ether_git::github_app::{AppAuth, AppKey, TOKENS};
use ether_git::hosts::{Host, Repo};

/// How long Ether keeps "this token can see this repository".
const SEEN_MS: u64 = 10 * 60 * 1000;

/// The connections that an identity may use for a host.
struct Scope {
    /// The person's own ones.
    own: Vec<GitConn>,
    /// The shared ones that the identity may use.
    shared: Vec<GitConn>,
    /// The shared ones that it may not use.
    closed: Vec<GitConn>,
    /// The key of the identity in [`Deployment::ado_short`]: the person, or
    /// "" for an agent.
    key: String,
}

impl Scope {
    fn all(&self) -> impl Iterator<Item = &GitConn> {
        self.own.iter().chain(&self.shared)
    }
}

async fn scope(app: &Core, host: GitHost, acts_as: &ActsAs) -> Res<Scope> {
    let (key, owner) = match acts_as {
        ActsAs::Agent { .. } => (String::new(), true),
        ActsAs::Owner { person } => (
            person.clone(),
            app.spaces
                .get::<Person>(DEPLOYMENT, person)
                .await?
                .is_some_and(|p| p.owner),
        ),
    };
    let mut s = Scope {
        own: Vec::new(),
        shared: Vec::new(),
        closed: Vec::new(),
        key,
    };
    for c in app.spaces.list::<GitConn>(DEPLOYMENT, None).await? {
        if c.host != host {
            continue;
        }
        match &c.person {
            Some(p) if *p == s.key => s.own.push(c),
            Some(_) => {}
            None if owner || c.auth == GitAuth::Entra => s.shared.push(c),
            None => s.closed.push(c),
        }
    }
    Ok(s)
}

/// The Git host connection that a run acting as `acts_as` uses for `repo`,
/// its token, and the adapter. `repo` narrows a GitHub App token to one
/// repository. With no `repo`, the first connection that it may use.
pub async fn git_conn(
    app: &App,
    host_kind: GitHost,
    acts_as: &ActsAs,
    repo: Option<&str>,
) -> Res<(GitConn, String, Host)> {
    let conn = pick(app, host_kind, acts_as, repo).await?;
    let token = conn_token(app, &conn, acts_as, repo).await?;
    let ear = Ear::new(&app.refusals, &conn.id);
    let host = match conn.host {
        GitHost::Github => Host::Github(
            Github::new(&app.git_hosts, &token)
                .acting_as(&conn.login)
                .heard_by(ear.hears()),
        ),
        GitHost::AzureDevops => {
            let ado = ether_git::ado::Ado::for_conn(&app.git_hosts, &conn, &token);
            // With Microsoft Entra each run has its own identity: a refusal
            // says nothing about the connection.
            Host::Ado(match conn.auth {
                GitAuth::Entra => ado,
                _ => ado.heard_by(ear.hears()),
            })
        }
    };
    Ok((conn, token, host))
}

async fn pick(app: &App, host: GitHost, acts_as: &ActsAs, repo: Option<&str>) -> Res<GitConn> {
    let s = scope(app, host, acts_as).await?;
    let Some(first) = s.all().next() else {
        return Err(refused(match host {
            GitHost::Github => "connect GitHub first: Settings, My accounts or Shared Git",
            GitHost::AzureDevops => {
                "connect Azure DevOps first: Settings, My accounts or Shared Git"
            }
        }));
    };
    let Some(repo) = repo else {
        // An app that is on no account yet reaches nothing.
        let on = |c: &&GitConn| c.auth != GitAuth::App || c.owners.as_deref() != Some(&[]);
        return Ok(s.all().find(on).unwrap_or(first).clone());
    };
    match host {
        GitHost::Github => github(app, &s, acts_as, repo).await,
        GitHost::AzureDevops => {
            let org = match ether_git::ado::org_in(repo) {
                Some(o) => o.to_string(),
                None => short_org(app, &s).await?.unwrap_or_default(),
            };
            in_org(&s, &org).cloned().ok_or_else(|| {
                refused(format!(
                    "no Azure DevOps connection of {} covers the organization \"{org}\" of {repo}. {}",
                    whose(acts_as),
                    match acts_as {
                        ActsAs::Agent { .. } => format!(
                            "An owner of this Ether can connect {org} (Settings, Shared Git)."
                        ),
                        ActsAs::Owner { .. } => format!(
                            "Connect a token of {org} (Settings, My accounts), or ask an owner of this Ether to connect it (Settings, Shared Git)."
                        ),
                    }
                ))
            })
        }
    }
}

fn whose(acts_as: &ActsAs) -> &'static str {
    match acts_as {
        ActsAs::Agent { .. } => "this deployment",
        ActsAs::Owner { .. } => "yours",
    }
}

// ---- GitHub ----

async fn github(app: &App, s: &Scope, acts_as: &ActsAs, repo: &str) -> Res<GitConn> {
    let owner = repo.split('/').next().unwrap_or_default();
    // Why Ether could not read what a connection covers.
    let mut fault = None;
    let mut found = Vec::new();
    for c in s.all() {
        match with_owners(app, c).await {
            Ok(c) if owner_in(&c, owner).is_some() => found.push(c),
            // Not known what the token covers: the repository itself says it,
            // so a person's own token still comes before a shared one.
            Ok(c) if c.owners.is_none() && sees(app, &c, repo).await.unwrap_or(false) => {
                found.push(c)
            }
            Ok(_) => {}
            Err(e) => fault = fault.or(Some(e)),
        }
    }
    // Several cover the owner: a token may list an owner and still not reach
    // this repository (a fine-grained one, or selected repositories).
    if found.len() > 1 {
        for c in &found {
            if c.auth == GitAuth::App || sees(app, c, repo).await.unwrap_or(false) {
                return Ok(c.clone());
            }
        }
    }
    if let Some(c) = found.into_iter().next() {
        return Ok(c);
    }
    // A token that the host cannot answer for now: its call says why.
    let mut unsure = None;
    for c in s.all().filter(|c| c.auth != GitAuth::App) {
        match sees(app, c, repo).await {
            Ok(true) => return Ok(c.clone()),
            Ok(false) => {}
            Err(_) => unsure = unsure.or(Some(c)),
        }
    }
    if let Some(c) = unsure {
        return Ok(c.clone());
    }
    if let Some(e) = fault {
        return Err(e);
    }
    Err(refused(format!(
        "no GitHub connection of {} covers \"{owner}\", the owner of {repo}. {}",
        whose(acts_as),
        match acts_as {
            ActsAs::Agent { .. } => format!(
                "An owner of this Ether can install the GitHub App on {owner} and then select Refresh on the connection (Settings, Shared Git), or connect a token that reaches {repo}."
            ),
            ActsAs::Owner { .. } => format!(
                "Sign in to GitHub or connect a token that reaches {repo} (Settings, My accounts). If {owner} has this Ether's GitHub App, an owner of this Ether selects Refresh on its connection."
            ),
        }
    )))
}

fn owner_in<'a>(c: &'a GitConn, owner: &str) -> Option<&'a GitOwner> {
    c.owners
        .iter()
        .flatten()
        .find(|o| o.name.eq_ignore_ascii_case(owner))
}

/// `c` with its owners. A connection of an older version has none: Ether
/// reads them now and keeps them. A token that cannot list its repositories
/// covers no owner by itself; [`sees`] decides for each repository.
async fn with_owners(app: &App, c: &GitConn) -> Res<GitConn> {
    if c.owners.is_some() {
        return Ok(c.clone());
    }
    match read_owners(app, c, false).await {
        Ok(o) => Ok(match keep_owners(app, c, o.clone()).await {
            Ok(c) => c,
            // The space takes no write now: the next use reads them again.
            Err(_) => GitConn {
                owners: Some(o),
                ..c.clone()
            },
        }),
        Err(_) if c.auth != GitAuth::App => Ok(c.clone()),
        Err(e) => Err(refused(format!(
            "Ether could not read the owner that the GitHub App connection {} covers: {e}",
            c.login
        ))),
    }
}

/// Saves the owners of `c`.
pub(crate) async fn keep_owners(app: &Core, c: &GitConn, owners: Vec<GitOwner>) -> Res<GitConn> {
    let mut c = c.clone();
    let owners = Some(owners);
    if c.owners == owners {
        return Ok(c);
    }
    c.owners = owners;
    // The oldest field that a client may read goes with the first one.
    if let (GitAuth::App, Some(first)) = (c.auth, c.owners.iter().flatten().next()) {
        c.installation_id = first.installation;
    }
    app.spaces
        .patch::<GitConn>(
            DEPLOYMENT,
            &c.id,
            json!({"owners": c.owners, "installation_id": c.installation_id}),
        )
        .await?;
    Ok(c)
}

/// Asks the host which owners `c` covers. For a GitHub App: the
/// installations that the connection has, or with `all` each one that the
/// app has now.
pub(crate) async fn read_owners(
    app: &App,
    c: &GitConn,
    all: bool,
) -> Result<Vec<GitOwner>, GhError> {
    let said = |e: ether_core::spaces::SpaceError| GhError(e.to_string());
    match (c.host, c.auth) {
        (GitHost::AzureDevops, _) => Ok(org_owner(c.org.as_deref().unwrap_or_default())),
        (GitHost::Github, GitAuth::App) => {
            let key = app.secret(&c.id).await.map_err(said)?.unwrap_or_default();
            let jwt = AppKey::from_pem(c.app_id.as_deref().unwrap_or_default(), &key)?
                .jwt(now_ms() / 1000)?;
            let gh = Github::new(&app.git_hosts, &jwt);
            match c.installation_id {
                Some(id) if !all => Ok(vec![gh.installation(id).await?]),
                _ => gh.app_installations().await,
            }
        }
        (GitHost::Github, GitAuth::User) => {
            let token = secret(app, c).await.map_err(said)?;
            let gh = Github::new(&app.git_hosts, &token);
            Ok(repo_owners(&gh.user_app_repos().await?))
        }
        (GitHost::Github, _) => {
            let token = secret(app, c).await.map_err(said)?;
            let repos = Github::new(&app.git_hosts, &token).repos().await?;
            Ok(token_owners(&c.login, &repos))
        }
    }
}

/// The owner of an Azure DevOps connection: its organization.
pub(crate) fn org_owner(org: &str) -> Vec<GitOwner> {
    vec![GitOwner {
        name: ether_git::ado::org_name(org),
        installation: None,
    }]
}

/// The owners that a GitHub token reaches: its account, and the owners of the
/// repositories that it lists.
pub(crate) fn token_owners(login: &str, repos: &[Repo]) -> Vec<GitOwner> {
    names_of(std::iter::once(login).chain(owner_names(repos)))
}

/// The owners of `repos`, each one time.
pub(crate) fn repo_owners(repos: &[Repo]) -> Vec<GitOwner> {
    names_of(owner_names(repos))
}

fn owner_names(repos: &[Repo]) -> impl Iterator<Item = &str> {
    repos.iter().filter_map(|r| r.full_name.split('/').next())
}

fn names_of<'a>(names: impl Iterator<Item = &'a str>) -> Vec<GitOwner> {
    let mut out: Vec<GitOwner> = Vec::new();
    for name in names {
        if !name.is_empty() && !out.iter().any(|o| o.name.eq_ignore_ascii_case(name)) {
            out.push(GitOwner {
                name: name.into(),
                installation: None,
            });
        }
    }
    out
}

/// The repositories that a token saw, by connection and name, and until when
/// Ether keeps the answer. Only a yes is kept.
static SEEN: LazyLock<Mutex<HashMap<String, u64>>> = LazyLock::new(Mutex::default);

/// The token of `c` can see `repo`.
async fn sees(app: &App, c: &GitConn, repo: &str) -> Result<bool, GhError> {
    let key = format!("{} {}", c.id, repo.to_lowercase());
    let now = app.now();
    {
        let mut seen = SEEN.lock().expect("the lock of the seen repositories");
        seen.retain(|_, until| now < *until);
        if seen.contains_key(&key) {
            return Ok(true);
        }
    }
    let token = secret(app, c).await.map_err(|e| GhError(e.to_string()))?;
    let yes = Github::new(&app.git_hosts, &token).sees(repo).await?;
    if yes {
        SEEN.lock()
            .expect("the lock of the seen repositories")
            .insert(key, now + SEEN_MS);
    }
    Ok(yes)
}

// ---- Azure DevOps ----

fn org_of(c: &GitConn) -> String {
    ether_git::ado::org_name(c.org.as_deref().unwrap_or_default())
}

fn in_org<'a>(s: &'a Scope, org: &str) -> Option<&'a GitConn> {
    s.all().find(|c| org_of(c).eq_ignore_ascii_case(org))
}

/// The connection to the organization `org` that `acts_as` may use.
pub(crate) async fn of_org(app: &Core, acts_as: &ActsAs, org: &str) -> Res<Option<GitConn>> {
    let s = scope(app, GitHost::AzureDevops, acts_as).await?;
    Ok(in_org(&s, org).cloned())
}

/// The organization of a name with none (`project/repo`): the kept one, else
/// that of the first connection, the person's own ones first.
async fn short_org(app: &Core, s: &Scope) -> Res<Option<String>> {
    let kept = app
        .deployment()
        .await?
        .map(|d| d.ado_short)
        .unwrap_or_default();
    if let Some(org) = kept.get(&s.key) {
        return Ok(Some(org.clone()));
    }
    if let Some(c) = s.own.first() {
        return Ok(Some(org_of(c)));
    }
    // The organization of the shared names, unless its connection is one
    // that this person may not use.
    let is = |c: &GitConn, org: &str| org_of(c).eq_ignore_ascii_case(org);
    if let Some(org) = kept.get("")
        && (s.shared.iter().any(|c| is(c, org)) || !s.closed.iter().any(|c| is(c, org)))
    {
        return Ok(Some(org.clone()));
    }
    Ok(s.shared.first().map(org_of))
}

/// Keeps the organization that a name with none has now, before the
/// connections of `person` (None: the shared ones) change: `new` is the
/// organization that comes, or None for a removal. So a project from the time
/// with one organization stays in it, also when its connection is removed and
/// made again. With one organization before and after, nothing is kept.
pub(crate) async fn keep_short(app: &Core, person: Option<&str>, new: Option<&str>) -> Res<()> {
    let acts_as = match person {
        Some(p) => ActsAs::Owner { person: p.into() },
        None => ActsAs::Agent {
            agent: String::new(),
        },
    };
    let s = scope(app, GitHost::AzureDevops, &acts_as).await?;
    let Some(now) = short_org(app, &s).await? else {
        return Ok(());
    };
    let other = s
        .all()
        .map(org_of)
        .chain(new.map(ether_git::ado::org_name))
        .any(|o| !o.eq_ignore_ascii_case(&now));
    let Some(d) = app.deployment().await? else {
        return Ok(());
    };
    if !other || d.ado_short.contains_key(&s.key) {
        return Ok(());
    }
    let mut kept = d.ado_short;
    kept.insert(s.key, now);
    app.spaces
        .patch::<Deployment>(DEPLOYMENT, &d.id, json!({ "ado_short": kept }))
        .await
}

/// The deployment has connections to more than one Azure DevOps organization:
/// a list then names the organization of each repository.
pub(crate) async fn several_orgs(app: &Core) -> Res<bool> {
    let mut orgs: Vec<String> = app
        .spaces
        .list::<GitConn>(DEPLOYMENT, None)
        .await?
        .iter()
        .filter(|c| c.host == GitHost::AzureDevops)
        .map(|c| org_of(c).to_lowercase())
        .collect();
    orgs.sort();
    orgs.dedup();
    Ok(orgs.len() > 1)
}

// ---- Tokens ----

/// The token of a connection for a run acting as `acts_as`: the stored
/// token; for a GitHub App connection a token of the installation that covers
/// the owner of `repo`, narrowed to `repo`, which makes commits pushed and
/// PRs opened show as the app's bot; for a Microsoft Entra connection the
/// acting identity's Entra token (see [`crate::identity`]).
pub(crate) async fn conn_token(
    app: &App,
    conn: &GitConn,
    acts_as: &ActsAs,
    repo: Option<&str>,
) -> Res<String> {
    if conn.auth == GitAuth::Entra {
        // No stored secret: the acting identity's token, never the
        // deployment's own.
        return crate::identity::entra_token(app, acts_as, &ether_git::ado::ado_scope()).await;
    }
    if conn.auth != GitAuth::App {
        return secret(app, conn).await;
    }
    let auth = app_auth(app, conn, installation_for(conn, repo)?).await?;
    ether_git::github_app::installation_token(
        &app.git_hosts,
        &TOKENS,
        &conn.id,
        &auth,
        repo,
        now_ms() / 1000,
    )
    .await
    .inspect_err(|e| {
        // The app itself: its key was removed, or the app is gone.
        if e.0.starts_with("401") {
            Ear::new(&app.refusals, &conn.id).status(401);
        }
    })
    .map_err(|e| refused(format!("GitHub App token: {e}")))
}

/// The stored secret of a connection: a token, or the key of a GitHub App.
/// Of a person's sign-in, the access token ([`crate::github_user`]).
async fn secret(app: &App, conn: &GitConn) -> Res<String> {
    if conn.auth == GitAuth::User {
        return crate::github_user::token(app, conn).await;
    }
    app.secret(&conn.id)
        .await?
        .ok_or_else(|| refused("the Git token is gone"))
}

/// The installation of a GitHub App connection for `repo`: only that of the
/// repository's owner. GitHub narrows a token by the repository's name with
/// no owner, so another installation could give a token for a repository of
/// the same name of another owner.
fn installation_for(conn: &GitConn, repo: Option<&str>) -> Res<u64> {
    let owner = repo.map(|r| r.split('/').next().unwrap_or_default());
    match owner {
        Some(o) => owner_in(conn, o)
            .and_then(|o| o.installation)
            .ok_or_else(|| refused(format!("the GitHub App has no installation on \"{o}\""))),
        None => conn
            .installation_id
            .ok_or_else(|| refused("the GitHub App connection has no installation")),
    }
}

async fn app_auth(app: &App, conn: &GitConn, installation: u64) -> Res<AppAuth> {
    Ok(AppAuth {
        app_id: conn.app_id.clone().unwrap_or_default(),
        pem: secret(app, conn).await?,
        installation,
    })
}

/// The token for REST reads of public GitHub repositories by a run on
/// `repo`: only from a GitHub App connection, and one that opens no private
/// repository but `repo` ([`ether_git::github_app::public_token`]). None for any
/// other connection: a person's token could open their private repositories.
pub(crate) async fn public_read_token(
    app: &App,
    acts_as: &ActsAs,
    repo: &str,
) -> Res<Option<String>> {
    let conn = pick(app, GitHost::Github, acts_as, Some(repo)).await?;
    if conn.auth != GitAuth::App {
        return Ok(None);
    }
    ether_git::github_app::public_token(
        &app.git_hosts,
        &TOKENS,
        &conn.id,
        &app_auth(app, &conn, installation_for(&conn, Some(repo))?).await?,
        repo,
        now_ms() / 1000,
    )
    .await
    .map(Some)
    .map_err(|e| refused(format!("GitHub App token: {e}")))
}

// ---- The repositories of a connection ----

/// The repositories that `conn` reaches as `acts_as`: for a GitHub App those
/// of every installation of the connection, for Microsoft Entra what the
/// identity can see. Also keeps the owners that the list shows.
pub(crate) async fn repos(app: &App, conn: &GitConn, acts_as: &ActsAs) -> Res<Vec<Repo>> {
    let said = |e: GhError| refused(e.to_string());
    if conn.host == GitHost::AzureDevops {
        let token = conn_token(app, conn, acts_as, None).await?;
        let mut list = ether_git::ado::Ado::for_conn(&app.git_hosts, conn, &token)
            .repos()
            .await
            .map_err(said)?;
        if several_orgs(app).await? {
            let org = org_of(conn);
            for r in &mut list {
                r.full_name = format!("{org}/{}", r.full_name);
            }
        }
        return Ok(list);
    }
    if conn.auth != GitAuth::App {
        let gh = Github::new(&app.git_hosts, &secret(app, conn).await?);
        let (list, owners) = if conn.auth == GitAuth::User {
            let list = gh.user_app_repos().await.map_err(said)?;
            let owners = repo_owners(&list);
            (list, owners)
        } else {
            let list = gh.repos().await.map_err(said)?;
            let owners = token_owners(&conn.login, &list);
            (list, owners)
        };
        // The list is the answer; a write that fails only leaves the old owners.
        let _ = keep_owners(app, conn, owners).await;
        return Ok(list);
    }
    let conn = with_owners(app, conn).await?;
    let (mut out, mut fault, mut any) = (Vec::new(), None, false);
    for o in conn.owners.iter().flatten() {
        let Some(installation) = o.installation else {
            continue;
        };
        let read = async {
            let auth = app_auth(app, &conn, installation).await?;
            let now = now_ms() / 1000;
            let token = ether_git::github_app::installation_token(
                &app.git_hosts,
                &TOKENS,
                &conn.id,
                &auth,
                None,
                now,
            )
            .await
            .map_err(said)?;
            Github::new(&app.git_hosts, &token)
                .installation_repos()
                .await
                .map_err(said)
        };
        match read.await {
            Ok(list) => {
                any = true;
                out.extend(list);
            }
            // One installation that is gone does not hide the others.
            Err(e) => {
                ether_data::log::log_line(&format!(
                    "git: the repositories of {} ({}): {e}",
                    o.name, conn.login
                ));
                fault = fault.or(Some(refused(format!(
                    "the repositories of {}: {e}",
                    o.name
                ))));
            }
        }
    }
    match fault {
        Some(e) if !any => Err(e),
        _ => Ok(out),
    }
}
