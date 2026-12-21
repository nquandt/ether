//! Linux plans.
//!
//! - User scope: a systemd user unit. It runs while the person has a
//!   session; `loginctl enable-linger` (admin, once) keeps it running
//!   without one.
//! - System scope: a systemd system unit with `Restart=always`, run by the
//!   system user `ether`. Program in `/opt/ether`, data in `/var/lib/ether`
//!   (mode 0700, owned by `ether`).

use std::path::{Path, PathBuf};

use super::{
    Env, Layout, Options, Plan, SERVICE_NAME, Scope, Step, cmd, data_steps, msb_source,
    program_steps,
};
use crate::harness::IMAGE_REGISTRY;

/// Quotes one argument for a systemd `ExecStart=` line.
pub fn systemd_quote(arg: &str) -> String {
    let inner = arg
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('%', "%%");
    format!("\"{inner}\"")
}

pub fn user_unit_path(home: &Path) -> PathBuf {
    super::Os::Linux.join(home, ".config/systemd/user/ether.service")
}

pub const SYSTEM_UNIT: &str = "/etc/systemd/system/ether.service";

/// The unit file of a scope.
pub fn unit(layout: &Layout) -> String {
    let exec = [
        &*layout.exe.to_string_lossy(),
        "--data",
        &layout.data.to_string_lossy(),
        "run",
        "--supervisor",
        "systemd",
    ]
    .iter()
    .map(|a| systemd_quote(a))
    .collect::<Vec<_>>()
    .join(" ");
    // Above the node's own stop bound, so a stop ends by itself first.
    let stop_timeout = crate::node::SERVICE_STOP_TIMEOUT.as_secs();
    // `RestartSec=5` is only the back-off of a crash loop. A self-update
    // does not exit: the process replaces itself with the new program
    // (`exec`, same process ID), so systemd sees no restart and the update
    // waits for no delay. Not `RestartSteps=`: systemd counts its restarts
    // until a manual start, so each update would wait longer than the one
    // before.
    let (account, restart, wanted) = match layout.scope {
        Scope::User => ("", "on-failure", "default.target"),
        Scope::System => (
            "User=ether\nGroup=ether\nUMask=0077\n",
            "always",
            "multi-user.target",
        ),
    };
    format!(
        "[Unit]
Description=Ether node
Wants=network-online.target
After=network-online.target

[Service]
{account}ExecStart={exec}
Restart={restart}
RestartSec=5
KillSignal=SIGTERM
TimeoutStopSec={stop_timeout}

[Install]
WantedBy={wanted}
"
    )
}

pub fn install(env: &Env, opts: &Options, layout: &Layout) -> Result<Plan, String> {
    let mut plan = Plan::default();
    match layout.scope {
        Scope::User => {
            plan.push(Step::Mkdir(layout.data.clone()));
            plan.run(cmd(&["chmod", "700", &layout.data.to_string_lossy()]));
            data_steps(&mut plan, opts, layout);
            plan.push(Step::Write {
                path: user_unit_path(&env.home),
                text: unit(layout),
                utf16: false,
            });
            plan.run(cmd(&["systemctl", "--user", "daemon-reload"]));
            plan.run(cmd(&["systemctl", "--user", "enable", "ether.service"]));
            plan.run(cmd(&["systemctl", "--user", "restart", "ether.service"]));
            plan.note(format!(
                "the node runs while you have a session; to keep it running without one, an admin runs once: sudo loginctl enable-linger {}",
                env.user
            ));
            plan.note(format!(
                "microsandbox needs /dev/kvm: if `ether doctor` says you cannot open it, an admin runs once: sudo usermod -aG kvm {} (then sign in again)",
                env.user
            ));
        }
        Scope::System => {
            if let Some(src) = &opts.from_user {
                plan.push(Step::RefuseIfRunning(src.clone()));
            }
            let source = msb_source(env, opts)?;
            let msb_home = layout.msb_home.clone().expect("system scope");
            let data = layout.data.to_string_lossy().into_owned();
            plan.run(
                cmd(&[
                    "useradd",
                    "--system",
                    "--user-group",
                    "--home-dir",
                    &data,
                    "--no-create-home",
                    "--shell",
                    "/usr/sbin/nologin",
                    SERVICE_NAME,
                ])
                .unless(&["id", "-u", SERVICE_NAME]),
            );
            // microsandbox opens /dev/kvm, which belongs to the group kvm.
            plan.run(
                cmd(&["usermod", "-aG", "kvm", SERVICE_NAME]).only_if(&["getent", "group", "kvm"]),
            );
            plan.run(
                cmd(&["systemctl", "stop", "ether.service"])
                    .only_if(&["test", "-f", SYSTEM_UNIT])
                    .may_fail(),
            );
            program_steps(&mut plan, env, layout);
            plan.run(cmd(&[
                "ln",
                "-sf",
                &layout.exe.to_string_lossy(),
                "/usr/local/bin/ether",
            ]));
            plan.run(cmd(&[
                "install", "-d", "-m", "700", "-o", "ether", "-g", "ether", &data,
            ]));
            data_steps(&mut plan, opts, layout);
            plan.push(Step::InstallMsb {
                source,
                home: msb_home.clone(),
            });
            let msb = env.os.join(&msb_home, "bin/msb");
            plan.run(
                cmd(&[&*msb.to_string_lossy(), "pull", IMAGE_REGISTRY])
                    .env("MSB_HOME", msb_home.to_string_lossy())
                    .may_fail(),
            );
            plan.run(cmd(&["chown", "-R", "ether:ether", &data]));
            plan.run(cmd(&["chmod", "700", &data]));
            // Self-update replaces the program and web/ in its folder.
            plan.run(cmd(&[
                "chown",
                "-R",
                "ether:ether",
                &layout.program.to_string_lossy(),
            ]));
            plan.push(Step::Write {
                path: SYSTEM_UNIT.into(),
                text: unit(layout),
                utf16: false,
            });
            plan.run(cmd(&["systemctl", "daemon-reload"]));
            plan.run(cmd(&["systemctl", "enable", "ether.service"]));
            plan.run(cmd(&["systemctl", "restart", "ether.service"]));
            plan.note(
                "Docker is the fallback where microsandbox does not run. To let the node use it, run: sudo usermod -aG docker ether (the docker group is as strong as root)",
            );
            if opts.from_user.is_some() {
                plan.note(
                    "the user-scope node must not start again: run `ether uninstall --scope user` as that person",
                );
            } else {
                plan.note(format!(
                    "a claim link for a new deployment: sudo -u ether ether --data {data} claim"
                ));
            }
        }
    }
    Ok(plan)
}

pub fn uninstall(env: &Env, opts: &Options, layout: &Layout) -> Plan {
    let mut plan = Plan::default();
    match layout.scope {
        Scope::User => {
            plan.run(cmd(&["systemctl", "--user", "disable", "--now", "ether.service"]).may_fail());
            plan.push(Step::Delete(user_unit_path(&env.home)));
            plan.run(cmd(&["systemctl", "--user", "daemon-reload"]));
        }
        Scope::System => {
            plan.run(cmd(&["systemctl", "disable", "--now", "ether.service"]).may_fail());
            plan.push(Step::Delete(SYSTEM_UNIT.into()));
            plan.run(cmd(&["systemctl", "daemon-reload"]));
            plan.push(Step::Delete("/usr/local/bin/ether".into()));
            plan.push(Step::Delete(layout.program.clone()));
        }
    }
    if opts.purge {
        plan.push(Step::Delete(layout.data.clone()));
        if layout.scope == Scope::System {
            plan.run(cmd(&["userdel", SERVICE_NAME]).only_if(&["id", "-u", SERVICE_NAME]));
        }
    } else {
        plan.note(format!("the data folder stays: {}", layout.data.display()));
    }
    plan
}

#[cfg(test)]
mod tests {
    use super::super::tests::env;
    use super::super::{Os, install_plan, uninstall_plan};
    use super::*;

    #[test]
    fn the_system_unit_runs_as_ether_and_always_restarts() {
        let e = env(Os::Linux);
        let plan = install_plan(&e, &Options::new(Scope::System)).unwrap();
        let unit = plan.file(Path::new(SYSTEM_UNIT)).unwrap();
        assert!(unit.contains("User=ether\nGroup=ether\n"));
        assert!(unit.contains("Restart=always"));
        // The back-off of a crash loop; a self-update replaces the process
        // in place and does not wait for it.
        assert!(unit.contains("RestartSec=5\n"));
        assert!(!unit.contains("RestartSteps"));
        assert!(unit.contains("TimeoutStopSec=30\n"));
        assert!(unit.contains("WantedBy=multi-user.target"));
        assert!(unit.contains(r#"ExecStart="/opt/ether/ether" "--data" "/var/lib/ether" "run" "--supervisor" "systemd""#));
        let cmds = plan.commands();
        assert!(cmds.contains(
            &"useradd --system --user-group --home-dir /var/lib/ether --no-create-home --shell /usr/sbin/nologin ether"
                .to_string()
        ));
        assert!(cmds.contains(&"usermod -aG kvm ether".to_string()));
        assert!(cmds.contains(&"install -d -m 700 -o ether -g ether /var/lib/ether".to_string()));
        assert!(cmds.contains(&"chown -R ether:ether /var/lib/ether".to_string()));
        // The service account may replace its own program (self-update).
        assert!(cmds.contains(&"chown -R ether:ether /opt/ether".to_string()));
        assert_eq!(cmds.last().unwrap(), "systemctl restart ether.service");
        // Docker is only printed: the docker group is root-equivalent.
        assert!(!cmds.iter().any(|c| c.contains("docker")));
        assert!(
            plan.notes()
                .iter()
                .any(|n| n.contains("usermod -aG docker ether"))
        );
        // msb is installed and pulled into the machine data folder.
        assert!(plan.steps.iter().any(|s| matches!(s,
            Step::InstallMsb { home, .. } if *home == Path::new("/var/lib/ether/microsandbox"))));
    }

    #[test]
    fn the_chown_comes_after_everything_written_as_root() {
        let e = env(Os::Linux);
        let mut o = Options::new(Scope::System);
        o.from_user = Some(e.user_data.clone());
        let plan = install_plan(&e, &o).unwrap();
        let pos = |f: &dyn Fn(&Step) -> bool| plan.steps.iter().position(f).unwrap();
        let chown = pos(&|s| matches!(s, Step::Run(c) if c.argv[0] == "chown"));
        let copy = pos(&|s| matches!(s, Step::CopyDir { from, .. } if *from == e.user_data));
        let msb = pos(&|s| matches!(s, Step::InstallMsb { .. }));
        let start = pos(
            &|s| matches!(s, Step::Run(c) if c.argv.last().is_some_and(|a| a == "ether.service") && c.argv[1] == "restart"),
        );
        assert!(copy < chown && msb < chown && chown < start);
    }

    #[test]
    fn the_user_unit_tells_about_linger_and_kvm() {
        let e = env(Os::Linux);
        let plan = install_plan(&e, &Options::new(Scope::User)).unwrap();
        let unit = plan
            .file(Path::new("/home/sam/.config/systemd/user/ether.service"))
            .unwrap();
        assert!(unit.contains(
            r#"ExecStart="/home/sam/ether/ether" "--data" "/home/sam/.local/share/ether" "run" "--supervisor" "systemd""#
        ));
        assert!(unit.contains("Restart=on-failure"));
        assert!(!unit.contains("User="));
        assert!(
            plan.notes()
                .iter()
                .any(|n| n.contains("loginctl enable-linger sam"))
        );
        assert!(
            plan.notes()
                .iter()
                .any(|n| n.contains("usermod -aG kvm sam"))
        );
        assert!(!plan.commands().iter().any(|c| c.starts_with("useradd")));
        assert_eq!(systemd_quote("50%\"x\\"), "\"50%%\\\"x\\\\\"");
    }

    #[test]
    fn uninstall_keeps_the_user_and_the_data_unless_purged() {
        let e = env(Os::Linux);
        let plan = uninstall_plan(&e, &Options::new(Scope::System));
        assert!(plan.steps.contains(&Step::Delete(SYSTEM_UNIT.into())));
        assert!(!plan.commands().iter().any(|c| c.starts_with("userdel")));
        let mut o = Options::new(Scope::System);
        o.purge = true;
        let plan = uninstall_plan(&e, &o);
        assert!(plan.steps.contains(&Step::Delete("/var/lib/ether".into())));
        assert!(plan.commands().contains(&"userdel ether".to_string()));
    }
}
