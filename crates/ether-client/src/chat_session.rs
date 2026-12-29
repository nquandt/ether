//! The session files of `ether chat`: how one goes to Ether, and how
//! `ether chat --resume <thread>` finds the right one and the right folder.
//!
//! A session file is Pi's own (JSONL): a header with an ID and a folder, then
//! entries with IDs. Entries are only added. So of two files of a session,
//! the one that has all entries of the other is the newer one. When both have
//! an entry that the other does not have, the person chooses.

use std::collections::BTreeSet;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use reqwest::Method;
use serde_json::{Value, json};

use crate::client::{Api, ClientError};
use ether_api::local::{LocalSaved, MAX_SESSION};
use ether_api::secrets as clean;
use ether_data::util::{key_id, now_ms};

/// A session with news of a time before this is not open any more, also when
/// it did not say that it ended (`LOST` in `web/src/lib/local.ts`).
const LOST_MS: u64 = 3 * 60_000;

/// Values that no rule may change: a service checks them, or they are not
/// text.
const AS_IS: [&str; 4] = [
    "thinkingSignature",
    "textSignature",
    "thoughtSignature",
    "data",
];

/// The session `text` as Ether keeps it: without secrets of known shapes.
pub fn for_ether(text: &str) -> String {
    fn walk(v: &mut Value) {
        match v {
            Value::String(s) => clean::text(s, false, &mut |_, _, _| {}),
            Value::Array(a) => a.iter_mut().for_each(walk),
            Value::Object(o) => {
                for (k, v) in o.iter_mut() {
                    if !AS_IS.contains(&k.as_str()) {
                        walk(v);
                    }
                }
            }
            _ => {}
        }
    }
    let mut out = String::with_capacity(text.len());
    // A line that is no JSON is one that Pi did not finish.
    for mut v in text.lines().filter_map(|l| serde_json::from_str(l).ok()) {
        walk(&mut v);
        out += &v.to_string();
        out.push('\n');
    }
    out
}

/// `text` packed for the way to Ether. None: it is too large.
pub fn packed(text: &str) -> Option<Vec<u8>> {
    if text.len() > MAX_SESSION.1 {
        return None;
    }
    let mut z = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    z.write_all(text.as_bytes()).expect("memory takes it");
    let out = z.finish().expect("memory takes it");
    (out.len() <= MAX_SESSION.0).then_some(out)
}

fn lines(text: &str) -> impl Iterator<Item = Value> {
    text.lines().filter_map(|l| serde_json::from_str(l).ok())
}

/// The IDs of the entries, without the header.
pub fn entries(text: &str) -> BTreeSet<String> {
    lines(text)
        .filter(|v| v["type"] != "session")
        .filter_map(|v| v["id"].as_str().map(String::from))
        .collect()
}

/// The ID and the folder in the header.
fn header(text: &str) -> Option<(String, String)> {
    let v: Value = serde_json::from_str(text.lines().next()?).ok()?;
    let id = v["id"].as_str().filter(|_| v["type"] == "session")?;
    // It becomes a part of a file name.
    let plain = |c: char| c.is_ascii_alphanumeric() || c == '-';
    (!id.is_empty() && id.len() <= 64 && id.chars().all(plain))
        .then(|| (id.into(), v["cwd"].as_str().unwrap_or_default().into()))
}

/// The session in another folder.
fn in_folder(text: &str, folder: &Path) -> String {
    let (first, rest) = text.split_once('\n').unwrap_or((text, ""));
    match serde_json::from_str::<Value>(first) {
        Ok(mut v) if v["type"] == "session" => {
            v["cwd"] = json!(folder.to_string_lossy());
            format!("{v}\n{rest}")
        }
        _ => text.into(),
    }
}

/// The file of the session of `thread` on this computer. The ID of a thread
/// comes from its person and its session, and Pi names a file `<time>_<ID>`.
fn file_of(sessions: &Path, person: &str, thread: &str) -> Option<PathBuf> {
    std::fs::read_dir(sessions)
        .ok()?
        .filter_map(|e| Some(e.ok()?.path()))
        .find(|p| {
            let name = p.file_name().and_then(|n| n.to_str()).unwrap_or_default();
            let id = name
                .strip_suffix(".jsonl")
                .and_then(|n| n.split_once('_'))
                .map(|(_, id)| id);
            id.is_some_and(|id| key_id("th", &["local", person, id]) == thread)
        })
}

/// The ID of a thread, from the ID or the address of its page.
pub fn thread_id(s: &str) -> Option<&str> {
    let s = s.trim().trim_end_matches('/');
    let id = s.rsplit('/').next()?.split(['?', '#']).next()?;
    id.starts_with("th_").then_some(id)
}

/// Which of the two files of a session goes on.
#[derive(Debug, PartialEq, Eq)]
enum Newer {
    Here,
    Ether,
    /// Both have something that the other does not have.
    Both,
}

fn newer(here: &str, ether: &str) -> Newer {
    let (h, e) = (entries(here), entries(ether));
    if e.is_subset(&h) {
        Newer::Here
    } else if h.is_subset(&e) {
        Newer::Ether
    } else {
        Newer::Both
    }
}

/// A session that goes on.
#[derive(Debug)]
pub struct Resumed {
    pub file: PathBuf,
    /// Pi's ID of it.
    pub key: String,
    /// Where Pi starts.
    pub folder: PathBuf,
    /// What is different from before, for the person and for the agent.
    pub note: Option<String>,
}

pub fn ago(ms: u64) -> String {
    match now_ms().saturating_sub(ms) / 60_000 {
        0 => "less than a minute ago".into(),
        1 => "1 minute ago".into(),
        m @ 2..=119 => format!("{m} minutes ago"),
        m @ 120..=2879 => format!("{} hours ago", m / 60),
        m => format!("{} days ago", m / 1440),
    }
}

/// Finds the session of `thread` for this computer. `sleeps_here`: this
/// computer has it, and nothing runs it now. `ask` shows a question and gives
/// the answer of the person, or None when there is nobody to ask.
pub async fn resume(
    api: &Api,
    sessions: &Path,
    computer: &str,
    cwd: &Path,
    thread: &str,
    sleeps_here: bool,
    ask: &(dyn Fn(&str) -> Option<String> + Sync),
) -> Result<Resumed, String> {
    let id = thread_id(thread).ok_or_else(|| {
        format!(
            "`{thread}` is no thread: give its ID (th_...) or its address. \
             A first message goes before `--resume`"
        )
    })?;
    let me = api.me().await.map_err(|e| e.to_string())?.person;
    let part = utf8_percent_encode(id, NON_ALPHANUMERIC);
    let path = format!("/s/{}/local/{part}", me.space);
    let saved: LocalSaved = match api.json(Method::GET, &path, None::<&()>).await {
        Ok(s) => s,
        Err(ClientError::Api { status: 404, .. }) => {
            return Err(format!(
                "you have no session of `ether chat` with the ID {id}"
            ));
        }
        Err(e) => return Err(e.to_string()),
    };
    let l = &saved.local;
    if l.open
        && !(sleeps_here && l.computer == computer)
        && now_ms().saturating_sub(l.seen) < LOST_MS
    {
        let q = format!(
            "This session is open in a terminal on {}. Go on with it here, and end it there? [y/N] ",
            l.computer
        );
        let yes = ask(&q).is_some_and(|a| matches!(a.trim(), "y" | "Y" | "yes" | "Yes"));
        if !yes {
            return Err(format!("the session stays on {}", l.computer));
        }
    }

    let here = file_of(sessions, &me.id, id);
    let here_text = match &here {
        Some(f) => Some(std::fs::read_to_string(f).map_err(|e| e.to_string())?),
        None => None,
    };
    let from_ether = match (&here_text, &saved.session) {
        (None, None) => {
            return Err(format!(
                "Ether has only the messages of this session: go on with it on {}",
                l.computer
            ));
        }
        (Some(_), None) => false,
        (None, Some(_)) => true,
        (Some(h), Some(e)) => match newer(h, e) {
            Newer::Here => false,
            Newer::Ether => true,
            Newer::Both => {
                let changed = here
                    .as_ref()
                    .and_then(|f| f.metadata().ok()?.modified().ok())
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map_or(0, |d| d.as_millis() as u64);
                let q = format!(
                    "This session went on in two places, and they are different now:\n\
                     \x20 1  on this computer, {}\n\
                     \x20 2  the one that Ether has, from {}, {}\n\
                     Go on with 1 or 2? ",
                    ago(changed),
                    l.computer,
                    ago(l.seen),
                );
                match ask(&q).as_deref().map(str::trim) {
                    Some("1") => false,
                    Some("2") => true,
                    _ => return Err("nothing was changed: choose 1 or 2".into()),
                }
            }
        },
    };
    let text = match from_ether {
        true => saved.session.as_deref(),
        false => here_text.as_deref(),
    };
    let text = text.expect("chosen above");
    let (key, _) = header(text).ok_or("the session file has no header")?;

    // The folder that it had on this computer, if that is still there.
    let mut had: Vec<String> = Vec::new();
    had.extend(here_text.as_deref().and_then(header).map(|(_, f)| f));
    if l.computer == computer {
        had.push(l.folder.clone());
    }
    let known = had
        .iter()
        .map(PathBuf::from)
        .find(|f| f.is_absolute() && f.is_dir());
    let folder = known.clone().unwrap_or_else(|| cwd.to_path_buf());

    let note = if from_ether && l.computer != computer {
        Some(format!(
            "This session was on {}, in {}. It goes on here on {computer}, in {}. \
             Files, tools and programs from there can be missing here.",
            l.computer,
            l.folder,
            folder.display()
        ))
    } else if known.is_none() {
        Some(format!(
            "The folder of this session is gone ({}). It goes on in {}.",
            had.first().unwrap_or(&l.folder),
            folder.display()
        ))
    } else {
        None
    };

    let file = here.unwrap_or_else(|| sessions.join(format!("{}_{key}.jsonl", now_ms())));
    let new = in_folder(text, &folder);
    if here_text.as_deref() != Some(new.as_str()) {
        if let Some(old) = here_text.as_deref().filter(|_| from_ether) {
            // Pi does not list it, and the person still has it.
            let keep = file.with_extension(format!("{}.old", now_ms()));
            ether_os::files::replace_private(&keep, old.as_bytes()).map_err(|e| e.to_string())?;
        }
        ether_os::files::replace_private(&file, new.as_bytes()).map_err(|e| e.to_string())?;
    }
    Ok(Resumed {
        file,
        key,
        folder,
        note,
    })
}

/// Asks in the terminal, before Pi has it.
pub fn ask(question: &str) -> Option<String> {
    use std::io::IsTerminal;
    if !io::stdin().is_terminal() {
        return None;
    }
    print!("{question}");
    io::stdout().flush().ok()?;
    let mut s = String::new();
    io::stdin().read_line(&mut s).ok()?;
    Some(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(ids: &[&str]) -> String {
        let mut s = String::from("{\"type\":\"session\",\"id\":\"s-1\",\"cwd\":\"/a\"}\n");
        for i in ids {
            s += &format!("{}\n", json!({"type": "message", "id": i}));
        }
        s
    }

    #[test]
    fn the_file_with_all_entries_is_the_newer_one() {
        let (a, ab, ac) = (session(&["a"]), session(&["a", "b"]), session(&["a", "c"]));
        assert_eq!(newer(&a, &a), Newer::Here);
        assert_eq!(newer(&ab, &a), Newer::Here);
        assert_eq!(newer(&a, &ab), Newer::Ether);
        assert_eq!(newer(&ab, &ac), Newer::Both);
    }

    #[test]
    fn ether_gets_no_secret_and_the_same_entries() {
        let token = format!("ghp_{}", "a1B2".repeat(9));
        let mut s = session(&["a"]);
        s += &format!(
            "{}\n",
            json!({"type": "message", "id": "b", "message": {"content": [
                {"type": "text", "text": format!("say \"{token}\"\nend")},
                {"type": "thinking", "thinkingSignature": token}]}})
        );
        // Pi did not finish this line.
        s += "{\"type\":\"mess";
        let out = for_ether(&s);
        assert_eq!(entries(&out), entries(&s));
        assert_eq!(out.matches(&token).count(), 1, "{out}");
        assert!(out.contains("end"));
        assert_eq!(header(&out), Some(("s-1".into(), "/a".into())));
    }

    #[test]
    fn a_thread_has_an_id_or_an_address() {
        assert_eq!(thread_id("th_k1"), Some("th_k1"));
        let page = "https://e.example/threads/sp_1/th_k1?x=1";
        assert_eq!(thread_id(page), Some("th_k1"));
        assert_eq!(thread_id("fix the printer"), None);
    }

    #[test]
    fn a_header_with_a_path_as_its_id_is_no_header() {
        assert_eq!(header("{\"type\":\"session\",\"id\":\"../x\"}"), None);
        let moved = in_folder(&session(&["a"]), Path::new("/b"));
        assert_eq!(header(&moved), Some(("s-1".into(), "/b".into())));
        assert_eq!(entries(&moved).len(), 1);
    }
}
