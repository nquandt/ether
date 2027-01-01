//! The routes, and the types that go over them.

use std::collections::BTreeMap;
use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use ether_api::setup::ApiError;
use ether_core::Core;
use ether_data::model::DEPLOYMENT;
use ether_data::types::{AzureMode, Backend, BackendKind, Person};
use ether_data::util::{new_id, now_ms};
use ether_http::{ChangedError, Fail, Me, R, bad, forbidden, not_found, save_edit, visible_to};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use crate::copilot::{self, CopilotSignIn};
use crate::{Models, replaced};
use ether_model_hosts::{azure, pi_models};

type S = State<Arc<Models>>;

/// The routes under `/api/v1`, with their part of the API document. The state
/// is one [`Models`].
pub fn routes() -> OpenApiRouter<Arc<Models>> {
    OpenApiRouter::new()
        .routes(routes!(backends, add_backend))
        .routes(routes!(delete_backend, patch_backend))
        .routes(routes!(copilot_sign_in, copilot_status, copilot_cancel))
        .routes(routes!(copilot_sign_out))
        .routes(routes!(pi_logins))
        .routes(routes!(azure_models))
}

// ---- The models ----

#[derive(Deserialize, ToSchema)]
pub struct NewBackend {
    pub name: String,
    pub kind: BackendKind,
    pub base_url: Option<String>,
    pub models: Vec<String>,
    pub default_model: String,
    pub provider: Option<String>,
    /// The API key. It is stored as a secret and never returned.
    pub secret: Option<String>,
    /// For `azure_openai`: the connection. `base_url` must be an address of
    /// that service.
    pub azure: Option<AzureMode>,
    /// For `azure_openai`: the model behind each of `models`, one of
    /// `GET /azure-models`. Leave out a model whose name is in that list.
    #[serde(default)]
    pub catalog: BTreeMap<String, String>,
    /// The person's own model, for their own chats only: with their own
    /// Anthropic or OpenAI API key. Every person may add one.
    #[serde(default)]
    pub personal: bool,
}

/// The shared models and the signed-in person's own personal logins. Other
/// people's personal logins are not listed.
#[utoipa::path(get, path = "/backends", tag = "models", responses((status = 200, body = Vec<Backend>)))]
async fn backends(State(m): S, p: Me) -> R<Vec<Backend>> {
    let all = m.core.spaces.every::<Backend>(DEPLOYMENT, None).await?;
    Ok(Json(
        all.into_iter()
            .filter(|b| visible_to(b.person.as_deref(), b.kind.is_personal(), &p))
            .collect(),
    ))
}

/// May the person change or remove the backend: their own personal login,
/// or (an owner) a shared model. Nobody else's personal login.
fn may_change_backend(be: &Backend, p: &Person) -> Result<(), Fail> {
    match be.person.as_deref() {
        Some(x) if x == p.id => Ok(()),
        Some(_) => Err(forbidden(
            "a personal login belongs to its person: only they can change it",
        )),
        None if p.owner => Ok(()),
        None => Err(forbidden("only an owner can change a shared model")),
    }
}

/// The endpoint and the catalog names of a new `azure_openai` backend. It
/// asks each model for a few words: a wrong name or a missing role is an
/// error here, not in the first run.
async fn check_azure(
    m: &Models,
    b: &NewBackend,
) -> Result<(String, BTreeMap<String, String>), Fail> {
    let Some(mode) = b.azure else {
        return Err(bad(
            "choose the connection: direct to Foundry, or through an Azure AI Gateway",
        ));
    };
    if b.secret.as_deref().is_some_and(|s| !s.trim().is_empty()) {
        return Err(bad(
            "this model uses the managed identity of Ether and takes no API key",
        ));
    }
    let base = azure::endpoint(mode, b.base_url.as_deref().unwrap_or_default()).map_err(bad)?;
    let mut models: Vec<&str> = b.models.iter().map(String::as_str).collect();
    if models.is_empty() {
        models.push(&b.default_model);
    }
    if !models.contains(&b.default_model.as_str()) || models.iter().any(|m| m.trim().is_empty()) {
        return Err(bad("enter the deployment name or the alias"));
    }
    let known = pi_models::azure();
    let mut catalog = BTreeMap::new();
    for model in &models {
        let name = b.catalog.get(*model).map_or(*model, String::as_str);
        if !known.contains(&name) {
            return Err(bad(format!("choose which Azure OpenAI model {model} is")));
        }
        catalog.insert(model.to_string(), name.to_string());
    }
    for model in &models {
        m.hosts.azure.check(mode, &base, model).await.map_err(bad)?;
    }
    Ok((base, catalog))
}

/// The Azure OpenAI models that Ether knows the settings of.
#[utoipa::path(get, path = "/azure-models", tag = "models", responses((status = 200, body = Vec<String>)))]
async fn azure_models(_me: Me) -> Json<Vec<&'static str>> {
    Json(pi_models::azure())
}

/// Adds a model backend. A `pi_login` backend needs a ready Pi login on this
/// node (see `GET /pi-logins`).
#[utoipa::path(post, path = "/backends", tag = "models", request_body = NewBackend,
    responses((status = 200, body = Backend), (status = 400, body = ApiError)))]
async fn add_backend(State(m): S, p: Me, Json(b): Json<NewBackend>) -> R<Backend> {
    if b.kind == BackendKind::GithubCopilot {
        return Err(bad(
            "sign in with GitHub Copilot instead (POST /copilot/sign-in)",
        ));
    }
    let needs_key = matches!(b.kind, BackendKind::Anthropic | BackendKind::Openai);
    let personal = b.personal || b.kind.is_personal();
    // Not an endpoint of the person's choice: the node calls it from inside
    // the deployment's network.
    if personal && !needs_key && !b.kind.is_personal() {
        return Err(bad(
            "a model of your own is an Anthropic or OpenAI API key, or a login",
        ));
    }
    if !personal && !p.owner {
        return Err(forbidden("only an owner can add a shared model"));
    }
    let azure = match b.kind {
        BackendKind::AzureOpenai => Some(check_azure(&m, &b).await?),
        _ => None,
    };
    let secret = b.secret.filter(|s| !s.trim().is_empty());
    if needs_key && secret.is_none() {
        return Err(bad("enter the API key"));
    }
    if b.kind == BackendKind::OpenaiCompatible && b.base_url.is_none() {
        return Err(bad("enter the endpoint URL"));
    }
    if b.kind == BackendKind::PiLogin {
        let Some(provider) = b.provider.as_deref() else {
            return Err(bad("choose the Pi provider"));
        };
        if !ether_sandbox::harness::pi_ready(provider).await {
            return Err(bad(format!(
                "Pi on this node has no ready login for {provider}: run `pi auth login {provider}` on the node, then add it again"
            )));
        }
    }
    let azure_mode = azure.as_ref().and(b.azure);
    let (base_url, catalog) = match azure {
        Some((base, catalog)) => (Some(base), catalog),
        None if personal => (None, Default::default()),
        None => (b.base_url, Default::default()),
    };
    let mut backend = Backend {
        version: 0,
        id: new_id("be"),
        name: b.name,
        kind: b.kind,
        base_url,
        azure: azure_mode,
        catalog,
        models: if b.models.is_empty() {
            vec![b.default_model.clone()]
        } else {
            b.models
        },
        default_model: b.default_model,
        provider: b.provider,
        person: personal.then(|| p.id.clone()),
        account: None,
        has_secret: secret.is_some(),
        created: now_ms(),
    };
    if let Some(s) = &secret {
        // A new key for a model whose key was refused: it stays that model.
        if let Some(old) = replaced(&m, &backend).await? {
            (backend.id, backend.created) = (old.id, old.created);
        }
        m.core.set_secret(&backend.id, s.trim()).await?;
    }
    m.core.spaces.put(DEPLOYMENT, &backend).await?;
    m.core.refusals.renewed(&backend.id);
    Ok(Json(backend))
}

#[utoipa::path(delete, path = "/backends/{id}", tag = "models", params(("id" = String, Path)),
    responses((status = 204)))]
async fn delete_backend(State(m): S, p: Me, Path(id): Path<String>) -> Result<StatusCode, Fail> {
    let be = m.core.spaces.get::<Backend>(DEPLOYMENT, &id).await?;
    match &be {
        Some(b) => may_change_backend(b, &p)?,
        None if !p.owner => return Err(forbidden("only an owner can remove a model")),
        None => {}
    }
    remove_backend(&m.core, &id).await?;
    m.core.refusals.wake();
    if let Some(person) = be.and_then(|b| b.person) {
        m.hosts.copilot.forget(&person);
    }
    Ok(StatusCode::NO_CONTENT)
}

/// Deletes a backend and its secret.
async fn remove_backend(core: &Core, id: &str) -> Result<(), Fail> {
    for kind in ["backend", "secret"] {
        core.spaces
            .write(
                DEPLOYMENT,
                ether_data::model::Cmd::Delete {
                    kind: kind.into(),
                    id: id.into(),
                },
            )
            .await?;
    }
    Ok(())
}

#[derive(Deserialize, ToSchema)]
pub struct BackendPatch {
    /// The default model; one of the backend's models.
    pub default_model: Option<String>,
    /// The `version` of the object when the form opened. If it changed
    /// since, nothing is saved: 409 `changed` with the current object. Leave
    /// it out to save anyway (the last write wins).
    pub version: Option<u64>,
}

/// Changes a backend: its default model. A shared model: an owner. A
/// personal login: its person only (an owner too cannot).
#[utoipa::path(patch, path = "/backends/{id}", tag = "models", params(("id" = String, Path)),
    request_body = BackendPatch,
    responses((status = 200, body = Backend), (status = 400, body = ApiError), (status = 409, body = ChangedError)))]
async fn patch_backend(
    State(m): S,
    p: Me,
    Path(id): Path<String>,
    Json(b): Json<BackendPatch>,
) -> R<Backend> {
    let mut be = m
        .core
        .spaces
        .get::<Backend>(DEPLOYMENT, &id)
        .await?
        .ok_or_else(|| not_found("model"))?;
    may_change_backend(&be, &p)?;
    let before = be.clone();
    if let Some(model) = b.default_model {
        if !be.models.contains(&model) {
            return Err(bad(format!(
                "{model} is not one of the models of {}",
                be.name
            )));
        }
        be.default_model = model;
    }
    Ok(Json(
        save_edit(&m.core, DEPLOYMENT, &before, &be, b.version).await?,
    ))
}

// ---- GitHub Copilot sign-in ----

/// The code of a new device sign-in.
#[derive(Serialize, ToSchema)]
pub struct DeviceSignIn {
    /// The code that the person enters on GitHub.
    pub user_code: String,
    /// Where the person enters the code.
    pub verification_uri: String,
    /// Seconds that the code lives.
    pub expires_in: u64,
    /// Seconds between two polls of GitHub.
    pub interval: u64,
}

/// Starts a GitHub device sign-in for the signed-in person's Copilot
/// subscription. The node polls GitHub; follow it with
/// `GET /copilot/sign-in`. The login serves only this person's own runs.
#[utoipa::path(post, path = "/copilot/sign-in", tag = "models",
    responses((status = 200, body = DeviceSignIn), (status = 502, body = ApiError)))]
async fn copilot_sign_in(State(m): S, p: Me) -> R<DeviceSignIn> {
    let s = copilot::start_sign_in(&m, &p.id)
        .await
        .map_err(|e| Fail::new(StatusCode::BAD_GATEWAY, "unavailable", e))?;
    Ok(Json(DeviceSignIn {
        user_code: s.user_code,
        verification_uri: s.verification_uri,
        expires_in: s.expires_in,
        interval: s.interval,
    }))
}

/// The signed-in person's device sign-in on this node.
#[utoipa::path(get, path = "/copilot/sign-in", tag = "models",
    responses((status = 200, body = CopilotSignIn), (status = 404, body = ApiError)))]
async fn copilot_status(State(m): S, p: Me) -> R<CopilotSignIn> {
    m.sign_ins
        .status(&p.id)
        .map(Json)
        .ok_or_else(|| not_found("sign-in"))
}

/// Stops the signed-in person's device sign-in.
#[utoipa::path(delete, path = "/copilot/sign-in", tag = "models", responses((status = 204)))]
async fn copilot_cancel(State(m): S, p: Me) -> StatusCode {
    m.sign_ins.cancel(&p.id);
    StatusCode::NO_CONTENT
}

/// Signs the person out of GitHub Copilot: removes their `github_copilot`
/// backend and its GitHub token.
#[utoipa::path(delete, path = "/copilot", tag = "models", responses((status = 204)))]
async fn copilot_sign_out(State(m): S, p: Me) -> Result<StatusCode, Fail> {
    m.sign_ins.cancel(&p.id);
    let mine: Vec<Backend> = m
        .core
        .spaces
        .every::<Backend>(DEPLOYMENT, None)
        .await?
        .into_iter()
        .filter(|b| {
            b.kind == BackendKind::GithubCopilot && b.person.as_deref() == Some(p.id.as_str())
        })
        .collect();
    for b in mine {
        remove_backend(&m.core, &b.id).await?;
    }
    m.hosts.copilot.forget(&p.id);
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Serialize, ToSchema)]
pub struct PiLogin {
    pub provider: String,
    pub ready: bool,
}

/// The Pi providers with a login on this node (`pi auth login <provider>`).
#[utoipa::path(get, path = "/pi-logins", tag = "models", responses((status = 200, body = Vec<PiLogin>)))]
async fn pi_logins(_me: Me) -> Json<Vec<PiLogin>> {
    let mut out = Vec::new();
    for p in [
        "anthropic",
        "github-copilot",
        "openai-codex",
        "google-gemini-cli",
    ] {
        let ready = ether_sandbox::harness::pi_ready(p).await;
        out.push(PiLogin {
            provider: p.into(),
            ready,
        });
    }
    Json(out)
}
