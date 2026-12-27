//! `ether chat web`: whether the person can start a local session on this
//! computer from the web app. The node's side is [`crate::computers`]. See
//! `docs/design/local-sessions.md`.
//!
//! - It is off until the person turns it on here, with a list of folders. The
//!   list is a private file of this person on this computer. No request from
//!   outside can change it.
//! - The starter ([`crate::chat_starter`]) tells Ether of the folders and
//!   takes the starts. It does not trust Ether: it looks at the file again
//!   before each start.
//! - The session runs as any other one ([`crate::chat_holder`]). It never
//!   starts with `--auto`.

use std::collections::HashSet;
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::time::Duration;

use reqwest::Method;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::time::Instant;

use crate::app::random_hex;
use crate::chat::{self, NoStart};
use crate::chat_holder::{FromWeb, ToHold, spawn_with};
use crate::chat_kept as kept;
use crate::chat_wire::{self as wire, Frame, What};
use crate::client::{Api, ClientError, Login, host_name};
use crate::computers::{ComputerHere, MAX_FOLDERS, Waits, WebStartFailed, WebStartWhat, is_id};
use crate::local_session::VOID;
use crate::{chat_starter, chat_startup};

/// How often the starter looks whether the person changed the list.
const LOOK: Duration = Duration::from_secs(1);
/// The pauses while Ether does not answer go from the first to the second.
const PAUSE: (Duration, Duration) = (Duration::from_secs(1), Duration::from_secs(30));
/// The pause when Ether says no: it can be an older version.
const REFUSED: Duration = Duration::from_secs(60);
/// How long a session may take to its thread.
const THREAD: Duration = Duration::from_secs(120);
/// How long the starter and a request may take in a command.
const ANSWER: Duration = Duration::from_secs(5);

/// What the person permits on this computer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Web {
    /// The ID of this computer in the list of the web app.
    id: String,
    /// The computer: some computers share the folder of a person.
    host: String,
    name: String,
    /// The sign-in: another one gets nothing.
    url: String,
    person: String,
    /// Real paths. The person picks one of them, not a folder in it.
    folders: Vec<String>,
    /// The programs that the person's terminal finds.
    path: Option<String>,
}

fn file(dir: &Path) -> PathBuf {
    dir.join("web.json")
}

fn read(dir: &Path) -> Option<Web> {
    let w: Web = serde_json::from_slice(&std::fs::read(file(dir)).ok()?).ok()?;
    (w.host == kept::here()).then_some(w)
}

fn folder() -> Result<PathBuf, String> {
    let dir = chat::folder().ok_or("this user has no data folder")?;
    ether_os::files::make_private_dir(&dir).map_err(|e| e.to_string())?;
    Ok(dir)
}

/// Whether the person turned it on.
pub fn is_on() -> bool {
    chat::folder().is_some_and(|d| read(&d).is_some())
}

/// `ether uninstall`: the next `ether chat` does not bring it back.
pub fn uninstall() {
    if let Some(dir) = chat::folder() {
        let _ = std::fs::remove_file(file(&dir));
    }
}

impl Web {
    fn api(&self) -> Result<Api, NoStart> {
        chat::api_at(&self.url, &self.person, &self.name)
    }

    /// Takes this computer from the list in the web app.
    async fn remove(&self) -> Result<(), NoStart> {
        let api = self.api()?;
        let path = format!("{}/computers/{}", space_of(&api).await?, self.id);
        let gone = api.json::<Value, _>(Method::DELETE, &path, None::<&()>);
        gone.await?;
        Ok(())
    }

    fn permits(&self, folder: &str) -> bool {
        // The real path again: a link can be in its place now.
        self.folders.iter().any(|f| f == folder)
            && ether_os::files::real_dir(Path::new(folder)).is_ok_and(|r| r == Path::new(folder))
    }
}

async fn space_of(api: &Api) -> Result<String, ClientError> {
    Ok(format!("/s/{}", api.me().await?.person.space))
}

// ---- The commands ----

/// `ether chat web`.
pub fn show() -> Result<(), String> {
    let Some(w) = read(&folder()?) else {
        println!(
            "Off: nobody can start a session on this computer from the web app. Turn it on for some folders: ether chat web on <folder>..."
        );
        return Ok(());
    };
    println!(
        "On: you can start a session on this computer in the web app of {}, in these folders:",
        w.url
    );
    for f in &w.folders {
        println!("  {f}");
    }
    println!(
        "Only you can do that. The agent asks before commands and before changes outside the folder. Turn it off: ether chat web off"
    );
    if !chat_starter::runs() {
        println!(
            "Caution: the background process that does it does not run now. `ether chat web on` or `ether chat` in a terminal starts it."
        );
    }
    if !chat_startup::is_on() {
        println!(
            "Caution: after a restart of this computer it waits for the next `ether chat` in a terminal, because `ether chat startup` is off. To change that: ether chat startup on"
        );
    }
    Ok(())
}

/// `ether chat web on <folder>...`: adds the folders to the list.
pub async fn on(login: &Login, folders: &[PathBuf]) -> Result<(), String> {
    let dir = folder()?;
    let mut w = read(&dir).unwrap_or_else(|| Web {
        id: random_hex(12),
        host: kept::here(),
        name: Some(host_name())
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| "Computer".into()),
        url: login.url.clone(),
        person: login.person_id.clone(),
        folders: Vec::new(),
        path: None,
    });
    if (&w.url, &w.person) != (&login.url, &login.person_id) {
        return Err(format!(
            "it is on for another sign-in ({}). Turn that off first: ether chat web off",
            w.url
        ));
    }
    for f in folders {
        let real = ether_os::files::real_dir(f);
        let real = real.map_err(|e| format!("{}: {e}", f.display()))?;
        let real = real.to_str().ok_or("a folder has a name that is no text")?;
        if !w.folders.iter().any(|f| f == real) {
            w.folders.push(real.into());
        }
    }
    if w.folders.len() > MAX_FOLDERS {
        return Err(format!("at most {MAX_FOLDERS} folders"));
    }
    w.path = std::env::var("PATH").ok();
    let text = serde_json::to_vec(&w).map_err(|e| e.to_string())?;
    ether_os::files::replace_private(&file(&dir), &text).map_err(|e| e.to_string())?;
    chat_starter::at_first_use().await;
    let up = async {
        while !chat_starter::runs() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    let _ = tokio::time::timeout(ANSWER, up).await;
    show()
}

/// `ether chat web off`.
pub async fn off() -> Result<(), String> {
    let dir = folder()?;
    let old = read(&dir);
    match std::fs::remove_file(file(&dir)) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.to_string()),
        _ => {}
    }
    println!("Off: nobody can start a session on this computer from the web app.");
    if let Some(w) = old
        && !matches!(
            tokio::time::timeout(ANSWER, w.remove()).await,
            Ok(Ok(())) | Ok(Err(NoStart::Gone))
        )
    {
        println!("Ether does not answer now, so the web app can show it as not connected.");
    }
    Ok(())
}

// ---- For the starter ----

/// Offers this computer to its person while they have it turned on.
pub async fn offer() {
    let Some(dir) = chat::folder() else { return };
    // The starts that this process took in hand.
    let mut had = HashSet::new();
    let mut pause = PAUSE.0;
    loop {
        let Some(w) = read(&dir) else {
            tokio::time::sleep(LOOK).await;
            continue;
        };
        let work = async {
            let again = match listen(&w, &mut had).await {
                Ok(()) => {
                    pause = PAUSE.0;
                    pause
                }
                Err(NoStart::NotNow(_)) => {
                    let now = pause;
                    pause = (pause * 2).min(PAUSE.1);
                    now
                }
                Err(_) => REFUSED,
            };
            tokio::time::sleep(again).await;
        };
        let changed = async {
            while read(&dir).as_ref() == Some(&w) {
                tokio::time::sleep(LOOK).await;
            }
        };
        tokio::select! {
            () = work => {}
            () = changed => {
                pause = PAUSE.0;
                if read(&dir).is_none_or(|n| n.id != w.id) {
                    let _ = tokio::time::timeout(ANSWER, w.remove()).await;
                }
            }
        }
    }
}

/// One request that keeps this computer in the list, until it ends.
async fn listen(w: &Web, had: &mut HashSet<String>) -> Result<(), NoStart> {
    let api = w.api()?;
    let base = format!("{}/computers/{}", space_of(&api).await?, w.id);
    let here = ComputerHere {
        name: w.name.clone(),
        folders: w.folders.clone(),
    };
    let req = api.request(Method::POST, &format!("{base}/orders"), None);
    let lines = chat::each_line(&api, req.json(&here), |s: Waits| {
        if is_id(&s.start) && had.insert(s.start.clone()) {
            let path = format!("{base}/starts/{}", s.start);
            tokio::spawn(one(w.clone(), path, s.start));
        }
        ControlFlow::Continue(())
    });
    match lines.await {
        // An older version of Ether.
        Err(e @ ClientError::Other(_)) => Err(NoStart::Failed(e.to_string())),
        r => Ok(r?),
    }
}

/// Takes one start and does it. The web app hears why it did not work.
async fn one(w: Web, path: String, id: String) {
    let Ok(api) = w.api() else { return };
    let Some(what) = take(&api, &path).await else {
        return;
    };
    let Err(why) = start(&w, &id, what).await else {
        return;
    };
    let body = WebStartFailed {
        problem: why.to_string(),
    };
    let path = format!("{path}/failed");
    let until = Instant::now() + VOID;
    while Instant::now() < until {
        let said = api.json::<Value, _>(Method::POST, &path, Some(&body));
        match said.await.map_err(NoStart::from) {
            Err(NoStart::NotNow(_)) => tokio::time::sleep(PAUSE.0).await,
            _ => return,
        }
    }
}

/// None: it is void, or Ether did not answer until it was.
async fn take(api: &Api, path: &str) -> Option<WebStartWhat> {
    let path = format!("{path}/take");
    let until = Instant::now() + VOID;
    while Instant::now() < until {
        let got = api.json::<WebStartWhat, _>(Method::POST, &path, None::<&()>);
        match got.await.map_err(NoStart::from) {
            Ok(what) => return Some(what),
            Err(NoStart::NotNow(_)) => tokio::time::sleep(PAUSE.0).await,
            Err(_) => return None,
        }
    }
    None
}

async fn start(w: &Web, id: &str, what: WebStartWhat) -> Result<(), NoStart> {
    // The list of now: the person can have changed it a moment ago.
    let now = chat::folder().and_then(|d| read(&d));
    let now = now.filter(|n| n.id == w.id && n.permits(&what.folder));
    let Some(now) = now else {
        return Err(NoStart::Failed(format!(
            "{} does not permit a start in {}. The list is there: ether chat web",
            w.name, what.folder
        )));
    };
    let order = ToHold::Web(FromWeb {
        id: id.into(),
        url: now.url,
        person: now.person,
        computer: now.name,
        what,
    });
    let at = match spawn_with(order, now.path.as_deref()).await {
        // A starter before this one did it.
        Err(NoStart::Runs) => return Ok(()),
        r => r?,
    };
    // An agent that ends before its thread leaves nothing in the web app.
    let until = Instant::now() + THREAD;
    while Instant::now() < until {
        let status = async {
            let mut c = wire::ask(&at, What::Status, (0, 0)).await.ok()?;
            match wire::read(&mut c).await {
                Ok(Some(Frame::Status(s))) => Some(s),
                _ => None,
            }
        };
        match status.await {
            Some(s) if s.thread.is_some() => return Ok(()),
            Some(_) => tokio::time::sleep(LOOK).await,
            // With a record it goes on by itself.
            None if kept::read(&kept::folder()?, id).is_some() => return Ok(()),
            None => break,
        }
    }
    Err(NoStart::Failed(format!(
        "the agent on {} ended, or did not begin. Try `ether chat` in a terminal there",
        w.name
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_folder_of_the_list_is_permitted() {
        let tmp = tempfile::tempdir().unwrap();
        let shop = tmp.path().join("shop");
        std::fs::create_dir_all(shop.join("src")).unwrap();
        let text = |p: &Path| p.to_str().unwrap().to_string();
        let shop = ether_os::files::real_dir(&shop).unwrap();
        let gone = shop.parent().unwrap().join("gone");
        let w = Web {
            id: "c1".into(),
            host: kept::here(),
            name: "STUDIO".into(),
            url: "https://ether.example.com".into(),
            person: "p1".into(),
            folders: vec![text(&shop), text(&gone)],
            path: None,
        };
        assert!(w.permits(&text(&shop)));
        for no in [
            shop.join("src"),
            shop.join("src").join(".."),
            shop.parent().unwrap().into(),
            gone,
        ] {
            assert!(!w.permits(&text(&no)), "{}", no.display());
        }

        // One of another computer counts for nothing.
        let dir = tmp.path();
        let write = |w: &Web| std::fs::write(file(dir), serde_json::to_vec(w).unwrap()).unwrap();
        write(&w);
        assert_eq!(read(dir), Some(w.clone()));
        write(&Web {
            host: "elsewhere".into(),
            ..w
        });
        assert_eq!(read(dir), None);
    }
}
