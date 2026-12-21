//! The Ether supervisor: a small program that the service manager runs.
//! It starts the app (`ether run --supervisor ether`) with fewer rights
//! where the OS allows, talks to it over a local channel with an access
//! check, holds the app's listening sockets, verifies the releases that the
//! app downloads, and switches versions with a rollback. It has no network
//! code and no async runtime. See docs/decisions.md, "Supervisor and app".

pub mod channel;
pub mod client;
pub mod launch;
pub mod layout;
pub mod logs;
pub mod offer;
pub mod proto;
pub mod supervise;
mod sys;

pub use client::Client;

/// The scope of an install.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    User,
    System,
}

impl std::str::FromStr for Scope {
    type Err = String;
    fn from_str(s: &str) -> Result<Scope, String> {
        match s {
            "user" => Ok(Scope::User),
            "system" => Ok(Scope::System),
            o => Err(format!("unknown scope {o} (user or system)")),
        }
    }
}

/// The supervisor's state folder: only admins can read it in system scope;
/// in user scope it sits next to the data folder (`<data>-supervisor`).
pub fn default_state(scope: Scope, data: &std::path::Path) -> std::path::PathBuf {
    use std::path::PathBuf;
    match scope {
        Scope::System if cfg!(windows) => PathBuf::from(
            std::env::var_os("ProgramData").unwrap_or_else(|| r"C:\ProgramData".into()),
        )
        .join("ether-supervisor"),
        Scope::System if cfg!(target_os = "macos") => {
            PathBuf::from("/Library/Application Support/ether-supervisor")
        }
        Scope::System => PathBuf::from("/var/lib/ether-supervisor"),
        Scope::User => {
            let name = data
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "ether".into());
            data.with_file_name(format!("{name}-supervisor"))
        }
    }
}

/// The app's account in system scope on Linux and macOS.
pub fn app_user() -> &'static str {
    if cfg!(target_os = "macos") {
        "_ether"
    } else {
        "ether"
    }
}

/// The supervisor's Windows service (it keeps the name of the old
/// single-process service, so tools that know `ether` still find it).
pub const SERVICE_NAME: &str = "ether";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_user_state_sits_next_to_the_data_folder() {
        let d = std::path::Path::new("home").join(".ether");
        assert_eq!(
            default_state(Scope::User, &d),
            std::path::Path::new("home").join(".ether-supervisor")
        );
        assert!(default_state(Scope::System, &d).ends_with("ether-supervisor"));
    }
}
