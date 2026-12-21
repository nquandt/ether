//! Request and answer shapes of the data plane, from the published SDK
//! (`azure-containerapps-sandbox` 1.0.0b3). Answers are read leniently:
//! unknown fields are ignored, missing ones take their default, and an
//! unknown state is [`SandboxState::Other`]. Parts of an answer this client
//! does not interpret stay raw JSON.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// A value that may be secret: sent as a plain string, shown as
/// `Secret(..)` in `Debug`.
#[derive(Clone, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct Secret(String);

impl Secret {
    pub fn new(value: impl Into<String>) -> Self {
        Secret(value.into())
    }

    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secret(..)")
    }
}

impl From<String> for Secret {
    fn from(v: String) -> Self {
        Secret(v)
    }
}

impl From<&str> for Secret {
    fn from(v: &str) -> Self {
        Secret(v.into())
    }
}

// ---------------------------------------------------------------- create

/// What a sandbox boots from (`sourcesRef`): exactly one of the fields.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SandboxSource {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub disk_image: Option<DiskImageRef>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snapshot: Option<IdRef>,
}

impl SandboxSource {
    /// A public disk image by name (such as `ubuntu`).
    pub fn public_image(name: impl Into<String>) -> Self {
        SandboxSource {
            disk_image: Some(DiskImageRef {
                id: None,
                name: Some(name.into()),
                is_public: Some(true),
            }),
            snapshot: None,
        }
    }

    /// A disk image of the group, by ID (built from an OCI image, see
    /// [`CreateDiskImage`]).
    pub fn disk_image(id: impl Into<String>) -> Self {
        SandboxSource {
            disk_image: Some(DiskImageRef {
                id: Some(id.into()),
                name: None,
                is_public: None,
            }),
            snapshot: None,
        }
    }

    /// A snapshot, by ID.
    pub fn snapshot(id: impl Into<String>) -> Self {
        SandboxSource {
            disk_image: None,
            snapshot: Some(IdRef { id: id.into() }),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiskImageRef {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_public: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct IdRef {
    pub id: String,
}

/// CPU and memory in Kubernetes units (`"1000m"`, `"2048Mi"`). Required on
/// a create from a disk image: the service has no default there (a 400,
/// "'resources' is required"). It gives the disk 20 GiB when none is set.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Resources {
    pub cpu: String,
    pub memory: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub disk: Option<String>,
}

impl Resources {
    /// 1 core and 2 GiB, the SDK's default and the documented M size.
    pub fn standard() -> Self {
        Resources {
            cpu: "1000m".into(),
            memory: "2048Mi".into(),
            disk: None,
        }
    }
}

/// The body of a create (`CreateSandboxContent`). The service picks the
/// sandbox's ID; there is no client name and no idempotency key, so the
/// labels are how a caller finds a sandbox it may have made.
#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateSandbox {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sources_ref: Option<SandboxSource>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resources: Option<Resources>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub labels: BTreeMap<String, String>,
    /// Environment of the sandbox's main process.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub environment: BTreeMap<String, Secret>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entrypoint: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cmd: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub egress_policy: Option<EgressPolicy>,
    /// A named egress policy of the group, instead of `egress_policy`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub egress_policy_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lifecycle: Option<LifecyclePolicy>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vnet_connection_name: Option<String>,
    /// A sandbox gets every identity of its group unless this narrows it
    /// ([`IdentitySetting::blocked`]).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub identity_settings: Vec<IdentitySetting>,
}

impl CreateSandbox {
    /// A create from `source`, with [`Resources::standard`] unless it is a
    /// snapshot (a snapshot brings its own, and the service takes nothing
    /// but an egress policy with it).
    pub fn new(source: SandboxSource) -> Self {
        let resources = source.snapshot.is_none().then(Resources::standard);
        CreateSandbox {
            sources_ref: Some(source),
            resources,
            ..Default::default()
        }
    }
}

/// When a sandbox suspends and when it is deleted.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LifecyclePolicy {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auto_suspend_policy: Option<AutoSuspendPolicy>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auto_delete_policy: Option<AutoDeletePolicy>,
}

/// Suspend after `interval` seconds with no ingress, exec, shell or file
/// operation (service default: 300 s, memory kept).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AutoSuspendPolicy {
    pub enabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub interval: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mode: Option<SuspendMode>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum SuspendMode {
    Memory,
    Disk,
    None,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AutoDeletePolicy {
    pub enabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delete_interval_in_seconds: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delete_interval_in_days: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trigger: Option<AutoDeleteTrigger>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum AutoDeleteTrigger {
    AfterSuspend,
    AfterCreation,
}

/// Which group identity the sandbox may use, and when.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IdentitySetting {
    /// A user-assigned identity's resource ID or client ID, or the
    /// system-assigned marker.
    pub identity: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lifecycle: Option<IdentityLifecycle>,
}

impl IdentitySetting {
    /// The identity is not available inside the sandbox.
    pub fn blocked(identity: impl Into<String>) -> Self {
        IdentitySetting {
            identity: identity.into(),
            lifecycle: Some(IdentityLifecycle::None),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum IdentityLifecycle {
    None,
    Main,
    All,
}

// ---------------------------------------------------------------- egress

/// An egress policy. With no policy a sandbox reaches anything. Rules are
/// checked in order and the first match wins.
#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EgressPolicy {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_action: Option<Decision>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub traffic_inspection: Option<TrafficInspection>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enforcement_mode: Option<EnforcementMode>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub host_rules: Vec<HostRule>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub rules: Vec<EgressRule>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transport_rules: Option<TransportPolicy>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum Decision {
    Allow,
    Deny,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum TrafficInspection {
    Legacy,
    Partial,
    Full,
    None,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum EnforcementMode {
    Enforced,
    Audit,
}

/// Allow or deny by host glob.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct HostRule {
    pub pattern: String,
    pub action: Decision,
}

/// An HTTP rule: a match and an action.
#[derive(Clone, Debug, Serialize)]
pub struct EgressRule {
    pub name: String,
    #[serde(rename = "match")]
    pub matches: RuleMatch,
    pub action: RuleAction,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RuleMatch {
    pub host: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub methods: Vec<String>,
    /// Omitted: `https` for Allow, Transform and Rewrite, `any` for Deny.
    /// Plain HTTP needs `http` or `any`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scheme: Option<Scheme>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Scheme {
    Http,
    Https,
    Any,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RuleAction {
    #[serde(rename = "type")]
    pub kind: ActionKind,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub headers: Vec<HeaderOp>,
    /// Rewrite: the new host of the request.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    /// Rewrite: the new path.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// Rewrite: the new scheme.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scheme: Option<Scheme>,
    /// Rewrite: how the rewritten request leaves (`Vnet`: through the
    /// group's VNet connection, to a private address).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub routing_mode: Option<RoutingMode>,
}

impl RuleAction {
    /// An action of `kind` with these headers and no rewrite.
    pub fn new(kind: ActionKind, headers: Vec<HeaderOp>) -> RuleAction {
        RuleAction {
            kind,
            headers,
            host: None,
            path: None,
            scheme: None,
            routing_mode: None,
        }
    }
}

/// Where a rewritten request leaves.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum RoutingMode {
    Default,
    Platform,
    Vnet,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum ActionKind {
    Allow,
    Deny,
    Transform,
    Rewrite,
}

/// A header change of a Transform rule. A value from a group secret
/// (`value_ref`) never enters the sandbox.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HeaderOp {
    pub operation: HeaderOperation,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<Secret>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value_ref: Option<HeaderValueRef>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum HeaderOperation {
    Set,
    Insert,
    Remove,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HeaderValueRef {
    pub secret_ref: SecretRef,
}

/// A secret of the sandbox group.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SecretRef {
    pub secret_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub secret_key: Option<String>,
    /// Such as `"Bearer {value}"`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub format: Option<String>,
}

/// Raw TCP and UDP rules by IPv4 CIDR and port.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TransportPolicy {
    pub default_action: ActionKind,
    pub rules: Vec<TransportRule>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct TransportRule {
    pub action: ActionKind,
    pub protocol: Protocol,
    pub destination: String,
    pub port: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum Protocol {
    Tcp,
    Udp,
}

/// A warning the service found in a policy it took.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct PolicyWarning {
    pub code: String,
    pub message: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct EgressAnswer {
    pub validation_warnings: Vec<PolicyWarning>,
}

// ---------------------------------------------------------------- sandbox

/// A sandbox as the service shows it.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Sandbox {
    pub id: String,
    pub labels: BTreeMap<String, String>,
    pub state: SandboxState,
    pub state_details: Option<StateDetails>,
    pub created_at: Option<String>,
    pub region: Option<String>,
    pub resources: Option<Resources>,
    pub snapshot_id: Option<String>,
    pub vnet_connection_name: Option<String>,
    /// The service's "base URL for data plane operations". Not followed by
    /// this client (see the facts document).
    pub management_url: Option<String>,
    /// The outbound addresses of the cluster that hosts the sandbox; they
    /// may change when it resumes.
    pub outbound_ip_addresses: Vec<String>,
    pub sources_ref: Option<serde_json::Value>,
    pub egress_policy: Option<serde_json::Value>,
    pub lifecycle: Option<serde_json::Value>,
    pub identity_settings: Option<serde_json::Value>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
pub enum SandboxState {
    Creating,
    Running,
    Idle,
    Stopping,
    Stopped,
    StopFailed,
    Disabled,
    Failed,
    Deleting,
    /// A state this client does not know, or none.
    #[default]
    #[serde(other)]
    Other,
}

impl SandboxState {
    /// No way back: the SDKs stop waiting on these.
    pub fn is_terminal(self) -> bool {
        matches!(self, SandboxState::Failed | SandboxState::Deleting)
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct StateDetails {
    pub stopped_reason: StoppedReason,
    pub stopped_at: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
pub enum StoppedReason {
    Idle,
    Disabled,
    UserStopped,
    #[default]
    #[serde(other)]
    Other,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct SandboxPage {
    pub value: Vec<Sandbox>,
    pub next_link: Option<String>,
}

// ---------------------------------------------------------------- exec

/// A command line run by a shell (`executeShellCommand`).
#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ShellCommand {
    pub command: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shell: Option<String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub environment: BTreeMap<String, Secret>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub working_directory: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
}

impl ShellCommand {
    pub fn new(command: impl Into<String>) -> Self {
        ShellCommand {
            command: command.into(),
            ..Default::default()
        }
    }
}

/// A program and its arguments, no shell (`executeCommand`).
#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Command {
    pub command: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub environment: BTreeMap<String, Secret>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub working_directory: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
}

/// The result of a finished command. Exec waits for the command to end, for
/// at most [`EXEC_LIMIT`](crate::EXEC_LIMIT).
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ExecResult {
    pub exit_code: i64,
    pub stdout: String,
    pub stderr: String,
    pub execution_time_ms: u64,
}

impl ExecResult {
    /// The service killed the command at its time limit: it answers 200 with
    /// exit code 137 (SIGKILL) after [`EXEC_LIMIT`](crate::EXEC_LIMIT), not
    /// with an error. A command that takes longer belongs in the background
    /// (or, later, the streaming exec).
    pub fn was_cut_off(&self) -> bool {
        self.exit_code == 137 && self.execution_time_ms >= crate::EXEC_LIMIT.as_millis() as u64
    }
}

// ---------------------------------------------------------------- files

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct WriteAnswer {
    pub success: bool,
    pub error: Option<String>,
    pub bytes_written: Option<u64>,
}

// ---------------------------------------------------------------- disk images

/// Build a disk image of the group from an OCI image in a registry.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateDiskImage {
    pub source: DiskImageSource,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub labels: BTreeMap<String, String>,
}

impl CreateDiskImage {
    /// A public image (no registry sign-in).
    pub fn from_registry(image_url: impl Into<String>) -> Self {
        CreateDiskImage {
            source: DiskImageSource {
                kind: "registry".into(),
                image_url: image_url.into(),
            },
            name: None,
            labels: BTreeMap::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiskImageSource {
    pub kind: String,
    pub image_url: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct DiskImage {
    pub id: String,
    pub name: Option<String>,
    pub labels: BTreeMap<String, String>,
    pub status: Option<DiskImageStatus>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct DiskImagePage {
    pub value: Vec<DiskImage>,
    pub next_link: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct DiskImageStatus {
    /// `Ready` or `Succeeded` when usable, `Failed` when not.
    pub state: String,
    pub message: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn secrets_are_sent_but_never_printed() {
        let mut c = ShellCommand::new("env");
        c.environment.insert("TOKEN".into(), Secret::new("s3cr3t"));
        assert!(!format!("{c:?}").contains("s3cr3t"));
        assert_eq!(
            serde_json::to_value(&c).unwrap()["environment"]["TOKEN"],
            "s3cr3t"
        );
    }

    #[test]
    fn a_create_body_has_the_documented_shape() {
        let mut c = CreateSandbox {
            sources_ref: Some(SandboxSource::disk_image("img-1")),
            resources: Some(Resources {
                cpu: "1000m".into(),
                memory: "2048Mi".into(),
                disk: None,
            }),
            lifecycle: Some(LifecyclePolicy {
                auto_suspend_policy: Some(AutoSuspendPolicy {
                    enabled: true,
                    interval: Some(300),
                    mode: Some(SuspendMode::Memory),
                }),
                auto_delete_policy: None,
            }),
            identity_settings: vec![IdentitySetting::blocked("system")],
            egress_policy: Some(EgressPolicy {
                default_action: Some(Decision::Deny),
                rules: vec![EgressRule {
                    name: "home".into(),
                    matches: RuleMatch {
                        host: "10.0.0.4".into(),
                        scheme: Some(Scheme::Http),
                        ..Default::default()
                    },
                    action: RuleAction::new(
                        ActionKind::Transform,
                        vec![HeaderOp {
                            operation: HeaderOperation::Set,
                            name: "Authorization".into(),
                            value: None,
                            value_ref: Some(HeaderValueRef {
                                secret_ref: SecretRef {
                                    secret_id: "run-1".into(),
                                    secret_key: None,
                                    format: Some("Bearer {value}".into()),
                                },
                            }),
                        }],
                    ),
                }],
                ..Default::default()
            }),
            ..Default::default()
        };
        c.labels.insert("ether-run".into(), "r1".into());
        assert_eq!(
            serde_json::to_value(&c).unwrap(),
            json!({
                "sourcesRef": {"diskImage": {"id": "img-1"}},
                "resources": {"cpu": "1000m", "memory": "2048Mi"},
                "labels": {"ether-run": "r1"},
                "egressPolicy": {
                    "defaultAction": "Deny",
                    "rules": [{
                        "name": "home",
                        "match": {"host": "10.0.0.4", "scheme": "http"},
                        "action": {"type": "Transform", "headers": [{
                            "operation": "Set",
                            "name": "Authorization",
                            "valueRef": {"secretRef": {"secretId": "run-1", "format": "Bearer {value}"}}
                        }]}
                    }]
                },
                "lifecycle": {"autoSuspendPolicy": {"enabled": true, "interval": 300, "mode": "Memory"}},
                "identitySettings": [{"identity": "system", "lifecycle": "None"}]
            })
        );
    }

    #[test]
    fn answers_are_read_leniently() {
        let s: Sandbox = serde_json::from_value(json!({
            "id": "sb-1",
            "state": "Hibernating",
            "labels": {"a": "b"},
            "someNewField": 1,
            "stateDetails": {"stoppedReason": "Idle", "stoppedAt": "2026-12-21T00:00:00Z"}
        }))
        .unwrap();
        assert_eq!(s.state, SandboxState::Other);
        assert_eq!(s.state_details.unwrap().stopped_reason, StoppedReason::Idle);
        let s: Sandbox = serde_json::from_value(json!({"id": "sb-2", "state": "Running"})).unwrap();
        assert_eq!(s.state, SandboxState::Running);
    }
}
