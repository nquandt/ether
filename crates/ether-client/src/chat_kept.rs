//! What this computer keeps of each open session of `ether chat`, so that the
//! session can go on after a crash or a restart ([`crate::chat_starter`]).
//!
//! - **The record**, `chat/kept/<Pi's ID of the session>.json`: private, with
//!   no sign-in in it. It goes away when the person ends the session. It
//!   stays when the process dies, when the computer goes down and when the
//!   session did nothing for a day.
//! - **The lock**, a file next to it: only one Pi writes a session file. The
//!   process of the session has it, and it ends with that process. Who has
//!   the lock may change the record.
//! - **The socket of Pi**: Pi can live a moment longer than its background
//!   process. It listens there while it lives, so a new one waits for it.

use std::fs::{File, OpenOptions, TryLockError};
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use ether_os::files::Locked;
use serde::{Deserialize, Serialize};
use tokio::io::AsyncReadExt;

use crate::chat::Place;
use crate::client::host_name;
use ether_api::local::LocalStarted;

/// After so many starts that failed, one after the other, a person has to
/// look.
pub const TRIES: u32 = 3;
/// Who only looks at a lock has it for a moment. So a try goes again for
/// this time.
const TAKE: Duration = Duration::from_secs(2);
/// How long a new Pi waits for the end of the old one.
const GONE: Duration = Duration::from_secs(30);

/// A session that is open, whether it runs or not. New fields need a default:
/// another version of Ether can have written it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Kept {
    /// The ID in `ether chat list`.
    pub id: String,
    /// Pi's ID of the session.
    pub key: String,
    /// Pi's file of it.
    pub file: Option<PathBuf>,
    /// The address of its Ether. The sign-in is in the file of the CLI.
    pub url: String,
    pub space: String,
    pub place: Place,
    /// The computer, by [`here`]. Some computers share the folder of a person.
    pub host: String,
    /// Its thread and the number of its connection.
    pub started: Option<LocalStarted>,
    /// The last order from the web app that it took.
    pub after: u64,
    pub title: Option<String>,
    /// When it started, in milliseconds.
    pub since: u64,
    pub control: bool,
    /// It did not ask before commands and changes.
    pub auto: bool,
    pub working: bool,
    /// It had an open question.
    pub asks: bool,
    /// The model that it used last.
    pub backend: String,
    pub model: String,
    /// The programs that the person's terminal finds. At the sign-in to the
    /// computer it can be a shorter list.
    pub path: Option<String>,
    /// The socket of its last Pi.
    pub pi: Option<String>,
    /// Starts since it last worked well.
    pub tries: u32,
    /// Why the last start failed, and when.
    pub problem: Option<String>,
    pub failed: u64,
}

impl Kept {
    pub fn write(&self, dir: &Path) -> io::Result<()> {
        let file = dir.join(format!("{}.json", self.key));
        ether_os::files::replace_private(&file, &serde_json::to_vec(self)?)
    }

    /// It could not start: only a person tries again.
    pub fn stuck(&self) -> bool {
        self.tries >= TRIES
    }

    /// Waits until the last Pi of this session is gone.
    pub async fn last_pi_gone(&self) -> Result<(), String> {
        let Some(at) = &self.pi else { return Ok(()) };
        let wait = async {
            loop {
                match ether_os::socket::connect(at).await {
                    // It ends with that process.
                    Ok(mut c) => {
                        let _ = c.read(&mut [0]).await;
                    }
                    Err(e)
                        if matches!(
                            e.kind(),
                            io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
                        ) =>
                    {
                        ether_os::socket::remove(at);
                        return;
                    }
                    Err(_) => {}
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        };
        tokio::time::timeout(GONE, wait)
            .await
            .map_err(|_| "the last agent of this session did not end yet".into())
    }
}

/// The name of this computer: the same in a terminal and at the sign-in,
/// where fewer variables are set.
pub fn here() -> String {
    let name = std::fs::read_to_string("/etc/hostname").unwrap_or_default();
    match name.trim() {
        "" => host_name(),
        name => name.into(),
    }
}

/// The folder of the records, made if it is not there.
pub fn folder() -> Result<PathBuf, String> {
    let dir = crate::chat::folder()
        .ok_or("this user has no data folder")?
        .join("kept");
    ether_os::files::make_private_dir(&dir).map_err(|e| e.to_string())?;
    Ok(dir)
}

/// None also for a session of another computer.
pub fn read(dir: &Path, key: &str) -> Option<Kept> {
    let k = std::fs::read(dir.join(format!("{key}.json"))).ok()?;
    let k: Kept = serde_json::from_slice(&k).ok()?;
    (k.host.is_empty() || k.host == here()).then_some(k)
}

/// All records, the newest session first.
pub fn all(dir: &Path) -> Vec<Kept> {
    let files = std::fs::read_dir(dir).into_iter().flatten().flatten();
    let mut out: Vec<Kept> = files
        .filter_map(|f| {
            let name = f.file_name().into_string().ok()?;
            read(dir, name.strip_suffix(".json")?)
        })
        .collect();
    out.sort_by_key(|k| std::cmp::Reverse(k.since));
    out
}

/// The right to run a session. It ends with the process, also after a crash.
#[derive(Debug)]
pub struct Lock {
    _file: Locked,
    dir: PathBuf,
    key: String,
}

impl Lock {
    /// The person ended the session: nothing of it starts again.
    pub fn forget(&self, file: Option<&Path>) {
        let _ = std::fs::remove_file(self.dir.join(format!("{}.json", self.key)));
        // Without a session file nobody asks for this lock again. Else the
        // empty file stays: a new one of the same name would be another lock.
        if file.is_none_or(|f| !f.exists()) {
            let _ = std::fs::remove_file(self.dir.join(format!("{}.lock", self.key)));
        }
    }
}

fn open(file: &Path) -> io::Result<File> {
    OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(file)
}

/// `f` when it got its lock. None: somebody has it.
fn got(f: File, tried: Result<(), TryLockError>) -> io::Result<Option<Locked>> {
    match tried {
        Ok(()) => Ok(Some(Locked::new(f))),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(e)) => Err(e),
    }
}

/// One try. None: somebody has it, or looks at it just now.
fn one_try(file: &Path) -> io::Result<Option<Locked>> {
    let f = open(file)?;
    let tried = f.try_lock();
    got(f, tried)
}

/// One look, with a lock that others who look can have at the same time:
/// they do not take each other for the process that has it.
fn one_look(file: &Path) -> io::Result<Option<Locked>> {
    let f = open(file)?;
    let tried = f.try_lock_shared();
    got(f, tried)
}

/// Takes the lock at `file`. None: another process has it.
pub async fn take(file: &Path) -> io::Result<Option<Locked>> {
    let until = tokio::time::Instant::now() + TAKE;
    loop {
        let got = one_try(file)?;
        if got.is_some() || tokio::time::Instant::now() >= until {
            return Ok(got);
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Takes the lock of the session `key`. None: it runs in another process.
pub async fn lock(dir: &Path, key: &str) -> io::Result<Option<Lock>> {
    // It is a file name here. Pi makes these IDs from letters and digits.
    if key.is_empty() || !key.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
        return Err(io::Error::other("not an ID of a session"));
    }
    let file = take(&dir.join(format!("{key}.lock"))).await?;
    Ok(file.map(|f| Lock {
        _file: f,
        dir: dir.into(),
        key: key.into(),
    }))
}

/// Whether a process has the lock at `file` now.
pub fn is_locked(file: &Path) -> bool {
    one_look(file).is_ok_and(|f| f.is_none())
}

/// Whether this computer had the session `key` before.
pub fn had(dir: &Path, key: &str) -> bool {
    dir.join(format!("{key}.lock")).exists()
}

/// Whether the session `key` runs in some process now.
pub fn runs(dir: &Path, key: &str) -> bool {
    is_locked(&dir.join(format!("{key}.lock")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn two_that_look_at_a_session_do_not_see_each_other() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("s-1.lock");
        let look = one_look(&file).unwrap().expect("free");
        assert!(!runs(tmp.path(), "s-1"), "it only looks");
        drop(look);
        let has = one_try(&file).unwrap().expect("free");
        assert!(runs(tmp.path(), "s-1"));
        drop(has);
        assert!(!runs(tmp.path(), "s-1"));
    }

    #[tokio::test]
    async fn one_process_has_a_session_and_its_record_goes_with_the_end() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let a = lock(dir, "s-1").await.unwrap().expect("free");
        assert!(runs(dir, "s-1"));
        assert!(!runs(dir, "s-2"));
        assert!(lock(dir, "s-1").await.unwrap().is_none());
        // It is a file name.
        assert!(lock(dir, "../x").await.is_err());

        let k = |key: &str, since| Kept {
            key: key.into(),
            host: here(),
            since,
            ..Kept::default()
        };
        k("s-1", 1).write(dir).unwrap();
        k("s-2", 2).write(dir).unwrap();
        // One of another version, and one that is no record.
        let other = serde_json::json!({"key": "s-3", "shoes": 2, "host": here()});
        std::fs::write(dir.join("s-3.json"), other.to_string()).unwrap();
        // One of another computer.
        let mut far = k("s-5", 5);
        far.host += "-2";
        far.write(dir).unwrap();
        std::fs::write(dir.join("s-4.json"), "{").unwrap();
        let keys: Vec<_> = all(dir).into_iter().map(|k| k.key).collect();
        assert_eq!(keys, ["s-2", "s-1", "s-3"]);

        // The end of the process: the record stays, and the lock is free.
        drop(a);
        let a = lock(dir, "s-1").await.unwrap().expect("free again");
        assert!(read(dir, "s-1").is_some());
        // The end by the person.
        a.forget(None);
        drop(a);
        assert!(read(dir, "s-1").is_none());
        assert!(!dir.join("s-1.lock").exists());
    }

    #[tokio::test]
    async fn a_new_pi_waits_for_the_end_of_the_old_one() {
        let tmp = tempfile::tempdir().unwrap();
        let pipe = format!("ether-kept-test-{}", ether_data::util::random_hex(8));
        let at = ether_os::socket::address(tmp.path(), "pi.sock", &pipe);
        let k = Kept {
            pi: Some(at.clone()),
            ..Kept::default()
        };
        // Nobody listens.
        k.last_pi_gone().await.unwrap();
        let mut l = ether_os::socket::Listener::bind_private(&at).unwrap();
        let waits = tokio::spawn(async move { k.last_pi_gone().await });
        let c = l.accept().await.unwrap();
        assert!(!waits.is_finished());
        drop((c, l));
        waits.await.unwrap().unwrap();
    }
}
