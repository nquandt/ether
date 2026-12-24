//! The Docker backend, through the `docker` CLI (Docker Engine, Docker
//! Desktop, or Podman with a Docker-compatible CLI).
//!
//! **Egress** (design, section 7): each sandbox runs on the group's internal
//! network (`docker network create --internal`), which has no route out. One
//! small forwarder container sits on that network (alias `ether-egress`)
//! and on the default bridge. It is a TCP relay of a few lines of Node, run
//! from the sandbox image: for each connection it sends one line with a
//! secret and the caller's address on the internal network, then relays the
//! bytes to the node's egress proxy on the host. The proxy maps the address
//! to the sandbox (the group reads it with `docker inspect` after the
//! create) and applies that sandbox's policy, header transforms included.
//! The secret is only in the forwarder's environment, so another process
//! cannot speak for a sandbox.
//!
//! The policy is evaluated in the node, not in the forwarder: the forwarder
//! holds no policy and no token.
//!
//! **Limits:** `--cpus`, `--memory`, `--pids-limit`. A disk cap is not
//! applied (Docker has none for the default storage driver).

use std::collections::BTreeMap;
use std::net::IpAddr;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

use super::egress::EgressProxy;
use super::*;

/// The forwarder's address on the internal network, as a sandbox sees it.
pub const FORWARDER_ALIAS: &str = "ether-egress";
const FORWARDER_PORT: u16 = 8080;
/// The label of the group's network and forwarder (not `ether.deployment`,
/// so the sweep never takes them for sandboxes).
const LABEL_EGRESS: &str = "ether.egress";
/// The longest a `docker` command may take.
const CLI_BOUND: Duration = Duration::from_secs(120);

/// The forwarder: a TCP relay with a first line (see the module docs).
const FORWARDER_JS: &str = r#"
const net = require('net');
const secret = process.env.ETHER_FWD_SECRET, host = process.env.ETHER_FWD_HOST, port = +process.env.ETHER_FWD_PORT;
net.createServer((c) => {
  c.pause();
  const u = net.connect(port, host, () => {
    u.write(`ETHER-FWD ${secret} ${c.remoteAddress}\r\n`);
    c.pipe(u); u.pipe(c); c.resume();
  });
  u.on('error', () => c.destroy());
  c.on('error', () => u.destroy());
}).listen(8080);
"#;

pub struct DockerOpts {
    pub deployment: String,
    pub node: String,
    /// The images this group offers (for `probe`).
    pub images: Vec<String>,
    /// The image of the forwarder: any image with Node (the sandbox image).
    pub forwarder_image: String,
    pub proxy: Arc<EgressProxy>,
    pub slots: u32,
}

struct Ready {
    network: String,
}

/// See the module documentation.
pub struct DockerGroup {
    opts: DockerOpts,
    /// The network and the forwarder, once made.
    ready: tokio::sync::Mutex<Option<Ready>>,
    /// The names of the network and the forwarder: one per node, as two
    /// nodes may share a machine.
    tag: String,
}

/// Runs `docker` with `args`; stdout, or the error with stderr.
async fn docker(args: &[&str]) -> Result<String, GroupError> {
    docker_in(args, None).await
}

async fn docker_in(args: &[&str], input: Option<&[u8]>) -> Result<String, GroupError> {
    let mut cmd = Command::new("docker");
    cmd.args(args)
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let mut child = cmd
        .spawn()
        .map_err(|e| GroupError::Other(format!("docker: {e}")))?;
    if let (Some(bytes), Some(mut stdin)) = (input, child.stdin.take()) {
        stdin
            .write_all(bytes)
            .await
            .map_err(|e| GroupError::Other(format!("docker: {e}")))?;
    }
    let out = tokio::time::timeout(CLI_BOUND, child.wait_with_output())
        .await
        .map_err(|_| GroupError::Other(format!("docker {}: no answer", args[0])))?
        .map_err(|e| GroupError::Other(format!("docker: {e}")))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        Err(GroupError::Other(format!(
            "docker {}: {}",
            args[0],
            String::from_utf8_lossy(&out.stderr).trim()
        )))
    }
}

fn is_missing(e: &GroupError) -> bool {
    matches!(e, GroupError::Other(m) if m.contains("No such") || m.contains("not found"))
}

/// The state of `docker inspect`'s `.State.Status`.
fn state_of(status: Option<&str>) -> SandboxState {
    match status {
        Some("running") => SandboxState::Running,
        Some("created" | "restarting") => SandboxState::Starting,
        Some("paused") => SandboxState::Suspended,
        Some("exited" | "dead") => SandboxState::Stopped,
        _ => SandboxState::Unknown,
    }
}

/// A sandbox from one entry of `docker inspect`.
fn info_of(v: &Value) -> Option<SandboxInfo> {
    let name = v["Name"].as_str()?.trim_start_matches('/').to_string();
    let labels: BTreeMap<String, String> = v["Config"]["Labels"]
        .as_object()
        .map(|m| {
            m.iter()
                .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string())))
                .collect()
        })
        .unwrap_or_default();
    let hc = &v["HostConfig"];
    let size = match (hc["NanoCpus"].as_u64(), hc["Memory"].as_u64()) {
        (Some(n), Some(m)) if n > 0 && m > 0 => Some(Size {
            cpu_milli: (n / 1_000_000) as u32,
            memory_mib: m / (1024 * 1024),
            disk_mib: None,
            pids: hc["PidsLimit"]
                .as_u64()
                .filter(|p| *p > 0)
                .map(|p| p as u32),
        }),
        _ => None,
    };
    Some(SandboxInfo {
        sb: SandboxRef {
            name,
            kind: SandboxKind::Docker,
        },
        labels,
        state: state_of(v["State"]["Status"].as_str()),
        size,
        image: v["Config"]["Image"].as_str().map(str::to_string),
    })
}

/// `docker run` arguments for a sandbox (without the image and command).
fn run_args(spec: &SandboxSpec, network: &str) -> Vec<String> {
    let mut a: Vec<String> = vec![
        "run".into(),
        "-d".into(),
        "--name".into(),
        spec.name.clone(),
        "--network".into(),
        network.into(),
        "--cpus".into(),
        format!(
            "{}.{:03}",
            spec.size.cpu_milli / 1000,
            spec.size.cpu_milli % 1000
        ),
        "--memory".into(),
        format!("{}m", spec.size.memory_mib),
    ];
    if let Some(p) = spec.size.pids {
        a.extend(["--pids-limit".into(), p.to_string()]);
    }
    for (k, v) in &spec.labels {
        a.extend(["--label".into(), format!("{k}={v}")]);
    }
    for (k, v) in &spec.env {
        a.extend(["-e".into(), format!("{k}={v}")]);
    }
    a.extend([
        "-e".into(),
        format!("{EGRESS_ENV}=http://{FORWARDER_ALIAS}:{FORWARDER_PORT}"),
    ]);
    if let Some(r) = &spec.reference {
        a.extend(["-v".into(), format!("{}:{REFERENCE_MOUNT}:ro", r.display())]);
    }
    a.push(spec.image.clone());
    a.extend(spec.command.iter().cloned());
    a
}

impl DockerGroup {
    pub fn new(opts: DockerOpts) -> DockerGroup {
        let tag =
            crate::app::sha256_hex(&format!("{}/{}", opts.deployment, opts.node))[..12].to_string();
        DockerGroup {
            opts,
            ready: tokio::sync::Mutex::new(None),
            tag,
        }
    }

    fn network(&self) -> String {
        format!("ether-sbx-{}", self.tag)
    }

    fn forwarder(&self) -> String {
        format!("ether-egress-{}", self.tag)
    }

    /// Makes the internal network, the proxy's shared listener and the
    /// forwarder, once per process (a forwarder of an earlier process is
    /// replaced: its secret and port are gone).
    async fn ready(&self) -> Result<String, GroupError> {
        let mut ready = self.ready.lock().await;
        if let Some(r) = &*ready {
            return Ok(r.network.clone());
        }
        let network = self.network();
        let egress_label = format!("{LABEL_EGRESS}={}", self.opts.deployment);
        if docker(&["network", "inspect", &network]).await.is_err() {
            docker(&[
                "network",
                "create",
                "--internal",
                "--label",
                &egress_label,
                &network,
            ])
            .await?;
        }
        let mut binds = vec![IpAddr::from([127, 0, 0, 1])];
        if ether_os::Os::current() == ether_os::Os::Linux
            && let Some(b) = crate::harness::docker_bridge().await
        {
            binds.push(b);
        }
        let secret = crate::app::random_hex(24);
        let port = self
            .opts
            .proxy
            .open_shared(&binds, secret.clone())
            .await
            .map_err(|e| GroupError::Other(format!("the egress proxy: {e}")))?;
        let fwd = self.forwarder();
        let _ = docker(&["rm", "-f", &fwd]).await;
        docker(&[
            "run",
            "-d",
            "--name",
            &fwd,
            "--label",
            &egress_label,
            "--add-host",
            "host.docker.internal:host-gateway",
            "--memory",
            "64m",
            "-e",
            &format!("ETHER_FWD_SECRET={secret}"),
            "-e",
            "ETHER_FWD_HOST=host.docker.internal",
            "-e",
            &format!("ETHER_FWD_PORT={port}"),
            &self.opts.forwarder_image,
            "node",
            "-e",
            FORWARDER_JS,
        ])
        .await?;
        docker(&[
            "network",
            "connect",
            "--alias",
            FORWARDER_ALIAS,
            &network,
            &fwd,
        ])
        .await?;
        *ready = Some(Ready {
            network: network.clone(),
        });
        Ok(network)
    }

    /// Removes the forwarder and the internal network (a test's cleanup; a
    /// node keeps them while it runs). The sandboxes must be gone first.
    pub async fn teardown(&self) -> Result<(), GroupError> {
        *self.ready.lock().await = None;
        let _ = docker(&["rm", "-f", &self.forwarder()]).await;
        match docker(&["network", "rm", &self.network()]).await {
            Err(e) if !is_missing(&e) => Err(e),
            _ => Ok(()),
        }
    }

    /// The sandbox's address on the internal network.
    async fn address(&self, name: &str, network: &str) -> Result<IpAddr, GroupError> {
        let raw = docker(&[
            "inspect",
            "--format",
            "{{json .NetworkSettings.Networks}}",
            name,
        ])
        .await?;
        let v: Value =
            serde_json::from_str(raw.trim()).map_err(|e| GroupError::Other(e.to_string()))?;
        v[network]["IPAddress"]
            .as_str()
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| GroupError::Other(format!("{name}: no address on {network}")))
    }

    async fn inspect_names(&self, names: &[&str]) -> Result<Vec<SandboxInfo>, GroupError> {
        if names.is_empty() {
            return Ok(Vec::new());
        }
        let mut args = vec!["inspect", "--type", "container"];
        args.extend(names);
        // A container that went away between `ps` and `inspect` is an error
        // for the whole call; read them one by one then.
        match docker(&args).await {
            Ok(raw) => {
                let v: Vec<Value> =
                    serde_json::from_str(&raw).map_err(|e| GroupError::Other(e.to_string()))?;
                Ok(v.iter().filter_map(info_of).collect())
            }
            Err(e) if is_missing(&e) && names.len() > 1 => {
                let mut out = Vec::new();
                for n in names {
                    if let Ok(raw) = docker(&["inspect", "--type", "container", n]).await {
                        let v: Vec<Value> = serde_json::from_str(&raw).unwrap_or_default();
                        out.extend(v.iter().filter_map(info_of));
                    }
                }
                Ok(out)
            }
            Err(e) if is_missing(&e) => Ok(Vec::new()),
            Err(e) => Err(e),
        }
    }
}

#[async_trait::async_trait]
impl SandboxGroup for DockerGroup {
    async fn probe(&self) -> Result<Capabilities, GroupError> {
        docker(&["info", "--format", "{{.ServerVersion}}"]).await?;
        let mut images = Vec::new();
        for i in &self.opts.images {
            if let Ok(raw) =
                docker(&["image", "inspect", "--format", "{{json .RepoDigests}}", i]).await
            {
                images.push(i.clone());
                let digests: Vec<String> = serde_json::from_str(raw.trim()).unwrap_or_default();
                images.extend(digests);
            }
        }
        Ok(Capabilities {
            kinds: vec![SandboxKind::Docker],
            images,
            max_sandboxes: self.opts.slots,
            shared: false,
            needs_keepalive: false,
            suspend: true,
            snapshot: false,
            exec: true,
            set_egress: true,
            stage_file: true,
            transform_on_upgrade: true,
        })
    }

    async fn create(&self, spec: &SandboxSpec) -> Result<SandboxRef, GroupError> {
        spec.egress.validate().map_err(GroupError::Other)?;
        let sb = SandboxRef {
            name: spec.name.clone(),
            kind: SandboxKind::Docker,
        };
        let network = self.ready().await?;
        let exists = !self.inspect_names(&[&spec.name]).await?.is_empty();
        if !exists {
            let args = run_args(spec, &network);
            let args: Vec<&str> = args.iter().map(String::as_str).collect();
            if let Err(e) = docker(&args).await {
                // A create that raced with another of the same name: that
                // one's sandbox is the answer.
                let raced = matches!(&e, GroupError::Other(m) if m.contains("Conflict"));
                if !raced {
                    return Err(e);
                }
            }
        }
        let ip = self.address(&spec.name, &network).await?;
        self.opts
            .proxy
            .map_ip(ip, &spec.name, spec.egress.clone())
            .map_err(GroupError::Other)?;
        Ok(sb)
    }

    async fn destroy(&self, sb: &SandboxRef) -> Result<(), GroupError> {
        self.opts.proxy.close(&sb.name);
        match docker(&["rm", "-f", &sb.name]).await {
            Ok(_) => Ok(()),
            Err(e) if is_missing(&e) => Ok(()),
            Err(e) => Err(e),
        }
    }

    async fn list(
        &self,
        labels: &BTreeMap<String, String>,
    ) -> Result<Vec<SandboxInfo>, GroupError> {
        let mut args = vec![
            "ps".to_string(),
            "-a".into(),
            "--format".into(),
            "{{.Names}}".into(),
        ];
        // Only containers that carry the run label are sandboxes.
        args.extend(["--filter".into(), format!("label={LABEL_RUN}")]);
        for (k, v) in labels {
            args.extend(["--filter".into(), format!("label={k}={v}")]);
        }
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let raw = docker(&args).await?;
        let names: Vec<&str> = raw
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .collect();
        let mut out: Vec<SandboxInfo> = self
            .inspect_names(&names)
            .await?
            .into_iter()
            .filter(|i| has_labels(&i.labels, labels))
            .collect();
        out.sort_by(|a, b| a.sb.cmp(&b.sb));
        Ok(out)
    }

    async fn inspect(&self, sb: &SandboxRef) -> Result<Option<SandboxInfo>, GroupError> {
        Ok(self.inspect_names(&[&sb.name]).await?.into_iter().next())
    }

    async fn out_of_memory(&self, sb: &SandboxRef) -> bool {
        // Not by the exit code: 137 is each SIGKILL, also a `docker kill`.
        docker(&["inspect", "--format", "{{.State.OOMKilled}}", &sb.name])
            .await
            .is_ok_and(|o| o.trim() == "true")
    }

    async fn stop(&self, sb: &SandboxRef) -> Result<(), GroupError> {
        docker(&["pause", &sb.name]).await.map(|_| ())
    }

    async fn resume(&self, sb: &SandboxRef) -> Result<(), GroupError> {
        docker(&["unpause", &sb.name]).await.map(|_| ())
    }

    async fn exec(&self, sb: &SandboxRef, argv: &[&str]) -> Result<ExecOutput, GroupError> {
        let out = Command::new("docker")
            .arg("exec")
            .arg(&sb.name)
            .args(argv)
            .stdin(Stdio::null())
            .kill_on_drop(true)
            .output();
        let out = tokio::time::timeout(CLI_BOUND, out)
            .await
            .map_err(|_| GroupError::Other("docker exec: no answer".into()))?
            .map_err(|e| GroupError::Other(format!("docker: {e}")))?;
        Ok(ExecOutput {
            code: out.status.code().unwrap_or(-1),
            stdout: out.stdout,
            stderr: out.stderr,
        })
    }

    async fn set_egress(&self, sb: &SandboxRef, p: &EgressPolicy) -> Result<(), GroupError> {
        match self.opts.proxy.set_policy(&sb.name, p.clone()) {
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
        docker_in(
            &[
                "exec",
                "-i",
                &sb.name,
                "sh",
                "-c",
                "cat > \"$1\"",
                "sh",
                path,
            ],
            Some(bytes),
        )
        .await
        .map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec() -> SandboxSpec {
        SandboxSpec {
            name: "ether-d-r-e1".into(),
            image: "img@sha256:abc".into(),
            labels: labels("d", "s", "r", 1, "n", SandboxKind::Docker),
            size: Size {
                cpu_milli: 1500,
                memory_mib: 512,
                disk_mib: Some(1024),
                pids: Some(64),
            },
            egress: EgressPolicy::deny_all(),
            env: BTreeMap::from([("A".into(), "b".into())]),
            command: vec!["sleep".into(), "9".into()],
            reference: None,
        }
    }

    #[test]
    fn run_maps_the_size_the_labels_and_the_network() {
        let a = run_args(&spec(), "net1");
        let s = a.join(" ");
        assert!(
            s.starts_with("run -d --name ether-d-r-e1 --network net1 "),
            "{s}"
        );
        assert!(
            s.contains("--cpus 1.500 --memory 512m --pids-limit 64"),
            "{s}"
        );
        assert!(s.contains("--label ether.run=r"), "{s}");
        assert!(s.contains("-e A=b"));
        assert!(s.contains(&format!("{EGRESS_ENV}=http://ether-egress:8080")));
        assert!(s.ends_with("img@sha256:abc sleep 9"), "{s}");
        assert!(!s.contains("bridge"), "no default bridge for a sandbox");
    }

    #[test]
    fn inspect_output_becomes_a_sandbox() {
        let v = serde_json::json!({
            "Name": "/ether-d-r-e1",
            "State": {"Status": "running"},
            "Config": {"Image": "img", "Labels": {"ether.run": "r"}},
            "HostConfig": {"NanoCpus": 1500000000u64, "Memory": 536870912u64, "PidsLimit": 64}
        });
        let i = info_of(&v).expect("info");
        assert_eq!(i.sb.name, "ether-d-r-e1");
        assert_eq!(i.state, SandboxState::Running);
        assert_eq!(i.label(LABEL_RUN), Some("r"));
        assert_eq!(
            i.size,
            Some(Size {
                cpu_milli: 1500,
                memory_mib: 512,
                disk_mib: None,
                pids: Some(64)
            })
        );
        assert_eq!(state_of(Some("paused")), SandboxState::Suspended);
        assert_eq!(state_of(Some("exited")), SandboxState::Stopped);
        assert_eq!(state_of(Some("removing")), SandboxState::Unknown);
        assert_eq!(state_of(None), SandboxState::Unknown);
    }
}
