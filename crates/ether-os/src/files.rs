//! Files and folders that only the current user can read, program files and
//! links.

use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

/// Makes a new file that only the current user can read (mode 0600). On
/// Windows the file takes the access list of its folder: keep the folder in
/// the user's profile.
fn create_private(path: &Path) -> io::Result<File> {
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    opts.open(path)
}

/// A file with a lock ([`File::try_lock`]) that is free again at the drop.
///
/// The close of the file alone does not do that on Unix: a program that
/// starts at this moment has a copy of each open file until its own code
/// runs, and the lock stays for as long.
#[derive(Debug)]
pub struct Locked(File);

impl Locked {
    /// `file` has the lock already.
    pub fn new(file: File) -> Locked {
        Locked(file)
    }
}

impl Drop for Locked {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

/// Writes a new private file (mode 0600; on Windows the access list of the
/// folder). It fails when the file exists.
pub fn write_private_new(path: &Path, data: &[u8]) -> io::Result<()> {
    create_private(path)?.write_all(data)
}

/// As [`write_private_new`], in place of an old file.
pub fn write_private(path: &Path, data: &[u8]) -> io::Result<()> {
    let _ = fs::remove_file(path);
    write_private_new(path, data)
}

/// Writes a private file through `<path>.new` and a rename: it is there in
/// full, or the old one stays.
pub fn replace_private(path: &Path, data: &[u8]) -> io::Result<()> {
    let mut tmp = OsString::from(path);
    tmp.push(".new");
    let tmp = PathBuf::from(tmp);
    let _ = fs::remove_file(&tmp);
    {
        let mut f = create_private(&tmp)?;
        f.write_all(data)?;
        f.sync_all()?;
    }
    fs::rename(&tmp, path)
}

/// The real path of a folder, without links, as a person writes it: Windows
/// gives it with `\\?\` before it, which many programs do not take.
pub fn real_dir(path: &Path) -> io::Result<PathBuf> {
    let real = fs::canonicalize(path)?;
    if !real.is_dir() {
        return Err(io::Error::other("not a folder"));
    }
    #[cfg(windows)]
    if let Some(s) = real.to_str() {
        if let Some(share) = s.strip_prefix(r"\\?\UNC\") {
            return Ok(format!(r"\\{share}").into());
        }
        if let Some(plain) = s.strip_prefix(r"\\?\") {
            return Ok(plain.into());
        }
    }
    Ok(real)
}

/// Makes `link` a link to the folder `target`, for tests. On Windows it is a
/// junction, which needs no admin rights.
pub fn link_dir(target: &Path, link: &Path) -> io::Result<()> {
    #[cfg(unix)]
    return std::os::unix::fs::symlink(target, link);
    #[cfg(windows)]
    {
        let made = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .args([link, target])
            .output()?;
        match made.status.success() {
            true => Ok(()),
            false => Err(io::Error::other("no junction")),
        }
    }
}

/// Whether file managers hide this file or folder: its name starts with a
/// dot, or on Windows it has the attribute "hidden" or "system". One that
/// cannot be read counts as hidden.
pub fn is_hidden(path: &Path) -> bool {
    let name = path.file_name().unwrap_or_default();
    if name.as_encoded_bytes().starts_with(b".") {
        return true;
    }
    let Ok(meta) = fs::symlink_metadata(path) else {
        return true;
    };
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const HIDDEN_OR_SYSTEM: u32 = 0x2 | 0x4;
        meta.file_attributes() & HIDDEN_OR_SYSTEM != 0
    }
    #[cfg(not(windows))]
    {
        let _ = meta;
        false
    }
}

/// Writes a new file that only the current user can read, in any folder:
/// mode 0600 on Unix; on Windows, an access list that takes nothing from the
/// folder. SYSTEM and the administrators may stay on it: Windows puts them on
/// a new file itself when the folder passes no access on.
pub fn write_user_only(path: &Path, data: &[u8]) -> io::Result<()> {
    #[cfg(windows)]
    {
        // Lock the empty file down before the data goes in.
        drop(create_private(path)?);
        if let Err(e) = limit_to_user(path) {
            let _ = fs::remove_file(path);
            return Err(e);
        }
        OpenOptions::new()
            .write(true)
            .truncate(true)
            .open(path)?
            .write_all(data)
    }
    #[cfg(not(windows))]
    write_private_new(path, data)
}

#[cfg(windows)]
fn limit_to_user(path: &Path) -> io::Result<()> {
    let user = match (std::env::var("USERDOMAIN"), std::env::var("USERNAME")) {
        (Ok(d), Ok(n)) if !d.is_empty() => format!("{d}\\{n}"),
        (_, Ok(n)) => n,
        _ => return Err(io::Error::other("USERNAME is not set")),
    };
    let ok = std::process::Command::new("icacls")
        .arg(path)
        .args(["/inheritance:r", "/grant:r", &format!("{user}:F")])
        .stdout(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    if !ok {
        return Err(io::Error::other(
            "could not limit the key file to the current user (icacls)",
        ));
    }
    Ok(())
}

/// Makes a folder and its parents, and sets it to mode 0700. On Windows a
/// folder takes the access list of its parent.
pub fn make_private_dir(dir: &Path) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    #[cfg(unix)]
    set_mode(dir, 0o700)?;
    Ok(())
}

/// Whether the access list of an existing folder keeps other users out: on
/// Windows only inside the user's profile. Unix goes by the mode, which
/// [`make_private_dir`] sets.
pub fn dir_is_private(dir: &Path) -> io::Result<bool> {
    #[cfg(windows)]
    {
        let dir = fs::canonicalize(dir)?;
        let profile = std::env::var_os("USERPROFILE").map(PathBuf::from);
        Ok(profile
            .and_then(|p| fs::canonicalize(p).ok())
            .is_some_and(|p| dir.starts_with(p)))
    }
    #[cfg(not(windows))]
    Ok(mode(dir)?.is_none_or(|m| m & 0o077 == 0))
}

/// The permission bits of a file or folder; `None` on Windows, which has
/// access lists instead.
pub fn mode(path: &Path) -> io::Result<Option<u32>> {
    let meta = fs::metadata(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        Ok(Some(meta.permissions().mode() & 0o777))
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        Ok(None)
    }
}

#[cfg(unix)]
fn set_mode(path: &Path, mode: u32) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(mode))
}

/// Lets everyone run a program file (mode 0755). Windows needs nothing.
pub fn make_executable(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    set_mode(path, 0o755)?;
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

/// Makes `link` point at `target`, in place of an old file. Only on Unix:
/// a Windows user has no right to make links, and nothing there needs one.
pub fn replace_link(target: &Path, link: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        let _ = fs::remove_file(link);
        std::os::unix::fs::symlink(target, link)?;
    }
    #[cfg(not(unix))]
    let _ = (target, link);
    Ok(())
}

/// Copies the link `from` as a link. False on Windows: copy what it points
/// at.
pub fn copy_link(from: &Path, to: &Path) -> io::Result<bool> {
    if cfg!(unix) {
        replace_link(&fs::read_link(from)?, to)?;
    }
    Ok(cfg!(unix))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The mode on Unix; Windows has none.
    fn assert_mode(path: &Path, want: u32) {
        let want = cfg!(unix).then_some(want);
        assert_eq!(mode(path).unwrap(), want, "{}", path.display());
    }

    #[test]
    fn a_lock_ends_while_a_copy_of_the_open_file_stays() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("one.lock");
        let file = File::create(&path).unwrap();
        file.try_lock().unwrap();
        // As a program has it that starts now.
        let copy = file.try_clone().unwrap();
        let lock = Locked::new(file);
        let other = File::options().write(true).open(&path).unwrap();
        assert!(other.try_lock().is_err());
        drop(lock);
        other.try_lock().unwrap();
        drop(copy);
    }

    #[test]
    fn a_new_private_file_never_replaces_one() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("k");
        write_private_new(&p, b"one").unwrap();
        assert_mode(&p, 0o600);
        assert!(write_private_new(&p, b"two").is_err());
        assert_eq!(fs::read(&p).unwrap(), b"one");
    }

    #[test]
    fn a_replaced_file_is_private_also_when_the_old_one_was_not() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (dir.path().join("a"), dir.path().join("b.json"));
        for p in [&a, &b] {
            fs::write(p, "old").unwrap();
        }
        // Left by a crash.
        fs::write(dir.path().join("b.json.new"), "half").unwrap();
        write_private(&a, b"new").unwrap();
        replace_private(&b, b"new").unwrap();
        for p in [&a, &b] {
            assert_eq!(fs::read(p).unwrap(), b"new");
            assert_mode(p, 0o600);
        }
        assert!(!dir.path().join("b.json.new").exists());
    }

    #[test]
    fn a_user_only_file_is_new_and_private() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("k");
        write_user_only(&p, b"secret").unwrap();
        assert_eq!(fs::read(&p).unwrap(), b"secret");
        assert!(write_user_only(&p, b"again").is_err());
        assert_eq!(fs::read(&p).unwrap(), b"secret");
        assert_mode(&p, 0o600);
    }

    #[cfg(windows)]
    #[test]
    fn a_user_only_file_inherits_no_access() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("k");
        write_user_only(&p, b"secret").unwrap();
        let out = std::process::Command::new("icacls")
            .arg(&p)
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(!text.contains("(I)"), "an inherited entry: {text}");
        let user = format!("{}:(F)", std::env::var("USERNAME").unwrap());
        assert!(text.contains(&user), "{text}");
    }

    #[test]
    fn a_private_folder_is_made_with_its_parents() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("a").join("b");
        make_private_dir(&p).unwrap();
        assert!(p.is_dir());
        assert_mode(&p, 0o700);
        if cfg!(unix) {
            assert!(dir_is_private(&p).unwrap());
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_folder_is_private_only_inside_the_profile() {
        let profile = PathBuf::from(std::env::var_os("USERPROFILE").unwrap());
        assert!(dir_is_private(&profile).unwrap());
        assert!(!dir_is_private(profile.parent().unwrap()).unwrap());
    }

    #[test]
    fn a_hidden_folder_is_known() {
        let dir = tempfile::tempdir().unwrap();
        for (name, hidden) in [("shop", false), (".ssh", true)] {
            let p = dir.path().join(name);
            fs::create_dir(&p).unwrap();
            assert_eq!(is_hidden(&p), hidden, "{name}");
        }
        assert!(is_hidden(&dir.path().join("gone")));
        #[cfg(windows)]
        {
            let p = dir.path().join("shop");
            let done = std::process::Command::new("attrib")
                .arg("+h")
                .arg(&p)
                .status();
            assert!(done.unwrap().success());
            assert!(is_hidden(&p));
        }
    }

    #[test]
    fn a_program_file_can_run() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("p");
        fs::write(&p, "x").unwrap();
        make_executable(&p).unwrap();
        assert_mode(&p, 0o755);
    }

    #[cfg(unix)]
    #[test]
    fn a_link_replaces_an_old_file_and_is_copied_as_a_link() {
        let dir = tempfile::tempdir().unwrap();
        let (link, copy) = (dir.path().join("link"), dir.path().join("copy"));
        for p in [&link, &copy] {
            fs::write(p, "old").unwrap();
        }
        fs::write(dir.path().join("target"), "new").unwrap();
        replace_link(Path::new("target"), &link).unwrap();
        assert_eq!(fs::read_to_string(&link).unwrap(), "new");
        assert!(copy_link(&link, &copy).unwrap());
        assert_eq!(fs::read_link(&copy).unwrap(), Path::new("target"));
    }
}
