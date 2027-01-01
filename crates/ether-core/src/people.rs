//! How a person and their sign-in session are stored. Who may sign in is for
//! the caller to decide.

use ether_data::model::{DEFAULT_SPACE, DEPLOYMENT};
use ether_data::types::*;
use ether_data::util::{new_id, now_ms, random_hex, sha256_hex};

use crate::facts::Core;
use crate::spaces::Res;

/// The cookie that holds the token of a session.
pub const SESSION_COOKIE: &str = "ether_session";
/// A session expires this long after its last use.
pub const SESSION_LIFE_MS: u64 = 30 * 24 * 3600 * 1000;

impl Core {
    /// Makes a person; the first one also makes the deployment.
    pub async fn new_person(&self, owner: bool, name: &str, email: Option<String>) -> Res<Person> {
        let first = self.deployment().await?.is_none();
        let id = new_id("p");
        let person = Person {
            version: 0,
            inactive: false,
            removed: false,
            removed_at: None,
            removed_by: None,
            cleared: None,
            space: format!("me-{}", &id[2..]),
            id,
            name: name.into(),
            email: email.filter(|e| !e.trim().is_empty()),
            owner,
            created: now_ms(),
            storage_nudge_dismissed: false,
            helpers: true,
            list_subagents: false,
            theme: Theme::System,
            // The first owner claims on this node, their own: it holds their
            // personal space. Anyone else opts a node in (Settings).
            space_nodes: Some(if first {
                vec![self.node_id.clone()]
            } else {
                Vec::new()
            }),
        };
        self.spaces.put(DEPLOYMENT, &person).await?;
        if first {
            let d = Deployment {
                version: 0,
                id: "deployment".into(),
                name: "Ether".into(),
                mode: None,
                team_space: DEFAULT_SPACE.into(),
                created: now_ms(),
                checklist_done: false,
                agents_assigned: true,
                ado_short: Default::default(),
                logo: None,
                sandbox_limits: Default::default(),
                helpers_max: ether_data::parts::MOST,
                speech_node: None,
            };
            self.spaces.put(DEPLOYMENT, &d).await?;
        }
        Ok(person)
    }

    /// Makes a session for `person` and gives its token, the value of
    /// [`SESSION_COOKIE`]. The store has only the hash of the token. `label`
    /// names the device.
    pub async fn new_session(&self, person: &str, label: String) -> Res<String> {
        let token = random_hex(32);
        let now = self.now();
        let s = Session {
            id: sha256_hex(&token),
            person: person.into(),
            created: now,
            expires: now + SESSION_LIFE_MS,
            last_used: now,
            label,
            name: None,
            push: None,
        };
        self.spaces.put(DEPLOYMENT, &s).await?;
        Ok(token)
    }

    /// An error if an owner removed `person`: Ether keeps no new account of them.
    pub async fn still_here(&self, person: &str) -> Result<(), String> {
        match self.spaces.get::<Person>(DEPLOYMENT, person).await {
            Ok(Some(p)) if p.removed => {
                Err("this person has no access to this Ether any more".into())
            }
            Ok(_) => Ok(()),
            Err(e) => Err(e.to_string()),
        }
    }
}
