//! The supervisor with a fake app. This test binary is both: run with
//! `--supervisor` it is the app (copied into `versions/<v>/` as the
//! program), else it runs the tests. The supervisor under test is the real
//! `ether-supervisor` binary, in user scope, in a temporary folder.
//!
//! The fake app follows a script in the data folder, `script-<version>`,
//! one command per line:
//!
//! - `hello`: open the session; on `stop` or when the session closes, exit 0
//! - `ready`: report ready
//! - `listen ADDR`: take the listener for ADDR and answer each connection
//!   with the version
//! - `offer MANIFEST\tSIG\tARCHIVE`: offer a release (an error is noted, not
//!   fatal)
//! - `switch V`: ask for a switch (an error is noted)
//! - `probe FILE`: send an unknown operation and write the answer to FILE
//! - `exit N`: exit with code N
//! - `exit-once N MARKER`: exit with N if MARKER does not exist (and make it)
//! - `wait`: wait for the session to end
//!
//! Every wait in the tests is for a line of the supervisor's log or for a
//! file the app writes before a line that is waited for; none is a sleep.

use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};

use ether_release::{SigningKey, own_target};
use ether_supervisor::Client;
use ether_supervisor::layout::{Current, Layout, app_exe};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--supervisor") {
        fake_app(&args);
        return;
    }
    let filter: Vec<&String> = args[1..].iter().filter(|a| !a.starts_with('-')).collect();
    let tests: &[(&str, fn())] = &[
        ("a_crashed_app_is_restarted", a_crashed_app_is_restarted),
        (
            "a_process_that_is_not_the_app_is_refused",
            a_process_that_is_not_the_app_is_refused,
        ),
        (
            "a_cold_switch_runs_the_offered_version_on_the_same_listener",
            a_cold_switch_runs_the_offered_version_on_the_same_listener,
        ),
        (
            "a_tampered_or_unknown_release_is_refused",
            a_tampered_or_unknown_release_is_refused,
        ),
        (
            "a_new_version_that_is_not_ready_in_time_is_rolled_back",
            a_new_version_that_is_not_ready_in_time_is_rolled_back,
        ),
        (
            "a_new_version_that_exits_is_rolled_back",
            a_new_version_that_exits_is_rolled_back,
        ),
        (
            "three_crashes_after_a_switch_bring_back_the_previous_version",
            three_crashes_after_a_switch_bring_back_the_previous_version,
        ),
    ];
    let mut failed = 0;
    let mut ran = 0;
    for (name, f) in tests {
        if !filter.is_empty() && !filter.iter().any(|x| name.contains(x.as_str())) {
            continue;
        }
        ran += 1;
        print!("test {name} ... ");
        let _ = std::io::stdout().flush();
        match std::panic::catch_unwind(f) {
            Ok(()) => println!("ok"),
            Err(_) => {
                println!("FAILED");
                failed += 1;
            }
        }
    }
    println!("\ntest result: {} passed; {failed} failed", ran - failed);
    if failed > 0 {
        std::process::exit(101);
    }
}

// ---- the fake app ----

fn arg(args: &[String], name: &str) -> String {
    let i = args.iter().position(|a| a == name).expect(name);
    args[i + 1].clone()
}

fn fake_app(args: &[String]) {
    let data = PathBuf::from(arg(args, "--data"));
    let client = Client::new(arg(args, "--channel"));
    let exe = std::env::current_exe().unwrap();
    let version = exe
        .parent()
        .and_then(|p| p.file_name())
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let script =
        std::fs::read_to_string(data.join(format!("script-{version}"))).unwrap_or_default();
    let mut session_done: Option<Receiver<()>> = None;
    for line in script.lines() {
        let (cmd, rest) = line.split_once(' ').unwrap_or((line, ""));
        match cmd {
            "hello" => {
                let mut s = client.hello(&version).expect("hello");
                assert!(s.hello["ops"].as_array().is_some_and(|o| !o.is_empty()));
                let (tx, rx) = channel();
                std::thread::spawn(move || {
                    loop {
                        match s.message() {
                            Ok(Some(m)) if m["op"] == "stop" => break,
                            Ok(Some(_)) => continue,
                            _ => break,
                        }
                    }
                    let _ = tx.send(());
                    std::process::exit(0);
                });
                session_done = Some(rx);
            }
            "ready" => client.ready().expect("ready"),
            "listen" => {
                let ls = client.listen(&[rest.to_string()]).expect("listen");
                for l in ls {
                    let v = version.clone();
                    std::thread::spawn(move || {
                        for c in l.incoming().flatten() {
                            let mut c = c;
                            let _ = c.write_all(format!("{v}\n").as_bytes());
                        }
                    });
                }
            }
            "offer" => {
                let p: Vec<&str> = rest.split('\t').collect();
                let m = std::fs::read(p[0]).unwrap();
                let sig = std::fs::read_to_string(p[1]).unwrap();
                if let Err(e) = client.offer(&m, &sig, Path::new(p[2])) {
                    eprintln!("offer: {e}");
                }
            }
            "switch" => {
                if let Err(e) = client.switch(rest) {
                    eprintln!("switch: {e}");
                }
            }
            "probe" => {
                let mut c = ether_supervisor::channel::connect(client.channel()).unwrap();
                c.write_all(b"{\"v\":1,\"op\":\"fly\"}\n").unwrap();
                let mut a = String::new();
                c.read_to_string(&mut a).unwrap();
                std::fs::write(rest, a).unwrap();
            }
            "exit" => std::process::exit(rest.parse().unwrap()),
            "exit-once" => {
                let (code, marker) = rest.split_once(' ').unwrap();
                if !Path::new(marker).exists() {
                    std::fs::write(marker, "").unwrap();
                    std::process::exit(code.parse().unwrap());
                }
            }
            "wait" => {
                if let Some(rx) = &session_done {
                    let _ = rx.recv();
                }
                std::process::exit(0);
            }
            other => panic!("unknown script command {other}"),
        }
    }
}

// ---- the test side ----

struct Sup {
    child: Child,
    lines: Receiver<String>,
    seen: Vec<String>,
    layout: Layout,
    channel: String,
    _dir: tempfile::TempDir,
}

impl Drop for Sup {
    fn drop(&mut self) {
        // The app ends when its session closes with the supervisor.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Sup {
    /// Waits for a log line that contains `needle`; the line.
    fn wait_for(&mut self, needle: &str) -> String {
        loop {
            let Ok(l) = self.lines.recv() else {
                panic!(
                    "the supervisor ended before {needle:?}; its log:\n{}",
                    self.seen.join("\n")
                );
            };
            self.seen.push(l.clone());
            if l.contains(needle) {
                return l;
            }
        }
    }

    fn current(&self) -> Current {
        self.layout.current().unwrap().unwrap()
    }
}

struct Setup {
    dir: tempfile::TempDir,
    layout: Layout,
    data: PathBuf,
    key: SigningKey,
}

fn setup() -> Setup {
    let dir = tempfile::tempdir().unwrap();
    let layout = Layout::new(dir.path().join("program"), dir.path().join("state"));
    let data = dir.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    let (key, _) = SigningKey::generate();
    layout.add_key(&key.public().to_string()).unwrap();
    Setup {
        dir,
        layout,
        data,
        key,
    }
}

impl Setup {
    fn script(&self, version: &str, lines: &[&str]) {
        std::fs::write(
            self.data.join(format!("script-{version}")),
            lines.join("\n"),
        )
        .unwrap();
    }

    /// Puts the fake app in place as a version.
    fn version(&self, v: &str) {
        let d = self.layout.version_dir(v);
        std::fs::create_dir_all(d.join("web").join("dist")).unwrap();
        std::fs::copy(std::env::current_exe().unwrap(), d.join(app_exe())).unwrap();
        std::fs::write(d.join("web").join("dist").join("index.html"), v).unwrap();
    }

    /// A signed release of the fake app; `tamper` changes the archive
    /// after the manifest is made. The `offer` line for a script.
    fn release(&self, v: &str, key: &SigningKey, tamper: bool) -> String {
        let out = self.dir.path().join(format!("release-{v}-{tamper}"));
        std::fs::create_dir_all(&out).unwrap();
        let exe = std::fs::read(std::env::current_exe().unwrap()).unwrap();
        let target = own_target().expect("releases are built for this system");
        let a = ether_release::pack::archive(
            &out,
            v,
            target,
            &[
                (app_exe(), &exe),
                ("web/dist/index.html", v.as_bytes()),
                ("README.txt", b"not unpacked"),
            ],
        )
        .unwrap();
        let m = ether_release::build_manifest(&out, v, "2027-01-15T10:00:00Z", "notes").unwrap();
        let bytes = m.to_bytes();
        std::fs::write(out.join("m.json"), &bytes).unwrap();
        std::fs::write(out.join("m.sig"), key.sign(&bytes)).unwrap();
        if tamper {
            let mut b = std::fs::read(&a).unwrap();
            let n = b.len();
            b[n / 2] ^= 0xff;
            std::fs::write(&a, b).unwrap();
        }
        format!(
            "offer {}\t{}\t{}",
            out.join("m.json").display(),
            out.join("m.sig").display(),
            a.display()
        )
    }

    fn start(self, extra: &[&str]) -> Sup {
        let channel = if cfg!(windows) {
            static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
            format!(
                r"\\.\pipe\ether-supervisor-test-{}-{}",
                std::process::id(),
                N.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
            )
        } else {
            self.dir
                .path()
                .join("s.sock")
                .to_string_lossy()
                .into_owned()
        };
        let mut child = supervisor()
            .arg("--data")
            .arg(&self.data)
            .arg("--program")
            .arg(&self.layout.program)
            .arg("--state")
            .arg(&self.layout.state)
            .args(["--channel", &channel])
            .args(["--backoff-ms", "0,0,0"])
            .args(if extra.contains(&"--ready-timeout-ms") {
                &[][..]
            } else {
                &["--ready-timeout-ms", "60000"][..]
            })
            .args(extra)
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let out = child.stdout.take().unwrap();
        let lines = lines_of(out);
        Sup {
            child,
            lines,
            seen: vec![],
            layout: self.layout,
            channel,
            _dir: self.dir,
        }
    }
}

/// The supervisor's program. On Unix it gets the umask of the Linux service
/// (`UMask=0077`); the shell replaces itself, so the process is the
/// supervisor.
fn supervisor() -> Command {
    let exe = env!("CARGO_BIN_EXE_ether-supervisor");
    if cfg!(windows) {
        return Command::new(exe);
    }
    let mut c = Command::new("sh");
    c.args(["-c", "umask 077; exec \"$0\" \"$@\"", exe]);
    c
}

/// Checks that an account other than the owner can read the tree, and run
/// the app in it.
#[cfg(unix)]
fn assert_all_can_read(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let mode = std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
    let run = path.is_dir() || path.file_name().is_some_and(|n| n == app_exe());
    let want = if run { 0o755 } else { 0o644 };
    assert_eq!(mode, want, "{}: {mode:o}", path.display());
    if path.is_dir() {
        for e in std::fs::read_dir(path).unwrap() {
            assert_all_can_read(&e.unwrap().path());
        }
    }
}

/// The lines of a stream, read on a thread; the channel closes at its end.
fn lines_of(out: impl Read + Send + 'static) -> Receiver<String> {
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        for l in BufReader::new(out).lines() {
            let Ok(l) = l else { break };
            if tx.send(l).is_err() {
                break;
            }
        }
    });
    rx
}

fn a_crashed_app_is_restarted() {
    let s = setup();
    s.version("1.0.0");
    let marker = s.data.join("crashed");
    s.script(
        "1.0.0",
        &[
            "hello",
            &format!("exit-once 7 {}", marker.display()),
            "ready",
            "wait",
        ],
    );
    let mut sup = s.start(&[]);
    sup.wait_for("ended (exit code 7)");
    sup.wait_for("restarting the app 1.0.0");
    sup.wait_for("started the app 1.0.0");
    sup.wait_for("the app 1.0.0 is ready");
    // With no current.json the newest version became current.
    assert_eq!(sup.current().version, "1.0.0");
}

fn a_process_that_is_not_the_app_is_refused() {
    let s = setup();
    s.version("1.0.0");
    let probe = s.data.join("probe");
    s.script(
        "1.0.0",
        &[
            "hello",
            &format!("probe {}", probe.display()),
            "ready",
            "wait",
        ],
    );
    let mut sup = s.start(&[]);
    sup.wait_for("the app 1.0.0 is ready");
    // The app's unknown operation got the clear answer.
    let a: serde_json::Value =
        serde_json::from_str(std::fs::read_to_string(&probe).unwrap().trim()).unwrap();
    assert_eq!(a["error"], "unknown");
    assert_eq!(a["op"], "fly");
    // This process is not the app. The supervisor answers and closes
    // without reading, so the client sees its refusal, or a closed channel
    // when the OS reports the close first; either way it gets no status,
    // and the supervisor says whom it refused.
    let e = Client::new(sup.channel.clone()).status().unwrap_err();
    assert!(
        e.to_string().contains("refused")
            || matches!(
                e.kind(),
                std::io::ErrorKind::BrokenPipe
                    | std::io::ErrorKind::ConnectionReset
                    | std::io::ErrorKind::UnexpectedEof
            ),
        "{e}"
    );
    sup.wait_for(&format!(
        "refused process {}: it is not the app",
        std::process::id()
    ));
}

fn a_cold_switch_runs_the_offered_version_on_the_same_listener() {
    let s = setup();
    s.version("1.0.0");
    let offer = s.release("2.0.0", &s.key, false);
    s.script(
        "1.0.0",
        &[
            "hello",
            "listen 127.0.0.1:0",
            "ready",
            &offer,
            "switch 2.0.0",
            "wait",
        ],
    );
    s.script("2.0.0", &["hello", "listen 127.0.0.1:0", "ready", "wait"]);
    let mut sup = s.start(&[]);
    let l = sup.wait_for("listening on");
    let addr = l
        .split("listening on ")
        .nth(1)
        .and_then(|r| r.split(' ').next())
        .unwrap()
        .to_string();
    sup.wait_for("version 2.0.0 is in place");
    sup.wait_for("switching from 1.0.0 to 2.0.0");
    sup.wait_for("the app 1.0.0 stopped");
    sup.wait_for("switched to 2.0.0");
    assert_eq!(
        sup.current(),
        Current {
            version: "2.0.0".into(),
            previous: Some("1.0.0".into()),
        }
    );
    // The program and the web app came out of the archive, nothing else.
    let v2 = sup.layout.version_dir("2.0.0");
    assert!(v2.join(app_exe()).is_file());
    assert_eq!(
        std::fs::read_to_string(v2.join("web/dist/index.html")).unwrap(),
        "2.0.0"
    );
    assert!(!v2.join("README.txt").exists());
    // In system scope the app runs as another account than the supervisor.
    #[cfg(unix)]
    assert_all_can_read(&v2);
    // The CLI copy is the new version's program.
    assert_eq!(
        std::fs::metadata(sup.layout.program.join(app_exe()))
            .unwrap()
            .len(),
        std::fs::metadata(v2.join(app_exe())).unwrap().len()
    );
    // The new app serves on the listener that the old one had.
    let mut c = std::net::TcpStream::connect(&addr).unwrap();
    let mut got = String::new();
    c.read_to_string(&mut got).unwrap();
    assert_eq!(got.trim(), "2.0.0");
    assert_eq!(
        sup.seen
            .iter()
            .filter(|l| l.contains("listening on"))
            .count(),
        1
    );
}

fn a_tampered_or_unknown_release_is_refused() {
    let s = setup();
    s.version("1.0.0");
    let tampered = s.release("2.0.0", &s.key, true);
    let (other, _) = SigningKey::generate();
    let unknown = s.release("3.0.0", &other, false);
    s.script("1.0.0", &["hello", &tampered, &unknown, "ready", "wait"]);
    let mut sup = s.start(&[]);
    let a = sup.wait_for("refused an offered release");
    assert!(a.contains("SHA-256"), "{a}");
    let b = sup.wait_for("refused an offered release");
    assert!(b.contains("signature") || b.contains("key"), "{b}");
    sup.wait_for("the app 1.0.0 is ready");
    assert_eq!(sup.layout.installed(), vec!["1.0.0"]);
    assert!(
        std::fs::read_dir(sup.layout.incoming())
            .map(|d| d.count())
            .unwrap_or(0)
            == 0,
        "incoming/ is empty after a refusal"
    );
}

fn switch_to_bad(v2_script: &[&str], extra: &[&str], why: &str) -> Sup {
    let s = setup();
    s.version("1.0.0");
    let offer = s.release("2.0.0", &s.key, false);
    s.script("1.0.0", &["hello", "ready", &offer, "switch 2.0.0", "wait"]);
    s.script("2.0.0", v2_script);
    let mut sup = s.start(extra);
    sup.wait_for("switching from 1.0.0 to 2.0.0");
    sup.wait_for(why);
    sup.wait_for("rolled back to 1.0.0");
    // The old version starts again; its offer and switch of the failed
    // version are refused, and it serves.
    sup.wait_for("the app 1.0.0 is ready");
    sup.wait_for("refused an offered release: version 2.0.0 did not start before");
    assert_eq!(sup.current().version, "1.0.0");
    assert_eq!(sup.layout.failed(), vec!["2.0.0"]);
    sup
}

fn a_new_version_that_is_not_ready_in_time_is_rolled_back() {
    switch_to_bad(
        &["hello", "wait"],
        &["--ready-timeout-ms", "300"],
        "did not report ready within",
    );
}

fn a_new_version_that_exits_is_rolled_back() {
    switch_to_bad(&["exit 9"], &[], "ended before it was ready (exit code 9)");
}

fn three_crashes_after_a_switch_bring_back_the_previous_version() {
    let s = setup();
    s.version("1.0.0");
    let offer = s.release("2.0.0", &s.key, false);
    s.script("1.0.0", &["hello", "ready", &offer, "switch 2.0.0", "wait"]);
    s.script("2.0.0", &["hello", "ready", "exit 5"]);
    let mut sup = s.start(&[]);
    sup.wait_for("switched to 2.0.0");
    for _ in 0..2 {
        sup.wait_for("the app 2.0.0 ended (exit code 5)");
        sup.wait_for("restarting the app 2.0.0");
    }
    sup.wait_for("the app 2.0.0 ended (exit code 5)");
    let l = sup.wait_for("rolled back to 1.0.0");
    assert!(l.contains("ended 3 times after the switch"), "{l}");
    sup.wait_for("the app 1.0.0 is ready");
    assert_eq!(
        sup.current(),
        Current {
            version: "1.0.0".into(),
            previous: None,
        }
    );
    assert_eq!(sup.layout.failed(), vec!["2.0.0"]);
}
