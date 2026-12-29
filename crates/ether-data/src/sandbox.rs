//! The kinds and the size of a sandbox, as the records name them.

use serde::{Deserialize, Serialize};

/// How a run's harness runs.
#[derive(
    Clone,
    Copy,
    Debug,
    PartialEq,
    Eq,
    Hash,
    PartialOrd,
    Ord,
    serde::Serialize,
    serde::Deserialize,
    utoipa::ToSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum SandboxKind {
    /// A microsandbox microVM per run (the default): `msb run --stream`.
    /// Also what an older config or record means with "docker".
    #[serde(alias = "docker")]
    Microsandbox,
    /// Pi as a plain process on the node, with no sandbox. Only for tests;
    /// the agent can read the node's files. Ether never picks it by itself.
    Host,
    /// A sandbox in an Azure Container Apps sandbox group: only through the
    /// sandbox group (`sandbox::aca`) and the runner. The stdio path of
    /// [`Pi`] does not run on it.
    Aca,
}

/// The label value of a kind.
pub fn kind_name(kind: SandboxKind) -> &'static str {
    match kind {
        SandboxKind::Microsandbox => "microsandbox",
        SandboxKind::Host => "host",
        SandboxKind::Aca => "aca",
    }
}

/// The kind of a label value.
pub fn kind_of(name: &str) -> Option<SandboxKind> {
    match name {
        "microsandbox" => Some(SandboxKind::Microsandbox),
        "host" => Some(SandboxKind::Host),
        "aca" => Some(SandboxKind::Aca),
        _ => None,
    }
}

/// The disk of a sandbox when nobody set a size, in GB: what the Azure service
/// gives, so a project has the same room in each kind.
pub const DISK_GB: u32 = 20;

/// The size of a sandbox. The local default: 2 CPUs, 4 GiB of memory and
/// 512 processes (section 9 of the design).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Size {
    /// CPUs in thousandths (2000 = 2 CPUs).
    pub cpu_milli: u32,
    pub memory_mib: u64,
    /// The disk, where the backend has one; else [`DISK_GB`].
    pub disk_mib: Option<u64>,
    /// A process cap, where the backend has one.
    pub pids: Option<u32>,
}

impl Default for Size {
    fn default() -> Self {
        Size {
            cpu_milli: 2000,
            memory_mib: 4096,
            disk_mib: None,
            pids: Some(512),
        }
    }
}
