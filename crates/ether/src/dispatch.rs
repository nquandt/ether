//! Dispatch across local nodes: which node takes a run (design, section 5,
//! "Dispatch").
//!
//! Each node with slots writes its sandbox capacity into its node record
//! every [`RECORD_EVERY`]; a record older than [`OFFLINE_AFTER_MS`] counts as
//! offline. A node takes a queued run only if its group has what the run
//! needs (kind, image, labels). Among the nodes that pass, a preference is a
//! short hold ([`HOLD_MS`]), not a negotiation: a node that is not the better
//! one waits that long before it claims, if a live record shows that a better
//! node has a free slot. For the preferred machine a "busy" from before the
//! run counts as free too: its slot is often the one that the thread's last
//! turn just gave back. The run lease decides any race, as before. A run
//! that no node can place stays queued with its reason, which the leader of
//! its space writes into the run.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::harness::SandboxKind;
use crate::sandbox::Capacity;

/// How often a node writes its record (with its capacity).
pub const RECORD_EVERY: Duration = Duration::from_secs(10);

/// A record older than this counts as offline.
pub const OFFLINE_AFTER_MS: u64 = 30_000;

/// How long a node that is not the better one waits before it claims a run.
pub const HOLD_MS: u64 = 5_000;

/// What a run needs of the node that takes it. Empty: any node.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct Needs {
    /// A sandbox kind.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<SandboxKind>,
    /// An image (the node's pinned one when none).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<String>,
    /// Labels that the node must have, every one.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub labels: Vec<String>,
}

impl Needs {
    pub fn is_empty(&self) -> bool {
        self.kind.is_none() && self.image.is_none() && self.labels.is_empty()
    }

    /// The needs in words, for example `kind microsandbox, label gpu`.
    pub fn words(&self) -> String {
        let mut out = Vec::new();
        if let Some(k) = self.kind {
            out.push(format!("kind {}", crate::sandbox::kind_name(k)));
        }
        if let Some(i) = &self.image {
            out.push(format!("image {i}"));
        }
        for l in &self.labels {
            out.push(format!("label {l}"));
        }
        out.join(", ")
    }
}

/// The free slots of a node with `running` runs: none while it lacks its
/// sandbox image.
pub fn free(cap: &Capacity, running: usize) -> u32 {
    if cap.image_missing {
        return 0;
    }
    cap.slots.saturating_sub(running as u32)
}

/// Whether a node with this capacity has what the run needs.
pub fn qualifies(cap: &Capacity, needs: &Needs) -> bool {
    needs.kind.is_none_or(|k| cap.kinds.contains(&k))
        && needs.image.as_ref().is_none_or(|i| cap.images.contains(i))
        && needs.labels.iter().all(|l| cap.labels.contains(l))
}

/// The run as dispatch sees it.
#[derive(Clone, Debug)]
pub struct Want<'a> {
    pub needs: &'a Needs,
    /// The preferred machine (a node ID), if any.
    pub prefer: Option<&'a str>,
    /// The repositories, for the mirror cache.
    pub repos: &'a [String],
    /// Since when the run waits for a node (ms).
    pub since: u64,
}

/// What a node does with a run that it may take.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Claim {
    /// Take it now.
    Take,
    /// Wait: a better node has a free slot, and the hold is not over.
    Hold,
    /// This node lacks what the run needs.
    No,
}

/// The claim rule for node `me` (with capacity `mine`), given the live
/// records of the other nodes. The caller has checked the free slot.
pub fn claim(
    me: &str,
    mine: &Capacity,
    others: &[(String, Capacity)],
    want: &Want,
    now: u64,
) -> Claim {
    if !qualifies(mine, want.needs) {
        return Claim::No;
    }
    if now >= want.since.saturating_add(HOLD_MS) {
        return Claim::Take;
    }
    let ready = |c: &Capacity| c.free > 0 && qualifies(c, want.needs);
    // First the preferred machine.
    if let Some(p) = want.prefer {
        if p == me {
            return Claim::Take;
        }
        // Records are up to two passes old: "no free slot" proves something
        // only if it was written since the run waits.
        let maybe = |c: &Capacity| ready(c) || (c.at < want.since && qualifies(c, want.needs));
        if others.iter().any(|(id, c)| id == p && maybe(c)) {
            return Claim::Hold;
        }
    }
    // Then a node that has more of the repositories in its mirror cache.
    let has = |c: &Capacity| want.repos.iter().filter(|r| c.repos.contains(r)).count();
    if others.iter().any(|(_, c)| ready(c) && has(c) > has(mine)) {
        return Claim::Hold;
    }
    Claim::Take
}

/// Why no node takes the run, from the live records of every node (this one
/// included), or none if some node can take it. A person in a company's
/// deployment reads of sandboxes, not of nodes.
pub fn reason(all: &[(String, Capacity)], needs: &Needs, company: bool) -> Option<String> {
    if all.is_empty() {
        return None;
    }
    let fit: Vec<&Capacity> = all
        .iter()
        .map(|(_, c)| c)
        .filter(|c| qualifies(c, needs))
        .collect();
    if fit.is_empty() {
        let what = if company { "sandbox" } else { "node" };
        return Some(format!("Waiting for a {what} with: {}", needs.words()));
    }
    if fit.iter().all(|c| c.image_missing) {
        return Some("Waiting for the sandbox image. Ether gets it now".to_string());
    }
    if fit.iter().all(|c| c.free == 0) {
        return Some(match fit.len() {
            _ if company => "Waiting for a free sandbox".to_string(),
            1 => "Waiting for a free slot (1 node, busy)".to_string(),
            n => format!("Waiting for a free slot ({n} nodes, all busy)"),
        });
    }
    None
}

/// What this node knows of the capacities: its own, and the other nodes'
/// from their records.
#[derive(Default)]
pub struct Board {
    mine: Mutex<Option<Capacity>>,
    others: Mutex<HashMap<String, Capacity>>,
}

impl Board {
    /// This node's capacity (its free slots of the last write), if known.
    pub fn mine(&self) -> Option<Capacity> {
        self.mine.lock().expect("lock").clone()
    }

    pub fn set_mine(&self, c: Capacity) {
        *self.mine.lock().expect("lock") = Some(c);
    }

    /// Takes in another node's capacity from its record.
    pub fn seen(&self, node: &str, c: Option<Capacity>) {
        let mut o = self.others.lock().expect("lock");
        match c {
            Some(c) => o.insert(node.to_string(), c),
            None => o.remove(node),
        };
    }

    /// The other nodes whose record is live at `now`.
    pub fn live(&self, now: u64) -> Vec<(String, Capacity)> {
        let mut v: Vec<_> = self
            .others
            .lock()
            .expect("lock")
            .iter()
            .filter(|(_, c)| live(c, now))
            .map(|(k, c)| (k.clone(), c.clone()))
            .collect();
        v.sort_by(|a, b| a.0.cmp(&b.0));
        v
    }
}

/// Whether a record written at `c.at` is live at `now`.
pub fn live(c: &Capacity, now: u64) -> bool {
    now.saturating_sub(c.at) <= OFFLINE_AFTER_MS
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cap(free: u32, kinds: &[SandboxKind], labels: &[&str], at: u64) -> Capacity {
        Capacity {
            slots: 2,
            free,
            kinds: kinds.to_vec(),
            images: vec!["img".into()],
            labels: labels.iter().map(|l| l.to_string()).collect(),
            repos: Vec::new(),
            idle: 0,
            suspended: 0,
            image_missing: false,
            at,
        }
    }

    #[test]
    fn a_node_that_lacks_the_image_has_no_free_slot_and_the_run_says_why() {
        let mut c = cap(2, &[M], &[], 0);
        assert_eq!(free(&c, 1), 1);
        c.image_missing = true;
        c.free = free(&c, 0);
        assert_eq!(c.free, 0);
        let none = Needs::default();
        let all = |other| vec![("a".to_string(), c.clone()), ("b".to_string(), other)];
        let one = [("a".to_string(), c.clone())];
        assert!(reason(&one, &none, true).unwrap().contains("sandbox image"));
        // Another node is only busy, or free.
        let busy = reason(&all(cap(0, &[M], &[], 0)), &none, false).unwrap();
        assert!(busy.contains("free slot"), "{busy}");
        assert_eq!(reason(&all(cap(1, &[M], &[], 0)), &none, false), None);
    }

    const M: SandboxKind = SandboxKind::Microsandbox;
    const A: SandboxKind = SandboxKind::Aca;

    #[test]
    fn a_node_qualifies_by_kind_image_and_every_label() {
        let c = cap(1, &[M], &["gpu", "big-disk"], 0);
        assert!(qualifies(&c, &Needs::default()));
        let need = |kind, image: Option<&str>, labels: &[&str]| Needs {
            kind,
            image: image.map(String::from),
            labels: labels.iter().map(|l| l.to_string()).collect(),
        };
        assert!(qualifies(&c, &need(Some(M), Some("img"), &["gpu"])));
        assert!(!qualifies(&c, &need(Some(A), None, &[])));
        assert!(!qualifies(&c, &need(None, Some("other"), &[])));
        assert!(!qualifies(&c, &need(None, None, &["gpu", "windows"])));
    }

    /// The hold for a preferred machine: 5 s while its live record shows a
    /// free slot, then any qualified node takes the run.
    #[test]
    fn a_node_holds_for_the_preferred_machine_for_5_s() {
        let none = Needs::default();
        let want = |prefer| Want {
            needs: &none,
            prefer,
            repos: &[],
            since: 10_000,
        };
        let mine = cap(1, &[M], &[], 10_000);
        let pref = vec![("node-p".to_string(), cap(1, &[M], &[], 10_000))];
        let w = want(Some("node-p"));
        assert_eq!(claim("node-a", &mine, &pref, &w, 10_000), Claim::Hold);
        assert_eq!(claim("node-a", &mine, &pref, &w, 14_999), Claim::Hold);
        assert_eq!(claim("node-a", &mine, &pref, &w, 15_000), Claim::Take);
        // The preferred machine itself takes it at once.
        assert_eq!(claim("node-p", &mine, &[], &w, 10_000), Claim::Take);
        // No hold when the preferred machine is busy, or not live (the
        // caller passes live records only), or there is no preference.
        let busy = vec![("node-p".to_string(), cap(0, &[M], &[], 10_000))];
        assert_eq!(claim("node-a", &mine, &busy, &w, 10_000), Claim::Take);
        // Busy in a record from before the run waited: its slot may be free
        // now (the thread's last turn ended there), so the hold applies.
        let before = vec![("node-p".to_string(), cap(0, &[M], &[], 9_999))];
        assert_eq!(claim("node-a", &mine, &before, &w, 10_000), Claim::Hold);
        assert_eq!(claim("node-a", &mine, &before, &w, 15_000), Claim::Take);
        assert_eq!(claim("node-a", &mine, &[], &w, 10_000), Claim::Take);
        assert_eq!(
            claim("node-a", &mine, &pref, &want(None), 10_000),
            Claim::Take
        );
        // No hold when the preferred machine lacks what the run needs.
        let gpu = Needs {
            labels: vec!["gpu".into()],
            ..Default::default()
        };
        let mine_gpu = cap(1, &[M], &["gpu"], 10_000);
        let w = Want {
            needs: &gpu,
            prefer: Some("node-p"),
            repos: &[],
            since: 10_000,
        };
        assert_eq!(claim("node-a", &mine_gpu, &pref, &w, 10_000), Claim::Take);
        // A node that lacks what the run needs never takes it.
        assert_eq!(claim("node-a", &mine, &[], &w, 99_000), Claim::No);
    }

    /// Next to the preferred machine, a node with the repository in its
    /// mirror cache is the better one.
    #[test]
    fn a_node_holds_for_one_with_the_repository_cached() {
        let none = Needs::default();
        let repos = ["o/r".to_string(), "o/s".to_string()];
        let w = Want {
            needs: &none,
            prefer: None,
            repos: &repos,
            since: 0,
        };
        let mine = cap(1, &[M], &[], 0);
        let mut cached = cap(1, &[M], &[], 0);
        cached.repos = vec!["o/r".into()];
        let others = vec![("node-c".to_string(), cached.clone())];
        assert_eq!(claim("node-a", &mine, &others, &w, 0), Claim::Hold);
        assert_eq!(claim("node-a", &mine, &others, &w, HOLD_MS), Claim::Take);
        assert_eq!(claim("node-a", &cached, &others, &w, 0), Claim::Take);
        // The one with more of them.
        let mut both = cached.clone();
        both.repos.push("o/s".into());
        let others = vec![("node-c".to_string(), both)];
        assert_eq!(claim("node-a", &cached, &others, &w, 0), Claim::Hold);
    }

    #[test]
    fn the_queued_reason_comes_from_the_live_records() {
        let gpu = Needs {
            kind: Some(M),
            labels: vec!["gpu".into()],
            ..Default::default()
        };
        let a = ("node-a".to_string(), cap(0, &[M], &[], 0));
        let b = ("node-b".to_string(), cap(0, &[M], &[], 0));
        assert_eq!(
            reason(&[a.clone(), b.clone()], &gpu, false).as_deref(),
            Some("Waiting for a node with: kind microsandbox, label gpu")
        );
        let none = Needs::default();
        assert_eq!(
            reason(&[a.clone(), b.clone()], &none, false).as_deref(),
            Some("Waiting for a free slot (2 nodes, all busy)")
        );
        assert_eq!(
            reason(std::slice::from_ref(&a), &none, false).as_deref(),
            Some("Waiting for a free slot (1 node, busy)")
        );
        // A company: no nodes in the words.
        assert_eq!(
            reason(&[a.clone(), b.clone()], &gpu, true).as_deref(),
            Some("Waiting for a sandbox with: kind microsandbox, label gpu")
        );
        assert_eq!(
            reason(&[a.clone(), b.clone()], &none, true).as_deref(),
            Some("Waiting for a free sandbox")
        );
        let free = ("node-c".to_string(), cap(1, &[M], &[], 0));
        assert_eq!(reason(&[a, b, free], &none, false), None);
        assert_eq!(
            reason(&[], &none, false),
            None,
            "no records: nothing to say"
        );
    }

    /// Records refresh every 10 s; one older than 30 s counts as offline.
    #[test]
    fn a_record_older_than_30_s_is_offline() {
        assert_eq!(RECORD_EVERY, Duration::from_secs(10));
        let board = Board::default();
        board.seen("node-b", Some(cap(1, &[M], &[], 100_000)));
        board.seen("node-c", Some(cap(1, &[M], &[], 75_000)));
        board.seen("node-d", None);
        let ids = |now| {
            board
                .live(now)
                .into_iter()
                .map(|(id, _)| id)
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(105_000), ["node-b", "node-c"]);
        assert_eq!(ids(105_001), ["node-b"]);
        assert_eq!(ids(130_000), ["node-b"]);
        assert!(ids(130_001).is_empty());
        // A record that loses its capacity (no slots now) leaves the board.
        board.seen("node-b", None);
        assert_eq!(ids(100_000), ["node-c"]);
    }
}
