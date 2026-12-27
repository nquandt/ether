//! What a project sets for its sandboxes: a setup command after the install
//! of the tools, CPU, memory and disk, and Docker for the agent. The deployment has the limits:
//! they count when a person saves the project, and again when a run starts.

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::harness::SandboxKind;
use crate::sandbox::{DISK_GB, Size};

/// The longest setup command.
pub const MAX_COMMAND: usize = 4000;
/// The time limit of a setup command that sets none.
pub const SETUP_MINUTES: u32 = 10;

/// The sandbox settings of a project. A value that is not there: Ether's own.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ProjectSandbox {
    /// A shell command that each new sandbox runs after the clone and the
    /// install of the tools, before the agent begins. It runs in the
    /// repository's folder (with several, in the folder above them), with
    /// the rights of the run.
    #[serde(default)]
    pub setup: Option<String>,
    /// Its time limit; 10 minutes with none.
    #[serde(default)]
    pub setup_minutes: Option<u32>,
    #[serde(default)]
    pub cpus: Option<u32>,
    #[serde(default)]
    pub memory_gb: Option<u32>,
    /// 20 GB with none.
    #[serde(default)]
    pub disk_gb: Option<u32>,
    /// Whether the agent can use Docker; with none, it can. The engine has a
    /// VM of its own, which starts at the first use ([`crate::services`]).
    #[serde(default)]
    pub docker: Option<bool>,
    /// The CPUs of that VM; 2 with none.
    #[serde(default)]
    pub docker_cpus: Option<u32>,
    /// The memory of that VM, for all containers together; 4 GB with none.
    #[serde(default)]
    pub docker_memory_gb: Option<u32>,
}

/// The most that a project may set. Of the deployment.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct SandboxLimits {
    pub cpus: u32,
    pub memory_gb: u32,
    pub disk_gb: u32,
    pub setup_minutes: u32,
}

impl Default for SandboxLimits {
    fn default() -> Self {
        SandboxLimits {
            cpus: 4,
            memory_gb: 8,
            disk_gb: 50,
            setup_minutes: 30,
        }
    }
}

/// More memory or disk than the project has, for the runs of one thread: a
/// person asked for it after a run failed (see [`crate::failure`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct MoreRoom {
    #[serde(default)]
    pub memory_gb: Option<u32>,
    #[serde(default)]
    pub disk_gb: Option<u32>,
}

impl SandboxLimits {
    /// The limits as an owner may set them.
    pub fn check(&self) -> Result<(), String> {
        for (name, v, most) in [
            ("CPUs", self.cpus, 64),
            ("GB of memory", self.memory_gb, 512),
            ("GB of disk", self.disk_gb, 2048),
            ("minutes for the setup command", self.setup_minutes, 120),
        ] {
            if v == 0 || v > most {
                return Err(format!("the limit for {name} is from 1 to {most}"));
            }
        }
        Ok(())
    }
}

impl ProjectSandbox {
    /// The settings as Ether keeps them, or why they are not allowed.
    pub fn checked(mut self, limits: &SandboxLimits) -> Result<ProjectSandbox, String> {
        self.setup = self
            .setup
            .map(|c| c.replace("\r\n", "\n").trim().to_string())
            .filter(|c| !c.is_empty());
        if let Some(c) = &self.setup {
            if c.chars().count() > MAX_COMMAND {
                return Err(format!(
                    "the setup command has at most {MAX_COMMAND} characters"
                ));
            }
            if c.contains('\0') {
                return Err("the setup command has a character that a shell cannot read".into());
            }
        }
        for (name, v, most) in [
            ("CPUs", self.cpus, limits.cpus),
            ("GB of memory", self.memory_gb, limits.memory_gb),
            ("GB of disk", self.disk_gb, limits.disk_gb),
            ("CPUs for Docker", self.docker_cpus, limits.cpus),
            (
                "GB of memory for Docker",
                self.docker_memory_gb,
                limits.memory_gb,
            ),
            (
                "minutes for the setup command",
                self.setup_minutes,
                limits.setup_minutes,
            ),
        ] {
            if v.is_some_and(|v| v == 0 || v > most) {
                return Err(format!(
                    "a project has from 1 to {most} {name}: that is the limit of this deployment"
                ));
            }
        }
        Ok(self)
    }

    /// The time limit of the setup command.
    pub fn setup_limit_ms(&self, limits: &SandboxLimits) -> u64 {
        let min = self.setup_minutes.unwrap_or(SETUP_MINUTES);
        u64::from(min.clamp(1, limits.setup_minutes.max(1))) * 60_000
    }

    /// The size of the VM of the Docker engine; none: no Docker. The limits
    /// count for it as for a sandbox.
    pub fn docker_size(&self, limits: &SandboxLimits) -> Option<Size> {
        let own = ProjectSandbox {
            cpus: self.docker_cpus,
            memory_gb: self.docker_memory_gb,
            ..Default::default()
        };
        self.docker.unwrap_or(true).then(|| Size {
            disk_mib: None,
            pids: None,
            ..own.size(None, limits)
        })
    }

    /// The size of a sandbox: what the project sets, or more of it for a
    /// thread that asked, and never above the limits, which may be lower now
    /// than when the project was saved.
    pub fn size(&self, more: Option<&MoreRoom>, limits: &SandboxLimits) -> Size {
        let own = Size::default();
        let own_gb = (own.memory_mib / 1024) as u32;
        let cpus = self.cpus.unwrap_or(own.cpu_milli / 1000);
        let memory = self
            .memory_gb
            .unwrap_or(own_gb)
            .max(more.and_then(|m| m.memory_gb).unwrap_or(0));
        let disk = self.disk_gb.max(more.and_then(|m| m.disk_gb));
        let disk = disk.or((limits.disk_gb < DISK_GB).then_some(limits.disk_gb));
        Size {
            cpu_milli: cpus.clamp(1, limits.cpus.max(1)) * 1000,
            memory_mib: u64::from(memory.clamp(1, limits.memory_gb.max(1))) * 1024,
            disk_mib: disk.map(|d| u64::from(d.clamp(1, limits.disk_gb.max(1))) * 1024),
            pids: own.pids,
        }
    }
}

/// Whether a sandbox of `kind` has a memory and a disk of its own.
pub fn has_size(kind: SandboxKind) -> bool {
    kind != SandboxKind::Host
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_project_stays_inside_the_limits() {
        let l = SandboxLimits::default();
        let set = |f: fn(&mut ProjectSandbox)| {
            let mut p = ProjectSandbox::default();
            f(&mut p);
            p.checked(&l)
        };
        assert_eq!(
            set(|p| p.setup = Some(" dotnet restore\r\nx \n".into()))
                .unwrap()
                .setup
                .as_deref(),
            Some("dotnet restore\nx")
        );
        assert_eq!(set(|p| p.setup = Some("  ".into())).unwrap().setup, None);
        assert!(set(|p| p.setup = Some("x".repeat(MAX_COMMAND + 1))).is_err());
        assert!(set(|p| p.memory_gb = Some(8)).is_ok());
        let e = set(|p| p.memory_gb = Some(9)).unwrap_err();
        assert!(e.contains("from 1 to 8 GB of memory"), "{e}");
        assert!(set(|p| p.cpus = Some(0)).is_err());
        assert!(set(|p| p.disk_gb = Some(51)).is_err());
        assert!(set(|p| p.setup_minutes = Some(31)).is_err());
        let e = set(|p| p.docker_memory_gb = Some(9)).unwrap_err();
        assert!(e.contains("from 1 to 8 GB of memory for Docker"), "{e}");
    }

    #[test]
    fn docker_is_there_if_the_project_does_not_turn_it_off() {
        let mut l = SandboxLimits::default();
        let mut p = ProjectSandbox::default();
        let s = p.docker_size(&l).unwrap();
        assert_eq!((s.cpu_milli, s.memory_mib), (2000, 4096));
        p.docker_memory_gb = Some(6);
        assert_eq!(p.docker_size(&l).unwrap().memory_mib, 6144);
        l.memory_gb = 3;
        assert_eq!(p.docker_size(&l).unwrap().memory_mib, 3072, "the limit");
        p.docker = Some(false);
        assert_eq!(p.docker_size(&l), None);
    }

    #[test]
    fn a_run_starts_inside_the_limits_of_now() {
        let mut l = SandboxLimits::default();
        let mut p = ProjectSandbox::default();
        assert_eq!(p.size(None, &l), Size::default(), "as before the settings");
        p.cpus = Some(4);
        p.memory_gb = Some(6);
        p.disk_gb = Some(30);
        let s = p.size(None, &l);
        assert_eq!(
            (s.cpu_milli, s.memory_mib, s.disk_mib),
            (4000, 6144, Some(30720))
        );
        let more = MoreRoom {
            memory_gb: Some(64),
            disk_gb: None,
        };
        assert_eq!(p.size(Some(&more), &l).memory_mib, 8192, "the limit");
        l.memory_gb = 2;
        l.cpus = 1;
        l.disk_gb = 10;
        let s = p.size(Some(&more), &l);
        assert_eq!((s.cpu_milli, s.memory_mib), (1000, 2048));
        assert_eq!(s.disk_mib, Some(10240));
        let none = ProjectSandbox::default().size(None, &l);
        assert_eq!(none.disk_mib, Some(10240), "below the usual size");
        assert_eq!(p.setup_limit_ms(&l), 600_000);
        p.setup_minutes = Some(20);
        l.setup_minutes = 5;
        assert_eq!(p.setup_limit_ms(&l), 300_000);
        l.setup_minutes = 0;
        assert!(l.check().is_err());
        assert!(SandboxLimits::default().check().is_ok());
    }
}
