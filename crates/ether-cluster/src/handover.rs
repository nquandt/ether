//! The request of a new copy of a container to the copy before it: hand over
//! now.
//!
//! In an update of a container the platform starts the new copy, moves the
//! traffic to it once it is ready, and stops the old copy later (about 40 s
//! on Azure Container Apps). The old copy leads its spaces until then, and
//! the new copy cannot send it a request: both have one node ID. So each
//! request for such a space waited until the platform stopped the old copy.
//!
//! The new copy does not wait for that. Its first request that is not a
//! health probe shows that the traffic moved. A copy that gets few requests
//! (the gateway app, which can lead the deployment space) takes
//! [`AFTER_PROBE`] after its first health probe as the sign: the platform
//! moves the traffic when the probes succeed. It then writes an [`Ask`] to the
//! referee, `handover/<node id>.json`. The old copy looks there every
//! [`LOOK_EVERY`]. When a newer process of its node asks, it stops as on
//! the signal of the platform: the runs hand over, the last writes ship and
//! the leases are released. The process itself stays until the signal, for
//! [`IDLE`] at most, so the platform does not start it again.
//!
//! Only a process that started later counts, so an old request does nothing
//! to a new process, and two copies never send the leases back and forth. An
//! ask is a request, not a lock: the leases alone decide who leads.
//!
//! Until the old copy has handed over it must be able to write, so the new
//! one must not lead before that. The leases of the old copy are safe: the
//! new copy waits for them. But when another node releases a lease in that
//! time, both copies want it. So each copy is in a list in the referee,
//! `copies/<node id>.json`, from before its first lease until its leases are
//! released. While an older copy is in it, a new copy leaves such a lease to
//! the others ([`ether_lease::Elector::with_elder`]), for [`ELDER`] at most:
//! a copy that crashed stays in the list.
//!
//! Only in a container (see `main.rs`): elsewhere the lock of the data
//! folder keeps a second copy away.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use axum::extract::{Request, State};
use axum::middleware::Next;
use axum::response::Response;
use ether_lease::{Cond, ObjectStore, StoreError};
use serde::{Deserialize, Serialize};
use tokio::sync::Notify;

/// How often a copy looks whether a newer one asks.
pub const LOOK_EVERY: Duration = Duration::from_secs(3);

/// How long after its first health probe a copy takes the traffic as moved,
/// with no request until then.
pub const AFTER_PROBE: Duration = Duration::from_secs(15);

/// How long a copy that handed over waits for the stop of the platform. Then
/// it ends, and the platform may start it again.
pub const IDLE: Duration = Duration::from_secs(300);

/// How long a new copy takes an older one in the list as running. Longer
/// than the way to its end: [`AFTER_PROBE`], [`LOOK_EVERY`] and the bound of
/// its stop.
pub const ELDER: Duration = Duration::from_secs(60);

/// The health probe of a container: it comes before the traffic does.
const PROBE: &str = "/api/v1/version";

/// A process of a node, which asks the older ones of the same node to hand
/// over.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ask {
    /// The process ([`ether_lease::process_instance`]).
    pub instance: String,
    /// When it started, in ms since 1970.
    pub started: u64,
}

impl Ask {
    /// Whether `other` is a process that started after this one.
    fn yields_to(&self, other: &Ask) -> bool {
        other.instance != self.instance && other.started > self.started
    }
}

/// The key of the request in the referee.
pub fn key(node: &str) -> String {
    format!("handover/{node}.json")
}

/// The newer process of `node` that asks `me` to hand over, if any.
pub async fn asked(
    store: &impl ObjectStore,
    node: &str,
    me: &Ask,
) -> Result<Option<Ask>, StoreError> {
    let Some((raw, _)) = store.get(&key(node)).await? else {
        return Ok(None);
    };
    let ask = serde_json::from_slice::<Ask>(&raw).ok();
    Ok(ask.filter(|a| me.yields_to(a)))
}

/// Writes the request of `me`. Not over the one of a newer process: that
/// one asks `me`.
pub async fn ask(store: &impl ObjectStore, node: &str, me: &Ask) -> Result<(), StoreError> {
    let key = key(node);
    let cond = match store.get(&key).await? {
        Some((raw, v)) => {
            if serde_json::from_slice::<Ask>(&raw).is_ok_and(|a| me.yields_to(&a)) {
                return Ok(());
            }
            Cond::IfMatch(v)
        }
        None => Cond::IfAbsent,
    };
    let raw = serde_json::to_vec(me).expect("an ask serializes");
    store.put(&key, &raw, cond).await.map(drop)
}

/// The key of the list of the copies that run.
pub fn copies_key(node: &str) -> String {
    format!("copies/{node}.json")
}

/// Changes the list of the copies of `node` and returns the new list. Two
/// copies may write at the same time: the one that comes second reads again.
async fn change(
    store: &impl ObjectStore,
    node: &str,
    edit: impl Fn(&mut Vec<Ask>),
) -> Result<Vec<Ask>, StoreError> {
    let key = copies_key(node);
    loop {
        let (before, cond) = match store.get(&key).await? {
            Some((raw, v)) => (
                serde_json::from_slice::<Vec<Ask>>(&raw).unwrap_or_default(),
                Cond::IfMatch(v),
            ),
            None => (Vec::new(), Cond::IfAbsent),
        };
        let mut list = before.clone();
        edit(&mut list);
        if list == before {
            return Ok(list);
        }
        let raw = serde_json::to_vec(&list).expect("a list of copies serializes");
        match store.put(&key, &raw, cond).await {
            Ok(_) => return Ok(list),
            Err(StoreError::Conflict) => {}
            Err(e) => return Err(e),
        }
    }
}

/// Puts `me` in the list. True if an older copy is in it.
pub async fn enter(store: &impl ObjectStore, node: &str, me: &Ask) -> Result<bool, StoreError> {
    let list = change(store, node, |l| {
        if !l.contains(me) {
            l.push(me.clone());
        }
    })
    .await?;
    Ok(list.iter().any(|c| c.yields_to(me)))
}

/// Takes `me` out of the list: its leases are released.
pub async fn leave(store: &impl ObjectStore, node: &str, me: &Ask) -> Result<(), StoreError> {
    change(store, node, |l| l.retain(|c| c != me))
        .await
        .map(drop)
}

/// Clears `elder` once no older copy is in the list, or after [`ELDER`].
/// Then the older ones that are still there are dead, and leave the list.
pub async fn watch_elder(store: &impl ObjectStore, node: &str, me: &Ask, elder: &AtomicBool) {
    let gone = async {
        loop {
            tokio::time::sleep(ether_lease::FOLLOW_POLL).await;
            // A store that does not answer says nothing: look again.
            if let Ok(list) = change(store, node, |_| {}).await
                && !list.iter().any(|c| c.yields_to(me))
            {
                return;
            }
        }
    };
    let late = tokio::time::timeout(ELDER, gone).await.is_err();
    elder.store(false, Ordering::SeqCst);
    if late && let Err(e) = change(store, node, |l| l.retain(|c| !c.yields_to(me))).await {
        ether_data::log::log_line(&format!("the list of the copies of this node: {e}"));
    }
}

/// Asks the older copies of `node` to hand over once the traffic is here,
/// and returns when a newer copy asks this one.
pub async fn run(store: &impl ObjectStore, node: &str, traffic: &Traffic, me: &Ask) -> Ask {
    let mut look = tokio::time::interval(LOOK_EVERY);
    look.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let (mut moved, mut said) = (false, false);
    let mut here = std::pin::pin!(traffic.here());
    loop {
        tokio::select! {
            _ = &mut here, if !moved => {
                moved = true;
                // Now, not at the next look.
                look.reset_immediately();
            }
            _ = look.tick() => {
                match asked(store, node, me).await {
                    Ok(Some(by)) => return by,
                    Ok(None) => {}
                    // The leases say it when the store does not answer.
                    Err(_) => continue,
                }
                if moved && !said {
                    match ask(store, node, me).await {
                        Ok(()) => said = true,
                        Err(e) => ether_data::log::log_line(&format!("the hand-over request: {e}")),
                    }
                }
            }
        }
    }
}

/// The requests of this process that tell where the traffic is.
#[derive(Default)]
pub struct Traffic {
    request: Notify,
    probe: Notify,
}

impl Traffic {
    fn note(&self, path: &str) {
        match path == PROBE {
            true => self.probe.notify_one(),
            false => self.request.notify_one(),
        }
    }

    /// Resolves once the traffic is at this process.
    async fn here(&self) {
        let probed = async {
            self.probe.notified().await;
            tokio::time::sleep(AFTER_PROBE).await;
        };
        tokio::select! {
            _ = self.request.notified() => {}
            _ = probed => {}
        }
    }
}

/// Notes each request.
pub async fn layer(State(traffic): State<Arc<Traffic>>, req: Request, next: Next) -> Response {
    traffic.note(req.uri().path());
    next.run(req).await
}

#[cfg(test)]
mod tests {
    use ether_lease::{FolderStore, MemStore};

    use super::*;

    fn copy(instance: &str, started: u64) -> Ask {
        Ask {
            instance: instance.into(),
            started,
        }
    }

    /// The copy before this one can have another version.
    #[tokio::test]
    async fn the_form_of_an_ask_and_of_the_list_stays() {
        let store = MemStore::new();
        let new = copy("b", 200);
        ask(&store, "n1", &new).await.unwrap();
        enter(&store, "n1", &new).await.unwrap();
        for (key, form) in [
            ("handover/n1.json", r#"{"instance":"b","started":200}"#),
            ("copies/n1.json", r#"[{"instance":"b","started":200}]"#),
        ] {
            let (raw, _) = store.get(key).await.unwrap().expect(key);
            assert_eq!(String::from_utf8(raw).unwrap(), form);
        }
    }

    #[tokio::test]
    async fn only_a_newer_copy_makes_a_copy_hand_over() {
        let tmp = tempfile::TempDir::new().unwrap();
        let store = FolderStore::new(tmp.path()).unwrap();
        let (old, new, next) = (copy("a", 100), copy("b", 200), copy("c", 300));
        assert_eq!(asked(&store, "n1", &old).await.unwrap(), None);

        // The new copy has the traffic: the old one hands over, it does not.
        ask(&store, "n1", &new).await.unwrap();
        assert_eq!(asked(&store, "n1", &old).await.unwrap(), Some(new.clone()));
        assert_eq!(asked(&store, "n1", &new).await.unwrap(), None);
        assert_eq!(asked(&store, "n2", &old).await.unwrap(), None);

        // The first request of the old copy comes only now. Its ask changes
        // nothing: the new copy stays.
        ask(&store, "n1", &old).await.unwrap();
        assert_eq!(asked(&store, "n1", &old).await.unwrap(), Some(new.clone()));
        assert_eq!(asked(&store, "n1", &new).await.unwrap(), None);

        // The next update: what the last one left does nothing to the next
        // copy, which then asks in its turn.
        assert_eq!(asked(&store, "n1", &next).await.unwrap(), None);
        ask(&store, "n1", &next).await.unwrap();
        assert_eq!(asked(&store, "n1", &new).await.unwrap(), Some(next));
    }

    #[tokio::test(start_paused = true)]
    async fn a_new_copy_knows_until_when_the_old_one_works() {
        let store = MemStore::new();
        let (old, new, next) = (copy("a", 100), copy("b", 200), copy("c", 300));
        assert!(!enter(&store, "n1", &old).await.unwrap());
        assert!(enter(&store, "n1", &new).await.unwrap());
        assert!(!enter(&store, "n2", &new).await.unwrap(), "another node");

        // The old copy ends: seen at the next look.
        let elder = AtomicBool::new(true);
        let start = tokio::time::Instant::now();
        tokio::join!(watch_elder(&store, "n1", &new, &elder), async {
            tokio::time::sleep(Duration::from_millis(20_500)).await;
            assert!(elder.load(Ordering::SeqCst));
            leave(&store, "n1", &old).await.unwrap();
        });
        assert!(!elder.load(Ordering::SeqCst));
        assert_eq!(start.elapsed(), Duration::from_secs(21));

        // This one crashes: the next copy waits for the bound, and its own
        // successor finds nothing of it.
        assert!(enter(&store, "n1", &next).await.unwrap());
        let elder = AtomicBool::new(true);
        let start = tokio::time::Instant::now();
        watch_elder(&store, "n1", &next, &elder).await;
        assert!(!elder.load(Ordering::SeqCst));
        assert_eq!(start.elapsed(), ELDER);
        assert_eq!(change(&store, "n1", |_| {}).await.unwrap(), vec![next]);
    }

    /// How long after `path` came the new copy asks and the old one, which
    /// looks all the time, hands over.
    async fn hands_over_after(path: &str) -> Duration {
        let store = MemStore::new();
        let (old, new) = (copy("a", 100), copy("b", 200));
        let (quiet, traffic) = (Traffic::default(), Traffic::default());
        tokio::time::sleep(Duration::from_secs(40)).await;
        let start = tokio::time::Instant::now();
        traffic.note(path);
        tokio::select! {
            by = run(&store, "n1", &quiet, &old) => assert_eq!(by, new),
            _ = run(&store, "n1", &traffic, &new) => panic!("the old copy asks nothing"),
        }
        start.elapsed()
    }

    #[tokio::test(start_paused = true)]
    async fn a_request_asks_at_once_and_a_probe_after_a_while() {
        let t = hands_over_after("/api/v1/me").await;
        assert!(t <= LOOK_EVERY, "{t:?}");
        let t = hands_over_after(PROBE).await;
        assert!(t >= AFTER_PROBE && t <= AFTER_PROBE + LOOK_EVERY, "{t:?}");
    }
}
