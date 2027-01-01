//! The tokens of a person who signed in to GitHub with the deployment's GitHub
//! App.
//!
//! The GitHub App that the agents use can also sign people in, with the
//! device flow ([`ether_git::device_flow`]): no other app, no client secret and
//! no callback address. An owner of the app turns on "Enable Device Flow" in
//! its settings on GitHub. The person's token reaches only what both the
//! person and the app may reach, and what it does shows as the person.
//!
//! - **The tokens** are the secret of the person's connection
//!   ([`GitAuth::User`]). An access token lives for 8 hours; Ether renews it
//!   with the refresh token, which lives for 6 months from its last renewal.
//! - **One renewal.** GitHub takes a refresh token one time and then gives a
//!   new pair; the old access token stops too. So the stored pair is the
//!   only one (no node keeps a copy), and the node that renews it first
//!   writes a [`TokenRenewal`] for that refresh token. The others wait for
//!   the new pair.
//! - **The end.** If GitHub refuses the refresh token, the connection is
//!   marked (`ended`) and the person signs in again.
//!
//! The connection serves the person's own runs only, as a personal token.

use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::Credentials;
use crate::connections::repo_owners;
use ether_core::facts::refused;
use ether_core::spaces::{Res, SpaceError, Spaces};
use ether_data::model::{Cmd, DEPLOYMENT, put_cmd};
use ether_data::types::{GitAuth, GitConn, GitHost, Secret, TokenRenewal};
use ether_data::util::{new_id, now_ms, sha256_hex};
use ether_git::device_flow::{CALL_LIMIT, DeviceFlow};
use ether_git::github::Github;

/// An access token is renewed when less than this is left.
const MARGIN_MS: u64 = 10 * 60 * 1000;
/// A renewal that takes longer than this: its node is gone.
const RENEWAL_LIMIT_MS: u64 = 2 * CALL_LIMIT.as_millis() as u64;
/// How often a node looks for the pair that another node renews.
const LOOK_AGAIN: Duration = Duration::from_millis(200);
/// How often a node tries to keep a new pair, and the wait between.
const STORE_TRIES: u32 = 10;
const STORE_AGAIN: Duration = Duration::from_secs(1);

/// Why a person's run cannot use GitHub: the sign-in ended.
pub const SIGN_IN_AGAIN: &str =
    "your GitHub sign-in ended: sign in to GitHub again (Settings, My accounts)";

/// The tokens of a person, as the secret of their connection.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Tokens {
    client_id: String,
    access: String,
    /// None: the app's tokens do not expire.
    refresh: Option<String>,
    /// When the access token expires (ms since 1970).
    expires: Option<u64>,
}

impl Tokens {
    /// From GitHub's answer at `now`.
    fn from_answer(client_id: &str, v: &Value, now: u64) -> Option<Tokens> {
        Some(Tokens {
            client_id: client_id.into(),
            access: v["access_token"].as_str()?.into(),
            refresh: v["refresh_token"].as_str().map(String::from),
            expires: v["expires_in"].as_u64().map(|s| now + s * 1000),
        })
    }

    fn lives(&self, now: u64, margin: u64) -> bool {
        self.expires.is_none_or(|e| now + margin < e)
    }
}

/// Keeps the tokens in GitHub's `answer` to a new sign-in of `person` with the
/// app `client_id`. Gives the ID of the connection and the login.
pub async fn connect(
    creds: &Credentials,
    person: &str,
    client_id: &str,
    answer: &Value,
) -> Result<(String, String), String> {
    let t = Tokens::from_answer(client_id, answer, creds.core.now())
        .ok_or("GitHub gave an answer without a token")?;
    keep(creds, person, t).await
}

/// Keeps the tokens of a new sign-in as the person's connection: the one
/// that this account has already, or a new one. Gives its ID and the login.
async fn keep(creds: &Credentials, person: &str, t: Tokens) -> Result<(String, String), String> {
    let said = |e: SpaceError| e.to_string();
    // An owner removed them while GitHub waited for the code.
    creds.core.still_here(person).await?;
    let gh = Github::new(&creds.git_hosts, &t.access);
    let login = gh
        .login()
        .await
        .map_err(|e| format!("GitHub did not say who signed in: {e}"))?;
    // Unknown now: Ether reads it at the first use.
    let owners = gh.user_app_repos().await.ok().map(|r| repo_owners(&r));
    let old = creds
        .core
        .spaces
        .every::<GitConn>(DEPLOYMENT, None)
        .await
        .map_err(said)?
        .into_iter()
        .find(|c| {
            c.auth == GitAuth::User
                && c.person.as_deref() == Some(person)
                && c.app_id.as_deref() == Some(&t.client_id)
                && c.login.eq_ignore_ascii_case(&login)
        });
    let conn = GitConn {
        id: old
            .as_ref()
            .map(|c| c.id.clone())
            .unwrap_or_else(|| new_id("git")),
        host: GitHost::Github,
        auth: GitAuth::User,
        login: login.clone(),
        org: None,
        person: Some(person.into()),
        app_id: Some(t.client_id.clone()),
        installation_id: None,
        account: None,
        owners,
        ended: false,
        created: old.map(|c| c.created).unwrap_or_else(now_ms),
    };
    creds
        .core
        .spaces
        .write(
            DEPLOYMENT,
            batch(vec![put_cmd(&secret_of(&conn.id, &t)?), put_cmd(&conn)]),
        )
        .await
        .map_err(said)?;
    Ok((conn.id, login))
}

fn batch(cmds: Vec<Cmd>) -> Cmd {
    Cmd::Batch {
        cmds,
        effects: Vec::new(),
    }
}

fn secret_of(conn: &str, t: &Tokens) -> Result<Secret, String> {
    Ok(Secret {
        id: conn.into(),
        value: serde_json::to_string(t).map_err(|e| e.to_string())?,
        created: now_ms(),
    })
}

// ---- The token ----

async fn read(spaces: &Spaces, conn: &str) -> Res<Tokens> {
    let s = spaces
        .get::<Secret>(DEPLOYMENT, conn)
        .await?
        .ok_or_else(|| refused("the GitHub sign-in is gone"))?;
    serde_json::from_str(&s.value).map_err(|_| refused(SIGN_IN_AGAIN))
}

/// The access token of the person's connection `conn`, renewed if it is
/// about to expire.
pub(crate) async fn token(creds: &Credentials, conn: &GitConn) -> Res<String> {
    let t = read(&creds.core.spaces, &conn.id).await?;
    if t.lives(creds.core.now(), MARGIN_MS) {
        return Ok(t.access);
    }
    let r = Renew {
        spaces: creds.core.spaces.clone(),
        device: creds.github_device.clone(),
        conn: conn.clone(),
        now: creds.core.now(),
        t,
    };
    // A task of its own: the refresh token works one time, so the new pair
    // is kept also when the caller is gone.
    let out = tokio::spawn(async move { r.run().await })
        .await
        .map_err(|e| refused(format!("the renewal of the GitHub sign-in stopped: {e}")))?;
    out.map(|t| t.access)
}

/// The renewal of the pair `t`.
struct Renew {
    spaces: Arc<Spaces>,
    device: Arc<DeviceFlow>,
    conn: GitConn,
    now: u64,
    t: Tokens,
}

impl Renew {
    async fn run(self) -> Res<Tokens> {
        let Some(rt) = &self.t.refresh else {
            return Err(self.ended().await);
        };
        if self.conn.ended {
            return Err(refused(SIGN_IN_AGAIN));
        }
        let name = format!("gh-{}", sha256_hex(rt));
        let claim = match self.claim(&name).await? {
            Claim::Mine(id) => id,
            Claim::Renewed(new) => return Ok(new),
        };
        let out = self.renew(rt).await;
        // After the new pair is there, or so that the next one can try.
        let _ = self.spaces.delete::<TokenRenewal>(DEPLOYMENT, &claim).await;
        out
    }

    /// Takes the renewal for this caller, or waits for the new pair of the
    /// one that has it. A claim whose node is gone stays, and the next
    /// number is free: so nobody deletes the claim of another.
    async fn claim(&self, name: &str) -> Res<Claim> {
        let started = tokio::time::Instant::now();
        let mut n = 0;
        loop {
            let now = self.now + started.elapsed().as_millis() as u64;
            let r = TokenRenewal {
                id: format!("{name}-{n}"),
                created: now,
            };
            let mine = match self.spaces.insert(DEPLOYMENT, &r).await {
                Ok(()) => true,
                Err(SpaceError::Refused(_)) => false,
                Err(e) => return Err(e),
            };
            let stored = read(&self.spaces, &self.conn.id).await?;
            if stored != self.t {
                if mine {
                    let _ = self.spaces.delete::<TokenRenewal>(DEPLOYMENT, &r.id).await;
                }
                return Ok(Claim::Renewed(stored));
            }
            if mine {
                return Ok(Claim::Mine(r.id));
            }
            match self.spaces.get::<TokenRenewal>(DEPLOYMENT, &r.id).await? {
                Some(o) if now >= o.created + RENEWAL_LIMIT_MS => n += 1,
                Some(_) => tokio::time::sleep(LOOK_AGAIN).await,
                None => {}
            }
        }
    }

    async fn renew(&self, rt: &str) -> Res<Tokens> {
        let answer = self
            .device
            .token(&[
                ("client_id", &self.t.client_id),
                ("grant_type", "refresh_token"),
                ("refresh_token", rt),
            ])
            .await;
        let v = match answer {
            Ok(v) => v,
            // No answer now: the old token works until it expires.
            Err(_) if self.t.lives(self.now, 0) => return Ok(self.t.clone()),
            Err(e) => {
                return Err(refused(format!(
                    "GitHub did not renew your sign-in now: {e}"
                )));
            }
        };
        let Some(new) = Tokens::from_answer(&self.t.client_id, &v, self.now) else {
            let why = v["error"].as_str().unwrap_or("no token");
            ether_data::log::log_line(&format!(
                "git: GitHub did not renew the sign-in of {}: {why}",
                self.conn.login
            ));
            return Err(if why == "bad_refresh_token" {
                self.ended().await
            } else {
                refused(format!("GitHub did not renew your sign-in: {why}"))
            });
        };
        self.store(&new).await?;
        Ok(new)
    }

    /// The old pair works no more, so a short outage of the store must not
    /// lose the new one.
    async fn store(&self, new: &Tokens) -> Res<()> {
        let secret = secret_of(&self.conn.id, new).map_err(refused)?;
        let mut tries = 0;
        loop {
            match self.spaces.put(DEPLOYMENT, &secret).await {
                Err(SpaceError::Unavailable(_)) if tries < STORE_TRIES => {
                    tries += 1;
                    tokio::time::sleep(STORE_AGAIN).await;
                }
                out => return out.map(|_| ()),
            }
        }
    }

    /// Marks the connection: the person signs in again. Not if a new
    /// sign-in came in the meantime.
    async fn ended(&self) -> SpaceError {
        let stored = read(&self.spaces, &self.conn.id).await;
        if stored.is_ok_and(|now| now == self.t) {
            let _ = self
                .spaces
                .patch::<GitConn>(DEPLOYMENT, &self.conn.id, json!({"ended": true}))
                .await;
        }
        refused(SIGN_IN_AGAIN)
    }
}

enum Claim {
    /// This caller renews, under this claim.
    Mine(String),
    /// Another one renewed.
    Renewed(Tokens),
}
