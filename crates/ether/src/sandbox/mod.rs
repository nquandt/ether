//! Sandbox groups: the node's sandbox backend, one shape everywhere.
//!
//! A sandbox group makes, finds and deletes sandboxes. It is modelled on the
//! data plane of the Azure Container Apps (ACA) sandbox group: create a
//! sandbox from a spec (image, labels, size, egress policy), destroy, list
//! by label, inspect, and the optional stop and resume, exec, keepalive,
//! `set_egress` and `stage_file`, which [`Capabilities`] reports.
//!
//! - **A group holds no run state.** All it knows about a sandbox is in its
//!   name and labels ([`sandbox_name`], [`labels`]), so any node that can
//!   reach a group can list and delete what another node made.
//! - **One egress policy object** ([`EgressPolicy`]) for every kind: default
//!   deny, allow rules, and header transforms. The local groups apply it with
//!   a small egress proxy in the node ([`egress::EgressProxy`]), so a token
//!   that a transform adds never enters the sandbox.
//! - **The local group, one per machine** ([`LocalGroup`]):
//!   microsandbox ([`msb`]) and host processes ([`host`], no isolation,
//!   tests only), and an ACA sandbox group ([`aca`]) when the node config
//!   names one (`aca`), all against the same trait and the same conformance
//!   suite ([`conformance`]).
//! - **A fake group** ([`fake`]) for the conformance suite in CI and for the
//!   node's own tests.
//! - **The services VM** of a sandbox ([`services_of`]) has the Docker engine
//!   for its agent. [`LocalGroup`] stops, resumes and destroys it together
//!   with its sandbox, so its life is in one place.
//! - **The orphan sweep** ([`sweep`]) deletes sandboxes whose run is gone,
//!   no longer running, or at an older epoch.
//!
//! The run path does not use a group yet: it still starts Pi with bind
//! mounts and stdio ([`crate::harness`]). The runner in the sandbox moves it
//! here. See `docs/design/remote-runner.md`, section 5.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};

pub mod aca;
pub mod conformance;
pub mod egress;
pub mod fake;
pub mod host;
pub mod msb;
pub mod sweep;

pub use crate::harness::SandboxKind;
pub use egress::{Action, EgressPolicy, HeaderTransform, Route, Scheme, Secret};

/// The deployment that made the sandbox.
pub const LABEL_DEPLOYMENT: &str = "ether.deployment";
/// The space of the run. Not in the design's list: the sweep needs it to
/// read the run (see "Sandbox groups" in `docs/decisions.md`).
pub const LABEL_SPACE: &str = "ether.space";
/// The run that the sandbox serves.
pub const LABEL_RUN: &str = "ether.run";
/// The run's lease epoch when the sandbox was made.
pub const LABEL_EPOCH: &str = "ether.epoch";
/// The node that made it.
pub const LABEL_NODE: &str = "ether.node";
/// The backend: `microsandbox`, `host` or `aca`.
pub const LABEL_KIND: &str = "ether.kind";
/// Who the sandbox acts as: `agent:<id>` or `person:<id>` (see
/// [`crate::identity`]). The deployment's record of the binding is the
/// source of truth; the label shows it on the sandbox itself.
pub const LABEL_IDENTITY: &str = "ether.identity";

/// On a services VM: the name of the sandbox that it serves.
pub const LABEL_SERVES: &str = "ether.serves";

/// The end of a services VM's name.
const SERVICES_SUFFIX: &str = "-svc";

/// The services VM of a sandbox: one at most, with a name that is made of
/// the sandbox's. None for a services VM itself.
pub fn services_of(sb: &SandboxRef) -> Option<SandboxRef> {
    if is_services(&sb.name) {
        return None;
    }
    let keep = NAME_MAX - SERVICES_SUFFIX.len();
    let base = match sb.name.len() <= keep {
        true => sb.name.clone(),
        false => {
            let hash = &crate::app::sha256_hex(&sb.name)[..10];
            let cut = sb.name[..keep - hash.len() - 1].trim_end_matches('-');
            format!("{cut}-{hash}")
        }
    };
    Some(SandboxRef {
        name: format!("{base}{SERVICES_SUFFIX}"),
        kind: sb.kind,
    })
}

/// Whether `name` is the name of a services VM.
pub fn is_services(name: &str) -> bool {
    name.ends_with(SERVICES_SUFFIX)
}

/// The longest sandbox name, on every group: a DNS label (63 bytes), which
/// fits microsandbox (128) and the cloud platforms.
pub const NAME_MAX: usize = 63;

/// The name of a run attempt's sandbox: `ether-<deployment>-<run>-e<epoch>`,
/// in lower case with every character but `a-z`, `0-9` and `-` made a `-`.
/// A name over [`NAME_MAX`] is cut and ends with a hash of the whole name,
/// so it stays unique and the same for the same run and epoch.
pub fn sandbox_name(deployment: &str, run: &str, epoch: u64) -> String {
    let full: String = format!("ether-{deployment}-{run}-e{epoch}")
        .chars()
        .map(|c| match c.to_ascii_lowercase() {
            c @ ('a'..='z' | '0'..='9' | '-') => c,
            _ => '-',
        })
        .collect();
    if full.len() <= NAME_MAX {
        return full;
    }
    let hash = &crate::app::sha256_hex(&full)[..10];
    let keep = NAME_MAX - hash.len() - 1;
    format!("{}-{hash}", full[..keep].trim_end_matches('-'))
}

/// The longest label value of the ACA sandbox service.
pub const LABEL_VALUE_MAX: usize = 63;

/// A label value that every group takes: one over [`LABEL_VALUE_MAX`] (a
/// node ID has 64 characters) is cut and ends with a hash of the whole.
pub fn label_value(v: &str) -> String {
    if v.len() <= LABEL_VALUE_MAX {
        return v.to_string();
    }
    let hash = &crate::app::sha256_hex(v)[..10];
    let mut keep = LABEL_VALUE_MAX - hash.len() - 1;
    while !v.is_char_boundary(keep) {
        keep -= 1;
    }
    format!("{}-{hash}", &v[..keep])
}

/// The labels of a run attempt's sandbox.
pub fn labels(
    deployment: &str,
    space: &str,
    run: &str,
    epoch: u64,
    node: &str,
    kind: SandboxKind,
) -> BTreeMap<String, String> {
    BTreeMap::from([
        (LABEL_DEPLOYMENT.into(), deployment.into()),
        (LABEL_SPACE.into(), space.into()),
        (LABEL_RUN.into(), run.into()),
        (LABEL_EPOCH.into(), epoch.to_string()),
        (LABEL_NODE.into(), node.into()),
        (LABEL_KIND.into(), kind_name(kind).into()),
    ])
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

/// What to make.
#[derive(Clone, Debug)]
pub struct SandboxSpec {
    /// [`sandbox_name`]: the same run and epoch give the same name, which
    /// makes `create` idempotent.
    pub name: String,
    /// The image, by digest where the backend takes one.
    pub image: String,
    /// [`labels`], and any others.
    pub labels: BTreeMap<String, String>,
    pub size: Size,
    pub egress: EgressPolicy,
    /// Not secret: a group may show it. A secret goes into a header
    /// transform of `egress` instead.
    pub env: BTreeMap<String, String>,
    /// The command; empty for the image's own (the runner, later).
    pub command: Vec<String>,
    /// Local group only: a folder to give the sandbox read-only at
    /// [`REFERENCE_MOUNT`] (the Git mirror).
    pub reference: Option<PathBuf>,
    /// A disk of its own at a folder, for the backends that have one.
    pub data_disk: Option<DataDisk>,
}

/// An empty disk that goes with its sandbox.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DataDisk {
    pub path: &'static str,
    pub gib: u32,
}

/// Where a sandbox sees [`SandboxSpec::reference`].
pub const REFERENCE_MOUNT: &str = "/ether/mirror";

/// The environment variable that tells a sandbox where its egress proxy is
/// (`http://<host>:<port>`). The runner sends its calls there, with the
/// listener's address in `Host`.
pub const EGRESS_ENV: &str = "ETHER_EGRESS_PROXY";

/// A sandbox of a group.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SandboxRef {
    pub name: String,
    pub kind: SandboxKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SandboxState {
    Starting,
    Running,
    Suspended,
    Stopped,
    /// The group cannot tell. Never read as stopped: the sweep leaves it.
    Unknown,
}

/// What a group knows of a sandbox.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SandboxInfo {
    pub sb: SandboxRef,
    pub labels: BTreeMap<String, String>,
    pub state: SandboxState,
    /// The size as the backend applied it; none where it does not tell.
    pub size: Option<Size>,
    pub image: Option<String>,
}

impl SandboxInfo {
    pub fn label(&self, key: &str) -> Option<&str> {
        self.labels.get(key).map(String::as_str)
    }
    pub fn epoch(&self) -> Option<u64> {
        self.label(LABEL_EPOCH)?.parse().ok()
    }
    /// The sandbox whose life this one has: itself, or for a services VM the
    /// sandbox that it serves.
    pub fn owner(&self) -> &str {
        self.label(LABEL_SERVES).unwrap_or(&self.sb.name)
    }
}

/// What a group can do, from `probe`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Capabilities {
    /// The backends of this group.
    pub kinds: Vec<SandboxKind>,
    /// Images present (by reference and digest) or pullable.
    pub images: Vec<String>,
    /// Slots (local) or the group's cap (cloud).
    pub max_sandboxes: u32,
    /// Every node of the deployment reaches the group (the cloud group).
    /// A local group is its machine's only, and each node sweeps its own.
    pub shared: bool,
    /// The cloud group: a sandbox suspends unless the node calls
    /// `keepalive`. Local: no (keepalive does nothing).
    pub needs_keepalive: bool,
    /// `stop` and `resume` work (pause or suspend).
    pub suspend: bool,
    /// Later, never for correctness.
    pub snapshot: bool,
    pub exec: bool,
    pub set_egress: bool,
    pub stage_file: bool,
    /// A header transform reaches a WebSocket upgrade. Where it does not,
    /// the runner gets its token in the environment (design, section 8).
    pub transform_on_upgrade: bool,
}

/// The result of `exec`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ExecOutput {
    pub code: i32,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum GroupError {
    /// The sandbox is not there.
    #[error("the sandbox is gone")]
    Gone,
    /// The platform is busy (an HTTP 429 on the cloud group). The node
    /// waits `retry_after`, with backoff.
    #[error("rate limited: retry after {retry_after:?}")]
    RateLimited { retry_after: Duration },
    /// The group does not have this operation.
    #[error("not supported: {0}")]
    Unsupported(&'static str),
    /// The group's cap or the platform's quota is reached.
    #[error("quota: {0}")]
    Quota(String),
    #[error("{0}")]
    Other(String),
}

/// A sandbox group: the local one on this machine, or an ACA sandbox group
/// ([`aca::AcaGroup`]). See the module documentation.
#[async_trait::async_trait]
pub trait SandboxGroup: Send + Sync {
    async fn probe(&self) -> Result<Capabilities, GroupError>;
    /// Idempotent per name (run and epoch): a second call returns the same
    /// sandbox. Returns when the sandbox is running.
    async fn create(&self, spec: &SandboxSpec) -> Result<SandboxRef, GroupError>;
    /// Whether a sandbox of `kind` can have a services VM (a Docker engine
    /// for its agent, see [`crate::services`]).
    fn has_services(&self, _kind: SandboxKind) -> bool {
        false
    }
    /// Gets the image of a services VM of `kind`, if it is not there. `tmp`
    /// is a folder for a build.
    async fn services_image(&self, _kind: SandboxKind, _tmp: &Path) -> Result<(), GroupError> {
        Ok(())
    }
    /// No error if the sandbox is gone.
    async fn destroy(&self, sb: &SandboxRef) -> Result<(), GroupError>;
    /// Sandboxes with all of these labels. A state the group cannot read is
    /// `Unknown`, never `Stopped`.
    async fn list(&self, labels: &BTreeMap<String, String>)
    -> Result<Vec<SandboxInfo>, GroupError>;
    async fn inspect(&self, sb: &SandboxRef) -> Result<Option<SandboxInfo>, GroupError>;
    /// Whether a stopped sandbox is known to have run out of memory. False
    /// where the backend does not say why it stopped.
    async fn out_of_memory(&self, _sb: &SandboxRef) -> bool {
        false
    }
    /// Suspend where the backend can (`Capabilities::suspend`).
    async fn stop(&self, _sb: &SandboxRef) -> Result<(), GroupError> {
        Err(GroupError::Unsupported("stop"))
    }
    async fn resume(&self, _sb: &SandboxRef) -> Result<(), GroupError> {
        Err(GroupError::Unsupported("resume"))
    }
    async fn exec(&self, _sb: &SandboxRef, _argv: &[&str]) -> Result<ExecOutput, GroupError> {
        Err(GroupError::Unsupported("exec"))
    }
    /// The cloud group: a no-op exec that resets the idle timer. Local: does
    /// nothing.
    async fn keepalive(&self, _sb: &SandboxRef) -> Result<(), GroupError> {
        Ok(())
    }
    /// How often a run calls `keepalive` on a sandbox of `kind` while it
    /// uses it: well under the group's idle suspend. None: the group does
    /// not suspend an idle sandbox (every local group).
    fn keepalive_every(&self, _kind: SandboxKind) -> Option<Duration> {
        None
    }
    async fn set_egress(&self, _sb: &SandboxRef, _p: &EgressPolicy) -> Result<(), GroupError> {
        Err(GroupError::Unsupported("set_egress"))
    }
    /// How long after `set_egress` the new policy applies for sure. Zero: at
    /// once (the node's own proxy).
    fn egress_settle(&self, _kind: SandboxKind) -> Duration {
        Duration::ZERO
    }
    /// Put a file into a sandbox.
    async fn stage_file(
        &self,
        _sb: &SandboxRef,
        _path: &str,
        _bytes: &[u8],
    ) -> Result<(), GroupError> {
        Err(GroupError::Unsupported("stage_file"))
    }
}

/// Whether `have` holds every label of `want`.
pub fn has_labels(have: &BTreeMap<String, String>, want: &BTreeMap<String, String>) -> bool {
    want.iter().all(|(k, v)| have.get(k) == Some(v))
}

/// The local sandbox group of a machine: one or more backends behind one
/// group. `create` picks the backend by the spec's `ether.kind` label (the
/// first backend if it has none); the other operations go to the backend of
/// the sandbox's kind.
pub struct LocalGroup {
    backends: Vec<(SandboxKind, Arc<dyn SandboxGroup>)>,
    slots: u32,
}

impl LocalGroup {
    pub fn new(backends: Vec<(SandboxKind, Arc<dyn SandboxGroup>)>, slots: u32) -> Self {
        LocalGroup { backends, slots }
    }

    fn backend(&self, kind: SandboxKind) -> Result<&Arc<dyn SandboxGroup>, GroupError> {
        self.backends
            .iter()
            .find(|(k, _)| *k == kind)
            .map(|(_, g)| g)
            .ok_or(GroupError::Unsupported("this kind on this machine"))
    }

    /// The services VM of `sb`, if it has one in the state `is`. One that
    /// cannot be read now is left as it is: the sweep ends it with its
    /// sandbox.
    async fn services_in(
        &self,
        g: &Arc<dyn SandboxGroup>,
        sb: &SandboxRef,
        is: SandboxState,
    ) -> Option<SandboxRef> {
        let svc = services_of(sb)?;
        let info = g.inspect(&svc).await.ok()??;
        (info.state == is).then_some(svc)
    }
}

/// A services VM that did not follow its sandbox. The sandbox goes on.
fn services_failed(svc: &SandboxRef, what: &str, e: &GroupError) {
    eprintln!("[{}] the services VM was not {what}: {e}", svc.name);
}

#[async_trait::async_trait]
impl SandboxGroup for LocalGroup {
    async fn probe(&self) -> Result<Capabilities, GroupError> {
        let mut caps = Capabilities {
            max_sandboxes: self.slots,
            exec: true,
            set_egress: true,
            stage_file: true,
            suspend: true,
            transform_on_upgrade: true,
            ..Capabilities::default()
        };
        let mut any = false;
        let mut last = None;
        for (_, g) in &self.backends {
            match g.probe().await {
                Ok(c) => {
                    any = true;
                    caps.kinds.extend(c.kinds);
                    caps.images.extend(c.images);
                    caps.needs_keepalive |= c.needs_keepalive;
                    // One shared backend (the ACA group) makes the whole
                    // group the leader's to sweep.
                    caps.shared |= c.shared;
                    caps.suspend &= c.suspend;
                    caps.snapshot |= c.snapshot;
                    caps.exec &= c.exec;
                    caps.set_egress &= c.set_egress;
                    caps.stage_file &= c.stage_file;
                    caps.transform_on_upgrade &= c.transform_on_upgrade;
                }
                Err(e) => last = Some(e),
            }
        }
        match (any, last) {
            (false, Some(e)) => Err(e),
            _ => Ok(caps),
        }
    }

    async fn create(&self, spec: &SandboxSpec) -> Result<SandboxRef, GroupError> {
        let kind = match spec.labels.get(LABEL_KIND) {
            Some(k) => kind_of(k).ok_or(GroupError::Unsupported("this kind"))?,
            None => self
                .backends
                .first()
                .map(|(k, _)| *k)
                .ok_or(GroupError::Unsupported("no backend"))?,
        };
        self.backend(kind)?.create(spec).await
    }

    fn has_services(&self, kind: SandboxKind) -> bool {
        self.backend(kind).is_ok_and(|g| g.has_services(kind))
    }

    async fn services_image(&self, kind: SandboxKind, tmp: &Path) -> Result<(), GroupError> {
        self.backend(kind)?.services_image(kind, tmp).await
    }

    async fn destroy(&self, sb: &SandboxRef) -> Result<(), GroupError> {
        let g = self.backend(sb.kind)?;
        let services = async {
            if let Some(svc) = services_of(sb)
                && let Err(e) = g.destroy(&svc).await
            {
                services_failed(&svc, "removed", &e);
            }
        };
        tokio::join!(g.destroy(sb), services).0
    }

    async fn list(
        &self,
        labels: &BTreeMap<String, String>,
    ) -> Result<Vec<SandboxInfo>, GroupError> {
        let mut out = Vec::new();
        for (_, g) in &self.backends {
            out.extend(g.list(labels).await?);
        }
        Ok(out)
    }

    async fn inspect(&self, sb: &SandboxRef) -> Result<Option<SandboxInfo>, GroupError> {
        self.backend(sb.kind)?.inspect(sb).await
    }

    async fn out_of_memory(&self, sb: &SandboxRef) -> bool {
        match self.backend(sb.kind) {
            Ok(g) => g.out_of_memory(sb).await,
            Err(_) => false,
        }
    }

    async fn stop(&self, sb: &SandboxRef) -> Result<(), GroupError> {
        let g = self.backend(sb.kind)?;
        let services = async {
            if let Some(svc) = self.services_in(g, sb, SandboxState::Running).await
                && let Err(e) = g.stop(&svc).await
            {
                services_failed(&svc, "suspended", &e);
            }
        };
        tokio::join!(g.stop(sb), services).0
    }

    async fn resume(&self, sb: &SandboxRef) -> Result<(), GroupError> {
        let g = self.backend(sb.kind)?;
        let services = async {
            if let Some(svc) = self.services_in(g, sb, SandboxState::Suspended).await
                && let Err(e) = g.resume(&svc).await
            {
                services_failed(&svc, "resumed", &e);
            }
        };
        tokio::join!(g.resume(sb), services).0
    }

    async fn exec(&self, sb: &SandboxRef, argv: &[&str]) -> Result<ExecOutput, GroupError> {
        self.backend(sb.kind)?.exec(sb, argv).await
    }

    async fn keepalive(&self, sb: &SandboxRef) -> Result<(), GroupError> {
        self.backend(sb.kind)?.keepalive(sb).await
    }

    fn keepalive_every(&self, kind: SandboxKind) -> Option<Duration> {
        self.backend(kind).ok()?.keepalive_every(kind)
    }

    async fn set_egress(&self, sb: &SandboxRef, p: &EgressPolicy) -> Result<(), GroupError> {
        self.backend(sb.kind)?.set_egress(sb, p).await
    }

    fn egress_settle(&self, kind: SandboxKind) -> Duration {
        self.backend(kind)
            .map_or(Duration::ZERO, |g| g.egress_settle(kind))
    }

    async fn stage_file(
        &self,
        sb: &SandboxRef,
        path: &str,
        bytes: &[u8],
    ) -> Result<(), GroupError> {
        self.backend(sb.kind)?.stage_file(sb, path, bytes).await
    }
}

/// A node's sandbox capacity, in its node record (`nodes/<id>.json` in the
/// referee), for dispatch across local nodes (see [`crate::dispatch`]).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Capacity {
    pub slots: u32,
    pub free: u32,
    /// The kinds of this machine's group, from `probe`.
    pub kinds: Vec<SandboxKind>,
    /// The images it has.
    pub images: Vec<String>,
    /// The node's labels, set by the owner (`labels` in the config).
    pub labels: Vec<String>,
    /// The repositories in its Git mirror cache (none until the cache is
    /// built).
    pub repos: Vec<String>,
    /// The warm sandboxes with no run, and the suspended ones (0 from an
    /// older node). For the System view only.
    #[serde(default)]
    pub idle: u32,
    #[serde(default)]
    pub suspended: u32,
    /// The node does not have its sandbox image yet, so it takes no runs
    /// (never from an older node).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub image_missing: bool,
    /// When the node wrote it (ms since 1970). A record older than 30 s
    /// counts as offline.
    #[serde(default)]
    pub at: u64,
}

/// The images that the local group of `kind` has.
fn images_of(kind: SandboxKind) -> Vec<String> {
    match kind {
        // The ACA group's images are named per create (`public:` or
        // `disk:`); none is advertised.
        SandboxKind::Host | SandboxKind::Aca => Vec::new(),
        SandboxKind::Microsandbox => vec![crate::sandbox_image::reference().to_string()],
    }
}

/// What a node offers runs, from its config alone (before its group's
/// probe answers), or none for a node with no slots.
pub fn configured_capacity(cfg: &crate::NodeConfig) -> Option<Capacity> {
    (cfg.slots > 0).then(|| Capacity {
        slots: cfg.slots as u32,
        free: cfg.slots as u32,
        kinds: vec![cfg.sandbox],
        images: images_of(cfg.sandbox),
        labels: cfg.labels.clone(),
        repos: Vec::new(),
        idle: 0,
        suspended: 0,
        image_missing: cfg.sandbox_image_missing,
        at: 0,
    })
}

/// The local group of this machine for the node config's kind, with the ACA
/// sandbox group of the config's `aca` as a second backend (kind `aca`), or
/// none for a node with no slots.
/// `proxy` is the egress proxy of the local backend.
pub fn local_group(
    cfg: &crate::NodeConfig,
    data_dir: &std::path::Path,
    proxy: Arc<egress::EgressProxy>,
) -> Option<Arc<LocalGroup>> {
    if cfg.slots == 0 {
        return None;
    }
    let mut backends: Vec<(SandboxKind, Arc<dyn SandboxGroup>)> = Vec::new();
    if let Some(b) = local_backend(cfg, data_dir, proxy) {
        backends.push((cfg.sandbox, b));
    }
    if let Some(a) = &cfg.aca {
        match aca::AcaGroup::from_config(a) {
            Ok(g) => backends.push((
                SandboxKind::Aca,
                Arc::new(g.delete_after(crate::kept::delete_after(cfg.sandbox_keep_ms))),
            )),
            Err(e) => eprintln!("the ACA sandbox group: {e}"),
        }
    }
    if backends.is_empty() {
        return None;
    }
    Some(Arc::new(LocalGroup::new(backends, cfg.slots as u32)))
}

/// The backend of the config's own kind (none for `aca`, which comes from
/// the config's `aca`).
fn local_backend(
    cfg: &crate::NodeConfig,
    data_dir: &std::path::Path,
    proxy: Arc<egress::EgressProxy>,
) -> Option<Arc<dyn SandboxGroup>> {
    let backend: Arc<dyn SandboxGroup> = match cfg.sandbox {
        SandboxKind::Host => Arc::new(host::HostGroup::new(
            data_dir.join("sandboxes"),
            proxy,
            cfg.slots as u32,
        )),
        SandboxKind::Microsandbox => Arc::new(msb::MsbGroup::new(
            cfg.msb_home.clone(),
            images_of(SandboxKind::Microsandbox),
            proxy,
            cfg.slots as u32,
        )),
        SandboxKind::Aca => return None,
    };
    Some(backend)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_name_holds_the_deployment_the_run_and_the_epoch() {
        assert_eq!(sandbox_name("dep1", "run_ab", 3), "ether-dep1-run-ab-e3");
        assert_eq!(sandbox_name("Dep", "R.x", 0), "ether-dep-r-x-e0");
    }

    #[test]
    fn a_long_name_is_cut_with_a_hash_and_stays_unique() {
        let dep = "0123456789abcdef0123456789abcdef";
        let a = sandbox_name(dep, "run_0193aabbccd0011223344", 7);
        let b = sandbox_name(dep, "run_0193aabbccd0011223344", 8);
        assert!(a.len() <= NAME_MAX, "{a}");
        assert!(b.len() <= NAME_MAX);
        assert_ne!(a, b);
        assert_eq!(a, sandbox_name(dep, "run_0193aabbccd0011223344", 7));
        assert!(a.starts_with("ether-0123456789abcdef"));
        assert!(
            a.chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        );
    }

    #[test]
    fn a_services_vm_has_a_name_of_its_own_for_each_sandbox() {
        let of = |name: &str| {
            services_of(&SandboxRef {
                name: name.into(),
                kind: SandboxKind::Host,
            })
            .map(|s| s.name)
        };
        assert_eq!(of("ether-d-r-e1").as_deref(), Some("ether-d-r-e1-svc"));
        assert_eq!(of("ether-d-r-e1-svc"), None);
        let (a, b) = (
            "a".repeat(NAME_MAX - 1) + "1",
            "a".repeat(NAME_MAX - 1) + "2",
        );
        let (a, b) = (of(&a).unwrap(), of(&b).unwrap());
        assert!(a.len() <= NAME_MAX && a.ends_with("-svc"), "{a}");
        assert_ne!(a, b);
    }

    /// The services VM sleeps, wakes and goes away with its sandbox, and a
    /// sandbox with none does the same alone.
    #[tokio::test]
    async fn a_services_vm_follows_its_sandbox() {
        let fake = Arc::new(fake::FakeGroup::new(SandboxKind::Host, 8));
        let g = LocalGroup::new(vec![(SandboxKind::Host, fake.clone())], 8);
        let put = |name: &str, serves: Option<&str>| {
            let mut l = labels("d", "s", "r", 1, "n", SandboxKind::Host);
            l.extend(serves.map(|s| (LABEL_SERVES.to_string(), s.to_string())));
            fake.insert(name, l, SandboxState::Running);
            SandboxRef {
                name: name.into(),
                kind: SandboxKind::Host,
            }
        };
        let (a, alone) = (put("a", None), put("b", None));
        let svc = put("a-svc", Some("a"));
        let states = async || {
            let mut all = Vec::new();
            for sb in [&a, &svc, &alone] {
                all.push(g.inspect(sb).await.unwrap().map(|i| i.state));
            }
            all
        };
        let (run, sleep) = (Some(SandboxState::Running), Some(SandboxState::Suspended));
        g.stop(&a).await.unwrap();
        assert_eq!(states().await, [sleep, sleep, run]);
        g.stop(&alone).await.unwrap();
        g.resume(&a).await.unwrap();
        assert_eq!(states().await, [run, run, sleep]);
        g.resume(&alone).await.unwrap();
        // The end of the services VM alone does not touch its sandbox.
        g.destroy(&svc).await.unwrap();
        assert_eq!(states().await, [run, None, run]);
        put("a-svc", Some("a"));
        g.destroy(&a).await.unwrap();
        assert_eq!(states().await, [None, None, run]);
    }

    #[test]
    fn the_labels_name_the_run_attempt() {
        let l = labels("d", "s", "r", 4, "n", SandboxKind::Microsandbox);
        assert_eq!(l[LABEL_DEPLOYMENT], "d");
        assert_eq!(l[LABEL_SPACE], "s");
        assert_eq!(l[LABEL_RUN], "r");
        assert_eq!(l[LABEL_EPOCH], "4");
        assert_eq!(l[LABEL_NODE], "n");
        assert_eq!(l[LABEL_KIND], "microsandbox");
        for k in [
            SandboxKind::Microsandbox,
            SandboxKind::Host,
            SandboxKind::Aca,
        ] {
            assert_eq!(kind_of(kind_name(k)), Some(k));
        }
    }

    #[test]
    fn a_long_label_value_is_cut_and_stays_unique() {
        let (a, b) = (
            format!("{}1", "a".repeat(63)),
            format!("{}2", "a".repeat(63)),
        );
        assert_eq!(label_value(&a).len(), LABEL_VALUE_MAX);
        assert_eq!(label_value(&a), label_value(&a));
        assert_ne!(label_value(&a), label_value(&b));
        assert_eq!(label_value(&label_value(&a)), label_value(&a));
        assert_eq!(label_value("run_1"), "run_1");
    }

    #[test]
    fn a_label_filter_is_a_subset_match() {
        let have = labels("d", "s", "r", 1, "n", SandboxKind::Host);
        assert!(has_labels(&have, &BTreeMap::new()));
        assert!(has_labels(
            &have,
            &BTreeMap::from([(LABEL_RUN.into(), "r".into())])
        ));
        assert!(!has_labels(
            &have,
            &BTreeMap::from([(LABEL_RUN.into(), "x".into())])
        ));
    }
}
