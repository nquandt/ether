//! The parts of Ether that differ between Windows, macOS and Linux, behind
//! plain functions. The other crates call these and have no `cfg` for an OS,
//! so their tests on Linux are enough for a pull request; this crate's tests
//! run on every OS when it changes. `.github/scripts/os-boundary.sh` keeps
//! it so.
//!
//! This crate knows nothing of the node: it does not depend on `ether`.

pub mod console;
pub mod files;
pub mod folders;
pub mod memory;
pub mod process;
pub mod service;
pub mod socket;
mod sys;

use std::path::{Path, PathBuf};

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
    /// Install plans build paths of another OS in tests, so they do not use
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

    /// The command of the Pi coding agent, which npm installs.
    pub fn pi_command(self) -> &'static str {
        match self {
            Os::Windows => "pi.cmd",
            _ => "pi",
        }
    }
}
