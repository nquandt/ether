//! The engine of this node, and the dictations that it turns into text.

use std::collections::{BTreeMap, VecDeque};
use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use axum::http::StatusCode;
use ether_core::Core;
use ether_data::types::Person;
use ether_data::util::new_id;
use ether_http::Fail;
use ether_speech::wire::{Event, Kind};
use tokio::sync::Notify;

use crate::api::{Dictated, Piece, SpeechState};
use crate::{AHEAD, IDLE_MS, SILENT_MS, engine, files};

/// The dictations of one person at once, and of all people.
const PER_PERSON: usize = 2;
const AT_ONCE: usize = 8;
/// A new dictation may take the place of one that is quiet for this long,
/// for example of a page that the person closed.
const QUIET_MS: u64 = 10 * 1000;
/// How often the node looks for dictations and an engine to end.
const SWEEP: Duration = Duration::from_secs(10);
/// An engine that ended this often before it was ready does not start again
/// by itself.
const MAX_FAILS: u32 = 3;

/// The speech engine of this node, and its dictations.
pub struct Speech {
    data: PathBuf,
    /// The files for this computer; `None` if it cannot run the engine.
    files: Option<[files::Download; 3]>,
    /// The bytes of the download that came.
    done: AtomicU64,
    inner: Mutex<Inner>,
}

#[derive(Default)]
struct Inner {
    /// What runs in place of the real engine, for tests.
    command: Option<Vec<OsString>>,
    installing: bool,
    problem: Option<String>,
    /// It was turned off while a process still used the files: they go when
    /// it ends.
    delete: bool,
    engine: Option<Running>,
    fails: u32,
    dictations: BTreeMap<String, Arc<Dictation>>,
    /// The last number that a dictation or an engine got.
    number: u32,
    /// When a dictation last used the engine.
    used: u64,
}

struct Running {
    number: u32,
    ready: bool,
    engine: engine::Engine,
}

pub struct Dictation {
    person: String,
    number: u32,
    text: Mutex<Text>,
    changed: Notify,
}

#[derive(Default)]
struct Text {
    /// The number of the next part.
    next: u32,
    /// The samples that came, and those that are text.
    got: u64,
    settled: u64,
    /// The pieces that the browser does not have yet; the first one is
    /// number `first`.
    first: u32,
    pieces: VecDeque<String>,
    partial: String,
    ending: bool,
    ended: bool,
    used: u64,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().expect("lock")
}

impl Speech {
    /// `container` as in [`crate::supported`].
    pub fn new(data: PathBuf, container: bool) -> Speech {
        Speech {
            data,
            files: files::here(container),
            done: AtomicU64::new(0),
            inner: Mutex::new(Inner::default()),
        }
    }

    /// Whether this computer can run the engine.
    pub fn supported(&self) -> bool {
        self.files.is_some()
    }

    /// The bytes of the download.
    pub fn size(&self) -> u64 {
        self.files.iter().flatten().map(|f| f.size).sum()
    }

    /// The bytes that came.
    pub fn done(&self) -> u64 {
        self.done.load(Ordering::Relaxed)
    }

    /// Why it did not download or start.
    pub fn problem(&self) -> Option<String> {
        lock(&self.inner).problem.clone()
    }

    /// Runs `command` in place of the engine, and downloads nothing. For
    /// tests.
    pub fn set_command(&self, command: Vec<OsString>) {
        lock(&self.inner).command = Some(command);
    }

    fn installed(&self) -> bool {
        lock(&self.inner).command.is_some() || files::installed(&self.data)
    }

    /// Whether an engine process runs now, and has its model.
    pub fn loaded(&self) -> bool {
        lock(&self.inner).engine.as_ref().is_some_and(|e| e.ready)
    }

    /// Starts the download if the files are not here. `again`: also after a
    /// failure.
    pub fn prepare(self: &Arc<Self>, again: bool) {
        let installed = self.installed();
        let mut i = lock(&self.inner);
        if again {
            i.problem = None;
            i.fails = 0;
            i.delete = false;
        }
        let (Some(files), false) = (self.files, installed || i.installing) else {
            return;
        };
        if i.problem.is_some() {
            return;
        }
        i.installing = true;
        self.done.store(0, Ordering::Relaxed);
        let me = self.clone();
        tokio::spawn(async move {
            let res = files::install(&me.data, &files, &me.done).await;
            if let Err(e) = &res {
                eprintln!("the speech engine did not install: {e}");
            }
            let mut i = lock(&me.inner);
            i.installing = false;
            i.problem = res.err();
            me.clean(&mut i);
        });
    }

    /// Stops the engine and deletes its files.
    pub fn turn_off(&self) {
        let mut i = lock(&self.inner);
        let stops = i.engine.take().map(|e| e.engine.stop()).is_some();
        for (_, d) in std::mem::take(&mut i.dictations) {
            d.changed.notify_waiters();
        }
        i.problem = None;
        i.delete = true;
        if !stops {
            self.clean(&mut i);
        }
    }

    /// Deletes the files if nothing uses them any more.
    fn clean(&self, i: &mut Inner) {
        if i.delete && !i.installing {
            i.delete = false;
            if let Err(e) = files::remove(&self.data) {
                eprintln!("the files of the speech engine did not go: {e}");
            }
        }
    }

    /// The command of the engine, with half of the cores and at most four:
    /// the runs need the others, and more do not make it faster.
    fn command(&self, i: &Inner) -> std::io::Result<Vec<OsString>> {
        if let Some(c) = &i.command {
            return Ok(c.clone());
        }
        let cores = std::thread::available_parallelism().map_or(2, |n| n.get());
        Ok(vec![
            std::env::current_exe()?.into(),
            "speech-engine".into(),
            "--dir".into(),
            files::folder(&self.data).into(),
            "--threads".into(),
            (cores / 2).clamp(1, 4).to_string().into(),
        ])
    }

    /// Starts the engine if it does not run.
    fn start(self: &Arc<Self>, core: &Arc<Core>, i: &mut Inner) -> Result<(), Fail> {
        if i.engine.is_some() {
            return Ok(());
        }
        i.number += 1;
        let number = i.number;
        let me = self.clone();
        let command = self.command(i).map_err(|e| failed(&e.to_string()))?;
        let engine = engine::Engine::start(&command, move |e| me.heard(number, e))
            .map_err(|e| failed(&e.to_string()))?;
        i.engine = Some(Running {
            number,
            ready: false,
            engine,
        });
        let (me, core) = (Arc::downgrade(self), core.clone());
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(SWEEP).await;
                let Some(me) = me.upgrade() else { return };
                me.sweep(core.now());
                let i = lock(&me.inner);
                if i.engine.as_ref().is_none_or(|e| e.number != number) {
                    return;
                }
            }
        });
        Ok(())
    }

    /// An event of the engine `number`; `None`: it ended.
    fn heard(&self, number: u32, event: Option<Event>) {
        let mut i = lock(&self.inner);
        // One that was stopped, and its last words.
        if i.engine.as_ref().is_none_or(|e| e.number != number) {
            if event.is_none() {
                self.clean(&mut i);
            }
            return;
        }
        let of = |i: &Inner, n: u32| i.dictations.values().find(|d| d.number == n).cloned();
        match event {
            Some(Event::Ready) => {
                i.fails = 0;
                if let Some(e) = &mut i.engine {
                    e.ready = true;
                }
            }
            Some(Event::Failed { why }) => {
                eprintln!("the speech engine does not start: {why}");
                i.problem = Some(why);
            }
            Some(Event::Final {
                dictation,
                settled,
                text,
            }) => {
                if let Some(d) = of(&i, dictation) {
                    let mut t = lock(&d.text);
                    t.settled = settled;
                    if !text.is_empty() {
                        t.pieces.push_back(text);
                        t.partial.clear();
                    }
                }
            }
            Some(Event::Partial { dictation, text }) => {
                if let Some(d) = of(&i, dictation) {
                    lock(&d.text).partial = text;
                }
            }
            Some(Event::Ended { dictation }) => {
                if let Some(d) = of(&i, dictation) {
                    lock(&d.text).ended = true;
                    d.changed.notify_waiters();
                }
            }
            None => {
                let ready = i.engine.take().is_some_and(|e| e.ready);
                if !ready {
                    i.fails += 1;
                    if i.fails >= MAX_FAILS && i.problem.is_none() {
                        i.problem = Some("The speech engine stops before it is ready.".into());
                    }
                }
                eprintln!("the speech engine ended by itself");
                // Their audio is gone with it. The browser still has what is
                // not text yet, and starts a new dictation with it.
                i.dictations.retain(|_, d| {
                    let done = lock(&d.text).ended;
                    if !done {
                        d.changed.notify_waiters();
                    }
                    done
                });
            }
        }
    }

    /// Ends the dictations that nobody uses, and the engine after the last.
    pub fn sweep(&self, now: u64) {
        let mut i = lock(&self.inner);
        let old: Vec<String> = i
            .dictations
            .iter()
            .filter(|(_, d)| now.saturating_sub(lock(&d.text).used) >= SILENT_MS)
            .map(|(id, _)| id.clone())
            .collect();
        for id in old {
            i.drop_one(&id);
        }
        if i.dictations.is_empty()
            && now.saturating_sub(i.used) >= IDLE_MS
            && let Some(e) = i.engine.take()
        {
            e.engine.stop();
        }
    }

    pub fn open(self: &Arc<Self>, core: &Arc<Core>, p: &Person) -> Result<String, Fail> {
        if !self.installed() {
            return Err(failed("The speech engine is not ready yet."));
        }
        let now = core.now();
        self.sweep(now);
        let mut i = lock(&self.inner);
        if let Some(why) = &i.problem {
            return Err(failed(why));
        }
        // One that ended keeps its last text for a moment; it does not count.
        let mut busy: Vec<(u64, String, bool)> = i
            .dictations
            .iter()
            .filter_map(|(id, d)| {
                let t = lock(&d.text);
                (!t.ended).then(|| (t.used, id.clone(), d.person == p.id))
            })
            .collect();
        busy.sort();
        let mine = busy.iter().filter(|b| b.2).count();
        if mine >= PER_PERSON {
            match busy.iter().find(|b| b.2) {
                Some((used, id, _)) if now.saturating_sub(*used) >= QUIET_MS => i.drop_one(id),
                _ => return Err(too_many("You already dictate in two other places.")),
            }
        } else if busy.len() >= AT_ONCE {
            return Err(too_many("Too many people dictate now. Try again soon."));
        }
        self.start(core, &mut i)?;
        i.number += 1;
        i.used = now;
        let number = i.number;
        let id = new_id("dc");
        i.dictations.insert(
            id.clone(),
            Arc::new(Dictation {
                person: p.id.clone(),
                number,
                text: Mutex::new(Text {
                    first: 1,
                    used: now,
                    ..Text::default()
                }),
                changed: Notify::new(),
            }),
        );
        i.tell(Kind::Open, number, &[]);
        Ok(id)
    }

    /// The dictation `id` of `p`, which is in use now.
    pub fn of(&self, core: &Core, p: &Person, id: &str) -> Result<Arc<Dictation>, Fail> {
        let mut i = lock(&self.inner);
        let d = i
            .dictations
            .get(id)
            .filter(|d| d.person == p.id)
            .cloned()
            .ok_or_else(|| ether_http::not_found("dictation"))?;
        i.used = core.now();
        lock(&d.text).used = i.used;
        Ok(d)
    }

    /// Takes part `seq` once. A part that came already changes nothing, and
    /// one that is too far ahead of the text waits in the browser.
    pub fn take(&self, d: &Dictation, seq: u32, audio: &[u8]) -> Result<(), Fail> {
        let i = lock(&self.inner);
        let mut t = lock(&d.text);
        if seq > t.next {
            return Err(Fail::new(
                StatusCode::CONFLICT,
                "gap",
                format!("part {} comes first", t.next),
            ));
        }
        if seq < t.next || t.ending || t.got - t.settled > AHEAD {
            return Ok(());
        }
        t.next += 1;
        t.got += (audio.len() / 2) as u64;
        i.tell(Kind::Audio, d.number, audio);
        Ok(())
    }

    /// No more audio comes. Waits at most `limit` for the last text.
    pub async fn end(&self, d: &Dictation, limit: Duration) {
        let changed = d.changed.notified();
        tokio::pin!(changed);
        changed.as_mut().enable();
        self.close(d);
        if !lock(&d.text).ended {
            let _ = tokio::time::timeout(limit, changed).await;
        }
    }

    fn close(&self, d: &Dictation) {
        let i = lock(&self.inner);
        let mut t = lock(&d.text);
        if !t.ending {
            t.ending = true;
            i.tell(Kind::End, d.number, &[]);
        }
    }

    /// Ends the dictation `id` at once.
    pub fn cancel(&self, id: &str) {
        lock(&self.inner).drop_one(id);
    }

    /// The text for a browser that has the pieces up to `have`.
    pub fn text(&self, d: &Dictation, have: u32) -> Dictated {
        let ready = self.loaded();
        let mut t = lock(&d.text);
        while t.first <= have && t.pieces.pop_front().is_some() {
            t.first += 1;
        }
        Dictated {
            next: t.next,
            settled: t.settled,
            pieces: t
                .pieces
                .iter()
                .zip(t.first..)
                .map(|(text, n)| Piece {
                    n,
                    text: text.clone(),
                })
                .collect(),
            partial: t.partial.clone(),
            loading: !ready,
            ended: t.ended,
        }
    }

    pub fn state(self: &Arc<Self>) -> SpeechState {
        if !self.supported() && lock(&self.inner).command.is_none() {
            return SpeechState::Unsupported;
        }
        self.prepare(false);
        let ready = self.installed();
        let i = lock(&self.inner);
        if i.problem.is_some() {
            SpeechState::Failed
        } else if ready {
            SpeechState::Ready
        } else {
            SpeechState::Downloading
        }
    }
}

impl Inner {
    fn tell(&self, kind: Kind, dictation: u32, audio: &[u8]) {
        if let Some(e) = &self.engine {
            e.engine.send(kind, dictation, audio);
        }
    }

    fn drop_one(&mut self, id: &str) {
        if let Some(d) = self.dictations.remove(id) {
            self.tell(Kind::Drop, d.number, &[]);
            d.changed.notify_waiters();
        }
    }
}

pub fn failed(why: &str) -> Fail {
    Fail::new(StatusCode::SERVICE_UNAVAILABLE, "speech", why)
}

fn too_many(why: &str) -> Fail {
    Fail::new(StatusCode::TOO_MANY_REQUESTS, "too_many", why)
}
