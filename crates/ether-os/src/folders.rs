//! The folders of the current user.

use std::ffi::OsString;
use std::path::PathBuf;

use crate::Os;

/// The user's home folder (`USERPROFILE` on Windows, else `HOME`).
pub fn home() -> Option<PathBuf> {
    home_of(Os::current(), |k| std::env::var_os(k))
}

/// The user's folder for data that stays on this computer:
/// `%LOCALAPPDATA%`, `~/Library/Application Support`, or `$XDG_DATA_HOME`
/// (else `~/.local/share`).
pub fn data() -> Option<PathBuf> {
    data_of(Os::current(), |k| std::env::var_os(k))
}

/// The user's folder for settings: `%APPDATA%` on Windows,
/// `$XDG_CONFIG_HOME` or `~/.config` elsewhere. An empty variable counts as
/// not set.
pub fn config() -> Option<PathBuf> {
    config_of(Os::current(), |k| std::env::var_os(k))
}

fn home_of(os: Os, env: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    env(match os {
        Os::Windows => "USERPROFILE",
        _ => "HOME",
    })
    .map(PathBuf::from)
}

fn data_of(os: Os, env: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    let env = |k: &str| env(k).map(PathBuf::from);
    match os {
        Os::Windows => env("LOCALAPPDATA"),
        Os::Macos => env("HOME").map(|h| h.join("Library/Application Support")),
        Os::Linux => env("XDG_DATA_HOME").or_else(|| env("HOME").map(|h| h.join(".local/share"))),
    }
}

fn config_of(os: Os, env: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    let env = |k: &str| env(k).filter(|v| !v.is_empty()).map(PathBuf::from);
    match os {
        Os::Windows => env("APPDATA"),
        _ => env("XDG_CONFIG_HOME").or_else(|| env("HOME").map(|h| h.join(".config"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An environment where each variable in `vars` has its own name as its
    /// value.
    fn env(vars: &'static [&'static str]) -> impl Fn(&str) -> Option<OsString> {
        move |k| vars.contains(&k).then(|| k.into())
    }

    #[test]
    fn each_os_has_its_folders() {
        let all: &[&str] = &["USERPROFILE", "HOME", "LOCALAPPDATA", "APPDATA"];
        let path = |p: &str| Some(PathBuf::from(p));
        assert_eq!(home_of(Os::Windows, env(all)), path("USERPROFILE"));
        assert_eq!(home_of(Os::Macos, env(all)), path("HOME"));
        assert_eq!(home_of(Os::Linux, env(all)), path("HOME"));
        assert_eq!(data_of(Os::Windows, env(all)), path("LOCALAPPDATA"));
        assert_eq!(
            data_of(Os::Macos, env(all)),
            path("HOME/Library/Application Support")
        );
        assert_eq!(data_of(Os::Linux, env(all)), path("HOME/.local/share"));
        assert_eq!(config_of(Os::Windows, env(all)), path("APPDATA"));
        assert_eq!(config_of(Os::Macos, env(all)), path("HOME/.config"));
        assert_eq!(config_of(Os::Linux, env(all)), path("HOME/.config"));
    }

    #[test]
    fn the_xdg_folders_win() {
        let vars: &[&str] = &["HOME", "XDG_DATA_HOME", "XDG_CONFIG_HOME"];
        assert_eq!(data_of(Os::Linux, env(vars)), Some("XDG_DATA_HOME".into()));
        assert_eq!(
            config_of(Os::Linux, env(vars)),
            Some("XDG_CONFIG_HOME".into())
        );
        let empty = |k: &str| Some(OsString::from(if k == "HOME" { "h" } else { "" }));
        assert_eq!(config_of(Os::Linux, empty), Some("h/.config".into()));
    }

    #[test]
    fn no_variable_is_no_folder() {
        for os in [Os::Windows, Os::Macos, Os::Linux] {
            assert_eq!(home_of(os, env(&[])), None);
            assert_eq!(data_of(os, env(&[])), None);
            assert_eq!(config_of(os, env(&[])), None);
        }
    }
}
