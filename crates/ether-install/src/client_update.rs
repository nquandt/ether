//! `ether update`: the program of a computer that is not a node.
//!
//! A node updates itself ([`crate::update`]). A computer that only runs
//! `ether chat` gets the version of the Ether where it is signed in, from
//! there (`get.rs` of the crate `ether`). The keys in this program check the signature, so
//! a server cannot give it another program. It never goes to an older
//! version: a server could offer an old one with a known fault.

use std::io;
use std::path::{Path, PathBuf};

use crate::update::swap::{supervisor_exe, with_suffix};
use crate::update::{exe_name, source, stage};
use ether_client::chat_starter;
use ether_client::client::Api;
use ether_config::NodeConfig;
use ether_data::util::random_hex;
use ether_release::PublicKey;

/// This version, and the one of the server when that is newer.
pub fn newer(server: &str) -> bool {
    let v = |s: &str| semver::Version::parse(s).ok();
    v(server) > v(env!("CARGO_PKG_VERSION"))
}

/// The line for `ether chat`, if there is something to do.
pub fn notice(base: &str, server: Option<&str>) -> Option<String> {
    let server = server.filter(|v| newer(v))?;
    let dir = own_dir().ok()?;
    node_here(&dir, &ether_config::config::default_data_dir()).ok()?;
    Some(format!(
        "{base} has Ether {server}, and this computer has {}. To get it: ether update",
        env!("CARGO_PKG_VERSION")
    ))
}

/// The folder of this program, not of a link to it.
fn own_dir() -> Result<PathBuf, String> {
    let exe = std::env::current_exe().and_then(|e| e.canonicalize());
    let exe = exe.map_err(|e| e.to_string())?;
    Ok(exe.parent().unwrap_or(Path::new(".")).to_path_buf())
}

/// An error if the program in `dir` can be the one of a node.
fn node_here(dir: &Path, data: &Path) -> Result<(), String> {
    match dir.join("current.json").exists() || NodeConfig::load(data).is_ok() {
        true => Err("this computer is a node: it updates itself. See Settings, Updates".into()),
        false => Ok(()),
    }
}

/// `ether update`.
pub async fn run(api: &Api) -> Result<(), String> {
    let dir = own_dir()?;
    node_here(&dir, &ether_config::config::default_data_dir())?;
    let server = api.version().await.map_err(|e| e.to_string())?.version;
    if !newer(&server) {
        println!(
            "This computer has Ether {}. {} has {server}: nothing to do.",
            env!("CARGO_PKG_VERSION"),
            api.base
        );
        return Ok(());
    }
    println!("Getting Ether {server} from {}", api.base);
    let target = ether_release::own_target().ok_or("releases have no program for this computer")?;
    let tmp = dir.join(format!(".ether-update-{}", random_hex(4)));
    let done = async {
        let new = get(api, &ether_release::upstream_keys(), &server, target, &tmp).await?;
        runs(&new.join(exe_name())).await?;
        place(&new, &dir).await
    }
    .await;
    let _ = std::fs::remove_dir_all(&tmp);
    done?;
    println!("Ether {server} is in place. A session that is open now keeps the old version.");
    Ok(())
}

/// Gets `version` from the server, checks it with `keys`, and unpacks it
/// below `tmp`.
pub async fn get(
    api: &Api,
    keys: &[PublicKey],
    version: &str,
    target: &str,
    tmp: &Path,
) -> Result<PathBuf, String> {
    let from = source::join(&api.base, &format!("get/v{version}"));
    let client = api.files_client().map_err(|e| e.to_string())?;
    let mut offer = source::offer(&client, keys, &from).await?;
    if offer.manifest.version != version {
        return Err(format!(
            "the release in {from} is version {}",
            offer.manifest.version
        ));
    }
    // From this server, whatever address the manifest has.
    for a in &mut offer.manifest.artifacts {
        a.url = ether_release::archive_name(version, &a.target);
    }
    ether_os::files::make_private_dir(tmp).map_err(|e| format!("{}: {e}", tmp.display()))?;
    stage::stage(&client, &offer, target, tmp, exe_name()).await
}

/// An error if the new program does not start on this computer.
async fn runs(exe: &Path) -> Result<(), String> {
    let mut cmd = std::process::Command::new(exe);
    cmd.arg("--version");
    let out = tokio::process::Command::from(cmd).output().await;
    match out {
        Ok(o) if o.status.success() => Ok(()),
        Ok(o) => Err(format!(
            "the new version does not start on this computer: {}",
            String::from_utf8_lossy(&o.stderr).trim()
        )),
        Err(e) => Err(format!(
            "the new version does not start on this computer: {e}"
        )),
    }
}

/// `ether update --into`: the install script runs it with the new program.
pub async fn into(dir: &Path, from: &str) -> Result<(), String> {
    node_here(dir, &ether_config::config::default_data_dir())?;
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let dir = &ether_os::files::real_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    place(&own_dir()?, dir).await?;
    println!(
        "Ether {} is in {}",
        env!("CARGO_PKG_VERSION"),
        dir.display()
    );
    let path = std::env::var_os("PATH").unwrap_or_default();
    let mut in_path = std::env::split_paths(&path)
        .filter_map(|p| p.canonicalize().ok())
        .zip(std::iter::repeat(dir.canonicalize().ok()));
    if !in_path.any(|(p, d)| Some(p) == d) {
        println!("Your PATH does not have this folder: add it, then open a new terminal.");
    }
    println!("Next: ether login {from}");
    Ok(())
}

/// Puts the program of the folder `new` into `dir`, also while the one there
/// runs, and starts the starter of `ether chat` again if one runs: it starts
/// each session with its own version.
async fn place(new: &Path, dir: &Path) -> Result<(), String> {
    let fail = |e: io::Error| format!("{}: {e}", dir.display());
    replace(new, dir, exe_name()).map_err(fail)?;
    if chat_starter::runs() {
        chat_starter::again(&dir.join(exe_name())).await?;
    }
    Ok(())
}

/// The web app and the supervisor too, if `dir` has them (an archive that
/// was unpacked there). On an error, `ether` in `dir` is as it was.
fn replace(new: &Path, dir: &Path, exe: &str) -> io::Result<()> {
    // Windows does not delete a program that runs: an earlier one goes now.
    let aside = with_suffix(exe, "old-");
    let stem = aside.trim_end_matches(".exe");
    for e in std::fs::read_dir(dir)?.flatten() {
        if e.file_name().to_string_lossy().starts_with(stem) {
            let _ = std::fs::remove_file(e.path());
        }
    }
    let sup = supervisor_exe(exe);
    for name in [exe, &sup] {
        let at = dir.join(name);
        if name != exe && !at.is_file() {
            continue;
        }
        let next = dir.join(with_suffix(name, &format!("new-{}", random_hex(4))));
        let put = || {
            std::fs::copy(new.join(name), &next)?;
            let old = dir.join(with_suffix(exe, &format!("old-{}", random_hex(4))));
            let had = at.is_file();
            if had {
                std::fs::rename(&at, &old)?;
            }
            if let Err(e) = std::fs::rename(&next, &at) {
                if had {
                    let _ = std::fs::rename(&old, &at);
                }
                return Err(e);
            }
            let _ = std::fs::remove_file(&old);
            Ok(())
        };
        if let Err(e) = put() {
            let _ = std::fs::remove_file(&next);
            return Err(e);
        }
    }
    let web = dir.join("web/dist");
    if web.join("index.html").is_file() {
        std::fs::remove_dir_all(&web)?;
        copy_dir(&new.join("web/dist"), &web)?;
    }
    Ok(())
}

fn copy_dir(from: &Path, to: &Path) -> io::Result<()> {
    std::fs::create_dir_all(to)?;
    for e in std::fs::read_dir(from)? {
        let e = e?;
        let to = to.join(e.file_name());
        match e.file_type()?.is_dir() {
            true => copy_dir(&e.path(), &to)?,
            false => std::fs::copy(e.path(), &to).map(drop)?,
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(dir: &Path, files: &[(&str, &str)]) {
        for (name, text) in files {
            let at = dir.join(name);
            std::fs::create_dir_all(at.parent().unwrap()).unwrap();
            std::fs::write(at, text).unwrap();
        }
    }

    fn names(dir: &Path) -> Vec<String> {
        let all = std::fs::read_dir(dir).unwrap().flatten();
        let mut all: Vec<_> = all
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        all.sort();
        all
    }

    #[test]
    fn only_what_is_there_is_replaced() {
        let tmp = tempfile::tempdir().unwrap();
        let (new, dir) = (tmp.path().join("new"), tmp.path().join("bin"));
        let files = [
            ("ether", "2"),
            ("ether-supervisor", "2"),
            ("web/dist/index.html", "2"),
        ];
        write(&new, &files);
        write(&dir, &[("other", "x"), ("ether.old-12", "0")]);
        replace(&new, &dir, "ether").unwrap();
        assert_eq!(names(&dir), ["ether", "other"]);

        // An unpacked archive: all of it, and no old page stays.
        write(&dir, &[("ether-supervisor", "1")]);
        write(
            &dir,
            &[("web/dist/index.html", "1"), ("web/dist/a.js", "1")],
        );
        replace(&new, &dir, "ether").unwrap();
        let all = ["ether", "ether-supervisor", "other", "web"];
        assert_eq!(names(&dir), all);
        assert_eq!(names(&dir.join("web/dist")), ["index.html"]);
        for (name, _) in files {
            assert_eq!(std::fs::read_to_string(dir.join(name)).unwrap(), "2");
        }

        // No new program: the old one stays.
        std::fs::remove_file(new.join("ether")).unwrap();
        replace(&new, &dir, "ether").unwrap_err();
        assert_eq!(names(&dir), all);
    }

    #[test]
    fn never_an_older_version_and_never_a_node() {
        assert!(newer("999.0.0"));
        assert!(!newer(env!("CARGO_PKG_VERSION")));
        assert!(!newer("0.0.1"));
        assert!(!newer("what"));
        let tmp = tempfile::tempdir().unwrap();
        let (dir, data) = (tmp.path().join("bin"), tmp.path().join("data"));
        std::fs::create_dir_all(&dir).unwrap();
        node_here(&dir, &data).unwrap();
        write(&dir, &[("current.json", "{}")]);
        node_here(&dir, &data).unwrap_err();
    }
}
