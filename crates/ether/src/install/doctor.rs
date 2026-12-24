//! `ether doctor`: the scope, where things are, whether sandboxes can run,
//! what is missing and the exact command that fixes it.
//!
//! [`gather`] reads the computer; [`advice`] is a pure function of what it
//! found, so tests check the advice of every OS on every OS.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use super::{Env, Layout, Options, Os, SERVICE_NAME, Scope, TASK_NAME, layout, linux, macos, msb};
use crate::harness::IMAGE_REGISTRY;
use crate::reach::{self, Reach};

/// What the doctor found.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Facts {
    pub os: Option<Os>,
    pub user: String,
    /// Whether a user-scope and a system-scope install are there.
    pub user_installed: bool,
    pub system_installed: bool,
    /// The scope that the rest is about.
    pub scope: Option<Scope>,
    pub data: PathBuf,
    /// `Some(false)`: no config; `None`: it cannot be read (no access).
    pub config: Option<bool>,
    /// Why a node seems to run on the data folder.
    pub running: Option<String>,
    pub msb_home: Option<PathBuf>,
    /// The `msb` that the node uses.
    pub msb: String,
    /// The first line of `msb --version`, if it ran.
    pub msb_version: Option<String>,
    /// Whether `msb doctor` passed.
    pub msb_ready: Option<bool>,
    /// Whether microsandbox has the sandbox image.
    pub image: Option<bool>,
    /// Linux: whether this user can open /dev/kvm (user scope), or whether
    /// the `ether` user is in the group kvm (system scope).
    pub kvm: Option<bool>,
    /// Whether Docker answers.
    pub docker: Option<bool>,
    /// Where the store (the bucket) is, without a secret.
    pub store: Option<String>,
    /// The store is a folder: the data is only on this computer.
    pub store_only_here: bool,
    /// Windows system scope: whether the service restarts at once after a
    /// self-update (`Some(false)`: the settings of an older install).
    pub restart_current: Option<bool>,
    /// The public address (`base_url`).
    pub address: Option<String>,
    /// What answers there. None: no public address, or this computer has no
    /// membership to compare with.
    pub reach: Option<Reach>,
}

fn quiet(cmd: &mut Command) -> Option<std::process::Output> {
    cmd.stdin(Stdio::null()).output().ok()
}

fn ok(argv: &[&str]) -> bool {
    quiet(Command::new(argv[0]).args(&argv[1..])).is_some_and(|o| o.status.success())
}

/// Reads this computer. `scope` picks the scope to look at; by default the
/// installed system scope, else the user scope.
pub async fn gather(env: &Env, scope: Option<Scope>, data: Option<PathBuf>) -> Facts {
    let os = env.os;
    let (user_installed, system_installed) = match os {
        Os::Windows => (
            ok(&["schtasks", "/Query", "/TN", TASK_NAME]),
            ok(&["sc.exe", "query", SERVICE_NAME]),
        ),
        Os::Macos => (
            macos::agent_path(&env.home).exists(),
            macos::daemon_path().exists(),
        ),
        Os::Linux => (
            linux::user_unit_path(&env.home).exists(),
            Path::new(linux::SYSTEM_UNIT).exists(),
        ),
    };
    let scope = scope.unwrap_or(if system_installed && !user_installed {
        Scope::System
    } else {
        Scope::User
    });
    let mut opts = Options::new(scope);
    opts.data = data;
    let Layout { data, msb_home, .. } = layout(env, &opts);
    let config = match std::fs::read(data.join("config.json")) {
        Ok(raw) => serde_json::from_slice::<crate::NodeConfig>(&raw).ok(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(_) => None,
    };
    let config_state = match std::fs::metadata(data.join("config.json")) {
        Ok(_) if config.is_some() => Some(true),
        Ok(_) => None,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(false),
        Err(_) => None,
    };
    let store = config.as_ref().map(|c| c.bucket().public());
    let store_only_here = config.as_ref().is_some_and(|c| c.bucket().is_folder());
    // In a container the address comes from the environment.
    let address = config
        .as_ref()
        .and_then(|c| c.base_url.clone())
        .or_else(|| std::env::var("ETHER_BASE_URL").ok())
        .filter(|u| !u.is_empty());
    let reach = match (&address, deployment(&data)) {
        (Some(a), Some(d)) => Some(reach::check(a, &d).await),
        _ => None,
    };
    let msb_home = config
        .as_ref()
        .and_then(|c| c.msb_home.clone())
        .or(msb_home);
    let home = msb_home.as_deref();
    let msb_bin = crate::harness::msb_bin(home);
    let version = quiet(
        crate::harness::msb_command(home)
            .as_std_mut()
            .arg("--version"),
    )
    .filter(|o| o.status.success())
    .map(|o| {
        String::from_utf8_lossy(&o.stdout)
            .lines()
            .next()
            .unwrap_or_default()
            .to_string()
    });
    let (msb_ready, image) = if version.is_some() {
        match crate::harness::msb_state(home).await {
            Ok(image) => (Some(true), Some(image)),
            Err(_) => (Some(false), None),
        }
    } else {
        (None, None)
    };
    let kvm = (os == Os::Linux).then(|| match scope {
        Scope::User => std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open("/dev/kvm")
            .is_ok(),
        Scope::System => quiet(Command::new("id").args(["-nG", SERVICE_NAME])).is_some_and(|o| {
            String::from_utf8_lossy(&o.stdout)
                .split_whitespace()
                .any(|g| g == "kvm")
        }),
    });
    let restart_current = (os == Os::Windows && system_installed && scope == Scope::System)
        .then(super::windows::recovery_current)
        .flatten();
    Facts {
        os: Some(os),
        user: env.user.clone(),
        user_installed,
        system_installed,
        scope: Some(scope),
        running: crate::local::node_running(&data).await.ok().flatten(),
        data,
        config: config_state,
        msb_home,
        msb: msb_bin,
        msb_version: version,
        msb_ready,
        image,
        kvm,
        docker: Some(crate::harness::docker_state().await.is_ok()),
        store,
        store_only_here,
        restart_current,
        address,
        reach,
    }
}

/// The deployment's ID, from the membership of the node in `data`.
fn deployment(data: &Path) -> Option<String> {
    let raw = std::fs::read(data.join("member.json")).ok()?;
    let m: ether_trust::Membership = serde_json::from_slice(&raw).ok()?;
    Some(m.trust.deployment)
}

/// The advice for a service with the restart settings of an older install.
pub const OLD_RESTART: &str = "the service has the restart settings of an older install: each update waits 5 s or more before the node starts again. Run the installed program again as an admin: & \"$env:ProgramFiles\\Ether\\ether.exe\" install --scope system (in an elevated terminal; the data folder stays)";

/// The official microsandbox installer for one person (user scope).
pub fn msb_user_install(os: Os) -> String {
    let base = format!(
        "https://github.com/superradcompany/microsandbox/releases/download/v{}",
        msb::VERSION
    );
    match os {
        Os::Windows => format!(
            "$env:MSB_INSTALL_VERSION='{}'; irm {base}/install.ps1 | iex",
            msb::VERSION
        ),
        _ => format!(
            "curl -fsSL {base}/install.sh | MSB_INSTALL_VERSION={} sh",
            msb::VERSION
        ),
    }
}

/// What is missing and the command that fixes it.
pub fn advice(f: &Facts) -> Vec<String> {
    let os = f.os.unwrap_or(Os::Linux);
    let scope = f.scope.unwrap_or(Scope::User);
    let mut out = vec![];
    if !f.user_installed && !f.system_installed {
        out.push(
            "Ether is not installed to start by itself. For you only: ether install --scope user. For the whole computer (admin): ether install --scope system".into(),
        );
    }
    if f.user_installed && f.system_installed {
        out.push(
            "both scopes are installed: two nodes would start. Keep one: ether uninstall --scope user".into(),
        );
    }
    match f.config {
        Some(false) => out.push(format!(
            "no node in {}: ether install --scope {scope} makes one (or ether up for a try-out)",
            f.data.display()
        )),
        None if scope == Scope::System => out.push(format!(
            "cannot read {}: run ether doctor --scope system as an admin",
            f.data.display()
        )),
        _ => {}
    }
    let sudo = |c: &str| match os {
        Os::Windows => format!("{c} (in an elevated terminal)"),
        _ => format!("sudo {c}"),
    };
    match (f.msb_version.is_some(), f.msb_ready, f.image) {
        (false, _, _) => out.push(match scope {
            Scope::User => format!(
                "microsandbox is not installed. Install it: {}",
                msb_user_install(os)
            ),
            Scope::System => format!(
                "microsandbox is not in {}. Install it again: {}",
                f.msb_home
                    .as_deref()
                    .map(|p| p.display().to_string())
                    .unwrap_or_default(),
                sudo("ether install --scope system")
            ),
        }),
        (true, Some(false), _) => match os {
            Os::Windows => out.push(format!(
                "microsandbox cannot start VMs here. It needs Windows Hypervisor Platform. Turn it on (admin, then restart Windows): {}",
                super::windows::ENABLE_WHP
            )),
            Os::Linux => out.push("microsandbox cannot start VMs here: run msb doctor for the reason (KVM must be on in the firmware and /dev/kvm present)".into()),
            Os::Macos => out.push("microsandbox cannot start VMs here: it needs a Mac with Apple silicon; run msb doctor for the reason".into()),
        },
        (true, Some(true), Some(false)) => out.push(match (scope, &f.msb_home) {
            (Scope::System, Some(home)) => {
                let msb = &f.msb;
                match os {
                    Os::Windows => format!(
                        "the sandbox image is missing. In an elevated PowerShell: $env:MSB_HOME='{}'; & '{msb}' pull {IMAGE_REGISTRY}",
                        home.display()
                    ),
                    Os::Linux => format!(
                        "the sandbox image is missing: sudo -u ether env MSB_HOME={} {msb} pull {IMAGE_REGISTRY}",
                        home.display()
                    ),
                    Os::Macos => format!(
                        "the sandbox image is missing: sudo env MSB_HOME=\"{}\" {msb} pull {IMAGE_REGISTRY}",
                        home.display()
                    ),
                }
            }
            _ => "the sandbox image is missing: ether sandbox-image (or ether up loads it)".into(),
        }),
        _ => {}
    }
    if f.kvm == Some(false) {
        out.push(match scope {
            Scope::User => format!(
                "you cannot open /dev/kvm. An admin runs once: sudo usermod -aG kvm {} (then sign in again)",
                f.user
            ),
            Scope::System => "the ether user is not in the group kvm: sudo usermod -aG kvm ether, then sudo systemctl restart ether.service".into(),
        });
    }
    if f.restart_current == Some(false) {
        out.push(OLD_RESTART.into());
    }
    if let (Some(a), Some(r)) = (&f.address, &f.reach) {
        out.extend(r.advice(a));
        if a.starts_with("http://") && !reach::only_here(a) {
            out.push(format!(
                "the public address {a} has no TLS: others on the network can read what you send. Use an https address"
            ));
        }
    }
    if f.msb_ready != Some(true) && f.docker != Some(true) {
        out.push("no sandbox driver works: the node serves and leads, and runs no agents. Fix microsandbox (above), or start Docker as the fallback".into());
    }
    out
}

/// The doctor's report, as text.
pub fn report(f: &Facts) -> String {
    let yes = |b: bool| if b { "yes" } else { "no" };
    let opt = |b: Option<bool>| match b {
        Some(b) => yes(b).to_string(),
        None => "unknown".into(),
    };
    let mut s = String::new();
    let mut line = |k: &str, v: String| s.push_str(&format!("{k:<22}{v}\n"));
    line(
        "installed",
        format!(
            "user scope: {}, system scope: {}",
            yes(f.user_installed),
            yes(f.system_installed)
        ),
    );
    line(
        "scope shown",
        f.scope.map(|s| s.to_string()).unwrap_or_default(),
    );
    line("data folder", f.data.display().to_string());
    line(
        "config",
        match f.config {
            Some(true) => "yes".into(),
            Some(false) => "no".into(),
            None => "cannot read".into(),
        },
    );
    line(
        "node running",
        f.running.clone().unwrap_or_else(|| "no".into()),
    );
    line(
        "public address",
        match (&f.address, &f.reach) {
            (None, _) => "none: only this computer (or its network) opens Ether".into(),
            (Some(a), None) => format!("{a} (not checked: no node here)"),
            (Some(a), Some(r)) if *r == Reach::Good && reach::only_here(a) => {
                format!("{a}: works, on this computer only")
            }
            (Some(a), Some(r)) => format!("{a}: {}", r.say()),
        },
    );
    line(
        "MSB_HOME",
        f.msb_home
            .as_deref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "(msb default)".into()),
    );
    if let Some(store) = &f.store {
        line(
            "store",
            if f.store_only_here {
                format!(
                    "{store}: data only on this computer. Add cloud storage: Settings, Nodes and storage (or ether storage move <location>)"
                )
            } else {
                store.clone()
            },
        );
    }
    line("msb", f.msb.clone());
    line(
        "msb version",
        f.msb_version.clone().unwrap_or_else(|| "not found".into()),
    );
    line("msb doctor passes", opt(f.msb_ready));
    line("sandbox image", opt(f.image));
    if f.kvm.is_some() {
        line("kvm access", opt(f.kvm));
    }
    line("docker", opt(f.docker));
    if f.restart_current.is_some() {
        line(
            "restart after update",
            match f.restart_current {
                Some(true) => "at once".into(),
                _ => "after 5 s or more (old settings)".into(),
            },
        );
    }
    let fixes = advice(f);
    if fixes.is_empty() {
        s.push_str("\nNothing is missing.\n");
    } else {
        s.push_str("\nTo fix:\n");
        for a in fixes {
            s.push_str(&format!("- {a}\n"));
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ready(os: Os, scope: Scope) -> Facts {
        Facts {
            os: Some(os),
            user: "sam".into(),
            user_installed: scope == Scope::User,
            system_installed: scope == Scope::System,
            scope: Some(scope),
            data: "/var/lib/ether".into(),
            config: Some(true),
            running: None,
            msb_home: Some("/var/lib/ether/microsandbox".into()),
            msb: "/var/lib/ether/microsandbox/bin/msb".into(),
            msb_version: Some("msb 0.8.7".into()),
            msb_ready: Some(true),
            image: Some(true),
            kvm: (os == Os::Linux).then_some(true),
            docker: Some(false),
            store: Some("/var/lib/ether/referee".into()),
            store_only_here: true,
            restart_current: (os == Os::Windows && scope == Scope::System).then_some(true),
            address: None,
            reach: None,
        }
    }

    #[test]
    fn a_ready_node_needs_nothing() {
        for os in [Os::Windows, Os::Macos, Os::Linux] {
            for scope in [Scope::User, Scope::System] {
                assert_eq!(advice(&ready(os, scope)), Vec::<String>::new());
            }
        }
        assert!(report(&ready(Os::Linux, Scope::System)).contains("Nothing is missing."));
        assert!(report(&ready(Os::Linux, Scope::System)).contains("data only on this computer"));
        let mut cloud = ready(Os::Linux, Scope::System);
        cloud.store = Some("azure+https://acct.blob.core.windows.net/ether".into());
        cloud.store_only_here = false;
        assert!(!report(&cloud).contains("only on this computer"));
    }

    #[test]
    fn windows_without_the_hypervisor_platform_gets_the_command() {
        let mut f = ready(Os::Windows, Scope::System);
        f.msb_ready = Some(false);
        f.image = None;
        let a = advice(&f).join("\n");
        assert!(a.contains(
            "dism /online /enable-feature /featurename:HypervisorPlatform /all /norestart"
        ));
        assert!(a.contains("no sandbox driver works"));
    }

    #[test]
    fn linux_without_kvm_gets_the_group_command_for_its_scope() {
        let mut f = ready(Os::Linux, Scope::User);
        f.kvm = Some(false);
        assert!(advice(&f).join("\n").contains("sudo usermod -aG kvm sam"));
        let mut f = ready(Os::Linux, Scope::System);
        f.kvm = Some(false);
        assert!(advice(&f).join("\n").contains("sudo usermod -aG kvm ether"));
    }

    #[test]
    fn a_missing_msb_or_image_gets_the_install_or_pull_command() {
        let mut f = ready(Os::Macos, Scope::User);
        f.msb_version = None;
        f.msb_ready = None;
        f.image = None;
        assert!(advice(&f).join("\n").contains(
            "curl -fsSL https://github.com/superradcompany/microsandbox/releases/download/v0.8.7/install.sh | MSB_INSTALL_VERSION=0.8.7 sh"
        ));
        let mut f = ready(Os::Linux, Scope::System);
        f.image = Some(false);
        assert!(advice(&f).join("\n").contains(
            "sudo -u ether env MSB_HOME=/var/lib/ether/microsandbox /var/lib/ether/microsandbox/bin/msb pull ghcr.io/nquandt/ether-sandbox"
        ));
    }

    #[test]
    fn a_service_with_old_restart_settings_gets_the_install_command() {
        let mut f = ready(Os::Windows, Scope::System);
        assert!(report(&f).contains("restart after update  at once"));
        f.restart_current = Some(false);
        let a = advice(&f).join("\n");
        assert!(a.contains("restart settings of an older install"));
        assert!(
            a.contains("install --scope system (in an elevated terminal; the data folder stays)")
        );
        assert!(report(&f).contains("after 5 s or more (old settings)"));
        // Not known (no service, or not Windows): no advice, no line.
        f.restart_current = None;
        assert!(advice(&f).is_empty());
        assert!(!report(&f).contains("restart after update"));
    }

    #[test]
    fn a_public_address_that_does_not_work_gets_its_advice() {
        let mut f = ready(Os::Linux, Scope::System);
        assert!(report(&f).contains("public address        none"));
        f.address = Some("https://ether.example.com".into());
        assert!(report(&f).contains("not checked: no node here"));
        f.reach = Some(Reach::Good);
        assert!(advice(&f).is_empty());
        assert!(report(&f).contains("https://ether.example.com: works from this computer"));
        f.reach = Some(Reach::Other);
        assert!(advice(&f).join("\n").contains("another deployment"));
        // Plain HTTP on a network, and on this computer.
        f.reach = Some(Reach::Good);
        f.address = Some("http://ether.lan:4747".into());
        assert!(advice(&f).join("\n").contains("no TLS"));
        f.address = Some("http://localhost:4747".into());
        assert!(advice(&f).is_empty());
        assert!(report(&f).contains("on this computer only"));
    }

    #[test]
    fn two_scopes_at_once_is_a_problem() {
        let mut f = ready(Os::Windows, Scope::User);
        f.system_installed = true;
        assert!(advice(&f).join("\n").contains("both scopes are installed"));
        let mut f = ready(Os::Windows, Scope::User);
        f.user_installed = false;
        assert!(advice(&f).join("\n").contains("ether install --scope user"));
    }
}
