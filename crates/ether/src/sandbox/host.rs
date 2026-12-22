//! The host backend: a sandbox is a plain child process of the node, with a
//! folder of its own (`<dir>/<name>/`, its working folder) and a label file
//! (`labels.json`) in it.
//!
//! **No isolation.** The process runs as the node's user, sees the node's
//! files and can reach any address: the egress proxy's address is only
//! given to it ([`super::EGRESS_ENV`]), nothing enforces it. No size limits.
//! For tests only, as the host kind is today.
//!
//! A sandbox left by an earlier process of the node (a crash) shows as
//! `Stopped`: this group cannot tell whether its process still runs.
//! `destroy` then removes the folder; it does not look for the process.

use std::collections::{BTreeMap, HashMap};
use std::net::{IpAddr, Ipv4Addr};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::{Arc, Mutex};

use tokio::process::{Child, Command};

use super::egress::EgressProxy;
use super::*;

const LABELS: &str = "labels.json";

/// See the module documentation.
pub struct HostGroup {
    dir: PathBuf,
    proxy: Arc<EgressProxy>,
    slots: u32,
    children: Mutex<HashMap<String, Child>>,
    /// Per sandbox: its environment (for `exec`).
    envs: Mutex<HashMap<String, BTreeMap<String, String>>>,
    /// One create at a time, so two creates of one name make one process.
    create: tokio::sync::Mutex<()>,
}

impl HostGroup {
    pub fn new(dir: PathBuf, proxy: Arc<EgressProxy>, slots: u32) -> HostGroup {
        HostGroup {
            dir,
            proxy,
            slots,
            children: Mutex::new(HashMap::new()),
            envs: Mutex::new(HashMap::new()),
            create: tokio::sync::Mutex::new(()),
        }
    }

    fn folder(&self, name: &str) -> Result<PathBuf, GroupError> {
        if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
            return Err(GroupError::Other(format!("not a sandbox name: {name:?}")));
        }
        Ok(self.dir.join(name))
    }

    fn state_of(&self, name: &str) -> SandboxState {
        let mut kids = self.children.lock().expect("lock");
        match kids.get_mut(name) {
            Some(c) => match c.try_wait() {
                Ok(None) => SandboxState::Running,
                Ok(Some(_)) => SandboxState::Stopped,
                Err(_) => SandboxState::Unknown,
            },
            None => SandboxState::Stopped,
        }
    }

    fn read(&self, name: &str) -> Option<SandboxInfo> {
        let raw = std::fs::read(self.dir.join(name).join(LABELS)).ok()?;
        let labels: BTreeMap<String, String> = serde_json::from_slice(&raw).ok()?;
        Some(SandboxInfo {
            sb: SandboxRef {
                name: name.to_string(),
                kind: SandboxKind::Host,
            },
            labels,
            state: self.state_of(name),
            size: None,
            image: None,
        })
    }
}

#[async_trait::async_trait]
impl SandboxGroup for HostGroup {
    async fn probe(&self) -> Result<Capabilities, GroupError> {
        Ok(Capabilities {
            kinds: vec![SandboxKind::Host],
            images: Vec::new(),
            max_sandboxes: self.slots,
            shared: false,
            needs_keepalive: false,
            suspend: false,
            snapshot: false,
            exec: true,
            set_egress: true,
            stage_file: true,
            transform_on_upgrade: true,
        })
    }

    async fn create(&self, spec: &SandboxSpec) -> Result<SandboxRef, GroupError> {
        let sb = SandboxRef {
            name: spec.name.clone(),
            kind: SandboxKind::Host,
        };
        let _one = self.create.lock().await;
        let folder = self.folder(&spec.name)?;
        if self.children.lock().expect("lock").contains_key(&spec.name) {
            return Ok(sb);
        }
        let addr = self
            .proxy
            .open(
                &spec.name,
                spec.egress.clone(),
                IpAddr::V4(Ipv4Addr::LOCALHOST),
            )
            .await
            .map_err(|e| GroupError::Other(e.to_string()))?;
        std::fs::create_dir_all(&folder).map_err(|e| GroupError::Other(e.to_string()))?;
        let labels =
            serde_json::to_vec(&spec.labels).map_err(|e| GroupError::Other(e.to_string()))?;
        std::fs::write(folder.join(LABELS), labels)
            .map_err(|e| GroupError::Other(e.to_string()))?;
        let mut env = spec.env.clone();
        env.insert(EGRESS_ENV.into(), format!("http://{addr}"));
        if let Some(r) = &spec.reference {
            env.insert("ETHER_REFERENCE".into(), r.to_string_lossy().into_owned());
        }
        let Some((prog, args)) = spec.command.split_first() else {
            return Err(GroupError::Other(
                "the host kind needs a command (it has no image)".into(),
            ));
        };
        let child = Command::new(prog)
            .args(args)
            .current_dir(&folder)
            // The node's own secret: not for a sandbox.
            .env_remove(crate::step_files::ENV_KEY)
            .envs(&env)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| GroupError::Other(format!("{prog}: {e}")))?;
        self.children
            .lock()
            .expect("lock")
            .insert(spec.name.clone(), child);
        self.envs
            .lock()
            .expect("lock")
            .insert(spec.name.clone(), env);
        Ok(sb)
    }

    async fn destroy(&self, sb: &SandboxRef) -> Result<(), GroupError> {
        let folder = self.folder(&sb.name)?;
        self.proxy.close(&sb.name);
        let child = self.children.lock().expect("lock").remove(&sb.name);
        if let Some(mut c) = child {
            let _ = c.kill().await;
        }
        self.envs.lock().expect("lock").remove(&sb.name);
        match std::fs::remove_dir_all(&folder) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(GroupError::Other(e.to_string())),
        }
    }

    async fn list(
        &self,
        labels: &BTreeMap<String, String>,
    ) -> Result<Vec<SandboxInfo>, GroupError> {
        let entries = match std::fs::read_dir(&self.dir) {
            Ok(e) => e,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(GroupError::Other(e.to_string())),
        };
        let mut out = Vec::new();
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if let Some(info) = self.read(&name)
                && has_labels(&info.labels, labels)
            {
                out.push(info);
            }
        }
        out.sort_by(|a, b| a.sb.cmp(&b.sb));
        Ok(out)
    }

    async fn inspect(&self, sb: &SandboxRef) -> Result<Option<SandboxInfo>, GroupError> {
        self.folder(&sb.name)?;
        Ok(self.read(&sb.name))
    }

    async fn exec(&self, sb: &SandboxRef, argv: &[&str]) -> Result<ExecOutput, GroupError> {
        let folder = self.folder(&sb.name)?;
        let env = self
            .envs
            .lock()
            .expect("lock")
            .get(&sb.name)
            .cloned()
            .ok_or(GroupError::Gone)?;
        let (prog, args) = argv
            .split_first()
            .ok_or_else(|| GroupError::Other("no command".into()))?;
        let out = Command::new(prog)
            .args(args)
            .current_dir(&folder)
            // The node's own secret: not for a sandbox.
            .env_remove(crate::step_files::ENV_KEY)
            .envs(&env)
            .stdin(Stdio::null())
            .output()
            .await
            .map_err(|e| GroupError::Other(format!("{prog}: {e}")))?;
        Ok(ExecOutput {
            code: out.status.code().unwrap_or(-1),
            stdout: out.stdout,
            stderr: out.stderr,
        })
    }

    async fn set_egress(&self, sb: &SandboxRef, p: &EgressPolicy) -> Result<(), GroupError> {
        match self.proxy.set_policy(&sb.name, p.clone()) {
            Ok(true) => Ok(()),
            Ok(false) => Err(GroupError::Gone),
            Err(e) => Err(GroupError::Other(e)),
        }
    }

    async fn stage_file(
        &self,
        sb: &SandboxRef,
        path: &str,
        bytes: &[u8],
    ) -> Result<(), GroupError> {
        if self.read(&sb.name).is_none() {
            return Err(GroupError::Gone);
        }
        std::fs::write(path, bytes).map_err(|e| GroupError::Other(e.to_string()))
    }
}
