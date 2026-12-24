//! Files that a run saves for people: a page, a picture, a report. The
//! thread shows them, with their versions.
//!
//! A run gives a path in its sandbox to `ether_file_save`; the runner reads
//! the file and sends its bytes with the call. The record of each version is
//! an object of the thread; the bytes are pieces in the bucket, next to the
//! step files of the thread (see [`crate::step_files`]).
//!
//! What a run saves is untrusted. The node looks at the bytes to say what a
//! file is, and [`content`] serves it so that nothing in it runs as Ether:
//! see [`policy`].

use std::collections::BTreeSet;
use std::sync::Arc;

use axum::Json;
use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, header};
use axum::response::Response;
use data_encoding::BASE64;
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use utoipa::{IntoParams, ToSchema};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use crate::api::{ApiError, Fail, Me, R, S, not_found, readable_thread};
use crate::app::{App, key_id, now_ms};
use crate::model::Obj;
use crate::spaces::{Res, SpaceError};
use crate::step_files;
use crate::tools::access::Caller;
use crate::tools::types::ToolResult;
use crate::tools::{No, Out, done, input, no};

/// The capability of a node that serves the files of a thread. A leader of
/// an earlier version does not get these requests (see [`crate::forward`]).
pub const CAP_FILES: &str = "files/1";

/// The largest file (`MAX_SAVED` in the runner).
pub const MAX_FILE: usize = 10 << 20;
/// All files of a thread together, with their versions.
pub const MAX_THREAD: u64 = 100 << 20;
/// The most files of a thread. Versions do not count.
pub const MAX_NAMES: usize = 100;
/// The versions that stay of a file: the oldest go.
pub const MAX_VERSIONS: usize = 20;
/// The longest file name, in characters.
const MAX_NAME: usize = 120;

/// What a file is: how the web app shows it. The node finds it in the bytes;
/// the end of the name only says which kind of text it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum FileKind {
    /// PNG, JPEG, GIF or WebP.
    Image,
    /// A drawing that can hold a program, as a page can.
    Svg,
    Html,
    Markdown,
    Json,
    Text,
    Pdf,
    /// Only for download.
    #[serde(other)]
    Other,
}

/// One version of a file that a run saved for people.
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct ThreadFile {
    pub id: String,
    pub thread: String,
    /// The run that saved it.
    pub run: String,
    /// The name of who saved it: the agent, or the Assistant.
    pub worker: String,
    /// The same name in the same thread is the same file.
    pub name: String,
    /// 1 for the first version of this name.
    pub version: u32,
    pub kind: FileKind,
    /// The media type that the node found in the bytes.
    pub content_type: String,
    pub size: u64,
    /// SHA-256 of the bytes, in hex.
    pub sha256: String,
    pub created: u64,
}

/// A version as the node keeps it.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SavedFile {
    #[serde(flatten)]
    pub file: ThreadFile,
    /// Where the bytes are (see [`step_files::read_out`]).
    #[serde(default)]
    pub pieces: Vec<String>,
    /// The tool call that saved it.
    #[serde(default)]
    pub call: Option<String>,
}

impl Obj for SavedFile {
    const KIND: &'static str = "savedfile";
    fn id(&self) -> &str {
        &self.file.id
    }
    fn parent(&self) -> Option<&str> {
        Some(&self.file.thread)
    }
    fn sort(&self) -> i64 {
        self.file.created as i64
    }
}

/// The path of the web app that shows a version.
pub fn link(space: &str, thread: &str, id: &str) -> String {
    format!("/threads/{space}/{thread}/files/{id}")
}

// ---- What a file is ----

/// The kind of a file and its media type, from the bytes. A picture is one
/// only by its own first bytes, whatever its name says.
pub fn kind_of(name: &str, data: &[u8]) -> (FileKind, &'static str) {
    let image = match data {
        [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, ..] => Some("image/png"),
        [0xff, 0xd8, 0xff, ..] => Some("image/jpeg"),
        [b'G', b'I', b'F', b'8', b'7' | b'9', b'a', ..] => Some("image/gif"),
        [
            b'R',
            b'I',
            b'F',
            b'F',
            _,
            _,
            _,
            _,
            b'W',
            b'E',
            b'B',
            b'P',
            ..,
        ] => Some("image/webp"),
        _ => None,
    };
    if let Some(t) = image {
        return (FileKind::Image, t);
    }
    if data.starts_with(b"%PDF-") {
        return (FileKind::Pdf, "application/pdf");
    }
    let Some(text) = std::str::from_utf8(data).ok().filter(|t| !t.contains('\0')) else {
        return (FileKind::Other, "application/octet-stream");
    };
    let end = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase());
    let begin: String = text
        .trim_start_matches('\u{feff}')
        .trim_start()
        .chars()
        .take(500)
        .collect::<String>()
        .to_ascii_lowercase();
    let html = (FileKind::Html, "text/html; charset=utf-8");
    let svg = (FileKind::Svg, "image/svg+xml");
    match end.as_deref() {
        Some("html" | "htm" | "xhtml") => html,
        Some("svg") => svg,
        Some("md" | "markdown") => (FileKind::Markdown, "text/markdown; charset=utf-8"),
        Some("json") => (FileKind::Json, "application/json"),
        // Some other text, or no end: the text says it.
        _ if begin.starts_with("<!doctype html") || begin.starts_with("<html") => html,
        _ if begin.starts_with("<svg")
            || (begin.starts_with("<?xml") && begin.contains("<svg")) =>
        {
            svg
        }
        _ => (FileKind::Text, "text/plain; charset=utf-8"),
    }
}

/// A file name that is safe to show, to save and to put in a header: the last
/// part of a path, with no hidden or control character and none that a system
/// does not take.
pub fn clean_name(s: &str) -> String {
    let last = s.rsplit(['/', '\\']).next().unwrap_or_default();
    let name: String = crate::tools::act::clean(last)
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '|' | '?' | '*' | '\n' | '\t' => ' ',
            c => c,
        })
        .collect();
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    let name = name.trim_matches(['.', ' ']);
    let (stem, end) = match name.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() && e.chars().count() <= 16 => (s, format!(".{e}")),
        _ => (name, String::new()),
    };
    let room = MAX_NAME - end.chars().count();
    let stem: String = stem.chars().take(room).collect();
    let stem = stem.trim_end();
    // Names of devices on Windows, with any end.
    let first = stem.split('.').next().unwrap_or_default().to_uppercase();
    let device = matches!(first.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || first
            .strip_prefix("COM")
            .or(first.strip_prefix("LPT"))
            .is_some_and(|n| n.chars().count() == 1 && n != "0");
    match (stem.is_empty(), device) {
        (true, _) => format!("file{end}"),
        (_, true) => format!("_{stem}{end}"),
        _ => format!("{stem}{end}"),
    }
}

fn size(bytes: u64) -> String {
    match bytes {
        0..1024 => format!("{bytes} bytes"),
        1024..1_048_576 => format!("{} KB", bytes.div_ceil(1024)),
        _ => format!("{:.1} MB", bytes as f64 / 1_048_576.0),
    }
}

fn sha(data: &[u8]) -> String {
    let sha = Sha256::digest(data);
    sha.iter().map(|b| format!("{b:02x}")).collect()
}

// ---- Saving ----

/// The whole input of `ether_file_save`. The model gives `path` and `name`;
/// the runner puts in the rest, and replaces what the model wrote there.
#[derive(Deserialize)]
struct SaveCall {
    path: String,
    #[serde(default)]
    name: Option<String>,
    /// The bytes, as base64.
    #[serde(default)]
    data: Option<String>,
    /// The ID of the call in the runner: the same one when it comes again.
    #[serde(default)]
    call: Option<String>,
}

/// `ether_file_save`: saves a file in the thread of the run.
pub async fn save(app: &App, c: &Caller, args: &Value) -> Out<Value> {
    let i: SaveCall = input(args)?;
    let Some(data) = i.data else {
        return Err(no(
            "the file did not come with the call. Call ether_file_save directly, not through ether_tool_call. If it still fails, the sandbox has an older version of Ether: a new thread gets the new one",
        ));
    };
    // Before the decoding: base64 has 4 characters for 3 bytes.
    let large = || {
        no(format!(
            "the file is too large: at most {} for one file. Save a smaller one",
            size(MAX_FILE as u64)
        ))
    };
    if data.len() > MAX_FILE.div_ceil(3) * 4 {
        return Err(large());
    }
    let bytes = BASE64
        .decode(data.as_bytes())
        .map_err(|_| no("the content of the file is not base64"))?;
    drop(data);
    if bytes.len() > MAX_FILE {
        return Err(large());
    }
    if bytes.is_empty() {
        return Err(no("the file is empty"));
    }
    let given = i.name.as_deref().filter(|n| !n.trim().is_empty());
    let name = clean_name(given.unwrap_or(&i.path));
    let (kind, content_type) = kind_of(&name, &bytes);
    let sha = sha(&bytes);
    let (space, thread) = (c.run.space.as_str(), c.run.thread.as_str());
    let call = i.call.map(|k| k.chars().take(100).collect::<String>());
    let mut pieces: Option<Vec<String>> = None;
    let mut out = Err(No::Error(
        "other files came at the same time: try again".into(),
    ));
    // Another run call can save the same name at the same time: then this one
    // is the next version, or the same content.
    for _ in 0..TRIES {
        let all = app.spaces.every::<SavedFile>(space, Some(thread)).await?;
        let mut mine: Vec<&SavedFile> = all.iter().filter(|f| f.file.name == name).collect();
        mine.sort_by_key(|f| f.file.version);
        let last = mine.last().copied();
        let again = mine.iter().rev().copied().find(|f| {
            f.file.sha256 == sha
                && (last.is_some_and(|l| l.file.id == f.file.id)
                    || (call.is_some() && f.call == call && f.file.run == c.run.id))
        });
        if let Some(f) = again {
            // Pieces of a write of this call that lost its answer stay.
            out = Ok((f.clone(), pieces.as_ref() == Some(&f.pieces), used(&all)));
            break;
        }
        // The oldest versions make room.
        let old: Vec<SavedFile> = match mine.len() >= MAX_VERSIONS {
            true => mine[..=mine.len() - MAX_VERSIONS]
                .iter()
                .map(|f| (*f).clone())
                .collect(),
            false => Vec::new(),
        };
        let names: BTreeSet<&str> = all.iter().map(|f| f.file.name.as_str()).collect();
        if last.is_none() && names.len() >= MAX_NAMES {
            out = Err(no(format!(
                "this thread has {MAX_NAMES} files, and that is the most. Save a new version of one of them: use its name"
            )));
            break;
        }
        let total = used(&all) - used(&old) + bytes.len() as u64;
        if total > MAX_THREAD {
            out = Err(no(format!(
                "the files of this thread have {}, and {} is the most: there is no room for {} more",
                size(used(&all)),
                size(MAX_THREAD),
                size(bytes.len() as u64)
            )));
            break;
        }
        // The bytes first: a record always has its content.
        let refs = match &pieces {
            Some(p) => p.clone(),
            None => {
                let p = step_files::save_out(app, space, thread, &bytes).await;
                let p = p.map_err(|e| {
                    eprintln!("a file of {thread}: {e}");
                    No::Error("Ether cannot store the file now: try again later".into())
                })?;
                pieces.insert(p).clone()
            }
        };
        let version = last.map_or(1, |f| f.file.version + 1);
        let id = key_id("sf", &[thread, &name, &version.to_string()]);
        let new = SavedFile {
            file: ThreadFile {
                id,
                thread: thread.into(),
                run: c.run.id.clone(),
                worker: c.run.worker.clone(),
                name: name.clone(),
                version,
                kind,
                content_type: content_type.into(),
                size: bytes.len() as u64,
                sha256: sha.clone(),
                created: now_ms(),
            },
            pieces: refs,
            call: call.clone(),
        };
        match app.spaces.insert(space, &new).await {
            Ok(()) => {
                for f in &old {
                    remove(app, space, f).await?;
                }
                out = Ok((new, true, total));
                break;
            }
            // Another call made this version: look again.
            Err(SpaceError::Refused(_)) => {}
            // It may be written: the pieces stay, and go with the thread.
            Err(e) => return Err(e.into()),
        }
    }
    let made = matches!(&out, Ok((_, true, _)));
    if let (false, Some(p)) = (made, pieces) {
        step_files::drop_out(app, space, thread, p).await;
    }
    let (f, made, total) = out?;
    let f = f.file;
    let text = match made {
        true => format!(
            "Saved {} as version {} ({}). The person sees it in this thread. The files of this thread have {} of {} now; one file can have {}.",
            f.name,
            f.version,
            size(f.size),
            size(total),
            size(MAX_THREAD),
            size(MAX_FILE as u64)
        ),
        false => format!(
            "{} has this content already: version {} stays, and there is no new version.",
            f.name, f.version
        ),
    };
    let link = link(space, thread, &f.id);
    Ok(done(ToolResult::Ok, text, Some(link)))
}

/// How often a save looks again after another one came first.
const TRIES: usize = 10;

fn used(files: &[SavedFile]) -> u64 {
    files.iter().map(|f| f.file.size).sum()
}

async fn remove(app: &App, space: &str, f: &SavedFile) -> Res<()> {
    app.spaces.delete::<SavedFile>(space, &f.file.id).await?;
    step_files::drop_out(app, space, &f.file.thread, f.pieces.clone()).await;
    Ok(())
}

/// Removes the records of all files of a thread, when the thread is deleted.
/// [`step_files::forget`] removes their bytes.
pub async fn forget(app: &App, space: &str, thread: &str) -> Res<()> {
    for f in app.spaces.every::<SavedFile>(space, Some(thread)).await? {
        app.spaces.delete::<SavedFile>(space, &f.file.id).await?;
    }
    Ok(())
}

/// A file of the demo data (see [`crate::seed`]) and its bytes: the fields of
/// a [`ThreadFile`] that a script can say, and `content` as base64. What the
/// file is comes from the bytes, as in a real save.
pub fn demo(mut data: Value) -> Result<(SavedFile, Vec<u8>), String> {
    let content = data["content"].as_str().unwrap_or_default();
    let bytes = BASE64
        .decode(content.as_bytes())
        .map_err(|_| "the content is not base64")?;
    if bytes.is_empty() || bytes.len() > MAX_FILE {
        return Err("the content is empty or too large".into());
    }
    let name = clean_name(data["name"].as_str().unwrap_or_default());
    let (kind, content_type) = kind_of(&name, &bytes);
    data["name"] = name.into();
    data["kind"] = serde_json::to_value(kind).expect("a kind serializes");
    data["content_type"] = content_type.into();
    data["size"] = bytes.len().into();
    data["sha256"] = sha(&bytes).into();
    data["pieces"] = Value::Array(Vec::new());
    let f = serde_json::from_value(data).map_err(|e| e.to_string())?;
    Ok((f, bytes))
}

// ---- The API ----

pub fn routes() -> OpenApiRouter<Arc<App>> {
    OpenApiRouter::new()
        .routes(routes!(list))
        .routes(routes!(content))
}

/// The files that the runs of a thread saved for people, the oldest first:
/// one entry for each version. Who can read the thread can read them.
#[utoipa::path(get, path = "/s/{space}/threads/{id}/files", tag = "threads",
    params(("space" = String, Path), ("id" = String, Path)),
    responses((status = 200, body = Vec<ThreadFile>), (status = 403, body = ApiError), (status = 404, body = ApiError)))]
async fn list(
    State(app): S,
    Me(p): Me,
    Path((space, id)): Path<(String, String)>,
) -> R<Vec<ThreadFile>> {
    let thread = readable_thread(&app, &p, &space, &id).await?;
    let all = app.spaces.every::<SavedFile>(&space, Some(&thread.id));
    Ok(Json(all.await?.into_iter().map(|f| f.file).collect()))
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ContentQuery {
    /// Any value: the browser saves the file and does not show it.
    pub download: Option<String>,
    /// Any value: the person chose to run the scripts of this page. It counts
    /// only in the frame of the web app.
    pub scripts: Option<String>,
}

/// The content of one version. It is untrusted: a page runs in a sandbox
/// with no origin and no network, and most kinds are only for download.
#[utoipa::path(get, path = "/s/{space}/threads/{id}/files/{file}/content", tag = "threads",
    params(("space" = String, Path), ("id" = String, Path), ("file" = String, Path), ContentQuery),
    responses((status = 200, body = String, content_type = "application/octet-stream"), (status = 403, body = ApiError), (status = 404, body = ApiError)))]
async fn content(
    State(app): S,
    Me(p): Me,
    Path((space, id, file)): Path<(String, String, String)>,
    Query(q): Query<ContentQuery>,
    headers: HeaderMap,
) -> Result<Response, Fail> {
    let thread = readable_thread(&app, &p, &space, &id).await?;
    let f = app.spaces.get::<SavedFile>(&space, &file).await?;
    let f = f
        .filter(|f| f.file.thread == thread.id)
        .ok_or_else(|| not_found("file"))?;
    let data = step_files::read_out(&app, &space, &thread.id, &f.pieces).await;
    let data = data
        .map_err(|e| {
            eprintln!("a file of {}: {e}", thread.id);
            SpaceError::Unavailable("Ether cannot read this file now".into())
        })?
        .ok_or_else(|| not_found("file"))?;
    let framed = headers.get("sec-fetch-dest").is_some_and(|d| d == "iframe");
    let scripts = q.scripts.is_some() && framed;
    Ok(answer(&f.file, data, q.download.is_some(), scripts))
}

/// The parts of the policy that each answer has: no origin of Ether, no
/// program, no network, no form, and only Ether may show it in a frame.
const CLOSED: &str = "default-src 'none'; style-src 'unsafe-inline'; img-src data:; font-src data:; \
     base-uri 'none'; form-action 'none'; frame-ancestors 'self'; webrtc 'block'; ";

/// The content security policy of a file. `sandbox` with no
/// `allow-same-origin` takes away the origin, so no cookie, no storage and no
/// call to the API.
///
/// Only a page gets to run its own scripts, only after the person chose it,
/// and only in the frame of the web app: there the policy of the app stops a
/// page that goes to another address (`frame-src`). It is a choice because
/// browsers have no rule yet that stops WebRTC (they do not know `webrtc`
/// here): a script can send what is in its page that way.
fn policy(kind: FileKind, scripts: bool) -> String {
    match (kind, scripts) {
        (FileKind::Html, true) => {
            format!("{CLOSED}script-src 'unsafe-inline'; media-src data:; sandbox allow-scripts")
        }
        _ => format!("{CLOSED}sandbox"),
    }
}

/// What `filename*` keeps as it is (RFC 8187).
const KEEP: &AsciiSet = &NON_ALPHANUMERIC.remove(b'-').remove(b'.').remove(b'_');

fn disposition(name: &str, inline: bool) -> String {
    let plain: String = name
        .chars()
        .map(|c| match c {
            '"' | '\\' | '%' => '_',
            c if c.is_ascii_graphic() || c == ' ' => c,
            _ => '_',
        })
        .collect();
    format!(
        "{}; filename=\"{plain}\"; filename*=UTF-8''{}",
        if inline { "inline" } else { "attachment" },
        utf8_percent_encode(name, KEEP)
    )
}

fn answer(f: &ThreadFile, data: Vec<u8>, download: bool, scripts: bool) -> Response {
    let shown = matches!(f.kind, FileKind::Image | FileKind::Svg | FileKind::Html);
    // Of a record that another version of Ether wrote, only what this one
    // finds in the bytes counts.
    let (kind, content_type) = kind_of(&f.name, &data);
    let inline = shown && kind == f.kind && !download;
    let mut res = Response::new(Body::from(data));
    let h = res.headers_mut();
    let mut set = |k: header::HeaderName, v: &str| {
        // Names have only visible characters here; see `disposition`.
        if let Ok(v) = HeaderValue::from_str(v) {
            h.insert(k, v);
        }
    };
    set(header::CONTENT_TYPE, content_type);
    set(
        header::CONTENT_DISPOSITION,
        &disposition(&clean_name(&f.name), inline),
    );
    set(header::CONTENT_SECURITY_POLICY, &policy(kind, scripts));
    set(header::X_CONTENT_TYPE_OPTIONS, "nosniff");
    // Each open asks again: the person may have lost the thread.
    set(header::CACHE_CONTROL, "no-store");
    set(header::VARY, "cookie, sec-fetch-dest");
    set(header::REFERRER_POLICY, "no-referrer");
    set(header::X_DNS_PREFETCH_CONTROL, "off");
    set(
        header::HeaderName::from_static("cross-origin-resource-policy"),
        "same-origin",
    );
    res
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_only_a_name() {
        for (from, to) in [
            ("out/report.html", "report.html"),
            ("../../etc/passwd", "passwd"),
            ("C:\\Users\\x\\a.txt", "a.txt"),
            ("..", "file"),
            ("", "file"),
            ("a/", "file"),
            (".env", "env"),
            ("a\r\nSet-Cookie: x=1.txt", "a Set-Cookie x=1.txt"),
            ("in\u{202e}gnp.exe", "ingnp.exe"),
            ("a\"b<c>.png", "a b c.png"),
            ("nul.txt", "_nul.txt"),
            ("COM1", "_COM1"),
            ("COM10.txt", "COM10.txt"),
            ("Übersicht 2026.md", "Übersicht 2026.md"),
        ] {
            assert_eq!(clean_name(from), to, "{from:?}");
            assert_eq!(clean_name(to), to, "{to:?} stays");
        }
        let long = clean_name(&format!("{}.html", "é".repeat(500)));
        assert_eq!(long.chars().count(), MAX_NAME);
        assert!(long.ends_with(".html"));
    }

    #[test]
    fn the_bytes_say_what_a_file_is() {
        use FileKind::*;
        let png = b"\x89PNG\r\n\x1a\nrest".as_slice();
        for (name, data, kind) in [
            ("a.png", png, Image),
            ("a.html", png, Image),
            ("a.jpg", b"\xff\xd8\xff\xe0", Image),
            ("a.gif", b"GIF89a..", Image),
            ("a.webp", b"RIFF\x01\x02\x03\x04WEBPVP8 ", Image),
            // A page with the name of a picture is a page.
            ("a.png", b"<!DOCTYPE html><script>1</script>", Html),
            ("a.png", b"just text", Text),
            ("a.png", b"\x00\x01", Other),
            ("page.HTM", b"hello", Html),
            ("a.svg", b"<svg/>", Svg),
            ("a.txt", b"\xef\xbb\xbf <?xml version='1.0'?><svg/>", Svg),
            ("a.md", b"# Hi", Markdown),
            ("a.json", b"{}", Json),
            ("a.pdf", b"%PDF-1.7\n\xff", Pdf),
            ("a.pdf", b"hello", Text),
            ("a", b"\xff\xfe\x00", Other),
        ] {
            assert_eq!(kind_of(name, data).0, kind, "{name} {data:?}");
        }
    }

    fn head(name: &str, data: &[u8], download: bool, scripts: bool) -> (String, String, String) {
        let (kind, content_type) = kind_of(name, data);
        let f = ThreadFile {
            id: "sf_1".into(),
            thread: "th_1".into(),
            run: "r_1".into(),
            worker: "Rook".into(),
            name: name.into(),
            version: 1,
            kind,
            content_type: content_type.into(),
            size: data.len() as u64,
            sha256: String::new(),
            created: 0,
        };
        let r = answer(&f, data.to_vec(), download, scripts);
        let get = |k: &str| r.headers()[k].to_str().unwrap().to_string();
        assert_eq!(get("x-content-type-options"), "nosniff");
        assert_eq!(get("cache-control"), "no-store");
        assert!(!get("content-security-policy").contains("allow-same-origin"));
        assert!(get("content-security-policy").starts_with("default-src 'none'"));
        (
            get("content-type"),
            get("content-disposition"),
            get("content-security-policy"),
        )
    }

    #[test]
    fn a_page_runs_its_scripts_only_by_choice() {
        let (t, d, csp) = head("a.html", b"<p>", false, true);
        assert_eq!(t, "text/html; charset=utf-8");
        assert!(d.starts_with("inline; "), "{d}");
        assert!(csp.ends_with("sandbox allow-scripts"), "{csp}");
        let (_, _, csp) = head("a.html", b"<p>", false, false);
        assert!(csp.ends_with("; sandbox"), "{csp}");
        assert!(!csp.contains("script-src"), "{csp}");
        // A drawing never runs them.
        let (_, d, csp) = head("a.svg", b"<svg/>", false, true);
        assert!(d.starts_with("inline; ") && csp.ends_with("; sandbox"));
    }

    #[test]
    fn everything_else_is_a_download() {
        for (name, data) in [
            ("a.md", b"# a".as_slice()),
            ("a.json", b"{}"),
            ("a.txt", b"a"),
            ("a.pdf", b"%PDF-1.7"),
            ("a.zip", b"PK\x03\x04\xff\x00"),
        ] {
            let (_, d, csp) = head(name, data, false, true);
            assert!(d.starts_with("attachment; "), "{name}: {d}");
            assert!(csp.ends_with("; sandbox"), "{name}: {csp}");
        }
        let (_, d, _) = head("a.html", b"<p>", true, true);
        assert!(d.starts_with("attachment; "), "{d}");
        let d = disposition("Ü %b.txt", false);
        assert_eq!(
            d,
            "attachment; filename=\"_ _b.txt\"; filename*=UTF-8''%C3%9C%20%25b.txt"
        );
    }

    #[test]
    fn a_kind_of_a_later_version_is_only_for_download() {
        let k: FileKind = serde_json::from_str("\"movie\"").unwrap();
        assert_eq!(k, FileKind::Other);
    }

    /// The runner refuses a file that is too large before it reads it: both
    /// say the same limit.
    #[test]
    fn the_runner_has_the_same_limit() {
        let src = include_str!("../../../runner/src/saved.ts");
        assert!(src.contains("export const MAX_SAVED = 10 * 1024 * 1024;"));
        assert_eq!(MAX_FILE, 10 * 1024 * 1024);
    }
}
