//! The person who is signed in, and the list of all people.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use ether_api::setup::{ApiError, MeInfo, MicrosoftInfo};
use ether_core::Core;
use ether_data::model::DEPLOYMENT;
use ether_data::types::{Person, Theme};
use ether_data::util::now_ms;
use ether_http::{ChangedError, Fail, Me, R, bad, not_found, save_edit};
use serde::Deserialize;
use serde_json::json;
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use crate::oidc::OidcLink;
use crate::{People, S};
use ether_identity::microsoft;

#[utoipa::path(get, path = "/me", tag = "setup", responses((status = 200, body = MeInfo), (status = 401, body = ApiError)))]
async fn me(State(app): S, p: Me) -> R<MeInfo> {
    let d = app
        .deployment()
        .await?
        .ok_or_else(|| not_found("deployment"))?;
    let spaces = app.spaces_of(&p).await?;
    let oidc_linked = !app
        .spaces
        .every::<OidcLink>(DEPLOYMENT, Some(&p.id))
        .await?
        .is_empty();
    let microsoft = match &app.credentials.entra {
        Some(e) => {
            let acct = microsoft::account(&app.credentials, &p).await?;
            Some(MicrosoftInfo {
                keeps_accounts: e.keeps_refresh_tokens(),
                connected: acct.is_some(),
                account: acct.and_then(|a| a.account),
                agent_id: e.agent_id.is_some(),
            })
        }
        None => None,
    };
    Ok(Json(MeInfo {
        person: p.into_person(),
        deployment: d,
        spaces,
        oidc_linked,
        microsoft,
        store_unsaved_ms: app.spaces.health().unsaved_ms(now_ms()),
    }))
}

/// Disconnects the person's Microsoft account: Ether forgets its token, and
/// their personal runs no longer reach Azure DevOps until they sign in
/// again.
#[utoipa::path(delete, path = "/me/microsoft", tag = "setup",
    responses((status = 204, description = "Forgotten")))]
async fn forget_microsoft(State(app): S, p: Me) -> Result<StatusCode, Fail> {
    microsoft::forget_all(&app.credentials, &p).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize, ToSchema)]
pub struct MePatch {
    pub name: Option<String>,
    /// An empty string removes the email.
    pub email: Option<String>,
    /// Hide (or show again) the nudge to add cloud storage.
    pub storage_nudge_dismissed: Option<bool>,
    /// The Assistant may start subagents: second agents, each with one task
    /// and its own sandbox. The stored/API field name remains `helpers`.
    pub helpers: Option<bool>,
    /// Show subagent sessions in the person's thread lists.
    pub list_subagents: Option<bool>,
    /// The theme of the web client: `system`, `light` or `dark`.
    pub theme: Option<Theme>,
    /// The `version` of the object when the form opened. If it changed
    /// since, nothing is saved: 409 `changed` with the current object. Leave
    /// it out to save anyway (the last write wins).
    pub version: Option<u64>,
}

/// Changes the signed-in person's own name, email or settings.
#[utoipa::path(patch, path = "/me", tag = "setup", request_body = MePatch,
    responses((status = 200, body = Person), (status = 400, body = ApiError), (status = 409, body = ChangedError)))]
async fn patch_me(State(app): S, me: Me, Json(b): Json<MePatch>) -> R<Person> {
    let mut p = me.into_person();
    let before = p.clone();
    if let Some(n) = b.name {
        let n = n.trim();
        if n.is_empty() {
            return Err(bad("enter your name"));
        }
        p.name = n.into();
    }
    if let Some(e) = b.email {
        let e = e.trim();
        p.email = (!e.is_empty()).then(|| e.to_string());
    }
    if let Some(d) = b.storage_nudge_dismissed {
        p.storage_nudge_dismissed = d;
    }
    if let Some(h) = b.helpers {
        p.helpers = h;
    }
    if let Some(show) = b.list_subagents {
        p.list_subagents = show;
    }
    if let Some(t) = b.theme {
        p.theme = t;
    }
    Ok(Json(
        save_edit(&app, DEPLOYMENT, &before, &p, b.version).await?,
    ))
}

/// The nodes that the person opted in to hold their personal space, as a
/// list: none yet (a person from before the opt-in) counts as the node that
/// leads the space now.
async fn space_nodes_of(app: &Core, p: &Person) -> Vec<String> {
    match &p.space_nodes {
        Some(list) => list.clone(),
        None => app
            .spaces
            .leader_or_observed(&p.space)
            .await
            .into_iter()
            .collect(),
    }
}

/// Opts a node in to hold the signed-in person's personal space: it may
/// lead or follow it (if its certificate allows the space too).
#[utoipa::path(put, path = "/me/space-nodes/{node}", tag = "setup", params(("node" = String, Path)),
    responses((status = 200, body = Person), (status = 404, body = ApiError)))]
async fn add_space_node(State(app): S, p: Me, Path(node): Path<String>) -> R<Person> {
    let known = node == app.node_id
        || app
            .spaces
            .mesh()
            .peers()
            .iter()
            .any(|x| x.id.to_string() == node);
    if !known {
        return Err(not_found("node"));
    }
    let mut list = space_nodes_of(&app, &p).await;
    if !list.contains(&node) {
        list.push(node);
    }
    set_space_nodes(&app, p.into_person(), list).await
}

/// Takes a node's opt-in back: it no longer leads or follows the signed-in
/// person's personal space. The last node stays.
#[utoipa::path(delete, path = "/me/space-nodes/{node}", tag = "setup", params(("node" = String, Path)),
    responses((status = 200, body = Person), (status = 400, body = ApiError)))]
async fn remove_space_node(State(app): S, p: Me, Path(node): Path<String>) -> R<Person> {
    let mut list = space_nodes_of(&app, &p).await;
    if !list.contains(&node) {
        return Ok(Json(p.into_person()));
    }
    list.retain(|n| *n != node);
    if list.is_empty() {
        return Err(bad(
            "your personal space needs at least one node: opt another node in first",
        ));
    }
    set_space_nodes(&app, p.into_person(), list).await
}

async fn set_space_nodes(app: &People, mut p: Person, list: Vec<String>) -> R<Person> {
    if app.credentials.entra.is_some() {
        return Err(bad(
            "this deployment's servers hold everyone's personal space: there is nothing to choose",
        ));
    }
    app.spaces
        .patch::<Person>(DEPLOYMENT, &p.id, json!({ "space_nodes": list }))
        .await?;
    // The next request for the space finds it here, if this node may hold it.
    if list.contains(&app.node_id) {
        app.spaces.wanted(&p.space).await;
    }
    p.space_nodes = Some(list);
    Ok(Json(p))
}

#[utoipa::path(get, path = "/people", tag = "setup", responses((status = 200, body = Vec<Person>)))]
async fn people(State(app): S, _me: Me) -> R<Vec<Person>> {
    Ok(Json(app.spaces.every::<Person>(DEPLOYMENT, None).await?))
}

pub(crate) fn routes() -> OpenApiRouter<Arc<People>> {
    OpenApiRouter::new()
        .routes(routes!(me, patch_me))
        .routes(routes!(forget_microsoft))
        .routes(routes!(add_space_node, remove_space_node))
        .routes(routes!(people))
}
