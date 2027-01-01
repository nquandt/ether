//! The routes of the Git connections, and the ways to add one: a token, a
//! GitHub App with its key, and Azure DevOps with Microsoft Entra.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use serde::Deserialize;
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use crate::{Connections, S, github_app, sign_in};
use ether_api::setup::ApiError;
use ether_core::Core;
use ether_core::refusals::{Fault, faulty};
use ether_core::spaces::Res;
use ether_data::model::{Cmd, DEPLOYMENT};
use ether_data::types::{ActsAs, GitAuth, GitConn, GitHost, GitOwner, GithubSignIn, Person};
use ether_data::util::{new_id, now_ms};
use ether_git::ado::{Ado, ado_scope};
use ether_git::github::Github;
use ether_git::github_app::{AppAuth, AppKey, TOKENS, installation_token};
use ether_git::hosts::Repo;
use ether_http::{Fail, Me, R, bad, forbidden, not_found, visible_to};
use ether_identity::{Credentials, connections};

pub(crate) fn routes() -> OpenApiRouter<Arc<Connections>> {
    OpenApiRouter::new()
        .routes(routes!(git_conns, add_git))
        .routes(routes!(
            github_sign_in,
            github_sign_in_status,
            github_sign_in_cancel
        ))
        .routes(routes!(delete_git))
        .routes(routes!(git_repos))
        .routes(routes!(refresh_git))
}

#[derive(Deserialize, ToSchema)]
// The comment of `auth` is in the API document, so its link stays as it is.
#[allow(rustdoc::broken_intra_doc_links)]
pub struct NewGitConn {
    pub host: GitHost,
    /// `pat` (the default), `app` (a GitHub App of the deployment) or
    /// `entra` (Azure DevOps with Microsoft Entra: no token; each run acts
    /// as its own identity, see [`crate::identity`]).
    pub auth: Option<GitAuth>,
    /// For a token connection: the token.
    #[serde(default)]
    pub token: String,
    /// For Azure DevOps: the organization URL. With `entra`, the
    /// deployment's `ETHER_ADO_ORG` when not given.
    pub org: Option<String>,
    /// A personal connection of the signed-in person; else a shared one.
    #[serde(default)]
    pub personal: bool,
    /// For a GitHub App: the app ID (or client ID).
    pub app_id: Option<String>,
    /// For a GitHub App: the private key (PEM). Ether keeps it as a secret.
    pub private_key: Option<String>,
    /// For a GitHub App: one installation. If not given, Ether uses the
    /// installation on `repo`; with none of both, every installation that
    /// the app has now.
    pub installation_id: Option<u64>,
    /// For a GitHub App: a repository (`owner/name`) where the app is
    /// installed, to find the installation.
    pub repo: Option<String>,
}

#[utoipa::path(get, path = "/git", tag = "git", responses((status = 200, body = Vec<GitConn>)))]
async fn git_conns(State(conns): S, p: Me) -> R<Vec<GitConn>> {
    let creds = &conns.creds;
    let all = creds.core.spaces.every::<GitConn>(DEPLOYMENT, None).await?;
    Ok(Json(
        all.into_iter()
            .filter(|g| visible_to(g.person.as_deref(), false, &p))
            .map(|g| shown_git(g, &p))
            .collect(),
    ))
}

/// A connection as `p` sees it: the owners behind a shared GitHub connection
/// are for the owners of the deployment, as its repositories are.
fn shown_git(mut g: GitConn, p: &Person) -> GitConn {
    if g.host == GitHost::AzureDevops {
        g.owners = Some(connections::org_owner(g.org.as_deref().unwrap_or_default()));
    } else if g.person.is_none() && !p.owner {
        g.owners = None;
    }
    g
}

/// Adds a Git host connection: a token, or a GitHub App (owner only). Ether
/// checks it first: for an app, it gets one installation token.
#[utoipa::path(post, path = "/git", tag = "git", request_body = NewGitConn,
    responses((status = 200, body = GitConn), (status = 400, body = ApiError)))]
async fn add_git(State(conns): S, p: Me, Json(b): Json<NewGitConn>) -> R<GitConn> {
    let creds = &conns.creds;
    if b.auth == Some(GitAuth::App) {
        return add_github_app(creds, &p, b).await.map(Json);
    }
    if b.auth == Some(GitAuth::Entra) {
        return add_ado_entra(creds, &p, b).await.map(Json);
    }
    if b.auth == Some(GitAuth::User) {
        return Err(bad("sign in to GitHub: POST /git/sign-in"));
    }
    let token = b.token.trim().to_string();
    if token.is_empty() {
        return Err(bad("enter the token"));
    }
    let mut account = None;
    let login = match b.host {
        GitHost::Github => Github::new(&creds.git_hosts, &token)
            .login()
            .await
            .map_err(|e| bad(format!("GitHub refused the token: {e}")))?,
        GitHost::AzureDevops => {
            let org = b
                .org
                .clone()
                .ok_or_else(|| bad("enter the organization URL"))?;
            let ado = Ado::new(&creds.git_hosts, &org, &token);
            let login = ado
                .login()
                .await
                .map_err(|e| bad(format!("Azure DevOps refused the token: {e}")))?;
            // Who it is, for the trusted authors of the person's projects.
            account = ado.me().await.ok();
            login
        }
    };
    let owners = match b.host {
        // A token that cannot list its repositories still works: Ether asks
        // for each repository then.
        GitHost::Github => Github::new(&creds.git_hosts, &token)
            .repos()
            .await
            .ok()
            .map(|r| connections::token_owners(&login, &r)),
        GitHost::AzureDevops => b.org.as_deref().map(connections::org_owner),
    };
    let person = (b.personal || !p.owner).then(|| p.id.clone());
    if let Some(org) = &b.org {
        connections::keep_short(&creds.core, person.as_deref(), Some(org)).await?;
    }
    let mut conn = GitConn {
        id: new_id("git"),
        host: b.host,
        auth: GitAuth::Pat,
        login,
        org: b.org,
        person,
        app_id: None,
        installation_id: None,
        account,
        owners,
        ended: false,
        created: now_ms(),
    };
    keep_git(creds, &mut conn, &token).await?;
    Ok(Json(conn))
}

/// Stores a new connection and its secret. When the host refused the
/// credential of the same account before, the connection keeps its ID.
async fn keep_git(creds: &Credentials, conn: &mut GitConn, secret: &str) -> Result<(), Fail> {
    if let Some(id) = replaced(&creds.core, conn).await? {
        conn.id = id;
    }
    creds.core.set_secret(&conn.id, secret).await?;
    creds.core.spaces.put(DEPLOYMENT, conn).await?;
    creds.core.refusals.renewed(&conn.id);
    Ok(())
}

/// The connection whose refused credential `new` replaces: the same account
/// of the same person on the same host. The caller keeps its ID, so the
/// problem closes and nothing points to a dead connection.
async fn replaced(core: &Core, new: &GitConn) -> Res<Option<String>> {
    let faults = core.spaces.every::<Fault>(DEPLOYMENT, None).await?;
    for c in core.spaces.every::<GitConn>(DEPLOYMENT, None).await? {
        let same = (c.host, c.auth, &c.login, &c.org, &c.person, &c.app_id)
            == (
                new.host,
                new.auth,
                &new.login,
                &new.org,
                &new.person,
                &new.app_id,
            );
        if same && faulty(core, &faults, &c.id).await? {
            return Ok(Some(c.id));
        }
    }
    Ok(None)
}

/// The login of a Microsoft Entra connection: it acts as no one of its own.
pub const ENTRA_LOGIN: &str = "Microsoft Entra";

/// An Azure DevOps connection of the deployment with Microsoft Entra: no
/// stored secret. Each run acts as its own identity: a project run of an
/// agent as the agent's Agent ID agent user, a personal run as the person
/// (their delegated token). Ether checks it first with the owner's own
/// delegated token.
async fn add_ado_entra(creds: &Credentials, p: &Person, b: NewGitConn) -> Result<GitConn, Fail> {
    if !p.owner {
        return Err(forbidden(
            "only an owner can connect Azure DevOps with Microsoft Entra",
        ));
    }
    if b.host != GitHost::AzureDevops {
        return Err(bad(
            "a Microsoft Entra connection is for Azure DevOps; GitHub takes an app or a token",
        ));
    }
    if creds.entra.is_none() {
        return Err(bad(
            "Azure DevOps with Microsoft Entra needs Entra sign-in on this deployment",
        ));
    }
    let org = b
        .org
        .map(|o| o.trim().trim_end_matches('/').to_string())
        .filter(|o| !o.is_empty())
        .or_else(|| creds.git_hosts.ado_org())
        .ok_or_else(|| bad("enter the organization URL (or set ETHER_ADO_ORG in Ether's settings on the server)"))?;
    let me = ActsAs::Owner {
        person: p.id.clone(),
    };
    let token = ether_identity::microsoft::entra_token(creds, &me, &ado_scope())
        .await
        .map_err(|e| bad(Fail::from(e).words()))?;
    Ado::bearer(&creds.git_hosts, &org, &token)
        .login()
        .await
        .map_err(|e| {
            bad(format!(
                "Azure DevOps refused your Microsoft account (are you in the organization?): {e}. Microsoft Entra reaches only organizations in the Entra tenant of this deployment: connect an organization of another tenant with a token"
            ))
        })?;
    connections::keep_short(&creds.core, None, Some(&org)).await?;
    let conn = GitConn {
        id: new_id("git"),
        host: GitHost::AzureDevops,
        auth: GitAuth::Entra,
        login: ENTRA_LOGIN.into(),
        owners: Some(connections::org_owner(&org)),
        org: Some(org),
        person: None,
        app_id: None,
        installation_id: None,
        account: None,
        ended: false,
        created: now_ms(),
    };
    creds.core.spaces.put(DEPLOYMENT, &conn).await?;
    Ok(conn)
}

/// A GitHub App connection of the deployment: agents push and open PRs as
/// the app's bot.
async fn add_github_app(creds: &Credentials, p: &Person, b: NewGitConn) -> Result<GitConn, Fail> {
    if !p.owner {
        return Err(forbidden("only an owner can connect a GitHub App"));
    }
    if b.host != GitHost::Github {
        return Err(bad(
            "an app connection is for GitHub; Azure DevOps takes a token or the managed identity",
        ));
    }
    let app_id = b.app_id.unwrap_or_default().trim().to_string();
    let pem = b.private_key.unwrap_or_default();
    let key = AppKey::from_pem(&app_id, &pem).map_err(|e| bad(e.0))?;
    let now_s = now_ms() / 1000;
    let jwt = key.jwt(now_s).map_err(|e| bad(e.0))?;
    let gh = Github::new(&creds.git_hosts, &jwt);
    let slug = gh
        .app_slug()
        .await
        .map_err(|e| bad(format!("GitHub refused the app ID or key: {e}")))?;
    let owners = match (b.installation_id, b.repo.as_deref().map(str::trim)) {
        (Some(i), _) => vec![gh.installation(i).await.map_err(|e| {
            bad(format!(
                "GitHub does not know the installation {i} of the app: {e}"
            ))
        })?],
        (None, Some(repo)) if !repo.is_empty() => vec![GitOwner {
            name: repo.split('/').next().unwrap_or_default().into(),
            installation: Some(
                gh.repo_installation(repo)
                    .await
                    .map_err(|e| bad(format!("the app is not installed on {repo}: {e}")))?,
            ),
        }],
        _ => gh.app_installations().await.map_err(|e| bad(e.0))?,
    };
    let Some(installation) = owners.first().and_then(|o| o.installation) else {
        return Err(bad("install the app on an account or repository first"));
    };
    let id = new_id("git");
    let auth = AppAuth {
        app_id: app_id.clone(),
        pem: pem.clone(),
        installation,
    };
    installation_token(&creds.git_hosts, &TOKENS, &id, &auth, None, now_s)
        .await
        .map_err(|e| bad(format!("GitHub gave no installation token: {e}")))?;
    let mut conn = GitConn {
        id,
        host: GitHost::Github,
        auth: GitAuth::App,
        login: format!("{slug}[bot]"),
        org: None,
        person: None,
        app_id: Some(app_id),
        installation_id: Some(installation),
        account: None,
        owners: Some(owners),
        ended: false,
        created: now_ms(),
    };
    keep_git(creds, &mut conn, pem.trim()).await?;
    Ok(conn)
}

#[derive(Deserialize, ToSchema)]
pub struct NewGithubSignIn {
    /// The connection of the GitHub App to sign in with. If not given, the
    /// first GitHub App of the deployment.
    pub app: Option<String>,
}

/// Starts a sign-in to GitHub with the deployment's GitHub App, for the
/// signed-in person: they enter the code on GitHub, and Ether waits for it
/// (follow it with `GET /git/sign-in`). It makes a personal connection.
#[utoipa::path(post, path = "/git/sign-in", tag = "git", request_body = NewGithubSignIn,
    responses((status = 200, body = GithubSignIn), (status = 502, body = ApiError)))]
async fn github_sign_in(State(conns): S, p: Me, Json(b): Json<NewGithubSignIn>) -> R<GithubSignIn> {
    let creds = &conns.creds;
    sign_in::start(creds, &p.id, b.app.as_deref())
        .await
        .map(Json)
        .map_err(|e| Fail::new(StatusCode::BAD_GATEWAY, "unavailable", e))
}

/// The signed-in person's sign-in to GitHub.
#[utoipa::path(get, path = "/git/sign-in", tag = "git",
    responses((status = 200, body = GithubSignIn), (status = 404, body = ApiError)))]
async fn github_sign_in_status(State(conns): S, p: Me) -> R<GithubSignIn> {
    let creds = &conns.creds;
    sign_in::status(&creds.core, &p.id)
        .await?
        .map(Json)
        .ok_or_else(|| not_found("sign-in"))
}

/// Stops the signed-in person's sign-in to GitHub.
#[utoipa::path(delete, path = "/git/sign-in", tag = "git", responses((status = 204)))]
async fn github_sign_in_cancel(State(conns): S, p: Me) -> Result<StatusCode, Fail> {
    let creds = &conns.creds;
    sign_in::cancel(&creds.core, &p.id).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// A personal connection belongs to its person, a shared one to the owners.
fn may_change_git(c: &GitConn, p: &Person, what: &str) -> Result<(), Fail> {
    match c.person.as_deref() {
        Some(x) if x == p.id => Ok(()),
        Some(_) => Err(forbidden(format!(
            "a personal token belongs to its person: only they can {what} it"
        ))),
        None if p.owner => Ok(()),
        None => Err(forbidden(format!(
            "only an owner can {what} a shared Git connection"
        ))),
    }
}

/// Reads again which accounts and organizations a connection covers. For a
/// GitHub App: each installation that the app has now, so also the ones that
/// came after the connection was made.
#[utoipa::path(post, path = "/git/{id}/refresh", tag = "git", params(("id" = String, Path)),
    responses((status = 200, body = GitConn), (status = 400, body = ApiError)))]
async fn refresh_git(State(conns): S, p: Me, Path(id): Path<String>) -> R<GitConn> {
    let creds = &conns.creds;
    let conn = creds
        .core
        .spaces
        .get::<GitConn>(DEPLOYMENT, &id)
        .await?
        .filter(|c| visible_to(c.person.as_deref(), false, &p))
        .ok_or_else(|| not_found("connection"))?;
    may_change_git(&conn, &p, "refresh")?;
    let owners = connections::read_owners(creds, &conn, true)
        .await
        .map_err(|e| bad(format!("the Git host did not say what it covers: {e}")))?;
    if owners.is_empty() {
        return Err(bad(match conn.auth {
            GitAuth::User => {
                "the GitHub App is on no account that you can reach: ask an owner of the organization to install it"
            }
            _ => "the GitHub App is on no account now: install it first",
        }));
    }
    let conn = connections::keep_owners(&creds.core, &conn, owners).await?;
    Ok(Json(shown_git(conn, &p)))
}

#[utoipa::path(delete, path = "/git/{id}", tag = "git", params(("id" = String, Path)), responses((status = 204)))]
async fn delete_git(State(conns): S, p: Me, Path(id): Path<String>) -> Result<StatusCode, Fail> {
    let creds = &conns.creds;
    let conn = creds.core.spaces.get::<GitConn>(DEPLOYMENT, &id).await?;
    if let Some(c) = &conn {
        may_change_git(c, &p, "remove")?;
        if c.host == GitHost::AzureDevops {
            connections::keep_short(&creds.core, c.person.as_deref(), None).await?;
        }
    } else if !p.owner {
        return Err(forbidden(
            "only an owner can remove a shared Git connection",
        ));
    }
    for (kind, id) in [
        ("gitconn", id.clone()),
        ("secret", id.clone()),
        // Of a GitHub App that Ether made.
        ("secret", github_app::extra_secret(&id)),
    ] {
        creds
            .core
            .spaces
            .write(
                DEPLOYMENT,
                Cmd::Delete {
                    kind: kind.into(),
                    id,
                },
            )
            .await?;
    }
    creds.core.refusals.wake();
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(get, path = "/git/{id}/repos", tag = "git", params(("id" = String, Path)),
    responses((status = 200, body = Vec<Repo>)))]
async fn git_repos(State(conns): S, me: Me, Path(id): Path<String>) -> R<Vec<Repo>> {
    let creds = &conns.creds;
    let conn = creds
        .core
        .spaces
        .get::<GitConn>(DEPLOYMENT, &id)
        .await?
        .filter(|c| visible_to(c.person.as_deref(), false, &me))
        .ok_or_else(|| not_found("connection"))?;
    if conn.person.is_none() && conn.auth != GitAuth::Entra && !me.owner {
        return Err(forbidden(
            "only an owner lists the repositories of a shared connection",
        ));
    }
    // A Microsoft Entra connection lists what the signed-in person can see.
    let acts_as = ActsAs::Owner {
        person: me.id.clone(),
    };
    let repos = connections::repos(creds, &conn, &acts_as).await?;
    Ok(Json(repos))
}
