//! Saving a file: its versions, the limits of a thread, and the bytes.

use std::collections::BTreeSet;

use data_encoding::BASE64;
use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};

use ether_api::file_names::clean_name;
use ether_core::Core;
use ether_core::pieces;
use ether_core::spaces::{Res, SpaceError};
use ether_data::file_kind::kind_of;
use ether_data::saved_files::{
    MAX_FILE, MAX_NAMES, MAX_THREAD, MAX_VERSIONS, SavedFile, ThreadFile,
};
use ether_data::types::Run;
use ether_data::util::{key_id, now_ms};

/// The path of the web app that shows a version.
pub fn link(space: &str, thread: &str, id: &str) -> String {
    format!("/threads/{space}/{thread}/files/{id}")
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

/// What the run reads about its save, and where the person sees the file.
pub struct Saved {
    pub text: String,
    pub link: String,
}

fn no(why: impl Into<String>) -> SpaceError {
    SpaceError::Refused(why.into())
}

/// `ether_file_save`: saves a file in the thread of `run`. The caller has
/// checked that this run may still work. `Refused` says what is wrong with the
/// file; `Unavailable` that Ether cannot store it now.
pub async fn save(app: &Core, run: &Run, args: &Value) -> Res<Saved> {
    let i: SaveCall = serde_json::from_value(args.clone())
        .map_err(|e| no(format!("the input does not fit: {e}")))?;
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
    let (space, thread) = (run.space.as_str(), run.thread.as_str());
    let call = i.call.map(|k| k.chars().take(100).collect::<String>());
    let mut pieces: Option<Vec<String>> = None;
    let mut out = Err(SpaceError::Unavailable(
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
                    || (call.is_some() && f.call == call && f.file.run == run.id))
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
                let p = pieces::save_out(app, space, thread, &bytes).await;
                let p = p.map_err(|e| {
                    eprintln!("a file of {thread}: {e}");
                    SpaceError::Unavailable(
                        "Ether cannot store the file now: try again later".into(),
                    )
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
                run: run.id.clone(),
                worker: run.worker.clone(),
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
            Err(e) => return Err(e),
        }
    }
    let made = matches!(&out, Ok((_, true, _)));
    if let (false, Some(p)) = (made, pieces) {
        pieces::drop_out(app, space, thread, p).await;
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
    Ok(Saved { text, link })
}

/// How often a save looks again after another one came first.
const TRIES: usize = 10;

fn used(files: &[SavedFile]) -> u64 {
    files.iter().map(|f| f.file.size).sum()
}

async fn remove(app: &Core, space: &str, f: &SavedFile) -> Res<()> {
    app.spaces.delete::<SavedFile>(space, &f.file.id).await?;
    pieces::drop_out(app, space, &f.file.thread, f.pieces.clone()).await;
    Ok(())
}

/// A file of the demo data (`ether seed`) and its bytes: the fields of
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
