//! `ether chat startup`: whether the starter ([`crate::chat_starter`]) comes
//! at the person's sign-in to this computer. It is on from the first
//! `ether chat` in a terminal, until the person turns it off. What each OS
//! needs for it is in [`crate::install::startup`]: no admin rights.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::install::{self, Env};
use crate::{chat, chat_starter, chat_web};

/// Tests: a folder that stands for the sign-in of the computer.
const FAKE: &str = "ETHER_CHAT_STARTUP";

/// What the person chose, and what is registered.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
struct State {
    on: bool,
    /// The program that starts at the sign-in.
    exe: PathBuf,
    /// The version that registered it: a new one does it again, so that a
    /// change of how it is done comes to each computer.
    version: String,
    /// Why it could not be registered.
    problem: Option<String>,
}

fn file() -> Result<PathBuf, String> {
    let dir = chat::folder().ok_or("this user has no data folder")?;
    ether_os::files::make_private_dir(&dir).map_err(|e| e.to_string())?;
    Ok(dir.join("startup.json"))
}

fn read(file: &Path) -> Option<State> {
    serde_json::from_slice(&std::fs::read(file).ok()?).ok()
}

fn write(file: &Path, s: &State) -> Result<(), String> {
    let text = serde_json::to_vec(s).map_err(|e| e.to_string())?;
    ether_os::files::replace_private(file, &text).map_err(|e| e.to_string())
}

impl State {
    fn new(on: bool, exe: PathBuf, problem: Option<String>) -> State {
        State {
            on,
            exe,
            version: env!("CARGO_PKG_VERSION").into(),
            problem,
        }
    }
}

fn exe() -> Result<PathBuf, String> {
    std::env::current_exe().map_err(|e| e.to_string())
}

/// Registers the starter at the sign-in, or removes that.
async fn register(on: bool) -> Result<(), String> {
    if let Some(fake) = std::env::var_os(FAKE) {
        let at = Path::new(&fake).join("registered");
        let done = match on {
            true => std::fs::write(at, exe()?.to_string_lossy().as_bytes()),
            false => match std::fs::remove_file(at) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                r => r,
            },
        };
        return done.map_err(|e| e.to_string());
    }
    let env = Env::current().map_err(|e| e.to_string())?;
    let plan = match on {
        true => install::startup::register(&env)?,
        false => install::startup::unregister(&env),
    };
    let done = install::apply::apply_quietly(&plan).await;
    done.map_err(|e| e.to_string())
}

/// `ether chat` in a terminal: registers the starter once, and again when
/// the program is at another place.
pub async fn at_first_use() {
    let Ok(file) = file() else { return };
    let (old, Ok(exe)) = (read(&file), exe()) else {
        return;
    };
    let done = |s: &State| s.exe == exe && s.version == env!("CARGO_PKG_VERSION");
    if old.as_ref().is_some_and(|s| !s.on || done(s)) {
        return;
    }
    let problem = register(true).await.err();
    match (&problem, &old) {
        (None, None) => println!(
            "After a restart of this computer your sessions go on by themselves. To turn that off: ether chat startup off"
        ),
        (None, Some(_)) => {}
        (Some(e), _) => println!(
            "Caution: after a restart of this computer your sessions wait for the next `ether chat`: {e}"
        ),
    }
    let _ = write(&file, &State::new(true, exe, problem));
}

/// `ether chat startup on` and `off`.
pub async fn turn(on: bool) -> Result<(), String> {
    let file = file()?;
    register(on).await?;
    write(&file, &State::new(on, exe()?, None))?;
    if on {
        chat_starter::ensure().await;
    } else if chat_web::is_on() {
        println!(
            "Caution: after a restart of this computer you can also not start a session from the web app, until the next `ether chat`."
        );
    }
    show()
}

/// Whether the starter comes at the next sign-in.
pub fn is_on() -> bool {
    let s = file().ok().and_then(|f| read(&f));
    s.is_some_and(|s| s.on && s.problem.is_none())
}

/// `ether chat startup`.
pub fn show() -> Result<(), String> {
    let s = read(&file()?);
    let line = match &s {
        Some(State { on: false, .. }) => {
            "Off: after a restart of this computer your sessions wait for the next `ether chat`. Turn it on: ether chat startup on"
        }
        Some(State {
            problem: Some(_), ..
        }) => {
            "On, but it could not be registered: your sessions wait for the next `ether chat`. Try again: ether chat startup on"
        }
        Some(_) => {
            "On: after a restart of this computer your sessions go on by themselves when you sign in. Turn it off: ether chat startup off"
        }
        None => "Not set up yet: the first `ether chat` in a terminal turns it on.",
    };
    println!("{line}");
    if let Some(e) = s.and_then(|s| s.problem) {
        println!("The problem: {e}");
    }
    let runs = match chat_starter::runs() {
        true => "It runs now.",
        false => "It does not run now.",
    };
    println!("{runs}");
    Ok(())
}

/// `ether uninstall` removes the registration itself. The next `ether chat`
/// may set it up again.
pub async fn uninstall() {
    chat_starter::stop().await;
    chat_web::uninstall();
    if let Some(dir) = chat::folder() {
        let _ = std::fs::remove_file(dir.join("startup.json"));
    }
}
