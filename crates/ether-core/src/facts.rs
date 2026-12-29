//! What every feature needs from its node: the spaces, a few facts of the
//! node, the clock, and the reads and writes that several features share.

use std::path::PathBuf;
use std::sync::Arc;

use ether_data::model::DEPLOYMENT;
use ether_data::types::*;
use ether_data::util::{new_id, now_ms};
use serde_json::json;

use crate::refusals::Refusals;
use crate::spaces::{Res, SpaceError, Spaces};

pub struct Core {
    pub spaces: Arc<Spaces>,
    pub node_id: String,
    pub node_name: String,
    pub data_dir: PathBuf,
    /// The address that people open, for links (for example
    /// `http://127.0.0.1:4747`).
    pub base_url: String,
    /// The base URL came from the config (`--base-url`). Without it the
    /// links use this node's own address, which a port forward, a tunnel or
    /// a proxy does not show.
    pub base_url_set: bool,
    pub version: &'static str,
    /// The clock of sessions, pairing requests and run leases (ms since
    /// 1970). Tests set it with [`Core::set_clock`].
    pub clock: std::sync::Mutex<Clock>,
    /// True once the node stops. Long-lived answers (the event stream) end
    /// on it, so the HTTP server can drain.
    pub stopped: tokio::sync::watch::Receiver<bool>,
    /// The deployment's ID (from the node's membership).
    pub deployment_id: String,
    /// People sign in with Microsoft Entra ID (see [`Core::company`]).
    pub company: bool,
    /// The credentials that a service refused. It also wakes the look for the
    /// problems that a person must correct.
    pub refusals: Arc<Refusals>,
}

pub type Clock = Arc<dyn Fn() -> u64 + Send + Sync>;

/// The wall clock, for [`Core::clock`].
pub fn wall_clock() -> std::sync::Mutex<Clock> {
    std::sync::Mutex::new(Arc::new(now_ms))
}

/// A quick chat closes this long after its last message.
pub const QUICK_LIFE_MS: u64 = 24 * 3600 * 1000;

/// When a quick chat whose last message is at `now` closes.
pub fn expires_after(now: u64) -> u64 {
    now + QUICK_LIFE_MS
}

impl Core {
    /// Now, in ms, on the app clock.
    pub fn now(&self) -> u64 {
        let f = self.clock.lock().expect("the clock lock").clone();
        f()
    }

    /// Sets the clock of sessions, pairing requests and run leases. For
    /// tests.
    pub fn set_clock(&self, f: impl Fn() -> u64 + Send + Sync + 'static) {
        *self.clock.lock().expect("the clock lock") = Arc::new(f);
    }

    /// Whether this is a company's deployment: people sign in with Microsoft
    /// Entra ID. Such a deployment shows its services to owners, and no
    /// nodes and no join ticket to anyone.
    pub fn company(&self) -> bool {
        self.company
    }

    /// The words for a personal deployment, or for a company's.
    pub fn words(&self, personal: &'static str, company: &'static str) -> &'static str {
        if self.company() { company } else { personal }
    }

    /// The settings of the deployment. With Entra sign-in it is a company's
    /// deployment: it is for a team until an owner chooses otherwise, so the
    /// first person is not asked who it is for.
    pub async fn deployment(&self) -> Res<Option<Deployment>> {
        let mut d = self
            .spaces
            .get::<Deployment>(DEPLOYMENT, "deployment")
            .await?;
        if self.company
            && let Some(d) = &mut d
        {
            d.mode.get_or_insert(Mode::Team);
        }
        Ok(d)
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

    /// Adds an Inbox item and returns its ID. An item whose ID exists (see
    /// [`ether_data::util::key_id`]) is there from an earlier run of the same step: it stays
    /// as it is.
    pub async fn inbox(&self, item: InboxItem) -> Res<String> {
        let id = item.id.clone();
        match self.spaces.insert(&item.space.clone(), &item).await {
            Ok(()) => Ok(id),
            Err(SpaceError::Refused(why)) => {
                if self
                    .spaces
                    .get::<InboxItem>(&item.space, &id)
                    .await?
                    .is_some()
                {
                    Ok(id)
                } else {
                    Err(SpaceError::Refused(why))
                }
            }
            Err(e) => Err(e),
        }
    }

    /// Adds a message from Ether with the ID `id` (see [`ether_data::util::key_id`]), once: if
    /// it exists, nothing changes.
    pub async fn system_message_once(
        &self,
        space: &str,
        thread: &str,
        id: &str,
        body: &str,
    ) -> Res<()> {
        if self.spaces.get::<Message>(space, id).await?.is_some() {
            return Ok(());
        }
        let m = Message {
            id: id.into(),
            thread: thread.into(),
            author: AuthorKind::System,
            author_id: "ether".into(),
            author_name: "Ether".into(),
            body: body.into(),
            from: None,
            client_id: None,
            created: now_ms(),
            tools: Vec::new(),
        };
        match self.spaces.insert(space, &m).await {
            Ok(()) => {}
            // Made by a run of the same step on another node just now.
            Err(SpaceError::Refused(_))
                if self.spaces.get::<Message>(space, id).await?.is_some() =>
            {
                return Ok(());
            }
            Err(e) => return Err(e),
        }
        self.spaces
            .patch::<Thread>(space, thread, json!({"updated": m.created}))
            .await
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
            tools: Vec::new(),
        };
        self.put_message(space, &m).await?;
        Ok(m)
    }

    /// Saves a message and marks its thread as updated. A quick chat closes
    /// 24 h after its last message (see [`QUICK_LIFE_MS`]).
    pub async fn put_message(&self, space: &str, m: &Message) -> Res<()> {
        self.spaces.put(space, m).await?;
        self.spaces
            .patch::<Thread>(space, &m.thread, json!({"updated": m.created}))
            .await?;
        if let Some(t) = self.spaces.get::<Thread>(space, &m.thread).await?
            && t.quick
        {
            let expires = expires_after(self.now());
            self.spaces
                .patch::<Thread>(space, &m.thread, json!({"expires": expires}))
                .await?;
        }
        Ok(())
    }
}

pub fn refused(why: impl Into<String>) -> SpaceError {
    SpaceError::Refused(why.into())
}
