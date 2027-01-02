//! The sandboxes that this node keeps between the turns of a thread (design,
//! `docs/design/remote-runner.md`, section 15).
//!
//! - **The record.** One [`KeptSandbox`] per kept sandbox, in the space of
//!   its thread. Each change is a compare-and-set on its version: of a
//!   claim, a give-up and a takeover, one wins. A kept sandbox is a cache:
//!   the checkpoint in the store stays the state.
//! - **Idle.** At the end of a run the sandbox stays up for the warm window
//!   (connected, kept awake), then suspended for the keep window. It holds
//!   no rights: the run's token and egress key are dead before it is idle.
//! - **Reuse.** [`Keeper::pick`] hands an idle sandbox to the next run of
//!   its thread, if the run would make the same one ([`print()`]).
//! - **While a person types.** A new sandbox can wait for the first message
//!   ([`Keeper::wait_for`]), and a suspended one is woken early
//!   ([`Keeper::wake`]). Both have no rights, a person has one at most, and
//!   any run takes their slot. With no free slot, the person's own idle
//!   sandbox is suspended for it. The run starts them.
//! - **The end.** [`Keeper::tick`] ends the windows; [`Keeper::check`] gives
//!   up what lost its thread, project or access, and takes over what a
//!   stopped gateway left; [`Keeper::make_room`] and
//!   [`Keeper::give_oldest`] give up the oldest one for a run.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::sync::{OwnedMutexGuard, watch};
use tokio::time::Instant;

use crate::RunSandboxes;
use crate::remote::Keepalive;
use crate::slots::Slot;
use ether_core::facts::Core;
use ether_core::spaces::{Res, SpaceError};
use ether_data::model::{CHANGED, Cmd, DEPLOYMENT, Obj};
use ether_data::types::{Agent, KeptSandbox, Person, Project, Run, RunState, Thread};
use ether_runner_link::{self as runner_conn, Expect, RunnerConn};
use ether_runner_protocol::Down;
use ether_sandbox::harness::SandboxKind;
use ether_sandbox::sandbox::egress::Secret;
use ether_sandbox::sandbox::sweep::RunView;
use ether_sandbox::sandbox::{Capabilities, SandboxGroup, SandboxRef, SandboxState};

/// How often the windows are looked at.
const TICK: Duration = Duration::from_secs(1);
/// How often the holder checks its idle sandboxes, and looks for ones that
/// a stopped gateway left.
pub const CHECK_EVERY: Duration = Duration::from_secs(30);
/// A sandbox is not kept longer than this after its first run started: its
/// runner token ends after 7 days.
const MAX_AGE_MS: u64 = 6 * 24 * 3_600_000;
/// The default cap of suspended sandboxes on a shared group, per node.
const SHARED_MAX: u32 = 20;

/// The fingerprint of what a sandbox was made with and for.
pub fn print(parts: &Value) -> String {
    data_encoding::HEXLOWER.encode(&Sha256::digest(parts.to_string().as_bytes()))
}

/// The restore note of a new sandbox that continues a thread or a run: what
/// the saved state does not hold (`docs/design/step-files.md`). The runner
/// adds the files that it did not get back or that were too big.
pub fn restore_note(repo: bool) -> String {
    let (back, stashes) = match repo {
        true => (
            "the work folder: your changes, local commits, and also files that Git ignores",
            "stashes, ",
        ),
        false => ("the work folder with your files", ""),
    };
    format!(
        "This is a new sandbox: the one of your earlier work in this conversation is gone. \
         Your conversation is restored, and so is {back}. These are gone: tools and packages \
         that you installed, caches and build output (for example node_modules), {stashes}\
         running processes, and all files outside the work folder. Install or make again what \
         you need."
    )
}

/// Whether `run` still works.
fn active(run: &Run) -> bool {
    matches!(run.state, RunState::Running | RunState::NeedsInput)
}

/// Deletes the record, if it is still as `rec` says: false if another change
/// won. An error: the store does not answer, try later.
pub async fn delete(app: &Core, rec: &KeptSandbox) -> Result<bool, SpaceError> {
    let cmd = Cmd::Batch {
        cmds: vec![
            edit(rec, json!({})),
            Cmd::Delete {
                kind: KeptSandbox::KIND.into(),
                id: rec.id.clone(),
            },
        ],
        effects: Vec::new(),
    };
    match app.spaces.write(&rec.space, cmd).await {
        Ok(_) => Ok(true),
        // A record that is gone is as good as deleted.
        Err(SpaceError::Refused(w)) => Ok(!w.contains(CHANGED)),
        Err(e) => Err(e),
    }
}

/// A change of the record as `rec` has it (a compare-and-set).
pub fn edit(rec: &KeptSandbox, patch: Value) -> Cmd {
    Cmd::Edit {
        kind: KeptSandbox::KIND.into(),
        id: rec.id.clone(),
        patch,
        version: Some(rec.version),
    }
}

/// The record in the answer of [`edit`].
pub fn edited(v: &Value) -> Option<KeptSandbox> {
    serde_json::from_value(v.clone()).ok()
}

async fn change(app: &Core, rec: &KeptSandbox, patch: Value) -> Res<KeptSandbox> {
    let v = app.spaces.write(&rec.space, edit(rec, patch)).await?;
    edited(&v).ok_or_else(|| SpaceError::Unavailable("a bad kept record".into()))
}

/// What the sweep must know of a sandbox: its run, or the kept record.
/// `run` is the one of its label, the run that made it.
pub async fn view(app: &Core, space: &str, run: &str, sandbox: &str) -> RunView {
    // The run first: "done" and the kept record are one write, so a run that
    // is done here has its record in the next read.
    let origin = match app.spaces.get::<Run>(space, run).await {
        Ok(Some(r)) => RunView::Found {
            state: r.state,
            epoch: r.lease_epoch,
            sandbox: r.runner_sandbox,
        },
        Ok(None) => RunView::Missing,
        Err(_) => return RunView::Unreadable,
    };
    let rec = match app.spaces.get::<KeptSandbox>(space, sandbox).await {
        Ok(Some(k)) => k,
        Ok(None) => return origin,
        Err(_) => return RunView::Unreadable,
    };
    // Idle: its holder ends it.
    let Some(user) = &rec.run else {
        return RunView::Kept;
    };
    match app.spaces.get::<Run>(space, user).await {
        Ok(Some(r)) if active(&r) && r.runner_sandbox == sandbox => RunView::Kept,
        Ok(_) => match app.spaces.get::<KeptSandbox>(space, sandbox).await {
            // The run ended and left it idle between the two reads.
            Ok(Some(k)) if k.version != rec.version => RunView::Unreadable,
            Ok(_) => RunView::Missing,
            Err(_) => RunView::Unreadable,
        },
        Err(_) => RunView::Unreadable,
    }
}

/// What this node has of an idle sandbox.
pub struct Held {
    pub rec: KeptSandbox,
    /// The runner's connection, while it is warm. Its run token is dead.
    pub conn: Option<RunnerConn>,
    pub keepalive: Option<Keepalive>,
    /// The egress key that was set when it went idle, and when. No run has
    /// it yet. None: not known here (a takeover), or no egress layer.
    pub key: Option<(Secret, Instant)>,
    /// No run had it yet: its runner has no stage.
    pub fresh: bool,
}

/// For whose message a sandbox waits.
#[derive(Clone)]
struct Waits {
    person: String,
    /// The space and the print of a new one; none for one that was suspended.
    fresh: Option<(String, String)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum At {
    Warm,
    /// Suspended, or on its way to it.
    Suspended,
    /// A run has it.
    Taken,
}

#[derive(Clone, Copy)]
struct Look {
    at: At,
    idle: u64,
    warm_until: u64,
    until: u64,
}

struct Item {
    id: String,
    space: String,
    /// Empty: it waits for the first message of a new one.
    thread: String,
    /// Who the kept thread belongs to; empty if its project started it.
    person: String,
    /// The run that left it still ends, and holds the slot of both.
    ending: AtomicBool,
    look: Mutex<Look>,
    waits: Mutex<Option<Waits>>,
    /// None: taken by a run, or given up.
    held: Arc<tokio::sync::Mutex<Option<Held>>>,
}

impl Item {
    fn look(&self) -> Look {
        *self.look.lock().expect("lock")
    }

    fn set(&self, at: At) {
        self.look.lock().expect("lock").at = at;
    }

    fn waits(&self) -> Option<Waits> {
        self.waits.lock().expect("lock").clone()
    }

    fn fresh(&self) -> bool {
        self.waits().is_some_and(|w| w.fresh.is_some())
    }

    /// The order in which sandboxes give way to a run: first the ones that
    /// only wait for a message, then the one that is idle longest.
    fn rank(&self) -> (bool, u64) {
        (self.waits().is_none(), self.look().idle)
    }
}

/// The group, once its probe has answered.
#[derive(Clone)]
struct Probed {
    group: Arc<dyn SandboxGroup>,
    kind: SandboxKind,
    shared: bool,
    suspend: bool,
    set_egress: bool,
}

/// The idle sandboxes of this node. See the module documentation.
#[derive(Default)]
pub struct Keeper {
    warm_ms: u64,
    keep_ms: u64,
    max: Option<u32>,
    /// How long a sandbox waits for the message of a person who types; 0:
    /// none waits.
    typing_ms: u64,
    /// One decision at a time on the sandboxes that wait.
    deciding: Mutex<()>,
    /// Held while the slots are counted, and while one goes from a run to
    /// the sandbox that it leaves.
    counting: Mutex<()>,
    probed: Mutex<Option<Probed>>,
    items: Mutex<BTreeMap<String, Arc<Item>>>,
    /// The node stops: it takes over nothing more.
    closing: AtomicBool,
}

/// A place for a sandbox that goes idle, locked until [`Reserved::fill`]:
/// the next run of the thread waits for it.
pub struct Reserved(OwnedMutexGuard<Option<Held>>);

impl Reserved {
    pub fn fill(mut self, h: Held) {
        *self.0 = Some(h);
    }
}

/// An idle sandbox that a run takes. Once dropped, this node no longer
/// counts it as idle: the run claimed the record, or the next
/// [`Keeper::check`] sees to it.
pub struct Taken {
    keeper: Arc<Keeper>,
    id: String,
    pub held: Option<Held>,
}

impl Drop for Taken {
    fn drop(&mut self) {
        self.keeper.forget_one(&self.id);
    }
}

impl Keeper {
    pub fn new(warm_ms: u64, keep_ms: u64, max: Option<u32>, typing_ms: u64) -> Arc<Keeper> {
        Arc::new(Keeper {
            warm_ms,
            keep_ms,
            max,
            typing_ms,
            ..Keeper::default()
        })
    }

    /// The group's probe answered. Before that nothing is kept.
    pub fn probed(&self, group: Arc<dyn SandboxGroup>, kind: SandboxKind, caps: &Capabilities) {
        *self.probed.lock().expect("lock") = Some(Probed {
            group,
            kind,
            shared: caps.shared,
            suspend: caps.suspend,
            set_egress: caps.set_egress,
        });
    }

    fn group(&self) -> Option<Probed> {
        self.probed.lock().expect("lock").clone()
    }

    fn max(&self, app: &RunSandboxes, shared: bool) -> usize {
        match self.max {
            Some(m) => m as usize,
            None if shared => SHARED_MAX as usize,
            None => app.slots.total(),
        }
    }

    /// Whether a sandbox may stay suspended here.
    fn suspends(&self, app: &RunSandboxes) -> bool {
        self.keep_ms > 0
            && self
                .group()
                .is_some_and(|p| p.suspend && self.max(app, p.shared) > 0)
    }

    /// The windows of a sandbox that goes idle `now` (the end of the warm
    /// one, and of all), or none if it is not kept. `ruled`: it has an
    /// egress layer, so its key must change.
    pub fn windows(
        &self,
        app: &RunSandboxes,
        born: u64,
        ruled: bool,
        now: u64,
    ) -> Option<(u64, u64)> {
        let p = self.group()?;
        if self.closing.load(Ordering::SeqCst) || (ruled && !p.set_egress) {
            return None;
        }
        let mut until = now + self.warm_ms;
        if self.suspends(app) {
            until += self.keep_ms;
        }
        let until = until.min(born + MAX_AGE_MS);
        (until > now).then(|| ((now + self.warm_ms).min(until), until))
    }

    fn items(&self) -> Vec<Arc<Item>> {
        self.items.lock().expect("lock").values().cloned().collect()
    }

    fn item(&self, id: &str) -> Option<Arc<Item>> {
        self.items.lock().expect("lock").get(id).cloned()
    }

    fn forget_one(&self, id: &str) {
        self.items.lock().expect("lock").remove(id);
    }

    /// Drops what this node knows and its group, as a crash does. For tests of failover.
    pub fn forget(&self) {
        self.closing.store(true, Ordering::SeqCst);
        self.items.lock().expect("lock").clear();
        // The group ends its host sandboxes when nothing holds it any more.
        *self.probed.lock().expect("lock") = None;
    }

    /// How many idle sandboxes run, and how many are suspended.
    pub fn count(&self) -> (usize, usize) {
        let v = self.items();
        let n = |at| v.iter().filter(|i| i.look().at == at).count();
        (n(At::Warm), n(At::Suspended))
    }

    /// Whether a sandbox with its memory is here for the next run of
    /// `thread`, or waits for the first message of `person`.
    pub fn has_one_for(&self, space: &str, thread: &str, person: Option<&str>) -> bool {
        self.items().iter().any(|i| {
            i.space == space
                && i.look().at == At::Warm
                && match i.thread.is_empty() {
                    true => person == Some(i.person.as_str()),
                    false => i.thread == thread,
                }
        })
    }

    /// The slots in use: by the runs, and by the warm sandboxes.
    fn used(&self, app: &RunSandboxes) -> usize {
        let _one = self.counting.lock().expect("lock");
        let warm = |i: &Arc<Item>| i.look().at == At::Warm && !i.ending.load(Ordering::SeqCst);
        app.slots.running() + self.items().iter().filter(|i| warm(i)).count()
    }

    /// The run that used `sandbox` is over: its slot is free, or it is now
    /// the slot of the sandbox that it left.
    pub fn run_ended(&self, slot: Slot, sandbox: &str) {
        let _one = self.counting.lock().expect("lock");
        if let Some(i) = self.item(sandbox) {
            i.ending.store(false, Ordering::SeqCst);
        }
        drop(slot);
    }

    fn add(&self, rec: &KeptSandbox, at: At, ending: bool) -> Reserved {
        let held = Arc::new(tokio::sync::Mutex::new(None));
        let guard = held.clone().try_lock_owned().expect("a new lock");
        self.items.lock().expect("lock").insert(
            rec.id.clone(),
            Arc::new(Item {
                id: rec.id.clone(),
                space: rec.space.clone(),
                thread: rec.thread.clone(),
                person: rec.person.clone(),
                ending: AtomicBool::new(ending),
                look: Mutex::new(Look {
                    at,
                    idle: rec.idle,
                    warm_until: rec.warm_until,
                    until: rec.until,
                }),
                waits: Mutex::new(rec.waits().then(|| Waits {
                    person: rec.person.clone(),
                    fresh: Some((rec.space.clone(), rec.print.clone())),
                })),
                held,
            }),
        );
        Reserved(guard)
    }

    /// Before the write that makes `rec` idle.
    pub fn reserve(&self, rec: &KeptSandbox) -> Reserved {
        self.add(rec, At::Warm, true)
    }

    /// The write of [`Keeper::reserve`] failed.
    pub fn cancel(&self, rec: &KeptSandbox) {
        self.forget_one(&rec.id);
    }

    /// Whether the idle sandbox may still be used: its thread, its project
    /// and who it acts for are there. None: not known now.
    async fn allowed(&self, app: &Core, rec: &KeptSandbox) -> Option<bool> {
        let ok = async {
            // One that waits has no thread yet.
            if !rec.waits() {
                let Some(t) = app.spaces.get::<Thread>(&rec.space, &rec.thread).await? else {
                    return Ok(false);
                };
                if t.created_by != rec.person || t.project != rec.project {
                    return Ok(false);
                }
            }
            // A thread that its project started has no person.
            let person = match rec.person.as_str() {
                "" => None,
                id => match app.spaces.get::<Person>(DEPLOYMENT, id).await? {
                    Some(p) if !p.removed && !(rec.waits() && p.inactive) => Some(p),
                    _ => return Ok(false),
                },
            };
            let team = app
                .deployment()
                .await?
                .map(|d| d.team_space)
                .unwrap_or_default();
            if let Some(p) = &rec.project {
                match app.spaces.get::<Project>(&team, p).await? {
                    Some(p)
                        if p.archived.is_none()
                            && person.as_ref().is_none_or(|x| p.readable_by(x)) => {}
                    _ => return Ok(false),
                }
            }
            if let Some(a) = &rec.agent {
                match app.spaces.get::<Agent>(&team, a).await? {
                    Some(a)
                        if !a.stopped
                            && rec.project.as_ref().is_none_or(|p| a.projects.contains(p)) => {}
                    _ => return Ok(false),
                }
            }
            Ok::<bool, SpaceError>(true)
        };
        ok.await.ok()
    }

    /// Whether this node may take the idle `rec` over: only in a shared
    /// group, and only if no live node holds it.
    fn free(&self, app: &RunSandboxes, rec: &KeptSandbox) -> bool {
        self.group().is_some_and(|p| p.shared)
            && !self.closing.load(Ordering::SeqCst)
            && (rec.node.is_empty() || rec.node == app.node_id || !live(app, &rec.node))
    }

    /// Takes over an idle sandbox with no holder.
    async fn take_over(&self, app: &Core, rec: &KeptSandbox) -> Option<Arc<Item>> {
        let p = self.group()?;
        let rec = change(app, rec, json!({"node": app.node_id})).await.ok()?;
        ether_data::log::log_line(&format!("[{}] this node keeps the idle sandbox", rec.id));
        let warm = app.now() < rec.warm_until;
        let slot = self.add(&rec, if warm { At::Warm } else { At::Suspended }, false);
        let sb = SandboxRef {
            name: rec.id.clone(),
            kind: p.kind,
        };
        let id = rec.id.clone();
        slot.fill(Held {
            rec,
            conn: None,
            keepalive: warm.then(|| Keepalive::start(p.group.clone(), sb)),
            key: None,
            fresh: false,
        });
        self.item(&id)
    }

    /// Takes the idle sandbox out of `item`, once a suspend or a create that
    /// is under way is over.
    async fn take(self: &Arc<Self>, item: &Item) -> Option<Taken> {
        let h = item.held.lock().await.take()?;
        item.set(At::Taken);
        Some(Taken {
            keeper: self.clone(),
            id: item.id.clone(),
            held: Some(h),
        })
    }

    /// The idle sandbox for `run`, a new run of `thread`, if one fits. It
    /// gives up those of the thread that do not. With none, the one that
    /// waits for the message of `typist`: a person, and the print of the run
    /// with no thread.
    pub async fn pick(
        self: &Arc<Self>,
        app: &Arc<RunSandboxes>,
        space: &str,
        thread: &str,
        run: &str,
        print: &str,
        typist: Option<(&str, &str)>,
    ) -> Option<Taken> {
        self.group()?;
        let mut recs = app
            .spaces
            .every::<KeptSandbox>(space, Some(thread))
            .await
            .ok()?;
        recs.sort_by_key(|r| std::cmp::Reverse(r.idle));
        let mut best: Option<Taken> = None;
        for rec in recs {
            match &rec.run {
                // An earlier try of this run had it.
                Some(r) if r == run => {
                    self.drop_rec(app, &rec, "its run starts again").await;
                    continue;
                }
                Some(_) => continue,
                None => {}
            }
            let fits = best.is_none()
                && rec.print == print
                && app.now() < rec.until
                && self.allowed(app, &rec).await == Some(true);
            let item = match self.item(&rec.id) {
                Some(i) => i,
                None if fits && self.free(app, &rec) => match self.take_over(app, &rec).await {
                    Some(i) => i,
                    None => continue,
                },
                None => continue,
            };
            if !fits {
                self.give_up(app, &item, "the next run needs another one")
                    .await;
                continue;
            }
            best = self.take(&item).await;
        }
        if best.is_some() {
            return best;
        }
        let (person, print) = typist?;
        for item in self.items() {
            let Some(Waits {
                person: p,
                fresh: Some(made),
            }) = item.waits()
            else {
                continue;
            };
            if p != person || item.look().at != At::Warm {
                continue;
            }
            if made == (space.to_string(), print.to_string()) {
                if let Some(t) = self.take(&item).await {
                    return Some(t);
                }
            } else {
                // The run does not wait for its end.
                self.end_waits(app, vec![item], "the message needs another one");
            }
        }
        None
    }

    /// Deletes the record, then the sandbox. False if the record changed
    /// since, or the store does not answer.
    pub async fn drop_rec(&self, app: &Core, rec: &KeptSandbox, why: &str) -> bool {
        if !matches!(delete(app, rec).await, Ok(true)) {
            return false;
        }
        self.destroy(&rec.id, why).await;
        true
    }

    async fn destroy(&self, name: &str, why: &str) {
        let Some(p) = self.group() else { return };
        ether_data::log::log_line(&format!("[{name}] the kept sandbox is deleted: {why}"));
        let sb = SandboxRef {
            name: name.into(),
            kind: p.kind,
        };
        // A failure leaves it to the sweep: the record is gone.
        if let Err(e) = p.group.destroy(&sb).await {
            eprintln!("[{name}] the sandbox was not removed: {e}");
        }
    }

    /// Gives up an idle sandbox. False if it is still there (the store does
    /// not answer), or if this node had it no more.
    async fn give_up(&self, app: &Core, item: &Item, why: &str) -> bool {
        let mut held = item.held.lock().await;
        let Some(mut h) = held.take() else {
            return false;
        };
        let Ok(mine) = delete(app, &h.rec).await else {
            *held = Some(h);
            return false;
        };
        self.forget_one(&item.id);
        if !mine {
            return false;
        }
        h.keepalive = None;
        if let Some(c) = &h.conn {
            c.send(&Down::Stop);
        }
        self.destroy(&item.id, why).await;
        true
    }

    /// Gives up the idle sandbox `id` of this node.
    pub async fn discard(&self, app: &Core, id: &str, why: &str) {
        if let Some(i) = self.item(id) {
            self.give_up(app, &i, why).await;
        }
    }

    /// Destroys a sandbox after a transactional thread move already removed
    /// its record. If the node stops first, the missing-record sweep does it.
    pub async fn destroy_moved(&self, id: &str) {
        if let Some(item) = self.item(id) {
            let mut held = item.held.lock().await;
            if let Some(mut h) = held.take() {
                h.keepalive = None;
                if let Some(connection) = &h.conn {
                    connection.send(&Down::Stop);
                }
            }
            self.forget_one(id);
        }
        self.destroy(id, "its thread moved to another project")
            .await;
    }

    /// Suspends an idle sandbox (its look says so already).
    async fn suspend(&self, app: &RunSandboxes, item: &Item) {
        let Some(p) = self.group() else { return };
        // The cap counts this one too.
        while self.count().1 > self.max(app, p.shared) {
            let Some(old) = self.longest(At::Suspended) else {
                break;
            };
            let gone = self
                .give_up(app, &old, "too many suspended sandboxes")
                .await;
            if old.id == item.id {
                return;
            }
            if !gone && self.item(&old.id).is_some() {
                break;
            }
        }
        let failed = {
            let mut held = item.held.lock().await;
            let Some(h) = held.as_mut() else { return };
            // Someone typed again, or it is suspended already.
            if item.look().at != At::Suspended || (h.conn.is_none() && h.keepalive.is_none()) {
                return;
            }
            // A keepalive wakes a suspended sandbox: it ends first.
            h.keepalive = None;
            let now = app.now();
            if h.rec.warm_until > now {
                match change(app, &h.rec, json!({"warm_until": now})).await {
                    Ok(r) => h.rec = r,
                    Err(SpaceError::Refused(_)) => {
                        *held = None;
                        self.forget_one(&item.id);
                        return;
                    }
                    Err(SpaceError::Unavailable(_)) => {}
                }
            }
            let sb = SandboxRef {
                name: item.id.clone(),
                kind: p.kind,
            };
            match p.group.stop(&sb).await {
                Ok(()) => {
                    ether_data::log::log_line(&format!(
                        "[{}] the idle sandbox is suspended",
                        item.id
                    ));
                    h.conn = None;
                    None
                }
                Err(e) => Some(format!("it was not suspended: {e}")),
            }
        };
        if let Some(why) = failed {
            self.give_up(app, item, &why).await;
        }
    }

    fn longest(&self, at: At) -> Option<Arc<Item>> {
        self.items()
            .into_iter()
            .filter(|i| i.look().at == at)
            .min_by_key(|i| i.rank())
    }

    /// Whether a sandbox may wait here for the message of a person.
    pub fn may_wait(&self, app: &RunSandboxes) -> bool {
        self.typing_ms > 0
            && self.group().is_some()
            && !self.closing.load(Ordering::SeqCst)
            && app.gateway
            && !app.draining()
            && !app.slots.image_missing()
    }

    /// Until when a sandbox waits that starts to do so `now`.
    pub fn waits_until(&self, now: u64) -> u64 {
        now + self.typing_ms
    }

    /// The other sandboxes that wait for `person`, no longer counted as warm,
    /// and whether a slot is free then. With none, the warm sandbox of the
    /// person's own thread that is idle longest is suspended for it: never
    /// one of somebody else or of a run, and never one that would be deleted.
    fn others_of(
        self: &Arc<Self>,
        app: &Arc<RunSandboxes>,
        person: &str,
        but: &str,
    ) -> (Vec<Arc<Item>>, bool) {
        let old: Vec<_> = self
            .items()
            .into_iter()
            .filter(|i| i.id != but && i.look().at == At::Warm)
            .filter(|i| i.waits().is_some_and(|w| w.person == person))
            .collect();
        for i in &old {
            i.set(At::Suspended);
        }
        let used = self.used(app);
        if used < app.slots.total() {
            return (old, true);
        }
        // One place is enough only if no more than the slots are in use.
        let own = self
            .items()
            .into_iter()
            .filter(|i| i.look().at == At::Warm && i.waits().is_none())
            .filter(|i| !person.is_empty() && i.person == person)
            .min_by_key(|i| i.look().idle)
            .filter(|_| used == app.slots.total() && self.suspends(app));
        let free = own.is_some();
        if let Some(own) = own {
            self.suspend_soon(app, own);
        }
        (old, free)
    }

    /// Suspends an idle sandbox in the background; its slot is free at once.
    fn suspend_soon(self: &Arc<Self>, app: &Arc<RunSandboxes>, item: Arc<Item>) {
        item.set(At::Suspended);
        let (me, app) = (self.clone(), app.clone());
        tokio::spawn(async move { me.suspend(&app, &item).await });
    }

    /// Ends the waits of `old` in the background: a new sandbox goes, one
    /// that was suspended is suspended again.
    fn end_waits(
        self: &Arc<Self>,
        app: &Arc<RunSandboxes>,
        old: Vec<Arc<Item>>,
        why: &'static str,
    ) {
        for i in old {
            i.set(At::Suspended);
            let (me, app) = (self.clone(), app.clone());
            tokio::spawn(async move {
                if i.fresh() {
                    me.give_up(&app, &i, why).await;
                } else {
                    *i.waits.lock().expect("lock") = None;
                    me.suspend(&app, &i).await;
                }
            });
        }
    }

    /// The place of the new sandbox `rec`, which waits for the first message
    /// of its person. None: an equal one waits already, or no slot is free.
    /// What else waits for the person ends.
    pub fn wait_for(
        self: &Arc<Self>,
        app: &Arc<RunSandboxes>,
        rec: &KeptSandbox,
    ) -> Option<Reserved> {
        let _one = self.deciding.lock().expect("lock");
        let same = self.items().into_iter().any(|i| {
            i.look().at == At::Warm
                && i.waits().is_some_and(|w| {
                    w.person == rec.person
                        && w.fresh == Some((rec.space.clone(), rec.print.clone()))
                })
        });
        if same {
            return None;
        }
        let (old, free) = self.others_of(app, &rec.person, "");
        self.end_waits(app, old, "its person writes something else");
        if !free {
            return None;
        }
        let place = self.add(rec, At::Warm, false);
        // Either the stop of the node sees the place, or this sees the stop.
        if self.closing.load(Ordering::SeqCst) {
            self.forget_one(&rec.id);
            return None;
        }
        Some(place)
    }

    /// Wakes the suspended sandbox of `thread` that this node holds, because
    /// `person` types there. It gets no rights: they come with the run. With
    /// no message it is suspended again.
    pub async fn wake(self: &Arc<Self>, app: &Arc<RunSandboxes>, rec: &KeptSandbox, person: &str) {
        let (Some(p), Some(item)) = (self.group(), self.item(&rec.id)) else {
            return;
        };
        let until = self.waits_until(app.now()).min(rec.until);
        {
            let _one = self.deciding.lock().expect("lock");
            if item.look().at != At::Suspended {
                return;
            }
            let (old, free) = self.others_of(app, person, &item.id);
            self.end_waits(app, old, "its person writes something else");
            if !free {
                return;
            }
            *item.waits.lock().expect("lock") = Some(Waits {
                person: person.into(),
                fresh: None,
            });
            let mut look = item.look.lock().expect("lock");
            look.at = At::Warm;
            look.warm_until = until;
        }
        // After a suspend that is under way.
        let mut held = item.held.lock().await;
        let Some(h) = held.as_mut() else { return };
        if item.look().at != At::Warm {
            return;
        }
        match change(app, &h.rec, json!({"warm_until": until})).await {
            Ok(r) => h.rec = r,
            // A run or another node has it.
            Err(SpaceError::Refused(_)) => {
                *held = None;
                self.forget_one(&item.id);
                return;
            }
            Err(SpaceError::Unavailable(_)) => {
                item.set(At::Suspended);
                return;
            }
        }
        let sb = SandboxRef {
            name: item.id.clone(),
            kind: p.kind,
        };
        h.conn = Some(no_rights(app, &h.rec));
        if let Err(e) = p.group.resume(&sb).await {
            ether_data::log::log_line(&format!("[{}] it was not woken early: {e}", item.id));
            let state = p.group.inspect(&sb).await.ok().flatten().map(|i| i.state);
            if matches!(state, Some(SandboxState::Suspended | SandboxState::Stopped)) {
                h.conn = None;
                item.set(At::Suspended);
                return;
            }
        }
        h.keepalive = Some(Keepalive::start(p.group.clone(), sb));
    }

    /// Ends the windows that are over.
    pub async fn tick(&self, app: &RunSandboxes) {
        let now = app.now();
        let suspends = self.suspends(app);
        let work = self.items().into_iter().filter_map(|i| {
            let l = i.look();
            let warm_over = l.at == At::Warm && now >= l.warm_until;
            if l.at == At::Taken || (now < l.until && !warm_over) {
                return None;
            }
            let suspend = now < l.until && suspends;
            if suspend {
                i.set(At::Suspended);
            }
            Some(async move {
                if suspend {
                    *i.waits.lock().expect("lock") = None;
                    self.suspend(app, &i).await;
                } else {
                    self.give_up(app, &i, "its time is over").await;
                }
            })
        });
        futures_util::future::join_all(work).await;
    }

    /// Before a run starts here: while the runs and the warm sandboxes are
    /// more than the slots, one is suspended (in the background) or given up:
    /// first one that only waits for a message, then the oldest.
    pub async fn make_room(self: &Arc<Self>, app: &Arc<RunSandboxes>) {
        while self.used(app) > app.slots.total() {
            let Some(old) = self.longest(At::Warm) else {
                return;
            };
            if old.waits().is_some() {
                self.end_waits(app, vec![old], "a run needs its slot");
            } else if self.suspends(app) {
                self.suspend_soon(app, old);
            } else if !self.give_up(app, &old, "a run needs its slot").await
                && self.item(&old.id).is_some()
            {
                return;
            }
        }
    }

    /// The group or the memory is full: gives up a sandbox that waits for a
    /// message, or the one that is idle longest. False if there is none.
    pub async fn give_oldest(&self, app: &Core, why: &str) -> bool {
        loop {
            let Some(old) = self
                .items()
                .into_iter()
                .filter(|i| i.look().at != At::Taken)
                .min_by_key(|i| i.rank())
            else {
                return false;
            };
            if self.give_up(app, &old, why).await {
                return true;
            }
            // A run took it: the next one. The store does not answer: none.
            if self.item(&old.id).is_some_and(|i| i.look().at != At::Taken) {
                return false;
            }
        }
    }

    /// Gives up what may not be kept any more, and takes over what no live
    /// node holds.
    pub async fn check(&self, app: &RunSandboxes) -> Res<()> {
        let Some(p) = self.group() else {
            return Ok(());
        };
        for space in ether_runs::spaces_of(app).await? {
            let recs = match app.spaces.every::<KeptSandbox>(&space, None).await {
                Ok(r) => r,
                Err(SpaceError::Unavailable(_)) => continue,
                Err(e) => return Err(e),
            };
            for rec in &recs {
                self.check_one(app, &p, rec, &recs).await;
            }
        }
        // A sandbox whose record is gone.
        for i in self.items() {
            if i.held.try_lock().is_ok_and(|h| h.is_some())
                && let Ok(None) = app.spaces.get::<KeptSandbox>(&i.space, &i.id).await
            {
                self.give_up(app, &i, "its record is gone").await;
            }
        }
        Ok(())
    }

    async fn check_one(
        &self,
        app: &RunSandboxes,
        p: &Probed,
        rec: &KeptSandbox,
        all: &[KeptSandbox],
    ) {
        let mine = rec.node == app.node_id;
        if let Some(run) = &rec.run {
            let Ok(r) = app.spaces.get::<Run>(&rec.space, run).await else {
                return;
            };
            let used = r.is_some_and(|r| active(&r) && r.runner_sandbox == rec.id);
            if !used && (p.shared || mine) {
                self.drop_rec(app, rec, "its run ended").await;
            }
            return;
        }
        let Some(item) = self.item(&rec.id) else {
            // One that waits is of no use to another node, or to this one
            // after a restart.
            if rec.waits() && (mine || self.free(app, rec)) {
                self.drop_rec(app, rec, "its node stopped").await;
            } else if self.free(app, rec) {
                self.take_over(app, rec).await;
            } else if !p.shared && mine {
                self.drop_rec(app, rec, "this node started again").await;
            } else if app.now() >= rec.until && !mine && !live(app, &rec.node) {
                // On a machine that is gone: only the record is left here.
                let _ = delete(app, rec).await;
            }
            return;
        };
        if item.look().at == At::Taken {
            return;
        }
        // Its thread went on in a newer sandbox.
        let newer = all.iter().any(|o| {
            o.thread == rec.thread
                && (!rec.waits() || o.person == rec.person)
                && o.id != rec.id
                && o.born > rec.born
        });
        if newer || self.allowed(app, rec).await == Some(false) {
            self.give_up(app, &item, "its thread moved on, or it lost its access")
                .await;
        }
    }

    /// The node stops. In a shared group another gateway takes the idle
    /// sandboxes over; a machine's own are deleted, and so are the ones that
    /// wait for a first message.
    pub async fn drain(&self, app: &Core) {
        self.closing.store(true, Ordering::SeqCst);
        let shared = self.group().is_some_and(|p| p.shared);
        let work = self.items().into_iter().map(|i| async move {
            if !shared || i.fresh() {
                self.give_up(app, &i, "this node stops").await;
                return;
            }
            let Some(h) = i.held.lock().await.take() else {
                return;
            };
            if let Err(e) = change(app, &h.rec, json!({"node": ""})).await {
                eprintln!("[{}] the kept sandbox was not freed: {e}", i.id);
            }
            if let Some(c) = h.conn {
                c.moved(0);
            }
            self.forget_one(&i.id);
        });
        futures_util::future::join_all(work).await;
    }

    /// The background work, until `stopped`.
    pub async fn run(self: Arc<Self>, app: Arc<RunSandboxes>, mut stopped: watch::Receiver<bool>) {
        let mut tick = tokio::time::interval(TICK);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut next = Instant::now();
        loop {
            tokio::select! {
                _ = tick.tick() => {}
                _ = stopped.changed() => return,
            }
            if self.closing.load(Ordering::SeqCst) {
                return;
            }
            self.tick(&app).await;
            if Instant::now() >= next && self.group().is_some() {
                next = Instant::now() + CHECK_EVERY;
                if let Err(e) = self.check(&app).await
                    && !matches!(e, SpaceError::Unavailable(_))
                {
                    eprintln!("kept sandboxes: {e}");
                }
            }
        }
    }
}

fn live(app: &RunSandboxes, node: &str) -> bool {
    app.slots
        .board
        .live(app.now())
        .iter()
        .any(|(n, _)| n == node)
}

/// The place of an idle sandbox for a runner that dials: it has no rights,
/// as no run token, no step files and no egress key go with it.
pub fn no_rights(app: &Core, rec: &KeptSandbox) -> RunnerConn {
    runner_conn::expect(Expect {
        run: rec.id.clone(),
        epoch: 1,
        gateway_token: None,
        node: app.node_id.clone(),
        sandbox: Some(rec.id.clone()),
        since: rec.since,
        acked: rec.acked,
        files: None,
        origin: Some(rec.origin.clone()),
        ..Expect::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use ether_sandbox::names::delete_after;

    #[test]
    fn the_group_deletes_an_hour_after_the_node_would() {
        assert_eq!(
            delete_after(48 * 3_600_000),
            Some(Duration::from_secs(49 * 3600))
        );
        assert_eq!(delete_after(0), None);
    }

    #[test]
    fn the_restore_note_says_what_is_gone() {
        let n = restore_note(true);
        assert!(n.contains("node_modules") && n.contains("stashes"), "{n}");
        assert!(n.contains("local commits, and also files that Git ignores"));
        let n = restore_note(false);
        assert!(n.contains("the work folder with your files"), "{n}");
        assert!(!n.contains("stashes") && !n.contains("commits"), "{n}");
    }
}
