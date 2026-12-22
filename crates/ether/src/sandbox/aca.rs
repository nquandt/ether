//! The Azure Container Apps (ACA) sandbox group behind [`SandboxGroup`], on
//! the typed data-plane client of `ether-aca` (design, section 5; the API
//! facts are in `docs/research/aca-sandboxes.md`).
//!
//! - **Names.** The service picks a sandbox's ID and has no client name and
//!   no idempotency key. The group puts [`SandboxSpec::name`] in the label
//!   [`LABEL_NAME`] and finds a sandbox by it. `create` lists by that label
//!   before it creates, and again after an answer that may hide a create
//!   (no answer, a 5xx, an answer it cannot read). When two sandboxes have
//!   the name (two nodes raced, or a retry while the first create was in
//!   flight), it keeps the oldest and deletes the other.
//! - **Running.** `create` returns when the sandbox is `Running`; one that
//!   suspended is resumed. `exec` and `keepalive` resume a sandbox that
//!   auto-suspended first: an exec does not wake it on the service.
//! - **Egress.** [`EgressPolicy`] becomes the sandbox's ACA egress policy
//!   ([`aca_egress`]): the default action, a Transform rule per header
//!   transform and an Allow rule per other route, each with its scheme. A
//!   rule with no scheme matches https only on the service, and the node's
//!   sandbox listener is plain HTTP inside the VNet, so an HTTP route gets
//!   `scheme: http`. The platform matches the host, not the port: a route on
//!   another port than 80 (http) or 443 (https) is refused.
//! - **Identity.** Every sandbox gets the configured identities with
//!   lifecycle `None` (default: the system identity), so the agent gets no
//!   Azure token from the group's identity.
//! - **Errors.** A 404 is `Gone`, a 429 `RateLimited` with its wait, an
//!   error code that names a quota or limit `Quota`, a 405 or 501
//!   `Unsupported`, and the rest `Other` with the client's message (which
//!   never holds a token or a body).

use std::collections::{BTreeMap, HashMap};
use std::sync::Mutex;
use std::time::Duration;

use ether_aca::model::{
    self as m, ActionKind, CreateSandbox, Decision, EgressRule, HeaderOp, HeaderOperation,
    IdentitySetting, Resources, RuleAction, RuleMatch, SandboxSource,
};
use ether_aca::{AcaClient, AcaError, GroupId};
use serde::{Deserialize, Serialize};

use super::*;

/// The label that holds a sandbox's name ([`SandboxSpec::name`]).
pub const LABEL_NAME: &str = "ether.name";

/// The 409 code of a call on a sandbox that another operation holds.
const RESOURCE_LOCKED: &str = "ResourceLocked";

/// The wait for a sandbox's rate-limited call when the service sends no
/// `Retry-After`.
pub const DEFAULT_RETRY_AFTER: Duration = Duration::from_secs(10);

/// The image of a public disk image of the service, such as `public:ubuntu`.
pub const IMAGE_PUBLIC: &str = "public:";
/// The image of a disk image of the group, by its ID: `disk:<id>`.
pub const IMAGE_DISK: &str = "disk:";

/// How the node signs in to the group's data plane.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AcaAuth {
    /// The node's managed identity; `client_id` picks a user-assigned one.
    Managed {
        #[serde(default)]
        client_id: Option<String>,
    },
    /// The Azure CLI's signed-in account: development only.
    Cli,
}

impl Default for AcaAuth {
    fn default() -> Self {
        AcaAuth::Managed { client_id: None }
    }
}

/// The node setting of an ACA sandbox group (`aca` in `config.json`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcaConfig {
    /// The group's ARM resource ID
    /// (`/subscriptions/<sub>/resourceGroups/<rg>/providers/Microsoft.App/sandboxGroups/<name>`).
    pub group: String,
    /// The group's region (such as `centralus`), for the regional data-plane
    /// host. One of `region` and `endpoint` is needed.
    #[serde(default)]
    pub region: Option<String>,
    /// The data-plane host itself (the group's `managementEndpoint`),
    /// instead of `region`.
    #[serde(default)]
    pub endpoint: Option<String>,
    #[serde(default)]
    pub auth: AcaAuth,
    /// The group's VNet connection that each sandbox joins (the route to the
    /// node's sandbox listener). None: no VNet; a sandbox reaches only what
    /// its egress policy allows on the public side.
    #[serde(default)]
    pub vnet_connection: Option<String>,
    /// The most sandboxes this node makes in the group at a time.
    #[serde(default = "default_max_sandboxes")]
    pub max_sandboxes: u32,
    /// The group identities that a sandbox gets with lifecycle `None`.
    #[serde(default = "default_blocked_identities")]
    pub blocked_identities: Vec<String>,
    /// Suspend a sandbox after this many seconds with no exec or file call.
    /// None: 300 s, the service's default, sent explicitly. A run calls
    /// `keepalive` every third of it while it uses the sandbox.
    #[serde(default)]
    pub auto_suspend_secs: Option<u64>,
    /// The sandbox image of runs: an OCI image with `ether-runner` and Node
    /// in it, best pinned by digest
    /// (`ghcr.io/<owner>/ether-sandbox@sha256:<digest>`; the group makes a
    /// disk image of it, see [`AcaGroup`]), or `disk:<id>` or
    /// `public:<name>`. None: no runs on the group.
    #[serde(default)]
    pub image: Option<String>,
    /// The node's sandbox listener as a sandbox of the group reaches it:
    /// `http://<address>:<port>` (on Azure the environment's internal load
    /// balancer, through the group's VNet connection). None: no runs on the
    /// group.
    #[serde(default)]
    pub node_url: Option<String>,
    /// The egress layer on the group: the host name (FQDN) of the
    /// deployment's gateway, as `https://<fqdn>`, `http://<fqdn>` or a bare
    /// `<fqdn>` (https). The platform's egress proxy rewrites each call to a
    /// ruled host (GitHub, Azure DevOps) to it, in the VNet, where the
    /// egress gateway adds the credential; the sandbox clones the real host
    /// URL. A name, not an address: in Azure the gateway is its own
    /// container app with an internal FQDN (a private DNS zone resolves it
    /// in the sandbox subnet), and a Rewrite rule has no port. None (the
    /// default, until it is verified live, see docs/deploy-azure.md): the
    /// sandbox reaches its Git host on the `/git/<run token>/` route.
    #[serde(default)]
    pub egress_gateway: Option<String>,
}

/// What runs on the group need from the setting ([`AcaConfig::runs`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AcaRuns {
    pub image: String,
    /// The listener's host and port as a sandbox reaches them.
    pub host: String,
    pub port: u16,
    /// Where the platform's egress proxy rewrites the ruled hosts' calls
    /// ([`AcaConfig::egress_gateway`]); none: no rewrite.
    pub egress_gateway: Option<Route>,
    /// HTTPS: the gateway app's ingress on its FQDN (design, section 14).
    pub tls: bool,
}

impl AcaRuns {
    /// The runner's URL of the node.
    pub fn runner_url(&self) -> String {
        let scheme = if self.tls { "wss" } else { "ws" };
        match (self.host.contains(':'), self.tls && self.port == 443) {
            (_, true) => format!("{scheme}://{}/runner", self.host),
            (true, false) => format!("{scheme}://[{}]:{}/runner", self.host, self.port),
            (false, false) => format!("{scheme}://{}:{}/runner", self.host, self.port),
        }
    }
}

fn default_max_sandboxes() -> u32 {
    10
}

fn default_blocked_identities() -> Vec<String> {
    vec!["system".into()]
}

impl AcaConfig {
    /// A setting for `group` in `region`, signed in with the managed
    /// identity.
    pub fn new(group: impl Into<String>, region: impl Into<String>) -> Self {
        AcaConfig {
            group: group.into(),
            region: Some(region.into()),
            endpoint: None,
            auth: AcaAuth::default(),
            vnet_connection: None,
            max_sandboxes: default_max_sandboxes(),
            blocked_identities: default_blocked_identities(),
            auto_suspend_secs: None,
            image: None,
            node_url: None,
            egress_gateway: None,
        }
    }

    /// The image and the node's address for runs on the group, or why the
    /// group runs none: a setting is missing or wrong.
    pub fn runs(&self) -> Result<AcaRuns, String> {
        let set = |v: &Option<String>| {
            v.as_deref()
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .map(str::to_string)
        };
        let image = set(&self.image).ok_or(
            "the ACA group has no sandbox image for runs (aca.image, ETHER_ACA_IMAGE: an OCI image with ether-runner, such as ghcr.io/<owner>/ether-sandbox@sha256:<digest>)",
        )?;
        check_image(&image).map_err(|e| e.to_string())?;
        let url = set(&self.node_url).ok_or(
            "the ACA group has no address of the node for its sandboxes (aca.node_url, ETHER_ACA_NODE_URL: https://<gateway app FQDN>, or http://<address>:<port> of the sandbox listener, as a sandbox in the group's VNet reaches it)",
        )?;
        if set(&self.vnet_connection).is_none() {
            return Err("the ACA group has no VNet connection (aca.vnet_connection, ETHER_ACA_VNET_CONNECTION): a sandbox reaches the node's private listener only through it".into());
        }
        let (host, port, tls) = node_address(&url)?;
        let egress_gateway = set(&self.egress_gateway)
            .map(|g| gateway_host(&g))
            .transpose()?;
        Ok(AcaRuns {
            image,
            host,
            port,
            egress_gateway,
            tls,
        })
    }

    /// The data-plane host.
    pub fn endpoint(&self) -> Result<String, String> {
        match (&self.endpoint, &self.region) {
            (Some(e), _) if !e.trim().is_empty() => Ok(e.trim().to_string()),
            (_, Some(r)) if !r.trim().is_empty() => Ok(ether_aca::regional_endpoint(r)),
            _ => Err("the ACA group needs a region or an endpoint".into()),
        }
    }

    /// The data-plane client of this setting.
    pub fn client(&self) -> Result<AcaClient, String> {
        let group = GroupId::parse(&self.group).map_err(|e| e.to_string())?;
        let clock = ether_bucket::token::system_clock();
        let token = match &self.auth {
            AcaAuth::Managed { client_id } => ether_bucket::CachedToken::new(
                ether_aca::auth::managed(
                    client_id.clone().filter(|c| !c.trim().is_empty()),
                    |k| std::env::var(k).ok(),
                    clock.clone(),
                ),
                clock,
            ),
            AcaAuth::Cli => ether_bucket::CachedToken::new(
                ether_aca::auth::AzureCli {
                    clock: clock.clone(),
                },
                clock,
            ),
        };
        AcaClient::new(&self.endpoint()?, &group, token).map_err(|e| e.to_string())
    }
}

/// The settings of an [`AcaGroup`] beyond its client.
#[derive(Clone, Debug)]
pub struct AcaOpts {
    pub max_sandboxes: u32,
    pub vnet_connection: Option<String>,
    pub blocked_identities: Vec<String>,
    pub auto_suspend_secs: Option<u64>,
    /// The group deletes a sandbox this long after it was suspended: the
    /// safety net if no gateway runs. None: it does not.
    pub delete_after: Option<Duration>,
    /// The sandbox image of runs, which the probe makes ready (see
    /// [`AcaConfig::image`]).
    pub image: Option<String>,
    /// The longest wait for a sandbox to be running.
    pub wait: Duration,
    /// The longest wait for a disk image to be ready.
    pub image_wait: Duration,
    /// The time between reads while it waits.
    pub poll: Duration,
}

impl Default for AcaOpts {
    fn default() -> Self {
        AcaOpts {
            max_sandboxes: default_max_sandboxes(),
            vnet_connection: None,
            blocked_identities: default_blocked_identities(),
            auto_suspend_secs: None,
            delete_after: None,
            image: None,
            wait: Duration::from_secs(180),
            image_wait: Duration::from_secs(900),
            poll: Duration::from_secs(2),
        }
    }
}

/// The service's default auto-suspend interval, which the group sends when
/// the setting has none.
pub const DEFAULT_AUTO_SUSPEND_SECS: u64 = 300;

impl AcaOpts {
    /// The auto-suspend interval that a sandbox of the group gets.
    pub fn idle_secs(&self) -> u64 {
        self.auto_suspend_secs
            .filter(|s| *s > 0)
            .unwrap_or(DEFAULT_AUTO_SUSPEND_SECS)
    }

    /// The keepalive period of a run: a third of the auto-suspend
    /// interval, so two calls can be late before the sandbox suspends.
    pub fn keepalive_every(&self) -> Duration {
        Duration::from_secs((self.idle_secs() / 3).max(1))
    }
}

impl From<&AcaConfig> for AcaOpts {
    fn from(c: &AcaConfig) -> Self {
        AcaOpts {
            max_sandboxes: c.max_sandboxes,
            vnet_connection: c.vnet_connection.clone().filter(|v| !v.trim().is_empty()),
            blocked_identities: c.blocked_identities.clone(),
            auto_suspend_secs: c.auto_suspend_secs,
            image: c.image.clone().filter(|v| !v.trim().is_empty()),
            ..AcaOpts::default()
        }
    }
}

/// An ACA sandbox group. See the module documentation.
pub struct AcaGroup {
    client: AcaClient,
    opts: AcaOpts,
    /// Sandbox IDs by name, from creates and reads. A miss, or an ID that is
    /// gone, is looked up by [`LABEL_NAME`].
    ids: Mutex<HashMap<String, String>>,
}

impl AcaGroup {
    pub fn new(client: AcaClient, opts: AcaOpts) -> Self {
        AcaGroup {
            client,
            opts,
            ids: Mutex::new(HashMap::new()),
        }
    }

    /// The group of a node setting.
    pub fn from_config(c: &AcaConfig) -> Result<Self, String> {
        Ok(AcaGroup::new(c.client()?, AcaOpts::from(c)))
    }

    /// Sets [`AcaOpts::delete_after`].
    pub fn delete_after(mut self, after: Option<Duration>) -> Self {
        self.opts.delete_after = after;
        self
    }

    /// Whether the sandboxes join a VNet (and so may reach the node's
    /// private sandbox listener).
    pub fn has_vnet(&self) -> bool {
        self.opts.vnet_connection.is_some()
    }

    fn remember(&self, name: &str, id: &str) {
        self.ids
            .lock()
            .expect("lock")
            .insert(name.to_string(), id.to_string());
    }

    fn forget(&self, name: &str) {
        self.ids.lock().expect("lock").remove(name);
    }

    /// The sandboxes with this name, oldest first.
    async fn by_name(&self, name: &str) -> Result<Vec<m::Sandbox>, GroupError> {
        let mut l = self
            .client
            .list(&[(LABEL_NAME, name)])
            .await
            .map_err(group_error)?;
        l.sort_by(|a, b| (&a.created_at, &a.id).cmp(&(&b.created_at, &b.id)));
        Ok(l)
    }

    /// Keeps the oldest of `found` and deletes the others. Returns the kept
    /// one.
    async fn keep_oldest(
        &self,
        name: &str,
        mut found: Vec<m::Sandbox>,
    ) -> Result<Option<m::Sandbox>, GroupError> {
        if found.is_empty() {
            return Ok(None);
        }
        let keep = found.remove(0);
        for extra in found {
            self.delete_id(&extra.id).await?;
        }
        self.remember(name, &keep.id);
        Ok(Some(keep))
    }

    /// Deletes the sandbox `id`; a gone one is no error. A 409
    /// `ResourceLocked` (another operation on it, such as a racing node's
    /// delete or a create still in flight) is waited out: the sandbox is
    /// read until it is gone or free, then the delete is sent again, within
    /// the create timeout.
    async fn delete_id(&self, id: &str) -> Result<(), GroupError> {
        let deadline = tokio::time::Instant::now() + self.opts.wait;
        loop {
            match self.client.delete(id).await {
                Ok(()) => return Ok(()),
                Err(e) if e.is_not_found() => return Ok(()),
                Err(e) if e.code() == Some(RESOURCE_LOCKED) => {
                    if tokio::time::Instant::now() >= deadline {
                        return Err(group_error(e));
                    }
                    tokio::time::sleep(self.opts.poll).await;
                    match self.client.get(id).await {
                        Err(e) if e.is_not_found() => return Ok(()),
                        Err(e) => return Err(group_error(e)),
                        Ok(_) => {}
                    }
                }
                Err(e) => return Err(group_error(e)),
            }
        }
    }

    /// The ID of the sandbox named `name`, if there is one.
    async fn id_of(&self, name: &str) -> Result<Option<String>, GroupError> {
        if let Some(id) = self.ids.lock().expect("lock").get(name).cloned() {
            return Ok(Some(id));
        }
        let found = self.by_name(name).await?;
        Ok(found.first().map(|s| {
            self.remember(name, &s.id);
            s.id.clone()
        }))
    }

    /// Runs `call` on the sandbox of `sb`. If its remembered ID is gone, the
    /// name is looked up again once (the cache may be stale). `Gone` when
    /// there is no sandbox of that name.
    async fn with_id<T, F, Fut>(&self, sb: &SandboxRef, call: F) -> Result<T, GroupError>
    where
        F: Fn(String) -> Fut,
        Fut: std::future::Future<Output = Result<T, AcaError>>,
    {
        let cached = self.ids.lock().expect("lock").get(&sb.name).cloned();
        if let Some(id) = cached {
            match call(id).await {
                Err(e) if e.is_not_found() => self.forget(&sb.name),
                other => return other.map_err(group_error),
            }
        }
        let id = self.id_of(&sb.name).await?.ok_or(GroupError::Gone)?;
        call(id).await.map_err(group_error)
    }

    /// Waits until the sandbox runs; resumes it if it suspended.
    async fn ensure_running(&self, id: &str) -> Result<m::Sandbox, GroupError> {
        use m::SandboxState as A;
        let mut s = self.client.get(id).await.map_err(group_error)?;
        if s.state == A::Stopping {
            s = self
                .client
                .wait_for_state(
                    id,
                    &[A::Stopped, A::Idle, A::Running],
                    self.opts.wait,
                    self.opts.poll,
                )
                .await
                .map_err(group_error)?;
        }
        match s.state {
            A::Running => return Ok(s),
            A::Stopped | A::Idle => match self.client.resume(id).await {
                Ok(()) => {}
                // Another caller resumed it meanwhile.
                Err(e) if e.code() == Some(CODE_BAD_STATE) => {}
                Err(e) => return Err(group_error(e)),
            },
            _ => {}
        }
        self.client
            .wait_for_state(
                id,
                &[m::SandboxState::Running],
                self.opts.wait,
                self.opts.poll,
            )
            .await
            .map_err(group_error)
    }

    /// The create source of `image`: an OCI image becomes a disk image of
    /// the group, made once and found again by its name.
    async fn source(&self, image: &str) -> Result<SandboxSource, GroupError> {
        let image = image.trim();
        if image.starts_with(IMAGE_PUBLIC) || image.starts_with(IMAGE_DISK) {
            return source_of(image);
        }
        Ok(SandboxSource::disk_image(self.disk_image(image).await?))
    }

    /// The ID of the group's disk image of the OCI image `oci`, ready. One
    /// that is missing (never made, or deleted by the service's auto-delete)
    /// is made from the registry; the service pulls the image itself, so it
    /// must be public.
    pub async fn disk_image(&self, oci: &str) -> Result<String, GroupError> {
        let name = disk_image_name(oci)?;
        let found = self.client.list_disk_images().await.map_err(group_error)?;
        let usable = found
            .into_iter()
            .filter(|d| d.name.as_deref() == Some(name.as_str()))
            .find(|d| disk_state(d) != DiskState::Failed);
        let img = match usable {
            Some(d) => d,
            None => {
                let mut req = m::CreateDiskImage::from_registry(oci);
                req.name = Some(name.clone());
                req.labels
                    .insert(LABEL_KIND.into(), kind_name(SandboxKind::Aca).into());
                self.client
                    .create_disk_image(&req)
                    .await
                    .map_err(group_error)?
            }
        };
        let deadline = tokio::time::Instant::now() + self.opts.image_wait;
        let mut img = img;
        loop {
            match disk_state(&img) {
                DiskState::Ready => return Ok(img.id),
                DiskState::Failed => {
                    let why = img
                        .status
                        .as_ref()
                        .and_then(|s| s.message.clone())
                        .unwrap_or_default();
                    return Err(GroupError::Other(format!(
                        "the disk image {name} of {oci} failed: {why}"
                    )));
                }
                DiskState::Building => {}
            }
            if tokio::time::Instant::now() >= deadline {
                return Err(GroupError::Other(format!(
                    "the disk image {name} of {oci} is not ready after {} s",
                    self.opts.image_wait.as_secs()
                )));
            }
            tokio::time::sleep(self.opts.poll).await;
            img = self
                .client
                .get_disk_image(&img.id)
                .await
                .map_err(group_error)?;
        }
    }

    fn request(
        &self,
        spec: &SandboxSpec,
        source: SandboxSource,
    ) -> Result<CreateSandbox, GroupError> {
        let mut req = CreateSandbox::new(source);
        req.resources = Some(resources_of(&spec.size));
        req.labels = short_labels(&spec.labels);
        req.labels.insert(LABEL_NAME.into(), spec.name.clone());
        req.labels
            .insert(LABEL_KIND.into(), kind_name(SandboxKind::Aca).into());
        req.environment = spec
            .env
            .iter()
            .map(|(k, v)| (k.clone(), m::Secret::new(v.clone())))
            .collect();
        if !spec.command.is_empty() {
            req.cmd = Some(spec.command.clone());
        }
        req.egress_policy = Some(aca_egress(&spec.egress)?);
        req.vnet_connection_name = self.opts.vnet_connection.clone();
        req.identity_settings = self
            .opts
            .blocked_identities
            .iter()
            .map(|i| IdentitySetting::blocked(i.clone()))
            .collect();
        // Always explicit, so the keepalive period of a run is known
        // ([`SandboxGroup::keepalive_every`]), not the service's default.
        req.lifecycle = Some(m::LifecyclePolicy {
            auto_suspend_policy: Some(m::AutoSuspendPolicy {
                enabled: true,
                interval: Some(self.opts.idle_secs()),
                mode: Some(m::SuspendMode::Memory),
            }),
            auto_delete_policy: self.opts.delete_after.map(|d| m::AutoDeletePolicy {
                enabled: true,
                delete_interval_in_seconds: Some(d.as_secs()),
                delete_interval_in_days: None,
                trigger: Some(m::AutoDeleteTrigger::AfterSuspend),
            }),
        });
        Ok(req)
    }

    fn info(&self, s: &m::Sandbox) -> SandboxInfo {
        let name = s
            .labels
            .get(LABEL_NAME)
            .cloned()
            .unwrap_or_else(|| s.id.clone());
        if s.labels.contains_key(LABEL_NAME) {
            self.remember(&name, &s.id);
        }
        SandboxInfo {
            sb: SandboxRef {
                name,
                kind: SandboxKind::Aca,
            },
            labels: s.labels.clone(),
            state: state_of(s),
            size: s.resources.as_ref().and_then(size_of),
            image: s.sources_ref.as_ref().and_then(image_of),
        }
    }
}

#[async_trait::async_trait]
impl SandboxGroup for AcaGroup {
    async fn probe(&self) -> Result<Capabilities, GroupError> {
        // A list that matches nothing: it checks the host, the token and
        // the role at the cost of one read.
        self.client
            .list(&[(LABEL_NAME, "ether-probe")])
            .await
            .map_err(group_error)?;
        // The image of runs is made ready now, so a node that cannot get it
        // says so at start, not at its first run.
        if let Some(image) = &self.opts.image {
            self.source(image).await?;
        }
        Ok(Capabilities {
            kinds: vec![SandboxKind::Aca],
            images: self.opts.image.iter().cloned().collect(),
            max_sandboxes: self.opts.max_sandboxes,
            shared: true,
            needs_keepalive: true,
            suspend: true,
            snapshot: false,
            exec: true,
            set_egress: true,
            stage_file: true,
            // The runner token goes in the runner's environment instead
            // (docs/research/aca-sandboxes.md).
            transform_on_upgrade: false,
        })
    }

    async fn create(&self, spec: &SandboxSpec) -> Result<SandboxRef, GroupError> {
        let sb = SandboxRef {
            name: spec.name.clone(),
            kind: SandboxKind::Aca,
        };
        let req = self.request(spec, self.source(&spec.image).await?)?;
        let existing = self.by_name(&spec.name).await?;
        let id = match self.keep_oldest(&spec.name, existing).await? {
            Some(s) => s.id,
            None => {
                let made = match self.client.create(&req).await {
                    Ok(s) => Some(s.id),
                    // The create may have happened: look before failing.
                    Err(e) if ambiguous(&e) => None,
                    Err(e) => return Err(group_error(e)),
                };
                let found = self.by_name(&spec.name).await?;
                match (self.keep_oldest(&spec.name, found).await?, made) {
                    (Some(kept), _) => kept.id,
                    (None, Some(id)) => {
                        self.remember(&spec.name, &id);
                        id
                    }
                    (None, None) => {
                        return Err(GroupError::Other(
                            "ACA sandbox group: the create got no clear answer and no sandbox with its name is there"
                                .into(),
                        ));
                    }
                }
            }
        };
        self.ensure_running(&id).await?;
        Ok(sb)
    }

    async fn destroy(&self, sb: &SandboxRef) -> Result<(), GroupError> {
        let cached = self.ids.lock().expect("lock").remove(&sb.name);
        let mut ids: Vec<String> = self
            .by_name(&sb.name)
            .await?
            .into_iter()
            .map(|s| s.id)
            .collect();
        if let Some(id) = cached
            && !ids.contains(&id)
        {
            ids.push(id);
        }
        let none = ids.is_empty();
        for id in ids {
            self.delete_id(&id).await?;
        }
        // A sandbox listed without a name goes by its ID (see `info`). Ether's
        // own names are never IDs: the service answers 400 for them.
        if none && !sb.name.starts_with("ether-") && ether_aca_segment_ok(&sb.name) {
            match self.client.delete(&sb.name).await {
                Ok(()) => {}
                Err(e) if e.is_not_found() => {}
                Err(AcaError::BadRequest { .. }) => {}
                Err(e) => return Err(group_error(e)),
            }
        }
        Ok(())
    }

    async fn list(
        &self,
        labels: &BTreeMap<String, String>,
    ) -> Result<Vec<SandboxInfo>, GroupError> {
        let labels = &short_labels(labels);
        let want: Vec<(&str, &str)> = labels
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        let found = self.client.list(&want).await.map_err(group_error)?;
        Ok(found
            .iter()
            // The service filters; this only guards against one that does
            // not.
            .filter(|s| has_labels(&s.labels, labels))
            .map(|s| self.info(s))
            .collect())
    }

    async fn inspect(&self, sb: &SandboxRef) -> Result<Option<SandboxInfo>, GroupError> {
        match self
            .with_id(sb, |id| async move { self.client.get(&id).await })
            .await
        {
            Ok(s) => Ok(Some(self.info(&s))),
            Err(GroupError::Gone) => Ok(None),
            Err(e) => Err(e),
        }
    }

    async fn stop(&self, sb: &SandboxRef) -> Result<(), GroupError> {
        let id = self.id_of(&sb.name).await?.ok_or(GroupError::Gone)?;
        match self.client.stop(&id).await {
            Ok(()) => Ok(()),
            Err(e) if e.is_not_running() => {
                // A stop of a stopped sandbox is done already.
                let s = self.client.get(&id).await.map_err(group_error)?;
                if is_suspended(&s) {
                    Ok(())
                } else {
                    Err(group_error(e))
                }
            }
            Err(e) => {
                if e.is_not_found() {
                    self.forget(&sb.name);
                }
                Err(group_error(e))
            }
        }
    }

    async fn resume(&self, sb: &SandboxRef) -> Result<(), GroupError> {
        let id = self.id_of(&sb.name).await?.ok_or(GroupError::Gone)?;
        match self.client.resume(&id).await {
            Ok(()) => Ok(()),
            Err(e) if e.code() == Some(CODE_BAD_STATE) => {
                // A resume of a running sandbox is done already; one still
                // starting or stopping is waited for.
                self.ensure_running(&id).await.map(drop)
            }
            Err(e) => {
                if e.is_not_found() {
                    self.forget(&sb.name);
                }
                Err(group_error(e))
            }
        }
    }

    async fn exec(&self, sb: &SandboxRef, argv: &[&str]) -> Result<ExecOutput, GroupError> {
        let (program, args) = argv
            .split_first()
            .ok_or_else(|| GroupError::Other("exec: no command".into()))?;
        let cmd = m::Command {
            command: program.to_string(),
            args: args.iter().map(|a| a.to_string()).collect(),
            ..Default::default()
        };
        let id = self.id_of(&sb.name).await?.ok_or(GroupError::Gone)?;
        let r = match self.client.exec(&id, &cmd).await {
            Err(e) if e.is_not_running() => {
                self.ensure_running(&id).await?;
                self.client.exec(&id, &cmd).await
            }
            other => other,
        }
        .map_err(|e| {
            if e.is_not_found() {
                self.forget(&sb.name);
            }
            group_error(e)
        })?;
        if r.was_cut_off() {
            return Err(GroupError::Other(format!(
                "exec: the command ran past the service's limit of {} s and was killed",
                ether_aca::EXEC_LIMIT.as_secs()
            )));
        }
        Ok(ExecOutput {
            code: i32::try_from(r.exit_code).unwrap_or(-1),
            stdout: r.stdout.into_bytes(),
            stderr: r.stderr.into_bytes(),
        })
    }

    async fn keepalive(&self, sb: &SandboxRef) -> Result<(), GroupError> {
        let id = self.id_of(&sb.name).await?.ok_or(GroupError::Gone)?;
        match self.client.keepalive(&id).await {
            Err(e) if e.is_not_running() => {
                self.ensure_running(&id).await?;
                self.client.keepalive(&id).await
            }
            other => other,
        }
        .map_err(|e| {
            if e.is_not_found() {
                self.forget(&sb.name);
            }
            group_error(e)
        })
    }

    fn keepalive_every(&self, _kind: SandboxKind) -> Option<Duration> {
        Some(self.opts.keepalive_every())
    }

    /// A new policy applies 1 to 3 s after the call (measured 2026-12-21).
    fn egress_settle(&self, _kind: SandboxKind) -> Duration {
        Duration::from_secs(4)
    }

    async fn set_egress(&self, sb: &SandboxRef, p: &EgressPolicy) -> Result<(), GroupError> {
        let policy = aca_egress(p)?;
        let policy = &policy;
        self.with_id(sb, |id| async move {
            self.client.set_egress_policy(&id, policy).await.map(drop)
        })
        .await
    }

    async fn stage_file(
        &self,
        sb: &SandboxRef,
        path: &str,
        bytes: &[u8],
    ) -> Result<(), GroupError> {
        self.with_id(sb, |id| async move {
            // The service reads the mode as a decimal number (420 is 0644).
            self.client
                .write_file(&id, path, bytes.to_vec(), Some(0o644))
                .await
                .map(drop)
        })
        .await
    }
}

/// The 409 code of a resume of a sandbox that is not stopped.
const CODE_BAD_STATE: &str = "InvalidSandboxState";

/// A sandbox ID the client would take as a path segment.
fn ether_aca_segment_ok(s: &str) -> bool {
    !s.is_empty()
        && s != "."
        && s != ".."
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '(' | ')'))
}

/// An error after which a create may or may not have happened.
fn ambiguous(e: &AcaError) -> bool {
    match e {
        AcaError::Transport { .. } | AcaError::Decode { .. } => true,
        AcaError::Status { status, .. } => *status >= 500,
        _ => false,
    }
}

/// The trait's error for a client error.
pub fn group_error(e: AcaError) -> GroupError {
    let quota = |code: Option<&str>| {
        code.is_some_and(|c| {
            let c = c.to_ascii_lowercase();
            c.contains("quota") || c.contains("limitexceeded") || c.contains("limitreached")
        })
    };
    match &e {
        AcaError::NotFound { .. } => GroupError::Gone,
        AcaError::RateLimited { retry_after, .. } => GroupError::RateLimited {
            retry_after: retry_after.unwrap_or(DEFAULT_RETRY_AFTER),
        },
        AcaError::Status {
            status: 405 | 501, ..
        } => GroupError::Unsupported("this call on the ACA sandbox group's API version"),
        _ if quota(e.code()) => GroupError::Quota(e.to_string()),
        AcaError::Status { status: 507, .. } => GroupError::Quota(e.to_string()),
        _ => GroupError::Other(e.to_string()),
    }
}

/// Stopped on the service, by a stop or an idle suspend.
fn is_suspended(s: &m::Sandbox) -> bool {
    matches!(
        s.state,
        m::SandboxState::Stopped | m::SandboxState::Idle | m::SandboxState::Stopping
    )
}

fn state_of(s: &m::Sandbox) -> SandboxState {
    use m::SandboxState as A;
    match s.state {
        A::Creating => SandboxState::Starting,
        A::Running => SandboxState::Running,
        A::Idle | A::Stopping | A::Stopped => SandboxState::Suspended,
        A::Disabled | A::Failed | A::Deleting => SandboxState::Stopped,
        A::StopFailed | A::Other => SandboxState::Unknown,
    }
}

/// The source of an image: `public:<name>` or `disk:<id>`.
pub fn source_of(image: &str) -> Result<SandboxSource, GroupError> {
    let image = image.trim();
    if let Some(n) = image.strip_prefix(IMAGE_PUBLIC).filter(|n| !n.is_empty()) {
        return Ok(SandboxSource::public_image(n));
    }
    if let Some(id) = image.strip_prefix(IMAGE_DISK).filter(|n| !n.is_empty()) {
        return Ok(SandboxSource::disk_image(id));
    }
    Err(GroupError::Other(format!(
        "an ACA image is {IMAGE_PUBLIC}<name> (a public disk image) or {IMAGE_DISK}<id> (a disk image of the group), not {image:?}"
    )))
}

/// Whether `image` is an image the group takes: `public:<name>`,
/// `disk:<id>`, or an OCI image (`<registry>/<path>:<tag>` or
/// `<registry>/<path>@sha256:<digest>`).
pub fn check_image(image: &str) -> Result<(), GroupError> {
    let image = image.trim();
    if image.starts_with(IMAGE_PUBLIC) || image.starts_with(IMAGE_DISK) {
        return source_of(image).map(|_| ());
    }
    disk_image_name(image).map(|_| ())
}

/// The name of the group's disk image of an OCI image: its repository's
/// last part and the first 12 hex digits of its digest, or its tag
/// (`ghcr.io/o/ether-sandbox@sha256:3712c565...` gives
/// `ether-sandbox-3712c56507ea`). A tag can move to another image: pin the
/// image by digest so that a new image gets a new disk image.
pub fn disk_image_name(oci: &str) -> Result<String, GroupError> {
    let bad = || {
        GroupError::Other(format!(
            "an ACA image is an OCI image (<registry>/<path>@sha256:<digest> or <registry>/<path>:<tag>), {IMAGE_DISK}<id> or {IMAGE_PUBLIC}<name>, not {oci:?}"
        ))
    };
    if oci.is_empty() || oci.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(bad());
    }
    let (repo, version) = match oci.split_once('@') {
        Some((repo, digest)) => {
            let hex = digest.strip_prefix("sha256:").ok_or_else(bad)?;
            if hex.len() != 64 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
                return Err(bad());
            }
            (repo, hex[..12].to_ascii_lowercase())
        }
        None => {
            let (repo, tag) = oci.rsplit_once(':').ok_or_else(bad)?;
            if repo.contains('@') || tag.contains('/') || tag.is_empty() {
                return Err(bad());
            }
            (repo, tag.to_ascii_lowercase())
        }
    };
    // The registry and a path: `host/name` at least.
    let last = match repo.rsplit_once('/') {
        Some((host, last)) if !host.is_empty() && !last.is_empty() => last,
        _ => return Err(bad()),
    };
    let clean: String = format!("{}-{version}", last.to_ascii_lowercase())
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '.' {
                c
            } else {
                '-'
            }
        })
        .collect();
    let mut name: String = clean.chars().take(63).collect();
    while name.ends_with(['-', '.']) {
        name.pop();
    }
    Ok(name)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DiskState {
    Ready,
    Building,
    Failed,
}

fn disk_state(d: &m::DiskImage) -> DiskState {
    match d.status.as_ref().map(|s| s.state.to_ascii_lowercase()) {
        Some(s) if s == "ready" || s == "succeeded" => DiskState::Ready,
        Some(s) if s == "failed" => DiskState::Failed,
        _ => DiskState::Building,
    }
}

/// The host and port of the node's address for sandboxes,
/// `http://<host>:<port>` (no path).
pub fn node_address(url: &str) -> Result<(String, u16, bool), String> {
    let bad = || {
        format!(
            "the node's address for sandboxes is https://<host>[:<port>] or http://<address>:<port>, not {url:?}"
        )
    };
    let url = url.trim();
    let (rest, tls) = match (url.strip_prefix("https://"), url.strip_prefix("http://")) {
        (Some(r), _) => (r, true),
        (None, Some(r)) => (r, false),
        _ => return Err(bad()),
    };
    let rest = rest.strip_suffix('/').unwrap_or(rest);
    if rest.contains(['/', '?', '#', '@']) {
        return Err(bad());
    }
    let (host, port) = match rest.strip_prefix('[') {
        Some(v6) => match v6.split_once("]:") {
            Some((h, p)) => (h.to_string(), Some(p)),
            None if tls => (v6.strip_suffix(']').ok_or_else(bad)?.to_string(), None),
            None => return Err(bad()),
        },
        None => match rest.rsplit_once(':') {
            Some((h, p)) => (h.to_string(), Some(p)),
            None if tls => (rest.to_string(), None),
            None => return Err(bad()),
        },
    };
    // HTTPS needs no port: 443.
    let port: u16 = match port {
        Some(p) => p.parse().map_err(|_| bad())?,
        None => 443,
    };
    if host.is_empty() || port == 0 {
        return Err(bad());
    }
    Ok((host.to_ascii_lowercase(), port, tls))
}

/// The egress gateway's host name (FQDN) for the ACA Rewrite rules:
/// `https://<fqdn>`, `http://<fqdn>` or a bare `<fqdn>` (https), on the
/// scheme's own port. No IP address and no port: a Rewrite rule names a host
/// only, and the gateway is found by name in the VNet.
pub fn gateway_host(v: &str) -> Result<Route, String> {
    let bad = || {
        format!(
            "the egress gateway is the host name (FQDN) of the deployment's gateway, such as https://gateway.internal.example, not {v:?}"
        )
    };
    let v = v.trim();
    let (scheme, rest) = match v.split_once("://") {
        Some(("https", r)) => (Scheme::Https, r),
        Some(("http", r)) => (Scheme::Http, r),
        Some(_) => return Err(bad()),
        None => (Scheme::Https, v),
    };
    let host = rest.strip_suffix('/').unwrap_or(rest).to_ascii_lowercase();
    let label_ok = |l: &str| {
        !l.is_empty()
            && l.len() <= 63
            && !l.starts_with('-')
            && !l.ends_with('-')
            && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    };
    let labels: Vec<&str> = host.split('.').collect();
    if host.len() > 253
        || labels.len() < 2
        || !labels.iter().all(|l| label_ok(l))
        || host.parse::<std::net::Ipv4Addr>().is_ok()
        || labels
            .last()
            .is_some_and(|l| l.bytes().all(|b| b.is_ascii_digit()))
    {
        return Err(bad());
    }
    Ok(match scheme {
        Scheme::Https => Route::https(host, 443),
        Scheme::Http => Route::http(host, 80),
    })
}

/// The image of a sandbox's `sourcesRef`, in the form of [`source_of`].
fn image_of(v: &serde_json::Value) -> Option<String> {
    let d = &v["diskImage"];
    if let Some(id) = d["id"].as_str().filter(|s| !s.is_empty()) {
        return Some(format!("{IMAGE_DISK}{id}"));
    }
    d["name"]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(|n| format!("{IMAGE_PUBLIC}{n}"))
}

fn resources_of(s: &Size) -> Resources {
    Resources {
        cpu: format!("{}m", s.cpu_milli),
        memory: format!("{}Mi", s.memory_mib),
        disk: s.disk_mib.map(|d| format!("{d}Mi")),
    }
}

/// The size of the service's resources (`"1000m"` or `"1"`, `"2048Mi"` or
/// `"2Gi"`); none if a value has another form.
fn size_of(r: &Resources) -> Option<Size> {
    let cpu = r.cpu.trim();
    let cpu_milli = match cpu.strip_suffix('m') {
        Some(n) => n.parse().ok()?,
        None => {
            let c: f64 = cpu.parse().ok()?;
            (c * 1000.0).round() as u32
        }
    };
    Some(Size {
        cpu_milli,
        memory_mib: mib(&r.memory)?,
        disk_mib: r.disk.as_deref().and_then(mib),
        pids: None,
    })
}

fn mib(v: &str) -> Option<u64> {
    let v = v.trim();
    if let Some(n) = v.strip_suffix("Mi") {
        return n.parse().ok();
    }
    if let Some(n) = v.strip_suffix("Gi") {
        return n.parse::<u64>().ok().map(|g| g * 1024);
    }
    None
}

/// The labels with values that the service takes: it refuses one over 63
/// characters [seen live, 2026-12-21].
fn short_labels(labels: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    labels
        .iter()
        .map(|(k, v)| (k.clone(), super::label_value(v)))
        .collect()
}

/// The ACA egress policy of an [`EgressPolicy`]: the default action, a
/// Transform rule per header transform, then an Allow rule per route that
/// no transform covers. Each rule names its scheme: with none the service
/// matches https only.
///
/// The service's HTTP rules match the host, not the port, and only ports 80
/// and 443 go through its proxy. A route on another port (the node's
/// sandbox listener, 4748) becomes a TCP transport rule to its IPv4 address
/// instead [seen live, 2026-12-21: with `defaultAction: Deny` and no
/// transport rule the port is refused; with a transport rule it connects,
/// and every other address and port is dropped, 80 and 443 included]. So a
/// transport route takes no header (the proxy does not see the traffic), a
/// deny policy cannot mix it with HTTP routes, and its host must be an IPv4
/// address.
pub fn aca_egress(p: &EgressPolicy) -> Result<m::EgressPolicy, GroupError> {
    p.validate().map_err(GroupError::Other)?;
    let standard = |r: &Route| {
        matches!(
            (r.scheme, r.port),
            (Scheme::Http, 80) | (Scheme::Https, 443)
        )
    };
    let matcher = |r: &Route| RuleMatch {
        host: r.host.trim_matches(['[', ']']).to_ascii_lowercase(),
        scheme: Some(match r.scheme {
            Scheme::Http => m::Scheme::Http,
            Scheme::Https => m::Scheme::Https,
        }),
        ..Default::default()
    };
    if p.transform.iter().any(|t| !standard(&t.route)) {
        return Err(GroupError::Unsupported(
            "a header on an ACA egress route on another port than 80 (http) or 443 (https)",
        ));
    }
    let mut transport = Vec::new();
    for r in p.allow.iter().filter(|r| !standard(r)) {
        let ip: std::net::Ipv4Addr = r.host.parse().map_err(|_| {
            GroupError::Unsupported(
                "an ACA egress route on another port than 80 or 443 needs an IPv4 address",
            )
        })?;
        transport.push(m::TransportRule {
            action: ActionKind::Allow,
            protocol: m::Protocol::Tcp,
            destination: format!("{ip}/32"),
            port: r.port,
        });
    }
    let http_routes = p.allow.iter().any(standard) || !p.transform.is_empty();
    if !transport.is_empty() && http_routes && p.default == Action::Deny {
        return Err(GroupError::Unsupported(
            "an ACA deny policy with routes on ports 80 or 443 and on other ports",
        ));
    }
    // One Transform rule per route, with all its headers: the first rule
    // that matches wins on the service.
    let mut transforms: Vec<(&Route, Vec<HeaderOp>)> = Vec::new();
    for t in &p.transform {
        let op = HeaderOp {
            operation: HeaderOperation::Set,
            name: t.header.clone(),
            value: Some(m::Secret::new(t.value.expose())),
            value_ref: None,
        };
        match transforms.iter_mut().find(|(r, _)| **r == t.route) {
            Some((_, ops)) => ops.push(op),
            None => transforms.push((&t.route, vec![op])),
        }
    }
    let mut rules = Vec::new();
    // The ruled hosts: a Rewrite rule each, to the gateway's host name, with the
    // sandbox's egress key and the host set by the platform (a value that
    // the sandbox sent under these names is overwritten), and the
    // sandbox's own `Authorization` removed. The node's egress gateway adds
    // the credential (see `crate::egress_gw`).
    if let Some(to) = &p.ruled_to {
        let key = p.key.as_ref().ok_or(GroupError::Other(
            "ruled hosts need the sandbox's egress key".into(),
        ))?;
        if !standard(to) || gateway_host(&to.host).is_err() {
            return Err(GroupError::Unsupported(
                "the ACA egress rewrite goes to the gateway's host name (FQDN) on the scheme's own port (aca.egress_gateway, ETHER_ACA_EGRESS_GATEWAY)",
            ));
        }
        for (i, host) in p
            .ruled
            .iter()
            .filter(|h| !p.bypass.iter().any(|b| b.eq_ignore_ascii_case(h)))
            .enumerate()
        {
            let set = |name: &str, value: &str| HeaderOp {
                operation: HeaderOperation::Set,
                name: name.into(),
                value: Some(m::Secret::new(value)),
                value_ref: None,
            };
            let mut action = RuleAction::new(
                ActionKind::Rewrite,
                vec![
                    set(crate::egress_gw::KEY_HEADER, key.expose()),
                    // A pattern (`*.visualstudio.com`) as it is: the
                    // gateway takes the host from the request then.
                    set(crate::egress_gw::HOST_HEADER, host),
                    HeaderOp {
                        operation: HeaderOperation::Remove,
                        name: "Authorization".into(),
                        value: None,
                        value_ref: None,
                    },
                ],
            );
            action.host = Some(to.host.clone());
            action.scheme = Some(match to.scheme {
                Scheme::Http => m::Scheme::Http,
                Scheme::Https => m::Scheme::Https,
            });
            action.routing_mode = Some(m::RoutingMode::Vnet);
            rules.push(EgressRule {
                name: format!("ether-ruled-{i}"),
                matches: RuleMatch {
                    host: host.to_ascii_lowercase(),
                    scheme: Some(m::Scheme::Https),
                    ..Default::default()
                },
                action,
            });
        }
    }
    for (i, (route, headers)) in transforms.iter().enumerate() {
        rules.push(EgressRule {
            name: format!("ether-transform-{i}"),
            matches: matcher(route),
            action: RuleAction::new(ActionKind::Transform, headers.clone()),
        });
    }
    let mut n = 0;
    for route in p.allow.iter().filter(|r| standard(r)) {
        if transforms.iter().any(|(r, _)| *r == route) {
            continue;
        }
        rules.push(EgressRule {
            name: format!("ether-allow-{n}"),
            matches: matcher(route),
            action: RuleAction::new(ActionKind::Allow, Vec::new()),
        });
        n += 1;
    }
    let default = match p.default {
        Action::Allow => ActionKind::Allow,
        Action::Deny => ActionKind::Deny,
    };
    Ok(m::EgressPolicy {
        default_action: Some(match p.default {
            Action::Allow => Decision::Allow,
            Action::Deny => Decision::Deny,
        }),
        // A Rewrite needs the request, so the platform opens the TLS. The
        // service takes `Partial` only with a default Allow and no Allow
        // rule (a 400 otherwise), so an allow list needs `Full`.
        traffic_inspection: p.ruled_to.is_some().then_some(m::TrafficInspection::Full),
        rules,
        transport_rules: (!transport.is_empty()).then_some(m::TransportPolicy {
            default_action: default,
            rules: transport,
        }),
        ..Default::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_disk_image_is_named_for_its_oci_image() {
        let d = format!("sha256:{}", "3712c56507eab1fb".repeat(4));
        assert_eq!(
            disk_image_name(&format!("ghcr.io/o/ether-sandbox@{d}")).unwrap(),
            "ether-sandbox-3712c56507ea"
        );
        assert_eq!(
            disk_image_name("ghcr.io/o/ether-sandbox:pi-1.5.2").unwrap(),
            "ether-sandbox-pi-1.5.2"
        );
        assert_eq!(
            disk_image_name("registry.example:5000/a/b/Ether_Box:V1").unwrap(),
            "ether-box-v1"
        );
        for bad in [
            "",
            "ether-sandbox",
            "ether-sandbox:1",
            "ghcr.io/o/ether-sandbox",
            "ghcr.io/o/ether-sandbox@sha256:12",
            "ghcr.io/o/ether sandbox:1",
            "registry.example:5000/a/b",
        ] {
            assert!(disk_image_name(bad).is_err(), "{bad}");
        }
        assert!(check_image("public:ubuntu").is_ok());
        assert!(check_image("disk:img-1").is_ok());
        assert!(check_image("disk:").is_err());
    }

    #[test]
    fn the_node_address_is_https_or_http_with_a_port() {
        assert_eq!(
            node_address("http://10.0.0.9:4748").unwrap(),
            ("10.0.0.9".to_string(), 4748, false)
        );
        assert_eq!(
            node_address("http://Node.Internal:80/").unwrap(),
            ("node.internal".to_string(), 80, false)
        );
        assert_eq!(
            node_address("http://[fd00::9]:4748").unwrap(),
            ("fd00::9".to_string(), 4748, false)
        );
        // The gateway app's FQDN over HTTPS: 443 by default.
        assert_eq!(
            node_address("https://ether-gateway.example.internal").unwrap(),
            ("ether-gateway.example.internal".to_string(), 443, true)
        );
        assert_eq!(
            node_address("https://10.0.0.9:4748").unwrap(),
            ("10.0.0.9".to_string(), 4748, true)
        );
        for bad in [
            "10.0.0.9:4748",
            "ftp://10.0.0.9:4748",
            "https://",
            "https://gw.example/runner",
            "http://10.0.0.9",
            "http://10.0.0.9:0",
            "http://10.0.0.9:4748/runner",
            "http://u@10.0.0.9:4748",
        ] {
            assert!(node_address(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_egress_gateway_is_a_host_name_without_a_port() {
        assert_eq!(
            gateway_host("gateway.internal.example").unwrap(),
            Route::https("gateway.internal.example", 443)
        );
        assert_eq!(
            gateway_host("https://GW.Internal.Example/").unwrap(),
            Route::https("gw.internal.example", 443)
        );
        assert_eq!(
            gateway_host("http://gw.internal.example").unwrap(),
            Route::http("gw.internal.example", 80)
        );
        for bad in [
            "10.0.0.4",
            "http://10.0.0.4",
            "http://10.0.0.4:80",
            "gw.internal.example:4748",
            "https://gw.internal.example/gw",
            "[fd00::4]",
            "gateway",
            "ws://gw.internal.example",
            "u@gw.internal.example",
            "",
        ] {
            assert!(gateway_host(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn runs_need_the_image_the_address_and_the_vnet() {
        let mut c = AcaConfig::new(
            "/subscriptions/s/resourceGroups/r/providers/Microsoft.App/sandboxGroups/g",
            "centralus",
        );
        assert!(c.runs().unwrap_err().contains("aca.image"));
        c.image = Some(format!(
            "ghcr.io/o/ether-sandbox@sha256:{}",
            "ab".repeat(32)
        ));
        assert!(c.runs().unwrap_err().contains("aca.node_url"));
        c.node_url = Some("http://10.0.0.9:4748".into());
        assert!(c.runs().unwrap_err().contains("aca.vnet_connection"));
        c.vnet_connection = Some("default".into());
        let r = c.runs().unwrap();
        assert_eq!(r.runner_url(), "ws://10.0.0.9:4748/runner");
        c.node_url = Some("https://ether-gateway.example.internal".into());
        let r = c.runs().unwrap();
        assert!(r.tls);
        assert_eq!(
            r.runner_url(),
            "wss://ether-gateway.example.internal/runner"
        );
        // The setting reads from config.json with the new fields left out.
        let old: AcaConfig =
            serde_json::from_value(json!({"group": c.group, "region": "centralus"})).unwrap();
        assert_eq!(old.image, None);
        assert_eq!(old.node_url, None);
    }

    #[test]
    fn the_policy_names_the_scheme_of_every_rule() {
        let node = Route::http("10.0.0.4", 80);
        let p = EgressPolicy::only(node.clone()).with_header(
            node,
            "X-Ether-Runner",
            Secret::new("tok"),
        );
        let mut p = p;
        p.allow.push(Route::https("feed.example", 443));
        let v = serde_json::to_value(aca_egress(&p).unwrap()).unwrap();
        assert_eq!(
            v,
            json!({
                "defaultAction": "Deny",
                "rules": [
                    {"name": "ether-transform-0",
                     "match": {"host": "10.0.0.4", "scheme": "http"},
                     "action": {"type": "Transform", "headers": [
                        {"operation": "Set", "name": "X-Ether-Runner", "value": "tok"}]}},
                    {"name": "ether-allow-0",
                     "match": {"host": "feed.example", "scheme": "https"},
                     "action": {"type": "Allow"}}
                ]
            })
        );
        // The value never shows in Debug output.
        assert!(!format!("{:?}", aca_egress(&p).unwrap()).contains("tok"));
        let deny = serde_json::to_value(aca_egress(&EgressPolicy::deny_all()).unwrap()).unwrap();
        assert_eq!(deny, json!({"defaultAction": "Deny"}));
    }

    #[test]
    fn a_route_on_another_port_is_a_transport_rule() {
        let p = EgressPolicy::only(Route::http("10.0.0.4", 4748));
        let body = serde_json::to_value(aca_egress(&p).unwrap()).unwrap();
        assert_eq!(
            body,
            json!({
                "defaultAction": "Deny",
                "transportRules": {
                    "defaultAction": "Deny",
                    "rules": [{"action": "Allow", "protocol": "Tcp", "destination": "10.0.0.4/32", "port": 4748}]
                }
            })
        );
        // A name, a header, or a mix with HTTP routes under deny: refused.
        let p = EgressPolicy::only(Route::https("x.example", 80));
        assert!(matches!(aca_egress(&p), Err(GroupError::Unsupported(_))));
        let r = Route::http("10.0.0.4", 4748);
        let p =
            EgressPolicy::only(r.clone()).with_header(r, "Authorization", Secret::new("Bearer t"));
        assert!(matches!(aca_egress(&p), Err(GroupError::Unsupported(_))));
        let mut p = EgressPolicy::only(Route::http("10.0.0.4", 4748));
        p.allow.push(Route::https("x.example", 443));
        assert!(matches!(aca_egress(&p), Err(GroupError::Unsupported(_))));
    }

    #[test]
    fn images_sizes_and_states_map_both_ways() {
        let s = source_of("public:ubuntu").unwrap();
        assert_eq!(
            image_of(&serde_json::to_value(&s).unwrap()).as_deref(),
            Some("public:ubuntu")
        );
        let s = source_of("disk:img-1").unwrap();
        assert_eq!(
            image_of(&serde_json::to_value(&s).unwrap()).as_deref(),
            Some("disk:img-1")
        );
        assert!(source_of("ghcr.io/x/y:1").is_err());
        assert!(source_of("public:").is_err());

        let size = Size {
            cpu_milli: 1000,
            memory_mib: 2048,
            disk_mib: Some(20480),
            pids: Some(512),
        };
        let r = resources_of(&size);
        assert_eq!((r.cpu.as_str(), r.memory.as_str()), ("1000m", "2048Mi"));
        assert_eq!(size_of(&r), Some(Size { pids: None, ..size }));
        let r = Resources {
            cpu: "0.5".into(),
            memory: "1Gi".into(),
            disk: None,
        };
        assert_eq!(
            size_of(&r).map(|s| (s.cpu_milli, s.memory_mib)),
            Some((500, 1024))
        );
        assert_eq!(
            size_of(&Resources {
                cpu: "x".into(),
                memory: "1Gi".into(),
                disk: None
            }),
            None
        );

        let sb = |state: &str| -> m::Sandbox {
            serde_json::from_value(json!({"id": "a", "state": state})).unwrap()
        };
        assert_eq!(state_of(&sb("Running")), SandboxState::Running);
        assert_eq!(state_of(&sb("Creating")), SandboxState::Starting);
        assert_eq!(state_of(&sb("Stopped")), SandboxState::Suspended);
        assert_eq!(state_of(&sb("Failed")), SandboxState::Stopped);
        assert_eq!(state_of(&sb("Hibernating")), SandboxState::Unknown);
    }

    #[test]
    fn client_errors_map_to_the_trait() {
        let (what, detail) = (String::from("x"), String::new());
        let code = |c: &str| c.to_string();
        assert_eq!(
            group_error(AcaError::NotFound {
                what: what.clone(),
                code: code("SandboxNotFound"),
                detail: detail.clone()
            }),
            GroupError::Gone
        );
        assert!(matches!(
            group_error(AcaError::BadRequest {
                what: what.clone(),
                code: code("QuotaExceeded"),
                detail: detail.clone()
            }),
            GroupError::Quota(_)
        ));
        assert!(matches!(
            group_error(AcaError::Conflict {
                what: what.clone(),
                code: code("SandboxNotRunning"),
                detail: detail.clone()
            }),
            GroupError::Other(_)
        ));
        assert!(matches!(
            group_error(AcaError::Status {
                what: what.clone(),
                status: 501,
                detail: detail.clone()
            }),
            GroupError::Unsupported(_)
        ));
        assert_eq!(
            group_error(AcaError::RateLimited {
                what: "x".into(),
                retry_after: Some(Duration::from_secs(7)),
                detail: String::new()
            }),
            GroupError::RateLimited {
                retry_after: Duration::from_secs(7)
            }
        );
        assert_eq!(
            group_error(AcaError::RateLimited {
                what: "x".into(),
                retry_after: None,
                detail: String::new()
            }),
            GroupError::RateLimited {
                retry_after: DEFAULT_RETRY_AFTER
            }
        );
    }

    #[test]
    fn the_setting_reads_with_defaults() {
        let c: AcaConfig = serde_json::from_value(json!({
            "group": "/subscriptions/s/resourceGroups/r/providers/Microsoft.App/sandboxGroups/g",
            "region": "centralus"
        }))
        .unwrap();
        assert_eq!(c.auth, AcaAuth::Managed { client_id: None });
        assert_eq!(c.max_sandboxes, 10);
        assert_eq!(c.blocked_identities, vec!["system".to_string()]);
        assert_eq!(
            c.endpoint().unwrap(),
            "https://management.centralus.azuredevcompute.io"
        );
        let c: AcaConfig = serde_json::from_value(json!({
            "group": "/subscriptions/s/resourceGroups/r/providers/Microsoft.App/sandboxGroups/g",
            "endpoint": "https://example.test",
            "auth": {"kind": "managed", "client_id": "cid"}
        }))
        .unwrap();
        assert_eq!(c.endpoint().unwrap(), "https://example.test");
        assert!(c.client().is_ok());
        let c: AcaConfig =
            serde_json::from_value(json!({"group": "g", "auth": {"kind": "cli"}})).unwrap();
        assert_eq!(c.auth, AcaAuth::Cli);
        assert!(c.endpoint().is_err());
        assert!(c.client().is_err());
    }
}
