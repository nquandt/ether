//! Install the node in one of two scopes, on Windows, macOS and Linux.
//!
//! - **User scope**: no admin rights. The node runs as the signed-in person
//!   and starts at their sign-in: a per-user scheduled task (Windows), a
//!   LaunchAgent (macOS), a systemd user unit (Linux). Data in the person's
//!   data folder.
//! - **System scope**: admin rights once, at install. A system daemon that
//!   starts at boot with no one signed in: a Windows service, a LaunchDaemon,
//!   a systemd system unit. Program and data in machine folders; only the
//!   service account and the admins can read the data (keys live there).
//!   microsandbox moves with it: `msb` and its images live in the machine
//!   data folder, and the node runs `msb` with `MSB_HOME` set to it.
//!
//! Each OS's install is a [`Plan`]: a list of [`Step`]s that a pure function
//! makes from an [`Env`] (where things are on this computer) and the
//! [`Options`] (the flags). Tests check the plans of every OS on every OS,
//! and `--print` shows a plan without changing anything.

use std::fmt;
use std::path::{Path, PathBuf};

use serde_json::Value;

pub mod apply;
pub mod doctor;
pub mod linux;
pub mod macos;
pub mod msb;
pub mod windows;

/// The name of the Windows service, the systemd unit (`ether.service`) and
/// the Linux system user.
pub const SERVICE_NAME: &str = "ether";
/// The label of the LaunchAgent and the LaunchDaemon.
pub const LAUNCHD_LABEL: &str = "ether.node";
/// The per-user scheduled task on Windows (folder `Ether`, task `node`).
pub const TASK_NAME: &str = r"Ether\node";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Os {
    Windows,
    Macos,
    Linux,
}

impl Os {
    pub fn current() -> Os {
        if cfg!(windows) {
            Os::Windows
        } else if cfg!(target_os = "macos") {
            Os::Macos
        } else {
            Os::Linux
        }
    }

    fn sep(self) -> char {
        match self {
            Os::Windows => '\\',
            _ => '/',
        }
    }

    /// `base` joined with `rel` (written with `/`), with this OS's separator.
    /// Plans build paths of another OS in tests, so they do not use
    /// `Path::join`.
    pub fn join(self, base: &Path, rel: &str) -> PathBuf {
        let sep = self.sep();
        let base = base.to_string_lossy();
        let base = base.trim_end_matches(['/', '\\']);
        let rel: String = rel
            .trim_start_matches(['/', '\\'])
            .chars()
            .map(|c| if c == '/' || c == '\\' { sep } else { c })
            .collect();
        PathBuf::from(format!("{base}{sep}{rel}"))
    }

    pub fn exe_name(self) -> &'static str {
        match self {
            Os::Windows => "ether.exe",
            _ => "ether",
        }
    }

    pub fn msb_exe(self) -> &'static str {
        match self {
            Os::Windows => "msb.exe",
            _ => "msb",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    User,
    System,
}

impl fmt::Display for Scope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Scope::User => "user",
            Scope::System => "system",
        })
    }
}

/// The account of the Windows service.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Account {
    /// The virtual account `NT SERVICE\ether`: no password, fewer rights
    /// than LocalSystem. Not yet confirmed with microsandbox.
    Virtual,
    /// LocalSystem: the fallback if microsandbox does not run under the
    /// virtual account.
    System,
}

/// Where `msb` comes from in a system-scope install.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MsbSource {
    /// The pinned microsandbox release, checked against its pinned SHA-256.
    Download { url: String, sha256: String },
    /// A microsandbox home on this computer (a folder with `bin/msb` and
    /// `lib/`): its `bin` and `lib` are copied.
    Copy(PathBuf),
}

/// Where things are on this computer: the inputs of a plan that the
/// installer reads from the environment. Tests make their own.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Env {
    pub os: Os,
    /// The person's home folder (`HOME`, or `USERPROFILE` on Windows).
    pub home: PathBuf,
    /// The person's account: `DOMAIN\name` on Windows, the user name else.
    pub user: String,
    /// The person's numeric user ID (macOS: the GUI domain of launchctl).
    pub uid: Option<u32>,
    /// The user-scope data folder ([`crate::default_data_dir`]).
    pub user_data: PathBuf,
    /// Windows: `%ProgramData%`.
    pub program_data: PathBuf,
    /// Windows: `%ProgramFiles%`.
    pub program_files: PathBuf,
    /// The running `ether` executable.
    pub exe: PathBuf,
    /// The built web app next to the executable, if there is one.
    pub web: Option<PathBuf>,
    /// `MSB_HOME` of the person, if set.
    pub msb_home: Option<PathBuf>,
    /// The CPU, for the microsandbox release: `x86_64` or `aarch64`.
    pub arch: String,
    /// The version of the running `ether`: the version that a system-scope
    /// install puts under `versions/`.
    pub version: String,
    /// `ether-supervisor` next to the running `ether`, if it is there (a
    /// release archive carries both).
    pub supervisor: Option<PathBuf>,
}

impl Env {
    /// Reads the environment of this process.
    pub fn current() -> std::io::Result<Env> {
        let os = Os::current();
        let var = |k: &str| std::env::var_os(k).map(PathBuf::from);
        let home = var(if os == Os::Windows {
            "USERPROFILE"
        } else {
            "HOME"
        })
        .ok_or_else(|| std::io::Error::other("the home folder is not set"))?;
        let user = if os == Os::Windows {
            let name = std::env::var("USERNAME").unwrap_or_default();
            match std::env::var("USERDOMAIN") {
                Ok(d) if !d.is_empty() => format!("{d}\\{name}"),
                _ => name,
            }
        } else {
            std::env::var("USER").unwrap_or_default()
        };
        let uid = if os == Os::Windows {
            None
        } else {
            current_uid().ok()
        };
        let exe = std::env::current_exe()?;
        let sup = exe.with_file_name(supervisor_exe(os));
        let supervisor = sup.is_file().then_some(sup);
        Ok(Env {
            os,
            home,
            user,
            uid,
            user_data: crate::default_data_dir(),
            program_data: var("ProgramData").unwrap_or_else(|| r"C:\ProgramData".into()),
            program_files: var("ProgramFiles").unwrap_or_else(|| r"C:\Program Files".into()),
            exe,
            web: crate::node::find_web(),
            msb_home: var("MSB_HOME"),
            arch: std::env::consts::ARCH.to_string(),
            version: env!("CARGO_PKG_VERSION").into(),
            supervisor,
        })
    }
}

/// The current user's numeric ID, from `id -u`.
pub fn current_uid() -> std::io::Result<u32> {
    let out = std::process::Command::new("id").arg("-u").output()?;
    String::from_utf8_lossy(&out.stdout)
        .trim()
        .parse()
        .map_err(|_| std::io::Error::other("`id -u` did not give a number"))
}

/// The flags of `ether install` and `ether uninstall`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Options {
    pub scope: Scope,
    /// `--data`: the data folder in place of the scope's default.
    pub data: Option<PathBuf>,
    /// `--base-url`: the public address of the web app, written to the config.
    pub base_url: Option<String>,
    /// `--http`: the address of the web app, written to the config.
    pub http: Option<String>,
    /// `--account` (Windows, system scope).
    pub account: Account,
    /// `--msb` (system scope): a microsandbox home to copy. Default: the
    /// pinned release.
    pub msb: Option<PathBuf>,
    /// `--from-user`: a user-scope data folder to move into the machine
    /// data folder.
    pub from_user: Option<PathBuf>,
    /// `--member`: a membership from `ether owner sign`.
    pub member: Option<String>,
    /// `--purge` (uninstall): delete the data folder too.
    pub purge: bool,
    /// `--update-source` and `--update-policy`: the update settings the
    /// node writes if the deployment has none.
    pub update_seed: Option<crate::update::UpdateSeed>,
    /// `--update-key`: a release key for the supervisor to trust, besides
    /// the pinned ones. Only this is done.
    pub update_key: Option<String>,
}

impl Options {
    pub fn new(scope: Scope) -> Options {
        Options {
            scope,
            data: None,
            base_url: None,
            http: None,
            account: Account::Virtual,
            msb: None,
            from_user: None,
            member: None,
            purge: false,
            update_seed: None,
            update_key: None,
        }
    }
}

/// Where the program, the data and microsandbox are for one scope.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Layout {
    pub scope: Scope,
    pub data: PathBuf,
    /// The folder of the program (and of `web/dist`).
    pub program: PathBuf,
    /// The `ether` executable that the service runs.
    pub exe: PathBuf,
    /// The microsandbox home that the node uses, if Ether sets one.
    pub msb_home: Option<PathBuf>,
    /// The supervisor's own folder (extra release keys, failed versions,
    /// its logs); only admins can read it in system scope.
    pub state: PathBuf,
}

/// The folders of a scope on this OS.
pub fn layout(env: &Env, opts: &Options) -> Layout {
    let os = env.os;
    match opts.scope {
        Scope::User => {
            let data = opts.data.clone().unwrap_or_else(|| env.user_data.clone());
            let program = env.exe.parent().map(Path::to_path_buf).unwrap_or_default();
            let name = data
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "ether".into());
            let state = data.with_file_name(format!("{name}-supervisor"));
            Layout {
                scope: Scope::User,
                data,
                program,
                exe: env.exe.clone(),
                msb_home: env.msb_home.clone(),
                state,
            }
        }
        Scope::System => {
            let (data, program, state) = match os {
                Os::Windows => (
                    os.join(&env.program_data, "ether"),
                    os.join(&env.program_files, "Ether"),
                    os.join(&env.program_data, "ether-supervisor"),
                ),
                Os::Macos => (
                    PathBuf::from("/Library/Application Support/ether"),
                    PathBuf::from("/usr/local/lib/ether"),
                    PathBuf::from("/Library/Application Support/ether-supervisor"),
                ),
                Os::Linux => (
                    PathBuf::from("/var/lib/ether"),
                    PathBuf::from("/opt/ether"),
                    PathBuf::from("/var/lib/ether-supervisor"),
                ),
            };
            let data = opts.data.clone().unwrap_or(data);
            Layout {
                scope: Scope::System,
                msb_home: Some(os.join(&data, "microsandbox")),
                exe: os.join(&program, os.exe_name()),
                data,
                program,
                state,
            }
        }
    }
}

/// A command to run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cmd {
    pub argv: Vec<String>,
    pub env: Vec<(String, String)>,
    /// Run only if this command succeeds.
    pub only_if: Option<Vec<String>>,
    /// Skip if this command succeeds.
    pub unless: Option<Vec<String>>,
    /// A failure is a warning, and the plan goes on.
    pub may_fail: bool,
}

/// A command from its words.
pub fn cmd<S: AsRef<str>>(argv: &[S]) -> Cmd {
    Cmd {
        argv: argv.iter().map(|a| a.as_ref().to_string()).collect(),
        env: vec![],
        only_if: None,
        unless: None,
        may_fail: false,
    }
}

impl Cmd {
    pub fn unless<S: AsRef<str>>(mut self, argv: &[S]) -> Cmd {
        self.unless = Some(argv.iter().map(|a| a.as_ref().to_string()).collect());
        self
    }
    pub fn only_if<S: AsRef<str>>(mut self, argv: &[S]) -> Cmd {
        self.only_if = Some(argv.iter().map(|a| a.as_ref().to_string()).collect());
        self
    }
    pub fn may_fail(mut self) -> Cmd {
        self.may_fail = true;
        self
    }
    pub fn env(mut self, k: &str, v: impl AsRef<str>) -> Cmd {
        self.env.push((k.into(), v.as_ref().into()));
        self
    }
}

/// Changes to `config.json`. Keys that Ether does not know stay as they are.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ConfigEdit {
    /// Folder paths (`referee`, `bucket`, `web`, `msb_home`) inside the first
    /// folder move to the same place inside the second.
    pub move_folder: Option<(PathBuf, PathBuf)>,
    /// Keys to set.
    pub set: Vec<(String, Value)>,
}

/// One change to the computer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Step {
    /// Stop the plan if a node runs on this data folder.
    RefuseIfRunning(PathBuf),
    /// Make a folder and its parents.
    Mkdir(PathBuf),
    /// Write a text file (UTF-16 with a byte order mark for `schtasks`).
    Write {
        path: PathBuf,
        text: String,
        utf16: bool,
    },
    /// Copy a file.
    CopyFile {
        from: PathBuf,
        to: PathBuf,
    },
    /// Copy a folder, without the top-level entries named in `skip`.
    CopyDir {
        from: PathBuf,
        to: PathBuf,
        skip: Vec<String>,
    },
    /// If the data folder has no `config.json`, make a one-node deployment
    /// as `ether up` does: the config, the owner key in `owner/`, and a
    /// membership signed with it.
    Bootstrap {
        data: PathBuf,
    },
    /// Change `config.json` in the data folder.
    EditConfig {
        data: PathBuf,
        edit: ConfigEdit,
    },
    /// Save a membership from `ether owner sign` in the data folder.
    AdoptMember {
        data: PathBuf,
        member: String,
    },
    /// Put `msb` and its library into a microsandbox home.
    InstallMsb {
        source: MsbSource,
        home: PathBuf,
    },
    Run(Cmd),
    /// Delete a file or a folder; a missing one is fine.
    Delete(PathBuf),
    /// Add a release key to the supervisor's trusted keys in its state
    /// folder (`ether install --update-key`).
    AddUpdateKey {
        state: PathBuf,
        key: String,
    },
    /// Something for the person to know or do.
    Note(String),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Plan {
    pub steps: Vec<Step>,
}

impl Plan {
    pub fn push(&mut self, s: Step) {
        self.steps.push(s);
    }
    pub fn run(&mut self, c: Cmd) {
        self.steps.push(Step::Run(c));
    }
    pub fn note(&mut self, n: impl Into<String>) {
        self.steps.push(Step::Note(n.into()));
    }
    /// The commands of the plan, as text, for tests.
    pub fn commands(&self) -> Vec<String> {
        self.steps
            .iter()
            .filter_map(|s| match s {
                Step::Run(c) => Some(shell_join(&c.argv)),
                _ => None,
            })
            .collect()
    }
    /// The text of a file that the plan writes.
    pub fn file(&self, path: &Path) -> Option<&str> {
        self.steps.iter().find_map(|s| match s {
            Step::Write { path: p, text, .. } if p == path => Some(text.as_str()),
            _ => None,
        })
    }
    pub fn notes(&self) -> Vec<&str> {
        self.steps
            .iter()
            .filter_map(|s| match s {
                Step::Note(n) => Some(n.as_str()),
                _ => None,
            })
            .collect()
    }
}

/// Words joined for display, quoted where a shell would need it.
pub fn shell_join(argv: &[String]) -> String {
    argv.iter()
        .map(|a| {
            if a.is_empty() || a.contains([' ', '"', '\'', '&', '|', '<', '>', '(', ')']) {
                format!("\"{}\"", a.replace('"', "\\\""))
            } else {
                a.clone()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

impl fmt::Display for Step {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Step::RefuseIfRunning(d) => {
                write!(f, "check: no node runs on {} (else stop)", d.display())
            }
            Step::Mkdir(d) => write!(f, "make folder {}", d.display()),
            Step::Write { path, text, .. } => {
                write!(f, "write {}:\n{}", path.display(), text.trim_end())
            }
            Step::CopyFile { from, to } => {
                write!(f, "copy {} to {}", from.display(), to.display())
            }
            Step::CopyDir { from, to, skip } => {
                write!(f, "copy folder {} to {}", from.display(), to.display())?;
                if !skip.is_empty() {
                    write!(f, " (without {})", skip.join(", "))?;
                }
                Ok(())
            }
            Step::Bootstrap { data } => write!(
                f,
                "if {} has no config.json: make a one-node deployment there as `ether up` does (config, owner key in owner/, membership)",
                data.display()
            ),
            Step::EditConfig { data, edit } => {
                write!(f, "edit {}:", Path::new(data).join("config.json").display())?;
                if let Some((from, to)) = &edit.move_folder {
                    write!(
                        f,
                        "\n  folder paths in {} move to {}",
                        from.display(),
                        to.display()
                    )?;
                }
                for (k, v) in &edit.set {
                    write!(f, "\n  {k} = {v}")?;
                }
                Ok(())
            }
            Step::AdoptMember { data, .. } => {
                write!(f, "save the membership in {}", data.display())
            }
            Step::InstallMsb { source, home } => match source {
                MsbSource::Download { url, sha256 } => write!(
                    f,
                    "download {url}\n  check SHA-256 {sha256}\n  put msb and libkrunfw into {}",
                    home.display()
                ),
                MsbSource::Copy(from) => write!(
                    f,
                    "copy msb and libkrunfw from {} into {}",
                    from.display(),
                    home.display()
                ),
            },
            Step::Run(c) => {
                write!(f, "run: ")?;
                for (k, v) in &c.env {
                    write!(f, "{k}={} ", shell_join(std::slice::from_ref(v)))?;
                }
                write!(f, "{}", shell_join(&c.argv))?;
                if let Some(u) = &c.unless {
                    write!(f, "\n  (skip if `{}` succeeds)", shell_join(u))?;
                }
                if let Some(u) = &c.only_if {
                    write!(f, "\n  (only if `{}` succeeds)", shell_join(u))?;
                }
                if c.may_fail {
                    write!(f, "\n  (a failure is a warning)")?;
                }
                Ok(())
            }
            Step::Delete(p) => write!(f, "delete {}", p.display()),
            Step::AddUpdateKey { state, key } => write!(
                f,
                "trust the release key {key} for updates (in {})",
                state.display()
            ),
            Step::Note(n) => write!(f, "note: {n}"),
        }
    }
}

impl fmt::Display for Plan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, s) in self.steps.iter().enumerate() {
            writeln!(f, "{:>2}. {s}", i + 1)?;
        }
        Ok(())
    }
}

/// Entries of a data folder that stay behind when it moves: the files of a
/// running node, build output and the work folders of runs (a run resumes
/// from its saved session).
pub const MOVE_SKIP: &[&str] = &[
    "local.json",
    "local.token",
    "ether.sock",
    "node.lock",
    "sandbox-build",
    "work",
    "ether.log",
];

/// Applies `edit` to the config JSON. Pure, so tests check it on every OS.
pub fn edit_config(mut cfg: Value, edit: &ConfigEdit) -> Value {
    if let (Some((from, to)), Some(obj)) = (&edit.move_folder, cfg.as_object_mut()) {
        let from = from.to_string_lossy();
        let from = from.trim_end_matches(['/', '\\']);
        let to = to.to_string_lossy();
        let to = to.trim_end_matches(['/', '\\']);
        for key in ["referee", "bucket", "web", "msb_home"] {
            let Some(Value::String(s)) = obj.get(key) else {
                continue;
            };
            if let Some(rest) = s.strip_prefix(from)
                && (rest.is_empty() || rest.starts_with(['/', '\\']))
            {
                let moved = format!("{to}{rest}");
                obj.insert(key.into(), Value::String(moved));
            }
        }
    }
    if let Some(obj) = cfg.as_object_mut() {
        for (k, v) in &edit.set {
            obj.insert(k.clone(), v.clone());
        }
    }
    cfg
}

/// The config keys that the flags set.
fn config_sets(opts: &Options, layout: &Layout) -> Vec<(String, Value)> {
    let mut set = vec![];
    if let Some(h) = &opts.http {
        set.push(("http".into(), Value::String(h.clone())));
    }
    if let Some(u) = &opts.base_url {
        set.push((
            "base_url".into(),
            Value::String(u.trim_end_matches('/').to_string()),
        ));
    }
    if let Some(seed) = &opts.update_seed {
        set.push((
            "update_seed".into(),
            serde_json::to_value(seed).expect("the seed is JSON"),
        ));
    }
    if layout.scope == Scope::System
        && let Some(m) = &layout.msb_home
    {
        set.push((
            "msb_home".into(),
            Value::String(m.to_string_lossy().into_owned()),
        ));
    }
    set
}

/// The steps that every OS shares: move or make the deployment in the data
/// folder, set the config, save a membership.
fn data_steps(plan: &mut Plan, opts: &Options, layout: &Layout) {
    let mut edit = ConfigEdit {
        move_folder: None,
        set: config_sets(opts, layout),
    };
    if let Some(src) = &opts.from_user {
        plan.push(Step::CopyDir {
            from: src.clone(),
            to: layout.data.clone(),
            skip: MOVE_SKIP.iter().map(|s| s.to_string()).collect(),
        });
        edit.move_folder = Some((src.clone(), layout.data.clone()));
    } else {
        plan.push(Step::Bootstrap {
            data: layout.data.clone(),
        });
    }
    if edit != ConfigEdit::default() {
        plan.push(Step::EditConfig {
            data: layout.data.clone(),
            edit,
        });
    }
    if let Some(m) = &opts.member {
        plan.push(Step::AdoptMember {
            data: layout.data.clone(),
            member: m.clone(),
        });
    }
}

/// `ether-supervisor` with the file name of an OS.
pub fn supervisor_exe(os: Os) -> &'static str {
    match os {
        Os::Windows => "ether-supervisor.exe",
        _ => "ether-supervisor",
    }
}

/// The supervisor of a layout: `<program>/ether-supervisor`.
pub fn supervisor_path(env: &Env, layout: &Layout) -> PathBuf {
    env.os.join(&layout.program, supervisor_exe(env.os))
}

/// The steps that put the program into the supervisor layout (system
/// scope): this version in `versions/<version>/` with its web app, the
/// supervisor at a fixed path, a copy of `ether` for people who run the
/// CLI, and `current.json`. From a single-process install this is the
/// move: the old `ether` and `web/` in the program folder are replaced or
/// left unused.
fn supervised_program_steps(plan: &mut Plan, env: &Env, layout: &Layout) -> Result<(), String> {
    let os = env.os;
    let sup = env.supervisor.clone().ok_or_else(|| {
        format!(
            "{} is not next to {}: install from a release archive, which carries both programs",
            supervisor_exe(os),
            env.exe.display()
        )
    })?;
    let version = os.join(&layout.program, &format!("versions/{}", env.version));
    plan.push(Step::Mkdir(version.clone()));
    let app = os.join(&version, os.exe_name());
    if env.exe != app {
        plan.push(Step::CopyFile {
            from: env.exe.clone(),
            to: app,
        });
    }
    let web = os.join(&version, "web/dist");
    match &env.web {
        Some(w) if *w != web => plan.push(Step::CopyDir {
            from: w.clone(),
            to: web,
            skip: vec![],
        }),
        Some(_) => {}
        None => plan.note(format!(
            "no web/dist next to {}: the node serves the API only until the built web app is in {}",
            env.exe.display(),
            web.display()
        )),
    }
    let sup_to = supervisor_path(env, layout);
    if sup != sup_to {
        plan.push(Step::CopyFile {
            from: sup,
            to: sup_to,
        });
    }
    if env.exe != layout.exe {
        plan.push(Step::CopyFile {
            from: env.exe.clone(),
            to: layout.exe.clone(),
        });
    }
    plan.push(Step::Write {
        path: os.join(&layout.program, "current.json"),
        text: format!("{{\n  \"version\": \"{}\"\n}}\n", env.version),
        utf16: false,
    });
    Ok(())
}

/// The plan of `ether install --update-key`: only the key.
fn update_key_plan(layout: &Layout, key: &str) -> Result<Plan, String> {
    let k: crate::release::PublicKey = key
        .trim()
        .parse()
        .map_err(|e| format!("--update-key: {e}"))?;
    let mut plan = Plan::default();
    plan.push(Step::AddUpdateKey {
        state: layout.state.clone(),
        key: k.to_string(),
    });
    plan.note(
        "the supervisor checks the next offered release with this key too; no restart needed",
    );
    Ok(plan)
}

/// Where `msb` comes from for a system-scope install.
pub fn msb_source(env: &Env, opts: &Options) -> Result<MsbSource, String> {
    match &opts.msb {
        Some(dir) => Ok(MsbSource::Copy(dir.clone())),
        None => msb::pinned(env.os, &env.arch)
            .map(|(url, sha256)| MsbSource::Download { url, sha256 })
            .ok_or_else(|| {
                format!(
                    "microsandbox {} has no release for this computer ({:?} {}); pass --msb <dir>",
                    msb::VERSION,
                    env.os,
                    env.arch
                )
            }),
    }
}

/// The install plan of a scope on this OS.
pub fn install_plan(env: &Env, opts: &Options) -> Result<Plan, String> {
    if opts.from_user.is_some() && opts.scope != Scope::System {
        return Err(
            "--from-user moves a user-scope node to the system scope: use it with --scope system"
                .into(),
        );
    }
    let layout = layout(env, opts);
    if let Some(key) = &opts.update_key {
        return update_key_plan(&layout, key);
    }
    if let Some(src) = &opts.from_user
        && *src == layout.data
    {
        return Err("--from-user names the system data folder itself".into());
    }
    match env.os {
        Os::Windows => windows::install(env, opts, &layout),
        Os::Macos => macos::install(env, opts, &layout),
        Os::Linux => linux::install(env, opts, &layout),
    }
}

/// The uninstall plan of a scope on this OS. The data folder stays unless
/// `purge` is set.
pub fn uninstall_plan(env: &Env, opts: &Options) -> Plan {
    let layout = layout(env, opts);
    match env.os {
        Os::Windows => windows::uninstall(env, opts, &layout),
        Os::Macos => macos::uninstall(env, opts, &layout),
        Os::Linux => linux::uninstall(env, opts, &layout),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use serde_json::json;

    pub fn env(os: Os) -> Env {
        match os {
            Os::Windows => Env {
                os,
                home: r"C:\Users\sam".into(),
                user: r"PC\sam".into(),
                uid: None,
                user_data: r"C:\Users\sam\AppData\Local\ether".into(),
                program_data: r"C:\ProgramData".into(),
                program_files: r"C:\Program Files".into(),
                exe: r"C:\Users\sam\AppData\Local\ether-app\ether.exe".into(),
                web: Some(r"C:\Users\sam\AppData\Local\ether-app\web\dist".into()),
                msb_home: None,
                arch: "x86_64".into(),
                version: "0.2.0".into(),
                supervisor: Some(
                    r"C:\Users\sam\AppData\Local\ether-app\ether-supervisor.exe".into(),
                ),
            },
            Os::Macos => Env {
                os,
                home: "/Users/sam".into(),
                user: "sam".into(),
                uid: Some(501),
                user_data: "/Users/sam/Library/Application Support/ether".into(),
                program_data: "".into(),
                program_files: "".into(),
                exe: "/Users/sam/ether/ether".into(),
                web: Some("/Users/sam/ether/web/dist".into()),
                msb_home: None,
                arch: "aarch64".into(),
                version: "0.2.0".into(),
                supervisor: Some("/Users/sam/ether/ether-supervisor".into()),
            },
            Os::Linux => Env {
                os,
                home: "/home/sam".into(),
                user: "sam".into(),
                uid: Some(1000),
                user_data: "/home/sam/.local/share/ether".into(),
                program_data: "".into(),
                program_files: "".into(),
                exe: "/home/sam/ether/ether".into(),
                web: None,
                msb_home: None,
                arch: "x86_64".into(),
                version: "0.2.0".into(),
                supervisor: Some("/home/sam/ether/ether-supervisor".into()),
            },
        }
    }

    #[test]
    fn paths_of_another_os_use_its_separator() {
        assert_eq!(
            Os::Windows.join(Path::new(r"C:\ProgramData\"), "ether/microsandbox"),
            PathBuf::from(r"C:\ProgramData\ether\microsandbox")
        );
        assert_eq!(
            Os::Linux.join(Path::new("/var/lib/ether"), "microsandbox"),
            PathBuf::from("/var/lib/ether/microsandbox")
        );
    }

    #[test]
    fn the_system_folders_are_machine_folders_on_every_os() {
        let sys = Options::new(Scope::System);
        let w = layout(&env(Os::Windows), &sys);
        assert_eq!(w.data, PathBuf::from(r"C:\ProgramData\ether"));
        assert_eq!(w.exe, PathBuf::from(r"C:\Program Files\Ether\ether.exe"));
        assert_eq!(
            w.msb_home,
            Some(PathBuf::from(r"C:\ProgramData\ether\microsandbox"))
        );
        let m = layout(&env(Os::Macos), &sys);
        assert_eq!(m.data, PathBuf::from("/Library/Application Support/ether"));
        assert_eq!(m.exe, PathBuf::from("/usr/local/lib/ether/ether"));
        let l = layout(&env(Os::Linux), &sys);
        assert_eq!(l.data, PathBuf::from("/var/lib/ether"));
        assert_eq!(l.exe, PathBuf::from("/opt/ether/ether"));
        assert_eq!(
            l.msb_home,
            Some(PathBuf::from("/var/lib/ether/microsandbox"))
        );
    }

    #[test]
    fn the_user_scope_keeps_the_user_data_folder_and_the_running_exe() {
        for os in [Os::Windows, Os::Macos, Os::Linux] {
            let e = env(os);
            let l = layout(&e, &Options::new(Scope::User));
            assert_eq!(l.data, e.user_data);
            assert_eq!(l.exe, e.exe);
            assert_eq!(l.msb_home, None);
        }
    }

    #[test]
    fn a_moved_config_points_into_the_new_folder_and_keeps_unknown_keys() {
        let cfg = json!({
            "referee": r"C:\Users\sam\AppData\Local\ether\referee",
            "bucket": r"C:\Users\sam\AppData\Local\ether-other\bucket",
            "web": null,
            "base_url": "https://old.example.com",
            "copilot_hosts": {"github": null},
        });
        let edit = ConfigEdit {
            move_folder: Some((
                r"C:\Users\sam\AppData\Local\ether".into(),
                r"C:\ProgramData\ether".into(),
            )),
            set: vec![
                ("base_url".into(), json!("https://ether.example.com")),
                (
                    "msb_home".into(),
                    json!(r"C:\ProgramData\ether\microsandbox"),
                ),
            ],
        };
        let out = edit_config(cfg, &edit);
        assert_eq!(out["referee"], json!(r"C:\ProgramData\ether\referee"));
        // A sibling folder with the same prefix does not move.
        assert_eq!(
            out["bucket"],
            json!(r"C:\Users\sam\AppData\Local\ether-other\bucket")
        );
        assert_eq!(out["base_url"], json!("https://ether.example.com"));
        assert_eq!(out["msb_home"], json!(r"C:\ProgramData\ether\microsandbox"));
        assert_eq!(out["copilot_hosts"], json!({"github": null}));

        let unix = edit_config(
            json!({"referee": "/home/sam/.local/share/ether/referee", "bucket": "azure+https://a.blob.core.windows.net/c"}),
            &ConfigEdit {
                move_folder: Some((
                    "/home/sam/.local/share/ether/".into(),
                    "/var/lib/ether".into(),
                )),
                set: vec![],
            },
        );
        assert_eq!(unix["referee"], json!("/var/lib/ether/referee"));
        assert_eq!(
            unix["bucket"],
            json!("azure+https://a.blob.core.windows.net/c")
        );
    }

    #[test]
    fn from_user_needs_the_system_scope() {
        let mut o = Options::new(Scope::User);
        o.from_user = Some("/home/sam/.local/share/ether".into());
        assert!(install_plan(&env(Os::Linux), &o).is_err());
        let mut o = Options::new(Scope::System);
        o.from_user = Some("/var/lib/ether".into());
        assert!(install_plan(&env(Os::Linux), &o).is_err());
    }

    #[test]
    fn a_move_refuses_while_a_node_runs_and_skips_the_files_of_a_running_node() {
        for os in [Os::Windows, Os::Macos, Os::Linux] {
            let e = env(os);
            let mut o = Options::new(Scope::System);
            o.from_user = Some(e.user_data.clone());
            let plan = install_plan(&e, &o).unwrap();
            assert_eq!(
                plan.steps[0],
                Step::RefuseIfRunning(e.user_data.clone()),
                "{os:?}: the check comes first"
            );
            let copy = plan
                .steps
                .iter()
                .find_map(|s| match s {
                    Step::CopyDir { from, skip, .. } if *from == e.user_data => Some(skip),
                    _ => None,
                })
                .expect("the data folder is copied");
            for f in ["local.json", "local.token", "node.lock", "work"] {
                assert!(copy.iter().any(|s| s == f), "{os:?} skips {f}");
            }
            assert!(
                plan.steps.iter().any(|s| matches!(s,
                    Step::EditConfig { edit, .. } if edit.move_folder == Some((e.user_data.clone(), layout(&e, &o).data)))),
                "{os:?}: the config paths move"
            );
            assert!(
                !plan
                    .steps
                    .iter()
                    .any(|s| matches!(s, Step::Bootstrap { .. })),
                "{os:?}: a moved node is not made again"
            );
        }
    }

    #[test]
    fn the_flags_go_into_the_config() {
        let mut o = Options::new(Scope::User);
        o.base_url = Some("https://ether.example.com/".into());
        o.http = Some("127.0.0.1:4848".into());
        let plan = install_plan(&env(Os::Linux), &o).unwrap();
        let edit = plan
            .steps
            .iter()
            .find_map(|s| match s {
                Step::EditConfig { edit, .. } => Some(edit),
                _ => None,
            })
            .unwrap();
        assert!(
            edit.set
                .contains(&("base_url".into(), json!("https://ether.example.com")))
        );
        assert!(edit.set.contains(&("http".into(), json!("127.0.0.1:4848"))));
        assert!(!edit.set.iter().any(|(k, _)| k == "msb_home"));
        assert!(!edit.set.iter().any(|(k, _)| k == "update_seed"));
    }

    #[test]
    fn the_update_flags_go_into_the_config_as_a_seed() {
        let mut o = Options::new(Scope::System);
        o.update_seed = Some(crate::update::UpdateSeed {
            source: Some(crate::update::parse_source("mirror:https://m.example/ether").unwrap()),
            policy: Some(crate::update::parse_policy("auto:02:00-04:00").unwrap()),
        });
        let plan = install_plan(&env(Os::Linux), &o).unwrap();
        let edit = plan
            .steps
            .iter()
            .find_map(|s| match s {
                Step::EditConfig { edit, .. } => Some(edit),
                _ => None,
            })
            .unwrap();
        let (_, seed) = edit.set.iter().find(|(k, _)| k == "update_seed").unwrap();
        assert_eq!(
            *seed,
            json!({
                "source": {"kind": "mirror", "url": "https://m.example/ether"},
                "policy": {"kind": "auto", "window": {"start": "02:00", "end": "04:00"}}
            })
        );
    }

    #[test]
    fn a_plan_prints_every_step() {
        let plan = install_plan(&env(Os::Linux), &Options::new(Scope::System)).unwrap();
        let text = plan.to_string();
        assert!(text.contains("useradd"));
        assert!(text.contains("write /etc/systemd/system/ether.service:"));
        assert!(text.contains(" 1. "));
    }
}
