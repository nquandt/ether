//! macOS plans.
//!
//! - User scope: a LaunchAgent in `~/Library/LaunchAgents`, started at the
//!   person's sign-in.
//! - System scope: a LaunchDaemon in `/Library/LaunchDaemons`, started at
//!   boot and kept alive. It runs as root for now (no dedicated account
//!   yet). Program in `/usr/local/lib/ether`, data in
//!   `/Library/Application Support/ether` (mode 0700, owned by root).

use std::path::{Path, PathBuf};

use super::{
    Env, LAUNCHD_LABEL, Layout, Options, Os, Plan, Scope, Step, cmd, data_steps, msb_source,
    program_steps,
};
use crate::harness::IMAGE_REGISTRY;

fn xml(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

pub fn agent_path(home: &Path) -> PathBuf {
    Os::Macos.join(home, &format!("Library/LaunchAgents/{LAUNCHD_LABEL}.plist"))
}

pub fn daemon_path() -> PathBuf {
    PathBuf::from(format!("/Library/LaunchDaemons/{LAUNCHD_LABEL}.plist"))
}

/// The property list of the LaunchAgent or the LaunchDaemon.
pub fn plist(layout: &Layout) -> String {
    let args = [
        &*layout.exe.to_string_lossy(),
        "--data",
        &layout.data.to_string_lossy(),
        "run",
        "--supervisor",
        "launchd",
    ]
    .iter()
    .map(|a| format!("    <string>{}</string>\n", xml(a)))
    .collect::<String>();
    let log = xml(&Os::Macos.join(&layout.data, "ether.log").to_string_lossy());
    let keep_alive = match layout.scope {
        // A person who stops the node with Ctrl+C or `ether` exiting 0 keeps it stopped.
        Scope::User => "<dict>\n    <key>SuccessfulExit</key>\n    <false/>\n  </dict>",
        Scope::System => "<true/>",
    };
    // `ThrottleInterval` is only the back-off of a crash loop: launchd waits
    // that long only for a job that ended within it after its start. A
    // self-update does not exit at all: the process replaces itself with
    // the new program (`exec`, same process ID), so launchd sees no restart.
    //
    // Above the node's own stop bound, so a stop ends by itself first
    // (launchd's default is 20 s).
    let exit_timeout = crate::node::SERVICE_STOP_TIMEOUT.as_secs();
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>{LAUNCHD_LABEL}</string>
  <key>ProgramArguments</key>
  <array>
{args}  </array>
  <key>EnvironmentVariables</key>
  <dict>
    <key>PATH</key>
    <string>/usr/local/bin:/opt/homebrew/bin:/usr/bin:/bin:/usr/sbin:/sbin</string>
  </dict>
  <key>RunAtLoad</key>
  <true/>
  <key>KeepAlive</key>
  {keep_alive}
  <key>ThrottleInterval</key>
  <integer>5</integer>
  <key>ExitTimeOut</key>
  <integer>{exit_timeout}</integer>
  <key>StandardOutPath</key>
  <string>{log}</string>
  <key>StandardErrorPath</key>
  <string>{log}</string>
</dict>
</plist>
"#
    )
}

pub fn install(env: &Env, opts: &Options, layout: &Layout) -> Result<Plan, String> {
    let mut plan = Plan::default();
    match layout.scope {
        Scope::User => {
            let uid = env.uid.ok_or("the user ID is not known")?;
            let domain = format!("gui/{uid}");
            plan.push(Step::Mkdir(layout.data.clone()));
            plan.run(cmd(&["chmod", "700", &layout.data.to_string_lossy()]));
            data_steps(&mut plan, opts, layout);
            let path = agent_path(&env.home);
            plan.push(Step::Write {
                path: path.clone(),
                text: plist(layout),
                utf16: false,
            });
            plan.run(
                cmd(&["launchctl", "bootout", &format!("{domain}/{LAUNCHD_LABEL}")]).may_fail(),
            );
            plan.run(cmd(&[
                "launchctl",
                "bootstrap",
                &domain,
                &path.to_string_lossy(),
            ]));
        }
        Scope::System => {
            if let Some(src) = &opts.from_user {
                plan.push(Step::RefuseIfRunning(src.clone()));
            }
            let source = msb_source(env, opts)?;
            let msb_home = layout.msb_home.clone().expect("system scope");
            let data = layout.data.to_string_lossy().into_owned();
            plan.run(cmd(&["launchctl", "bootout", &format!("system/{LAUNCHD_LABEL}")]).may_fail());
            program_steps(&mut plan, env, layout);
            plan.run(cmd(&[
                "ln",
                "-sf",
                &layout.exe.to_string_lossy(),
                "/usr/local/bin/ether",
            ]));
            plan.push(Step::Mkdir(layout.data.clone()));
            plan.run(cmd(&["chmod", "700", &data]));
            data_steps(&mut plan, opts, layout);
            plan.push(Step::InstallMsb {
                source,
                home: msb_home.clone(),
            });
            let msb = Os::Macos.join(&msb_home, "bin/msb");
            plan.run(
                cmd(&[&*msb.to_string_lossy(), "pull", IMAGE_REGISTRY])
                    .env("MSB_HOME", msb_home.to_string_lossy())
                    .may_fail(),
            );
            plan.run(cmd(&["chown", "-R", "root:wheel", &data]));
            plan.run(cmd(&["chmod", "700", &data]));
            let path = daemon_path();
            plan.push(Step::Write {
                path: path.clone(),
                text: plist(layout),
                utf16: false,
            });
            plan.run(cmd(&["chown", "root:wheel", &path.to_string_lossy()]));
            plan.run(cmd(&["chmod", "644", &path.to_string_lossy()]));
            plan.run(cmd(&[
                "launchctl",
                "bootstrap",
                "system",
                &path.to_string_lossy(),
            ]));
            plan.run(cmd(&[
                "launchctl",
                "enable",
                &format!("system/{LAUNCHD_LABEL}"),
            ]));
            plan.note("the LaunchDaemon runs as root; a dedicated account comes later");
            if opts.from_user.is_some() {
                plan.note(
                    "the user-scope node must not start again: run `ether uninstall --scope user` as that person",
                );
            } else {
                plan.note(format!(
                    "a claim link for a new deployment: sudo ether --data \"{data}\" claim"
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
            let uid = env.uid.unwrap_or_default();
            plan.run(
                cmd(&[
                    "launchctl",
                    "bootout",
                    &format!("gui/{uid}/{LAUNCHD_LABEL}"),
                ])
                .may_fail(),
            );
            plan.push(Step::Delete(agent_path(&env.home)));
        }
        Scope::System => {
            plan.run(cmd(&["launchctl", "bootout", &format!("system/{LAUNCHD_LABEL}")]).may_fail());
            plan.push(Step::Delete(daemon_path()));
            plan.push(Step::Delete("/usr/local/bin/ether".into()));
            plan.push(Step::Delete(layout.program.clone()));
        }
    }
    if opts.purge {
        plan.push(Step::Delete(layout.data.clone()));
    } else {
        plan.note(format!("the data folder stays: {}", layout.data.display()));
    }
    plan
}

#[cfg(test)]
mod tests {
    use super::super::tests::env;
    use super::super::{install_plan, uninstall_plan};
    use super::*;

    #[test]
    fn the_launch_daemon_starts_at_boot_and_stays_alive() {
        let e = env(Os::Macos);
        let plan = install_plan(&e, &Options::new(Scope::System)).unwrap();
        let p = plan
            .file(Path::new("/Library/LaunchDaemons/ether.node.plist"))
            .unwrap();
        assert!(p.contains("<string>/usr/local/lib/ether/ether</string>"));
        assert!(p.contains("<string>--supervisor</string>\n    <string>launchd</string>"));
        assert!(p.contains("<string>/Library/Application Support/ether</string>"));
        assert!(p.contains("<key>KeepAlive</key>\n  <true/>"));
        assert!(p.contains("<key>RunAtLoad</key>\n  <true/>"));
        assert!(p.contains("<key>ExitTimeOut</key>\n  <integer>30</integer>"));
        assert!(p.contains("<key>ThrottleInterval</key>\n  <integer>5</integer>"));
        let cmds = plan.commands();
        assert!(cmds.contains(
            &"launchctl bootstrap system /Library/LaunchDaemons/ether.node.plist".to_string()
        ));
        assert!(
            cmds.contains(
                &"chown -R root:wheel \"/Library/Application Support/ether\"".to_string()
            )
        );
        assert!(plan.steps.iter().any(|s| matches!(s,
            Step::InstallMsb { home, .. } if *home == Path::new("/Library/Application Support/ether/microsandbox"))));
    }

    #[test]
    fn the_launch_agent_runs_the_node_and_escapes_xml() {
        let mut e = env(Os::Macos);
        let mut o = Options::new(Scope::User);
        o.data = Some("/Users/sam/a&b".into());
        e.exe = "/Users/sam/bin/ether".into();
        let plan = install_plan(&e, &o).unwrap();
        let p = plan
            .file(Path::new(
                "/Users/sam/Library/LaunchAgents/ether.node.plist",
            ))
            .unwrap();
        assert!(p.contains("<string>/Users/sam/bin/ether</string>"));
        assert!(p.contains("<string>/Users/sam/a&amp;b</string>"));
        assert!(p.contains("<key>SuccessfulExit</key>"));
        assert!(
            plan.commands().contains(
                &"launchctl bootstrap gui/501 /Users/sam/Library/LaunchAgents/ether.node.plist"
                    .to_string()
            )
        );
        let un = uninstall_plan(&e, &o);
        assert_eq!(un.commands()[0], "launchctl bootout gui/501/ether.node");
        assert!(un.steps.contains(&Step::Delete(
            "/Users/sam/Library/LaunchAgents/ether.node.plist".into()
        )));
    }
}
