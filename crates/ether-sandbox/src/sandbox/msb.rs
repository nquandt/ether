//! The microsandbox backend, through the `msb` CLI (a microVM per sandbox).
//!
//! **Egress:** each sandbox gets its own listener of the node's egress proxy
//! on the host, and the network flags
//! `--net-default-egress deny --net-rule allow@host:tcp:<port>`: the VM can
//! reach that one port of the host and nothing else. It finds the proxy at
//! `host.microsandbox.internal:<port>` ([`super::EGRESS_ENV`]).
//!
//! Checked by hand with msb 0.8.7 on Windows: labels on `run` and
//! `ls --label`, `inspect --format json` (labels, cpus, memory, status), and
//! the egress rule (the allowed host port answered; another host port and a
//! public address did not).
//!
//! **No suspend:** `msb pause` stops the processes, but the sandbox keeps all
//! its memory (measured on Windows). A few paused ones fill a computer, and
//! then the sandbox of a run stops. So an idle sandbox is deleted here, and
//! its thread goes on from the checkpoint. A snapshot that is saved before the
//! sandbox is deleted can take this place later (issue #363).
//!
//! **Limits of processes and open files:** msb 0.8.7 takes `--rlimit` and does
//! not apply it. The memory of the VM limits the processes, and
//! `sandbox/Dockerfile` raises the number of open files.
//!
//! **Disk:** `msb` gives 4 GB if nobody asks, too little for a build. The
//! file of a larger disk takes only the room that the sandbox used, until the
//! sandbox goes (checked on Windows).

use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv4Addr};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;

use super::egress::EgressProxy;
use super::*;

/// How a sandbox reaches the host.
const HOST_ALIAS: &str = "host.microsandbox.internal";
/// The longest an `msb` command may take (a first pull can be slow).
const CLI_BOUND: Duration = Duration::from_secs(300);

/// See the module documentation.
pub struct MsbGroup {
    home: Option<PathBuf>,
    images: Vec<String>,
    proxy: Arc<EgressProxy>,
    slots: u32,
}

/// `msb run` arguments for a sandbox whose proxy listens at `port`.
fn run_args(spec: &SandboxSpec, port: u16) -> Vec<String> {
    let mut a: Vec<String> = vec![
        "run".into(),
        "-d".into(),
        "-q".into(),
        "--name".into(),
        spec.name.clone(),
        "--cpus".into(),
        spec.size.cpu_milli.div_ceil(1000).max(1).to_string(),
        "--memory".into(),
        format!("{}M", spec.size.memory_mib),
        "--root-disk".into(),
        format!(
            "{}M",
            spec.size.disk_mib.unwrap_or(u64::from(DISK_GB) * 1024)
        ),
    ];
    if let Some(p) = spec.size.pids {
        a.extend(["--rlimit".into(), format!("nproc={p}")]);
    }
    for (k, v) in &spec.labels {
        a.extend(["--label".into(), format!("{k}={v}")]);
    }
    a.extend([
        "--net-default-egress".into(),
        "deny".into(),
        "--net-rule".into(),
        format!("allow@host:tcp:{port}"),
    ]);
    for (k, v) in &spec.env {
        a.extend(["-e".into(), format!("{k}={v}")]);
    }
    a.extend([
        "-e".into(),
        format!("{EGRESS_ENV}=http://{HOST_ALIAS}:{port}"),
    ]);
    if let Some(r) = &spec.reference {
        a.extend(["-v".into(), format!("{}:{REFERENCE_MOUNT}:ro", r.display())]);
    }
    if let Some(d) = &spec.data_disk {
        a.extend([
            "--mount-owned".into(),
            format!("{}:kind=disk,size={}G", d.path, d.gib),
        ]);
    }
    a.push(spec.image.clone());
    if !spec.command.is_empty() {
        a.push("--".into());
        a.extend(spec.command.iter().cloned());
    }
    a
}

/// The state of `msb inspect`'s `.status` (and `.pause.paused`).
fn state_of(v: &Value) -> SandboxState {
    if v["pause"]["paused"].as_bool() == Some(true) {
        return SandboxState::Suspended;
    }
    match v["status"].as_str().map(str::to_ascii_lowercase).as_deref() {
        Some("running") => SandboxState::Running,
        Some("starting" | "created" | "creating") => SandboxState::Starting,
        Some("paused") => SandboxState::Suspended,
        Some("stopped" | "exited" | "crashed") => SandboxState::Stopped,
        _ => SandboxState::Unknown,
    }
}

/// A sandbox from `msb inspect --format json`.
fn info_of(name: &str, v: &Value) -> SandboxInfo {
    let cfg = &v["config"];
    let labels: BTreeMap<String, String> = cfg["labels"]
        .as_object()
        .map(|m| {
            m.iter()
                .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string())))
                .collect()
        })
        .unwrap_or_default();
    let r = &cfg["resources"];
    let size = match (r["cpus"].as_u64(), r["memory_mib"].as_u64()) {
        (Some(c), Some(m)) => Some(Size {
            cpu_milli: (c * 1000) as u32,
            memory_mib: m,
            disk_mib: None,
            pids: None,
        }),
        _ => None,
    };
    SandboxInfo {
        sb: SandboxRef {
            name: name.to_string(),
            kind: SandboxKind::Microsandbox,
        },
        labels,
        state: state_of(v),
        size,
        image: cfg["image"]["Oci"]["reference"]
            .as_str()
            .map(str::to_string),
    }
}

/// The port of the proxy in a sandbox's environment, from `msb inspect`.
fn proxy_port(v: &Value) -> Option<u16> {
    v["config"]["env"]
        .as_array()?
        .iter()
        .find(|e| e["key"] == EGRESS_ENV)?["value"]
        .as_str()?
        .rsplit_once(':')?
        .1
        .parse()
        .ok()
}

fn is_missing(e: &GroupError) -> bool {
    matches!(e, GroupError::Other(m) if m.contains("not found"))
}

impl MsbGroup {
    pub fn new(
        home: Option<PathBuf>,
        images: Vec<String>,
        proxy: Arc<EgressProxy>,
        slots: u32,
    ) -> MsbGroup {
        MsbGroup {
            home,
            images,
            proxy,
            slots,
        }
    }

    async fn msb(&self, args: &[&str]) -> Result<String, GroupError> {
        let out = self.msb_out(args).await?;
        if out.code == 0 {
            Ok(String::from_utf8_lossy(&out.stdout).into_owned())
        } else {
            let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
            Err(GroupError::Other(format!("msb {}: {err}", args[0])))
        }
    }

    async fn msb_out(&self, args: &[&str]) -> Result<ExecOutput, GroupError> {
        let mut cmd = crate::harness::msb_command(self.home.as_deref());
        cmd.args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        let out = tokio::time::timeout(CLI_BOUND, cmd.output())
            .await
            .map_err(|_| GroupError::Other(format!("msb {}: no answer", args[0])))?
            .map_err(|e| GroupError::Other(format!("msb: {e}")))?;
        Ok(ExecOutput {
            code: out.status.code().unwrap_or(-1),
            stdout: out.stdout,
            stderr: out.stderr,
        })
    }

    async fn read_raw(&self, name: &str) -> Result<Option<Value>, GroupError> {
        match self.msb(&["inspect", name, "--format", "json"]).await {
            Ok(raw) => serde_json::from_str(&raw)
                .map(Some)
                .map_err(|e| GroupError::Other(e.to_string())),
            Err(e) if is_missing(&e) => Ok(None),
            Err(e) => Err(e),
        }
    }

    async fn read(&self, name: &str) -> Result<Option<SandboxInfo>, GroupError> {
        Ok(self.read_raw(name).await?.map(|v| info_of(name, &v)))
    }

    /// The node started again and has no listener for a sandbox that still
    /// runs: opens it at the only port that the sandbox can reach.
    async fn open_again(&self, name: &str, p: &EgressPolicy) -> Result<(), GroupError> {
        let v = self.read_raw(name).await?.ok_or(GroupError::Gone)?;
        let port = proxy_port(&v)
            .ok_or_else(|| GroupError::Other("the sandbox names no proxy port".into()))?;
        self.proxy
            .open_at(name, p.clone(), (Ipv4Addr::LOCALHOST, port).into())
            .await
            .map(|_| ())
            .map_err(|e| GroupError::Other(format!("the egress proxy at port {port}: {e}")))
    }
}

#[async_trait::async_trait]
impl SandboxGroup for MsbGroup {
    async fn probe(&self) -> Result<Capabilities, GroupError> {
        let raw = self.msb(&["image", "ls", "--format", "json"]).await?;
        let have: Vec<Value> = serde_json::from_str(&raw).unwrap_or_default();
        let mut images = Vec::new();
        for v in have {
            let (Some(r), d) = (v["reference"].as_str(), v["digest"].as_str()) else {
                continue;
            };
            if self.images.is_empty() || self.images.iter().any(|i| i == r) {
                images.push(r.to_string());
                images.extend(d.map(str::to_string));
            }
        }
        Ok(Capabilities {
            kinds: vec![SandboxKind::Microsandbox],
            images,
            max_sandboxes: self.slots,
            shared: false,
            needs_keepalive: false,
            suspend: false,
            snapshot: false,
            exec: true,
            set_egress: true,
            stage_file: false,
            transform_on_upgrade: true,
        })
    }

    async fn free_memory(&self) -> Option<u64> {
        tokio::task::spawn_blocking(ether_os::memory::free_mib)
            .await
            .ok()
            .flatten()
    }

    async fn create(&self, spec: &SandboxSpec) -> Result<SandboxRef, GroupError> {
        let sb = SandboxRef {
            name: spec.name.clone(),
            kind: SandboxKind::Microsandbox,
        };
        let addr = self
            .proxy
            .open(
                &spec.name,
                spec.egress.clone(),
                IpAddr::V4(Ipv4Addr::LOCALHOST),
            )
            .await
            .map_err(|e| GroupError::Other(format!("the egress proxy: {e}")))?;
        if self.read(&spec.name).await?.is_some() {
            return Ok(sb);
        }
        let args = run_args(spec, addr.port());
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        if let Err(e) = self.msb(&args).await {
            // A create that raced with another of the same name.
            if self.read(&spec.name).await?.is_none() {
                self.proxy.close(&spec.name);
                return Err(e);
            }
        }
        Ok(sb)
    }

    fn has_services(&self, _kind: SandboxKind) -> bool {
        true
    }

    async fn services_image(&self, _kind: SandboxKind, tmp: &Path) -> Result<(), GroupError> {
        crate::services_image::get_image(tmp, self.home.as_deref())
            .await
            .map_err(GroupError::Other)
    }

    async fn destroy(&self, sb: &SandboxRef) -> Result<(), GroupError> {
        self.proxy.close(&sb.name);
        // `rm` of a missing sandbox exits 1 with no message: tell by inspect.
        if self.read(&sb.name).await?.is_none() {
            return Ok(());
        }
        match self.msb(&["rm", "-f", "-q", &sb.name]).await {
            Ok(_) => Ok(()),
            Err(e) => match self.read(&sb.name).await? {
                None => Ok(()),
                Some(_) => Err(e),
            },
        }
    }

    async fn list(
        &self,
        labels: &BTreeMap<String, String>,
    ) -> Result<Vec<SandboxInfo>, GroupError> {
        let pairs: Vec<String> = labels.iter().map(|(k, v)| format!("{k}={v}")).collect();
        let mut args = vec!["ls", "--format", "json"];
        for p in &pairs {
            args.extend(["--label", p.as_str()]);
        }
        // `ls` does not show labels; `inspect` below reads them, and only
        // sandboxes with a run label are this group's.
        let raw = self.msb(&args).await?;
        let rows: Vec<Value> =
            serde_json::from_str(&raw).map_err(|e| GroupError::Other(e.to_string()))?;
        let mut out = Vec::new();
        for row in rows {
            let Some(name) = row["name"].as_str() else {
                continue;
            };
            match self.read(name).await {
                Ok(Some(info))
                    if has_labels(&info.labels, labels) && info.label(LABEL_RUN).is_some() =>
                {
                    out.push(info)
                }
                Ok(_) => {}
                // Listed but not readable now: its state is unknown, and
                // its labels are not known either, so it cannot be matched.
                Err(_) => {}
            }
        }
        out.sort_by(|a, b| a.sb.cmp(&b.sb));
        Ok(out)
    }

    async fn inspect(&self, sb: &SandboxRef) -> Result<Option<SandboxInfo>, GroupError> {
        self.read(&sb.name).await
    }

    async fn exec(&self, sb: &SandboxRef, argv: &[&str]) -> Result<ExecOutput, GroupError> {
        let mut args = vec!["exec", sb.name.as_str(), "--"];
        args.extend(argv);
        self.msb_out(&args).await
    }

    async fn set_egress(&self, sb: &SandboxRef, p: &EgressPolicy) -> Result<(), GroupError> {
        match self.proxy.set_policy(&sb.name, p.clone()) {
            Ok(true) => Ok(()),
            Ok(false) => self.open_again(&sb.name, p).await,
            Err(e) => Err(GroupError::Other(e)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn run_denies_egress_but_the_proxy_port() {
        let spec = SandboxSpec {
            name: "ether-d-r-e1".into(),
            image: "ghcr.io/x/y:1".into(),
            labels: labels("d", "s", "r", 1, "n", SandboxKind::Microsandbox),
            size: Size {
                cpu_milli: 1500,
                memory_mib: 512,
                disk_mib: None,
                pids: Some(64),
            },
            egress: EgressPolicy::deny_all(),
            env: BTreeMap::new(),
            command: vec!["sleep".into(), "9".into()],
            reference: None,
            data_disk: None,
        };
        let s = run_args(&spec, 47001).join(" ");
        assert!(
            s.starts_with(
                "run -d -q --name ether-d-r-e1 --cpus 2 --memory 512M --root-disk 20480M"
            ),
            "{s}"
        );
        assert!(s.contains("--rlimit nproc=64"));
        assert!(s.contains("--net-default-egress deny --net-rule allow@host:tcp:47001"));
        assert!(s.contains("--label ether.run=r"));
        assert!(s.contains(&format!(
            "{EGRESS_ENV}=http://host.microsandbox.internal:47001"
        )));
        assert!(s.ends_with("ghcr.io/x/y:1 -- sleep 9"), "{s}");
    }

    #[tokio::test]
    async fn an_idle_sandbox_is_never_paused() {
        let g = MsbGroup::new(None, Vec::new(), EgressProxy::new(), 1);
        let sb = SandboxRef {
            name: "x".into(),
            kind: SandboxKind::Microsandbox,
        };
        for r in [g.stop(&sb).await, g.resume(&sb).await] {
            assert!(matches!(r, Err(GroupError::Unsupported(_))), "{r:?}");
        }
    }

    #[test]
    fn a_sandbox_tells_the_port_of_its_proxy() {
        let of = |url: &str| {
            proxy_port(&serde_json::json!({"config": {"env": [
                {"key": "PATH", "value": "/bin:/usr/bin"},
                {"key": EGRESS_ENV, "value": url},
            ]}}))
        };
        assert_eq!(of("http://host.microsandbox.internal:47001"), Some(47001));
        assert_eq!(of("http://host.microsandbox.internal"), None);
        assert_eq!(proxy_port(&serde_json::json!({"config": {}})), None);
    }

    #[test]
    fn inspect_output_becomes_a_sandbox() {
        let v = serde_json::json!({
            "status": "Running",
            "pause": {"paused": false},
            "config": {
                "labels": {"ether.run": "r"},
                "resources": {"cpus": 2, "memory_mib": 4096},
                "image": {"Oci": {"reference": "img:1"}}
            }
        });
        let i = info_of("x", &v);
        assert_eq!(i.state, SandboxState::Running);
        assert_eq!(i.label(LABEL_RUN), Some("r"));
        assert_eq!(i.size.map(|s| s.memory_mib), Some(4096));
        assert_eq!(i.image.as_deref(), Some("img:1"));
        let paused = serde_json::json!({"status": "Running", "pause": {"paused": true}});
        assert_eq!(state_of(&paused), SandboxState::Suspended);
        assert_eq!(state_of(&serde_json::json!({})), SandboxState::Unknown);
    }
}
