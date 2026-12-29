//! The starter: one small process for each person of this computer, as that
//! person. It brings the sessions of `ether chat` back that lost their
//! process ([`crate::chat_kept`]). The sign-in to the computer starts it
//! ([`crate::chat_startup`]), and `ether chat` does when it is not there. It
//! is not the node, which can be another account, and gives the node no
//! rights.
//!
//! For each session that no process has:
//!
//! - It was at work, or it had a question: it starts again.
//! - It was idle: it sleeps. The starter tells Ether so and takes the
//!   messages for it. The first one starts the session. That message stays
//!   in Ether until the session has it.
//! - It did not start [`kept::TRIES`] times: the starter asks the person in
//!   the thread to try again.
//! - Ether does not answer, or the person is not signed in: it waits.
//! - It went on somewhere else: its record goes.
//!
//! It also takes the starts from the web app, when the person permits them
//! ([`crate::chat_web`]).
//!
//! The session itself runs in a background process of its own
//! ([`crate::chat_holder`]), so an end of the starter ends no session.

use std::collections::HashSet;
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, SystemTime};

use reqwest::Method;
use serde_json::Value;
use tokio::sync::mpsc;
use tokio::task::JoinSet;

use crate::chat::{self, NoStart};
use crate::chat_holder::{ToHold, Wake, spawn_with};
use crate::chat_kept::{self as kept, Kept};
use crate::chat_wire::{self as wire, End, Frame, Record, Status, What, Why};
use crate::client::ClientError;
use crate::program::Program;
use crate::{chat_startup, chat_web};
use ether_api::local::{LocalEvents, Order};
use ether_data::types::LocalQuestion;

/// The name of its record, in the folder of `ether chat`.
const NAME: &str = "starter";
/// How often it looks for sessions without a process.
const LOOK: Duration = Duration::from_secs(1);
/// A session that just lost its process waits for this time. When the
/// computer goes down, the starter goes too before it starts something.
const SETTLE: Duration = Duration::from_secs(3);
/// How often a session that sleeps says that this computer is there.
const ALIVE: Duration = Duration::from_secs(60);
/// The pauses between two tries go from the first to the second.
const PAUSE: (Duration, Duration) = (Duration::from_secs(1), Duration::from_secs(30));
/// How often it looks whether `ether` was updated.
const UPDATED: Duration = Duration::from_secs(10);
/// How long another starter may take to answer.
const ANSWER: Duration = Duration::from_secs(5);
/// The one answer to the question of a session that could not start.
const TRY_AGAIN: &str = "Try again";

fn lock_file(dir: &Path) -> PathBuf {
    dir.join(format!("{NAME}.lock"))
}

fn chat_folder() -> Result<PathBuf, String> {
    let dir = chat::folder().ok_or("this user has no data folder")?;
    ether_os::files::make_private_dir(&dir).map_err(|e| e.to_string())?;
    Ok(dir)
}

// ---- For `ether chat` ----

/// Starts the starter if none runs, or if one of another version runs. A
/// failure is only a line: the session of now does not need it.
pub async fn ensure() {
    if let Err(e) = make_sure().await {
        eprintln!("Caution: sessions do not go on by themselves after a restart now: {e}");
    }
}

async fn make_sure() -> Result<(), String> {
    let dir = chat_folder()?;
    if let Some(s) = running(&dir).await {
        if s.is_none_or(|s| s.ether == env!("CARGO_PKG_VERSION")) {
            return Ok(());
        }
        stop().await;
    }
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    start(&dir, &exe).map_err(|e| e.to_string())
}

/// Starts the starter again, with the program `exe`.
pub async fn again(exe: &Path) -> Result<(), String> {
    stop().await;
    start(&chat_folder()?, exe).map_err(|e| e.to_string())
}

fn start(dir: &Path, exe: &Path) -> std::io::Result<()> {
    let mut cmd = std::process::Command::new(exe);
    cmd.arg("chat-starter")
        .current_dir(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    ether_os::process::spawn_detached(&mut cmd).map(drop)
}

fn record(dir: &Path) -> Option<Record> {
    serde_json::from_slice(&std::fs::read(dir.join(format!("{NAME}.json"))).ok()?).ok()
}

/// The starter that runs. The inner None: it did not say what it is.
async fn running(dir: &Path) -> Option<Option<Status>> {
    if !kept::is_locked(&lock_file(dir)) {
        return None;
    }
    let answer = async {
        let mut c = wire::ask(&record(dir)?, What::Status, (0, 0)).await.ok()?;
        match wire::read(&mut c).await {
            Ok(Some(Frame::Status(s))) => Some(s),
            _ => None,
        }
    };
    let answer = tokio::time::timeout(ANSWER, answer).await;
    Some(answer.ok().flatten())
}

/// Whether one runs.
pub fn runs() -> bool {
    chat::folder().is_some_and(|d| kept::is_locked(&lock_file(&d)))
}

/// Ends the starter of this person, if one runs, and waits for its end. The
/// sessions that run stay.
pub async fn stop() {
    let Some(dir) = chat::folder() else { return };
    if !kept::is_locked(&lock_file(&dir)) {
        return;
    }
    let end = async {
        let mut c = wire::ask(&record(&dir)?, What::Kill, (0, 0)).await.ok()?;
        while let Ok(Some(_)) = wire::read(&mut c).await {}
        // Until its lock is free, a new one would end at once.
        while kept::is_locked(&lock_file(&dir)) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        Some(())
    };
    let _ = tokio::time::timeout(ANSWER, end).await;
}

/// The first `ether chat` in a terminal: the starter runs from now on, and
/// again at each sign-in to this computer.
pub async fn at_first_use(program: &Program) {
    chat_startup::at_first_use(program).await;
    ensure().await;
}

/// Tells Ether that no process has the session `k` now: it sleeps, asks
/// `question`, or is over.
pub async fn tell(k: &Kept, question: Option<LocalQuestion>, closed: bool) -> Result<(), NoStart> {
    let Some(t) = &k.started else { return Ok(()) };
    let body = LocalEvents {
        conn: t.conn,
        messages: Vec::new(),
        working: false,
        question,
        ended: None,
        closed,
        asleep: !closed,
    };
    let path = format!("/s/{}/local/{}/events", k.space, t.thread);
    let send = chat::api_for(k)?;
    let send = send.json::<Value, _>(Method::POST, &path, Some(&body));
    let sent = tokio::time::timeout(ALIVE, send).await;
    sent.map_err(|_| NoStart::NotNow("Ether does not answer".into()))??;
    Ok(())
}

// ---- The process ----

/// What the file of the program looks like: an update changes it.
fn stamp(exe: &Path) -> Option<(u64, SystemTime)> {
    let m = std::fs::metadata(exe).ok()?;
    Some((m.len(), m.modified().ok()?))
}

/// `ether chat-starter`: runs until the person signs out of the computer.
pub async fn run() -> Result<(), String> {
    // As a service of the sign-in it has no terminal, and this fails.
    let _ = ether_os::process::leave_terminal();
    let text = |e: std::io::Error| e.to_string();
    let dir = chat_folder()?;
    let Some(lock) = kept::take(&lock_file(&dir)).await.map_err(text)? else {
        // One runs already.
        return Ok(());
    };
    let kept_dir = kept::folder()?;
    // An update puts a new file at this place.
    let exe = std::env::current_exe().map_err(text)?;
    let program = stamp(&exe);
    let mut now = program;
    if let Some(old) = record(&dir) {
        old.remove(&dir);
    }
    let record = Record::new(&dir, NAME.into()).map_err(text)?;
    let mut listener = ether_os::socket::Listener::bind_private(&record.address).map_err(text)?;
    record.write(&dir).map_err(text)?;

    let (kill, mut killed) = mpsc::channel::<mpsc::Sender<()>>(1);
    let mut connections = JoinSet::new();
    let mut sessions = JoinSet::new();
    let mut known: HashSet<String> = HashSet::new();
    let web = tokio::spawn(chat_web::offer());
    let mut look = tokio::time::interval(LOOK);
    let mut updated = tokio::time::interval(UPDATED);
    let stop = ether_os::process::stop_signal();
    tokio::pin!(stop);
    let mut listens = true;
    let mut asked = None;
    let mut again = false;
    loop {
        tokio::select! {
            c = listener.accept(), if listens => match c {
                Ok(Some(c)) => {
                    connections.spawn(serve(c, kill.clone()));
                }
                Ok(None) => listens = false,
                Err(_) => tokio::time::sleep(Duration::from_millis(50)).await,
            },
            Some(_) = connections.join_next() => {}
            Some(who) = killed.recv() => {
                asked = Some(who);
                break;
            }
            Some(done) = sessions.join_next() => {
                if let Ok(key) = done {
                    known.remove(&key);
                }
            }
            _ = look.tick() => {
                for k in kept::all(&kept_dir) {
                    if !known.contains(&k.key) && !kept::runs(&kept_dir, &k.key) {
                        known.insert(k.key.clone());
                        sessions.spawn(look_after(kept_dir.clone(), k.key));
                    }
                }
            }
            _ = updated.tick() => {
                let next = stamp(&exe);
                // It is complete when it is the same twice.
                if next.is_some() && next != program && next == now {
                    again = true;
                    break;
                }
                now = next;
            }
            _ = &mut stop => break,
        }
    }
    web.abort();
    record.remove(&dir);
    drop(listener);
    drop(lock);
    if again {
        start(&dir, &exe).map_err(text)?;
    }
    // Its end tells the one who asked.
    drop(asked);
    let _ = tokio::time::timeout(ANSWER, async {
        while connections.join_next().await.is_some() {}
    })
    .await;
    Ok(())
}

/// Answers one connection.
async fn serve(
    mut c: impl tokio::io::AsyncRead + tokio::io::AsyncWrite + Send + Unpin + 'static,
    kill: mpsc::Sender<mpsc::Sender<()>>,
) {
    let ask = tokio::time::timeout(ANSWER, wire::read(&mut c)).await;
    let Ok(Ok(Some(Frame::Ask(ask)))) = ask else {
        return;
    };
    let answer = match ask.what {
        What::Status => Frame::Status(Status {
            id: NAME.into(),
            ether: env!("CARGO_PKG_VERSION").into(),
            ..Status::default()
        }),
        What::Kill => {
            let (held, mut gone) = mpsc::channel(1);
            let _ = kill.send(held).await;
            let _ = gone.recv().await;
            Frame::End(End {
                why: Why::Ended,
                text: Vec::new(),
                error: None,
            })
        }
        What::Attach | What::Unknown => Frame::End(End {
            why: Why::Refused,
            text: Vec::new(),
            error: None,
        }),
    };
    let _ = wire::write(&mut c, answer).await;
}

/// What comes next for a session.
enum Next {
    Start,
    /// Another try later. `bool`: Ether answered before.
    Later(bool),
    Over,
}

/// Looks after the session `key` until a process has it, or it is over.
/// Returns the key.
async fn look_after(dir: PathBuf, key: String) -> String {
    let mut pause = PAUSE.0;
    // The newest message that started it. It stays in Ether when the start
    // fails, and is then no reason for more tries.
    let mut used = 0;
    tokio::time::sleep(SETTLE).await;
    loop {
        let k = kept::read(&dir, &key).filter(|_| !kept::runs(&dir, &key));
        let Some(k) = k else { return key };
        let next = match (k.working || k.asks) && !k.stuck() {
            true => Next::Start,
            false => sleep_on(&dir, &k, &mut used).await,
        };
        if k.stuck() {
            // A person said to try again, so not after a long pause.
            pause = PAUSE.0;
        }
        match next {
            Next::Over => return key,
            Next::Later(false) => {}
            Next::Later(true) => pause = PAUSE.0,
            Next::Start => match wake(&k).await {
                Ok(()) | Err(NoStart::Runs | NoStart::Gone) => return key,
                Err(NoStart::NotNow(_) | NoStart::Failed(_)) => {}
            },
        }
        tokio::time::sleep(pause).await;
        pause = (pause * 2).min(PAUSE.1);
    }
}

/// Starts the background process of a session.
async fn wake(k: &Kept) -> Result<(), NoStart> {
    // A process for each look at an Ether that is away is too much.
    chat::api_for(k)?.me().await?;
    let what = ToHold::Wake(Wake {
        key: k.key.clone(),
        size: (80, 24),
        person: false,
    });
    spawn_with(what, k.path.as_deref()).await.map(drop)
}

/// The question of a session that could not start.
fn stuck_question(k: &Kept) -> LocalQuestion {
    let why = k.problem.as_deref().unwrap_or("it ended without a word");
    LocalQuestion {
        id: format!("start-{}", k.failed),
        text: format!(
            "This session could not start again on {}, {} times: {why}\nYou can also try it there: ether chat attach {}",
            k.place.computer, k.tries, k.id
        ),
        options: vec![TRY_AGAIN.into()],
    }
}

/// The session sleeps: says so to Ether and waits for a reason to start it.
async fn sleep_on(dir: &Path, k: &Kept, used: &mut u64) -> Next {
    let (Some(t), Ok(api)) = (&k.started, chat::api_for(k)) else {
        return Next::Later(false);
    };
    let question = k.stuck().then(|| stuck_question(k));
    let orders = async {
        if !k.control {
            return std::future::pending().await;
        }
        let mut got = false;
        let taken = chat::each_order(&api, &k.space, t, k.after, |o| {
            let wakes = match &o.order {
                Order::Say { .. } => true,
                Order::Answer { question: q, .. } => {
                    question.as_ref().is_some_and(|ours| ours.id == *q)
                }
                Order::Stop => false,
            };
            if !wakes || k.stuck() && o.n <= *used {
                return ControlFlow::Continue(());
            }
            *used = o.n;
            got = true;
            ControlFlow::Break(())
        });
        match taken.await {
            Ok(()) if got => Next::Start,
            // An older Ether has no messages for this computer.
            Err(ClientError::Other(_)) => std::future::pending().await,
            Ok(()) => Next::Later(true),
            Err(e) => match NoStart::from(e) {
                NoStart::Gone => Next::Over,
                _ => Next::Later(false),
            },
        }
    };
    let beats = async {
        let mut heard = false;
        loop {
            match tell(k, question.clone(), false).await {
                Ok(()) => heard = true,
                Err(NoStart::Gone) => return Next::Over,
                Err(_) => return Next::Later(heard),
            }
            tokio::time::sleep(ALIVE).await;
        }
    };
    let taken = async {
        while !kept::runs(dir, &k.key) && kept::read(dir, &k.key).is_some() {
            tokio::time::sleep(LOOK).await;
        }
        Next::Start
    };
    // The order of the branches is the order of what counts: a process that
    // has the session made its connection the newest.
    let next = tokio::select! {
        biased;
        _ = taken => return Next::Later(true),
        next = beats => next,
        next = orders => next,
    };
    match next {
        Next::Over => drop_it(dir, k).await,
        // A person wants it: the starts that failed do not count any more.
        Next::Start if k.stuck() => {
            if let Ok(Some(_lock)) = kept::lock(dir, &k.key).await
                && let Some(mut now) = kept::read(dir, &k.key)
            {
                now.tries = 0;
                let _ = now.write(dir);
            }
        }
        _ => {}
    }
    next
}

/// The session went on somewhere else, or its thread is gone. The record
/// goes if it is still the one of that connection.
async fn drop_it(dir: &Path, k: &Kept) {
    if let Ok(Some(lock)) = kept::lock(dir, &k.key).await
        && kept::read(dir, &k.key).is_some_and(|now| now.started == k.started)
    {
        lock.forget(k.file.as_deref());
    }
}
