//! The starter of `ether chat` at a person's sign-in
//! ([`ether_client::chat_starter`]): a scheduled task of that person (Windows), a
//! LaunchAgent (macOS), a systemd user unit (Linux). No admin rights, and
//! nothing of the node.
//!
//! None of them starts the program now: `ether chat` does that itself.

use std::path::{Path, PathBuf};

use super::linux::systemd_quote;
use super::{Env, Plan, Step, cmd};
use ether_os::Os;

const LABEL: &str = "ether.chat";
const UNIT: &str = "ether-chat.service";
const COMMAND: &str = "chat-starter";
/// The folder of the tasks on Windows. It has one task for each person: all
/// people of a computer share the names.
const TASKS: &str = r"\Ether\";

/// The task of this person.
fn task(env: &Env) -> String {
    let plain = |c: char| if c.is_alphanumeric() { c } else { '-' };
    let user: String = env.user.chars().map(plain).collect();
    format!("{TASKS}chat-{user}")
}

fn task_file(env: &Env) -> PathBuf {
    env.os.join(&env.user_data, "chat/startup-task.xml")
}

fn agent(home: &Path) -> PathBuf {
    Os::Macos.join(home, &format!("Library/LaunchAgents/{LABEL}.plist"))
}

fn unit_file(home: &Path) -> PathBuf {
    Os::Linux.join(home, &format!(".config/systemd/user/{UNIT}"))
}

fn xml(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// `conhost.exe --headless`: no window. The priority is the one of a program
/// that the person starts; a task has a lower one.
fn task_xml(env: &Env) -> String {
    let user = xml(&env.user);
    let args = xml(&format!("--headless \"{}\" {COMMAND}", env.exe.display()));
    format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.3" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo>
    <Description>Goes on with the sessions of `ether chat` after a restart</Description>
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
    <Priority>5</Priority>
  </Settings>
  <Actions Context="Author">
    <Exec>
      <Command>conhost.exe</Command>
      <Arguments>{args}</Arguments>
    </Exec>
  </Actions>
</Task>
"#
    )
}

/// `AbandonProcessGroup`: the sessions go on when the starter ends.
fn plist(env: &Env) -> String {
    let exe = xml(&env.exe.to_string_lossy());
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>{LABEL}</string>
  <key>ProgramArguments</key>
  <array>
    <string>{exe}</string>
    <string>{COMMAND}</string>
  </array>
  <key>RunAtLoad</key>
  <true/>
  <key>AbandonProcessGroup</key>
  <true/>
  <key>ProcessType</key>
  <string>Interactive</string>
</dict>
</plist>
"#
    )
}

/// `KillMode=process`: the sessions go on when the starter ends.
fn unit(env: &Env) -> String {
    let exe = env.exe.to_string_lossy();
    format!(
        "[Unit]
Description=Goes on with the sessions of ether chat after a restart
ConditionPathExists={}

[Service]
ExecStart={} {COMMAND}
KillMode=process

[Install]
WantedBy=default.target
",
        exe.replace('%', "%%"),
        systemd_quote(&exe)
    )
}

/// From the next sign-in on, `env.exe` starts as the starter.
pub fn register(env: &Env) -> Result<Plan, String> {
    let mut plan = Plan::default();
    match env.os {
        Os::Windows => {
            let file = task_file(env);
            plan.push(Step::Write {
                path: file.clone(),
                text: task_xml(env),
                utf16: true,
            });
            plan.run(cmd(&[
                "schtasks",
                "/Create",
                "/TN",
                &task(env),
                "/XML",
                &file.to_string_lossy(),
                "/F",
            ]));
            plan.push(Step::Delete(file));
        }
        // launchd reads the folder at each sign-in.
        Os::Macos => plan.push(Step::Write {
            path: agent(&env.home),
            text: plist(env),
            utf16: false,
        }),
        Os::Linux => {
            plan.push(Step::Write {
                path: unit_file(&env.home),
                text: unit(env),
                utf16: false,
            });
            plan.run(cmd(&["systemctl", "--user", "daemon-reload"]));
            plan.run(cmd(&["systemctl", "--user", "enable", UNIT]));
        }
    }
    Ok(plan)
}

/// The starter does not start at the sign-in any more. One that runs stays.
pub fn unregister(env: &Env) -> Plan {
    let mut plan = Plan::default();
    match env.os {
        Os::Windows => {
            let task = task(env);
            plan.run(
                cmd(&["schtasks", "/Delete", "/TN", &task, "/F"])
                    .only_if(&["schtasks", "/Query", "/TN", &task]),
            );
        }
        Os::Macos => plan.push(Step::Delete(agent(&env.home))),
        Os::Linux => {
            plan.run(cmd(&["systemctl", "--user", "disable", UNIT]).may_fail());
            plan.push(Step::Delete(unit_file(&env.home)));
            plan.run(cmd(&["systemctl", "--user", "daemon-reload"]).may_fail());
        }
    }
    plan
}

/// The same for all people of this computer, by an admin who removes the
/// program of the system scope. On Windows a program that runs cannot be
/// removed, so the starters end too.
pub fn unregister_all(env: &Env, program: &Path) -> Plan {
    let mut plan = Plan::default();
    match env.os {
        Os::Windows => {
            let exe = env.os.join(program, env.os.exe_name());
            let exe = exe.to_string_lossy().replace('\'', "''");
            let script = format!(
                "Get-ScheduledTask -TaskPath '{TASKS}' -TaskName 'chat-*' -ErrorAction SilentlyContinue | \
                 Unregister-ScheduledTask -Confirm:$false; \
                 Get-CimInstance Win32_Process | \
                 Where-Object {{ $_.ExecutablePath -eq '{exe}' -and $_.CommandLine -like '*{COMMAND}*' }} | \
                 ForEach-Object {{ Stop-Process -Id $_.ProcessId -Force }}"
            );
            let powershell = ["powershell", "-NoProfile", "-NonInteractive", "-Command"];
            plan.run(cmd(&[&powershell[..], &[&script]].concat()).may_fail());
        }
        Os::Macos => {
            let script = format!(
                "for h in /Users/*; do rm -f \"$h/Library/LaunchAgents/{LABEL}.plist\"; done"
            );
            plan.run(cmd(&["sh", "-c", &script]).may_fail());
        }
        Os::Linux => {
            let dir = ".config/systemd/user";
            let script = format!(
                "getent passwd | cut -d: -f6 | sort -u | while read -r h; do \
                 rm -f \"$h/{dir}/{UNIT}\" \"$h/{dir}/default.target.wants/{UNIT}\"; done"
            );
            plan.run(cmd(&["sh", "-c", &script]).may_fail());
        }
    }
    plan
}

#[cfg(test)]
mod tests {
    use super::super::tests::env;
    use super::super::{Options, Scope, uninstall_plan};
    use super::*;

    fn file(os: Os, path: &str) -> String {
        let plan = register(&env(os)).unwrap();
        plan.file(Path::new(path)).expect(path).to_string()
    }

    #[test]
    fn windows_has_a_task_of_the_person() {
        let mut e = env(Os::Windows);
        e.exe = r"C:\a&b\ether.exe".into();
        let plan = register(&e).unwrap();
        let at = r"C:\Users\sam\AppData\Local\ether\chat\startup-task.xml";
        let x = plan.file(Path::new(at)).expect("the task");
        assert!(x.contains("<UserId>PC\\sam</UserId>"));
        assert!(x.contains("<RunLevel>LeastPrivilege</RunLevel>"));
        assert!(x.contains("<LogonTrigger>"));
        assert!(x.contains(
            r"<Arguments>--headless &quot;C:\a&amp;b\ether.exe&quot; chat-starter</Arguments>"
        ));
        assert_eq!(
            plan.commands(),
            [format!(
                r"schtasks /Create /TN \Ether\chat-PC-sam /XML {at} /F"
            )]
        );
        assert_eq!(
            unregister(&e).commands(),
            [r"schtasks /Delete /TN \Ether\chat-PC-sam /F"]
        );
    }

    #[test]
    fn macos_has_an_agent_of_the_person() {
        let at = "/Users/sam/Library/LaunchAgents/ether.chat.plist";
        let p = file(Os::Macos, at);
        assert!(p.contains(
            "<string>/Users/sam/ether/ether</string>\n    <string>chat-starter</string>"
        ));
        assert!(p.contains("<key>RunAtLoad</key>\n  <true/>"));
        assert!(p.contains("<key>AbandonProcessGroup</key>\n  <true/>"));
        let gone = unregister(&env(Os::Macos));
        assert_eq!(gone.steps, [Step::Delete(at.into())]);
    }

    #[test]
    fn linux_has_a_unit_of_the_person() {
        let at = "/home/sam/.config/systemd/user/ether-chat.service";
        let u = file(Os::Linux, at);
        assert!(u.contains("ExecStart=\"/home/sam/ether/ether\" chat-starter\n"));
        assert!(u.contains("KillMode=process\n"));
        assert!(u.contains("WantedBy=default.target\n"));
        let gone = unregister(&env(Os::Linux));
        assert!(gone.steps.contains(&Step::Delete(at.into())));
        assert!(
            gone.commands()
                .contains(&"systemctl --user disable ether-chat.service".to_string())
        );
    }

    #[test]
    fn an_uninstall_removes_it() {
        for os in [Os::Windows, Os::Macos, Os::Linux] {
            let e = env(os);
            let user = uninstall_plan(&e, &Options::new(Scope::User));
            for s in unregister(&e).steps {
                assert!(user.steps.contains(&s), "{os:?}: {s}");
            }
            let system = uninstall_plan(&e, &Options::new(Scope::System));
            let all = system.commands().join("\n");
            let name = match os {
                Os::Windows => "'chat-*'",
                Os::Macos => "ether.chat.plist",
                Os::Linux => "default.target.wants/ether-chat.service",
            };
            assert!(all.contains(name), "{all}");
        }
    }
}
