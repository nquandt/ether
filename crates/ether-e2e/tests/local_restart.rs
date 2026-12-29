//! `ether chat` after a crash or a restart of the computer: the session goes
//! on by itself, sleeps, or asks.
//!
//! The first tests write the record of a session themselves and run only the
//! starter, so they need neither Node nor Pi. Each start of a session fails
//! there, because its session file is not there. The others end the
//! processes of the real thing hard, as a power cut does.

use ether_api::local::LocalStarted;
use ether_client::chat_kept::{self as kept, Kept, TRIES};

use super::*;

/// How the note to the agent begins.
pub const NOTE: &str = "The computer or the program of this session restarted";

impl Machine {
    /// The JSON files in a folder of `ether chat`.
    pub fn records_in(&self, dir: &str) -> Vec<Value> {
        let files = std::fs::read_dir(self.chat_folder().join(dir));
        let files = files.into_iter().flatten().flatten().map(|f| f.path());
        files
            .filter(|f| f.extension().is_some_and(|e| e == "json"))
            .filter_map(|f| serde_json::from_slice(&std::fs::read(f).ok()?).ok())
            .collect()
    }

    pub fn pid_in(&self, file: &str) -> Option<u64> {
        let b = std::fs::read(self.chat_folder().join(file)).ok()?;
        serde_json::from_slice::<Value>(&b).ok()?["pid"].as_u64()
    }

    fn kept(&self) -> std::path::PathBuf {
        let dir = self.chat_folder().join("kept");
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// The one record.
    fn record(&self) -> Option<Kept> {
        let k = self.records_in("kept").pop()?;
        Some(serde_json::from_value(k).unwrap())
    }

    /// The record when `good` says yes to it.
    async fn recorded(&self, what: &str, good: impl Fn(Option<&Kept>) -> bool) -> Option<Kept> {
        let begun = Instant::now();
        loop {
            let k = self.record();
            if good(k.as_ref()) {
                return k;
            }
            assert!(begun.elapsed() < GUARD, "{what}: {k:#?}");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// The starter, as the sign-in to the computer starts it.
    pub fn starter(&self) -> std::process::Child {
        // No start may look for a Pi on this computer or in the network.
        let mut cmd = self.program();
        cmd.arg("chat-starter")
            .env("ETHER_CHAT_MODULES", self.home.join("no Pi"));
        cmd.stdout(std::process::Stdio::null()).spawn().unwrap()
    }

    /// The answer of a background process that goes on with the session
    /// `key`, for a person or by itself.
    fn wake(&self, key: &str) -> Value {
        let mut cmd = self.program();
        cmd.arg("chat-holder")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped());
        let mut child = cmd.spawn().unwrap();
        let ask = json!({"wake": {"key": key, "size": [80, 24], "person": false}});
        let mut to = child.stdin.take().unwrap();
        to.write_all(ask.to_string().as_bytes()).unwrap();
        drop(to);
        let out = child.wait_with_output().unwrap();
        serde_json::from_slice(&out.stdout).unwrap()
    }

    /// The background process of the one session dies, and Pi is alone.
    fn crash(&self) {
        let running = self.records_in("running");
        assert_eq!(running.len(), 1, "{running:?}");
        assert!(end_hard(running[0]["pid"].as_u64().unwrap()));
    }
}

/// A session that a crash ended, with a thread of its own: its record is on
/// the computer.
async fn crashed(w: &mut World, m: &Machine, change: impl Fn(&mut Kept)) -> String {
    let t = Terminal::on(&w.ben, m.name, &Options::default(), None).await;
    t.event(json!({"type": "session", "id": "s-1"})).await;
    t.says("user", "Hello").await;
    let v = w.ben.thread("the thread", |v| bodies(v).len() == 1).await;
    let id = v["thread"]["id"].as_str().unwrap().to_string();
    t.chat.close(true).await;
    let mut k = Kept {
        id: "ab12".into(),
        key: "s-1".into(),
        file: Some(m.home.join("no such file.jsonl")),
        url: w.ben.base.clone(),
        space: w.ben.space.clone(),
        place: Place {
            computer: m.name.into(),
            folder: m.work.to_string_lossy().into_owned(),
            ..Place::default()
        },
        started: Some(LocalStarted {
            thread: id.clone(),
            conn: v["thread"]["local"]["conn"].as_u64().unwrap(),
        }),
        title: Some("Hello".into()),
        control: true,
        ..Kept::default()
    };
    change(&mut k);
    k.write(&m.kept()).unwrap();
    id
}

/// Writes to the thread in the web app, when the computer is there for it.
async fn say(p: &mut Person, thread: &str, text: &str) {
    let path = format!("/s/{}/threads/{thread}/messages", p.space);
    let begun = Instant::now();
    loop {
        let (s, v) = p.send("POST", &path, json!({"text": text})).await;
        if s.is_success() {
            return;
        }
        assert_eq!(s, StatusCode::CONFLICT, "{v}");
        assert!(begun.elapsed() < GUARD, "{v}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// Answers the question of a session in the web app.
pub async fn answers(p: &mut Person, v: &Value, answer: &str) {
    let id = v["thread"]["id"].as_str().unwrap();
    let q = v["thread"]["local"]["question"]["id"].clone();
    let path = format!("/s/{}/local/{id}/answer", p.space);
    let body = json!({"question": q, "answer": answer});
    p.ok("POST", &path, body).await;
}

pub fn question(v: &Value) -> &str {
    v["thread"]["local"]["question"]["text"]
        .as_str()
        .unwrap_or_default()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_message_wakes_a_session_and_three_failed_starts_ask_the_person() {
    let mut w = world().await;
    let m = Machine::new(&w.ben, "one", &w.tmp.path().join("one"));
    let id = crashed(&mut w, &m, |_| ()).await;
    let mut starter = m.starter();
    let v = w
        .ben
        .thread("it sleeps", |v| v["thread"]["local"]["asleep"] == true)
        .await;
    // It is no closed one: a message can go to it.
    assert_eq!(v["thread"]["local"]["open"], true);
    assert_eq!(v["thread"]["local"]["working"], false);
    let list = m.run(&["list"]);
    assert!(
        list.contains("sleeping") && list.contains("Hello"),
        "{list}"
    );
    assert_eq!(m.record().unwrap().tries, 0, "it only sleeps");

    say(&mut w.ben, &id, "Are you there?").await;
    let v = w
        .ben
        .thread("the question", |v| question(v).contains("could not start"))
        .await;
    let k = m.record().unwrap();
    assert_eq!(k.tries, TRIES);
    let q = question(&v);
    assert!(q.contains("its session file is gone"), "{q}");
    assert!(q.contains("ether chat attach ab12"), "{q}");
    // The phone gets it in the way of each question of a session.
    let first = v["thread"]["local"]["question"]["id"].clone();
    assert_eq!(v["thread"]["local"]["asked"], first, "{v:#}");
    let list = m.run(&["list"]);
    assert!(list.contains("could not start"), "{list}");

    // The message is still there, but only the person's answer is a reason
    // to try again.
    answers(&mut w.ben, &v, "Try again").await;
    let v = w
        .ben
        .thread("the next question", |v| {
            let q = &v["thread"]["local"]["question"]["id"];
            !q.is_null() && *q != first
        })
        .await;
    assert!(question(&v).contains("could not start"));
    assert_eq!(m.record().unwrap().tries, TRIES);

    // The person ends it, and nothing of it is left.
    let out = m.run(&["kill", "ab12"]);
    assert!(out.contains(&format!("--resume {id}")), "{out}");
    let v = w
        .ben
        .thread("the end", |v| v["thread"]["local"]["open"] == false)
        .await;
    assert_eq!(question(&v), "");
    assert_eq!(m.record(), None);
    starter.kill().unwrap();
    starter.wait().unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_session_that_went_on_somewhere_else_does_not_come_back() {
    let mut w = world().await;
    let m = Machine::new(&w.ben, "one", &w.tmp.path().join("one"));
    crashed(&mut w, &m, |k| k.working = true).await;
    // The person goes on with it on another computer.
    let two = Terminal::on(&w.ben, "two", &Options::default(), None).await;
    two.event(json!({"type": "session", "id": "s-1"})).await;
    two.says("user", "Here now").await;
    let there = |v: &Value| v["thread"]["local"]["computer"] == "two";
    w.ben.thread("the other computer", there).await;

    let mut starter = m.starter();
    m.recorded("the record goes", |k| k.is_none()).await;
    let v = w.ben.thread("the thread", |_| true).await;
    assert!(there(&v));
    assert_eq!(v["thread"]["local"]["open"], true);
    assert!(v["thread"]["local"].get("asleep").is_none(), "{v:#}");
    starter.kill().unwrap();
    starter.wait().unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_start_that_cannot_reach_ether_is_no_failed_one() {
    let mut w = world().await;
    let m = Machine::new(&w.ben, "one", &w.tmp.path().join("one"));
    crashed(&mut w, &m, |k| k.working = true).await;
    let sign_in = m.home.join("config/ether/client.json");
    let away = m.home.join("away.json");

    // Not signed in.
    std::fs::rename(&sign_in, &away).unwrap();
    let mut starter = m.starter();
    let e = m.wake("s-1")["Err"]["not_now"].to_string();
    assert!(e.contains("ether login"), "{e}");
    // Ether does not answer: nobody listens there.
    let mut k = m.record().unwrap();
    let url = std::mem::replace(&mut k.url, "http://127.0.0.1:9".into());
    k.write(&m.kept()).unwrap();
    let mut file = ClientFile::default();
    file.put(Login {
        url: k.url.clone(),
        ..w.ben.login()
    });
    file.save(&sign_in).unwrap();
    let e = m.wake("s-1")["Err"]["not_now"].to_string();
    assert!(e.contains("does not answer"), "{e}");
    assert_eq!(m.record().unwrap(), k, "no start counts");

    // Somebody has the session: no second one gets it, and none counts.
    let lock = kept::lock(&m.kept(), "s-1").await.unwrap().unwrap();
    assert_eq!(m.wake("s-1")["Err"], "runs");
    k.url = url;
    k.write(&m.kept()).unwrap();
    drop(lock);
    // The starter waited, and now it starts the session by itself.
    std::fs::rename(&away, &sign_in).unwrap();
    m.recorded("the starts", |k| k.unwrap().tries == TRIES)
        .await;
    starter.kill().unwrap();
    starter.wait().unwrap();
}

/// Copies the program `from` to `to`, with the time of now, and waits until
/// it can start. Linux starts no file that a process has open to write, and
/// a program that another test starts now has a copy of our open file until
/// its own code runs.
async fn program_at(from: &std::path::Path, to: &std::path::Path) {
    std::fs::copy(from, to).unwrap();
    let file = std::fs::File::options().write(true).open(to).unwrap();
    file.set_modified(std::time::SystemTime::now()).unwrap();
    drop(file);
    let begun = Instant::now();
    loop {
        match std::process::Command::new(to).arg("--version").output() {
            Ok(_) => return,
            Err(e) if e.kind() == std::io::ErrorKind::ExecutableFileBusy => {
                assert!(begun.elapsed() < GUARD, "{e}");
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            Err(e) => panic!("{e}"),
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_sign_in_starts_one_starter_until_the_person_turns_it_off() {
    let w = world().await;
    let mut m = Machine::new(&w.ben, "one", &w.tmp.path().join("one"));
    // A program of its own, because this test updates it.
    let program = w.tmp.path().join("program");
    std::fs::create_dir_all(&program).unwrap();
    let file = std::path::Path::new(env!("CARGO_BIN_EXE_ether-e2e"));
    m.ether = program.join(file.file_name().unwrap());
    program_at(file, &m.ether).await;
    let registered = m.startup().join("registered");

    let out = m.run(&["startup"]);
    assert!(out.starts_with("Not set up yet"), "{out}");
    assert!(out.contains("It does not run now"), "{out}");
    let out = m.run(&["startup", "on"]);
    assert!(out.starts_with("On:"), "{out}");
    let at = std::fs::read_to_string(&registered).unwrap();
    assert_eq!(std::path::Path::new(&at), m.ether);
    let pid = async |not: Option<u64>| {
        let begun = Instant::now();
        loop {
            let now = m.pid_in("starter.json");
            if now.is_some() && now != not {
                return now;
            }
            assert!(begun.elapsed() < GUARD, "no starter");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    let first = pid(None).await;
    assert!(m.run(&["startup"]).contains("It runs now"));
    // A second one ends at once.
    assert!(m.starter().wait().unwrap().success());
    assert_eq!(m.pid_in("starter.json"), first);

    // An update of the program: the new one takes over.
    let old = program.join("ether.old");
    let new = program.join("ether.new");
    program_at(file, &new).await;
    std::fs::rename(&m.ether, &old).unwrap();
    std::fs::rename(&new, &m.ether).unwrap();
    pid(first).await;

    let out = m.run(&["startup", "off"]);
    assert!(out.starts_with("Off:"), "{out}");
    assert!(!registered.exists());
    assert!(m.run(&["startup"]).starts_with("Off:"));
}

// ---- With the real Pi ----

#[tokio::test(flavor = "multi_thread")]
async fn work_goes_on_by_itself_after_a_crash() {
    if !with_pi() {
        return;
    }
    let mut w = world().await;
    let m = Machine::new(&w.ben, "one", &w.tmp.path().join("one"));
    let mut tui = m.chat(&[]);
    // The first `ether chat` sets it up and says so.
    tui.see("the thread starts with your first message").await;
    assert!(m.startup().join("registered").exists());
    tui.write("WAIT").await;
    let begun = Instant::now();
    while w.asked.lock().unwrap().is_empty() {
        assert!(begun.elapsed() < GUARD, "no model call");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    w.ben
        .thread("the work", |v| v["thread"]["local"]["working"] == true)
        .await;
    m.crash();
    assert!(!tui.end("of this session is gone").await);

    let v = w
        .ben
        .thread("the work goes on", |v| {
            bodies(v)
                .last()
                .is_some_and(|b| b.1.starts_with(&format!("I read: {NOTE}")))
                && v["thread"]["local"]["working"] == false
        })
        .await;
    assert_eq!(bodies(&v).len(), 2, "the note is no message of the person");
    let asked = w.asked.lock().unwrap().last().unwrap().to_string();
    assert!(asked.contains("before you repeat a command"), "{asked}");
    m.listed(&["idle", "none", "WAIT"]).await;
    // It works, so the start does not count any more.
    m.recorded("a good start", |k| k.unwrap().tries == 0).await;

    // The computer goes down with SIGTERM: that is no end by the person.
    if std::env::consts::OS != "windows" {
        let pid = m.records_in("running")[0]["pid"].to_string();
        let mut kill = std::process::Command::new("kill");
        assert!(kill.args(["-s", "TERM", &pid]).status().unwrap().success());
        m.listed(&["sleeping"]).await;
        m.recorded("the record", |k| k.is_some_and(|k| !k.working))
            .await;
    }

    // The person's own end is one.
    let mut tui = m.chat(&["attach"]);
    tui.see("I read: The computer").await;
    tui.leave().await;
    assert_eq!(m.record(), None);
    assert!(m.run(&["list"]).starts_with("No session"));
}

#[tokio::test(flavor = "multi_thread")]
async fn work_that_ends_the_process_each_time_does_not_start_for_ever() {
    if !with_pi() {
        return;
    }
    let mut w = world().await;
    let m = Machine::new(&w.ben, "one", &w.tmp.path().join("one"));
    let mut tui = m.chat(&[]);
    tui.see("the thread starts with your first message").await;
    tui.write("STUCK").await;
    for n in 0..=TRIES {
        let begun = Instant::now();
        while w.asked.lock().unwrap().len() <= n as usize {
            assert!(begun.elapsed() < GUARD, "no model call {n}");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        m.recorded("the work", |k| k.is_some_and(|k| k.working && k.tries == n))
            .await;
        m.crash();
    }
    assert!(!tui.end("of this session is gone").await);
    w.ben
        .thread("the question", |v| {
            question(v).contains("could not start again")
        })
        .await;
    assert_eq!(w.asked.lock().unwrap().len(), TRIES as usize + 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_open_question_is_asked_again() {
    if !with_pi() {
        return;
    }
    let mut w = world().await;
    let m = Machine::new(&w.ben, "one", &w.tmp.path().join("one"));
    let file = m.work.join("out.txt");
    let mut tui = m.chat(&[]);
    tui.see("the thread starts with your first message").await;
    tui.write("RUN echo once >> out.txt").await;
    let v = w
        .ben
        .thread("the question", |v| question(v).contains("run a command"))
        .await;
    let first = v["thread"]["local"]["question"]["id"].clone();
    m.crash();
    assert!(!tui.end("of this session is gone").await);

    let v = w
        .ben
        .thread("the question again", |v| {
            question(v).contains("run a command") && v["thread"]["local"]["question"]["id"] != first
        })
        .await;
    assert!(!file.exists(), "a restart is no yes");
    answers(&mut w.ben, &v, "Yes").await;
    w.ben
        .thread("the end", |v| v["thread"]["local"]["working"] == false)
        .await;
    let text = std::fs::read_to_string(&file).unwrap();
    assert_eq!(text.lines().count(), 1, "{text}");
}

#[tokio::test(flavor = "multi_thread")]
async fn auto_mode_comes_back_with_a_yes_of_the_person() {
    if !with_pi() {
        return;
    }
    let mut w = world().await;
    let m = Machine::new(&w.ben, "one", &w.tmp.path().join("one"));
    let file = m.work.join("out.txt");
    let lines = || {
        let text = std::fs::read_to_string(&file).unwrap_or_default();
        text.lines().count()
    };
    let mut tui = m.chat(&["--auto"]);
    tui.see("the thread starts with your first message").await;
    tui.write("RUN echo more >> out.txt").await;
    let idle = |v: &Value, n: usize| {
        v["thread"]["local"]["working"] == false
            && bodies(v).iter().filter(|b| b.0 == "agent").count() == n
    };
    // A message of only a tool call is one too.
    let v = w.ben.thread("the command", |v| idle(v, 2)).await;
    assert_eq!(lines(), 1);
    let id = v["thread"]["id"].as_str().unwrap().to_string();
    let calls = w.asked.lock().unwrap().len();
    tui.write("WAIT").await;
    let begun = Instant::now();
    while w.asked.lock().unwrap().len() == calls {
        assert!(begun.elapsed() < GUARD, "no model call");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    m.recorded("the work", |k| k.unwrap().working).await;
    assert!(m.record().unwrap().auto);
    m.crash();
    assert!(!tui.end("of this session is gone").await);

    // The agent repeats its command. This time it asks.
    let v = w
        .ben
        .thread("the question", |v| question(v).contains("run a command"))
        .await;
    let q = question(&v);
    assert!(q.contains("turns auto mode on again"), "{q}");
    let options = &v["thread"]["local"]["question"]["options"];
    assert_eq!(*options, json!(["Yes", "No"]));
    assert_eq!(lines(), 1);
    answers(&mut w.ben, &v, "Yes").await;
    w.ben.thread("the command again", |v| idle(v, 4)).await;
    assert_eq!(lines(), 2);
    // From here on it is in auto mode.
    say(&mut w.ben, &id, "RUN echo last >> out.txt").await;
    w.ben.thread("no question", |v| idle(v, 6)).await;
    assert_eq!(lines(), 3);
    assert!(m.record().unwrap().auto);
}

#[tokio::test(flavor = "multi_thread")]
async fn one_pi_runs_when_all_want_the_session_at_once() {
    if !with_pi() {
        return;
    }
    let mut w = world().await;
    let m = Machine::new(&w.ben, "one", &w.tmp.path().join("one"));
    let mut tui = m.chat(&[]);
    tui.see("the thread starts with your first message").await;
    tui.write("Hello").await;
    let v = w
        .ben
        .thread("the answer", |v| {
            bodies(v).len() == 2 && v["thread"]["local"]["working"] == false
        })
        .await;
    let id = v["thread"]["id"].as_str().unwrap().to_string();
    m.recorded("an idle one", |k| k.is_some_and(|k| !k.working))
        .await;
    m.crash();
    assert!(!tui.end("of this session is gone").await);
    m.listed(&["sleeping", "Hello"]).await;
    // The computer is there for the thread, then all come at once.
    w.ben
        .thread("it sleeps", |v| v["thread"]["local"]["asleep"] == true)
        .await;
    say(&mut w.ben, &id, "From the phone").await;
    let mut resumed = m.chat(&["--resume", &id]);
    let mut attached = m.chat(&["attach"]);
    // One of them has the window in the end, and the message came once.
    let v = w
        .ben
        .thread("the answer to the message", |v| {
            bodies(v).last().unwrap().1 == "I read: From the phone"
                && v["thread"]["local"]["working"] == false
        })
        .await;
    assert_eq!(bodies(&v).len(), 4, "{v:#}");
    let begun = Instant::now();
    loop {
        let texts = [&resumed, &attached].map(|t| t.screen.lock().unwrap().screen().contents());
        let taken = texts.iter().filter(|t| t.contains("Another window"));
        let open = texts.iter().filter(|t| t.contains("I read: From"));
        if taken.count() == 1 && open.count() >= 1 {
            break;
        }
        for t in [&mut resumed, &mut attached] {
            if t.asks.try_recv().is_ok() {
                t.press("\x1b[1;1R");
            }
        }
        assert!(begun.elapsed() < GUARD, "{texts:#?}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(m.records_in("running").len(), 1);
    assert_eq!(w.asked.lock().unwrap().len(), 2, "one agent asked");
}

/// `ether update` puts a new program in place while the starter runs from the
/// old one. Then the starter is the new program, and it has the sessions.
#[tokio::test(flavor = "multi_thread")]
async fn an_update_starts_the_starter_again() {
    let mut w = world().await;
    let mut m = Machine::new(&w.ben, "one", &w.tmp.path().join("one"));
    // The update takes the program by its released name from its own folder,
    // and the program of these tests has another name.
    let new = w.tmp.path().join("new");
    std::fs::create_dir_all(&new).unwrap();
    let new = new.join(ether_install::update::exe_name());
    program_at(&m.ether, &new).await;
    let bin = m.home.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    m.ether = bin.join(ether_install::update::exe_name());
    program_at(&new, &m.ether).await;
    crashed(&mut w, &m, |_| ()).await;
    let mut old = m.starter();
    let asleep = |v: &Value| v["thread"]["local"]["asleep"] == true;
    w.ben.thread("it sleeps", asleep).await;
    // The thread sleeps since the crash: that is no sign of the starter.
    let begun = Instant::now();
    while m.pid_in("starter.json").is_none() {
        assert!(begun.elapsed() < GUARD, "no starter");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let first = m.pid_in("starter.json");

    let program = std::mem::replace(&mut m.ether, new);
    let mut cmd = m.program();
    cmd.args(["update", "--from", "http://e.test", "--into"])
        .arg(&bin);
    let out = tokio::task::spawn_blocking(move || cmd.output().unwrap());
    let out = out.await.unwrap();
    assert!(out.status.success(), "{out:?}");
    let begun = Instant::now();
    let ended = loop {
        if let Some(s) = old.try_wait().unwrap() {
            break s;
        }
        if begun.elapsed() > GUARD {
            old.kill().unwrap();
            panic!("the old starter goes on");
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    assert!(ended.success(), "it ends by itself");
    while m.pid_in("starter.json").is_none_or(|p| Some(p) == first) {
        assert!(begun.elapsed() < GUARD, "no new starter");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(program.is_file());
}
