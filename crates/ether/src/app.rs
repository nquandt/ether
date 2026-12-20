//! The app state that the HTTP API and the runner share, and small helpers.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::json;
use sha2::{Digest, Sha256};

use crate::model::DEPLOYMENT;
use crate::spaces::{Res, SpaceError, Spaces};
use crate::types::*;

pub struct App {
    pub spaces: Arc<Spaces>,
    pub node_id: String,
    pub node_name: String,
    pub data_dir: PathBuf,
    /// The address that people open, for links (for example
    /// `http://127.0.0.1:4747`).
    pub base_url: String,
    /// Sandbox slots on this node.
    pub slots: usize,
    /// The runs that run on this node now.
    pub running: std::sync::atomic::AtomicUsize,
    /// The folder of the built web client, if any.
    pub web_dir: Option<PathBuf>,
    pub version: &'static str,
    /// Where the Git hosts are.
    pub git_hosts: crate::config::GitHosts,
    /// GitHub Copilot logins: sign-ins in progress and Copilot tokens.
    pub copilot: crate::copilot::Copilot,
}

/// Milliseconds since 1970. App objects use it for times.
pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub fn random_hex(bytes: usize) -> String {
    let mut b = vec![0u8; bytes];
    getrandom::fill(&mut b).expect("the OS random source works");
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// A new object ID: a prefix, the time and a random part, so IDs sort by
/// time.
pub fn new_id(prefix: &str) -> String {
    format!("{prefix}_{:011x}{}", now_ms(), random_hex(5))
}

pub fn sha256_hex(s: &str) -> String {
    let d = Sha256::digest(s.as_bytes());
    d.iter().map(|x| format!("{x:02x}")).collect()
}

/// A one-time code that is easy to type: 8 characters from an alphabet
/// without 0, O, 1 and I.
pub fn new_code() -> String {
    const A: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
    let mut b = [0u8; 8];
    getrandom::fill(&mut b).expect("the OS random source works");
    let s: String = b
        .iter()
        .map(|x| A[(*x as usize) % A.len()] as char)
        .collect();
    format!("{}-{}", &s[..4], &s[4..])
}

pub const CLAIM_LIFE_MS: u64 = 10 * 60 * 1000;
pub const SESSION_LIFE_MS: u64 = 30 * 24 * 3600 * 1000;

impl App {
    pub async fn deployment(&self) -> Res<Option<Deployment>> {
        self.spaces
            .get::<Deployment>(DEPLOYMENT, "deployment")
            .await
    }

    /// Makes a one-time code: an owner code (from the machine) or an invite.
    pub async fn new_claim(&self, owner: bool) -> Res<(String, String)> {
        let code = new_code();
        let claim = Claim {
            id: sha256_hex(&code),
            expires: now_ms() + CLAIM_LIFE_MS,
            used: false,
            owner,
        };
        self.spaces.insert(DEPLOYMENT, &claim).await?;
        let link = format!("{}/claim?code={code}", self.base_url);
        Ok((code, link))
    }

    pub async fn secret(&self, id: &str) -> Res<Option<String>> {
        Ok(self
            .spaces
            .get::<Secret>(DEPLOYMENT, id)
            .await?
            .map(|s| s.value))
    }

    pub async fn set_secret(&self, id: &str, value: &str) -> Res<()> {
        let s = Secret {
            id: id.into(),
            value: value.into(),
            created: now_ms(),
        };
        self.spaces.put(DEPLOYMENT, &s).await
    }

    /// The spaces that a person sees: the team space and their own space.
    pub async fn spaces_of(&self, person: &Person) -> Res<Vec<String>> {
        let mut out = vec![person.space.clone()];
        if let Some(d) = self.deployment().await? {
            out.insert(0, d.team_space);
        }
        Ok(out)
    }

    pub fn can_see(&self, person: &Person, space: &str, team: &str) -> bool {
        space == team || space == person.space
    }

    /// Adds an Inbox item and returns its ID.
    pub async fn inbox(&self, item: InboxItem) -> Res<String> {
        let id = item.id.clone();
        self.spaces.put(&item.space.clone(), &item).await?;
        Ok(id)
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn add_message(
        &self,
        space: &str,
        thread: &str,
        author: AuthorKind,
        author_id: &str,
        author_name: &str,
        body: &str,
        from: Option<String>,
    ) -> Res<Message> {
        let m = Message {
            id: new_id("msg"),
            thread: thread.into(),
            author,
            author_id: author_id.into(),
            author_name: author_name.into(),
            body: body.into(),
            from,
            client_id: None,
            created: now_ms(),
        };
        self.put_message(space, &m).await?;
        Ok(m)
    }

    /// Saves a message and marks its thread as updated.
    pub async fn put_message(&self, space: &str, m: &Message) -> Res<()> {
        self.spaces.put(space, m).await?;
        self.spaces
            .patch::<Thread>(space, &m.thread, json!({"updated": m.created}))
            .await?;
        Ok(())
    }
}

pub fn refused(why: impl Into<String>) -> SpaceError {
    SpaceError::Refused(why.into())
}
