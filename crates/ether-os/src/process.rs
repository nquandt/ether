//! Starting programs, and the signals that end this one.

use std::io;
use std::process::{Child, Command};

/// A command that is a batch file on Windows (`az` is one): only `cmd` runs
/// those.
pub fn script(name: &str) -> Command {
    if cfg!(windows) {
        let mut c = Command::new("cmd");
        c.arg("/C").arg(name);
        c
    } else {
        Command::new(name)
    }
}

/// Waits for Ctrl+C, or for SIGTERM from systemd or launchd.
pub async fn stop_signal() -> io::Result<()> {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut term = signal(SignalKind::terminate())?;
        tokio::select! {
            r = tokio::signal::ctrl_c() => r,
            _ = term.recv() => Ok(()),
        }
    }
    #[cfg(not(unix))]
    tokio::signal::ctrl_c().await
}

/// Runs `cmd` in place of this program, with the same process ID (`exec`).
/// It returns only when that failed; `None` on Windows, which cannot do it.
pub fn replace(cmd: &mut Command) -> Option<io::Error> {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        Some(cmd.exec())
    }
    #[cfg(not(unix))]
    {
        let _ = cmd;
        None
    }
}

/// Keeps Windows from opening a console window for `cmd`, a program that
/// speaks over pipes. The node itself may have no console.
pub fn no_window(cmd: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(not(windows))]
    let _ = cmd;
}

/// Starts `cmd` so that it goes on when this process ends: on Windows with
/// no console, in a group of its own and outside the job of a scheduled
/// task, if that job allows it. On Unix the program calls [`leave_terminal`]
/// itself.
pub fn spawn_detached(cmd: &mut Command) -> io::Result<Child> {
    #[cfg(windows)]
    {
        use std::os::windows::io::AsHandle;
        use std::os::windows::process::CommandExt;
        // It would get these too, whatever `cmd` says. A program that reads
        // the output of this one would then wait for the end of both.
        crate::sys::windows::keep(io::stdin().as_handle());
        crate::sys::windows::keep(io::stdout().as_handle());
        crate::sys::windows::keep(io::stderr().as_handle());
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
        cmd.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | CREATE_BREAKAWAY_FROM_JOB);
        cmd.spawn().or_else(|e| {
            // The job of the task may not allow a breakaway.
            cmd.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
            cmd.spawn()
                .map_err(|e2| io::Error::new(e2.kind(), format!("{e}; {e2}")))
        })
    }
    #[cfg(not(windows))]
    cmd.spawn()
}

/// Makes this process independent of the terminal that it came from: on Unix
/// a session of its own, so that a closed terminal sends it no SIGHUP. On
/// Windows [`spawn_detached`] did it.
pub fn leave_terminal() -> io::Result<()> {
    #[cfg(unix)]
    rustix::process::setsid()?;
    Ok(())
}

/// Ends a child at once that does not end by itself (SIGKILL). The caller
/// did not wait for it yet, so the ID is still its own. Windows has no softer
/// way that a program could ignore, so there is nothing left to do there.
pub fn kill_child(pid: u32) {
    #[cfg(unix)]
    if let Some(pid) = i32::try_from(pid)
        .ok()
        .and_then(rustix::process::Pid::from_raw)
    {
        let _ = rustix::process::kill_process(pid, rustix::process::Signal::KILL);
    }
    #[cfg(not(unix))]
    let _ = pid;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_program_that_is_not_there_is_an_error() {
        assert!(spawn_detached(&mut Command::new("ether-no-such-program")).is_err());
        let e = replace(&mut Command::new("ether-no-such-program"));
        assert_eq!(e.is_some(), cfg!(unix));
    }

    #[test]
    fn a_script_runs_through_cmd_on_windows_only() {
        let c = script("az");
        let want = if cfg!(windows) { "cmd" } else { "az" };
        assert_eq!(c.get_program(), want);
        assert_eq!(c.get_args().count(), if cfg!(windows) { 2 } else { 0 });
    }

    #[test]
    fn a_program_with_no_window_still_has_its_output() {
        let mut c = script(if cfg!(windows) { "ver" } else { "uname" });
        no_window(&mut c);
        assert!(!c.output().unwrap().stdout.is_empty());
    }

    #[test]
    fn a_detached_program_starts() {
        let mut c = script(if cfg!(windows) { "ver" } else { "true" });
        c.stdout(std::process::Stdio::null());
        assert!(spawn_detached(&mut c).unwrap().wait().unwrap().success());
    }
}
