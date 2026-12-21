//! Windows plans.
//!
//! - User scope: a scheduled task of the person, at their sign-in, hidden
//!   (`conhost.exe --headless`), output to `ether.log` in the data folder.
//! - System scope (the supervisor layout): the Windows service `ether`
//!   runs `ether-supervisor.exe` as LocalSystem, automatic (delayed) start,
//!   restart on failure. The app runs in one of two demand-start slot
//!   services, `ether-app-a` and `ether-app-b`, as their virtual accounts
//!   (`NT SERVICE\ether-app-a`, `-b`); only the supervisor starts them.
//!   Program in `%ProgramFiles%\Ether` (versions under `versions\`; the app
//!   accounts may read and run it, not write it), data in
//!   `%ProgramData%\ether` (only the app accounts, SYSTEM and the
//!   Administrators), the supervisor's own folder in
//!   `%ProgramData%\ether-supervisor` (SYSTEM and the Administrators).
//!   `--account system` runs the app slots as LocalSystem (the fallback if
//!   microsandbox does not run under a virtual account).

use std::path::Path;

use super::{
    Account, Env, Layout, Options, Plan, SERVICE_NAME, Scope, Step, TASK_NAME, cmd, data_steps,
    msb_source, supervised_program_steps, supervisor_path,
};
use crate::harness::IMAGE_REGISTRY;

/// The well-known SIDs, so the commands work in every language of Windows.
const ADMINS_SID: &str = "*S-1-5-32-544";
const SYSTEM_SID: &str = "*S-1-5-18";

/// The app slots of the supervisor: demand-start services whose virtual
/// accounts the app runs as. The same names as in `ether-supervisor`.
pub const SLOTS: [&str; 2] = ["ether-app-a", "ether-app-b"];

/// The account of an app slot.
pub fn slot_account(slot: &str, account: Account) -> String {
    match account {
        Account::Virtual => format!("NT SERVICE\\{slot}"),
        Account::System => "LocalSystem".into(),
    }
}

/// The command to enable Windows Hypervisor Platform (admin; may need a
/// restart).
pub const ENABLE_WHP: &str =
    "dism /online /enable-feature /featurename:HypervisorPlatform /all /norestart";

pub fn account_name(account: Account) -> String {
    match account {
        Account::Virtual => format!("NT SERVICE\\{SERVICE_NAME}"),
        Account::System => "LocalSystem".into(),
    }
}

fn q(p: &Path) -> String {
    format!("\"{}\"", p.display())
}

/// The command line of the service: the supervisor.
pub fn service_command(env: &Env, layout: &Layout) -> String {
    format!(
        "{} --service --scope system --data {} --program {} --state {}",
        q(&supervisor_path(env, layout)),
        q(&layout.data),
        q(&layout.program),
        q(&layout.state)
    )
}

/// The command line that an app slot is created with. The supervisor sets
/// the real one (the version it starts) before each start.
pub fn slot_command(env: &Env, layout: &Layout, slot: &str) -> String {
    format!(
        "{} --data {} run --service --service-name {slot} --supervisor ether",
        q(&env.os.join(
            &layout.program,
            &format!("versions/{}/ether.exe", env.version)
        )),
        q(&layout.data)
    )
}

fn xml(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// The scheduled task of the user scope, in Task Scheduler XML.
pub fn task_xml(env: &Env, layout: &Layout) -> String {
    let log = env.os.join(&layout.data, "ether.log");
    let args = format!(
        "--headless cmd.exe /c \"{} --data {} run --supervisor task >> {} 2>&1\"",
        q(&layout.exe),
        q(&layout.data),
        q(&log)
    );
    let user = xml(&env.user);
    format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.3" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo>
    <Description>The Ether node (user scope)</Description>
  </RegistrationInfo>
  <Principals>
    <Principal id="Author">
      <UserId>{user}</UserId>
      <LogonType>InteractiveToken</LogonType>
      <RunLevel>LeastPrivilege</RunLevel>
    </Principal>
  </Principals>
  <Triggers>
    <LogonTrigger>
      <Enabled>true</Enabled>
      <UserId>{user}</UserId>
    </LogonTrigger>
  </Triggers>
  <Settings>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <Hidden>true</Hidden>
    <RestartOnFailure>
      <Interval>PT1M</Interval>
      <Count>999</Count>
    </RestartOnFailure>
  </Settings>
  <Actions Context="Author">
    <Exec>
      <Command>conhost.exe</Command>
      <Arguments>{args}</Arguments>
      <WorkingDirectory>{data}</WorkingDirectory>
    </Exec>
  </Actions>
</Task>
"#,
        args = xml(&args),
        data = xml(&layout.data.to_string_lossy()),
    )
}

/// The recovery of the service: the count of failures goes back to zero
/// after this many seconds without one.
pub const RECOVERY_RESET_SECS: u64 = 600;
/// The recovery actions: restart at once, then after 10 s, then each 60 s.
pub const RECOVERY_ACTIONS: &str = "restart/0/restart/10000/restart/60000";

/// Whether the recovery of an installed service is the one that
/// [`service_commands`] sets, from its reset period (`None`: never) and the
/// delay of its first action. Installs of 0.1.4 and older restart after 5 s and
/// kept the count for a day; only `ether install` (admin) changes them, as
/// the service account may read its settings but not change them.
pub fn recovery_is_current(reset_secs: Option<u64>, first_delay_ms: Option<u64>) -> bool {
    reset_secs.is_some_and(|r| r <= RECOVERY_RESET_SECS) && first_delay_ms == Some(0)
}

/// Reads the recovery of the installed service: `None` if there is no
/// service or it cannot be read. Any user may read it, the service account
/// too.
#[cfg(windows)]
pub fn recovery_current() -> Option<bool> {
    use windows_service::service::{ServiceAccess, ServiceFailureResetPeriod};
    use windows_service::service_manager::{ServiceManager, ServiceManagerAccess};
    let scm = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT).ok()?;
    let service = scm
        .open_service(SERVICE_NAME, ServiceAccess::QUERY_CONFIG)
        .ok()?;
    let actions = service.get_failure_actions().ok()?;
    let reset = match actions.reset_period {
        ServiceFailureResetPeriod::Never => None,
        ServiceFailureResetPeriod::After(d) => Some(d.as_secs()),
    };
    let first = actions
        .actions
        .and_then(|a| a.first().map(|a| a.delay.as_millis() as u64));
    Some(recovery_is_current(reset, first))
}

/// Off Windows there is no service to read.
#[cfg(not(windows))]
pub fn recovery_current() -> Option<bool> {
    None
}

/// The `sc.exe` commands that create and configure the service. The
/// supervisor runs as LocalSystem: it configures and starts the app slots
/// (a right as strong as an admin's anyway, see docs/decisions.md).
pub fn service_commands(env: &Env, layout: &Layout) -> Vec<super::Cmd> {
    let bin = service_command(env, layout);
    let obj = account_name(Account::System);
    let settings = [
        "binPath=",
        &bin,
        "start=",
        "delayed-auto",
        "obj=",
        &obj,
        "DisplayName=",
        "Ether node",
    ];
    let mut create = vec!["sc.exe", "create", SERVICE_NAME];
    create.extend(settings);
    let mut config = vec!["sc.exe", "config", SERVICE_NAME];
    config.extend(settings);
    vec![
        cmd(&create).unless(&["sc.exe", "query", SERVICE_NAME]),
        cmd(&config),
        cmd(&["sc.exe", "description", SERVICE_NAME, "The Ether node"]),
        // A self-update ends the process with an error code and the SCM
        // restarts it: Windows has no "restart now" for a service, and a
        // service cannot start itself again. So the first restart has no
        // delay (0.1.4 and older: 5 s), and a planned update is away only for
        // its stop and start. A crash loop still backs off: 10 s, then each
        // 60 s. The count goes back to zero after 10 minutes without a
        // failure (before: a day), so each update gets the first action
        // again, not the 10 s or 60 s left over from the last one.
        cmd(&[
            "sc.exe",
            "failure",
            SERVICE_NAME,
            "reset=",
            &RECOVERY_RESET_SECS.to_string(),
            "actions=",
            RECOVERY_ACTIONS,
        ]),
        // Also restart when the node stops with an error, not only on a crash.
        cmd(&["sc.exe", "failureflag", SERVICE_NAME, "1"]),
        // The single-process layout gave the service its own SID; the
        // supervisor runs as LocalSystem and needs none.
        cmd(&["sc.exe", "sidtype", SERVICE_NAME, "none"]),
    ]
}

/// The `sc.exe` commands that create and configure the two app slots:
/// demand start, their own virtual accounts, no recovery (the supervisor
/// restarts the app).
pub fn slot_commands(env: &Env, layout: &Layout, account: Account) -> Vec<super::Cmd> {
    let mut cmds = vec![];
    for slot in SLOTS {
        let bin = slot_command(env, layout, slot);
        let obj = slot_account(slot, account);
        let display = format!("Ether app ({slot})");
        let settings = [
            "binPath=",
            &bin,
            "start=",
            "demand",
            "obj=",
            &obj,
            "DisplayName=",
            &display,
        ];
        let mut create = vec!["sc.exe", "create", slot];
        create.extend(settings);
        let mut config = vec!["sc.exe", "config", slot];
        config.extend(settings);
        cmds.push(cmd(&create).unless(&["sc.exe", "query", slot]));
        cmds.push(cmd(&config));
        cmds.push(cmd(&[
            "sc.exe",
            "description",
            slot,
            "The Ether app; the ether service starts it",
        ]));
        if account == Account::Virtual {
            cmds.push(cmd(&["sc.exe", "sidtype", slot, "unrestricted"]));
        }
    }
    cmds
}

/// The access list of the data folder: no inherited entries; full control
/// for the Administrators and SYSTEM, change for the app slots' accounts.
pub fn data_acl(layout: &Layout, account: Account) -> super::Cmd {
    let data = layout.data.to_string_lossy().into_owned();
    let mut argv = vec![
        "icacls".to_string(),
        data,
        "/inheritance:r".into(),
        "/grant:r".into(),
        format!("{ADMINS_SID}:(OI)(CI)F"),
        format!("{SYSTEM_SID}:(OI)(CI)F"),
    ];
    if account == Account::Virtual {
        for slot in SLOTS {
            argv.push(format!("{}:(OI)(CI)M", slot_account(slot, account)));
        }
    }
    cmd(&argv)
}

/// The access list of the supervisor's own folder: SYSTEM and the
/// Administrators only.
pub fn state_acl(layout: &Layout) -> super::Cmd {
    cmd(&[
        "icacls".to_string(),
        layout.state.to_string_lossy().into_owned(),
        "/inheritance:r".into(),
        "/grant:r".into(),
        format!("{ADMINS_SID}:(OI)(CI)F"),
        format!("{SYSTEM_SID}:(OI)(CI)F"),
    ])
}

pub fn install(env: &Env, opts: &Options, layout: &Layout) -> Result<Plan, String> {
    let mut plan = Plan::default();
    match layout.scope {
        Scope::User => {
            plan.push(Step::Mkdir(layout.data.clone()));
            data_steps(&mut plan, opts, layout);
            let file = env.os.join(&layout.data, "ether-task.xml");
            plan.push(Step::Write {
                path: file.clone(),
                text: task_xml(env, layout),
                utf16: true,
            });
            plan.run(
                cmd(&["schtasks", "/End", "/TN", TASK_NAME])
                    .only_if(&["schtasks", "/Query", "/TN", TASK_NAME])
                    .may_fail(),
            );
            plan.run(cmd(&[
                "schtasks",
                "/Create",
                "/TN",
                TASK_NAME,
                "/XML",
                &file.to_string_lossy(),
                "/F",
            ]));
            plan.run(cmd(&["schtasks", "/Run", "/TN", TASK_NAME]));
            plan.note(format!(
                "the node starts at your sign-in and writes to {}",
                env.os.join(&layout.data, "ether.log").display()
            ));
        }
        Scope::System => {
            if let Some(src) = &opts.from_user {
                plan.push(Step::RefuseIfRunning(src.clone()));
            }
            let source = msb_source(env, opts)?;
            let msb_home = layout.msb_home.clone().expect("system scope");
            // A running service holds its program open; `net stop` waits
            // until it has stopped. In the supervisor layout the supervisor
            // stops the app first. A slot left running (its supervisor
            // crashed) is stopped too.
            plan.run(
                cmd(&["net", "stop", SERVICE_NAME])
                    .only_if(&["sc.exe", "query", SERVICE_NAME])
                    .may_fail(),
            );
            for slot in SLOTS {
                plan.run(
                    cmd(&["net", "stop", slot])
                        .only_if(&["sc.exe", "query", slot])
                        .may_fail(),
                );
            }
            plan.push(Step::Mkdir(layout.program.clone()));
            supervised_program_steps(&mut plan, env, layout)?;
            plan.push(Step::Mkdir(layout.data.clone()));
            plan.push(Step::Mkdir(layout.state.clone()));
            plan.run(state_acl(layout));
            for c in service_commands(env, layout) {
                plan.run(c);
            }
            for c in slot_commands(env, layout, opts.account) {
                plan.run(c);
            }
            // The slots exist now, so their accounts can be named. New
            // files in the data folder inherit this list.
            plan.run(data_acl(layout, opts.account));
            // The account of the single-process layout loses its rights:
            // on the data folder, and Modify on the program folder (the
            // app may no longer write its program).
            let old = account_name(Account::Virtual);
            for dir in [&layout.data, &layout.program] {
                plan.run(
                    cmd(&[
                        "icacls".to_string(),
                        dir.to_string_lossy().into_owned(),
                        "/remove:g".into(),
                        old.clone(),
                    ])
                    .may_fail(),
                );
            }
            if opts.account == Account::Virtual {
                for slot in SLOTS {
                    plan.run(cmd(&[
                        "icacls".to_string(),
                        layout.program.to_string_lossy().into_owned(),
                        "/grant".into(),
                        format!("{}:(OI)(CI)RX", slot_account(slot, opts.account)),
                    ]));
                }
            }
            data_steps(&mut plan, opts, layout);
            plan.push(Step::InstallMsb {
                source,
                home: msb_home.clone(),
            });
            let msb = env.os.join(&msb_home, "bin/msb.exe");
            plan.run(
                cmd(&[&*msb.to_string_lossy(), "pull", IMAGE_REGISTRY])
                    .env("MSB_HOME", msb_home.to_string_lossy())
                    .may_fail(),
            );
            // Copied files keep no access entries of their own: all inherit
            // the list of their folder.
            for dir in [&layout.data, &layout.program] {
                plan.run(cmd(&[
                    "icacls".to_string(),
                    env.os.join(dir, "*").to_string_lossy().into_owned(),
                    "/reset".into(),
                    "/T".into(),
                    "/C".into(),
                    "/Q".into(),
                ]));
            }
            plan.run(cmd(&["sc.exe", "start", SERVICE_NAME]));
            plan.note(format!(
                "microsandbox needs Windows Hypervisor Platform; `ether doctor` checks it. To turn it on (admin, then maybe a restart): {ENABLE_WHP}"
            ));
            plan.note(format!(
                "the service runs the supervisor ({}); it starts the app in {} or {} and logs to {}",
                supervisor_path(env, layout).display(),
                SLOTS[0],
                SLOTS[1],
                env.os.join(&layout.state, "logs").display()
            ));
            if opts.account == Account::Virtual {
                plan.note(
                    "the app runs as NT SERVICE\\ether-app-a or -b. Whether microsandbox runs under these virtual accounts is not confirmed yet; if runs fail to start, reinstall with --account system (LocalSystem)",
                );
            }
            if opts.from_user.is_some() {
                plan.note(
                    "the user-scope node must not start again: run `ether uninstall --scope user` as that person, and remove any other task that starts it",
                );
            } else {
                plan.note(format!(
                    "a claim link for a new deployment: ether --data {} claim (in an elevated terminal)",
                    q(&layout.data)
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
            plan.run(
                cmd(&["schtasks", "/End", "/TN", TASK_NAME])
                    .only_if(&["schtasks", "/Query", "/TN", TASK_NAME])
                    .may_fail(),
            );
            plan.run(
                cmd(&["schtasks", "/Delete", "/TN", TASK_NAME, "/F"])
                    .only_if(&["schtasks", "/Query", "/TN", TASK_NAME]),
            );
            plan.push(Step::Delete(env.os.join(&layout.data, "ether-task.xml")));
        }
        Scope::System => {
            plan.run(
                cmd(&["net", "stop", SERVICE_NAME])
                    .only_if(&["sc.exe", "query", SERVICE_NAME])
                    .may_fail(),
            );
            for slot in SLOTS {
                plan.run(
                    cmd(&["net", "stop", slot])
                        .only_if(&["sc.exe", "query", slot])
                        .may_fail(),
                );
                plan.run(cmd(&["sc.exe", "delete", slot]).only_if(&["sc.exe", "query", slot]));
            }
            plan.run(cmd(&["sc.exe", "delete", SERVICE_NAME]).only_if(&[
                "sc.exe",
                "query",
                SERVICE_NAME,
            ]));
            plan.push(Step::Delete(layout.program.clone()));
        }
    }
    if opts.purge {
        plan.push(Step::Delete(layout.data.clone()));
        if layout.scope == Scope::System {
            plan.push(Step::Delete(layout.state.clone()));
        }
    } else {
        plan.note(format!("the data folder stays: {}", layout.data.display()));
    }
    plan
}

#[cfg(test)]
mod tests {
    use super::super::tests::env;
    use super::super::{Os, install_plan, layout, uninstall_plan};
    use super::*;

    #[test]
    fn the_service_runs_the_supervisor_as_local_system_and_restarts() {
        let e = env(Os::Windows);
        let plan = install_plan(&e, &Options::new(Scope::System)).unwrap();
        let cmds = plan.commands();
        let bin = r#""C:\Program Files\Ether\ether-supervisor.exe" --service --scope system --data "C:\ProgramData\ether" --program "C:\Program Files\Ether" --state "C:\ProgramData\ether-supervisor""#;
        let create = plan
            .steps
            .iter()
            .find_map(|s| match s {
                Step::Run(c) if c.argv[1] == "create" && c.argv[2] == "ether" => Some(c),
                _ => None,
            })
            .unwrap();
        assert_eq!(
            create.argv,
            [
                "sc.exe",
                "create",
                "ether",
                "binPath=",
                bin,
                "start=",
                "delayed-auto",
                "obj=",
                "LocalSystem",
                "DisplayName=",
                "Ether node"
            ]
        );
        assert_eq!(
            create.unless,
            Some(vec!["sc.exe".into(), "query".into(), "ether".into()])
        );
        assert!(
            cmds.contains(
                &"sc.exe failure ether reset= 600 actions= restart/0/restart/10000/restart/60000"
                    .to_string()
            )
        );
        assert!(cmds.contains(&"sc.exe failureflag ether 1".to_string()));
        assert!(cmds.contains(&"sc.exe sidtype ether none".to_string()));
        assert_eq!(cmds.last().unwrap(), "sc.exe start ether");
    }

    #[test]
    fn two_demand_start_slots_run_the_app_as_their_virtual_accounts() {
        let e = env(Os::Windows);
        let plan = install_plan(&e, &Options::new(Scope::System)).unwrap();
        let cmds = plan.commands();
        for slot in SLOTS {
            let create = plan
                .steps
                .iter()
                .find_map(|s| match s {
                    Step::Run(c) if c.argv[1] == "create" && c.argv[2] == slot => Some(c),
                    _ => None,
                })
                .unwrap_or_else(|| panic!("{slot} in {cmds:#?}"));
            let bin = format!(
                r#""C:\Program Files\Ether\versions\0.2.0\ether.exe" --data "C:\ProgramData\ether" run --service --service-name {slot} --supervisor ether"#
            );
            let obj = format!(r"NT SERVICE\{slot}");
            let display = format!("Ether app ({slot})");
            assert_eq!(
                create.argv,
                [
                    "sc.exe",
                    "create",
                    slot,
                    "binPath=",
                    &bin,
                    "start=",
                    "demand",
                    "obj=",
                    &obj,
                    "DisplayName=",
                    &display
                ]
            );
            assert!(cmds.contains(&format!("sc.exe sidtype {slot} unrestricted")));
            // No recovery: the supervisor restarts the app.
            assert!(
                !cmds
                    .iter()
                    .any(|c| c.starts_with(&format!("sc.exe failure {slot}")))
            );
            // A slot left running from before is stopped first.
            assert!(cmds.contains(&format!("net stop {slot}")));
        }
        let mut sys = Options::new(Scope::System);
        sys.account = Account::System;
        let cmds = install_plan(&e, &sys).unwrap().commands();
        assert!(
            cmds.iter()
                .any(|c| c.starts_with("sc.exe create ether-app-a")
                    && c.contains("obj= LocalSystem"))
        );
        assert!(!cmds.iter().any(|c| c.contains("sidtype ether-app")));
    }

    #[test]
    fn the_program_moves_into_versions_with_the_supervisor_next_to_it() {
        let e = env(Os::Windows);
        let plan = install_plan(&e, &Options::new(Scope::System)).unwrap();
        for (from, to) in [
            (
                e.exe.clone(),
                r"C:\Program Files\Ether\versions\0.2.0\ether.exe",
            ),
            (
                e.supervisor.clone().unwrap(),
                r"C:\Program Files\Ether\ether-supervisor.exe",
            ),
            // The copy for people who run the CLI.
            (e.exe.clone(), r"C:\Program Files\Ether\ether.exe"),
        ] {
            assert!(
                plan.steps.contains(&Step::CopyFile {
                    from: from.clone(),
                    to: to.into()
                }),
                "{to} in {plan}"
            );
        }
        assert!(plan.steps.iter().any(|s| matches!(s,
            Step::CopyDir { to, .. } if to.as_path() == Path::new(r"C:\Program Files\Ether\versions\0.2.0\web\dist"))));
        let current = plan
            .file(Path::new(r"C:\Program Files\Ether\current.json"))
            .unwrap();
        let v: serde_json::Value = serde_json::from_str(current).unwrap();
        assert_eq!(v, serde_json::json!({"version": "0.2.0"}));
        // Without the supervisor next to `ether`, the install stops.
        let mut bare = e.clone();
        bare.supervisor = None;
        let err = install_plan(&bare, &Options::new(Scope::System)).unwrap_err();
        assert!(err.contains("ether-supervisor.exe is not next to"), "{err}");
        // The user scope keeps one process for now.
        let user = install_plan(&bare, &Options::new(Scope::User)).unwrap();
        assert!(
            !user
                .steps
                .iter()
                .any(|s| matches!(s, Step::CopyFile { .. }))
        );
    }

    #[test]
    fn old_recovery_settings_are_found() {
        // What 0.1.4 and before set: 5 s, a day.
        assert!(!recovery_is_current(Some(86400), Some(5000)));
        assert!(!recovery_is_current(Some(600), Some(5000)));
        assert!(!recovery_is_current(Some(86400), Some(0)));
        assert!(!recovery_is_current(None, Some(0)));
        assert!(!recovery_is_current(Some(600), None));
        assert!(recovery_is_current(Some(600), Some(0)));
        assert!(recovery_is_current(Some(60), Some(0)));
    }

    #[test]
    fn installing_again_keeps_the_data_and_sets_the_recovery() {
        // An admin runs the installed CLI copy again: it is not copied onto
        // itself, the deployment in the data folder stays (Bootstrap skips
        // a folder with a config), and the service gets the recovery.
        let mut e = env(Os::Windows);
        e.exe = r"C:\Program Files\Ether\ether.exe".into();
        e.supervisor = Some(r"C:\Program Files\Ether\ether-supervisor.exe".into());
        let plan = install_plan(&e, &Options::new(Scope::System)).unwrap();
        let copies: Vec<_> = plan
            .steps
            .iter()
            .filter_map(|s| match s {
                Step::CopyFile { to, .. } => Some(to.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(
            copies,
            [std::path::PathBuf::from(
                r"C:\Program Files\Ether\versions\0.2.0\ether.exe"
            )]
        );
        assert!(
            plan.steps
                .iter()
                .any(|s| matches!(s, Step::Bootstrap { .. }))
        );
        assert!(!plan.steps.iter().any(|s| matches!(s, Step::Delete(_))));
        assert!(
            plan.commands().contains(
                &"sc.exe failure ether reset= 600 actions= restart/0/restart/10000/restart/60000"
                    .to_string()
            )
        );
    }

    #[test]
    fn only_the_app_accounts_and_the_admins_can_read_the_data() {
        let e = env(Os::Windows);
        let plan = install_plan(&e, &Options::new(Scope::System)).unwrap();
        let cmds = plan.commands();
        let acl = r#"icacls C:\ProgramData\ether /inheritance:r /grant:r "*S-1-5-32-544:(OI)(CI)F" "*S-1-5-18:(OI)(CI)F" "NT SERVICE\ether-app-a:(OI)(CI)M" "NT SERVICE\ether-app-b:(OI)(CI)M""#;
        // The app reads and runs its program; it no longer writes it.
        for slot in SLOTS {
            assert!(cmds.contains(&format!(
                r#"icacls "C:\Program Files\Ether" /grant "NT SERVICE\{slot}:(OI)(CI)RX""#
            )));
        }
        assert!(
            !cmds
                .iter()
                .any(|c| c.contains(":(OI)(CI)M") && c.contains("Program Files"))
        );
        // The account of the single-process layout loses its rights.
        assert!(cmds.contains(
            &r#"icacls "C:\Program Files\Ether" /remove:g "NT SERVICE\ether""#.to_string()
        ));
        assert!(
            cmds.contains(
                &r#"icacls C:\ProgramData\ether /remove:g "NT SERVICE\ether""#.to_string()
            )
        );
        // The supervisor's own folder: SYSTEM and the admins only.
        assert!(cmds.contains(
            &r#"icacls C:\ProgramData\ether-supervisor /inheritance:r /grant:r "*S-1-5-32-544:(OI)(CI)F" "*S-1-5-18:(OI)(CI)F""#
                .to_string()
        ));
        let at = |c: &str| {
            cmds.iter()
                .position(|x| x == c)
                .unwrap_or_else(|| panic!("{c} in {cmds:#?}"))
        };
        // The accounts exist before the access list names them, and the
        // list is set before any data is written.
        let last_slot = cmds
            .iter()
            .rposition(|c| c.starts_with("sc.exe create ether-app-"))
            .unwrap();
        assert!(at(acl) > last_slot);
        let first_data = plan
            .steps
            .iter()
            .position(|s| matches!(s, Step::Bootstrap { .. }))
            .unwrap();
        let acl_step = plan
            .steps
            .iter()
            .position(|s| matches!(s, Step::Run(c) if c.argv[1] == r"C:\ProgramData\ether" && c.argv.get(2).is_some_and(|a| a == "/inheritance:r")))
            .unwrap();
        assert!(acl_step < first_data);
        assert!(cmds.contains(&r"icacls C:\ProgramData\ether\* /reset /T /C /Q".to_string()));
        assert!(cmds.contains(&r#"icacls "C:\Program Files\Ether\*" /reset /T /C /Q"#.to_string()));

        let mut sys = Options::new(Scope::System);
        sys.account = Account::System;
        let plan = install_plan(&e, &sys).unwrap();
        let cmds = plan.commands();
        assert!(cmds.contains(
            &r#"icacls C:\ProgramData\ether /inheritance:r /grant:r "*S-1-5-32-544:(OI)(CI)F" "*S-1-5-18:(OI)(CI)F""#
                .to_string()
        ));
    }

    #[test]
    fn the_system_scope_has_its_own_microsandbox() {
        let e = env(Os::Windows);
        let mut o = Options::new(Scope::System);
        o.msb = Some(r"C:\Users\sam\.microsandbox".into());
        let plan = install_plan(&e, &o).unwrap();
        assert!(plan.steps.contains(&Step::InstallMsb {
            source: super::super::MsbSource::Copy(r"C:\Users\sam\.microsandbox".into()),
            home: r"C:\ProgramData\ether\microsandbox".into(),
        }));
        let pull = plan
            .steps
            .iter()
            .find_map(|s| match s {
                Step::Run(c) if c.argv.get(1).is_some_and(|a| a == "pull") => Some(c),
                _ => None,
            })
            .unwrap();
        assert_eq!(
            pull.argv[0],
            r"C:\ProgramData\ether\microsandbox\bin\msb.exe"
        );
        assert_eq!(
            pull.env,
            vec![(
                "MSB_HOME".into(),
                r"C:\ProgramData\ether\microsandbox".into()
            )]
        );
        let edit = plan
            .steps
            .iter()
            .find_map(|s| match s {
                Step::EditConfig { edit, .. } => Some(edit),
                _ => None,
            })
            .unwrap();
        assert!(edit.set.contains(&(
            "msb_home".into(),
            serde_json::json!(r"C:\ProgramData\ether\microsandbox")
        )));
        assert!(
            plan.notes()
                .iter()
                .any(|n| n.contains("HypervisorPlatform"))
        );
        assert!(plan.notes().iter().any(|n| n.contains("--account system")));
    }

    #[test]
    fn update_key_only_adds_the_key_to_the_supervisor() {
        let e = env(Os::Windows);
        let mut o = Options::new(Scope::System);
        let (_, public) = crate::release::SigningKey::generate();
        o.update_key = Some(format!(" {public} "));
        let plan = install_plan(&e, &o).unwrap();
        assert_eq!(
            plan.steps[0],
            Step::AddUpdateKey {
                state: r"C:\ProgramData\ether-supervisor".into(),
                key: public
            }
        );
        assert!(plan.commands().is_empty());
        o.update_key = Some("not a key".into());
        assert!(install_plan(&e, &o).unwrap_err().contains("--update-key"));
    }

    #[test]
    fn the_user_task_starts_hidden_at_sign_in() {
        let e = env(Os::Windows);
        let l = layout(&e, &Options::new(Scope::User));
        let x = task_xml(&e, &l);
        assert!(x.contains("<LogonTrigger>"));
        assert!(x.contains(r"<UserId>PC\sam</UserId>"));
        assert!(x.contains("<LogonType>InteractiveToken</LogonType>"));
        assert!(x.contains("<RunLevel>LeastPrivilege</RunLevel>"));
        assert!(x.contains("<Command>conhost.exe</Command>"));
        assert!(x.contains(
            r"<Arguments>--headless cmd.exe /c &quot;&quot;C:\Users\sam\AppData\Local\ether-app\ether.exe&quot; --data &quot;C:\Users\sam\AppData\Local\ether&quot; run --supervisor task &gt;&gt; &quot;C:\Users\sam\AppData\Local\ether\ether.log&quot; 2&gt;&amp;1&quot;</Arguments>"
        ));
        let plan = install_plan(&e, &Options::new(Scope::User)).unwrap();
        assert!(plan.commands().contains(
            &r"schtasks /Create /TN Ether\node /XML C:\Users\sam\AppData\Local\ether\ether-task.xml /F"
                .to_string()
        ));
        assert!(
            plan.steps
                .iter()
                .any(|s| matches!(s, Step::Write { utf16: true, .. }))
        );
        assert!(!plan.commands().iter().any(|c| c.starts_with("sc.exe")));
    }

    #[test]
    fn uninstall_keeps_the_data_unless_purged() {
        let e = env(Os::Windows);
        let plan = uninstall_plan(&e, &Options::new(Scope::System));
        assert!(plan.commands().contains(&"sc.exe delete ether".to_string()));
        assert!(
            plan.commands()
                .contains(&"sc.exe delete ether-app-a".to_string())
        );
        assert!(
            plan.commands()
                .contains(&"sc.exe delete ether-app-b".to_string())
        );
        assert!(
            !plan
                .steps
                .contains(&Step::Delete(r"C:\ProgramData\ether".into()))
        );
        let mut o = Options::new(Scope::System);
        o.purge = true;
        let plan = uninstall_plan(&e, &o);
        assert!(
            plan.steps
                .contains(&Step::Delete(r"C:\ProgramData\ether".into()))
        );
        assert!(
            plan.steps
                .contains(&Step::Delete(r"C:\ProgramData\ether-supervisor".into()))
        );
        let plan = uninstall_plan(&e, &Options::new(Scope::User));
        assert!(
            plan.commands()
                .contains(&r"schtasks /Delete /TN Ether\node /F".to_string())
        );
    }
}
