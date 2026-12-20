//! Install the node as a service, so it starts with the computer and comes
//! back after a crash.
//!
//! - Linux: a systemd user unit. It runs while the user is logged in; for a
//!   node that runs all the time, enable lingering (`loginctl enable-linger`).
//! - macOS: a LaunchAgent for the user.
//! - Windows: a Windows service that runs as the virtual account
//!   `NT SERVICE\ether`. It needs no password and has fewer rights than
//!   LocalSystem. The installer gives it access to the data folder and to the
//!   `ether` executable only.
//!
//! On Linux and macOS the install is a plan: files to write and commands to
//! run. The plan is plain data, so tests check it without changing the
//! computer, and `--print` shows it before anything changes.

use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

pub const SERVICE_NAME: &str = "ether";
pub const LAUNCHD_LABEL: &str = "ether.node";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Plan {
    pub write: Vec<(PathBuf, String)>,
    pub run: Vec<Vec<String>>,
    pub delete: Vec<PathBuf>,
    pub notes: Vec<String>,
}

impl fmt::Display for Plan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (path, text) in &self.write {
            writeln!(f, "write {}:\n{text}", path.display())?;
        }
        for cmd in &self.run {
            writeln!(f, "run: {}", cmd.join(" "))?;
        }
        for path in &self.delete {
            writeln!(f, "delete {}", path.display())?;
        }
        for n in &self.notes {
            writeln!(f, "note: {n}")?;
        }
        Ok(())
    }
}

impl Plan {
    /// Writes the files, runs the commands in order, then deletes the files.
    /// It stops at the first command that fails.
    pub fn apply(&self) -> io::Result<()> {
        for (path, text) in &self.write {
            if let Some(dir) = path.parent() {
                fs::create_dir_all(dir)?;
            }
            fs::write(path, text)?;
        }
        for cmd in &self.run {
            let status = Command::new(&cmd[0]).args(&cmd[1..]).status()?;
            if !status.success() {
                return Err(io::Error::other(format!(
                    "`{}` failed: {status}",
                    cmd.join(" ")
                )));
            }
        }
        for path in &self.delete {
            match fs::remove_file(path) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
                _ => {}
            }
        }
        Ok(())
    }
}

fn s(x: impl AsRef<str>) -> String {
    x.as_ref().to_string()
}

/// Quotes one argument for a systemd `ExecStart=` line.
fn systemd_quote(arg: &str) -> String {
    let inner = arg
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('%', "%%");
    format!("\"{inner}\"")
}

fn systemd_unit_path(home: &Path) -> PathBuf {
    home.join(".config/systemd/user/ether.service")
}

pub fn systemd_install(exe: &Path, data: &Path, home: &Path) -> Plan {
    let exec = [
        &exe.to_string_lossy(),
        "--data",
        &data.to_string_lossy(),
        "run",
    ]
    .iter()
    .map(|a| systemd_quote(a))
    .collect::<Vec<_>>()
    .join(" ");
    let unit = format!(
        "[Unit]
Description=Ether node
Wants=network-online.target
After=network-online.target

[Service]
ExecStart={exec}
Restart=on-failure
RestartSec=5
KillSignal=SIGTERM
TimeoutStopSec=30

[Install]
WantedBy=default.target
"
    );
    Plan {
        write: vec![(systemd_unit_path(home), unit)],
        run: vec![
            vec![s("systemctl"), s("--user"), s("daemon-reload")],
            vec![
                s("systemctl"),
                s("--user"),
                s("enable"),
                s("--now"),
                s("ether.service"),
            ],
        ],
        delete: vec![],
        notes: vec![s(
            "the node runs while you are logged in; to run it all the time, run `loginctl enable-linger`",
        )],
    }
}

pub fn systemd_uninstall(home: &Path) -> Plan {
    Plan {
        run: vec![
            vec![
                s("systemctl"),
                s("--user"),
                s("disable"),
                s("--now"),
                s("ether.service"),
            ],
            vec![s("systemctl"), s("--user"), s("daemon-reload")],
        ],
        delete: vec![systemd_unit_path(home)],
        ..Plan::default()
    }
}

fn xml(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn launchd_path(home: &Path) -> PathBuf {
    home.join(format!("Library/LaunchAgents/{LAUNCHD_LABEL}.plist"))
}

pub fn launchd_install(exe: &Path, data: &Path, home: &Path, uid: u32) -> Plan {
    let args = [
        &exe.to_string_lossy(),
        "--data",
        &data.to_string_lossy(),
        "run",
    ]
    .iter()
    .map(|a| format!("    <string>{}</string>\n", xml(a)))
    .collect::<String>();
    let log = xml(&data.join("ether.log").to_string_lossy());
    let plist = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>{LAUNCHD_LABEL}</string>
  <key>ProgramArguments</key>
  <array>
{args}  </array>
  <key>RunAtLoad</key>
  <true/>
  <key>KeepAlive</key>
  <dict>
    <key>SuccessfulExit</key>
    <false/>
  </dict>
  <key>StandardOutPath</key>
  <string>{log}</string>
  <key>StandardErrorPath</key>
  <string>{log}</string>
</dict>
</plist>
"#
    );
    let path = launchd_path(home);
    Plan {
        write: vec![(path.clone(), plist)],
        run: vec![vec![
            s("launchctl"),
            s("bootstrap"),
            format!("gui/{uid}"),
            path.to_string_lossy().into_owned(),
        ]],
        ..Plan::default()
    }
}

pub fn launchd_uninstall(home: &Path, uid: u32) -> Plan {
    let path = launchd_path(home);
    Plan {
        run: vec![vec![
            s("launchctl"),
            s("bootout"),
            format!("gui/{uid}"),
            path.to_string_lossy().into_owned(),
        ]],
        delete: vec![path],
        ..Plan::default()
    }
}

/// The current user's numeric ID, from `id -u`.
pub fn current_uid() -> io::Result<u32> {
    let out = Command::new("id").arg("-u").output()?;
    String::from_utf8_lossy(&out.stdout)
        .trim()
        .parse()
        .map_err(|_| io::Error::other("`id -u` did not give a number"))
}

/// Windows: the access rights that the installer gives to the service account.
pub fn windows_grants(exe: &Path, data: &Path) -> Plan {
    let account = format!("NT SERVICE\\{SERVICE_NAME}");
    Plan {
        run: vec![
            vec![
                s("icacls"),
                data.to_string_lossy().into_owned(),
                s("/grant"),
                format!("{account}:(OI)(CI)M"),
            ],
            vec![
                s("icacls"),
                exe.to_string_lossy().into_owned(),
                s("/grant"),
                format!("{account}:RX"),
            ],
        ],
        notes: vec![s("run this from an elevated (administrator) terminal")],
        ..Plan::default()
    }
}

#[cfg(windows)]
pub mod windows {
    //! The Windows service: install, uninstall, and the service entry point.

    use std::ffi::OsString;
    use std::path::{Path, PathBuf};
    use std::sync::OnceLock;
    use std::time::Duration;

    use windows_service::service::{
        ServiceAccess, ServiceControl, ServiceControlAccept, ServiceErrorControl, ServiceExitCode,
        ServiceInfo, ServiceStartType, ServiceState, ServiceStatus, ServiceType,
    };
    use windows_service::service_control_handler::{self, ServiceControlHandlerResult};
    use windows_service::service_manager::{ServiceManager, ServiceManagerAccess};
    use windows_service::{define_windows_service, service_dispatcher};

    use super::{SERVICE_NAME, windows_grants};
    use crate::Error;

    pub fn install(exe: &Path, data: &Path) -> Result<(), Error> {
        let manager = ServiceManager::local_computer(
            None::<&str>,
            ServiceManagerAccess::CONNECT | ServiceManagerAccess::CREATE_SERVICE,
        )?;
        let info = ServiceInfo {
            name: SERVICE_NAME.into(),
            display_name: "Ether node".into(),
            service_type: ServiceType::OWN_PROCESS,
            start_type: ServiceStartType::AutoStart,
            error_control: ServiceErrorControl::Normal,
            executable_path: exe.to_path_buf(),
            launch_arguments: vec![
                "--data".into(),
                data.as_os_str().to_owned(),
                "run".into(),
                "--service".into(),
            ],
            dependencies: vec![],
            account_name: Some(format!("NT SERVICE\\{SERVICE_NAME}").into()),
            account_password: None,
        };
        let service = manager.create_service(&info, ServiceAccess::START)?;
        windows_grants(exe, data).apply()?;
        service.start::<OsString>(&[])?;
        Ok(())
    }

    pub fn uninstall() -> Result<(), Error> {
        let manager = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT)?;
        let service = manager.open_service(
            SERVICE_NAME,
            ServiceAccess::STOP | ServiceAccess::DELETE | ServiceAccess::QUERY_STATUS,
        )?;
        if service.query_status()?.current_state != ServiceState::Stopped {
            let _ = service.stop();
        }
        service.delete()?;
        Ok(())
    }

    static DATA: OnceLock<PathBuf> = OnceLock::new();

    /// Hands the process to the service manager. It returns when the
    /// service stops.
    pub fn run_as_service(data: PathBuf) -> Result<(), Error> {
        let _ = DATA.set(data);
        service_dispatcher::start(SERVICE_NAME, ffi_service_main)?;
        Ok(())
    }

    define_windows_service!(ffi_service_main, service_main);

    fn service_main(_args: Vec<OsString>) {
        if let Err(e) = serve() {
            eprintln!("ether service: {e}");
        }
    }

    fn status(state: ServiceState, accept: ServiceControlAccept, code: u32) -> ServiceStatus {
        ServiceStatus {
            service_type: ServiceType::OWN_PROCESS,
            current_state: state,
            controls_accepted: accept,
            exit_code: ServiceExitCode::Win32(code),
            checkpoint: 0,
            wait_hint: Duration::from_secs(30),
            process_id: None,
        }
    }

    fn serve() -> Result<(), Error> {
        let data = DATA.get().cloned().ok_or("no data folder")?;
        let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
        let mut stop_tx = Some(stop_tx);
        let handle = service_control_handler::register(SERVICE_NAME, move |event| match event {
            ServiceControl::Stop | ServiceControl::Shutdown => {
                if let Some(tx) = stop_tx.take() {
                    let _ = tx.send(());
                }
                ServiceControlHandlerResult::NoError
            }
            ServiceControl::Interrogate => ServiceControlHandlerResult::NoError,
            _ => ServiceControlHandlerResult::NotImplemented,
        })?;
        handle.set_service_status(status(
            ServiceState::StartPending,
            ServiceControlAccept::empty(),
            0,
        ))?;
        let rt = tokio::runtime::Runtime::new()?;
        let res = rt.block_on(async {
            let cfg = crate::NodeConfig::load(&data)?;
            let node = crate::Node::start(&data, &cfg, None, ether_trust::SystemWall).await?;
            handle.set_service_status(status(
                ServiceState::Running,
                ServiceControlAccept::STOP | ServiceControlAccept::SHUTDOWN,
                0,
            ))?;
            let _ = stop_rx.await;
            handle.set_service_status(status(
                ServiceState::StopPending,
                ServiceControlAccept::empty(),
                0,
            ))?;
            node.stop().await;
            Ok::<(), Error>(())
        });
        let code = if res.is_ok() { 0 } else { 1 };
        handle.set_service_status(status(
            ServiceState::Stopped,
            ServiceControlAccept::empty(),
            code,
        ))?;
        res
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_systemd_unit_runs_the_node_with_quoted_paths() {
        let plan = systemd_install(
            Path::new("/opt/my tools/ether"),
            Path::new("/home/sam/.local/share/ether"),
            Path::new("/home/sam"),
        );
        let (path, unit) = &plan.write[0];
        assert_eq!(
            path,
            Path::new("/home/sam/.config/systemd/user/ether.service")
        );
        assert!(unit.contains(
            "ExecStart=\"/opt/my tools/ether\" \"--data\" \"/home/sam/.local/share/ether\" \"run\""
        ));
        assert!(unit.contains("Restart=on-failure"));
        assert_eq!(
            plan.run[1].join(" "),
            "systemctl --user enable --now ether.service"
        );
        assert_eq!(systemd_quote("50%\"x\\"), "\"50%%\\\"x\\\\\"");
    }

    #[test]
    fn the_launch_agent_runs_the_node_and_escapes_xml() {
        let plan = launchd_install(
            Path::new("/Users/sam/bin/ether"),
            Path::new("/Users/sam/a&b"),
            Path::new("/Users/sam"),
            501,
        );
        let (path, plist) = &plan.write[0];
        assert_eq!(
            path,
            Path::new("/Users/sam/Library/LaunchAgents/ether.node.plist")
        );
        assert!(plist.contains("<string>/Users/sam/bin/ether</string>"));
        assert!(plist.contains("<string>/Users/sam/a&amp;b</string>"));
        assert!(plist.contains("<string>run</string>"));
        assert_eq!(
            plan.run[0][..3],
            [s("launchctl"), s("bootstrap"), s("gui/501")]
        );
        let un = launchd_uninstall(Path::new("/Users/sam"), 501);
        assert_eq!(un.run[0][1], "bootout");
        assert_eq!(un.delete, vec![path.clone()]);
    }

    #[test]
    fn the_windows_service_account_gets_the_data_folder_and_the_exe_only() {
        let plan = windows_grants(
            Path::new(r"C:\tools\ether.exe"),
            Path::new(r"C:\Users\sam\AppData\Local\ether"),
        );
        assert_eq!(plan.run[0][3], r"NT SERVICE\ether:(OI)(CI)M");
        assert_eq!(plan.run[1][3], r"NT SERVICE\ether:RX");
        assert_eq!(plan.run.len(), 2);
    }

    #[test]
    fn a_plan_applies_in_order_and_stops_at_a_failed_command() {
        let tmp = tempfile::TempDir::new().unwrap();
        let f = tmp.path().join("sub/unit");
        let gone = tmp.path().join("gone");
        fs::write(&gone, "x").unwrap();
        let ok = Plan {
            write: vec![(f.clone(), s("hi"))],
            delete: vec![gone.clone()],
            ..Plan::default()
        };
        ok.apply().unwrap();
        assert_eq!(fs::read_to_string(&f).unwrap(), "hi");
        assert!(!gone.exists());

        let bad = Plan {
            run: vec![vec![s("ether-no-such-command")]],
            delete: vec![f.clone()],
            ..Plan::default()
        };
        assert!(bad.apply().is_err());
        assert!(f.exists(), "nothing after the failed command ran");
    }
}
