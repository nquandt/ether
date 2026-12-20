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
pub const IMAGE: &str = "ether-sandbox:pi-1.5.2";

pub const ASK_EXTENSION: &str = r#"import { Type } from "typebox";

export default function (pi) {
  pi.registerTool({
    name: "ask_person",
    label: "Ask",
    description:
      "Ask the person who gave you the task a question, and wait for the answer. Use ask_person only when you cannot decide safely by yourself.",
    promptSnippet: "Ask the person a question and wait for the answer",
    parameters: Type.Object({
      question: Type.String({ description: "One short question" }),
      options: Type.Optional(Type.Array(Type.String(), { description: "Two to four answers to choose from" })),
    }),
    async execute(_id, params, _signal, _onUpdate, ctx) {
      const opts = params.options && params.options.length ? params.options : undefined;
      const answer = opts
        ? await ctx.ui.select(params.question, opts)
        : await ctx.ui.input(params.question, "");
      return { content: [{ type: "text", text: answer ?? "(no answer)" }], details: {} };
    },
  });
}
"#;

pub const DOCKERFILE: &str = r#"FROM node:22-bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends git ca-certificates ripgrep fd-find curl jq python3 \
    && rm -rf /var/lib/apt/lists/* && ln -s /usr/bin/fdfind /usr/local/bin/fd
RUN npm install -g @earendil-works/pi-coding-agent@PI_VERSION && npm cache clean --force
COPY ask.ts /ether/ask.ts
RUN git config --system user.name "Ether sandbox" && git config --system user.email "sandbox@ether.invalid" \
    && git config --system --add safe.directory '*'
WORKDIR /work
"#;

/// How a run's harness runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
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
    /// The system prompt addition (the persona and the rules of the run).
    pub instructions: String,
    /// A saved session to resume.
    pub session: Option<String>,
}

pub struct Pi {
    child: Child,
    stdin: ChildStdin,
    events: mpsc::Receiver<Value>,
    container: Option<String>,
    kind: SandboxKind,
    pub home: PathBuf,
    /// The last lines that Pi wrote to stderr, for the error of a failed run.
    errors: std::sync::Arc<std::sync::Mutex<std::collections::VecDeque<String>>>,
}

fn cost_of(model: &str) -> (f64, f64) {
    let m = model.to_lowercase();
    if m.contains("opus") {
        (15.0, 75.0)
    } else if m.contains("sonnet") {
        (3.0, 15.0)
    } else if m.contains("haiku") {
        (1.0, 5.0)
    } else if m.contains("echo") {
        (0.0, 0.0)
    } else if m.contains("mini") || m.contains("flash") {
        (0.25, 2.0)
    } else {
        (2.5, 10.0)
    }
}

impl Pi {
    pub async fn start(spec: &Spec) -> std::io::Result<Pi> {
        std::fs::create_dir_all(spec.home.join("sessions"))?;
        std::fs::create_dir_all(&spec.workspace)?;
        let (ci, co) = cost_of(&spec.model);
        let models = json!({"providers": {"ether": {
            "name": "Ether gateway",
            "baseUrl": format!("{}/gw/{}", spec.gateway, spec.token),
            "api": spec.api,
            "apiKey": spec.token,
            "models": [{"id": spec.model, "name": spec.model, "contextWindow": 200000, "maxTokens": 16384,
                "cost": {"input": ci, "output": co, "cacheRead": ci / 10.0, "cacheWrite": ci * 1.25}}]
        }}});
        std::fs::write(
            spec.home.join("models.json"),
            serde_json::to_vec_pretty(&models)?,
        )?;
        std::fs::write(spec.home.join("ask.ts"), ASK_EXTENSION)?;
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
            SandboxKind::Host => (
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
        if resume {
            pi_args.push("--session".into());
            pi_args.push(format!("{agent_dir}/sessions/resume.jsonl"));
        }

        let (mut cmd, container) = match spec.kind {
            SandboxKind::Docker => {
                let name = format!("ether-{}", spec.run);
                let mut c = Command::new("docker");
                c.args(["run", "-i", "--rm", "--name", &name])
                    .args(["--add-host", "host.docker.internal:host-gateway"])
                    .args(["--memory", "4g", "--cpus", "2", "--pids-limit", "512"])
                    .arg("-v")
                    .arg(format!("{}:/work", spec.workspace.display()))
                    .arg("-v")
                    .arg(format!("{}:/root/.pi/agent", spec.home.display()))
                    .args(["-e", "PI_CODING_AGENT_DIR=/root/.pi/agent", "-w", &work_dir])
                    .arg(IMAGE)
                    .arg("pi")
                    .args(&pi_args);
                (c, Some(name))
            }
            SandboxKind::Microsandbox => {
                let name = format!("ether-{}", spec.run);
                let mut c = Command::new(msb_bin());
                c.args(["run", "--name", &name, "--replace", "--stream", "--quiet"])
                    // The host profile lets the VM reach the node's gateway.
                    .args(["--net", "public,host", "--cpus", "2", "--memory", "4G"])
                    .arg("--mount-dir")
                    .arg(format!("{}:/work", spec.workspace.display()))
                    .arg("--mount-dir")
                    .arg(format!("{}:/root/.pi/agent", spec.home.display()))
                    .args(["-e", "PI_CODING_AGENT_DIR=/root/.pi/agent", "-w", &work_dir])
                    .arg(IMAGE)
                    .args(["--", "pi"])
                    .args(&pi_args)
                    .env("MSYS_NO_PATHCONV", "1");
                (c, Some(name))
            }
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

    /// The saved session, to resume from on any node.
    pub fn session(&self) -> Option<String> {
        newest_jsonl(&self.home.join("sessions")).and_then(|p| std::fs::read_to_string(p).ok())
    }

    pub async fn stop(mut self) {
        let _ = self.stdin.shutdown().await;
        if let Some(name) = &self.container {
            match self.kind {
                SandboxKind::Microsandbox => {
                    quiet(Command::new(msb_bin()).args(["stop", name])).await;
                    let _ = self.child.kill().await;
                    quiet(Command::new(msb_bin()).args(["rm", name])).await;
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
        SandboxKind::Host => spec.workspace.to_string_lossy().into_owned(),
    }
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

/// A saved session that waits on a question (its last entry is a model
/// message that calls `ask_person`), with `answer` added as the result of
/// that call. None when the session does not end with a question.
pub fn with_answer(session: &str, answer: &str) -> Option<String> {
    let last = session.lines().rev().find(|l| !l.trim().is_empty())?;
    let entry: Value = serde_json::from_str(last).ok()?;
    let msg = &entry["message"];
    if entry["type"] != "message" || msg["role"] != "assistant" {
        return None;
    }
    let call = msg["content"]
        .as_array()?
        .iter()
        .find(|c| c["type"] == "toolCall" && c["name"] == "ask_person")?;
    let now = crate::app::now_ms();
    let result = json!({
        "type": "message",
        "id": crate::app::random_hex(4),
        "parentId": entry["id"],
        "timestamp": iso_ms(now),
        "message": {
            "role": "toolResult",
            "toolCallId": call["id"],
            "toolName": "ask_person",
            "content": [{"type": "text", "text": answer}],
            "isError": false,
            "timestamp": now,
        },
    });
    Some(format!("{}\n{result}\n", session.trim_end_matches('\n')))
}

/// A time in ms as an ISO 8601 UTC string, as Pi writes them.
fn iso_ms(ms: u64) -> String {
    let days = (ms / 86_400_000) as i64;
    let rem = ms % 86_400_000;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.{:03}Z",
        rem / 3_600_000,
        rem / 60_000 % 60,
        rem / 1000 % 60,
        rem % 1000
    )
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
    std::env::var("ETHER_PI").unwrap_or_else(|_| {
        if cfg!(windows) {
            "pi.cmd".into()
        } else {
            "pi".into()
        }
    })
}

/// The `msb` command: env `ETHER_MSB`, then `msb` on the PATH, then the
/// microsandbox install folder.
pub fn msb_bin() -> String {
    if let Ok(m) = std::env::var("ETHER_MSB") {
        return m;
    }
    let exe = if cfg!(windows) { "msb.exe" } else { "msb" };
    if let Some(p) = std::env::var_os("PATH")
        .iter()
        .flat_map(std::env::split_paths)
        .map(|d| d.join(exe))
        .find(|p| p.is_file())
    {
        return p.to_string_lossy().into_owned();
    }
    let home = std::env::var_os("MSB_HOME").map(PathBuf::from).or_else(|| {
        std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
            .map(|h| PathBuf::from(h).join(".microsandbox"))
    });
    match home {
        Some(h) if h.join("bin").join(exe).is_file() => {
            h.join("bin").join(exe).to_string_lossy().into_owned()
        }
        _ => exe.into(),
    }
}

async fn quiet(cmd: &mut Command) {
    let _ = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .await;
}

/// Whether microsandbox runs here and has the sandbox image: `Err` when it
/// cannot run sandboxes, `Ok(false)` when the image must be loaded.
pub async fn msb_state() -> Result<bool, String> {
    let doctor = Command::new(msb_bin())
        .arg("doctor")
        .stdin(Stdio::null())
        .output()
        .await
        .map_err(|e| format!("no `msb` command ({e})"))?;
    if !doctor.status.success() {
        return Err("`msb doctor` reports that this host cannot run sandboxes".into());
    }
    let out = Command::new(msb_bin())
        .args(["image", "ls"])
        .stdin(Stdio::null())
        .output()
        .await
        .map_err(|e| e.to_string())?;
    Ok(String::from_utf8_lossy(&out.stdout)
        .split_whitespace()
        .any(|w| w == IMAGE))
}

/// Puts the sandbox image into microsandbox: built with Docker, saved as a
/// tar and loaded.
pub async fn load_image_into_msb(tmp: &Path) -> Result<(), String> {
    if !docker_state().await? {
        build_image(tmp).await?;
    }
    let tar = tmp.join("image.tar");
    let st = Command::new("docker")
        .args(["save", IMAGE, "-o"])
        .arg(&tar)
        .status()
        .await
        .map_err(|e| e.to_string())?;
    if !st.success() {
        return Err("docker save failed".into());
    }
    let st = Command::new(msb_bin())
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
        .args(["image", "inspect", IMAGE, "--format", "{{.Id}}"])
        .output()
        .await
        .map_err(|e| format!("docker is not available: {e}"))?;
    Ok(out.status.success())
}

/// Builds the sandbox image with Docker.
pub async fn build_image(tmp: &Path) -> Result<(), String> {
    std::fs::create_dir_all(tmp).map_err(|e| e.to_string())?;
    std::fs::write(
        tmp.join("Dockerfile"),
        DOCKERFILE.replace("PI_VERSION", PI_VERSION),
    )
    .map_err(|e| e.to_string())?;
    std::fs::write(tmp.join("ask.ts"), ASK_EXTENSION).map_err(|e| e.to_string())?;
    let st = Command::new("docker")
        .args(["build", "-t", IMAGE])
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
    fn iso_times() {
        assert_eq!(iso_ms(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(iso_ms(1_798_675_200_123), "2026-12-31T00:00:00.123Z");
        assert_eq!(
            iso_ms(1_709_164_800_000 + 86_399_999),
            "2024-02-29T23:59:59.999Z"
        );
    }
}
