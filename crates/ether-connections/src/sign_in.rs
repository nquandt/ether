//! A person signs in to GitHub with the deployment's GitHub App.
//!
//! The GitHub App that the agents use can also sign people in, with the
//! device flow ([`ether_git::device_flow`]): no other app, no client secret and
//! no callback address. An owner of the app turns on "Enable Device Flow" in
//! its settings on GitHub.
//!
//! The sign-in ([`GithubSignIn`]) is a record in the deployment space, so each
//! node can show it. The node that started it polls GitHub. Its end is a
//! personal connection, whose tokens [`ether_identity::github_user`] keeps and
//! renews.

use std::sync::Arc;

use ether_core::Core;
use ether_core::spaces::Res;
use ether_data::model::DEPLOYMENT;
use ether_data::types::{GitAuth, GitConn, GitHost, GithubSignIn};
use ether_data::util::{new_id, now_ms};
use ether_git::device_flow::{Poll, SignInState};
use ether_git::github::Github;
use ether_git::github_app::AppKey;
use ether_identity::{Credentials, github_user};

/// The GitHub App connection `id` of the deployment, or its only one, and
/// the client ID of the app.
async fn app_client(creds: &Credentials, id: Option<&str>) -> Result<String, String> {
    let conn = creds
        .core
        .spaces
        .every::<GitConn>(DEPLOYMENT, None)
        .await
        .map_err(|e| e.to_string())?
        .into_iter()
        .find(|c| {
            c.host == GitHost::Github && c.auth == GitAuth::App && id.is_none_or(|id| c.id == id)
        })
        .ok_or("this Ether has no GitHub App: an owner connects it first (Settings, Shared Git)")?;
    let pem = creds
        .core
        .secret(&conn.id)
        .await
        .map_err(|e| e.to_string())?
        .ok_or("the key of the GitHub App is gone")?;
    let jwt = AppKey::from_pem(conn.app_id.as_deref().unwrap_or_default(), &pem)
        .and_then(|k| k.jwt(now_ms() / 1000))
        .map_err(|e| e.to_string())?;
    Github::new(&creds.git_hosts, &jwt)
        .app_client_id()
        .await
        .map_err(|e| format!("GitHub did not say the client ID of the app: {e}"))
}

/// Starts a sign-in of `person` with the GitHub App of the connection
/// `conn` (None: the first one). An earlier try of the same person ends.
pub async fn start(
    creds: &Arc<Credentials>,
    person: &str,
    conn: Option<&str>,
) -> Result<GithubSignIn, String> {
    let client_id = app_client(creds, conn).await?;
    let code = creds.github_device.start(&client_id, None).await?;
    let s = GithubSignIn {
        id: person.into(),
        attempt: new_id("signin"),
        state: SignInState::Pending,
        user_code: code.user_code,
        verification_uri: code.verification_uri,
        expires_at: creds.core.now() + code.expires_in * 1000,
        login: None,
        connection: None,
        error: None,
        created: creds.core.now(),
    };
    creds
        .core
        .spaces
        .put(DEPLOYMENT, &s)
        .await
        .map_err(|e| e.to_string())?;
    tokio::spawn(follow(
        creds.clone(),
        s.clone(),
        client_id,
        code.device_code,
        code.interval,
    ));
    Ok(s)
}

/// The sign-in of `person`, if there is one. A pending one whose node is
/// gone ends with its code.
pub async fn status(core: &Core, person: &str) -> Res<Option<GithubSignIn>> {
    let s = core.spaces.get::<GithubSignIn>(DEPLOYMENT, person).await?;
    Ok(s.map(|mut s| {
        if s.state == SignInState::Pending && core.now() >= s.expires_at {
            s.state = SignInState::Expired;
            s.error = Some(EXPIRED.into());
        }
        s
    }))
}

const EXPIRED: &str = "the code expired before it was entered: start again";

/// Ends the sign-in of `person`.
pub async fn cancel(core: &Core, person: &str) -> Res<()> {
    core.spaces
        .delete::<GithubSignIn>(DEPLOYMENT, person)
        .await
        .map(|_| ())
}

/// The try `s` is still the one of its person.
async fn current(core: &Core, s: &GithubSignIn) -> Res<bool> {
    let now = core.spaces.get::<GithubSignIn>(DEPLOYMENT, &s.id).await?;
    Ok(now.is_some_and(|n| n.attempt == s.attempt))
}

/// Polls GitHub until the person approves, then keeps the login.
async fn follow(
    creds: Arc<Credentials>,
    mut s: GithubSignIn,
    client_id: String,
    device_code: String,
    interval: u64,
) {
    let mut stopped = creds.core.stopped.clone();
    let done = tokio::select! {
        r = approved(&creds, &s, &client_id, &device_code, interval) => r,
        // The node stops: the person starts again.
        _ = stopped.wait_for(|s| *s) => return,
    };
    match done {
        // Cancelled, or a newer try took over.
        Ok(None) => return,
        Ok(Some((connection, login))) => {
            s.state = SignInState::SignedIn;
            s.connection = Some(connection);
            s.login = Some(login);
        }
        Err((state, e)) => {
            s.state = state;
            s.error = Some(e);
        }
    }
    if current(&creds.core, &s).await.unwrap_or(false)
        && let Err(e) = creds.core.spaces.put(DEPLOYMENT, &s).await
    {
        ether_data::log::log_line(&format!("git: the state of a GitHub sign-in: {e}"));
    }
}

async fn approved(
    creds: &Credentials,
    s: &GithubSignIn,
    client_id: &str,
    device_code: &str,
    mut interval: u64,
) -> Result<Option<(String, String)>, (SignInState, String)> {
    let failed = |e: String| (SignInState::Failed, e);
    let answer = loop {
        // RFC 8628: wait one interval before each poll, the first too.
        tokio::time::sleep(creds.github_device.wait_for(interval)).await;
        if creds.core.now() >= s.expires_at {
            return Err((SignInState::Expired, EXPIRED.into()));
        }
        // With no answer of the space now, the next round asks again.
        if !current(&creds.core, s).await.unwrap_or(true) {
            return Ok(None);
        }
        match creds
            .github_device
            .poll(client_id, device_code, interval)
            .await
            .map_err(failed)?
        {
            Poll::Done(v) => break v,
            Poll::Pending => {}
            Poll::SlowDown(next) => interval = next,
        }
    };
    if !current(&creds.core, s)
        .await
        .map_err(|e| failed(e.to_string()))?
    {
        return Ok(None);
    }
    github_user::connect(creds, &s.id, client_id, &answer)
        .await
        .map(Some)
        .map_err(failed)
}
