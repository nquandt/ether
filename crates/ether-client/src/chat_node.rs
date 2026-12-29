//! The Node.js that runs Pi on a person's computer.
//!
//! Ether installs none: it would then have to keep it current. It takes the
//! `node` of the PATH when it is new enough, and else asks mise for one.
//! With neither, nothing is installed and nothing starts.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::Stdio;

use tokio::process::Command;

/// The oldest Node.js that Pi takes.
const OLDEST: (u64, u64) = (22, 19);
/// What mise gets: each version of it is new enough. A `22` can be an old one
/// that is there already.
const FROM_MISE: &str = "node@24";
/// Prints the version and the program file, past the shims of a version
/// manager.
const ASK: &str = "process.versions.node + ' ' + process.execPath";

/// The program file of the Node.js for Pi. `folder` is the one of the
/// session: a project can choose an old version for itself, and then Pi gets
/// its own. `quiet`: there is no terminal.
pub async fn find(folder: &Path, data: &Path, quiet: bool) -> Result<PathBuf, String> {
    look("node", "mise", folder, data, quiet).await
}

async fn look(
    node: &str,
    mise: &str,
    folder: &Path,
    data: &Path,
    quiet: bool,
) -> Result<PathBuf, String> {
    let mut cmd = Command::new(node);
    cmd.args(["-p", ASK]).current_dir(folder);
    let here = cmd.stdin(Stdio::null()).output().await.ok();
    let here = here.and_then(|o| answer(&o.stdout));
    if let Some((v, file)) = &here
        && new_enough(v)
    {
        return Ok(file.clone());
    }

    // In Ether's own folder: the settings of a project are not for this.
    std::fs::create_dir_all(data).map_err(|e| e.to_string())?;
    let mut cmd = Command::new(mise);
    cmd.args(["exec", FROM_MISE, "--", "node", "-p", ASK])
        .current_dir(data)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(if quiet {
            Stdio::piped()
        } else {
            Stdio::inherit()
        });
    let out = match cmd.spawn() {
        Ok(child) => child.wait_with_output().await.map_err(|e| e.to_string())?,
        Err(_) => {
            let has = match here {
                Some((v, _)) => format!("This computer has Node.js {v} and no mise"),
                None => "This computer has neither".into(),
            };
            return Err(format!(
                "`ether chat` needs Node.js {}.{} or later, or mise. {has}. Install one of them, \
                 then try again: https://nodejs.org or https://mise.jdx.dev",
                OLDEST.0, OLDEST.1
            ));
        }
    };
    match answer(&out.stdout) {
        Some((v, file)) if out.status.success() && new_enough(&v) => Ok(file),
        _ => {
            let said = String::from_utf8_lossy(&out.stderr);
            // Its last line can be only advice.
            let says = |l: &&str| !l.trim().is_empty() && !l.contains("MISE_VERBOSE");
            let why = said.lines().rev().find(says);
            Err(match why {
                Some(w) => format!("mise could not get Node.js: {}", w.trim()),
                None => format!("mise could not get Node.js. Try: mise install {FROM_MISE}"),
            })
        }
    }
}

/// The PATH with the folder of `node` first, for npm: it is a script that
/// runs the first `node`.
pub fn path_with(node: &Path) -> OsString {
    let old = std::env::var_os("PATH").unwrap_or_default();
    let first = node.parent().map(Path::to_path_buf);
    let all = first.into_iter().chain(std::env::split_paths(&old));
    std::env::join_paths(all).unwrap_or(old)
}

fn answer(out: &[u8]) -> Option<(String, PathBuf)> {
    let text = std::str::from_utf8(out).ok()?;
    let (v, file) = text.trim().lines().last()?.split_once(' ')?;
    let file = Path::new(OsStr::new(file));
    file.is_absolute().then(|| (v.into(), file.into()))
}

fn new_enough(v: &str) -> bool {
    let mut parts = v.split('.').map(str::parse::<u64>);
    matches!((parts.next(), parts.next()), (Some(Ok(a)), Some(Ok(b))) if (a, b) >= OLDEST)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_old_node_is_not_enough() {
        for (v, ok) in [
            ("22.19.0", true),
            ("24.0.0", true),
            ("22.18.9", false),
            ("20.30.0", false),
            ("", false),
        ] {
            assert_eq!(new_enough(v), ok, "{v}");
        }
    }

    #[tokio::test]
    async fn the_node_of_the_computer_is_first_then_mise_then_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        let (dir, data) = (tmp.path(), tmp.path().join("data"));
        let node = look("node", "no-such-mise", dir, &data, true).await;
        assert!(node.unwrap().is_absolute());
        assert!(!data.exists());

        let e = look("no-such-node", "no-such-mise", dir, &data, true).await;
        let e = e.unwrap_err();
        assert!(e.contains("or mise. This computer has neither."), "{e}");

        // `node exec node@24 -- ...` runs the file `exec`: a pretend mise.
        let mise = |code: &str| std::fs::write(data.join("exec"), code).unwrap();
        mise("console.log('24.1.0 ' + process.execPath)");
        let got = look("no-such-node", "node", dir, &data, true).await;
        assert!(got.unwrap().is_absolute());
        mise("console.error('no network\\nRun with MISE_VERBOSE=1\\n'); process.exit(1)");
        let e = look("no-such-node", "node", dir, &data, true).await;
        assert_eq!(e.unwrap_err(), "mise could not get Node.js: no network");
    }
}
