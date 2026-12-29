//! The bytes of the files of a thread, as pieces in the bucket: the files that
//! a run saved for people, and the plain pieces of its step files.
//!
//! All of them are under one prefix for each thread, so [`forget`] removes them
//! with it. In a sealed store each piece is sealed with the key of its space.

use std::io::ErrorKind;

use ether_data::saved_files::SavedFile;
use ether_data::util::random_hex;
use ether_lease::{Cond, ObjectStore, StoreError};
use futures_util::StreamExt;

use crate::Core;
use crate::seal::{SEALED, is_clear, is_ref};
use crate::spaces::{Res, SpaceError};

/// The largest piece (`PIECE` in the runner).
pub const MAX_PIECE: usize = 1 << 20;

/// Deletes at the same time.
const DELETES: usize = 8;

/// Where the pieces of a thread are; none for IDs that are no object key.
pub fn prefix(space: &str, thread: &str) -> Option<String> {
    let ok = |s: &str| {
        !s.is_empty()
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    };
    (ok(space) && ok(thread)).then(|| format!("files/{space}/{thread}/"))
}

/// Stores a piece that is not sealed for its owner: sealed with the key of
/// its space where the store is sealed.
pub async fn store_plain(app: &Core, space: &str, at: &str, data: &[u8]) -> Result<(), String> {
    if let Some(why) = app.spaces.locked() {
        return Err(why.to_string());
    }
    let sealed = match app.spaces.sealer(space) {
        Some(s) => {
            let at = format!("{at}{SEALED}");
            let data = s.seal(&at, data)?;
            Some((at, data))
        }
        None => None,
    };
    let (at, data) = match &sealed {
        Some((at, data)) => (at.as_str(), data.as_slice()),
        None => (at, data),
    };
    // A move of the store copies its keys: no new one meanwhile.
    let _gate = app.spaces.gate.read().await;
    let put = app.spaces.bucket().put(at, data, Cond::IfAbsent).await;
    put.map(|_| ()).map_err(|e| e.to_string())
}

/// Reads a piece that is not sealed for its owner: the object that is
/// sealed with the space's key, or the clear one from before; None if it is
/// not there. The clear one may get its seal between the two reads, so the
/// sealed one is read once more.
pub async fn read_plain(app: &Core, space: &str, at: &str) -> Result<Option<Vec<u8>>, String> {
    let bucket = app.spaces.bucket();
    let sealed = format!("{at}{SEALED}");
    let sealer = app.spaces.sealer(space);
    let mut order = vec![at, &sealed];
    if sealer.is_some() {
        order.insert(0, &sealed);
    }
    for key in order {
        let got = bucket.get(key).await.map_err(|e| e.to_string())?;
        let Some((data, _)) = got else { continue };
        if key == at {
            return Ok(Some(data));
        }
        // Not "missing": the piece is there for a node with the key.
        return match &sealer {
            Some(s) => s.open(key, data).map(Some).map_err(|e| e.to_string()),
            None => Err("a saved file is encrypted, and this node has no key yet".into()),
        };
    }
    Ok(None)
}

/// Where the pieces of the files are that a run saved for people (see
/// [`SavedFile`]). They are under the prefix of the thread, so
/// [`forget`] removes them with it, but not right under it, so the sweep
/// of a run leaves them, in an earlier version too.
fn out_prefix(space: &str, thread: &str) -> Option<String> {
    prefix(space, thread).map(|p| p + "out/")
}

/// Stores the bytes of a file that a run saved: the refs of its pieces. If
/// one piece fails, none stays.
pub async fn save_out(
    app: &Core,
    space: &str,
    thread: &str,
    data: &[u8],
) -> Result<Vec<String>, String> {
    let prefix = out_prefix(space, thread).ok_or("no place for the thread")?;
    let mut refs: Vec<String> = Vec::new();
    for piece in data.chunks(MAX_PIECE) {
        let r = format!("p{}", random_hex(16));
        if let Err(e) = store_plain(app, space, &format!("{prefix}{r}"), piece).await {
            // The failed one too: its answer may be lost.
            refs.push(r);
            drop_out(app, space, thread, refs).await;
            return Err(e);
        }
        refs.push(r);
    }
    Ok(refs)
}

/// The bytes of a file that a run saved; None if a piece is gone.
pub async fn read_out(
    app: &Core,
    space: &str,
    thread: &str,
    refs: &[String],
) -> Result<Option<Vec<u8>>, String> {
    let prefix = out_prefix(space, thread).ok_or("no place for the thread")?;
    let mut out = Vec::new();
    for r in refs {
        if !is_ref(r) {
            return Ok(None);
        }
        match read_plain(app, space, &format!("{prefix}{r}")).await? {
            Some(d) => out.extend(d),
            None => return Ok(None),
        }
    }
    Ok(Some(out))
}

/// Removes the pieces of a file that a run saved. What fails stays until
/// the thread goes.
pub async fn drop_out(app: &Core, space: &str, thread: &str, refs: Vec<String>) {
    if let Some(prefix) = out_prefix(space, thread) {
        delete(app, &prefix, refs).await;
    }
}

pub async fn delete(app: &Core, prefix: &str, refs: impl IntoIterator<Item = String>) {
    let bucket = app.spaces.bucket();
    let bucket = &bucket;
    let sealing = app.spaces.sealing_on();
    futures_util::stream::iter(refs.into_iter().filter(|r| is_ref(r)))
        .for_each_concurrent(DELETES, |r| async move {
            // The clear object first: see `store_key::seal_piece`.
            let clear = format!("{prefix}{r}");
            let sealed = (sealing && is_clear(&clear)).then(|| format!("{clear}{SEALED}"));
            for key in std::iter::once(clear).chain(sealed) {
                // What stays goes with the next sweep.
                if let Err(e) = bucket.delete(&key).await {
                    eprintln!("step files: delete a piece: {e}");
                }
            }
        })
        .await;
}

/// Removes every piece of a thread, when the thread is deleted. A store
/// credential with no right to delete does not hold the thread: its pieces
/// stay in the bucket, and the log says so.
pub async fn forget(app: &Core, space: &str, thread: &str) -> Res<()> {
    let Some(prefix) = prefix(space, thread) else {
        return Ok(());
    };
    let bucket = app.spaces.bucket();
    let failed = |e: StoreError| SpaceError::Unavailable(format!("the thread's files: {e}"));
    for k in bucket.list(&prefix).await.map_err(failed)? {
        match bucket.delete(&k).await {
            Err(StoreError::Io(e)) if e.kind() == ErrorKind::PermissionDenied => {
                eprintln!("step files: the files of a deleted thread stay in the store: {e}");
                return Ok(());
            }
            r => r.map_err(failed)?,
        }
    }
    Ok(())
}

/// Removes the records of all files of a thread, when the thread is deleted.
/// [`forget`] removes their bytes.
pub async fn forget_saved(app: &Core, space: &str, thread: &str) -> Res<()> {
    for f in app.spaces.every::<SavedFile>(space, Some(thread)).await? {
        app.spaces.delete::<SavedFile>(space, &f.file.id).await?;
    }
    Ok(())
}
