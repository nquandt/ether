//! The person's side of a local session that runs in the background
//! ([`crate::chat_holder`]): the window onto it, and the commands that list
//! the sessions, open a window on one and end one.
//!
//! The window passes bytes in both directions and does not know what they
//! mean. It only remembers which modes of the terminal it has to turn off
//! again: the person can close it at any time, and the background process can
//! be gone without a word.

use std::io::{Read, Write};
use std::path::Path;
use std::time::Duration;

use tokio::sync::mpsc;

use crate::chat::{NoStart, Options};
use crate::chat_holder::{self, ToHold, Wake};
use crate::chat_kept::{self as kept, Kept};
use crate::chat_session::{ago, thread_id};
use crate::chat_starter;
use crate::chat_wire::{self as wire, End, Frame, Record, Status, What, Why};

/// How long the end of a session may take: longer than all that the
/// background process waits for.
const KILL: Duration = Duration::from_secs(90);
/// How long another process may take to start a session, and how often this
/// one looks.
const START: Duration = Duration::from_secs(90);
const LOOK: Duration = Duration::from_millis(100);
/// The first words of a session in the list, in characters.
const TITLE: usize = 50;

/// All modes that Pi or the pseudo-terminal can turn on, off: synchronized
/// output, mouse, focus, color scheme, bracketed paste, full key presses,
/// other keys; then lines that wrap, the cursor and plain text.
const PLAIN: &[u8] = b"\x1b[?2026l\x1b[?1006l\x1b[?1003l\x1b[?1002l\x1b[?1000l\x1b[?1004l\
\x1b[?2031l\x1b[?2004l\x1b[?9001l\x1b[>4;0m\x1b[?7h\x1b[?25h\x1b[0m";
/// What takes something back that was there before. So it goes out only when
/// it is on.
const KITTY_OFF: &[u8] = b"\x1b[<u";
const MAIN_SCREEN: &[u8] = b"\x1b[?1049l";

/// The two modes that must not be turned off twice.
#[derive(Default)]
struct Modes {
    /// The end of the last output: a sequence can come in pieces.
    tail: Vec<u8>,
    alternate: bool,
    kitty: bool,
}

impl Modes {
    fn see(&mut self, b: &[u8]) {
        self.tail.extend_from_slice(b);
        let t = &self.tail;
        for at in (0..t.len()).filter(|i| t[*i] == 0x1b) {
            let s = &t[at..];
            if s.starts_with(b"\x1b[?1049h") {
                self.alternate = true;
            } else if s.starts_with(MAIN_SCREEN) {
                self.alternate = false;
            } else if s.starts_with(KITTY_OFF) {
                self.kitty = false;
            } else if let Some(rest) = s.strip_prefix(b"\x1b[>") {
                let n = rest.iter().take_while(|c| c.is_ascii_digit()).count();
                self.kitty |= n > 0 && rest.get(n) == Some(&b'u');
            }
        }
        // To see one twice changes nothing, unless a later one was between.
        let keep = t.iter().rposition(|c| *c == 0x1b).unwrap_or(t.len());
        let keep = keep.max(t.len().saturating_sub(16));
        self.tail.drain(..keep);
    }

    /// Makes the terminal as it was before.
    fn restore(&self) -> Vec<u8> {
        let mut out = Vec::new();
        if self.kitty {
            out.extend_from_slice(KITTY_OFF);
        }
        if self.alternate {
            out.extend_from_slice(MAIN_SCREEN);
        }
        out.extend_from_slice(PLAIN);
        out
    }
}

/// The terminal while it shows the session. It is as before after a drop.
struct Screen {
    out: std::fs::File,
    modes: Modes,
    _raw: ether_os::console::Raw,
}

impl Drop for Screen {
    fn drop(&mut self) {
        let _ = self.out.write_all(&self.modes.restore());
        let _ = self.out.flush();
    }
}

/// The window onto the session of `r`, until one of the two is gone.
pub async fn attach(r: &Record) -> Result<(), String> {
    let size =
        ether_os::console::size().ok_or("a window needs a terminal: standard output is not one")?;
    let end = show(r, size).await?;
    let id = &r.id;
    for line in &end.text {
        println!("{line}");
    }
    match end.why {
        Why::Detached => println!(
            "The session goes on without a window.\n\
             Open it again: ether chat attach {id}\n\
             End it: ether chat kill {id}"
        ),
        Why::Taken => {
            println!("Another window has this session now. To have it here: ether chat attach {id}")
        }
        Why::Refused => return Err("no window on this session".into()),
        Why::Ended | Why::Other => {}
    }
    end.error.map_or(Ok(()), Err)
}

async fn show(r: &Record, size: (u16, u16)) -> Result<End, String> {
    let text = |e: std::io::Error| e.to_string();
    let c = wire::ask(r, What::Attach, size).await.map_err(|e| {
        format!(
            "the background process of session {} does not answer: {e}",
            r.id
        )
    })?;
    let (mut from, mut into) = tokio::io::split(c);
    let mut sizes = ether_os::console::Sizes::new(Some(size)).map_err(text)?;
    let mut keys = ether_os::console::input().map_err(text)?;
    let mut screen = Screen {
        out: ether_os::console::output().map_err(text)?,
        modes: Modes::default(),
        _raw: ether_os::console::Raw::on().map_err(text)?,
    };

    // Each frame is read in full: the branches below may be dropped.
    let (put, mut frames) = mpsc::channel(16);
    let reads = tokio::spawn(async move {
        while let Ok(Some(f)) = wire::read(&mut from).await {
            if put.send(f).await.is_err() {
                return;
            }
        }
    });
    // A read of the terminal cannot be stopped: the thread ends with this
    // process.
    let (typed, mut input) = mpsc::unbounded_channel();
    std::thread::spawn(move || {
        let mut b = [0; 4096];
        while let Ok(n @ 1..) = keys.read(&mut b) {
            if typed.send(Frame::Input(b[..n].to_vec())).is_err() {
                return;
            }
        }
    });
    let send = async {
        loop {
            let f = tokio::select! {
                Some(f) = input.recv() => f,
                (cols, rows) = sizes.next() => Frame::Size { cols, rows },
            };
            if wire::write(&mut into, f).await.is_err() {
                // The reader sees the end too, after the last frames.
                std::future::pending::<()>().await;
            }
        }
    };
    let mut thread = None;
    let show = async {
        while let Some(f) = frames.recv().await {
            match f {
                Frame::Output(b) => {
                    screen.modes.see(&b);
                    // The terminal is gone.
                    if screen.out.write_all(&b).is_err() {
                        break;
                    }
                }
                Frame::Status(Status { thread: t, .. }) => thread = t,
                Frame::End(e) => return Some(e),
                _ => {}
            }
        }
        None
    };
    let end = tokio::select! {
        end = show => end,
        // Someone ends this process: the session goes on.
        _ = ether_os::process::stop_signal() => {
            Some(End { why: Why::Detached, text: Vec::new(), error: None })
        }
        () = send => None,
    };
    reads.abort();
    drop(screen);
    Ok(end.unwrap_or_else(|| {
        let next = match thread {
            Some(t) => format!("Go on with it: ether chat --resume {t}"),
            None => "Look at the sessions that run: ether chat list".into(),
        };
        End {
            why: Why::Other,
            text: vec![next],
            error: Some("the background process of this session is gone".into()),
        }
    }))
}

/// A session of this computer.
#[derive(Clone, Debug)]
enum Here {
    /// None: its background process does not answer.
    Runs(Record, Option<Status>),
    /// It is open and has no process now. `bool`: one starts just now.
    Kept(Box<Kept>, bool),
}

impl Here {
    fn id(&self) -> &str {
        match self {
            Here::Runs(r, _) => &r.id,
            Here::Kept(k, _) => &k.id,
        }
    }

    fn thread(&self) -> Option<&str> {
        match self {
            Here::Runs(_, s) => s.as_ref()?.thread.as_deref(),
            Here::Kept(k, _) => Some(&k.started.as_ref()?.thread),
        }
    }
}

/// The sessions of this computer: first the ones that run.
async fn here() -> Result<Vec<Here>, String> {
    let kept_dir = kept::folder()?;
    let running = wire::running(&wire::folder()?).await;
    let mut all: Vec<Here> = running.into_iter().map(|(r, s)| Here::Runs(r, s)).collect();
    for k in kept::all(&kept_dir) {
        if all.iter().all(|h| h.id() != k.id) {
            let starts = kept::runs(&kept_dir, &k.key);
            all.push(Here::Kept(Box::new(k), starts));
        }
    }
    Ok(all)
}

/// The session that `o` asks for with `--resume <thread>` or `--continue`:
/// whether one of this thread and this folder is it.
fn wanted(o: &Options, here: &Path, thread: Option<&str>, folder: &str) -> bool {
    match o.resume.as_ref() {
        Some(Some(t)) => thread.is_some() && thread == thread_id(t),
        Some(None) => false,
        None => o.go_on && Path::new(folder) == here,
    }
}

/// The session that runs here and that `o` asks for: then `ether chat` is a
/// window onto it, because two Pi's must not write one session file.
pub async fn running(o: &Options) -> Result<Option<Record>, String> {
    let here = std::env::current_dir().map_err(|e| e.to_string())?;
    let all = wire::running(&wire::folder()?).await;
    let found = all.into_iter().find(|(_, s)| {
        s.as_ref()
            .is_some_and(|s| wanted(o, &here, s.thread.as_deref(), &s.folder))
    });
    let Some((r, _)) = found else {
        return Ok(None);
    };
    if o.message.is_some() {
        return Err(format!(
            "this session runs here already, so your message did not go to it. \
             Open it and write there: ether chat attach {}",
            r.id
        ));
    }
    if o.auto || o.no_web_control || o.backend.is_some() || o.model.is_some() {
        println!("This session runs here already, with the options of its start.");
    }
    Ok(Some(r))
}

/// The session that `o` asks for and that is open here with no process.
pub fn sleeping(dir: &Path, o: &Options, here: &Path) -> Option<Kept> {
    kept::all(dir).into_iter().find(|k| {
        let thread = k.started.as_ref().map(|t| t.thread.as_str());
        wanted(o, here, thread, &k.place.folder)
    })
}

/// The window onto the session that `o` asks for and that starts just now.
pub async fn attach_soon(o: &Options) -> Result<(), String> {
    let until = tokio::time::Instant::now() + START;
    while tokio::time::Instant::now() < until {
        if let Some(r) = running(o).await? {
            return attach(&r).await;
        }
        tokio::time::sleep(LOOK).await;
    }
    Err("this session starts in another process, and that takes too long: try again".into())
}

/// `ether chat list`.
pub async fn list() -> Result<(), String> {
    print!("{}", table(&here().await?));
    Ok(())
}

/// One line, with nothing that the terminal could take as a command.
fn one_line(s: &str) -> String {
    let words: Vec<_> = s.split_whitespace().collect();
    words
        .join(" ")
        .chars()
        .filter(|c| !c.is_control())
        .collect()
}

fn table(all: &[Here]) -> String {
    if all.is_empty() {
        return "No session of `ether chat` runs on this computer.\n".into();
    }
    let mut rows = vec![["ID", "STATE", "WINDOW", "STARTED", "FOLDER", "TITLE"].map(String::from)];
    let mut problems = String::new();
    for h in all {
        let (state, window, since, folder, title) = match h {
            Here::Runs(r, None) => {
                let state = format!("does not answer (process {})", r.pid);
                let no = || "?".to_string();
                rows.push([r.id.clone(), state, no(), no(), no(), "".into()]);
                continue;
            }
            Here::Runs(_, Some(s)) => {
                let state = match (s.asks, s.working) {
                    (true, _) => "asks you",
                    (false, true) => "working",
                    (false, false) => "idle",
                };
                let window = if s.window { "open" } else { "none" };
                (state, window, s.since, &s.folder, &s.title)
            }
            Here::Kept(k, starts) => {
                let state = match (starts, k.stuck(), k.working || k.asks) {
                    (true, ..) => "starts",
                    (_, true, _) => "could not start",
                    (_, _, true) => "starts again",
                    _ => "sleeping",
                };
                if let Some(p) = k.problem.as_ref().filter(|_| state == "could not start") {
                    problems += &format!(
                        "Session {} could not start: {}\nTry again: ether chat attach {}\n",
                        k.id,
                        one_line(p),
                        k.id
                    );
                }
                (state, "none", k.since, &k.place.folder, &k.title)
            }
        };
        let title = one_line(title.as_deref().unwrap_or("(no message yet)"));
        let short = match title.chars().count() > TITLE {
            true => title.chars().take(TITLE - 1).chain(['…']).collect(),
            false => title,
        };
        rows.push([
            h.id().into(),
            state.into(),
            window.into(),
            ago(since),
            folder.clone(),
            short,
        ]);
    }
    let mut wide = [0; 6];
    for r in &rows {
        for (w, c) in wide.iter_mut().zip(r) {
            *w = c.chars().count().max(*w);
        }
    }
    let mut out = String::new();
    for r in rows {
        let mut line = String::new();
        for (c, w) in r.iter().zip(wide) {
            line += &format!("{c:<w$}  ");
        }
        out += line.trim_end();
        out.push('\n');
    }
    out + &problems
}

/// The session with this ID or this thread. None given: the first one, which
/// is the newest that runs.
fn pick(all: Vec<Here>, id: Option<&str>) -> Result<Here, String> {
    let list = table(&all);
    let Some(id) = id else {
        return all.into_iter().next().ok_or(list.trim_end().into());
    };
    let is = |h: &Here| h.id() == id || h.thread().is_some() && h.thread() == thread_id(id);
    all.into_iter().find(is).ok_or_else(|| {
        format!(
            "no session {id} runs on this computer.\n{}",
            list.trim_end()
        )
    })
}

/// `ether chat attach [id]`. A session that sleeps starts.
pub async fn attach_to(id: Option<&str>) -> Result<(), String> {
    use std::io::IsTerminal;
    if !std::io::stdin().is_terminal() {
        return Err("a window needs a terminal: standard input is not one".into());
    }
    chat_starter::ensure().await;
    let mut h = pick(here().await?, id)?;
    let until = tokio::time::Instant::now() + START;
    loop {
        let k = match h {
            Here::Runs(r, _) => return attach(&r).await,
            Here::Kept(k, _) => k,
        };
        let wake = ToHold::Wake(Wake {
            key: k.key,
            size: ether_os::console::size().unwrap_or((80, 24)),
            person: true,
        });
        match chat_holder::spawn(wake).await {
            Ok(r) => return attach(&r).await,
            // The same start, from the web app or at the sign-in.
            Err(NoStart::Runs) if tokio::time::Instant::now() < until => {
                tokio::time::sleep(LOOK).await;
                h = pick(here().await?, Some(&k.id))?;
            }
            Err(e) => return Err(format!("session {} did not start: {e}", k.id)),
        }
    }
}

/// `ether chat kill <id>`.
pub async fn kill(id: &str) -> Result<(), String> {
    let r = match pick(here().await?, Some(id))? {
        Here::Runs(r, _) => r,
        Here::Kept(k, _) => return end_kept(&k).await,
    };
    let end = async {
        let mut c = wire::ask(&r, What::Kill, (0, 0)).await?;
        loop {
            match wire::read(&mut c).await? {
                Some(Frame::End(e)) => return Ok(Some(e)),
                Some(_) => {}
                None => return Ok(None),
            }
        }
    };
    let end: std::io::Result<Option<End>> = tokio::time::timeout(KILL, end)
        .await
        .unwrap_or_else(|_| Err(std::io::ErrorKind::TimedOut.into()));
    match end {
        Ok(e) => {
            println!("Session {} ended.", r.id);
            for line in e.map(|e| e.text).unwrap_or_default() {
                println!("{line}");
            }
            Ok(())
        }
        Err(e) => Err(format!(
            "session {} did not end ({e}). Its background process is {}",
            r.id, r.pid
        )),
    }
}

/// Ends a session that has no process.
async fn end_kept(k: &Kept) -> Result<(), String> {
    let dir = kept::folder()?;
    let lock = kept::lock(&dir, &k.key).await.map_err(|e| e.to_string())?;
    let lock =
        lock.ok_or_else(|| format!("session {} starts just now: try again in a moment", k.id))?;
    lock.forget(k.file.as_deref());
    println!("Session {} ended.", k.id);
    if let Some(t) = &k.started {
        if let Err(e) = chat_starter::tell(k, None, true).await {
            println!("Ether does not know it yet, and shows it as not connected: {e}");
        }
        println!("Go on with it: ether chat --resume {}", t.thread);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn restored(out: &[&[u8]]) -> String {
        let mut m = Modes::default();
        for b in out {
            m.see(b);
        }
        let s = String::from_utf8(m.restore()).unwrap();
        s.strip_suffix(std::str::from_utf8(PLAIN).unwrap())
            .unwrap()
            .into()
    }

    #[test]
    fn it_leaves_only_a_screen_that_is_on() {
        // Twice would put the cursor back over the last lines.
        assert_eq!(restored(&[b"\x1b[?1049h hi \x1b[?1049l"]), "");
        assert_eq!(restored(&[b"hi"]), "");
        assert_eq!(restored(&[b"\x1b[>7u\x1b[?1049h hi"]), "\x1b[<u\x1b[?1049l");
        assert_eq!(restored(&[b"\x1b[?10", b"49h", b" hi"]), "\x1b[?1049l");
        assert_eq!(restored(&[b"\x1b[?1049h\x1b[?10", b"49l"]), "");
        assert_eq!(restored(&[b"\x1b[>4;2m"]), "");
    }

    #[test]
    fn the_list_is_plain_lines() {
        let r = |id: &str| Record {
            id: id.into(),
            address: String::new(),
            pid: 7,
        };
        assert!(table(&[]).starts_with("No session"));
        let s = Status {
            id: "ab12cd34".into(),
            title: Some("Fix\n the \x1b[31mlogin".into()),
            folder: "/home/ben/app".into(),
            asks: true,
            working: true,
            since: ether_data::util::now_ms() - 12 * 60_000,
            thread: Some("th_1".into()),
            ..Status::default()
        };
        let k = Kept {
            id: "cc33".into(),
            title: Some("Sleep".into()),
            ..Kept::default()
        };
        let stuck = Kept {
            id: "dd44".into(),
            working: true,
            tries: kept::TRIES,
            problem: Some("no\n node".into()),
            ..k.clone()
        };
        let all = vec![
            Here::Runs(r("ab12cd34"), Some(s)),
            Here::Runs(r("ee55ff66"), None),
            Here::Kept(Box::new(k), false),
            Here::Kept(Box::new(stuck), false),
        ];
        let t = table(&all);
        let lines: Vec<_> = t.lines().collect();
        assert_eq!(lines.len(), 7, "{t}");
        assert!(lines[3].starts_with("cc33      sleeping"), "{t}");
        assert!(lines[4].contains("could not start"), "{t}");
        assert_eq!(lines[5], "Session dd44 could not start: no node");
        assert!(lines[1].contains("asks you"), "{t}");
        assert!(lines[1].contains("12 minutes ago  /home/ben/app  Fix the [31mlogin"));
        assert!(lines[2].contains("does not answer (process 7)"));

        let id = |id| pick(all.clone(), id).map(|h| h.id().to_string());
        assert_eq!(id(None).unwrap(), "ab12cd34");
        assert_eq!(id(Some("ee55ff66")).unwrap(), "ee55ff66");
        assert_eq!(id(Some("https://e/threads/s/th_1")).unwrap(), "ab12cd34");
        assert!(id(Some("nope")).unwrap_err().contains("asks you"));
    }
}
