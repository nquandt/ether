//! Who a sandbox acts as, and that identity's token.
//!
//! The sandbox is the point of identity. When a run makes its sandbox, the
//! run's acting identity is bound to the sandbox: the agent (its Agent ID
//! agent user) for a project run of the agent, the person for a personal
//! run. The binding is a [`SandboxIdentity`] record in the deployment space
//! (and a label on a remote sandbox), never in the sandbox's environment,
//! so any node of the deployment can look up who sandbox S acts as and mint
//! its token from the deployment's identity: [`token_for_sandbox`].
//!
//! No token goes into the sandbox. It has only the run token, a handle that
//! ends with the run. The Git route (and later an egress layer, see
//! docs/architecture.md) adds the acting identity's token to each call it
//! lets through, because an Azure DevOps token cannot be narrowed to one
//! repository or branch and the route enforces that.
//!
//! Azure DevOps with Microsoft Entra ([`ether_data::types::GitAuth::Entra`]):
//!
//! - An agent: its agent user's token, from [`ether_sign_in::agent_id`]. No Agent ID
//!   set up: the run stops, "set up the agent".
//! - A person: their delegated token, from the refresh token of their last
//!   Entra sign-in (kept sealed in the deployment space). None: the run stops,
//!   "connect your Microsoft account".
//!
//! There is no fallback to the deployment's own identity: it is never an
//! Azure DevOps identity.

use crate::app::App;
use ether_core::facts::{Core, refused};
use ether_core::spaces::Res;
use ether_data::model::DEPLOYMENT;
use ether_data::types::{ActsAs, Agent, GitConn, GitHost, SandboxIdentity};
use ether_git::hosts::Host;
use ether_people::person_token;

/// Binds `acts_as` to `sandbox`, for the run `run` in `space`. A sandbox
/// that is made again (a retry of the same lease epoch) keeps its binding;
/// a binding to another identity is refused.
pub async fn bind(app: &Core, sandbox: &str, space: &str, run: &str, acts_as: &ActsAs) -> Res<()> {
    let b = SandboxIdentity {
        id: sandbox.into(),
        run: run.into(),
        space: space.into(),
        acts_as: acts_as.clone(),
        created: app.now(),
    };
    match app
        .spaces
        .get::<SandboxIdentity>(DEPLOYMENT, sandbox)
        .await?
    {
        Some(old) if old.acts_as == b.acts_as && old.run == b.run => Ok(()),
        Some(_) => Err(refused(format!(
            "the sandbox {sandbox} is bound to another identity"
        ))),
        None => app.spaces.put(DEPLOYMENT, &b).await,
    }
}

/// Binds a kept sandbox to the next run of its thread. Only within the same
/// space and the same acting identity: a sandbox never changes who it is.
pub async fn rebind(
    app: &Core,
    sandbox: &str,
    space: &str,
    run: &str,
    acts_as: &ActsAs,
) -> Res<()> {
    let old = app
        .spaces
        .get::<SandboxIdentity>(DEPLOYMENT, sandbox)
        .await?
        .ok_or_else(|| refused(format!("the sandbox {sandbox} has no bound identity")))?;
    if old.acts_as != *acts_as || old.space != space {
        return Err(refused(format!(
            "the sandbox {sandbox} is bound to another identity"
        )));
    }
    app.spaces
        .put(
            DEPLOYMENT,
            &SandboxIdentity {
                run: run.into(),
                ..old
            },
        )
        .await
}

/// Who `sandbox` acts as.
pub async fn acting(app: &Core, sandbox: &str) -> Res<ActsAs> {
    app.spaces
        .get::<SandboxIdentity>(DEPLOYMENT, sandbox)
        .await?
        .map(|b| b.acts_as)
        .ok_or_else(|| refused(format!("the sandbox {sandbox} has no bound identity")))
}

/// The label value of an acting identity on a sandbox: `agent:<id>` or
/// `person:<id>`.
pub fn label(acts_as: &ActsAs) -> String {
    match acts_as {
        ActsAs::Agent { agent } => format!("agent:{agent}"),
        ActsAs::Owner { person } => format!("person:{person}"),
    }
}

/// The Git host connection of the identity that `sandbox` acts as, its
/// token (cached until five minutes before it expires), and the adapter.
/// The one lookup for every call that leaves for a host on a sandbox's
/// behalf: the Git route and the egress layer ([`crate::egress_gw`]). Only
/// a node with the gateway role hands out a sandbox's credential.
pub async fn token_for_sandbox(
    app: &App,
    sandbox: &str,
    host: GitHost,
    repo: Option<&str>,
) -> Res<(GitConn, String, Host)> {
    if !app.roles.gateway {
        return Err(refused(
            "this node has no gateway role: it serves no sandbox",
        ));
    }
    let acts_as = acting(app, sandbox).await?;
    crate::connections::git_conn(app, host, &acts_as, repo).await
}

/// The `Authorization` value for `sandbox`'s reads of private Azure Artifacts
/// feeds of the organization `org` ([`ether_feeds::AdoIdentity`]): the Azure DevOps
/// token of the identity that it acts as, whatever Git host its run is on.
/// From its connection to that organization; with none, from Microsoft Entra
/// (an agent with an Agent ID, or a person with a Microsoft account).
pub async fn ado_authorization(app: &App, sandbox: &str, org: &str) -> Res<String> {
    if !app.roles.gateway {
        return Err(refused(
            "this node has no gateway role: it serves no sandbox",
        ));
    }
    let acts_as = acting(app, sandbox).await?;
    match crate::connections::of_org(app, &acts_as, org).await? {
        Some(conn) => {
            let token = crate::connections::conn_token(app, &conn, &acts_as, None).await?;
            Ok(ether_git::ado::Ado::for_conn(&app.git_hosts, &conn, &token).authorization(&token))
        }
        None if app.entra.is_some() => entra_token(app, &acts_as, &ether_git::ado::ado_scope())
            .await
            .map(|t| format!("Bearer {t}")),
        None => Err(refused(format!(
            "connect Azure DevOps first: the organization \"{org}\" (Settings, My accounts or Shared Git), with a token that may read packages"
        ))),
    }
}

/// The token for `sandbox`'s REST reads of public GitHub repositories, when
/// there is one that opens no private repository but `repo`, the run's own.
pub async fn public_read_token(app: &App, sandbox: &str, repo: &str) -> Res<Option<String>> {
    if !app.roles.gateway {
        return Ok(None);
    }
    let acts_as = acting(app, sandbox).await?;
    crate::connections::public_read_token(app, &acts_as, repo).await
}

/// An Entra token of `acts_as` for `scope`: the agent user's, or the
/// person's delegated token. Refused, before any call to the host, when the
/// identity is not set up.
pub async fn entra_token(app: &App, acts_as: &ActsAs, scope: &str) -> Res<String> {
    let entra = app.entra.as_ref().ok_or_else(|| {
        refused("Azure DevOps with Microsoft Entra needs Entra sign-in on this deployment (ETHER_ENTRA_TENANT and the rest)")
    })?;
    match acts_as {
        ActsAs::Agent { agent } => {
            let team = app
                .deployment()
                .await?
                .map(|d| d.team_space)
                .unwrap_or_default();
            let a = app
                .spaces
                .get::<Agent>(&team, agent)
                .await?
                .ok_or_else(|| refused(format!("the agent {agent} is gone")))?;
            let Some(setup) = a.agent_id.as_ref() else {
                return Err(refused(ether_sign_in::agent_id::not_set_up(&a.name)));
            };
            let id = entra
                .agent_id
                .as_ref()
                .ok_or_else(|| refused(ether_sign_in::agent_id::NO_BLUEPRINT))?;
            id.user_token(setup, scope)
                .await
                .map_err(|e| refused(format!("the agent {}: {e}", a.name)))
        }
        ActsAs::Owner { person } => person_token(app, entra, person, scope).await,
    }
}
