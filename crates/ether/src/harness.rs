//! The Pi harness adapter: Pi in RPC mode, in a container sandbox.
//!
//! - The node clones the repository into a work folder and mounts it at
//!   `/work`. Git credentials stay on the node.
//! - Pi talks to a model only through the node's gateway, with a run token.
//! - The `ask_person` tool (an extension) turns a question into an RPC dialog,
//!   which the runner sends to the Inbox.

use std::path::{Path, PathBuf};
use std::process::Stdio;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::mpsc;

/// The Pi version in the sandbox image.
pub const PI_VERSION: &str = "1.5.2";

/// The `ask_person` tool for Pi (`sandbox/ask.ts`).
pub const ASK_EXTENSION: &str = include_str!("../../../sandbox/ask.ts");
/// The tools for the end of a message (`sandbox/end.ts`), for a run with
/// [`Spec::repo`].
pub const END_EXTENSION: &str = include_str!("../../../sandbox/end.ts");
/// The recall tools for the Assistant (`sandbox/recall.ts`): loaded only for
/// a run with [`Spec::recall`].
pub const RECALL_EXTENSION: &str = include_str!("../../../sandbox/recall.ts");

/// The sandbox image recipe (`sandbox/Dockerfile`). CI builds it and pushes
/// it to [`crate::sandbox_image::reference`].
pub const DOCKERFILE: &str = include_str!("../../../sandbox/Dockerfile");

/// How a run's harness runs.
#[derive(
    Clone,
    Copy,
    Debug,
    PartialEq,
    Eq,
    Hash,
    PartialOrd,
    Ord,
    serde::Serialize,
    serde::Deserialize,
    utoipa::ToSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum SandboxKind {
    /// A microsandbox microVM per run (the default): `msb run --stream`.
    Microsandbox,
    /// A Docker container per run: the fallback where microsandbox does not
    /// run.
    Docker,
    /// Pi as a plain process on the node, with no sandbox. Only for tests;
    /// the agent can read the node's files. Ether never picks it by itself.
    Host,
    /// A sandbox in an Azure Container Apps sandbox group: only through the
    /// sandbox group (`sandbox::aca`) and the runner. The stdio path of
    /// [`Pi`] does not run on it.
    Aca,
}

pub struct Spec {
    pub run: String,
    pub kind: SandboxKind,
    pub workspace: PathBuf,
    /// Pi's agent folder for this run: `models.json` and the session.
    pub home: PathBuf,
    /// The gateway base as the sandbox sees it.
    pub gateway: String,
    pub token: String,
    pub api: String,
    pub model: String,
    /// The model in Pi's `models.json` (see [`crate::pi_models::entry`]).
    pub model_entry: Value,
    /// The system prompt addition (the persona and the rules of the run).
    pub instructions: String,
    /// Load the recall tools: the Assistant in the person's own space.
    pub recall: bool,
    /// The run has a repository: load `keep_changes` and `open_pr`.
    pub repo: bool,
    /// A saved session to resume.
    pub session: Option<String>,
    /// The microsandbox home (`MSB_HOME`) of the node, if set in the config.
    pub msb_home: Option<PathBuf>,
    pub size: crate::sandbox::Size,
}

pub struct Pi {
    child: Child,
    stdin: ChildStdin,
    events: mpsc::Receiver<Value>,
    container: Option<String>,
    kind: SandboxKind,
    msb_home: Option<PathBuf>,
    pub home: PathBuf,
    /// The last lines that Pi wrote to stderr, for the error of a failed run.
    errors: std::sync::Arc<std::sync::Mutex<std::collections::VecDeque<String>>>,
}

/// The gateway base as a sandbox of `kind` sees it, for the gateway listener
/// at `port` (see `gateway_http` in the node config). Each name points at the
/// host: Docker maps `host.docker.internal` to `host-gateway` (the bridge
/// gateway on Linux, the host's loopback on Docker Desktop); microsandbox
/// sends `host.microsandbox.internal` to the host's loopback.
pub fn gateway_base(kind: SandboxKind, port: u16) -> String {
    match kind {
        SandboxKind::Docker => format!("http://host.docker.internal:{port}"),
        SandboxKind::Microsandbox => format!("http://host.microsandbox.internal:{port}"),
        SandboxKind::Host | SandboxKind::Aca => format!("http://127.0.0.1:{port}"),
    }
}

/// Pi's `models.json` for a run: one provider, the node's gateway with the
/// run token. The recall tools (`sandbox/recall.ts`) read the same base.
pub fn models_json(spec: &Spec) -> Value {
    let base = format!("{}/gw/{}", spec.gateway, spec.token);
    json!({"providers": {"ether": provider(&base, &spec.token, &spec.api, &spec.model_entry)}})
}

/// Ether as the one model provider of Pi, in a sandbox and in a terminal
/// (`ether chat`). `entry` is of [`crate::pi_models::entry`].
pub fn provider(base: &str, key: &str, api: &str, entry: &Value) -> Value {
    json!({
        "name": "Ether gateway",
        "baseUrl": base,
        "api": api,
        "apiKey": key,
        "models": [entry]
    })
}

/// Pi's `settings.json`: no limit on the time that an answer takes. The
/// gateway holds a call while the model's service is over its rate limit,
/// longer than Pi's own 5 minutes.
pub fn settings_json() -> Value {
    json!({"httpIdleTimeoutMs": 0})
}

/// The gateway address of the default Docker bridge (where `host-gateway`
/// points on Linux), if Docker answers.
pub async fn docker_bridge() -> Option<std::net::IpAddr> {
    let out = Command::new("docker")
        .args([
            "network",
            "inspect",
            "bridge",
            "--format",
            "{{range .IPAM.Config}}{{.Gateway}} {{end}}",
        ])
        .stdin(Stdio::null())
        .output()
        .await
        .ok()?;
    if !out.status.success() {
        return None;
    }
    String::from_utf8_lossy(&out.stdout)
        .split_whitespace()
        .filter_map(|s| s.parse::<std::net::IpAddr>().ok())
        .find(|ip| ip.is_ipv4())
}

/// The address of a running Docker container on its network, as the host
/// sees its calls on the bridge. `docker run` creates the container a moment
/// after it starts, so this asks again for up to 10 s; none if Docker does
/// not tell (the run then goes on with an unbound token).
pub async fn container_ip(name: &str) -> Option<std::net::IpAddr> {
    for _ in 0..100 {
        let out = Command::new("docker")
            .args([
                "inspect",
                "--format",
                "{{range .NetworkSettings.Networks}}{{.IPAddress}} {{end}}",
                name,
            ])
            .stdin(Stdio::null())
            .output()
            .await
            .ok()?;
        if out.status.success()
            && let Some(ip) = parse_ips(&String::from_utf8_lossy(&out.stdout))
        {
            return Some(ip);
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    None
}

/// The one IPv4 address in `docker inspect` output; none for no address or
/// for more than one network (the gateway could not tell which one calls).
fn parse_ips(s: &str) -> Option<std::net::IpAddr> {
    let ips: Vec<std::net::IpAddr> = s
        .split_whitespace()
        .filter_map(|w| w.parse().ok())
        .filter(|ip: &std::net::IpAddr| ip.is_ipv4() && !ip.is_unspecified())
        .collect();
    match ips.as_slice() {
        [ip] => Some(*ip),
        _ => None,
    }
}

impl Pi {
    pub async fn start(spec: &Spec) -> std::io::Result<Pi> {
        if spec.kind == SandboxKind::Aca {
            return Err(std::io::Error::other(ACA_NO_STDIO));
        }
        std::fs::create_dir_all(spec.home.join("sessions"))?;
        std::fs::create_dir_all(&spec.workspace)?;
        std::fs::write(
            spec.home.join("models.json"),
            serde_json::to_vec_pretty(&models_json(spec))?,
        )?;
        std::fs::write(spec.home.join("settings.json"), settings_json().to_string())?;
        std::fs::write(spec.home.join("ask.ts"), ASK_EXTENSION)?;
        if spec.repo {
            std::fs::write(spec.home.join("end.ts"), END_EXTENSION)?;
        }
        if spec.recall {
            std::fs::write(spec.home.join("recall.ts"), RECALL_EXTENSION)?;
        }
        std::fs::write(spec.home.join("ETHER.md"), &spec.instructions)?;
        let resume = match &spec.session {
            Some(s) => {
                let s = with_cwd(s, &work_dir_of(spec));
                std::fs::write(spec.home.join("sessions").join("resume.jsonl"), s)?;
                true
            }
            None => false,
        };

        let (agent_dir, work_dir) = match spec.kind {
            SandboxKind::Docker | SandboxKind::Microsandbox => {
                ("/root/.pi/agent".to_string(), "/work".to_string())
            }
            SandboxKind::Host | SandboxKind::Aca => (
                spec.home.to_string_lossy().into_owned(),
                spec.workspace.to_string_lossy().into_owned(),
            ),
        };
        let mut pi_args: Vec<String> = vec![
            "--mode".into(),
            "rpc".into(),
            "--provider".into(),
            "ether".into(),
            "--model".into(),
            spec.model.clone(),
            "-na".into(),
            "-e".into(),
            format!("{agent_dir}/ask.ts"),
            "--append-system-prompt".into(),
            format!("{agent_dir}/ETHER.md"),
            "--session-dir".into(),
            format!("{agent_dir}/sessions"),
        ];
        if spec.repo {
            pi_args.push("-e".into());
            pi_args.push(format!("{agent_dir}/end.ts"));
        }
        if spec.recall {
            pi_args.push("-e".into());
            pi_args.push(format!("{agent_dir}/recall.ts"));
        }
        if resume {
            pi_args.push("--session".into());
            pi_args.push(format!("{agent_dir}/sessions/resume.jsonl"));
        }

        let memory = format!("{}M", spec.size.memory_mib);
        let cpus = spec.size.cpu_milli.div_ceil(1000).max(1).to_string();
        let pids = spec.size.pids.unwrap_or(512).to_string();
        let (mut cmd, container) = match spec.kind {
            SandboxKind::Docker => {
                let name = format!("ether-{}", spec.run);
                let mut c = Command::new("docker");
                c.args(["run", "-i", "--rm", "--name", &name])
                    .args(["--add-host", "host.docker.internal:host-gateway"])
                    .args(["--memory", &memory, "--cpus", &cpus, "--pids-limit", &pids])
                    .arg("-v")
                    .arg(format!("{}:/work", spec.workspace.display()))
                    .arg("-v")
                    .arg(format!("{}:/root/.pi/agent", spec.home.display()))
                    .args(["-e", "PI_CODING_AGENT_DIR=/root/.pi/agent", "-w", &work_dir])
                    .arg(crate::sandbox_image::reference())
                    .arg("pi")
                    .args(&pi_args);
                (c, Some(name))
            }
            SandboxKind::Microsandbox => {
                let name = format!("ether-{}", spec.run);
                let mut c = msb_command(spec.msb_home.as_deref());
                c.args(["run", "--name", &name, "--replace", "--stream", "--quiet"])
                    // The host profile lets the VM reach the node's gateway.
                    .args(["--net", "public,host", "--cpus", &cpus, "--memory", &memory])
                    .arg("--mount-dir")
                    .arg(format!("{}:/work", spec.workspace.display()))
                    .arg("--mount-dir")
                    .arg(format!("{}:/root/.pi/agent", spec.home.display()))
                    .args(["-e", "PI_CODING_AGENT_DIR=/root/.pi/agent", "-w", &work_dir])
                    .arg(crate::sandbox_image::reference())
                    .args(["--", "pi"])
                    .args(&pi_args);
                (c, Some(name))
            }
            SandboxKind::Aca => return Err(std::io::Error::other(ACA_NO_STDIO)),
            SandboxKind::Host => {
                let mut c = Command::new(pi_bin());
                c.args(&pi_args)
                    .current_dir(&spec.workspace)
                    .env("PI_CODING_AGENT_DIR", &agent_dir);
                (c, None)
            }
        };
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        let mut child = cmd.spawn()?;
        let stdin = child.stdin.take().expect("piped");
        let stdout = child.stdout.take().expect("piped");
        let stderr = child.stderr.take().expect("piped");
        let (tx, events) = mpsc::channel(1024);
        let run = spec.run.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(stdout).split(b'\n');
            while let Ok(Some(line)) = lines.next_segment().await {
                let line = line.strip_suffix(b"\r").unwrap_or(&line);
                if line.is_empty() {
                    continue;
                }
                if let Ok(v) = serde_json::from_slice::<Value>(line)
                    && tx.send(v).await.is_err()
                {
                    return;
                }
            }
        });
        let errors = std::sync::Arc::new(std::sync::Mutex::new(std::collections::VecDeque::new()));
        let errs = errors.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(stderr).lines();
            while let Ok(Some(l)) = lines.next_line().await {
                eprintln!("[{run}] {l}");
                let mut e = errs.lock().expect("lock");
                if e.len() == 5 {
                    e.pop_front();
                }
                e.push_back(l);
            }
        });
        Ok(Pi {
            child,
            stdin,
            events,
            container,
            kind: spec.kind,
            msb_home: spec.msb_home.clone(),
            home: spec.home.clone(),
            errors,
        })
    }

    pub async fn send(&mut self, v: Value) -> std::io::Result<()> {
        let mut line = serde_json::to_vec(&v)?;
        line.push(b'\n');
        self.stdin.write_all(&line).await?;
        self.stdin.flush().await
    }

    /// The next record from Pi; none when Pi exited.
    pub async fn next(&mut self) -> Option<Value> {
        self.events.recv().await
    }

    /// Why Pi stopped, from its last stderr lines.
    pub fn exit_reason(&self) -> String {
        let e = self.errors.lock().expect("lock");
        if e.is_empty() {
            "the harness stopped".into()
        } else {
            format!(
                "the harness stopped: {}",
                e.iter().cloned().collect::<Vec<_>>().join(" / ")
            )
        }
    }

    /// The name of the run's container or microVM, if it has one.
    pub fn container(&self) -> Option<&str> {
        self.container.as_deref()
    }

    /// The saved session, to resume from on any node.
    pub fn session(&self) -> Option<String> {
        newest_jsonl(&self.home.join("sessions")).and_then(|p| std::fs::read_to_string(p).ok())
    }

    pub async fn stop(mut self) {
        let _ = self.stdin.shutdown().await;
        if let Some(name) = &self.container {
            match self.kind {
                SandboxKind::Microsandbox => {
                    let home = self.msb_home.as_deref();
                    quiet(msb_command(home).args(["stop", name])).await;
                    let _ = self.child.kill().await;
                    quiet(msb_command(home).args(["rm", name])).await;
                    return;
                }
                _ => quiet(Command::new("docker").args(["kill", name])).await,
            }
        }
        let _ = self.child.kill().await;
    }
}

/// The working folder as Pi sees it.
fn work_dir_of(spec: &Spec) -> String {
    match spec.kind {
        SandboxKind::Docker | SandboxKind::Microsandbox => "/work".into(),
        SandboxKind::Host | SandboxKind::Aca => spec.workspace.to_string_lossy().into_owned(),
    }
}

/// Why a run does not take the stdio path on the ACA kind: an ACA sandbox
/// has no stdio to the node, so every run there goes through `ether-runner`
/// (see `crate::remote`), the Assistant's too. A run gets here only when
/// the node's `aca` setting lacks what runs need (such a node has 0 slots).
pub const ACA_NO_STDIO: &str = "an ACA sandbox has no stdio to the node, so its runs go through ether-runner, and this node's \"aca\" setting lacks the run image or the node's address for sandboxes";

/// Whether a node of the ACA kind can run: its `aca` setting has what runs
/// need ([`crate::sandbox::aca::AcaConfig::runs`]) and the group answers,
/// with the image of runs ready. `Err` says what is missing.
pub async fn aca_state(aca: Option<&crate::sandbox::aca::AcaConfig>) -> Result<bool, String> {
    use crate::sandbox::SandboxGroup;
    let aca = aca.ok_or("the node has no ACA sandbox group (\"aca\" in config.json, ETHER_ACA_GROUP in container mode)")?;
    aca.runs()?;
    let group = crate::sandbox::aca::AcaGroup::from_config(aca)?;
    group.probe().await.map_err(|e| e.to_string())?;
    Ok(true)
}

/// A saved session with its header moved to `cwd`: a resumed run works in a
/// new folder (another run, or another node).
pub fn with_cwd(session: &str, cwd: &str) -> String {
    let (first, rest) = session.split_once('\n').unwrap_or((session, ""));
    match serde_json::from_str::<Value>(first) {
        Ok(mut h) if h["type"] == "session" => {
            h["cwd"] = json!(cwd);
            format!("{h}\n{rest}")
        }
        _ => session.to_string(),
    }
}

/// The tools whose call waits in the saved session: a question, and the wait
/// for helpers (see [`crate::helpers`]).
const WAITING: [&str; 2] = ["ask_person", crate::helpers::WAIT];

/// A saved session that waits on a call of one of [`WAITING`], with `answer`
/// added as the result of that call. The call is in the last model message;
/// after it can be the results of its other calls. None when the session does
/// not end so.
pub fn with_answer(session: &str, answer: &str) -> Option<String> {
    let mut last = None;
    let mut done = Vec::new();
    let mut calls = None;
    for l in session.lines().rev().filter(|l| !l.trim().is_empty()) {
        let entry: Value = serde_json::from_str(l).ok()?;
        let msg = &entry["message"];
        last.get_or_insert_with(|| entry["id"].clone());
        match (entry["type"].as_str()?, msg["role"].as_str()?) {
            ("message", "toolResult") => done.push(msg["toolCallId"].clone()),
            ("message", "assistant") => {
                calls = msg["content"].as_array().cloned();
                break;
            }
            _ => return None,
        }
    }
    let calls = calls?;
    let call = calls.iter().find(|c| {
        c["type"] == "toolCall"
            && WAITING.iter().any(|w| c["name"] == *w)
            && !done.contains(&c["id"])
    })?;
    let now = crate::app::now_ms();
    let result = json!({
        "type": "message",
        "id": crate::app::random_hex(4),
        "parentId": last,
        "timestamp": iso_ms(now),
        "message": {
            "role": "toolResult",
            "toolCallId": call["id"],
            "toolName": call["name"],
            "content": [{"type": "text", "text": answer}],
            "isError": false,
            "timestamp": now,
        },
    });
    Some(format!("{}\n{result}\n", session.trim_end_matches('\n')))
}

/// A time in ms as an ISO 8601 UTC string, as Pi writes them.
fn iso_ms(ms: u64) -> String {
    let s = crate::triggers::iso_of(ms);
    format!("{}.{:03}Z", s.trim_end_matches('Z'), ms % 1000)
}

fn newest_jsonl(dir: &Path) -> Option<PathBuf> {
    let mut best: Option<(std::time::SystemTime, PathBuf)> = None;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else {
            continue;
        };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else if p.extension().is_some_and(|x| x == "jsonl") {
                let t = e.metadata().and_then(|m| m.modified()).ok()?;
                if best.as_ref().is_none_or(|(bt, _)| t > *bt) {
                    best = Some((t, p));
                }
            }
        }
    }
    best.map(|(_, p)| p)
}

fn pi_bin() -> String {
    std::env::var("ETHER_PI").unwrap_or_else(|_| ether_os::Os::current().pi_command().into())
}

/// The `msb` command: env `ETHER_MSB`, then `bin/msb` in the configured
/// microsandbox home (`msb_home` in the config), then `msb` on the PATH,
/// then the microsandbox install folder (`MSB_HOME`, else `~/.microsandbox`).
pub fn msb_bin(msb_home: Option<&Path>) -> String {
    if let Ok(m) = std::env::var("ETHER_MSB") {
        return m;
    }
    let exe = ether_os::Os::current().msb_exe();
    if let Some(h) = msb_home {
        return h.join("bin").join(exe).to_string_lossy().into_owned();
    }
    if let Some(p) = std::env::var_os("PATH")
        .iter()
        .flat_map(std::env::split_paths)
        .map(|d| d.join(exe))
        .find(|p| p.is_file())
    {
        return p.to_string_lossy().into_owned();
    }
    let home = std::env::var_os("MSB_HOME")
        .map(PathBuf::from)
        .or_else(|| ether_os::folders::home().map(|h| h.join(".microsandbox")));
    match home {
        Some(h) if h.join("bin").join(exe).is_file() => {
            h.join("bin").join(exe).to_string_lossy().into_owned()
        }
        _ => exe.into(),
    }
}

/// An `msb` command. With a configured microsandbox home, `MSB_HOME` is set
/// to it, so the image store and the VMs are in that folder and belong to
/// the node's account.
pub fn msb_command(msb_home: Option<&Path>) -> Command {
    let mut c = Command::new(msb_bin(msb_home));
    if let Some(h) = msb_home {
        c.env("MSB_HOME", h);
    }
    c.env("MSYS_NO_PATHCONV", "1");
    c
}

async fn quiet(cmd: &mut Command) {
    let _ = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .await;
}

/// The sandbox slots that a node starts with, from its setting and a probe
/// of its sandbox driver (`Ok(true)`: ready; `Ok(false)`: the image is
/// missing; `Err`: the driver does not run here), and what to tell the
/// person. A node that cannot start a sandbox has 0 slots: it serves and
/// leads, and takes no runs that would only fail. A node that lacks the
/// image keeps its slots and gets the image (see [`crate::sandbox_image`]).
pub fn start_slots(
    kind: SandboxKind,
    configured: usize,
    probe: Result<bool, String>,
) -> (usize, Option<String>) {
    match (kind, probe) {
        (SandboxKind::Host, _) => (
            configured,
            Some(
                "warning: runs use no sandbox (sandbox \"host\"). The agent can read and change this computer's files. Use this only for tests."
                    .into(),
            ),
        ),
        (_, Ok(true)) => (configured, None),
        (_, Ok(false)) => (
            configured,
            Some(
                "The sandbox image of this version is not on this computer yet. The node gets it now. It serves and leads, and runs agents when the image is here."
                    .into(),
            ),
        ),
        (kind, Err(e)) => {
            let fix = match kind {
                SandboxKind::Docker => {
                    "Start Docker (or Podman with a Docker-compatible socket), then restart the node"
                }
                SandboxKind::Aca => {
                    "Set the ACA group's image and the node's address for its sandboxes (docs/deploy-azure.md), then restart the node"
                }
                _ => "Run `msb doctor`, or set \"sandbox\": \"docker\" in config.json",
            };
            (
                0,
                Some(format!(
                    "This node cannot run sandboxes: {e}. It serves and leads, and runs no agents. {fix}."
                )),
            )
        }
    }
}

/// Probes the sandbox driver of `cfg` and sets its slots for this start (see
/// [`start_slots`]). Returns what to tell the person.
pub async fn check_slots(cfg: &mut crate::NodeConfig) -> Option<String> {
    if cfg.slots == 0 {
        return None;
    }
    let probe = match cfg.sandbox {
        SandboxKind::Microsandbox => msb_state(cfg.msb_home.as_deref()).await,
        SandboxKind::Docker => docker_state().await,
        SandboxKind::Host => Ok(true),
        SandboxKind::Aca => aca_state(cfg.aca.as_ref()).await,
    };
    cfg.sandbox_image_missing = probe == Ok(false);
    let (slots, note) = start_slots(cfg.sandbox, cfg.slots, probe);
    cfg.slots = slots;
    note
}

/// Whether microsandbox runs here and has the sandbox image: `Err` when it
/// cannot run sandboxes, `Ok(false)` when the image must be loaded.
pub async fn msb_state(msb_home: Option<&Path>) -> Result<bool, String> {
    let doctor = msb_command(msb_home)
        .arg("doctor")
        .stdin(Stdio::null())
        .output()
        .await
        .map_err(|e| format!("no `msb` command ({e})"))?;
    if !doctor.status.success() {
        return Err("`msb doctor` reports that this host cannot run sandboxes".into());
    }
    let out = msb_command(msb_home)
        .args(["image", "ls"])
        .stdin(Stdio::null())
        .output()
        .await
        .map_err(|e| e.to_string())?;
    Ok(String::from_utf8_lossy(&out.stdout)
        .split_whitespace()
        .any(|w| w == crate::sandbox_image::reference()))
}

/// Puts the sandbox image into microsandbox without the registry: built with
/// Docker, saved as a tar and loaded.
pub async fn load_image_into_msb(tmp: &Path, msb_home: Option<&Path>) -> Result<(), String> {
    if !docker_state().await? {
        build_image(tmp).await?;
    }
    let tar = tmp.join("image.tar");
    let st = Command::new("docker")
        .args(["save", crate::sandbox_image::reference(), "-o"])
        .arg(&tar)
        .status()
        .await
        .map_err(|e| e.to_string())?;
    if !st.success() {
        return Err("docker save failed".into());
    }
    let st = msb_command(msb_home)
        .args(["load", "-i"])
        .arg(&tar)
        .status()
        .await
        .map_err(|e| e.to_string())?;
    let _ = std::fs::remove_file(&tar);
    if !st.success() {
        return Err("msb load failed".into());
    }
    Ok(())
}

async fn pi_out(args: &[&str]) -> Option<String> {
    let out = Command::new(pi_bin()).args(args).output().await.ok()?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (!s.is_empty()).then_some(s)
}

/// Whether Pi on this node has a ready login for `provider`.
pub async fn pi_ready(provider: &str) -> bool {
    pi_out(&["auth", "check", "--provider", provider])
        .await
        .is_some_and(|s| s.lines().last() == Some("ready"))
}

/// The credential of a Pi login on this node, for the gateway.
pub async fn pi_token(provider: &str) -> Option<String> {
    match pi_out(&["auth", "print-bearer-token", "--provider", provider]).await {
        Some(t) => Some(t),
        None => pi_out(&["auth", "print-api-key", "--provider", provider]).await,
    }
}

/// Whether Docker runs and has the sandbox image.
/// Whether the sandbox image is there: `Err` when no Docker engine answers,
/// `Ok(false)` when the image must be built.
pub async fn docker_state() -> Result<bool, String> {
    let info = Command::new("docker")
        .args(["info", "--format", "{{.ServerVersion}}"])
        .output()
        .await
        .map_err(|e| format!("no `docker` command ({e})"))?;
    if !info.status.success() {
        return Err("the Docker engine does not answer".into());
    }
    let out = Command::new("docker")
        .args([
            "image",
            "inspect",
            crate::sandbox_image::reference(),
            "--format",
            "{{.Id}}",
        ])
        .output()
        .await
        .map_err(|e| format!("docker is not available: {e}"))?;
    Ok(out.status.success())
}

/// The files of ether-runner (`runner/`) that go into the sandbox image,
/// by their path in the repository. A test checks that the list has every
/// file of `runner/src` and `runner/assets`.
pub const RUNNER_FILES: &[(&str, &str)] = &[
    (
        "runner/package.json",
        include_str!("../../../runner/package.json"),
    ),
    (
        "runner/src/command.ts",
        include_str!("../../../runner/src/command.ts"),
    ),
    (
        "runner/src/oom.ts",
        include_str!("../../../runner/src/oom.ts"),
    ),
    (
        "runner/src/conn.ts",
        include_str!("../../../runner/src/conn.ts"),
    ),
    (
        "runner/src/egress.ts",
        include_str!("../../../runner/src/egress.ts"),
    ),
    (
        "runner/src/forward.ts",
        include_str!("../../../runner/src/forward.ts"),
    ),
    (
        "runner/src/relay.ts",
        include_str!("../../../runner/src/relay.ts"),
    ),
    (
        "runner/src/filelink.ts",
        include_str!("../../../runner/src/filelink.ts"),
    ),
    (
        "runner/src/files.ts",
        include_str!("../../../runner/src/files.ts"),
    ),
    (
        "runner/src/gitstate.ts",
        include_str!("../../../runner/src/gitstate.ts"),
    ),
    (
        "runner/src/manifest.ts",
        include_str!("../../../runner/src/manifest.ts"),
    ),
    (
        "runner/src/saved.ts",
        include_str!("../../../runner/src/saved.ts"),
    ),
    (
        "runner/src/scan.ts",
        include_str!("../../../runner/src/scan.ts"),
    ),
    (
        "runner/src/secrets.ts",
        include_str!("../../../runner/src/secrets.ts"),
    ),
    (
        "runner/src/main.ts",
        include_str!("../../../runner/src/main.ts"),
    ),
    (
        "runner/src/pi.ts",
        include_str!("../../../runner/src/pi.ts"),
    ),
    (
        "runner/src/protocol.ts",
        include_str!("../../../runner/src/protocol.ts"),
    ),
    (
        "runner/src/session.ts",
        include_str!("../../../runner/src/session.ts"),
    ),
    (
        "runner/src/setup.ts",
        include_str!("../../../runner/src/setup.ts"),
    ),
    (
        "runner/src/spool.ts",
        include_str!("../../../runner/src/spool.ts"),
    ),
    (
        "runner/src/take.ts",
        include_str!("../../../runner/src/take.ts"),
    ),
    (
        "runner/src/tools.ts",
        include_str!("../../../runner/src/tools.ts"),
    ),
    (
        "runner/src/workspace.ts",
        include_str!("../../../runner/src/workspace.ts"),
    ),
    (
        "runner/assets/ether-tools.ts",
        include_str!("../../../runner/assets/ether-tools.ts"),
    ),
];

/// Builds the sandbox image with Docker, from a copy of the files it takes
/// laid out as in the repository (the image's build context is the root).
pub async fn build_image(tmp: &Path) -> Result<(), String> {
    let files = [("sandbox/ask.ts", ASK_EXTENSION)];
    for (path, text) in files.iter().chain(RUNNER_FILES) {
        let p = tmp.join(path);
        if let Some(dir) = p.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        std::fs::write(p, text).map_err(|e| e.to_string())?;
    }
    std::fs::write(tmp.join("Dockerfile"), DOCKERFILE).map_err(|e| e.to_string())?;
    let st = Command::new("docker")
        .args(["build", "-t", crate::sandbox_image::reference()])
        .arg(tmp)
        .status()
        .await
        .map_err(|e| e.to_string())?;
    if st.success() {
        Ok(())
    } else {
        Err("docker build failed".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_node_without_a_working_sandbox_starts_with_no_slots() {
        let no_msb = Err("no `msb` command (No such file or directory)".to_string());
        let (slots, note) = start_slots(SandboxKind::Microsandbox, 2, no_msb);
        assert_eq!(slots, 0);
        let note = note.unwrap();
        assert!(note.contains("no `msb` command"), "{note}");
        assert!(note.contains("runs no agents"), "{note}");

        let no_docker = Err("the Docker engine does not answer".to_string());
        let (slots, note) = start_slots(SandboxKind::Docker, 2, no_docker);
        assert_eq!(slots, 0);
        assert!(note.unwrap().contains("Start Docker"));

        let (slots, note) = start_slots(SandboxKind::Docker, 2, Ok(false));
        assert_eq!(slots, 2);
        assert!(note.unwrap().contains("gets it now"));

        assert_eq!(
            start_slots(SandboxKind::Microsandbox, 2, Ok(true)),
            (2, None)
        );
        let (slots, note) = start_slots(SandboxKind::Host, 3, Ok(true));
        assert_eq!(slots, 3);
        assert!(note.unwrap().starts_with("warning: runs use no sandbox"));
    }

    /// Each sandbox kind gets the gateway listener's port at the name that
    /// points at the host from inside it, and Pi's models.json (which the
    /// recall tools read too) uses that base.
    #[test]
    fn the_harness_gets_the_gateway_base_for_each_sandbox_kind() {
        let cases = [
            (SandboxKind::Docker, "http://host.docker.internal:4748"),
            (
                SandboxKind::Microsandbox,
                "http://host.microsandbox.internal:4748",
            ),
            (SandboxKind::Host, "http://127.0.0.1:4748"),
        ];
        for (kind, base) in cases {
            assert_eq!(gateway_base(kind, 4748), base);
            let spec = Spec {
                run: "r1".into(),
                kind,
                workspace: PathBuf::from("ws"),
                home: PathBuf::from("home"),
                gateway: gateway_base(kind, 4748),
                token: "tok1".into(),
                api: "openai-completions".into(),
                model: "echo".into(),
                model_entry: json!({"id": "echo"}),
                instructions: String::new(),
                recall: true,
                repo: true,
                session: None,
                msb_home: None,
                size: Default::default(),
            };
            let m = models_json(&spec);
            let p = &m["providers"]["ether"];
            assert_eq!(p["baseUrl"], format!("{base}/gw/tok1"), "{kind:?}");
            assert_eq!(p["apiKey"], "tok1");
        }
    }

    #[test]
    fn a_container_address_is_its_one_ipv4_address() {
        assert_eq!(parse_ips("172.17.0.5 \n"), Some([172, 17, 0, 5].into()));
        assert_eq!(parse_ips(""), None);
        assert_eq!(parse_ips(" \n"), None);
        assert_eq!(parse_ips("invalid IP"), None);
        // Two networks: the gateway could not tell which one calls.
        assert_eq!(parse_ips("172.17.0.5 172.18.0.2 "), None);
    }

    #[test]
    fn the_image_names_follow_the_pi_version() {
        assert!(DOCKERFILE.contains(&format!("ARG PI_VERSION={PI_VERSION}\n")));
    }

    /// The image takes every file of the runner, and the runner pins the
    /// Pi version of the image.
    #[test]
    fn the_image_takes_the_whole_runner() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let mut on_disk = Vec::new();
        for dir in ["runner/src", "runner/assets"] {
            for e in std::fs::read_dir(root.join(dir)).unwrap() {
                let name = e.unwrap().file_name().into_string().unwrap();
                on_disk.push(format!("{dir}/{name}"));
            }
        }
        on_disk.push("runner/package.json".into());
        on_disk.sort();
        let mut listed: Vec<String> = RUNNER_FILES.iter().map(|(p, _)| p.to_string()).collect();
        listed.sort();
        assert_eq!(listed, on_disk);
        let pkg: Value = serde_json::from_str(RUNNER_FILES[0].1).unwrap();
        assert_eq!(pkg["ether"]["piVersion"], PI_VERSION);
        assert!(DOCKERFILE.contains("COPY runner/src /opt/ether-runner/src"));
    }

    #[test]
    fn a_resumed_session_moves_to_the_new_folder() {
        let s = "{\"type\":\"session\",\"version\":3,\"id\":\"a\",\"cwd\":\"/old\"}\n{\"type\":\"message\"}\n";
        let out = with_cwd(s, "/work");
        let first: Value = serde_json::from_str(out.lines().next().unwrap()).unwrap();
        assert_eq!(first["cwd"], "/work");
        assert_eq!(first["id"], "a");
        assert_eq!(out.lines().nth(1), Some("{\"type\":\"message\"}"));
        assert_eq!(with_cwd("not json\n", "/work"), "not json\n");
    }

    #[test]
    fn an_answer_becomes_the_result_of_the_open_question() {
        let s = "{\"type\":\"session\",\"version\":3,\"id\":\"a\",\"cwd\":\"/work\"}\n\
            {\"type\":\"message\",\"id\":\"m1\",\"parentId\":null,\"message\":{\"role\":\"assistant\",\
            \"content\":[{\"type\":\"toolCall\",\"id\":\"call_1\",\"name\":\"ask_person\",\"arguments\":{}}]}}\n";
        let out = with_answer(s, "Keep it").unwrap();
        let last: Value = serde_json::from_str(out.lines().last().unwrap()).unwrap();
        assert_eq!(last["parentId"], "m1");
        assert_eq!(last["message"]["role"], "toolResult");
        assert_eq!(last["message"]["toolCallId"], "call_1");
        assert_eq!(last["message"]["content"][0]["text"], "Keep it");
        assert_eq!(out.lines().count(), 3);
        // A session that does not wait on a question stays as it is.
        assert_eq!(with_answer(&out, "again"), None);
    }

    #[test]
    fn the_end_of_a_wait_becomes_the_result_of_its_call() {
        let entry = |id: &str, message: Value| {
            json!({"type": "message", "id": id, "parentId": "x", "message": message}).to_string()
        };
        let calls = json!({"role": "assistant", "content": [
            {"type": "toolCall", "id": "call_1", "name": "read", "arguments": {}},
            {"type": "toolCall", "id": "call_2", "name": "ether_helper_wait", "arguments": {}},
        ]});
        // The other call of the message has its result already.
        let read = json!({"role": "toolResult", "toolCallId": "call_1", "content": []});
        let s = format!("{}\n{}\n", entry("m1", calls), entry("m2", read));
        let out = with_answer(&s, "The report").unwrap();
        let last: Value = serde_json::from_str(out.lines().last().unwrap()).unwrap();
        assert_eq!(last["parentId"], "m2");
        assert_eq!(last["message"]["toolCallId"], "call_2");
        assert_eq!(last["message"]["toolName"], "ether_helper_wait");
        assert_eq!(with_answer(&out, "again"), None);
    }

    #[test]
    fn iso_times() {
        assert_eq!(iso_ms(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(iso_ms(1_798_675_200_123), "2026-12-31T00:00:00.123Z");
        assert_eq!(
            iso_ms(1_709_164_800_000 + 86_399_999),
            "2024-02-29T23:59:59.999Z"
        );
    }
}
