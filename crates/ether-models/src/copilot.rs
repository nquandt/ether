//! The sign-in of a person to GitHub Copilot.
//!
//! A person signs in from the web with the GitHub device flow (RFC 8628):
//! Ether asks GitHub for a device code, shows the user code and the
//! verification URL, and polls GitHub in a background task until the person
//! approves. The long-lived GitHub token is then the person's secret in the
//! deployment store (the secret of their `github_copilot` backend), so any
//! node can serve their runs. What a node does with it is in
//! `ether-model-hosts`.
//!
//! A personal login serves that person's own runs only: never an agent,
//! never another person.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::Serialize;
use tokio::sync::watch;
use utoipa::ToSchema;

use ether_data::model::DEPLOYMENT;
use ether_data::types::{Backend, BackendKind};
use ether_data::util::{new_id, now_ms};
use ether_git::device_flow::{DeviceFlow, Poll, SignInState};
use ether_model_hosts::copilot::{COPILOT_HEADERS, Copilot};

use crate::Models;

/// The OAuth client ID of the device sign-in.
const CLIENT_ID: &str = "Iv1.b507a08c87ecfe98";
/// The scope of the GitHub token.
const SCOPE: &str = "read:user";
/// The models offered when the Copilot model list cannot be read.
const FALLBACK_MODELS: [&str; 3] = ["claude-sonnet-4.6", "claude-haiku-4.5", "gemini-3.8-flash"];

/// A device sign-in to GitHub Copilot. The device code stays on the node.
#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct CopilotSignIn {
    pub state: SignInState,
    /// The code that the person enters on GitHub.
    pub user_code: String,
    /// Where the person enters the code.
    pub verification_uri: String,
    /// Seconds that the code lives, from the start.
    pub expires_in: u64,
    /// When the code expires (ms since 1970).
    pub expires_at: u64,
    /// Seconds between two polls of GitHub now. It grows when GitHub asks
    /// to slow down.
    pub interval: u64,
    /// The GitHub login, once signed in.
    pub login: Option<String>,
    /// The person's `github_copilot` backend, once signed in.
    pub backend: Option<String>,
    pub error: Option<String>,
}

struct Flow {
    tx: Arc<watch::Sender<CopilotSignIn>>,
    task: Option<tokio::task::AbortHandle>,
}

/// The sign-ins to GitHub Copilot in progress on this node. In memory only.
pub struct SignIns {
    device: DeviceFlow,
    flows: Mutex<HashMap<String, Flow>>,
}

impl SignIns {
    pub(crate) fn new(copilot: &Copilot) -> Self {
        SignIns {
            device: DeviceFlow::new(copilot.github(), COPILOT_HEADERS[0].1),
            flows: Mutex::default(),
        }
    }

    /// Sets the length of one second of the poll interval. Tests set zero,
    /// so the poll loop does not wait.
    pub fn set_poll_unit(&self, d: Duration) {
        self.device.set_poll_unit(d);
    }

    /// The person's sign-in, if one started on this node.
    pub fn status(&self, person: &str) -> Option<CopilotSignIn> {
        self.flows
            .lock()
            .expect("the flows lock")
            .get(person)
            .map(|f| f.tx.borrow().clone())
    }

    /// Follows the person's sign-in.
    pub fn watch(&self, person: &str) -> Option<watch::Receiver<CopilotSignIn>> {
        self.flows
            .lock()
            .expect("the flows lock")
            .get(person)
            .map(|f| f.tx.subscribe())
    }

    /// Stops the person's sign-in. True if one was pending.
    pub fn cancel(&self, person: &str) -> bool {
        let Some(f) = self.flows.lock().expect("the flows lock").remove(person) else {
            return false;
        };
        if let Some(t) = f.task {
            t.abort();
        }
        let mut was = false;
        f.tx.send_modify(|s| {
            if s.state == SignInState::Pending {
                s.state = SignInState::Cancelled;
                was = true;
            }
        });
        was
    }
}

/// Starts a device sign-in for a person. An earlier one of the same person
/// stops. GitHub is polled in the background; follow it with
/// [`SignIns::status`].
pub async fn start_sign_in(m: &Arc<Models>, person: &str) -> Result<CopilotSignIn, String> {
    let c = &m.sign_ins;
    c.cancel(person);
    let code = c.device.start(CLIENT_ID, Some(SCOPE)).await?;
    let state = CopilotSignIn {
        state: SignInState::Pending,
        user_code: code.user_code,
        verification_uri: code.verification_uri,
        expires_in: code.expires_in,
        expires_at: m.hosts.copilot.now() + code.expires_in * 1000,
        interval: code.interval,
        login: None,
        backend: None,
        error: None,
    };
    let tx = Arc::new(watch::channel(state.clone()).0);
    let task = tokio::spawn(poll(
        m.clone(),
        person.to_string(),
        code.device_code,
        tx.clone(),
    ));
    c.flows.lock().expect("the flows lock").insert(
        person.into(),
        Flow {
            tx,
            task: Some(task.abort_handle()),
        },
    );
    Ok(state)
}

/// The poll loop of one sign-in, then the store of the login.
async fn poll(
    m: Arc<Models>,
    person: String,
    device_code: String,
    tx: Arc<watch::Sender<CopilotSignIn>>,
) {
    let c = &m.sign_ins;
    let fail = |state: SignInState, e: String| {
        tx.send_modify(|s| {
            s.state = state;
            s.error = Some(e);
        })
    };
    let (mut interval, deadline) = {
        let s = tx.borrow();
        (s.interval, s.expires_at)
    };
    let github_token = loop {
        // RFC 8628: wait one interval before each poll, the first too.
        tokio::time::sleep(c.device.wait_for(interval)).await;
        if m.hosts.copilot.now() >= deadline {
            return fail(
                SignInState::Expired,
                "the code expired before it was entered: start again".into(),
            );
        }
        match c.device.poll(CLIENT_ID, &device_code, interval).await {
            Ok(Poll::Done(v)) => break v["access_token"].as_str().unwrap_or_default().to_string(),
            Ok(Poll::Pending) => {}
            Ok(Poll::SlowDown(next)) => {
                interval = next;
                tx.send_modify(|s| s.interval = interval);
            }
            Err(e) => return fail(SignInState::Failed, e),
        }
    };
    match store(&m, &person, &github_token).await {
        Ok((backend, login)) => tx.send_modify(|s| {
            s.state = SignInState::SignedIn;
            s.login = Some(login);
            s.backend = Some(backend);
        }),
        Err(e) => fail(SignInState::Failed, e),
    }
}

/// Checks the GitHub token against Copilot, reads the login and the models,
/// and keeps the token as the secret of the person's `github_copilot`
/// backend (one per person). Returns the backend ID and the login.
async fn store(m: &Models, person: &str, github_token: &str) -> Result<(String, String), String> {
    let (core, c) = (&m.core, &m.hosts.copilot);
    c.forget(person);
    // An owner removed them while GitHub waited for the code.
    core.still_here(person).await?;
    let t = c.token(person, github_token).await?;
    let login = c.login(github_token).await?;
    let mut models = c.models(&t).await.unwrap_or_default();
    if models.is_empty() {
        models = FALLBACK_MODELS.iter().map(|m| m.to_string()).collect();
    }
    let mine = core
        .spaces
        .every::<Backend>(DEPLOYMENT, None)
        .await
        .map_err(|e| e.to_string())?
        .into_iter()
        .find(|b| b.kind == BackendKind::GithubCopilot && b.person.as_deref() == Some(person));
    let default_model = mine
        .as_ref()
        .map(|b| b.default_model.clone())
        .filter(|m| models.contains(m))
        .or_else(|| models.iter().find(|m| m.contains("sonnet")).cloned())
        .unwrap_or_else(|| models[0].clone());
    let b = Backend {
        version: 0,
        id: mine
            .as_ref()
            .map(|b| b.id.clone())
            .unwrap_or_else(|| new_id("be")),
        name: "GitHub Copilot".into(),
        kind: BackendKind::GithubCopilot,
        base_url: None,
        azure: None,
        catalog: Default::default(),
        models,
        default_model,
        provider: None,
        person: Some(person.into()),
        account: Some(login.clone()),
        has_secret: true,
        created: mine.as_ref().map(|b| b.created).unwrap_or_else(now_ms),
    };
    core.set_secret(&b.id, github_token)
        .await
        .map_err(|e| e.to_string())?;
    core.spaces
        .put(DEPLOYMENT, &b)
        .await
        .map_err(|e| e.to_string())?;
    Ok((b.id, login))
}
