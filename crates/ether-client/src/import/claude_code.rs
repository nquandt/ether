//! The converter for Claude Code: a project folder with one JSONL file per
//! session, a folder per session with the transcripts of its subagents, and a
//! `memory` folder.
//!
//! The format is not documented, and it changes: what this reads is what
//! real sessions have. A record that it does not know is left out.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use data_encoding::BASE64;
use serde_json::{Value, json};

use super::clean::{self, Finding, Paths};
use super::{Bundle, BundleThread, Done, FORMAT, Head, Note, ProjectInfo, ThreadHead, at};
use ether_api::import::{ImportMessage, MAX_FILE};
use ether_data::parts::ToolLine;
use ether_data::types::{AuthorKind, GitHost};
use ether_data::util::{cut, sha};

/// The name of the source, and of who wrote the agent messages.
pub const SOURCE: &str = "Claude Code";
/// The start of every source ID.
const ID: &str = "claude-code";

/// The most characters of a message, a command and an output.
const MAX_TEXT: usize = 100_000;
const MAX_COMMAND: usize = 4_000;
const MAX_OUTPUT: usize = 10_000;
/// A message with more tool lines goes on in a next one.
const MAX_TOOLS: usize = 100;

#[derive(Clone, Copy, Debug, Default)]
pub struct Options {
    /// Keep the outputs of the tools.
    pub tool_output: bool,
    /// Keep the pictures in the outputs of the tools.
    pub screenshots: bool,
    /// Remove what may be personal too.
    pub redact_all: bool,
}

/// Reads the project folder `dir` and makes a clean bundle.
pub fn convert(dir: &Path, o: Options, now: u64) -> Done<(Bundle, Vec<Finding>)> {
    let mut sessions: Vec<PathBuf> = Vec::new();
    for e in fs::read_dir(dir).map_err(at(dir))? {
        let p = e.map_err(at(dir))?.path();
        if p.extension().is_some_and(|x| x == "jsonl") && p.is_file() {
            sessions.push(p);
        }
    }
    sessions.sort();
    if sessions.is_empty() {
        return Err(format!(
            "{} has no sessions (*.jsonl). Give the folder of one project, for example ~/.claude/projects/<project>",
            dir.display()
        ));
    }
    let mut c = Converter {
        o,
        b: Bundle::default(),
        left: BTreeMap::new(),
        folder: None,
    };
    for p in &sessions {
        c.session(p)?;
    }
    c.b.threads
        .sort_by_key(|t| (t.head.created, t.head.id.clone()));
    c.notes(&dir.join("memory"))?;
    let folder = c.folder.clone();
    c.b.project = project(folder.as_deref());
    c.b.head = Head {
        format: FORMAT,
        source: SOURCE.into(),
        converter: format!("ether {}", env!("CARGO_PKG_VERSION")),
        made: now,
        left_out: c
            .left
            .iter()
            .map(|(what, n)| format!("{what}: {n}"))
            .collect(),
    };
    let home = std::env::home_dir().map(|h| h.display().to_string());
    let paths = Paths::new(folder.as_deref(), home.as_deref());
    c.b.each_text(&mut |_, s| paths.cut(s));
    let found = clean::bundle(&mut c.b, o.redact_all);
    Ok((c.b, found))
}

/// The project of the working folder: its Git remote tells the repository.
fn project(folder: Option<&str>) -> ProjectInfo {
    let mut p = ProjectInfo::default();
    let Some(folder) = folder else { return p };
    p.name = folder
        .rsplit(['/', '\\'])
        .find(|x| !x.is_empty())
        .unwrap_or("project")
        .into();
    let git = |args: &[&str]| {
        let mut c = std::process::Command::new("git");
        let o = c.args(["-C", folder]).args(args).output().ok()?;
        let text = String::from_utf8_lossy(&o.stdout).trim().to_string();
        (o.status.success() && !text.is_empty()).then_some(text)
    };
    if let Some((host, repo)) = git(&["remote", "get-url", "origin"]).and_then(|u| repo_of(&u)) {
        p.repo = Some(repo);
        p.host = Some(host);
        p.default_branch = git(&["symbolic-ref", "--short", "refs/remotes/origin/HEAD"])
            .and_then(|b| b.strip_prefix("origin/").map(String::from));
    }
    p
}

/// The host and the repository of a Git remote.
fn repo_of(url: &str) -> Option<(GitHost, String)> {
    let url = url.trim_end_matches('/');
    let url = url.strip_suffix(".git").unwrap_or(url);
    // `https://user@host/path`, `ssh://git@host/path` or `git@host:path`.
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    let rest = rest.split_once('@').map_or(rest, |(_, r)| r);
    let (host, path) = rest.split_once(['/', ':'])?;
    let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
    match (host.to_ascii_lowercase().as_str(), parts.as_slice()) {
        ("github.com", [owner, name]) => Some((GitHost::Github, format!("{owner}/{name}"))),
        ("dev.azure.com", [org, project, "_git", repo])
        | ("ssh.dev.azure.com", ["v3", org, project, repo]) => {
            Some((GitHost::AzureDevops, format!("{org}/{project}/{repo}")))
        }
        _ => None,
    }
}

struct Converter {
    o: Options,
    b: Bundle,
    /// What was left out, and how often.
    left: BTreeMap<&'static str, usize>,
    /// The working folder of the first session that names one.
    folder: Option<String>,
}

/// What a transcript is.
struct Script<'a> {
    /// The source ID of its thread.
    id: String,
    parent: Option<String>,
    title: Option<String>,
    /// Who works in it.
    name: String,
    /// The threads that the tool calls of this transcript started.
    children: &'a HashMap<String, String>,
}

impl Converter {
    fn session(&mut self, file: &Path) -> Done {
        let session = file
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .to_string();
        let id = format!("{ID}:{session}");
        // The subagents name the tool call that started them.
        let mut children: HashMap<String, String> = HashMap::new();
        let mut subs = Vec::new();
        let dir = file.with_extension("").join("subagents");
        for p in super::in_dir(&dir)? {
            let name = p.file_name().unwrap_or_default().to_string_lossy();
            let Some(agent) = name.strip_suffix(".jsonl") else {
                continue;
            };
            let meta: Value = fs::read_to_string(dir.join(format!("{agent}.meta.json")))
                .ok()
                .and_then(|s| serde_json::from_str(&s).ok())
                .unwrap_or_default();
            let child = format!("{id}/{agent}");
            if let Some(call) = meta["toolUseId"].as_str() {
                children.insert(call.into(), child.clone());
            }
            subs.push((p.clone(), child, meta));
        }
        self.script(
            file,
            &Script {
                id: id.clone(),
                parent: None,
                title: None,
                name: SOURCE.into(),
                children: &children,
            },
        )?;
        for (p, child, meta) in subs {
            let kind = meta["agentType"].as_str().unwrap_or("subagent");
            self.script(
                &p,
                &Script {
                    id: child,
                    parent: Some(id.clone()),
                    title: meta["description"].as_str().map(String::from),
                    name: format!("{SOURCE} ({kind})"),
                    children: &children,
                },
            )?;
        }
        Ok(())
    }

    fn script(&mut self, file: &Path, s: &Script<'_>) -> Done {
        let text = fs::read_to_string(file).map_err(at(file))?;
        let mut records: Vec<Value> = Vec::new();
        let mut broken = 0;
        for l in text.lines().filter(|l| !l.trim().is_empty()) {
            match serde_json::from_str(l) {
                Ok(v) => records.push(v),
                // The last line of a session that works can be half.
                Err(_) => broken += 1,
            }
        }
        drop(text);
        if broken > 0 {
            *self.left.entry("lines that are not JSON").or_default() += broken;
        }
        if self.folder.is_none() {
            self.folder = records
                .iter()
                .find_map(|r| r["cwd"].as_str())
                .map(String::from);
        }
        let sub = s.parent.is_some();
        let taken_back: HashSet<String> = records
            .iter()
            .flat_map(|r| r["retractedMessageUuids"].as_array().into_iter().flatten())
            .filter_map(|v| v.as_str().map(String::from))
            .collect();
        let results = results_of(&records);
        let mut t = Thread {
            out: Vec::new(),
            open: None,
            last: 0,
        };
        let mut title = s.title.clone();
        let mut named = false;
        let mut seen: BTreeSet<String> = BTreeSet::new();
        for r in &records {
            match r["type"].as_str() {
                Some("custom-title") => {
                    if let Some(x) = r["customTitle"].as_str() {
                        title = Some(x.into());
                        named = true;
                    }
                    continue;
                }
                Some("ai-title") if !named => {
                    if let Some(x) = r["aiTitle"].as_str() {
                        title = Some(x.into());
                    }
                    continue;
                }
                _ => {}
            }
            let (Some(uuid), Some(time)) = (r["uuid"].as_str(), ms_of(&r["timestamp"])) else {
                continue;
            };
            // Old sessions have the records of a subagent in their own file.
            if taken_back.contains(uuid)
                || !seen.insert(uuid.into())
                || (!sub && r["isSidechain"] == true)
            {
                continue;
            }
            let id = format!("{}/{uuid}", s.id);
            match r["type"].as_str() {
                Some("assistant") => self.assistant(r, s, &results, &mut t, &id, time),
                Some("user") => self.user(r, s, &mut t, &id, time),
                Some("attachment") => {
                    let a = &r["attachment"];
                    if a["type"] == "queued_command"
                        && a["isMeta"] != true
                        && matches!(a["commandMode"].as_str(), None | Some("prompt"))
                        && matches!(a["origin"]["kind"].as_str(), None | Some("human"))
                    {
                        self.person(&a["prompt"], s, &mut t, &id, time);
                    }
                }
                Some("system") if r["subtype"] == "compact_boundary" => {
                    let text =
                        "The conversation was made shorter here: the agent went on with a summary.";
                    t.put(&id, AuthorKind::System, "", text, time);
                }
                _ => {}
            }
        }
        t.close();
        if t.out.is_empty() {
            *self.left.entry("sessions with no messages").or_default() += 1;
            return Ok(());
        }
        let first = t
            .out
            .iter()
            .find(|m| !m.text.trim().is_empty())
            .map(|m| ether_data::util::title_of(&m.text));
        self.b.threads.push(BundleThread {
            head: ThreadHead {
                id: s.id.clone(),
                title: title
                    .filter(|x| !x.trim().is_empty())
                    .or(first)
                    .unwrap_or_else(|| "Session".into()),
                created: t.out[0].at,
                updated: t.last,
                parent: s.parent.clone(),
            },
            messages: t.out,
        });
        Ok(())
    }

    fn assistant(
        &mut self,
        r: &Value,
        s: &Script<'_>,
        results: &HashMap<String, &Value>,
        t: &mut Thread,
        id: &str,
        time: u64,
    ) {
        if r["isApiErrorMessage"] == true {
            return;
        }
        for (n, b) in blocks(&r["message"]["content"]).into_iter().enumerate() {
            match b["type"].as_str() {
                Some("text") => {
                    let text = b["text"].as_str().unwrap_or_default().trim();
                    if !text.is_empty() {
                        t.say(&nth(id, n), &s.name, text, time);
                    }
                }
                Some("tool_use") => {
                    let call = b["id"].as_str().unwrap_or_default();
                    let result = results.get(call).copied();
                    let name = b["name"].as_str().unwrap_or("tool");
                    let input = &b["input"];
                    match name {
                        "AskUserQuestion" => {
                            self.question(input, result, s, t, &nth(id, n), time);
                            continue;
                        }
                        // The report of a subagent to the one that started it.
                        "SubagentHandback" => {
                            if let Some(m) = input["message"].as_str() {
                                t.say(&nth(id, n), &s.name, m, time);
                                continue;
                            }
                        }
                        _ => {}
                    }
                    self.shown_files(name, input, r["cwd"].as_str(), s, call, time);
                    let line = self.tool(name, input, result, s, call, time);
                    t.tool(&nth(id, n), &s.name, line, time);
                }
                Some("thinking" | "redacted_thinking") => {
                    *self.left.entry("thinking").or_default() += 1;
                }
                _ => {}
            }
        }
    }

    fn user(&mut self, r: &Value, s: &Script<'_>, t: &mut Thread, id: &str, time: u64) {
        if r["isMeta"] == true || r["isCompactSummary"] == true {
            return;
        }
        // Older sessions have no origin.
        if matches!(r["origin"]["kind"].as_str(), None | Some("human")) {
            self.person(&r["message"]["content"], s, t, id, time);
        }
    }

    /// A prompt, with its pictures.
    fn person(&mut self, content: &Value, s: &Script<'_>, t: &mut Thread, id: &str, time: u64) {
        let mut text = String::new();
        for b in blocks(content) {
            match b["type"].as_str() {
                Some("text") => {
                    let part = own_words(b["text"].as_str().unwrap_or_default());
                    if !part.is_empty() {
                        if !text.is_empty() {
                            text.push_str("\n\n");
                        }
                        text.push_str(&part);
                    }
                }
                Some("image") => {
                    if let Some(name) = self.picture(&b, "picture", s, id, time) {
                        if !text.is_empty() {
                            text.push_str("\n\n");
                        }
                        text.push_str(&format!("[{name}]"));
                    }
                }
                _ => {}
            }
        }
        if text.is_empty() {
            return;
        }
        // The first message of a subagent is of the agent that started it.
        match &s.parent {
            Some(_) => t.put(id, AuthorKind::Agent, SOURCE, &text, time),
            None => t.put(id, AuthorKind::Person, "", &text, time),
        }
    }

    /// Keeps a picture of a content block as a file. Returns its name.
    fn picture(
        &mut self,
        b: &Value,
        what: &str,
        s: &Script<'_>,
        id: &str,
        time: u64,
    ) -> Option<String> {
        let data = BASE64
            .decode(b["source"]["data"].as_str()?.as_bytes())
            .ok()?;
        let end = match b["source"]["media_type"].as_str()? {
            "image/png" => "png",
            "image/jpeg" => "jpg",
            "image/gif" => "gif",
            "image/webp" => "webp",
            _ => return None,
        };
        let hash = sha(&data);
        let name = format!("{what}-{}.{end}", &hash[..8]);
        let id = format!("{id}/{}", &hash[..16]);
        self.b.add_file(&id, &s.id, &name, time, data);
        Some(name)
    }

    /// The files that a tool call showed to the person, read from the disk:
    /// the transcript does not hold them.
    fn shown_files(
        &mut self,
        name: &str,
        input: &Value,
        cwd: Option<&str>,
        s: &Script<'_>,
        call: &str,
        time: u64,
    ) {
        let str_of = |v: &Value| v.as_str().map(String::from);
        let paths: Vec<String> = if name.ends_with("__publish_files") || name == "SendUserFile" {
            let list = input["files"].as_array().into_iter().flatten();
            list.filter_map(|f| str_of(f).or_else(|| str_of(&f["path"])))
                .collect()
        } else if name == "Artifact" {
            str_of(&input["file_path"]).into_iter().collect()
        } else if name.ends_with("__publish_version") {
            // This call has the page in it.
            if let Some(html) = input["content"].as_str() {
                let title = input["title"].as_str().unwrap_or("page");
                let id = format!("{}/{call}", s.id);
                let data = html.as_bytes().to_vec();
                self.b
                    .add_file(&id, &s.id, &format!("{title}.html"), time, data);
            }
            return;
        } else {
            return;
        };
        for p in paths {
            let full = cwd.map_or_else(|| PathBuf::from(&p), |c| Path::new(c).join(&p));
            let id = format!("{}/{call}/{p}", s.id);
            match fs::metadata(&full) {
                Ok(m) if m.len() > MAX_FILE as u64 => {
                    *self.left.entry("files over 5 MB").or_default() += 1;
                }
                Ok(m) if m.is_file() => match fs::read(&full) {
                    Ok(data) => self.b.add_file(&id, &s.id, &p, time, data),
                    Err(_) => *self.left.entry("files that did not open").or_default() += 1,
                },
                _ => *self.left.entry("files that are gone").or_default() += 1,
            }
        }
    }

    fn tool(
        &mut self,
        name: &str,
        input: &Value,
        result: Option<&Value>,
        s: &Script<'_>,
        call: &str,
        time: u64,
    ) -> ToolLine {
        let (title, command) = title_of(name, input);
        let mut line = ToolLine {
            title,
            command,
            failed: false,
            size: 0,
            output: None,
            thread: s.children.get(call).cloned(),
        };
        let Some(result) = result else { return line };
        line.failed = result["is_error"] == true;
        let mut text = String::new();
        for b in blocks(&result["content"]) {
            match b["type"].as_str() {
                Some("text") => {
                    let t = b["text"].as_str().unwrap_or_default();
                    line.size += t.len() as u64;
                    if self.o.tool_output {
                        text.push_str(t);
                        text.push('\n');
                    }
                }
                Some("image") => {
                    let id = format!("{}/{call}", s.id);
                    if self.o.screenshots {
                        self.picture(&b, "screenshot", s, &id, time);
                    } else {
                        *self.left.entry("pictures in tool outputs").or_default() += 1;
                    }
                }
                _ => {}
            }
        }
        if self.o.tool_output {
            let text = text.trim();
            line.output = (!text.is_empty()).then(|| cut(text, MAX_OUTPUT));
        } else if line.size > 0 {
            *self.left.entry("tool outputs").or_default() += 1;
        }
        line
    }

    /// A structured question is a message of the agent, and its answer one of
    /// the person.
    fn question(
        &mut self,
        input: &Value,
        result: Option<&Value>,
        s: &Script<'_>,
        t: &mut Thread,
        id: &str,
        time: u64,
    ) {
        let answers = result.map(|r| &r["answers"]);
        let list = input["questions"].as_array().into_iter().flatten();
        for (n, q) in list.enumerate() {
            let asked = q["question"].as_str().unwrap_or_default();
            let mut text = format!("**Question:** {asked}");
            for o in q["options"].as_array().into_iter().flatten() {
                let label = o["label"].as_str().unwrap_or_default();
                match o["description"].as_str().filter(|d| !d.is_empty()) {
                    Some(d) => text.push_str(&format!("\n- {label}: {d}")),
                    None => text.push_str(&format!("\n- {label}")),
                }
            }
            t.put(
                &format!("{id}/q{n}"),
                AuthorKind::Agent,
                &s.name,
                &text,
                time,
            );
            if let Some(a) = answers.and_then(|a| a[asked].as_str()) {
                t.put(&format!("{id}/a{n}"), AuthorKind::Person, "", a, time);
            }
        }
    }

    fn notes(&mut self, dir: &Path) -> Done {
        for p in super::in_dir(dir)? {
            let name = p.file_name().unwrap_or_default().to_string_lossy();
            if name.ends_with(".md") {
                self.b.notes.push(Note {
                    name: name.to_string(),
                    text: fs::read_to_string(&p).map_err(at(&p))?,
                });
            }
        }
        Ok(())
    }
}

/// The messages of a thread while the converter reads it.
struct Thread {
    out: Vec<ImportMessage>,
    /// The message of the agent that still gets text and tool lines.
    open: Option<ImportMessage>,
    last: u64,
}

impl Thread {
    /// Rising times keep the order of the source.
    fn time(&mut self, time: u64) -> u64 {
        self.last = time.max(self.last + 1);
        self.last
    }

    fn close(&mut self) {
        self.out.extend(self.open.take());
    }

    fn put(&mut self, id: &str, author: AuthorKind, name: &str, text: &str, time: u64) {
        self.close();
        let at = self.time(time);
        self.out.push(ImportMessage {
            id: id.into(),
            author,
            name: name.into(),
            text: cut(text, MAX_TEXT),
            at,
            tools: Vec::new(),
        });
    }

    /// Text of the agent. After a tool call it is a new message.
    fn say(&mut self, id: &str, name: &str, text: &str, time: u64) {
        if let Some(m) = &mut self.open
            && m.tools.is_empty()
        {
            m.text = cut(&format!("{}\n\n{text}", m.text), MAX_TEXT);
            return;
        }
        self.put(id, AuthorKind::Agent, name, text, time);
        self.open = self.out.pop();
    }

    fn tool(&mut self, id: &str, name: &str, line: ToolLine, time: u64) {
        if self
            .open
            .as_ref()
            .is_none_or(|m| m.tools.len() >= MAX_TOOLS)
        {
            self.put(id, AuthorKind::Agent, name, "", time);
            self.open = self.out.pop();
        }
        if let Some(m) = &mut self.open {
            m.tools.push(line);
        }
    }
}

fn nth(id: &str, n: usize) -> String {
    match n {
        0 => id.into(),
        n => format!("{id}.{n}"),
    }
}

/// The result of each tool call, by the ID of the call, with the answers of a
/// question.
fn results_of(records: &[Value]) -> HashMap<String, &Value> {
    let mut out = HashMap::new();
    for r in records.iter().filter(|r| r["type"] == "user") {
        let list = r["message"]["content"].as_array().into_iter().flatten();
        for b in list.filter(|b| b["type"] == "tool_result") {
            if let Some(id) = b["tool_use_id"].as_str() {
                let answers = r["toolUseResult"]["answers"].is_object();
                out.insert(
                    id.to_string(),
                    if answers { &r["toolUseResult"] } else { b },
                );
            }
        }
    }
    out
}

/// Content is one text or a list of blocks.
fn blocks(v: &Value) -> Vec<Cow<'_, Value>> {
    match v {
        Value::Array(l) => l.iter().map(Cow::Borrowed).collect(),
        Value::String(s) => vec![Cow::Owned(json!({"type": "text", "text": s}))],
        _ => Vec::new(),
    }
}

/// The time of a record: ISO 8601 with a zone.
fn ms_of(v: &Value) -> Option<u64> {
    use time::format_description::well_known::Rfc3339;
    let t = time::OffsetDateTime::parse(v.as_str()?, &Rfc3339).ok()?;
    u64::try_from(t.unix_timestamp_nanos() / 1_000_000).ok()
}

/// The blocks that Claude Code puts into a prompt for the model.
const INSERTED: &[&str] = &[
    "system-reminder",
    "task-notification",
    "local-command-caveat",
    "local-command-stdout",
    "local-command-stderr",
    "command-message",
    "command-args",
    "command-name",
    "artifact-view-context",
    "ide_opened_file",
    "ide_selection",
];

/// What the person wrote, without what the program put in.
fn own_words(text: &str) -> String {
    let mut s = text.to_string();
    for tag in INSERTED {
        let (open, close) = (format!("<{tag}"), format!("</{tag}>"));
        while let Some(a) = s.find(&open) {
            // `<system-reminders>` is another word.
            let next = s[a + open.len()..].chars().next();
            if !matches!(next, Some('>' | ' ' | '/' | '\n')) {
                break;
            }
            let end = match (s[a..].find(&close), s[a..].find("/>")) {
                (Some(e), _) => a + e + close.len(),
                (None, Some(e)) => a + e + 2,
                (None, None) => break,
            };
            s.replace_range(a..end, "");
        }
    }
    s.trim().to_string()
}

/// The first line of `s`, cut.
fn first(s: &str, max: usize) -> String {
    cut(s.trim().lines().next().unwrap_or_default().trim(), max)
}

/// What a tool call did, in the words that Ether has for the steps of a run
/// (the web app reads them, see `web/src/lib/feed.ts`), and the whole
/// command of a shell.
fn title_of(name: &str, input: &Value) -> (String, Option<String>) {
    let s = |k: &str| input[k].as_str().unwrap_or_default();
    let any = |ks: &[&str]| {
        ks.iter()
            .map(|k| s(k))
            .find(|v| !v.trim().is_empty())
            .unwrap_or_default()
            .to_string()
    };
    let title = match name {
        "Bash" | "PowerShell" => {
            let whole = s("command").trim();
            let title = format!("Ran `{}`", first(whole, 79));
            return (title, Some(cut(whole, MAX_COMMAND)));
        }
        "Read" => format!("Read {}", s("file_path")),
        "Write" => format!("Wrote {}", s("file_path")),
        "Edit" | "MultiEdit" => format!("Edited {}", s("file_path")),
        "NotebookEdit" => format!("Edited {}", s("notebook_path")),
        "Grep" | "Glob" => format!("Searched {}", first(s("pattern"), 120)),
        "WebSearch" => format!("Searched the web: {}", first(s("query"), 120)),
        "WebFetch" => format!("Opened {}", first(s("url"), 200)),
        "Agent" | "Task" => format!(
            "Started a subagent: {}",
            first(&any(&["description", "prompt"]), 120)
        ),
        _ => {
            // `mcp__server__tool`.
            let name = name.strip_prefix("mcp__").unwrap_or(name);
            let name = name.replace("__", ": ").replace('_', " ");
            let what = any(&[
                "description",
                "query",
                "url",
                "path",
                "file_path",
                "action",
                "skill",
                "title",
                "name",
            ]);
            match what.is_empty() {
                true => name,
                false => format!("{name}: {}", first(&what, 120)),
            }
        }
    };
    (title, None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    /// A session as Claude Code writes it: the shapes, with made-up text.
    fn write(dir: &Path, name: &str, records: &[Value]) {
        let text: Vec<String> = records.iter().map(Value::to_string).collect();
        let p = dir.join(name);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, text.join("\n")).unwrap();
    }

    fn rec(kind: &str, uuid: &str, sec: u32, more: Value) -> Value {
        let mut v = json!({
            "type": kind, "uuid": uuid, "isSidechain": false,
            "timestamp": format!("2026-12-01T10:00:{sec:02}.000Z"),
            "cwd": "/work/none-such/palette",
        });
        for (k, x) in more.as_object().unwrap() {
            v[k] = x.clone();
        }
        v
    }

    fn says(uuid: &str, sec: u32, block: Value) -> Value {
        rec(
            "assistant",
            uuid,
            sec,
            json!({"message": {"content": [block]}}),
        )
    }

    fn result(uuid: &str, sec: u32, call: &str, content: Value, bad: bool) -> Value {
        rec(
            "user",
            uuid,
            sec,
            json!({"message": {"content": [
                {"type": "tool_result", "tool_use_id": call, "content": content, "is_error": bad}
            ]}}),
        )
    }

    const PNG: &[u8] = &[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 1, 2];

    fn sample(dir: &Path) {
        let image = json!({"type": "image", "source": {
            "type": "base64", "media_type": "image/png", "data": BASE64.encode(PNG)}});
        let use_ = |id: &str, name: &str, input: Value| json!({"type": "tool_use", "id": id, "name": name, "input": input});
        write(
            dir,
            "s1.jsonl",
            &[
                json!({"type": "mode", "mode": "x"}),
                rec(
                    "user",
                    "u0",
                    0,
                    json!({"isMeta": true, "message": {"content": "hidden"}}),
                ),
                rec(
                    "user",
                    "u1",
                    1,
                    json!({"origin": {"kind": "human"}, "message": {"content":
                    "<system-reminder>not mine</system-reminder>Make the palette. My mail is ana@example.com"}}),
                ),
                says(
                    "a1",
                    2,
                    json!({"type": "thinking", "thinking": "secret thoughts"}),
                ),
                says("a2", 3, json!({"type": "text", "text": "I look first."})),
                says("a3", 3, json!({"type": "text", "text": "Then I build."})),
                says(
                    "a4",
                    4,
                    use_(
                        "t1",
                        "Bash",
                        json!({"command": "ls /work/none-such/palette/src\necho done"}),
                    ),
                ),
                result(
                    "r1",
                    5,
                    "t1",
                    json!([{"type": "text", "text": "a.rs\n"}, image]),
                    false,
                ),
                says(
                    "a5",
                    6,
                    use_("t2", "Agent", json!({"description": "Read the docs"})),
                ),
                result("r2", 7, "t2", json!([{"type": "text", "text": "ok"}]), true),
                rec(
                    "attachment",
                    "q1",
                    8,
                    json!({"attachment": {"type": "queued_command",
                    "commandMode": "prompt", "origin": {"kind": "human"},
                    "prompt": [{"type": "text", "text": "Use blue"}, image]}}),
                ),
                rec(
                    "attachment",
                    "q2",
                    8,
                    json!({"attachment": {"type": "queued_command",
                    "origin": {"kind": "unclassified"}, "isMeta": true, "prompt": "hidden"}}),
                ),
                rec("system", "c1", 9, json!({"subtype": "compact_boundary"})),
                rec(
                    "user",
                    "u2",
                    9,
                    json!({"isCompactSummary": true, "message": {"content": "hidden"}}),
                ),
                says(
                    "a6",
                    10,
                    use_(
                        "t3",
                        "AskUserQuestion",
                        json!({"questions": [
                    {"question": "Which blue?", "options": [{"label": "Light", "description": "soft"}]}]}),
                    ),
                ),
                rec(
                    "user",
                    "r3",
                    11,
                    json!({"toolUseResult": {"answers": {"Which blue?": "Light"}},
                    "message": {"content": [{"type": "tool_result", "tool_use_id": "t3", "content": "x"}]}}),
                ),
                says("a7", 12, json!({"type": "text", "text": "Taken back"})),
                rec(
                    "user",
                    "u3",
                    13,
                    json!({"isMeta": true, "retractedMessageUuids": ["a7"],
                    "message": {"content": "hidden"}}),
                ),
                json!({"type": "ai-title", "aiTitle": "First title"}),
                json!({"type": "ai-title", "aiTitle": "Make the palette"}),
            ],
        );
        write(
            dir,
            "s1/subagents/agent-7.jsonl",
            &[
                rec(
                    "user",
                    "x1",
                    6,
                    json!({"isSidechain": true, "message": {"content": "Read them"}}),
                ),
                rec(
                    "assistant",
                    "x2",
                    7,
                    json!({"isSidechain": true, "message": {"content": [
                    use_("t9", "SubagentHandback", json!({"message": "The docs say blue"}))]}}),
                ),
            ],
        );
        fs::write(
            dir.join("s1/subagents/agent-7.meta.json"),
            json!({"agentType": "Explore", "description": "Read the docs", "toolUseId": "t2"})
                .to_string(),
        )
        .unwrap();
        fs::create_dir_all(dir.join("memory")).unwrap();
        fs::write(dir.join("memory/MEMORY.md"), "- [Blue](blue.md)").unwrap();
    }

    #[test]
    fn a_session_becomes_a_readable_thread() {
        let tmp = TempDir::new().unwrap();
        sample(tmp.path());
        let (b, found) = convert(tmp.path(), Options::default(), 1).unwrap();
        assert_eq!(b.project.name, "palette");
        assert_eq!(b.threads.len(), 2);
        let t = &b.threads[0];
        assert_eq!(t.head.title, "Make the palette");
        assert_eq!(t.head.id, "claude-code:s1");
        let got: Vec<(AuthorKind, &str, usize)> = t
            .messages
            .iter()
            .map(|m| (m.author, m.text.as_str(), m.tools.len()))
            .collect();
        let picture = b.files[0].name.clone();
        let blue = format!("Use blue\n\n[{picture}]");
        assert_eq!(
            got,
            [
                (
                    AuthorKind::Person,
                    "Make the palette. My mail is ana@example.com",
                    0
                ),
                (AuthorKind::Agent, "I look first.\n\nThen I build.", 2),
                (AuthorKind::Person, blue.as_str(), 0),
                (
                    AuthorKind::System,
                    "The conversation was made shorter here: the agent went on with a summary.",
                    0
                ),
                (
                    AuthorKind::Agent,
                    "**Question:** Which blue?\n- Light: soft",
                    0
                ),
                (AuthorKind::Person, "Light", 0),
            ]
        );
        assert!(t.messages.windows(2).all(|w| w[0].at < w[1].at));
        let tools = &t.messages[1].tools;
        assert_eq!(tools[0].title, "Ran `ls src`");
        assert_eq!(tools[0].command.as_deref(), Some("ls src\necho done"));
        assert_eq!((tools[0].size, tools[0].output.as_deref()), (5, None));
        assert!(!tools[0].failed && tools[1].failed);
        // The helper is a thread of its own, and its line links to it.
        let child = &b.threads[1];
        assert_eq!(tools[1].thread.as_ref(), Some(&child.head.id));
        assert_eq!(child.head.parent.as_deref(), Some("claude-code:s1"));
        assert_eq!(child.messages[1].text, "The docs say blue");
        assert_eq!(child.messages[1].name, "Claude Code (Explore)");
        // One picture of the person; the one in the output is left out.
        assert_eq!(b.files.len(), 1);
        assert_eq!(b.bytes[&b.files[0].sha256], PNG);
        assert!(
            b.head
                .left_out
                .contains(&"pictures in tool outputs: 1".into())
        );
        assert_eq!(b.notes[0].name, "MEMORY.md");
        // The address is listed and stays.
        assert_eq!(found.len(), 1);
        assert_eq!(
            (found[0].kind.as_str(), found[0].removed),
            ("email address", false)
        );
        assert!(!format!("{b:?}").contains("hidden"));
    }

    #[test]
    fn the_options_keep_more() {
        let tmp = TempDir::new().unwrap();
        sample(tmp.path());
        let o = Options {
            tool_output: true,
            screenshots: true,
            redact_all: true,
        };
        let (b, found) = convert(tmp.path(), o, 1).unwrap();
        let tools = &b.threads[0].messages[1].tools;
        assert_eq!(tools[0].output.as_deref(), Some("a.rs"));
        assert_eq!(b.files.len(), 2);
        assert!(found[0].removed);
        assert!(!format!("{b:?}").contains("ana@example.com"));
    }

    #[test]
    fn a_bundle_comes_back_from_the_disk() {
        let tmp = TempDir::new().unwrap();
        sample(tmp.path());
        let (b, _) = convert(tmp.path(), Options::default(), 1).unwrap();
        let out = tmp.path().join("bundle");
        b.save(&out).unwrap();
        let hash = super::super::content_hash(&out).unwrap();
        let back = Bundle::load(&out).unwrap();
        // The order of the hash map and of the disk does not matter.
        back.save(&out).unwrap();
        assert_eq!(super::super::content_hash(&out).unwrap(), hash);
        assert_eq!(back.threads[0].messages, b.threads[0].messages);
        assert_eq!(back.bytes, b.bytes);
        // A folder with other files stays as it is.
        let other = tmp.path().join("memory");
        assert!(b.save(&other).unwrap_err().contains("other files"));
        assert!(other.join("MEMORY.md").exists());
    }

    #[test]
    fn the_repository_comes_from_the_remote() {
        let gh = Some((GitHost::Github, "acme/app".to_string()));
        assert_eq!(repo_of("https://github.com/acme/app.git"), gh);
        assert_eq!(repo_of("git@github.com:acme/app.git"), gh);
        let ado = Some((GitHost::AzureDevops, "acme/web/api".to_string()));
        assert_eq!(repo_of("https://acme@dev.azure.com/acme/web/_git/api"), ado);
        assert_eq!(repo_of("git@ssh.dev.azure.com:v3/acme/web/api"), ado);
        assert_eq!(repo_of("https://git.example.com/a/b"), None);
    }
}
