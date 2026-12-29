//! Sends a reviewed bundle to the person's own Ether, as that person.

use std::time::Duration;

use data_encoding::BASE64;
use reqwest::Method;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::json;

use super::{Bundle, BundleItem, BundleThread, Done, ThreadHead};
use crate::client::{Api, ClientError};
use ether_api::import::{
    Counts, ImportDone, ImportFile, ImportItem, ImportMessage, ImportThread, MAX_FILE, MAX_MESSAGES,
};
use ether_api::setup::RETRY_AFTER_SECS;
use ether_data::types::{AuthorKind, Project};

/// The most bytes of messages in one request, unless one message has more.
const MAX_PART: usize = 1 << 20;
/// How often a request goes out while the store does not answer.
const TRIES: u32 = 5;

#[derive(Clone, Debug, Default)]
pub struct Options {
    /// The name, the key or the ID. None: the name in the bundle.
    pub project: Option<String>,
    /// For a new project in a team: the name or the ID of its agent.
    pub agent: Option<String>,
    pub dry_run: bool,
}

/// What an apply did, or would do.
#[derive(Clone, Debug, Default)]
pub struct Report {
    pub project: String,
    /// The project was not there.
    pub new_project: bool,
    pub threads: usize,
    pub messages: Counts,
    pub files: Counts,
    pub items: Counts,
    /// Files that did not go, and why.
    pub skipped: Vec<String>,
}

/// The body of a work item, with its labels, links and comments.
pub fn item_body(i: &BundleItem) -> String {
    let mut s = i.body.trim().to_string();
    if !i.labels.is_empty() {
        s.push_str(&format!("\n\nLabels: {}", i.labels.join(", ")));
    }
    for l in &i.links {
        s.push_str(&format!("\n\n{l}"));
    }
    for c in &i.comments {
        s.push_str(&format!("\n\n**{}** wrote:\n\n{}", c.author, c.text));
    }
    s.trim().to_string()
}

/// The notes as one thread, so that search and recall find them.
fn notes_thread(b: &Bundle) -> Option<BundleThread> {
    let first = b.threads.iter().map(|t| t.head.created).min();
    let last = b.threads.iter().map(|t| t.head.updated).max();
    let start = first.unwrap_or(b.head.made);
    let messages: Vec<ImportMessage> = b
        .notes
        .iter()
        .filter(|n| !n.text.trim().is_empty())
        .enumerate()
        .map(|(n, note)| ImportMessage {
            id: format!("notes/{}", note.name),
            author: AuthorKind::Agent,
            name: b.head.source.clone(),
            text: format!("**{}**\n\n{}", note.name, note.text.trim()),
            at: start + n as u64,
            tools: Vec::new(),
        })
        .collect();
    (!messages.is_empty()).then(|| BundleThread {
        head: ThreadHead {
            id: "notes".into(),
            title: format!("Notes from {}", b.head.source),
            created: start,
            // Just under the newest session.
            updated: last.map_or(b.head.made, |t| t.saturating_sub(1)),
            parent: None,
        },
        messages,
    })
}

/// The messages in parts that fit in one request. A thread with no messages
/// has one part.
fn parts(messages: &[ImportMessage]) -> Vec<&[ImportMessage]> {
    let mut out = Vec::new();
    let (mut from, mut bytes) = (0, 0);
    for (n, m) in messages.iter().enumerate() {
        let len = serde_json::to_string(m).map_or(0, |s| s.len());
        if n > from && (n - from >= MAX_MESSAGES || bytes + len > MAX_PART) {
            out.push(&messages[from..n]);
            (from, bytes) = (n, 0);
        }
        bytes += len;
    }
    out.push(&messages[from..]);
    out
}

/// Sends a request, again while the store does not answer: each request can
/// come twice.
async fn post<T: DeserializeOwned>(api: &Api, path: &str, body: &impl Serialize) -> Done<T> {
    let mut n = 1;
    loop {
        match api.json(Method::POST, path, Some(body)).await {
            Err(ClientError::Api { status: 503, .. } | ClientError::Http(_)) if n < TRIES => {
                tokio::time::sleep(Duration::from_secs(RETRY_AFTER_SECS)).await;
                n += 1;
            }
            r => return r.map_err(|e| e.to_string()),
        }
    }
}

/// The project of that name, key or ID.
async fn find(api: &Api, name: &str) -> Done<Option<Project>> {
    let all: Vec<Project> = api.get("/projects").await.map_err(|e| e.to_string())?;
    if let Some(p) = all.iter().find(|p| p.id == name) {
        return Ok(Some(p.clone()));
    }
    let same = |a: &str| a.eq_ignore_ascii_case(name);
    let mut hits = all.into_iter().filter(|p| same(&p.name) || same(&p.key));
    match (hits.next(), hits.next()) {
        (Some(_), Some(_)) => Err(format!(
            "more than one project has the name {name}: use the ID of the project (it is in its address)"
        )),
        (p, _) => Ok(p),
    }
}

async fn make(api: &Api, b: &Bundle, o: &Options, name: &str) -> Done<Project> {
    let (Some(repo), Some(host)) = (&b.project.repo, b.project.host) else {
        return Err(format!(
            "there is no project {name}, and the bundle does not say its repository. Make the project in Ether first, or set `repo` and `host` in project.json"
        ));
    };
    let agent = match &o.agent {
        None => None,
        Some(a) => {
            let all: Vec<serde_json::Value> =
                api.get("/agents").await.map_err(|e| e.to_string())?;
            let hit = all.iter().find(|x| {
                x["id"] == a.as_str()
                    || x["name"]
                        .as_str()
                        .is_some_and(|n| n.eq_ignore_ascii_case(a))
            });
            let id = hit.and_then(|x| x["id"].as_str().map(String::from));
            Some(id.ok_or_else(|| format!("there is no agent {a}"))?)
        }
    };
    let body = json!({
        "name": name,
        "repos": [{"host": host, "name": repo, "default_branch": b.project.default_branch}],
        "agent": agent,
    });
    // Not sent again: a second one would make a second project.
    api.json(Method::POST, "/projects", Some(&body))
        .await
        .map_err(|e| format!("the project {name} was not made: {e}"))
}

/// Writes the bundle into the project. `say` gets a line for each step.
pub async fn apply(api: &Api, b: &Bundle, o: &Options, say: &mut dyn FnMut(&str)) -> Done<Report> {
    let name = o.project.as_deref().unwrap_or(&b.project.name).trim();
    if name.is_empty() {
        return Err("name the project with --project".into());
    }
    let mut r = Report::default();
    let found = find(api, name).await?;
    r.new_project = found.is_none();
    let threads: Vec<BundleThread> = b.threads.iter().cloned().chain(notes_thread(b)).collect();
    r.threads = threads.len();
    let project = match found {
        Some(p) => p,
        // There is nothing to compare with.
        None if o.dry_run => {
            r.project = name.into();
            r.messages.added = threads.iter().map(|t| t.messages.len() as u64).sum();
            r.files.added = b.files.len() as u64;
            r.items.added = b.items.len() as u64;
            return Ok(r);
        }
        None => {
            let p = make(api, b, o, name).await?;
            say(&format!("made the project {}", p.name));
            p
        }
    };
    r.project = project.name.clone();
    let at = format!("/projects/{}/import", project.id);
    for (n, t) in threads.iter().enumerate() {
        say(&format!("thread {} of {}", n + 1, threads.len()));
        for messages in parts(&t.messages) {
            let body = ImportThread {
                kind: b.head.source.clone(),
                id: t.head.id.clone(),
                title: t.head.title.clone(),
                created: t.head.created,
                updated: t.head.updated,
                parent: t.head.parent.clone(),
                messages: messages.to_vec(),
                dry_run: o.dry_run,
            };
            let d: ImportDone = post(api, &format!("{at}/threads"), &body).await?;
            r.messages.add(d.counts);
        }
    }
    for i in &b.items {
        let body = ImportItem {
            id: i.id.clone(),
            title: i.title.clone(),
            body: item_body(i),
            state: i.state,
            created: i.created,
            updated: i.updated,
            dry_run: o.dry_run,
        };
        let d: ImportDone = post(api, &format!("{at}/work"), &body).await?;
        r.items.add(d.counts);
    }
    for (n, f) in b.files.iter().enumerate() {
        say(&format!("file {} of {}", n + 1, b.files.len()));
        let data = b
            .bytes
            .get(&f.sha256)
            .map(Vec::as_slice)
            .unwrap_or_default();
        if data.is_empty() || data.len() > MAX_FILE {
            r.skipped
                .push(format!("{}: it is empty, or larger than 5 MB", f.name));
            continue;
        }
        let body = ImportFile {
            kind: b.head.source.clone(),
            id: f.id.clone(),
            thread: f.thread.clone(),
            name: f.name.clone(),
            sha256: f.sha256.clone(),
            created: f.created,
            content: match o.dry_run {
                true => String::new(),
                false => BASE64.encode(data),
            },
            dry_run: o.dry_run,
        };
        match post::<ImportDone>(api, &format!("{at}/files"), &body).await {
            Ok(d) => r.files.add(d.counts),
            Err(e) => r.skipped.push(format!("{}: {e}", f.name)),
        }
    }
    Ok(r)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_thread_goes_in_parts() {
        let m = |n: usize, len: usize| ImportMessage {
            id: n.to_string(),
            author: AuthorKind::Agent,
            name: String::new(),
            text: "x".repeat(len),
            at: n as u64,
            tools: Vec::new(),
        };
        let sizes = |l: &[ImportMessage]| parts(l).iter().map(|p| p.len()).collect::<Vec<_>>();
        assert_eq!(sizes(&[]), [0]);
        let many: Vec<_> = (0..450).map(|n| m(n, 1)).collect();
        assert_eq!(sizes(&many), [200, 200, 50]);
        // A message over the limit goes alone.
        let big = [m(0, 10), m(1, MAX_PART + 1), m(2, 10)];
        assert_eq!(sizes(&big), [1, 1, 1]);
    }
}
