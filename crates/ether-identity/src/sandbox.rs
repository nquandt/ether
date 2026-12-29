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

use crate::Credentials;
use ether_core::facts::{Core, refused};
use ether_core::spaces::Res;
use ether_data::model::DEPLOYMENT;
use ether_data::types::{ActsAs, GitConn, GitHost, SandboxIdentity};
use ether_git::hosts::Host;

/// Binds `acts_as` to `sandbox`, for the run `run` in `space`. A sandbox
/// that is made again (a retry of the same lease epoch) keeps its binding;
/// a binding to another identity is refused.
pub async fn bind(core: &Core, sandbox: &str, space: &str, run: &str, acts_as: &ActsAs) -> Res<()> {
    let b = SandboxIdentity {
        id: sandbox.into(),
        run: run.into(),
        space: space.into(),
        acts_as: acts_as.clone(),
        created: core.now(),
    };
    match core
        .spaces
        .get::<SandboxIdentity>(DEPLOYMENT, sandbox)
        .await?
    {
        Some(old) if old.acts_as == b.acts_as && old.run == b.run => Ok(()),
        Some(_) => Err(refused(format!(
            "the sandbox {sandbox} is bound to another identity"
        ))),
        None => core.spaces.put(DEPLOYMENT, &b).await,
    }
}

/// Binds a kept sandbox to the next run of its thread. Only within the same
/// space and the same acting identity: a sandbox never changes who it is.
pub async fn rebind(
    core: &Core,
    sandbox: &str,
    space: &str,
    run: &str,
    acts_as: &ActsAs,
) -> Res<()> {
    let old = core
        .spaces
        .get::<SandboxIdentity>(DEPLOYMENT, sandbox)
        .await?
        .ok_or_else(|| refused(format!("the sandbox {sandbox} has no bound identity")))?;
    if old.acts_as != *acts_as || old.space != space {
        return Err(refused(format!(
            "the sandbox {sandbox} is bound to another identity"
        )));
    }
    core.spaces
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
pub async fn acting(core: &Core, sandbox: &str) -> Res<ActsAs> {
    core.spaces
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
/// behalf: the Git route and the egress layer (`ether::egress_gw`). Only
/// a node with the gateway role hands out a sandbox's credential.
pub async fn token_for_sandbox(
    creds: &Credentials,
    sandbox: &str,
    host: GitHost,
    repo: Option<&str>,
) -> Res<(GitConn, String, Host)> {
    if !creds.gateway {
        return Err(refused(
            "this node has no gateway role: it serves no sandbox",
        ));
    }
    let acts_as = acting(&creds.core, sandbox).await?;
    crate::connections::git_conn(creds, host, &acts_as, repo).await
}

/// The `Authorization` value for `sandbox`'s reads of private Azure Artifacts
/// feeds of the organization `org` (`ether_feeds::AdoIdentity`): the Azure DevOps
/// token of the identity that it acts as, whatever Git host its run is on.
/// From its connection to that organization; with none, from Microsoft Entra
/// (an agent with an Agent ID, or a person with a Microsoft account).
pub async fn ado_authorization(creds: &Credentials, sandbox: &str, org: &str) -> Res<String> {
    if !creds.gateway {
        return Err(refused(
            "this node has no gateway role: it serves no sandbox",
        ));
    }
    let acts_as = acting(&creds.core, sandbox).await?;
    match crate::connections::of_org(&creds.core, &acts_as, org).await? {
        Some(conn) => {
            let token = crate::connections::conn_token(creds, &conn, &acts_as, None).await?;
            Ok(
                ether_git::ado::Ado::for_conn(&creds.git_hosts, &conn, &token)
                    .authorization(&token),
            )
        }
        None if creds.entra.is_some() => {
            crate::microsoft::entra_token(creds, &acts_as, &ether_git::ado::ado_scope())
                .await
                .map(|t| format!("Bearer {t}"))
        }
        None => Err(refused(format!(
            "connect Azure DevOps first: the organization \"{org}\" (Settings, My accounts or Shared Git), with a token that may read packages"
        ))),
    }
}

/// The token for `sandbox`'s REST reads of public GitHub repositories, when
/// there is one that opens no private repository but `repo`, the run's own.
pub async fn public_read_token(
    creds: &Credentials,
    sandbox: &str,
    repo: &str,
) -> Res<Option<String>> {
    if !creds.gateway {
        return Ok(None);
    }
    let acts_as = acting(&creds.core, sandbox).await?;
    crate::connections::public_read_token(creds, &acts_as, repo).await
}
