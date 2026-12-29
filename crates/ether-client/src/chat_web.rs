//! `ether chat web`: whether the person can start a local session on this
//! computer from the web app. The node's side is [`ether_api::computers`]. See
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

use crate::chat::{self, NoStart};
use crate::chat_holder::{FromWeb, ToHold, spawn_with};
use crate::chat_kept as kept;
use crate::chat_wire::{self as wire, Frame, What};
use crate::client::{Api, ClientError, Login, host_name};
use crate::program::Program;
use crate::{chat_node, chat_starter, chat_startup};
use ether_api::computers::{
    Below, ComputerHere, MAX_FOLDERS, MAX_FOUND, Waits, WebStartFailed, WebStartWhat, is_id,
};
use ether_api::local::{MAX_LABEL, VOID};
use ether_data::util::random_hex;

/// How often the starter looks whether the person changed the list.
const LOOK: Duration = Duration::from_secs(1);
/// How often the starter looks for new folders below the permitted ones.
const FIND: Duration = Duration::from_secs(30);
/// The most entries of one folder that it looks at.
const ENTRIES: usize = 5000;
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
    /// Real paths. The person picks a folder below one of them.
    #[serde(default)]
    below: Vec<String>,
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

    /// The real path of `folder`, if a start is permitted there now.
    fn permits(&self, folder: &str) -> Option<String> {
        // The real path again: a link can be in its place now.
        let is_real =
            |f: &str| ether_os::files::real_dir(Path::new(f)).is_ok_and(|r| r == Path::new(f));
        if self.folders.iter().any(|f| f == folder) {
            return is_real(folder).then(|| folder.into());
        }
        let path = from_home(Path::new(folder));
        // The text comes from outside. A path that does not even look right
        // is not opened: it can be a share of another computer.
        let root = self.below.iter().find(|r| looks_below(&path, r))?;
        if !is_real(root) {
            return None;
        }
        let real = ether_os::files::real_dir(&path).ok()?;
        let rest = real.strip_prefix(root).ok()?;
        let mut at = PathBuf::from(root);
        for part in rest {
            at.push(part);
            if ether_os::files::is_hidden(&at) {
                return None;
            }
        }
        // Not the folder itself.
        (at != Path::new(root)).then(|| real.to_str().map(String::from))?
    }

    /// The folders that the person can pick below the permitted ones, the
    /// near ones first. It looks two folders deep, for `repos/shop` and
    /// `repos/team/shop`, but not into a Git repository.
    fn find(&self) -> Vec<Below> {
        let mut left = MAX_FOUND;
        let mut out = Vec::new();
        for root in &self.below {
            let mut found: Vec<PathBuf> = folders_in(Path::new(root));
            let deeper: Vec<_> = found
                .iter()
                .take(left)
                .filter(|d| !d.join(".git").exists())
                .flat_map(|d| folders_in(d))
                .take(left)
                .collect();
            found.extend(deeper);
            let found: Vec<_> = found
                .iter()
                .filter_map(|f| f.to_str())
                .filter(|f| f.chars().count() <= MAX_LABEL)
                .take(left)
                .map(String::from)
                .collect();
            left -= found.len();
            out.push(Below {
                folder: root.clone(),
                found,
            });
        }
        out
    }
}

/// The folders in `dir` by their names, without links and hidden ones.
fn folders_in(dir: &Path) -> Vec<PathBuf> {
    let all = std::fs::read_dir(dir).into_iter().flatten().flatten();
    let mut out: Vec<_> = all
        .take(ENTRIES)
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter(|e| e.file_name() != "node_modules")
        .map(|e| e.path())
        .filter(|p| !ether_os::files::is_hidden(p))
        .collect();
    out.sort_by_key(|p| p.to_string_lossy().to_lowercase());
    out
}

/// Windows gives a program `~` as it is.
fn from_home(path: &Path) -> PathBuf {
    let home = || ether_os::files::real_dir(&ether_os::folders::home()?).ok();
    match path.strip_prefix("~") {
        Ok(rest) => home().map_or(path.into(), |h| h.join(rest)),
        Err(_) => path.into(),
    }
}

/// Whether the text of `path` is one below `root`, in any case of letters.
/// This is no proof: a link in it can go somewhere else.
fn looks_below(path: &Path, root: &str) -> bool {
    use std::path::Component::ParentDir;
    let low = |p: &Path| PathBuf::from(p.to_string_lossy().to_lowercase());
    low(path).starts_with(low(Path::new(root))) && !path.components().any(|c| c == ParentDir)
}

async fn space_of(api: &Api) -> Result<String, ClientError> {
    Ok(format!("/s/{}", api.me().await?.person.space))
}

// ---- The commands ----

/// `ether chat web`.
pub fn show() -> Result<(), String> {
    let Some(w) = read(&folder()?) else {
        println!(
            "Off: nobody can start a session on this computer from the web app. Turn it on for some folders: ether chat web on <folder>... Or for each folder below one: ether chat web on --below <folder>"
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
    for f in &w.below {
        println!("  each folder below {f}, but not the hidden ones");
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

/// `ether chat web on <folder>... --below <folder>`: adds the folders to the
/// lists.
pub async fn on(
    login: &Login,
    folders: &[PathBuf],
    below: &[PathBuf],
    program: &Program,
) -> Result<(), String> {
    let dir = folder()?;
    // Now, and not when they are away from this computer.
    if let Some(data) = chat::folder() {
        chat_node::find(&from_home(Path::new("~")), &data, false).await?;
    }
    let mut w = read(&dir).unwrap_or_else(|| Web {
        id: random_hex(12),
        host: kept::here(),
        name: Some(host_name())
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| "Computer".into()),
        url: login.url.clone(),
        person: login.person_id.clone(),
        folders: Vec::new(),
        below: Vec::new(),
        path: None,
    });
    if (&w.url, &w.person) != (&login.url, &login.person_id) {
        return Err(format!(
            "it is on for another sign-in ({}). Turn that off first: ether chat web off",
            w.url
        ));
    }
    let real = |f: &PathBuf| {
        let real = ether_os::files::real_dir(&from_home(f));
        let real = real.map_err(|e| format!("{}: {e}", f.display()))?;
        let text = real.to_str().ok_or("a folder has a name that is no text")?;
        Ok::<String, String>(text.into())
    };
    for f in folders {
        let f = real(f)?;
        if !w.folders.contains(&f) {
            w.folders.push(f);
        }
    }
    let home = from_home(Path::new("~"));
    for f in below {
        let f = real(f)?;
        if home != Path::new(&f) && home.starts_with(&f) {
            return Err(format!(
                "{f} has your home folder and more in it. Choose a folder with your projects, for example ~/repos"
            ));
        }
        if home == Path::new(&f) {
            println!(
                "Caution: this is your whole home folder. Someone who gets into your Ether in a browser can start an agent in each folder of it. A folder with only your projects is safer, for example ~/repos"
            );
        }
        if !w.below.contains(&f) {
            w.below.push(f);
        }
    }
    if w.folders.len() + w.below.len() > MAX_FOLDERS {
        return Err(format!("at most {MAX_FOLDERS} folders"));
    }
    w.path = std::env::var("PATH").ok();
    let text = serde_json::to_vec(&w).map_err(|e| e.to_string())?;
    ether_os::files::replace_private(&file(&dir), &text).map_err(|e| e.to_string())?;
    chat_starter::at_first_use(program).await;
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
        let find = || {
            let w = w.clone();
            async { tokio::task::spawn_blocking(move || w.find()).await }
        };
        let below = find().await.unwrap_or_default();
        let new_folder = async {
            loop {
                tokio::time::sleep(FIND).await;
                if !w.below.is_empty() && find().await.is_ok_and(|b| b != below) {
                    return;
                }
            }
        };
        let work = async {
            let again = match listen(&w, &below, &mut had).await {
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
            // It says so on a new request.
            () = new_folder => {}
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
async fn listen(w: &Web, below: &[Below], had: &mut HashSet<String>) -> Result<(), NoStart> {
    let api = w.api()?;
    let base = format!("{}/computers/{}", space_of(&api).await?, w.id);
    let here = ComputerHere {
        name: w.name.clone(),
        folders: w.folders.clone(),
        below: below.to_vec(),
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

async fn start(w: &Web, id: &str, mut what: WebStartWhat) -> Result<(), NoStart> {
    // The list of now: the person can have changed it a moment ago.
    let now = chat::folder().and_then(|d| read(&d));
    let now = now.filter(|n| n.id == w.id);
    let real = now.as_ref().and_then(|n| n.permits(&what.folder));
    let (Some(now), Some(real)) = (now, real) else {
        return Err(NoStart::Failed(format!(
            "{} does not permit a start in {}, or the folder is not there. To see the list, use `ether chat web` on that computer.",
            w.name, what.folder
        )));
    };
    what.folder = real;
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
            below: Vec::new(),
            path: None,
        };
        assert_eq!(w.permits(&text(&shop)), Some(text(&shop)));
        for no in [
            shop.join("src"),
            shop.join("src").join(".."),
            shop.parent().unwrap().into(),
            gone,
        ] {
            assert_eq!(w.permits(&text(&no)), None, "{}", no.display());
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

    #[test]
    fn a_folder_below_a_permitted_one_is_permitted() {
        let tmp = tempfile::tempdir().unwrap();
        let top = ether_os::files::real_dir(tmp.path()).unwrap();
        let repos = top.join("repos");
        for d in [
            "repos/shop/.git",
            "repos/shop/src",
            "repos/team/site/deep",
            "repos/node_modules/x",
            "repos/.secret/x",
            "repos-old/x",
            "outside",
        ] {
            std::fs::create_dir_all(top.join(d)).unwrap();
        }
        std::fs::write(repos.join("notes.txt"), "x").unwrap();
        let text = |p: PathBuf| p.to_str().unwrap().to_string();
        let mut w = Web {
            id: "c1".into(),
            host: kept::here(),
            name: "STUDIO".into(),
            url: "https://ether.example.com".into(),
            person: "p1".into(),
            folders: Vec::new(),
            below: vec![text(repos.clone())],
            path: None,
        };
        // Also one that the list does not show, and one that is new.
        for yes in ["shop", "shop/src", "team/site/deep"] {
            let real = yes.split('/').fold(repos.clone(), |p, d| p.join(d));
            let got = w.permits(&text(repos.join(yes)));
            assert_eq!(got, Some(text(real)), "{yes}");
        }
        for no in [
            repos.clone(),
            repos.join("."),
            repos.join("gone"),
            repos.join("notes.txt"),
            repos.join(".secret"),
            repos.join(".secret/x"),
            repos.join("shop/.git"),
            repos.join("shop/../../outside"),
            repos.join("shop/.."),
            top.join("repos-old/x"),
            top.join("outside"),
            top.clone(),
            "shop".into(),
            "".into(),
            "~".into(),
            r"\\server\share\x".into(),
        ] {
            assert_eq!(w.permits(&text(no.clone())), None, "{}", no.display());
        }

        let found = |w: &Web| -> Vec<String> {
            let all = w.find().remove(0).found;
            let cut = |f: String| f[text(repos.clone()).len() + 1..].replace('\\', "/");
            all.into_iter().map(cut).collect()
        };
        assert_eq!(found(&w), ["shop", "team", "team/site"]);

        // A link that leads out.
        let link = |to: &str, at: &Path| ether_os::files::link_dir(&top.join(to), at).unwrap();
        link("outside", &repos.join("link"));
        assert_eq!(w.permits(&text(repos.join("link"))), None);
        assert_eq!(found(&w), ["shop", "team", "team/site"]);
        // The permitted folder is a link now.
        std::fs::rename(&repos, top.join("moved")).unwrap();
        link("moved", &repos);
        assert_eq!(w.permits(&text(repos.join("shop"))), None);
        w.below.clear();
        assert_eq!(w.permits(&text(top.join("repos-old/x"))), None);
    }

    #[test]
    fn a_path_can_start_at_the_home_folder() {
        let home = ether_os::files::real_dir(&ether_os::folders::home().unwrap()).unwrap();
        assert_eq!(from_home(Path::new("~/repos")), home.join("repos"));
        assert_eq!(from_home(Path::new("~")), home);
        for same in ["~ann/x", "/x/~", "x"] {
            assert_eq!(from_home(Path::new(same)), Path::new(same));
        }
    }
}
