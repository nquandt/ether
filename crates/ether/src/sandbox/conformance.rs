//! The group conformance suite: one set of checks that every sandbox group
//! passes. CI runs it against the fake group; a developer runs it against
//! the local group on Docker, microsandbox or host processes (an env var
//! turns each on, see `tests/sandbox_group.rs`); the work team runs it
//! against the ACA group.
//!
//! It covers (design, section 5):
//!
//! - `create` is idempotent per name and returns a running sandbox;
//! - `destroy` succeeds when the sandbox is gone;
//! - `list` by labels, with `Unknown` kept (where the group can be made to
//!   report it: [`Faults`]);
//! - the size is applied (where the group reports it);
//! - egress: only the allowed route is reachable, a WebSocket upgrade
//!   passes, any other host is refused;
//! - the header transform: the header arrives at the listener, and its value
//!   is not in the sandbox's environment;
//! - `set_egress`, `stop` and `resume`, `stage_file` where the group has
//!   them;
//! - `RateLimited` is passed up with its wait ([`Faults`]).
//!
//! The egress checks run [`probe_argv`] in the sandbox with `exec`: a small
//! Node script (the sandbox image has Node) that calls through the egress
//! proxy named in [`super::EGRESS_ENV`]. The fake group answers the same
//! command with [`probe`], the same calls made from Rust.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;

use super::*;

/// The header that the conformance policy sets on the listener's route.
pub const PROBE_HEADER: &str = "X-Ether-Runner";
/// What the probe sends in [`PROBE_HEADER`] itself; the proxy must drop it.
pub const PROBE_PLACEHOLDER: &str = "placeholder";
/// What the listener answers a WebSocket upgrade with, and echoes.
const PING: &str = "ping-ether";

/// The probe script. Arguments: the mode (`get` or `ws`), the target
/// (`host:port`), the path. It prints one JSON line: [`ProbeResult`].
pub const PROBE_JS: &str = r#"
const net = require('net');
const [mode, target, path] = process.argv.slice(1);
const p = new URL(process.env.ETHER_EGRESS_PROXY);
const s = net.connect(+p.port, p.hostname);
let buf = Buffer.alloc(0), done = false, sent = false;
const out = (o) => { if (done) return; done = true; process.stdout.write(JSON.stringify(o) + '\n'); s.destroy(); };
const parse = () => {
  const i = buf.indexOf('\r\n\r\n');
  if (i < 0) return null;
  return { status: +buf.slice(0, i).toString().split(' ')[1], rest: buf.slice(i + 4) };
};
s.on('error', (e) => out({ status: 0, body: String(e.message), echo: '' }));
s.on('connect', () => {
  let h = `GET ${path} HTTP/1.1\r\nHost: ${target}\r\nX-Ether-Runner: placeholder\r\n`;
  if (mode === 'ws') h += 'Connection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n';
  s.write(h + '\r\n');
});
s.on('data', (d) => {
  buf = Buffer.concat([buf, d]);
  const r = parse();
  if (!r || mode !== 'ws' || r.status !== 101) return;
  if (!sent) { sent = true; s.write('ping-ether'); }
  if (r.rest.length >= 10) out({ status: 101, body: '', echo: r.rest.slice(0, 10).toString() });
});
s.on('end', () => {
  const r = parse();
  out(r ? { status: r.status, body: r.rest.toString(), echo: '' } : { status: 0, body: 'closed', echo: '' });
});
"#;

/// Prints the sandbox's environment as JSON.
pub const ENV_JS: &str = "process.stdout.write(JSON.stringify(process.env))";
/// Connects to the first argument (`host:port`) directly, not through the
/// proxy, and prints `open` or `blocked` (no connection in 5 s).
pub const DIRECT_JS: &str = r#"
const [host, port] = process.argv[1].split(':');
const s = require('net').connect(+port, host);
const out = (w) => { process.stdout.write(w); s.destroy(); process.exit(0); };
s.setTimeout(5000, () => out('blocked'));
s.on('connect', () => out('open'));
s.on('error', () => out('blocked'));
"#;
/// Prints the file at the first argument.
pub const READ_JS: &str = "process.stdout.write(require('fs').readFileSync(process.argv[1]))";

/// The `exec` argv of a probe.
pub fn probe_argv<'a>(mode: &'a str, target: &'a str, path: &'a str) -> [&'a str; 6] {
    ["node", "-e", PROBE_JS, mode, target, path]
}

/// The probe's answer.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProbeResult {
    /// The HTTP status; 0 when no answer came.
    pub status: u16,
    pub body: String,
    /// What came back after a WebSocket upgrade.
    pub echo: String,
}

/// The probe of [`PROBE_JS`], from Rust, through the egress proxy at
/// `proxy` (`host:port`). The fake group answers the probe's `exec` with it.
pub async fn probe(proxy: &str, mode: &str, target: &str, path: &str) -> ProbeResult {
    let fail = |e: &str| ProbeResult {
        status: 0,
        body: e.to_string(),
        echo: String::new(),
    };
    let mut s = match TcpStream::connect(proxy).await {
        Ok(s) => s,
        Err(e) => return fail(&e.to_string()),
    };
    let mut h =
        format!("GET {path} HTTP/1.1\r\nHost: {target}\r\n{PROBE_HEADER}: {PROBE_PLACEHOLDER}\r\n");
    if mode == "ws" {
        h.push_str("Connection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n");
    }
    h.push_str("\r\n");
    if let Err(e) = s.write_all(h.as_bytes()).await {
        return fail(&e.to_string());
    }
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let mut sent = false;
    loop {
        let head = buf.windows(4).position(|w| w == b"\r\n\r\n").map(|i| {
            let status = String::from_utf8_lossy(&buf[..i])
                .split(' ')
                .nth(1)
                .and_then(|s| s.parse::<u16>().ok())
                .unwrap_or(0);
            (i, status)
        });
        if let (Some((i, 101)), "ws") = (head, mode) {
            if !sent {
                sent = true;
                if s.write_all(PING.as_bytes()).await.is_err() {
                    return fail("write");
                }
            }
            let rest = &buf[i + 4..];
            if rest.len() >= PING.len() {
                return ProbeResult {
                    status: 101,
                    body: String::new(),
                    echo: String::from_utf8_lossy(&rest[..PING.len()]).into_owned(),
                };
            }
        }
        match s.read(&mut chunk).await {
            Ok(0) | Err(_) => {
                return match head {
                    Some((i, status)) => ProbeResult {
                        status,
                        body: String::from_utf8_lossy(&buf[i + 4..]).into_owned(),
                        echo: String::new(),
                    },
                    None => fail("closed"),
                };
            }
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
        }
    }
}

/// A test listener on loopback, in the place of the node's sandbox
/// listener. A plain GET answers with the value of [`PROBE_HEADER`] that
/// arrived (`-` for none); a WebSocket upgrade answers 101 and echoes.
pub struct Listener {
    pub addr: SocketAddr,
    task: JoinHandle<()>,
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Listener {
    pub async fn start() -> std::io::Result<Listener> {
        let l = TcpListener::bind("127.0.0.1:0").await?;
        let addr = l.local_addr()?;
        let task = tokio::spawn(async move {
            while let Ok((c, _)) = l.accept().await {
                tokio::spawn(serve_listener(c));
            }
        });
        Ok(Listener { addr, task })
    }

    /// `127.0.0.1:<port>`.
    pub fn target(&self) -> String {
        self.addr.to_string()
    }
}

async fn serve_listener(mut c: TcpStream) {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let end = loop {
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break i;
        }
        match c.read(&mut chunk).await {
            Ok(0) | Err(_) => return,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
        }
    };
    let head = String::from_utf8_lossy(&buf[..end]).into_owned();
    let header = |name: &str| {
        head.split("\r\n").skip(1).find_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.trim()
                .eq_ignore_ascii_case(name)
                .then(|| v.trim().to_string())
        })
    };
    if header("upgrade").is_some() {
        let _ = c
            .write_all(b"HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\r\n")
            .await;
        let mut rest = buf[end + 4..].to_vec();
        loop {
            if !rest.is_empty() {
                if c.write_all(&rest).await.is_err() {
                    return;
                }
                rest.clear();
            }
            match c.read(&mut chunk).await {
                Ok(0) | Err(_) => return,
                Ok(n) => rest.extend_from_slice(&chunk[..n]),
            }
        }
    }
    let body = header(PROBE_HEADER).unwrap_or_else(|| "-".into());
    let _ = c
        .write_all(
            format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .as_bytes(),
        )
        .await;
    let _ = c.shutdown().await;
}

/// Faults that a test group can inject (the fake group has them; a real
/// group has none, and those checks are skipped).
pub trait Faults: Send + Sync {
    /// The next `create` fails with `e`.
    fn fail_next_create(&self, e: GroupError);
    /// The group reports `name` as `Unknown` from now on.
    fn set_unknown(&self, name: &str);
}

/// What the suite runs against.
pub struct Env<'a> {
    /// A deployment ID of the test's own, so the suite finds and removes
    /// only its own sandboxes.
    pub deployment: String,
    pub node: String,
    pub kind: SandboxKind,
    pub image: String,
    /// A command that keeps the sandbox up (for example `sleep 600`).
    pub command: Vec<String>,
    pub faults: Option<&'a dyn Faults>,
    /// An isolating group: the name by which a sandbox would reach the
    /// host (`host.docker.internal`, `host.microsandbox.internal`). The
    /// suite then checks that a direct connection, not through the proxy,
    /// reaches neither the host nor a public address. None for the host
    /// kind (no isolation) and the fake.
    pub host_alias: Option<String>,
    /// Skip the egress checks, and why: the group's sandboxes cannot reach
    /// the suite's listener on this machine (the ACA group: the listener
    /// would need a private address in the group's VNet).
    pub egress_skip: Option<String>,
    /// The `exec` argv before a file path that prints the file (default:
    /// Node, [`READ_JS`]; an image without Node uses `cat`).
    pub read_file: Vec<String>,
}

impl Env<'_> {
    /// The default for [`Env::read_file`].
    pub fn node_reader() -> Vec<String> {
        vec!["node".into(), "-e".into(), READ_JS.into()]
    }
}

/// The suite's result: each check that ran, and each skipped one with why.
#[derive(Debug, Default)]
pub struct Report {
    pub passed: Vec<&'static str>,
    pub skipped: Vec<(&'static str, String)>,
}

macro_rules! ensure {
    ($cond:expr, $($msg:tt)+) => {
        if !$cond {
            return Err(format!($($msg)+));
        }
    };
}

/// Runs every check against `group`. Removes the sandboxes it made, also
/// after a failure.
pub async fn run(group: &dyn SandboxGroup, env: &Env<'_>) -> Result<Report, String> {
    let mut report = Report::default();
    let res = checks(group, env, &mut report).await;
    let mine = BTreeMap::from([(LABEL_DEPLOYMENT.to_string(), env.deployment.clone())]);
    let left = group.list(&mine).await.map_err(|e| e.to_string());
    if let Ok(left) = &left {
        for sb in left {
            let _ = group.destroy(&sb.sb).await;
        }
    }
    res?;
    let left = group.list(&mine).await.map_err(|e| e.to_string())?;
    ensure!(left.is_empty(), "sandboxes left after the suite: {left:?}");
    Ok(report)
}

fn spec(env: &Env<'_>, run: &str, epoch: u64, egress: EgressPolicy) -> SandboxSpec {
    let mut labels = labels(
        &env.deployment,
        "space_test",
        run,
        epoch,
        &env.node,
        env.kind,
    );
    labels.insert("ether.test".into(), "conformance".into());
    SandboxSpec {
        name: sandbox_name(&env.deployment, run, epoch),
        image: env.image.clone(),
        labels,
        size: Size {
            cpu_milli: 1000,
            memory_mib: 512,
            disk_mib: None,
            pids: Some(256),
        },
        egress,
        env: BTreeMap::from([("ETHER_TEST".to_string(), "1".to_string())]),
        command: env.command.clone(),
        reference: None,
    }
}

async fn run_probe(
    group: &dyn SandboxGroup,
    sb: &SandboxRef,
    mode: &str,
    target: &str,
) -> Result<ProbeResult, String> {
    let out = group
        .exec(sb, &probe_argv(mode, target, "/probe"))
        .await
        .map_err(|e| format!("exec of the probe: {e}"))?;
    let text = String::from_utf8_lossy(&out.stdout);
    let line = text
        .lines()
        .rev()
        .find(|l| l.starts_with('{'))
        .ok_or_else(|| {
            format!(
                "the probe printed nothing (code {}): {}",
                out.code,
                String::from_utf8_lossy(&out.stderr)
            )
        })?;
    serde_json::from_str(line).map_err(|e| format!("the probe's answer: {e}: {line}"))
}

async fn checks(
    group: &dyn SandboxGroup,
    env: &Env<'_>,
    report: &mut Report,
) -> Result<(), String> {
    let caps = group.probe().await.map_err(|e| format!("probe: {e}"))?;
    ensure!(caps.max_sandboxes >= 1, "probe: no slots");
    ensure!(
        caps.kinds.contains(&env.kind),
        "probe: kind {:?} missing from {:?}",
        env.kind,
        caps.kinds
    );
    report.passed.push("probe");

    // create: idempotent, running.
    let a = spec(env, "run_a", 1, EgressPolicy::deny_all());
    let sb = group.create(&a).await.map_err(|e| format!("create: {e}"))?;
    ensure!(sb.name == a.name, "create: name {} != {}", sb.name, a.name);
    let again = group
        .create(&a)
        .await
        .map_err(|e| format!("create again: {e}"))?;
    ensure!(again == sb, "create again: {again:?} != {sb:?}");
    let by_run = BTreeMap::from([
        (LABEL_DEPLOYMENT.to_string(), env.deployment.clone()),
        (LABEL_RUN.to_string(), "run_a".to_string()),
    ]);
    let found = group
        .list(&by_run)
        .await
        .map_err(|e| format!("list: {e}"))?;
    ensure!(
        found.len() == 1,
        "create twice made {} sandboxes",
        found.len()
    );
    let info = group
        .inspect(&sb)
        .await
        .map_err(|e| format!("inspect: {e}"))?
        .ok_or("inspect: none after create")?;
    ensure!(
        info.state == SandboxState::Running,
        "create returned before running: {:?}",
        info.state
    );
    ensure!(
        has_labels(&info.labels, &a.labels),
        "inspect: labels {:?} miss some of {:?}",
        info.labels,
        a.labels
    );
    report.passed.push("create is idempotent and running");

    // The size.
    match info.size {
        Some(s) => {
            ensure!(
                s.cpu_milli == a.size.cpu_milli && s.memory_mib == a.size.memory_mib,
                "size: {s:?} != {:?}",
                a.size
            );
            if let Some(p) = s.pids {
                ensure!(Some(p) == a.size.pids, "pids: {p} != {:?}", a.size.pids);
            }
            report.passed.push("size is applied");
        }
        None => report
            .skipped
            .push(("size is applied", "the group does not report a size".into())),
    }

    // list by labels.
    let b = spec(env, "run_a", 2, EgressPolicy::deny_all());
    let sb_b = group.create(&b).await.map_err(|e| format!("create: {e}"))?;
    let all = group
        .list(&BTreeMap::from([(
            LABEL_DEPLOYMENT.to_string(),
            env.deployment.clone(),
        )]))
        .await
        .map_err(|e| format!("list: {e}"))?;
    ensure!(all.len() == 2, "list by deployment: {} not 2", all.len());
    let run_a = group
        .list(&by_run)
        .await
        .map_err(|e| format!("list: {e}"))?;
    ensure!(run_a.len() == 2, "list by run: {} not 2", run_a.len());
    let mut e1 = by_run.clone();
    e1.insert(LABEL_EPOCH.into(), "1".into());
    let one = group.list(&e1).await.map_err(|e| format!("list: {e}"))?;
    ensure!(
        one.len() == 1 && one[0].sb == sb,
        "list by run and epoch: {one:?}"
    );
    let mut none = by_run.clone();
    none.insert(LABEL_RUN.into(), "run_none".into());
    ensure!(
        group
            .list(&none)
            .await
            .map_err(|e| format!("list: {e}"))?
            .is_empty(),
        "list by an unknown run found something"
    );
    report.passed.push("list by labels");

    // Unknown stays Unknown.
    match env.faults {
        Some(f) => {
            f.set_unknown(&sb_b.name);
            let mut e2 = by_run.clone();
            e2.insert(LABEL_EPOCH.into(), "2".into());
            let l = group.list(&e2).await.map_err(|e| format!("list: {e}"))?;
            ensure!(
                l.len() == 1 && l[0].state == SandboxState::Unknown,
                "an unknown state came back as {:?}",
                l.first().map(|i| i.state)
            );
            report.passed.push("list keeps Unknown");
        }
        None => report.skipped.push((
            "list keeps Unknown",
            "the group cannot be made to report it".into(),
        )),
    }

    // destroy, twice.
    group
        .destroy(&sb_b)
        .await
        .map_err(|e| format!("destroy: {e}"))?;
    group
        .destroy(&sb_b)
        .await
        .map_err(|e| format!("destroy of a gone sandbox: {e}"))?;
    ensure!(
        group
            .inspect(&sb_b)
            .await
            .map_err(|e| format!("inspect: {e}"))?
            .is_none(),
        "inspect after destroy found it"
    );
    report.passed.push("destroy, also when gone");

    // keepalive works on every group (a no-op locally).
    group
        .keepalive(&sb)
        .await
        .map_err(|e| format!("keepalive: {e}"))?;
    report.passed.push("keepalive");

    // Egress.
    if let Some(why) = &env.egress_skip {
        report.skipped.push(("egress", why.clone()));
    } else if caps.exec {
        egress_checks(group, env, &caps, report).await?;
    } else {
        report
            .skipped
            .push(("egress", "the group has no exec for the probe".into()));
    }

    // stop and resume.
    if caps.suspend {
        group.stop(&sb).await.map_err(|e| format!("stop: {e}"))?;
        let st = group
            .inspect(&sb)
            .await
            .map_err(|e| format!("inspect: {e}"))?
            .map(|i| i.state);
        ensure!(
            matches!(st, Some(SandboxState::Suspended | SandboxState::Stopped)),
            "after stop: {st:?}"
        );
        group
            .resume(&sb)
            .await
            .map_err(|e| format!("resume: {e}"))?;
        let st = group
            .inspect(&sb)
            .await
            .map_err(|e| format!("inspect: {e}"))?
            .map(|i| i.state);
        ensure!(st == Some(SandboxState::Running), "after resume: {st:?}");
        report.passed.push("stop and resume");
    } else {
        ensure!(
            matches!(group.stop(&sb).await, Err(GroupError::Unsupported(_))),
            "stop without the capability did not say Unsupported"
        );
        report
            .skipped
            .push(("stop and resume", "no suspend capability".into()));
    }

    // stage_file.
    if caps.stage_file && caps.exec {
        let file = format!("ether-staged-{}.txt", env.deployment);
        let path = if env.kind == SandboxKind::Host {
            std::env::temp_dir()
                .join(&file)
                .to_string_lossy()
                .into_owned()
        } else {
            format!("/tmp/{file}")
        };
        group
            .stage_file(&sb, &path, b"staged-bytes")
            .await
            .map_err(|e| format!("stage_file: {e}"))?;
        let mut argv: Vec<&str> = env.read_file.iter().map(String::as_str).collect();
        argv.push(&path);
        let out = group
            .exec(&sb, &argv)
            .await
            .map_err(|e| format!("exec: {e}"))?;
        ensure!(
            out.stdout == b"staged-bytes",
            "stage_file: read back {:?}",
            String::from_utf8_lossy(&out.stdout)
        );
        report.passed.push("stage_file");
    } else {
        report
            .skipped
            .push(("stage_file", "no stage_file or exec capability".into()));
    }

    // RateLimited passes up with its wait.
    match env.faults {
        Some(f) => {
            let wait = Duration::from_secs(7);
            f.fail_next_create(GroupError::RateLimited { retry_after: wait });
            let c = spec(env, "run_c", 1, EgressPolicy::deny_all());
            match group.create(&c).await {
                Err(GroupError::RateLimited { retry_after }) if retry_after == wait => {}
                other => return Err(format!("a rate limit came back as {other:?}")),
            }
            report.passed.push("RateLimited is passed up");
        }
        None => report.skipped.push((
            "RateLimited is passed up",
            "the group cannot be made to answer it".into(),
        )),
    }

    group
        .destroy(&sb)
        .await
        .map_err(|e| format!("destroy: {e}"))?;
    Ok(())
}

async fn egress_checks(
    group: &dyn SandboxGroup,
    env: &Env<'_>,
    caps: &Capabilities,
    report: &mut Report,
) -> Result<(), String> {
    let listener = Listener::start()
        .await
        .map_err(|e| format!("listener: {e}"))?;
    let other = Listener::start()
        .await
        .map_err(|e| format!("listener: {e}"))?;
    let route = Route::http("127.0.0.1", listener.addr.port());
    let token = format!("tok-{}", crate::app::random_hex(12));
    let policy = EgressPolicy::only(route.clone()).with_header(
        route,
        PROBE_HEADER,
        Secret::new(token.clone()),
    );
    let s = spec(env, "run_egress", 1, policy);
    let sb = group.create(&s).await.map_err(|e| format!("create: {e}"))?;

    let got = run_probe(group, &sb, "get", &listener.target()).await?;
    ensure!(got.status == 200, "the allowed route: {got:?}");
    ensure!(
        got.body == token,
        "the header transform did not arrive (got {:?})",
        got.body
    );
    report
        .passed
        .push("egress: the allowed route, with the header");

    let ws = run_probe(group, &sb, "ws", &listener.target()).await?;
    if caps.transform_on_upgrade {
        ensure!(
            ws.status == 101 && ws.echo == PING,
            "a WebSocket upgrade did not pass: {ws:?}"
        );
        report.passed.push("egress: a WebSocket upgrade passes");
    } else {
        report.skipped.push((
            "egress: a WebSocket upgrade passes",
            "no transform on upgrade".into(),
        ));
    }

    let refused = run_probe(group, &sb, "get", &other.target()).await?;
    ensure!(
        refused.status != 200 && refused.status != 101,
        "a route that is not allowed answered: {refused:?}"
    );
    let far = run_probe(group, &sb, "get", "example.invalid:80").await?;
    ensure!(
        far.status != 200 && far.status != 101,
        "another host answered: {far:?}"
    );
    report.passed.push("egress: other hosts are refused");

    if let Some(alias) = &env.host_alias {
        for target in [
            format!("{alias}:{}", other.addr.port()),
            "1.1.1.1:443".into(),
        ] {
            let out = group
                .exec(&sb, &["node", "-e", DIRECT_JS, &target])
                .await
                .map_err(|e| format!("exec: {e}"))?;
            let said = String::from_utf8_lossy(&out.stdout);
            ensure!(
                said == "blocked",
                "a direct connection to {target}: {said:?}"
            );
        }
        report.passed.push("egress: no way out but the proxy");
    } else {
        report.skipped.push((
            "egress: no way out but the proxy",
            "the group does not isolate".into(),
        ));
    }

    let envs = group
        .exec(&sb, &["node", "-e", ENV_JS])
        .await
        .map_err(|e| format!("exec: {e}"))?;
    let text = String::from_utf8_lossy(&envs.stdout);
    ensure!(
        text.contains("ETHER_TEST"),
        "the environment probe did not run: {text}"
    );
    ensure!(
        !text.contains(&token),
        "the transform's value is visible in the sandbox"
    );
    report
        .passed
        .push("egress: the header value is not in the sandbox");

    if caps.set_egress {
        group
            .set_egress(&sb, &EgressPolicy::deny_all())
            .await
            .map_err(|e| format!("set_egress: {e}"))?;
        let after = run_probe(group, &sb, "get", &listener.target()).await?;
        ensure!(
            after.status != 200,
            "set_egress to deny did not hold: {after:?}"
        );
        report.passed.push("set_egress");
    } else {
        report
            .skipped
            .push(("set_egress", "no set_egress capability".into()));
    }
    group
        .destroy(&sb)
        .await
        .map_err(|e| format!("destroy: {e}"))?;
    Ok(())
}
