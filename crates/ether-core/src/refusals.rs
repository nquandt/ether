//! Which credentials a service refused: those of the Git connections, the
//! models and the private feeds.
//!
//! What a service refuses is known only when it is used. Each node hears the
//! answers of its own calls ([`Ear`]) and keeps the last refusal as a
//! [`Fault`] in the deployment space. A new credential (its secret is newer
//! than the refusal) or a good answer ends it. The Inbox shows it to the
//! people who can correct it.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};

use ether_data::model::DEPLOYMENT;
use ether_data::types::{Secret, obj};
use ether_data::util::now_ms;

use crate::facts::Core;
use crate::spaces::Res;

/// The same answer of a service is kept again after this time: another node
/// can have kept the opposite, or stored a new credential, in the meantime.
const KNOWN_FOR_MS: u64 = 60_000;

/// The last refusal of a connection's credential (kind `fault`), by the ID
/// of the connection. No secret and no text of the service.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Fault {
    pub id: String,
    pub at: u64,
}
obj!(Fault, "fault", sort: at);

struct Heard {
    good: bool,
    at: u64,
    /// It is in the store.
    kept: bool,
}

/// What this node heard about the credentials of the connections.
#[derive(Default)]
pub struct Refusals {
    heard: Mutex<HashMap<String, Heard>>,
    wake: tokio::sync::Notify,
}

impl Refusals {
    /// Looks for problems at once. Any change that can start or end one calls
    /// it, also one that is about no credential.
    pub fn wake(&self) {
        self.wake.notify_one();
    }

    /// The service took (`good`) or refused the credential of `subject`.
    pub fn hear(&self, subject: &str, good: bool, at: u64) {
        let mut heard = self.heard.lock().expect("lock");
        let known = heard
            .get(subject)
            .is_some_and(|h| h.good == good && at < h.at + KNOWN_FOR_MS);
        if known {
            return;
        }
        let new = Heard {
            good,
            at,
            kept: false,
        };
        heard.insert(subject.into(), new);
        drop(heard);
        self.wake();
    }

    /// The status of an answer to a call with the credential of `subject`. Only
    /// 401 says that the credential itself is refused; a 403 or a 404 is about
    /// what it may do.
    pub fn status(&self, subject: &str, status: u16) {
        match status {
            401 => self.hear(subject, false, now_ms()),
            200..300 => self.hear(subject, true, now_ms()),
            _ => {}
        }
    }

    /// `subject` has a new credential: what was heard is about the old one.
    pub fn renewed(&self, subject: &str) {
        self.heard.lock().expect("lock").remove(subject);
        self.wake();
    }

    /// Waits until something woke the look, since the last time.
    pub async fn woken(&self) {
        self.wake.notified().await;
    }

    fn not_kept(&self) -> Vec<(String, bool, u64)> {
        let heard = self.heard.lock().expect("lock");
        heard
            .iter()
            .filter(|(_, h)| !h.kept)
            .map(|(k, h)| (k.clone(), h.good, h.at))
            .collect()
    }

    fn kept(&self, subject: &str, at: u64) {
        if let Some(h) = self.heard.lock().expect("lock").get_mut(subject)
            && h.at == at
        {
            h.kept = true;
        }
    }
}

/// Hears the answers of the calls with one connection's credential.
#[derive(Clone)]
pub struct Ear {
    refusals: Arc<Refusals>,
    subject: String,
}

impl Ear {
    pub fn new(refusals: &Arc<Refusals>, subject: &str) -> Self {
        Ear {
            refusals: refusals.clone(),
            subject: subject.into(),
        }
    }

    /// As a function, for a client that takes one (`ether_git::hosts::Ear`).
    pub fn hears(self) -> Arc<dyn Fn(u16) + Send + Sync> {
        Arc::new(move |status| self.status(status))
    }

    /// The status of an answer.
    pub fn status(&self, status: u16) {
        self.refusals.status(&self.subject, status);
    }
}

/// Keeps what this node heard, so the leader sees it.
pub async fn keep(core: &Core) -> Res<()> {
    for (subject, good, at) in core.refusals.not_kept() {
        let old = core.spaces.get::<Fault>(DEPLOYMENT, &subject).await?;
        match (good, old) {
            (true, Some(_)) => core.spaces.delete::<Fault>(DEPLOYMENT, &subject).await?,
            (true, None) => {}
            (false, _) => {
                let f = Fault {
                    id: subject.clone(),
                    at,
                };
                core.spaces.put(DEPLOYMENT, &f).await?;
            }
        }
        core.refusals.kept(&subject, at);
    }
    Ok(())
}

/// The service refused the credential that `subject` has now.
pub async fn is_refused(core: &Core, subject: &str) -> Res<bool> {
    let fault = core.spaces.get::<Fault>(DEPLOYMENT, subject).await?;
    faulty(core, fault.as_slice(), subject).await
}

/// [`is_refused`], with all the refusals that are kept.
pub async fn faulty(core: &Core, faults: &[Fault], subject: &str) -> Res<bool> {
    let Some(f) = faults.iter().find(|f| f.id == subject) else {
        return Ok(false);
    };
    let secret = core.spaces.get::<Secret>(DEPLOYMENT, subject).await?;
    Ok(secret.is_none_or(|s| s.created <= f.at))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_change_of_the_answer_is_kept_once() {
        let c = Refusals::default();
        c.hear("git_1", true, 10);
        assert_eq!(c.not_kept(), [("git_1".to_string(), true, 10)]);
        c.kept("git_1", 10);
        c.hear("git_1", true, 20);
        assert!(c.not_kept().is_empty(), "good again: nothing new");
        c.hear("git_1", false, 30);
        assert_eq!(c.not_kept(), [("git_1".to_string(), false, 30)]);
        c.hear("git_1", false, 40);
        c.kept("git_1", 30);
        assert!(c.not_kept().is_empty(), "refused again: nothing new");
        c.hear("git_1", true, 50);
        c.kept("git_1", 50);
        // Another node can have kept a refusal since.
        c.hear("git_1", true, 50 + KNOWN_FOR_MS);
        assert_eq!(c.not_kept().len(), 1);
    }

    #[test]
    fn a_new_credential_is_heard_from_the_start() {
        let c = Refusals::default();
        c.hear("git_1", false, 10);
        c.kept("git_1", 10);
        c.renewed("git_1");
        c.hear("git_1", false, 20);
        assert_eq!(c.not_kept(), [("git_1".to_string(), false, 20)]);
    }
}
