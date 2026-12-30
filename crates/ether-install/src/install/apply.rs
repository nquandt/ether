//! Carries out a [`Plan`] on this computer.

use std::fs;
use std::io;
use std::path::Path;
use std::process::{Command, Stdio};

use ether_trust::{CertBody, Membership, OwnerKey, Recovery, Spaces, SystemWall, TrustRoot, Wall};
use futures_util::StreamExt;
use tokio::io::AsyncWriteExt;

use super::{MsbSource, Plan, Step, edit_config, msb};
use crate::Error;
use ether_config::{NetworkKind, NodeConfig};
use ether_os::Os;

/// Applies the steps in order and stops at the first one that fails (a
/// command marked `may_fail` only warns).
pub async fn apply(plan: &Plan) -> Result<(), Error> {
    for (i, step) in plan.steps.iter().enumerate() {
        let head = step.to_string();
        let head = head.lines().next().unwrap_or_default();
        if !matches!(step, Step::Note(_)) {
            println!("{:>2}. {head}", i + 1);
        }
        apply_step(step, false)
            .await
            .map_err(|e| format!("step {} ({head}) failed: {e}", i + 1))?;
    }
    Ok(())
}

/// The same with no word to the terminal: for a small plan that the person
/// did not ask for in so many words.
pub async fn apply_quietly(plan: &Plan) -> Result<(), Error> {
    for step in &plan.steps {
        apply_step(step, true).await?;
    }
    Ok(())
}

/// Runs a command. The error is what it said, when nobody saw that.
fn run(cmd: &mut Command, quiet: bool) -> Result<(), String> {
    if !quiet {
        return match cmd.status() {
            Ok(s) if s.success() => Ok(()),
            Ok(s) => Err(format!("exit {s}")),
            Err(e) => Err(e.to_string()),
        };
    }
    let out = cmd.stdin(Stdio::null()).output();
    let out = out.map_err(|e| format!("{:?}: {e}", cmd.get_program()))?;
    let said = String::from_utf8_lossy(&out.stderr).trim().to_string();
    match out.status.success() {
        true => Ok(()),
        false if said.is_empty() => Err(format!("{:?}: {}", cmd.get_program(), out.status)),
        false => Err(said),
    }
}

async fn apply_step(step: &Step, quiet: bool) -> Result<(), Error> {
    let say = |line: String| {
        if !quiet {
            println!("{line}");
        }
    };
    match step {
        Step::RefuseIfRunning(dir) => {
            if let Some(why) = crate::folder::node_running(dir).await? {
                return Err(format!(
                    "a node runs on {} ({why}); stop it first, and keep it from starting again",
                    dir.display()
                )
                .into());
            }
        }
        Step::Mkdir(d) => fs::create_dir_all(d)?,
        Step::Write { path, text, utf16 } => {
            if let Some(dir) = path.parent() {
                fs::create_dir_all(dir)?;
            }
            if *utf16 {
                let mut bytes = vec![0xFF, 0xFE];
                for u in text.replace('\n', "\r\n").encode_utf16() {
                    bytes.extend_from_slice(&u.to_le_bytes());
                }
                fs::write(path, bytes)?;
            } else {
                fs::write(path, text)?;
            }
        }
        Step::CopyFile { from, to } => {
            if let Some(dir) = to.parent() {
                fs::create_dir_all(dir)?;
            }
            fs::copy(from, to)?;
        }
        Step::CopyDir { from, to, skip } => copy_dir(from, to, skip)?,
        Step::Bootstrap { data } => {
            if data.join("config.json").exists() {
                println!("    {} has a node already; it stays", data.display());
            } else {
                bootstrap(data)?;
            }
        }
        Step::EditConfig { data, edit } => {
            let path = data.join("config.json");
            let cfg: serde_json::Value = serde_json::from_slice(&fs::read(&path)?)?;
            let cfg = edit_config(cfg, edit);
            // The result must still be a config this node can read.
            serde_json::from_value::<NodeConfig>(cfg.clone())?;
            fs::write(&path, serde_json::to_vec_pretty(&cfg)?)?;
        }
        Step::AdoptMember { data, member } => {
            let me = ether_mesh::adopt_membership(data, member.parse()?, &SystemWall)?;
            println!(
                "    membership saved: {} in deployment {}",
                me.name, me.deployment
            );
        }
        Step::InstallMsb { source, home } => install_msb(source, home).await?,
        Step::Run(c) => {
            if let Some(check) = &c.only_if
                && !succeeds(check)
            {
                say("    skipped".into());
                return Ok(());
            }
            if let Some(check) = &c.unless
                && succeeds(check)
            {
                say("    skipped".into());
                return Ok(());
            }
            let mut cmd = Command::new(&c.argv[0]);
            cmd.args(&c.argv[1..]);
            for (k, v) in &c.env {
                cmd.env(k, v);
            }
            if let Err(e) = run(&mut cmd, quiet) {
                if c.may_fail {
                    say(format!("    warning: {e}; going on"));
                } else {
                    return Err(e.into());
                }
            }
        }
        Step::Delete(p) => {
            let res = match fs::symlink_metadata(p) {
                Ok(m) if m.is_dir() => fs::remove_dir_all(p),
                Ok(_) => fs::remove_file(p),
                Err(e) => Err(e),
            };
            match res {
                Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e.into()),
                _ => {}
            }
        }
        Step::AddUpdateKey { state, key } => {
            let l = ether_supervisor::layout::Layout::new(state.clone(), state.clone());
            if l.add_key(key)? {
                println!("    added");
            } else {
                println!("    trusted already");
            }
        }
        Step::Note(n) => println!("note: {n}"),
    }
    Ok(())
}

/// Whether a check command succeeds; its output is not shown.
fn succeeds(argv: &[String]) -> bool {
    Command::new(&argv[0])
        .args(&argv[1..])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// Copies a folder; links stay links on Linux and macOS.
pub fn copy_dir(from: &Path, to: &Path, skip: &[String]) -> io::Result<()> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let name = entry.file_name();
        if skip.iter().any(|s| *s == name.to_string_lossy()) {
            continue;
        }
        let (src, dst) = (entry.path(), to.join(&name));
        let ty = entry.file_type()?;
        if ty.is_symlink() && ether_os::files::copy_link(&src, &dst)? {
            continue;
        }
        if src.is_dir() {
            copy_dir(&src, &dst, &[])?;
        } else {
            fs::copy(&src, &dst)?;
        }
    }
    Ok(())
}

/// A one-node deployment in `data`, as `ether up` makes it: the config,
/// an owner key in `owner/`, and a membership signed with it.
fn bootstrap(data: &Path) -> Result<(), Error> {
    fs::create_dir_all(data)?;
    let referee = data.join("referee");
    fs::create_dir_all(&referee)?;
    NodeConfig::new(referee, vec!["default".into()], NetworkKind::Public).save(data)?;
    let owner = data.join("owner");
    fs::create_dir_all(&owner)?;
    let key = OwnerKey::generate();
    let recovery = OwnerKey::generate();
    let trust = TrustRoot {
        deployment: ether_trust::new_deployment_id(),
        owners: vec![key.id(), recovery.id()],
    };
    ether_os::files::write_private_new(&owner.join("owner.key"), &key.to_bytes())?;
    fs::write(owner.join("trust.json"), serde_json::to_vec_pretty(&trust)?)?;
    let id = ether_mesh::node_id(data)?;
    let host = crate::folder::node_name(None, |k| std::env::var(k).ok());
    let body = CertBody::new(
        &trust.deployment,
        &id.to_string(),
        &host,
        Spaces::All,
        SystemWall.unix(),
    );
    let member = Membership {
        cert: key.certify(&body),
        trust: trust.clone(),
    };
    ether_mesh::adopt_membership(data, member, &SystemWall)?;
    println!("    new deployment {}", trust.deployment);
    let deployment = trust.deployment.clone();
    let text = Recovery::new(trust, &recovery).to_string();
    let terminal = std::io::IsTerminal::is_terminal(&std::io::stdout());
    for line in crate::folder::show_recovery(&text, &deployment, data, terminal)?.lines() {
        println!("    {line}");
    }
    Ok(())
}

async fn install_msb(source: &MsbSource, home: &Path) -> Result<(), Error> {
    let os = Os::current();
    match source {
        MsbSource::Copy(from) => {
            let exe = from.join("bin").join(os.msb_exe());
            if !exe.is_file() {
                return Err(format!(
                    "{} is not a microsandbox home: it has no {}",
                    from.display(),
                    exe.display()
                )
                .into());
            }
            for sub in ["bin", "lib"] {
                if from.join(sub).is_dir() {
                    copy_dir(&from.join(sub), &home.join(sub), &[])?;
                }
            }
        }
        MsbSource::Download { url, sha256 } => {
            let tmp = tempdir()?;
            let res = download_and_unpack(url, sha256, &tmp, home, os).await;
            let _ = fs::remove_dir_all(&tmp);
            res?;
        }
    }
    Ok(())
}

fn tempdir() -> io::Result<std::path::PathBuf> {
    let mut b = [0u8; 8];
    getrandom::fill(&mut b).map_err(|e| io::Error::other(e.to_string()))?;
    let name: String = b.iter().map(|x| format!("{x:02x}")).collect();
    let dir = std::env::temp_dir().join(format!("ether-msb-{name}"));
    fs::create_dir_all(&dir)?;
    Ok(dir)
}

async fn download_and_unpack(
    url: &str,
    sha256: &str,
    tmp: &Path,
    home: &Path,
    os: Os,
) -> Result<(), Error> {
    let bundle = tmp.join("bundle.tar.gz");
    let resp = reqwest::get(url).await?.error_for_status()?;
    let mut file = tokio::fs::File::create(&bundle).await?;
    let mut body = resp.bytes_stream();
    while let Some(chunk) = body.next().await {
        file.write_all(&chunk?).await?;
    }
    file.flush().await?;
    drop(file);
    let got = msb::sha256_file(&bundle)?;
    if got != sha256 {
        return Err(format!("the bundle's SHA-256 is {got}, not the pinned {sha256}").into());
    }
    let out = tmp.join("out");
    fs::create_dir_all(&out)?;
    // Windows has tar.exe (bsdtar) in System32; use it, not another tar on the PATH.
    let tar = match os {
        Os::Windows => std::env::var_os("SystemRoot")
            .map(|r| Path::new(&r).join(r"System32\tar.exe"))
            .unwrap_or_else(|| "tar".into()),
        _ => "tar".into(),
    };
    let st = Command::new(tar)
        .arg("-xzf")
        .arg(&bundle)
        .arg("-C")
        .arg(&out)
        .status()?;
    if !st.success() {
        return Err("tar could not unpack the bundle".into());
    }
    let names: Vec<String> = fs::read_dir(&out)?
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    let files = msb::bundle_files(os, &names)?;
    for (src, dst) in &files.copy {
        let dst = home.join(dst);
        if let Some(d) = dst.parent() {
            fs::create_dir_all(d)?;
        }
        fs::copy(out.join(src), &dst)?;
        if src == os.msb_exe() {
            ether_os::files::make_executable(&dst)?;
        }
    }
    for (link, target) in &files.links {
        ether_os::files::replace_link(Path::new(target), &home.join(link))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::install::{ConfigEdit, cmd};

    #[tokio::test]
    async fn a_plan_applies_in_order_and_stops_at_a_failed_command() {
        let tmp = tempfile::TempDir::new().unwrap();
        let f = tmp.path().join("sub/unit");
        let gone = tmp.path().join("gone");
        fs::write(&gone, "x").unwrap();
        let ok = Plan {
            steps: vec![
                Step::Write {
                    path: f.clone(),
                    text: "hi".into(),
                    utf16: false,
                },
                Step::Delete(gone.clone()),
                Step::Delete(tmp.path().join("never-there")),
            ],
        };
        apply(&ok).await.unwrap();
        assert_eq!(fs::read_to_string(&f).unwrap(), "hi");
        assert!(!gone.exists());

        let bad = Plan {
            steps: vec![
                Step::Run(cmd(&["ether-no-such-command"]).may_fail()),
                Step::Run(cmd(&["ether-no-such-command"])),
                Step::Delete(f.clone()),
            ],
        };
        assert!(apply(&bad).await.is_err());
        assert!(f.exists(), "nothing after the failed command ran");
    }

    #[tokio::test]
    async fn a_task_file_is_utf16_with_a_bom() {
        let tmp = tempfile::TempDir::new().unwrap();
        let f = tmp.path().join("t.xml");
        apply(&Plan {
            steps: vec![Step::Write {
                path: f.clone(),
                text: "a\n".into(),
                utf16: true,
            }],
        })
        .await
        .unwrap();
        assert_eq!(
            fs::read(&f).unwrap(),
            [0xFF, 0xFE, b'a', 0, b'\r', 0, b'\n', 0]
        );
    }

    #[tokio::test]
    async fn a_moved_data_folder_leaves_the_running_files_and_gets_new_paths() {
        let tmp = tempfile::TempDir::new().unwrap();
        let (src, dst) = (tmp.path().join("user"), tmp.path().join("system"));
        let mut cfg = NodeConfig::new(
            src.join("referee"),
            vec!["default".into()],
            NetworkKind::Public,
        );
        cfg.base_url = Some("https://old.example.com".into());
        cfg.save(&src).unwrap();
        fs::create_dir_all(src.join("referee/leases")).unwrap();
        fs::write(src.join("referee/leases/x"), "lease").unwrap();
        fs::write(src.join("node.key"), [7u8; 32]).unwrap();
        fs::write(src.join("local.token"), "secret").unwrap();
        fs::create_dir_all(src.join("work/run1")).unwrap();
        let plan = Plan {
            steps: vec![
                Step::RefuseIfRunning(src.clone()),
                Step::CopyDir {
                    from: src.clone(),
                    to: dst.clone(),
                    skip: crate::install::MOVE_SKIP
                        .iter()
                        .map(|s| s.to_string())
                        .collect(),
                },
                Step::EditConfig {
                    data: dst.clone(),
                    edit: ConfigEdit {
                        move_folder: Some((src.clone(), dst.clone())),
                        set: vec![(
                            "base_url".into(),
                            serde_json::json!("https://new.example.com"),
                        )],
                    },
                },
            ],
        };
        apply(&plan).await.unwrap();
        assert_eq!(fs::read(dst.join("node.key")).unwrap(), [7u8; 32]);
        assert_eq!(
            fs::read_to_string(dst.join("referee/leases/x")).unwrap(),
            "lease"
        );
        assert!(!dst.join("local.token").exists());
        assert!(!dst.join("work").exists());
        let moved = NodeConfig::load(&dst).unwrap();
        assert_eq!(
            moved.referee,
            ether_bucket::Location::Folder(dst.join("referee"))
        );
        assert_eq!(moved.base_url.as_deref(), Some("https://new.example.com"));
        assert!(
            src.join("local.token").exists(),
            "the source stays as it was"
        );
    }

    #[tokio::test]
    async fn a_move_refuses_while_the_data_folder_is_locked() {
        let tmp = tempfile::TempDir::new().unwrap();
        let lock = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(tmp.path().join(crate::folder::LOCK_FILE))
            .unwrap();
        lock.try_lock().unwrap();
        let lock = ether_os::files::Locked::new(lock);
        let plan = Plan {
            steps: vec![Step::RefuseIfRunning(tmp.path().to_path_buf())],
        };
        let err = apply(&plan).await.unwrap_err().to_string();
        assert!(err.contains("a node runs on"), "{err}");
        drop(lock);
        apply(&plan).await.unwrap();
    }

    #[tokio::test]
    async fn a_new_system_folder_gets_a_one_node_deployment_once() {
        let tmp = tempfile::TempDir::new().unwrap();
        let data = tmp.path().join("data");
        let plan = Plan {
            steps: vec![Step::Bootstrap { data: data.clone() }],
        };
        apply(&plan).await.unwrap();
        let cfg = NodeConfig::load(&data).unwrap();
        assert_eq!(
            cfg.referee,
            ether_bucket::Location::Folder(data.join("referee"))
        );
        assert!(data.join("member.json").exists());
        assert!(data.join("owner/owner.key").exists());
        let key = fs::read(data.join("node.key")).unwrap();
        apply(&plan).await.unwrap();
        assert_eq!(
            fs::read(data.join("node.key")).unwrap(),
            key,
            "a second run keeps the node"
        );
    }

    #[tokio::test]
    async fn a_microsandbox_home_is_copied_without_its_images() {
        let tmp = tempfile::TempDir::new().unwrap();
        let (from, home) = (tmp.path().join("msb"), tmp.path().join("home"));
        let exe = Os::current().msb_exe();
        fs::create_dir_all(from.join("bin")).unwrap();
        fs::create_dir_all(from.join("lib")).unwrap();
        fs::create_dir_all(from.join("cache")).unwrap();
        fs::write(from.join("bin").join(exe), "msb").unwrap();
        fs::write(from.join("lib/libkrunfw.dll"), "lib").unwrap();
        install_msb(&MsbSource::Copy(from.clone()), &home)
            .await
            .unwrap();
        assert!(home.join("bin").join(exe).is_file());
        assert!(home.join("lib/libkrunfw.dll").is_file());
        assert!(!home.join("cache").exists());
        let err = install_msb(&MsbSource::Copy(tmp.path().join("nothing")), &home).await;
        assert!(err.is_err());
    }
}
