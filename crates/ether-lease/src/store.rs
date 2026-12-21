use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// The version of an object, as the store gives it (an ETag on Azure Blob, S3
/// and R2; a counter in [`MemStore`] and [`FolderStore`]).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Version(pub String);

/// The condition of a write.
#[derive(Clone, Debug)]
pub enum Cond {
    /// Write only if the object does not exist.
    IfAbsent,
    /// Write only if the object still has this version.
    IfMatch(Version),
}

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    /// The condition did not hold: another writer changed the object first.
    #[error("conflict: the object changed")]
    Conflict,
    #[error("io: {0}")]
    Io(#[from] io::Error),
}

/// An object store with conditional writes. The referee and the store bucket
/// are both behind this interface.
pub trait ObjectStore {
    fn get(
        &self,
        key: &str,
    ) -> impl Future<Output = Result<Option<(Vec<u8>, Version)>, StoreError>>;

    fn put(
        &self,
        key: &str,
        data: &[u8],
        cond: Cond,
    ) -> impl Future<Output = Result<Version, StoreError>>;

    /// The keys that start with `prefix`, sorted. Keys use only ASCII letters,
    /// digits and `-`, `_`, `.` and `/`.
    fn list(&self, prefix: &str) -> impl Future<Output = Result<Vec<String>, StoreError>>;
}

type Objects = Arc<Mutex<HashMap<String, (Vec<u8>, u64)>>>;

/// An object store in memory, for tests. Clones share the same objects.
#[derive(Clone, Default)]
pub struct MemStore {
    inner: Objects,
}

impl MemStore {
    pub fn new() -> Self {
        Self::default()
    }
}

impl ObjectStore for MemStore {
    async fn get(&self, key: &str) -> Result<Option<(Vec<u8>, Version)>, StoreError> {
        let map = self.inner.lock().expect("lock");
        Ok(map
            .get(key)
            .map(|(d, v)| (d.clone(), Version(v.to_string()))))
    }

    async fn put(&self, key: &str, data: &[u8], cond: Cond) -> Result<Version, StoreError> {
        let mut map = self.inner.lock().expect("lock");
        let next = match (map.get(key), &cond) {
            (None, Cond::IfAbsent) => 1,
            (Some((_, v)), Cond::IfMatch(want)) if v.to_string() == want.0 => v + 1,
            _ => return Err(StoreError::Conflict),
        };
        map.insert(key.to_string(), (data.to_vec(), next));
        Ok(Version(next.to_string()))
    }

    async fn list(&self, prefix: &str) -> Result<Vec<String>, StoreError> {
        let map = self.inner.lock().expect("lock");
        let mut keys: Vec<String> = map
            .keys()
            .filter(|k| k.starts_with(prefix))
            .cloned()
            .collect();
        keys.sort();
        Ok(keys)
    }
}

/// An object store in a local folder (a disk, or a NAS share that supports
/// file locks). Each object is a file. A lock file per key makes the
/// conditional write atomic.
#[derive(Clone)]
pub struct FolderStore {
    root: PathBuf,
}

impl FolderStore {
    pub fn new(root: impl Into<PathBuf>) -> io::Result<Self> {
        let root = root.into();
        fs::create_dir_all(&root)?;
        Ok(Self { root })
    }

    fn path(&self, key: &str, ext: &str) -> PathBuf {
        // Keys use '/' as a separator; keep them flat and safe in one folder.
        let safe: String = key
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' {
                    c
                } else {
                    '~'
                }
            })
            .collect();
        self.root.join(format!("{safe}.{ext}"))
    }

    fn lock(&self, key: &str) -> io::Result<File> {
        let f = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(self.path(key, "lock"))?;
        f.lock()?;
        Ok(f)
    }

    fn read_version(path: &Path) -> io::Result<Option<u64>> {
        match fs::read_to_string(path) {
            Ok(s) => Ok(s.trim().parse().ok()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    fn write_atomic(path: &Path, data: &[u8]) -> io::Result<()> {
        let t0 = std::time::Instant::now();
        let tmp = path.with_extension("tmp");
        let mut f = File::create(&tmp)?;
        let c = t0.elapsed();
        f.write_all(data)?;
        let w = t0.elapsed();
        f.sync_all()?;
        let sy = t0.elapsed();
        drop(f);
        let r = fs::rename(&tmp, path);
        let all = t0.elapsed();
        if all.as_millis() >= 200 {
            eprintln!("DIAG write_atomic {} create {c:?} write {w:?} sync {sy:?} rename-done {all:?}", path.display());
        }
        r
    }
}

impl FolderStore {
    /// Deletes an object, if it is there.
    pub fn delete(&self, key: &str) -> io::Result<()> {
        let _guard = self.lock(key)?;
        for ext in ["ver", "obj"] {
            match fs::remove_file(self.path(key, ext)) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
                _ => {}
            }
        }
        Ok(())
    }
}

/// The calls of [`ObjectStore`], as plain blocking calls: they take a file
/// lock, read and write files and sync them to the disk. An async caller
/// runs them on a thread that may block (`tokio::task::spawn_blocking`),
/// not on a runtime worker: on a slow disk a sync takes a second or more,
/// and a blocked worker holds up the other tasks it would run, such as the
/// renewals of the leases.
impl FolderStore {
    pub fn get_blocking(&self, key: &str) -> Result<Option<(Vec<u8>, Version)>, StoreError> {
        let t0 = std::time::Instant::now();
        let _guard = self.lock(key)?;
        let lw = t0.elapsed();
        let _d = Diag(t0, lw, format!("get {key}"));
        let Some(v) = Self::read_version(&self.path(key, "ver"))? else {
            return Ok(None);
        };
        let mut data = Vec::new();
        File::open(self.path(key, "obj"))?.read_to_end(&mut data)?;
        Ok(Some((data, Version(v.to_string()))))
    }

    pub fn put_blocking(&self, key: &str, data: &[u8], cond: Cond) -> Result<Version, StoreError> {
        let t0 = std::time::Instant::now();
        let _guard = self.lock(key)?;
        let lw = t0.elapsed();
        let _d = Diag(t0, lw, format!("put {key}"));
        let ver_path = self.path(key, "ver");
        let next = match (Self::read_version(&ver_path)?, &cond) {
            (None, Cond::IfAbsent) => 1,
            (Some(v), Cond::IfMatch(want)) if v.to_string() == want.0 => v + 1,
            _ => return Err(StoreError::Conflict),
        };
        // The data first, then the version: a reader holds the same lock, so it
        // never sees one without the other.
        Self::write_atomic(&self.path(key, "obj"), data)?;
        Self::write_atomic(&ver_path, next.to_string().as_bytes())?;
        Ok(Version(next.to_string()))
    }

    pub fn list_blocking(&self, prefix: &str) -> Result<Vec<String>, StoreError> {
        // A key is in the folder when its version file is. The file name maps
        // '/' to '~', and keys use no other character that maps to '~'.
        let mut keys = Vec::new();
        for entry in fs::read_dir(&self.root)? {
            let name = entry?.file_name();
            let Some(stem) = name.to_str().and_then(|n| n.strip_suffix(".ver")) else {
                continue;
            };
            let key = stem.replace('~', "/");
            if key.starts_with(prefix) {
                keys.push(key);
            }
        }
        keys.sort();
        Ok(keys)
    }
}

/// Runs on the caller's thread: see the blocking calls above for a store
/// that an async runtime uses.
impl ObjectStore for FolderStore {
    async fn get(&self, key: &str) -> Result<Option<(Vec<u8>, Version)>, StoreError> {
        self.get_blocking(key)
    }

    async fn put(&self, key: &str, data: &[u8], cond: Cond) -> Result<Version, StoreError> {
        self.put_blocking(key, data, cond)
    }

    async fn list(&self, prefix: &str) -> Result<Vec<String>, StoreError> {
        self.list_blocking(prefix)
    }
}

struct Diag(std::time::Instant, std::time::Duration, String);
impl Drop for Diag {
    fn drop(&mut self) {
        let all = self.0.elapsed();
        if all.as_millis() >= 200 {
            eprintln!("DIAG folder {} lock-wait {:?} total {all:?}", self.2, self.1);
        }
    }
}
