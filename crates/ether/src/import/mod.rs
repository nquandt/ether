//! Bring the history of a project from another tool into Ether
//! (`ether import`, see `docs/import.md`).
//!
//! 1. A converter ([`claude_code`]) reads a source and makes a [`Bundle`]:
//!    a folder of plain files. The cleaner ([`clean`]) runs on every text
//!    before the bundle is written.
//! 2. The person reads the report of [`review`]. Nothing is sent.
//! 3. [`apply`] sends the bundle to the person's own Ether, through the API
//!    ([`server`]), as that person.
//!
//! Every object has a stable ID in its source, and the server makes the ID of
//! the Ether object from it: a second import changes what is new and makes
//! nothing twice. Nothing is ever deleted.

pub mod apply;
pub mod claude_code;
pub mod clean;
pub mod review;
pub mod server;

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use utoipa::ToSchema;

use crate::types::{AuthorKind, GitHost, ItemState};

/// The version of the bundle format that this program writes and reads.
pub const FORMAT: u32 = 1;

/// Why nothing is written in an imported thread.
pub const READ_ONLY: &str =
    "this thread is history from another tool: start a new thread to go on with it";

pub type Fault = String;
pub type Done<T = ()> = Result<T, Fault>;

/// `bundle.json`.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Head {
    pub format: u32,
    /// The kind of the source, in words that a person reads: "Claude Code".
    pub source: String,
    /// The program that wrote the bundle, and its version.
    pub converter: String,
    /// ms since 1970.
    pub made: u64,
    /// What the converter left out, in words: "12 screenshots".
    #[serde(default)]
    pub left_out: Vec<String>,
}

/// `project.json`.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ProjectInfo {
    pub name: String,
    /// `owner/name`, or `organization/project/repo` on Azure DevOps.
    #[serde(default)]
    pub repo: Option<String>,
    #[serde(default)]
    pub host: Option<GitHost>,
    /// None: `main`.
    #[serde(default)]
    pub default_branch: Option<String>,
    #[serde(default)]
    pub description: String,
}

/// The first line of a file in `threads/`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ThreadHead {
    /// The stable ID in the source.
    pub id: String,
    pub title: String,
    pub created: u64,
    pub updated: u64,
    /// The source ID of the thread that started this one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
}

/// One message of an imported thread: a line of a file in `threads/`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct ImportMessage {
    /// The stable ID in the source.
    pub id: String,
    pub author: AuthorKind,
    /// For an agent: its name.
    #[serde(default)]
    pub name: String,
    pub text: String,
    /// ms since 1970. The messages of a thread have rising times.
    pub at: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<ToolLine>,
}

/// A tool call of an imported thread, as a line.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ToolLine {
    /// What it did, in one line: "Ran `cargo test`".
    pub title: String,
    /// The whole shell command, when the title has only its start.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(default)]
    pub failed: bool,
    /// The size of the output in bytes.
    #[serde(default)]
    pub size: u64,
    /// The output, only if the person asked the converter for it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
    /// The thread that this call started: its source ID in a bundle, its
    /// thread ID in Ether.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread: Option<String>,
}

#[derive(Clone, Debug)]
pub struct BundleThread {
    pub head: ThreadHead,
    pub messages: Vec<ImportMessage>,
}

/// A line of `files.json`. The bytes are in `files/<sha256>`. Two with the
/// same name in one thread are versions of one file.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FileEntry {
    pub id: String,
    /// The source ID of the thread.
    pub thread: String,
    pub name: String,
    pub media_type: String,
    pub sha256: String,
    pub size: u64,
    pub created: u64,
}

/// A file in `work/`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BundleItem {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub body: String,
    pub state: ItemState,
    #[serde(default)]
    pub labels: Vec<String>,
    #[serde(default)]
    pub comments: Vec<ItemComment>,
    /// For example the PRs of the item.
    #[serde(default)]
    pub links: Vec<String>,
    pub created: u64,
    pub updated: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ItemComment {
    pub author: String,
    pub text: String,
    pub at: u64,
}

/// A Markdown file in `notes/`.
#[derive(Clone, Debug)]
pub struct Note {
    pub name: String,
    pub text: String,
}

/// A whole bundle in memory.
#[derive(Clone, Debug, Default)]
pub struct Bundle {
    pub head: Head,
    pub project: ProjectInfo,
    pub threads: Vec<BundleThread>,
    pub items: Vec<BundleItem>,
    pub files: Vec<FileEntry>,
    /// The bytes of the files, by their SHA-256.
    pub bytes: BTreeMap<String, Vec<u8>>,
    pub notes: Vec<Note>,
}

pub fn sha(data: &[u8]) -> String {
    let d = Sha256::digest(data);
    d.iter().map(|b| format!("{b:02x}")).collect()
}

/// `s` with at most `max` characters.
pub fn cut(s: &str, max: usize) -> String {
    match s.char_indices().nth(max) {
        Some((at, _)) => format!("{}…", &s[..at]),
        None => s.to_string(),
    }
}

/// Where a text of a bundle is, for the review.
pub type Place = String;

impl Bundle {
    /// Adds a file of a thread, once for each content in a row.
    pub fn add_file(&mut self, id: &str, thread: &str, name: &str, created: u64, data: Vec<u8>) {
        let sha256 = sha(&data);
        let name = crate::files::clean_name(name);
        let last = self
            .files
            .iter()
            .rev()
            .find(|f| f.thread == thread && f.name == name);
        if data.is_empty() || last.is_some_and(|f| f.sha256 == sha256) {
            return;
        }
        let (_, media) = crate::files::kind_of(&name, &data);
        self.files.push(FileEntry {
            id: id.into(),
            thread: thread.into(),
            name,
            media_type: media.into(),
            sha256: sha256.clone(),
            size: data.len() as u64,
            created,
        });
        self.bytes.insert(sha256, data);
    }

    /// Gives every text of the bundle to `f`, with its place. The texts of
    /// source IDs are not in it: they have the shape of what the cleaner
    /// looks for.
    pub fn each_text(&mut self, f: &mut dyn FnMut(&Place, &mut String)) {
        let p = &mut self.project;
        f(&"the project".into(), &mut p.name);
        f(&"the project".into(), &mut p.description);
        for t in &mut self.threads {
            let place = format!("thread \"{}\"", cut(&t.head.title, 60));
            f(&place, &mut t.head.title);
            for (n, m) in t.messages.iter_mut().enumerate() {
                let place = format!("{place}, message {}", n + 1);
                f(&place, &mut m.name);
                f(&place, &mut m.text);
                for (k, l) in m.tools.iter_mut().enumerate() {
                    let place = format!("{place}, tool line {}", k + 1);
                    f(&place, &mut l.title);
                    for s in [&mut l.command, &mut l.output].into_iter().flatten() {
                        f(&place, s);
                    }
                }
            }
        }
        for i in &mut self.items {
            let place = format!("work item \"{}\"", cut(&i.title, 60));
            f(&place, &mut i.title);
            f(&place, &mut i.body);
            for s in i.labels.iter_mut().chain(&mut i.links) {
                f(&place, s);
            }
            for c in &mut i.comments {
                f(&place, &mut c.author);
                f(&place, &mut c.text);
            }
        }
        for n in &mut self.notes {
            let place = format!("note {}", n.name);
            f(&place, &mut n.name);
            f(&place, &mut n.text);
        }
        // A file that changes has another hash.
        for e in &mut self.files {
            let place = format!("file {}", e.name);
            f(&place, &mut e.name);
            let Some(data) = self.bytes.get(&e.sha256) else {
                continue;
            };
            let Ok(text) = std::str::from_utf8(data) else {
                continue;
            };
            let mut new = text.to_string();
            f(&place, &mut new);
            if new != text {
                e.sha256 = sha(new.as_bytes());
                e.size = new.len() as u64;
                self.bytes.insert(e.sha256.clone(), new.into_bytes());
            }
        }
        let used: Vec<&String> = self.files.iter().map(|f| &f.sha256).collect();
        self.bytes.retain(|k, _| used.contains(&k));
    }

    /// Writes the bundle to `dir`, which must be new, empty or a bundle.
    pub fn save(&self, dir: &Path) -> Done {
        let old = dir.join("bundle.json");
        let empty = match fs::read_dir(dir) {
            Ok(mut d) => d.next().is_none(),
            Err(e) if e.kind() == io::ErrorKind::NotFound => true,
            Err(e) => return Err(at(dir)(e)),
        };
        if !empty {
            // Only a folder that says it is a bundle loses its content.
            read_json::<Head>(&old).map_err(|_| {
                format!(
                    "{} has other files in it: choose a new folder for the bundle",
                    dir.display()
                )
            })?;
            for d in ["work", "threads", "files", "notes"] {
                match fs::remove_dir_all(dir.join(d)) {
                    Err(e) if e.kind() != io::ErrorKind::NotFound => {
                        return Err(at(&dir.join(d))(e));
                    }
                    _ => {}
                }
            }
            for f in [review::FILE, review::PAGE] {
                let _ = fs::remove_file(dir.join(f));
            }
        }
        for d in ["work", "threads", "files", "notes"] {
            fs::create_dir_all(dir.join(d)).map_err(at(dir))?;
        }
        write_json(&old, &self.head)?;
        write_json(&dir.join("project.json"), &self.project)?;
        write_json(&dir.join("files.json"), &self.files)?;
        for t in &self.threads {
            let mut s = line(&t.head)?;
            for m in &t.messages {
                s.push_str(&line(m)?);
            }
            write(&dir.join("threads").join(file_of(&t.head.id, "jsonl")), &s)?;
        }
        for i in &self.items {
            write_json(&dir.join("work").join(file_of(&i.id, "json")), i)?;
        }
        for n in &self.notes {
            let name = crate::files::clean_name(&n.name);
            write(&dir.join("notes").join(name), &n.text)?;
        }
        for (k, v) in &self.bytes {
            write(&dir.join("files").join(k), v)?;
        }
        Ok(())
    }

    pub fn load(dir: &Path) -> Done<Bundle> {
        let head: Head = read_json(&dir.join("bundle.json"))
            .map_err(|e| format!("{} is not a bundle: {e}", dir.display()))?;
        if head.format != FORMAT {
            return Err(format!(
                "this bundle has format {}, and this Ether reads format {FORMAT}: use the same version of Ether for each step",
                head.format
            ));
        }
        let mut b = Bundle {
            head,
            project: read_json(&dir.join("project.json"))?,
            files: match dir.join("files.json") {
                p if p.exists() => read_json(&p)?,
                _ => Vec::new(),
            },
            ..Bundle::default()
        };
        for p in in_dir(&dir.join("threads"))? {
            let text = fs::read_to_string(&p).map_err(at(&p))?;
            let mut lines = text.lines().filter(|l| !l.trim().is_empty());
            let bad = |e: serde_json::Error| format!("{}: {e}", p.display());
            let first = lines
                .next()
                .ok_or_else(|| format!("{} is empty", p.display()))?;
            b.threads.push(BundleThread {
                head: serde_json::from_str(first).map_err(bad)?,
                messages: lines
                    .map(serde_json::from_str)
                    .collect::<Result<_, _>>()
                    .map_err(bad)?,
            });
        }
        b.threads
            .sort_by_key(|t| (t.head.created, t.head.id.clone()));
        for p in in_dir(&dir.join("work"))? {
            b.items.push(read_json(&p)?);
        }
        b.items.sort_by_key(|i| (i.created, i.id.clone()));
        for p in in_dir(&dir.join("notes"))? {
            b.notes.push(Note {
                name: p.file_name().unwrap_or_default().to_string_lossy().into(),
                text: fs::read_to_string(&p).map_err(at(&p))?,
            });
        }
        for f in &b.files {
            // The name of a file on this disk comes from the bundle.
            if f.sha256.len() != 64 || !f.sha256.bytes().all(|c| c.is_ascii_hexdigit()) {
                return Err(format!("files.json: {} has no good sha256", f.name));
            }
            let p = dir.join("files").join(&f.sha256);
            let data = fs::read(&p).map_err(at(&p))?;
            if sha(&data) != f.sha256 {
                return Err(format!(
                    "{} does not have the content of its name",
                    p.display()
                ));
            }
            b.bytes.insert(f.sha256.clone(), data);
        }
        Ok(b)
    }
}

/// The hash of the content of the bundle in `dir`: every file but those of
/// the review.
pub fn content_hash(dir: &Path) -> Done<String> {
    let mut all: Vec<PathBuf> = Vec::new();
    for d in ["", "work", "threads", "files", "notes"] {
        all.extend(in_dir(&dir.join(d))?);
    }
    let mut h = Sha256::new();
    for p in all {
        let name = p.strip_prefix(dir).unwrap_or(&p).to_string_lossy();
        if name == review::FILE || name == review::PAGE {
            continue;
        }
        let data = fs::read(&p).map_err(at(&p))?;
        h.update(format!("{}\n{}\n", name.replace('\\', "/"), sha(&data)));
    }
    Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// The files (not the folders) of a folder, by name. None if it is missing.
fn in_dir(dir: &Path) -> Done<Vec<PathBuf>> {
    let list = match fs::read_dir(dir) {
        Ok(l) => l,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(at(dir)(e)),
    };
    let mut out = Vec::new();
    for e in list {
        let p = e.map_err(at(dir))?.path();
        if p.is_file() {
            out.push(p);
        }
    }
    out.sort();
    Ok(out)
}

fn at(p: &Path) -> impl Fn(io::Error) -> Fault {
    let p = p.display().to_string();
    move |e| format!("{p}: {e}")
}

fn file_of(id: &str, end: &str) -> String {
    format!("{}.{end}", &sha(id.as_bytes())[..16])
}

fn line<T: Serialize>(v: &T) -> Done<String> {
    let mut s = serde_json::to_string(v).map_err(|e| e.to_string())?;
    s.push('\n');
    Ok(s)
}

fn write(p: &Path, data: impl AsRef<[u8]>) -> Done {
    fs::write(p, data).map_err(at(p))
}

fn write_json<T: Serialize>(p: &Path, v: &T) -> Done {
    write(
        p,
        serde_json::to_string_pretty(v).map_err(|e| e.to_string())?,
    )
}

fn read_json<T: DeserializeOwned>(p: &Path) -> Done<T> {
    let s = fs::read_to_string(p).map_err(at(p))?;
    serde_json::from_str(&s).map_err(|e| format!("{}: {e}", p.display()))
}
