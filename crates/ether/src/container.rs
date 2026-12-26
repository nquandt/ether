//! Container mode: the node as the main process of a container (for
//! example an Azure Container App), started with `ether node run
//! --container` or `ETHER_CONTAINER=1`.
//!
//! - **The image is the version.** The node never updates itself
//!   ([`crate::update::Supervisor::Image`]); the Updates page says that a
//!   redeploy with a newer image tag updates it.
//! - **No service install.** The platform starts and restarts the node.
//! - **Settings from the environment.** `config.json` is written from the
//!   `ETHER_*` variables at every start ([`config_from_env`]), so the app's
//!   settings in the template are the only source. The data folder is
//!   `ETHER_DATA` (the image sets `/var/lib/ether`), on the container's own
//!   disk: SQLite never runs on a network share.
//! - **The node key from a secret store.** With `ETHER_KEYVAULT_URL` the
//!   node reads its key (and its membership) from Azure Key Vault with its
//!   managed identity before it starts ([`KeyVault`], [`load_node_secrets`]).
//! - **Logs** go to stdout and stderr only, which the platform collects.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use ether_bucket::entra::{self, ManagedEndpoint};
use ether_bucket::token::{BoxFut, Clock, TokenSource, system_clock};
use ether_bucket::{CachedToken, Location};

use crate::config::{NetworkKind, NodeConfig};
use crate::sandbox::aca::{AcaAuth, AcaConfig};
use crate::step_files::CheckpointKey;

/// Turns container mode on (`1`, `true`, `yes`).
pub const ENV_CONTAINER: &str = "ETHER_CONTAINER";
/// The data folder of the node.
pub const ENV_DATA: &str = "ETHER_DATA";
/// The data folder that the server image uses.
pub const IMAGE_DATA_DIR: &str = "/var/lib/ether";

/// The Key Vault API version of a secret read.
pub const KEY_VAULT_API: &str = "7.4";
/// The default name of the node key's secret.
pub const DEFAULT_NODE_KEY_SECRET: &str = "ether-node-key";
/// The default name of the secret with the key for saved secret files. The
/// template makes it.
pub const DEFAULT_CHECKPOINT_KEY_SECRET: &str = "ether-checkpoint-key";
/// The default name of the membership's secret.
pub const DEFAULT_MEMBERSHIP_SECRET: &str = "ether-node-membership";

/// A lookup of an environment variable; empty counts as unset.
pub trait Env: Fn(&str) -> Option<String> {}
impl<F: Fn(&str) -> Option<String>> Env for F {}

/// The process environment, with empty values left out.
pub fn process_env(k: &str) -> Option<String> {
    std::env::var(k).ok().filter(|v| !v.trim().is_empty())
}

fn get(env: &impl Env, k: &str) -> Option<String> {
    env(k)
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

fn number<T: std::str::FromStr>(env: &impl Env, k: &str) -> Result<Option<T>, String> {
    get(env, k)
        .map(|n| n.parse().map_err(|_| format!("{k} is {n}: give a number")))
        .transpose()
}

/// Whether container mode is on: the flag, or `ETHER_CONTAINER`.
pub fn enabled(flag: bool, env: &impl Env) -> bool {
    flag || get(env, ENV_CONTAINER)
        .is_some_and(|v| matches!(v.to_ascii_lowercase().as_str(), "1" | "true" | "yes"))
}

/// The data folder from `ETHER_DATA`, if set.
pub fn data_dir(env: &impl Env) -> Option<PathBuf> {
    get(env, ENV_DATA).map(PathBuf::from)
}

/// The node config of a container, from the environment:
///
/// | Variable | Default |
/// | --- | --- |
/// | `ETHER_REFEREE` | required: an `azure+https://…` or `s3+https://…` location |
/// | `ETHER_BUCKET` | the referee |
/// | `ETHER_SPACES` | `default` (comma-separated) |
/// | `ETHER_NETWORK` | `public` (or `direct`) |
/// | `ETHER_HTTP` | `0.0.0.0:4747` |
/// | `ETHER_BASE_URL` | from `ETHER_HTTP` |
/// | `ETHER_GATEWAY_HTTP` | loopback (comma-separated addresses) |
/// | `ETHER_SLOTS` | `0`: no runs (the container has no sandbox driver of its own; runs need the ACA group) |
/// | `ETHER_SANDBOX_WARM_MS` | `900000`: a sandbox stays up for 15 min after each turn (0: not) |
/// | `ETHER_SANDBOX_KEEP_MS` | `172800000`: then it stays suspended for 48 h (0: not) |
/// | `ETHER_SANDBOX_KEPT_MAX` | the most suspended sandboxes per node: 20 on the ACA group |
/// | `ETHER_SANDBOX_TYPING_MS` | `120000`: a sandbox starts when a person begins to type, and waits 2 min for the message (0: not) |
/// | `ETHER_AUDIT_DAYS` | `0`: the audit records stay for ever; `365`: for 365 days |
/// | `ETHER_WEB` | `web/dist` next to the program |
/// | `ETHER_ACA_GROUP` | none: the ACA sandbox group's ARM resource ID (the node setting `aca`) |
/// | `ETHER_ACA_REGION` | none: the group's region; this or `ETHER_ACA_ENDPOINT` with a group |
/// | `ETHER_ACA_ENDPOINT` | none: the group's data-plane endpoint (`managementEndpoint`) |
/// | `ETHER_ACA_CLIENT_ID` | `ETHER_AZURE_CLIENT_ID`, else the system identity |
/// | `ETHER_ACA_VNET_CONNECTION` | none: the group's VNet connection for each sandbox |
/// | `ETHER_ACA_IMAGE` | none: the sandbox image of runs (an OCI image with `ether-runner`, pinned by digest) |
/// | `ETHER_ACA_NODE_URL` | none: the gateway's stable name as a sandbox reaches it: `https://<gateway app FQDN>` (or `http://<address>:<port>`) |
/// | `ETHER_ROLES` | `control,gateway`: `control` (web and API), `gateway` (owns runs), or both |
/// | `ETHER_EGRESS_FEEDS` | none: the package hosts that sandboxes may read: presets and hosts, comma-separated (see [`crate::feeds`]) |
/// | `ETHER_EGRESS_ADO_FEEDS` | none: the private Azure Artifacts feeds that sandboxes may read as their run's identity: `<org>/<project>/<feed>`, `<org>/<feed>` or `<org>`, comma-separated (see [`crate::ado_feeds`]) |
/// | `ETHER_EGRESS_GITHUB` | `on`: the public GitHub repositories that sandboxes may read: `on`, `off`, or owners and repositories, comma-separated (see [`crate::github_public`]) |
/// | `ETHER_CHECKPOINT_KEY` | a key derived from the Entra token key, else the Key Vault secret `ether-checkpoint-key`, else the key of another node; with none, secret files (`.env` and such) are not in the checkpoints. Base64 of 32 random bytes (see [`crate::checkpoint_key`]) |
/// | `ETHER_SEAL_STORE` | `on` with a key from a setting or Key Vault: the store in the bucket is encrypted. `off` keeps a clear store clear (see [`crate::store_key`]) |
/// | `ETHER_ENTRA_*` | none: enterprise sign-in with Microsoft Entra ID (see [`crate::entra_sign_in::EntraConfig::from_env`]) |
///
/// With an ACA group the node's sandbox kind is `aca`: its runs go to the
/// group (when `ETHER_SLOTS` is above 0 and the group has what runs need).
pub fn config_from_env(env: &impl Env) -> Result<NodeConfig, String> {
    let referee: Location = get(env, "ETHER_REFEREE")
        .ok_or("container mode needs ETHER_REFEREE: the location of the referee (azure+https://… or s3+https://…)")?
        .parse()
        .map_err(|e| format!("ETHER_REFEREE: {e}"))?;
    let bucket = get(env, "ETHER_BUCKET")
        .map(|b| {
            b.parse::<Location>()
                .map_err(|e| format!("ETHER_BUCKET: {e}"))
        })
        .transpose()?;
    for (name, loc) in [
        ("ETHER_REFEREE", Some(&referee)),
        ("ETHER_BUCKET", bucket.as_ref()),
    ] {
        if let Some(Location::Folder(_)) = loc {
            return Err(format!(
                "{name} is a folder: in a container the store must be in a cloud bucket, or it is lost with the container"
            ));
        }
    }
    let spaces: Vec<String> = get(env, "ETHER_SPACES")
        .unwrap_or_else(|| crate::config::DEFAULT_SPACE.into())
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    let network = match get(env, "ETHER_NETWORK").as_deref() {
        None | Some("public") => NetworkKind::Public,
        Some("direct") => NetworkKind::Direct,
        Some(other) => return Err(format!("ETHER_NETWORK is {other}: give public or direct")),
    };
    let mut cfg = NodeConfig::new(referee, spaces, network);
    cfg.bucket = bucket;
    cfg.make_checkpoint_key = false;
    cfg.http = get(env, "ETHER_HTTP").unwrap_or_else(|| "0.0.0.0:4747".into());
    cfg.base_url = get(env, "ETHER_BASE_URL").map(|u| u.trim_end_matches('/').to_string());
    cfg.gateway_http = get(env, "ETHER_GATEWAY_HTTP").map(|g| {
        g.split(',')
            .map(|a| a.trim().to_string())
            .filter(|a| !a.is_empty())
            .collect()
    });
    cfg.slots = match get(env, "ETHER_SLOTS") {
        None => 0,
        Some(n) => n
            .parse()
            .map_err(|_| format!("ETHER_SLOTS is {n}: give a number"))?,
    };
    if let Some(n) = number(env, "ETHER_SANDBOX_WARM_MS")? {
        cfg.sandbox_warm_ms = n;
    }
    if let Some(n) = number(env, "ETHER_SANDBOX_KEEP_MS")? {
        cfg.sandbox_keep_ms = n;
    }
    if let Some(n) = number(env, "ETHER_SANDBOX_TYPING_MS")? {
        cfg.sandbox_typing_ms = n;
    }
    cfg.sandbox_kept_max = number(env, "ETHER_SANDBOX_KEPT_MAX")?;
    if let Some(n) = number(env, "ETHER_AUDIT_DAYS")? {
        cfg.audit_days = n;
    }
    cfg.web = get(env, "ETHER_WEB").map(PathBuf::from);
    cfg.aca = aca_from_env(env)?;
    cfg.egress.packages = "none".into();
    if let Some(f) = get(env, "ETHER_EGRESS_FEEDS") {
        cfg.egress.feeds =
            crate::feeds::parse(&f).map_err(|e| format!("ETHER_EGRESS_FEEDS: {e}"))?;
    }
    if let Some(f) = get(env, "ETHER_EGRESS_ADO_FEEDS") {
        cfg.egress.ado_feeds =
            crate::ado_feeds::parse(&f).map_err(|e| format!("ETHER_EGRESS_ADO_FEEDS: {e}"))?;
    }
    if let Some(g) = get(env, "ETHER_EGRESS_GITHUB") {
        cfg.egress.github = crate::github_public::PublicGithub::parse(&g)
            .map_err(|e| format!("ETHER_EGRESS_GITHUB: {e}"))?;
    }
    cfg.entra = crate::entra_sign_in::EntraConfig::from_env(env)?;
    if let Some(r) = get(env, "ETHER_ROLES") {
        cfg.roles = crate::config::Roles::parse(&r).map_err(|e| format!("ETHER_ROLES: {e}"))?;
    }
    if cfg.aca.is_some() {
        cfg.sandbox = crate::harness::SandboxKind::Aca;
    }
    Ok(cfg)
}

/// The `aca` node setting from the `ETHER_ACA_*` variables: none without
/// `ETHER_ACA_GROUP`. A container signs in to the group with its managed
/// identity (never the Azure CLI).
fn aca_from_env(env: &impl Env) -> Result<Option<AcaConfig>, String> {
    const OTHERS: [&str; 6] = [
        "ETHER_ACA_REGION",
        "ETHER_ACA_ENDPOINT",
        "ETHER_ACA_CLIENT_ID",
        "ETHER_ACA_VNET_CONNECTION",
        "ETHER_ACA_IMAGE",
        "ETHER_ACA_NODE_URL",
    ];
    let Some(group) = get(env, "ETHER_ACA_GROUP") else {
        if let Some(var) = OTHERS.iter().find(|v| get(env, v).is_some()) {
            return Err(format!(
                "{var} is set but ETHER_ACA_GROUP is not: give the sandbox group's resource ID"
            ));
        }
        return Ok(None);
    };
    if !group.starts_with("/subscriptions/") || !group.contains("/sandboxGroups/") {
        return Err(format!(
            "ETHER_ACA_GROUP is {group}: give the group's resource ID (/subscriptions/<sub>/resourceGroups/<rg>/providers/Microsoft.App/sandboxGroups/<name>)"
        ));
    }
    let region = get(env, "ETHER_ACA_REGION");
    let endpoint = get(env, "ETHER_ACA_ENDPOINT");
    if region.is_none() && endpoint.is_none() {
        return Err(
            "ETHER_ACA_GROUP needs ETHER_ACA_REGION or ETHER_ACA_ENDPOINT (the template's sandboxGroupEndpoint)"
                .into(),
        );
    }
    let mut aca = AcaConfig::new(group, region.clone().unwrap_or_default());
    aca.region = region;
    aca.endpoint = endpoint;
    aca.auth = AcaAuth::Managed {
        client_id: get(env, "ETHER_ACA_CLIENT_ID").or_else(|| get(env, "ETHER_AZURE_CLIENT_ID")),
    };
    aca.vnet_connection = get(env, "ETHER_ACA_VNET_CONNECTION");
    aca.image = get(env, "ETHER_ACA_IMAGE");
    aca.node_url = get(env, "ETHER_ACA_NODE_URL");
    aca.egress_gateway = get(env, "ETHER_ACA_EGRESS_GATEWAY");
    if let Some(g) = &aca.egress_gateway {
        crate::sandbox::aca::gateway_host(g)
            .map_err(|e| format!("ETHER_ACA_EGRESS_GATEWAY: {e}"))?;
    }
    // A value that is set is checked now; a missing one only means no runs
    // (the start says so).
    if let Some(image) = &aca.image {
        crate::sandbox::aca::check_image(image).map_err(|e| format!("ETHER_ACA_IMAGE: {e}"))?;
    }
    if let Some(url) = &aca.node_url {
        crate::sandbox::aca::node_address(url).map_err(|e| format!("ETHER_ACA_NODE_URL: {e}"))?;
    }
    Ok(Some(aca))
}

/// Where the node's secrets are in Key Vault.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyVaultSettings {
    /// `https://<vault>.vault.azure.net`, without a trailing slash.
    pub url: String,
    /// The secret that holds the node key: its 32 bytes in base64.
    pub node_key: String,
    /// The secret that holds the membership from `ether owner sign`.
    pub membership: String,
    /// The secret that holds the key for saved secret files.
    pub checkpoint_key: String,
}

impl KeyVaultSettings {
    /// From `ETHER_KEYVAULT_URL`, `ETHER_KEYVAULT_NODE_KEY`,
    /// `ETHER_KEYVAULT_MEMBERSHIP` and `ETHER_KEYVAULT_CHECKPOINT_KEY`. None
    /// when no vault is set.
    pub fn from_env(env: &impl Env) -> Result<Option<Self>, String> {
        let Some(url) = get(env, "ETHER_KEYVAULT_URL") else {
            return Ok(None);
        };
        let url = url.trim_end_matches('/').to_string();
        check_vault_url(&url)?;
        let name = |var: &str, default: &str| -> Result<String, String> {
            let n = get(env, var).unwrap_or_else(|| default.into());
            check_secret_name(&n).map_err(|e| format!("{var}: {e}"))?;
            Ok(n)
        };
        Ok(Some(KeyVaultSettings {
            url,
            node_key: name("ETHER_KEYVAULT_NODE_KEY", DEFAULT_NODE_KEY_SECRET)?,
            membership: name("ETHER_KEYVAULT_MEMBERSHIP", DEFAULT_MEMBERSHIP_SECRET)?,
            checkpoint_key: name(
                "ETHER_KEYVAULT_CHECKPOINT_KEY",
                DEFAULT_CHECKPOINT_KEY_SECRET,
            )?,
        }))
    }
}

/// A vault URL is HTTPS; plain HTTP only on loopback (a test).
pub(crate) fn check_vault_url(url: &str) -> Result<(), String> {
    let loopback = ["http://127.0.0.1:", "http://localhost:", "http://[::1]:"];
    if url.starts_with("https://") || loopback.iter().any(|p| url.starts_with(p)) {
        Ok(())
    } else {
        Err(format!(
            "ETHER_KEYVAULT_URL is {url}: give https://<vault>.vault.azure.net"
        ))
    }
}

/// Key Vault secret names: 1 to 127 letters, digits and `-`.
pub(crate) fn check_secret_name(n: &str) -> Result<(), String> {
    if !n.is_empty() && n.len() <= 127 && n.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
        Ok(())
    } else {
        Err(format!(
            "{n:?} is not a Key Vault secret name (letters, digits and -)"
        ))
    }
}

/// A store of named secrets. Key Vault in a deployment, a fake in tests.
pub trait SecretStore: Send + Sync {
    /// The value of a secret; `None` when there is no such secret.
    fn secret<'a>(&'a self, name: &'a str) -> BoxFut<'a, Result<Option<String>, String>>;
}

/// Azure Key Vault, read with an Entra token.
pub struct KeyVault {
    http: reqwest::Client,
    url: String,
    token: CachedToken,
}

impl KeyVault {
    /// A vault at `url` with tokens from `source`.
    pub fn new(url: &str, source: impl TokenSource + 'static, clock: Clock) -> Self {
        KeyVault {
            http: http_client(),
            url: url.trim_end_matches('/').to_string(),
            token: CachedToken::new(source, clock),
        }
    }

    /// A vault read with the managed identity of the Azure resource the node
    /// runs on: `IDENTITY_ENDPOINT` and `IDENTITY_HEADER` on Container Apps,
    /// else IMDS. `ETHER_AZURE_CLIENT_ID` picks a user-assigned identity.
    pub fn managed(url: &str, env: &impl Env) -> Self {
        let clock = system_clock();
        let source = entra::Managed {
            http: http_client(),
            endpoint: ManagedEndpoint::from_env(|k: &str| get(env, k)),
            client_id: get(env, "ETHER_AZURE_CLIENT_ID"),
            resource: Some(entra::KEY_VAULT_RESOURCE.into()),
            clock: clock.clone(),
        };
        KeyVault::new(url, source, clock)
    }
}

fn http_client() -> reqwest::Client {
    reqwest::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(5))
        .timeout(std::time::Duration::from_secs(15))
        .build()
        .expect("the HTTP client builds")
}

impl SecretStore for KeyVault {
    fn secret<'a>(&'a self, name: &'a str) -> BoxFut<'a, Result<Option<String>, String>> {
        Box::pin(async move {
            check_secret_name(name)?;
            let token = self
                .token
                .get()
                .await
                .map_err(|e| format!("key vault: {e}"))?;
            let r = self
                .http
                .get(format!(
                    "{}/secrets/{name}?api-version={KEY_VAULT_API}",
                    self.url
                ))
                .bearer_auth(token)
                .send()
                .await
                .map_err(|e| format!("key vault: {}", e.without_url()))?;
            let status = r.status().as_u16();
            let body = r.text().await.unwrap_or_default();
            match status {
                200 => {}
                404 => return Ok(None),
                401 | 403 => {
                    return Err(format!(
                        "key vault: the node's identity may not read secret {name} ({status} {}); give it the role Key Vault Secrets User on the vault",
                        error_code(&body)
                    ));
                }
                _ => {
                    return Err(format!(
                        "key vault: reading secret {name} failed: {status} {}",
                        error_code(&body)
                    ));
                }
            }
            let v: serde_json::Value = serde_json::from_str(&body)
                .map_err(|_| format!("key vault: the answer for {name} is not JSON"))?;
            v["value"]
                .as_str()
                .map(|s| Some(s.to_string()))
                .ok_or_else(|| format!("key vault: the answer for {name} has no value"))
        })
    }
}

/// The error code of a Key Vault error answer, never its whole body.
fn error_code(body: &str) -> String {
    serde_json::from_str::<serde_json::Value>(body)
        .ok()
        .and_then(|v| v["error"]["code"].as_str().map(String::from))
        .unwrap_or_default()
}

/// The node's secrets from the store.
#[derive(Debug, PartialEq, Eq)]
pub struct NodeSecrets {
    /// The node key (its seed).
    pub key: [u8; 32],
    /// The membership text, if the store has one.
    pub membership: Option<String>,
    /// The key for saved secret files, if the store has one.
    pub checkpoint_key: Option<CheckpointKey>,
}

/// Reads the node key (required), the membership and the key for saved
/// secret files (both optional: a vault from before the template made that
/// key has none) from the store.
pub async fn load_node_secrets(
    store: &dyn SecretStore,
    s: &KeyVaultSettings,
) -> Result<NodeSecrets, String> {
    let raw = store.secret(&s.node_key).await?.ok_or_else(|| {
        format!(
            "key vault: no secret {}: store the node key there (see docs/deploy-azure.md)",
            s.node_key
        )
    })?;
    let key = decode_key(&raw).map_err(|e| format!("key vault: secret {}: {e}", s.node_key))?;
    let membership = store
        .secret(&s.membership)
        .await?
        .map(|m| m.trim().to_string())
        .filter(|m| !m.is_empty());
    let checkpoint_key = store
        .secret(&s.checkpoint_key)
        .await?
        .map(CheckpointKey::try_from)
        .transpose()
        .map_err(|e| format!("key vault: secret {}: {e}", s.checkpoint_key))?;
    Ok(NodeSecrets {
        key,
        membership,
        checkpoint_key,
    })
}

/// A node key in base64 (what `az keyvault secret set --encoding base64
/// --file node.key` stores), 32 bytes.
pub fn decode_key(raw: &str) -> Result<[u8; 32], String> {
    let text: String = raw.chars().filter(|c| !c.is_whitespace()).collect();
    let bytes = data_encoding::BASE64
        .decode(text.as_bytes())
        .map_err(|_| "the node key is not base64".to_string())?;
    bytes
        .as_slice()
        .try_into()
        .map_err(|_| format!("the node key is {} bytes, not 32", bytes.len()))
}

/// What [`install_node_key`] did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyWrite {
    /// The data folder had no node key.
    New,
    /// The same key was there already.
    Same,
    /// Another key was there; the store's key replaced it.
    Replaced,
}

/// Puts the node key into `node.key` in the data folder (only the node's
/// user can read it), where the mesh loads it. The secret store wins over a
/// key on the container's disk.
pub fn install_node_key(dir: &Path, key: &[u8; 32]) -> io::Result<KeyWrite> {
    fs::create_dir_all(dir)?;
    let path = dir.join("node.key");
    let what = match fs::read(&path) {
        Ok(old) if old.as_slice() == key => return Ok(KeyWrite::Same),
        Ok(_) => KeyWrite::Replaced,
        Err(e) if e.kind() == io::ErrorKind::NotFound => KeyWrite::New,
        Err(e) => return Err(e),
    };
    ether_os::files::replace_private(&dir.join("node.key"), key)?;
    Ok(what)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};

    fn env_of(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> + use<> {
        let m: HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        move |k: &str| m.get(k).cloned()
    }

    const REFEREE: &str = "azure+https://acct.blob.core.windows.net/ether?auth=managed";

    #[test]
    fn container_mode_is_the_flag_or_the_variable() {
        assert!(enabled(true, &env_of(&[])));
        assert!(!enabled(false, &env_of(&[])));
        for v in ["1", "true", "YES"] {
            assert!(enabled(false, &env_of(&[(ENV_CONTAINER, v)])));
        }
        for v in ["0", "false", " "] {
            assert!(!enabled(false, &env_of(&[(ENV_CONTAINER, v)])));
        }
        assert_eq!(
            data_dir(&env_of(&[(ENV_DATA, "/var/lib/ether")])),
            Some(PathBuf::from("/var/lib/ether"))
        );
        assert_eq!(data_dir(&env_of(&[(ENV_DATA, "")])), None);
    }

    #[test]
    fn the_config_comes_from_the_environment() {
        let c = config_from_env(&env_of(&[("ETHER_REFEREE", REFEREE)])).unwrap();
        assert_eq!(c.referee, REFEREE.parse::<Location>().unwrap());
        assert_eq!(c.bucket, None);
        assert_eq!(c.spaces, vec!["default"]);
        assert_eq!(c.network, NetworkKind::Public);
        assert_eq!(c.http, "0.0.0.0:4747");
        assert_eq!(c.base_url, None);
        assert_eq!(c.gateway_http, None);
        assert_eq!(c.slots, 0);
        assert_eq!(c.sandbox_typing_ms, 120_000);
        assert_eq!(c.web, None);

        let c = config_from_env(&env_of(&[
            ("ETHER_REFEREE", REFEREE),
            ("ETHER_BUCKET", "s3+https://s3.example.com/b"),
            ("ETHER_SPACES", "default, team-2,"),
            ("ETHER_NETWORK", "direct"),
            ("ETHER_HTTP", "0.0.0.0:8080"),
            ("ETHER_BASE_URL", "https://ether.example.com/"),
            ("ETHER_GATEWAY_HTTP", "0.0.0.0:4748"),
            ("ETHER_SLOTS", "4"),
            ("ETHER_SANDBOX_WARM_MS", "0"),
            ("ETHER_SANDBOX_KEEP_MS", "60000"),
            ("ETHER_SANDBOX_KEPT_MAX", "3"),
            ("ETHER_SANDBOX_TYPING_MS", "0"),
            ("ETHER_AUDIT_DAYS", "365"),
            ("ETHER_WEB", "/opt/ether/web/dist"),
        ]))
        .unwrap();
        assert!(c.bucket.is_some());
        assert_eq!(c.spaces, vec!["default", "team-2"]);
        assert_eq!(c.network, NetworkKind::Direct);
        assert_eq!(c.http, "0.0.0.0:8080");
        assert_eq!(c.base_url.as_deref(), Some("https://ether.example.com"));
        assert_eq!(c.gateway_http, Some(vec!["0.0.0.0:4748".to_string()]));
        assert_eq!(c.slots, 4);
        assert_eq!((c.sandbox_warm_ms, c.sandbox_keep_ms), (0, 60_000));
        assert_eq!(c.sandbox_kept_max, Some(3));
        assert_eq!(c.sandbox_typing_ms, 0);
        assert_eq!(c.audit_days, 365);
        assert_eq!(c.web, Some(PathBuf::from("/opt/ether/web/dist")));
        assert_eq!(c.aca, None);
    }

    const GROUP: &str =
        "/subscriptions/sub-1/resourceGroups/rg-1/providers/Microsoft.App/sandboxGroups/sbx-1";

    #[test]
    fn the_aca_sandbox_group_comes_from_the_environment() {
        let c = config_from_env(&env_of(&[
            ("ETHER_REFEREE", REFEREE),
            ("ETHER_ACA_GROUP", GROUP),
            (
                "ETHER_ACA_ENDPOINT",
                "https://management.centralus.example.test",
            ),
            ("ETHER_AZURE_CLIENT_ID", "client-1"),
            ("ETHER_ACA_VNET_CONNECTION", "default"),
        ]))
        .unwrap();
        let aca = c.aca.expect("an aca setting");
        assert_eq!(aca.group, GROUP);
        assert_eq!(aca.region, None);
        assert_eq!(
            aca.endpoint().unwrap(),
            "https://management.centralus.example.test"
        );
        assert_eq!(
            aca.auth,
            AcaAuth::Managed {
                client_id: Some("client-1".into())
            }
        );
        assert_eq!(aca.vnet_connection.as_deref(), Some("default"));
        // The rest keeps the defaults of the node setting.
        let defaults = AcaConfig::new(GROUP, "centralus");
        assert_eq!(aca.max_sandboxes, defaults.max_sandboxes);
        assert_eq!(aca.blocked_identities, defaults.blocked_identities);
        assert_eq!(aca.auto_suspend_secs, None);
        assert_eq!(c.sandbox, crate::harness::SandboxKind::Aca);
        // No image and no address of the node: no runs, and the start says
        // which setting is missing.
        assert!(aca.runs().unwrap_err().contains("ETHER_ACA_IMAGE"));

        // With the image and the node's address, runs go to the group.
        let digest = "ab".repeat(32);
        let image = format!("ghcr.io/o/ether-sandbox@sha256:{digest}");
        let c = config_from_env(&env_of(&[
            ("ETHER_REFEREE", REFEREE),
            ("ETHER_ACA_GROUP", GROUP),
            ("ETHER_ACA_REGION", "centralus"),
            ("ETHER_ACA_VNET_CONNECTION", "default"),
            ("ETHER_ACA_IMAGE", image.as_str()),
            ("ETHER_ACA_NODE_URL", "http://10.0.0.9:4748"),
        ]))
        .unwrap();
        let runs = c.aca.unwrap().runs().unwrap();
        assert_eq!(runs.image, image);
        assert_eq!((runs.host.as_str(), runs.port), ("10.0.0.9", 4748));
        assert_eq!(runs.runner_url(), "ws://10.0.0.9:4748/runner");
        // The gateway app's FQDN over HTTPS (two apps, design section 14).
        let c = config_from_env(&env_of(&[
            ("ETHER_REFEREE", REFEREE),
            ("ETHER_ACA_GROUP", GROUP),
            ("ETHER_ACA_REGION", "centralus"),
            ("ETHER_ACA_VNET_CONNECTION", "default"),
            ("ETHER_ACA_IMAGE", image.as_str()),
            (
                "ETHER_ACA_NODE_URL",
                "https://ether-gateway.example.internal",
            ),
            ("ETHER_ROLES", "gateway"),
        ]))
        .unwrap();
        assert_eq!(c.roles, crate::config::Roles::GATEWAY);
        let runs = c.aca.unwrap().runs().unwrap();
        assert_eq!(
            (runs.host.as_str(), runs.port, runs.tls),
            ("ether-gateway.example.internal", 443, true)
        );
        assert_eq!(
            runs.runner_url(),
            "wss://ether-gateway.example.internal/runner"
        );

        // A region instead of the endpoint; the group's own client ID wins.
        let c = config_from_env(&env_of(&[
            ("ETHER_REFEREE", REFEREE),
            ("ETHER_ACA_GROUP", GROUP),
            ("ETHER_ACA_REGION", "centralus"),
            ("ETHER_AZURE_CLIENT_ID", "client-1"),
            ("ETHER_ACA_CLIENT_ID", "client-2"),
        ]))
        .unwrap();
        let aca = c.aca.clone().unwrap();
        assert_eq!(aca.region.as_deref(), Some("centralus"));
        assert_eq!(aca.endpoint, None);
        assert_eq!(
            aca.auth,
            AcaAuth::Managed {
                client_id: Some("client-2".into())
            }
        );
        assert_eq!(aca.vnet_connection, None);

        // The written config.json carries it, and reads back the same.
        let json = serde_json::to_string(&c).unwrap();
        let back: NodeConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(back.aca, Some(aca));
    }

    #[test]
    fn a_bad_aca_setting_says_what_is_wrong() {
        let with = |pairs: &[(&str, &str)]| {
            let mut all = vec![("ETHER_REFEREE", REFEREE)];
            all.extend_from_slice(pairs);
            config_from_env(&env_of(&all)).unwrap_err()
        };
        let err = with(&[("ETHER_ACA_GROUP", GROUP)]);
        assert!(err.contains("ETHER_ACA_REGION"), "{err}");
        let err = with(&[("ETHER_ACA_GROUP", "sbx-1"), ("ETHER_ACA_REGION", "x")]);
        assert!(err.contains("resource ID"), "{err}");
        let err = with(&[("ETHER_ACA_REGION", "centralus")]);
        assert!(err.contains("ETHER_ACA_GROUP"), "{err}");
    }

    #[test]
    fn a_bad_container_config_says_what_is_wrong() {
        let err = config_from_env(&env_of(&[])).unwrap_err();
        assert!(err.contains("ETHER_REFEREE"), "{err}");
        let err = config_from_env(&env_of(&[("ETHER_REFEREE", "/data/referee")])).unwrap_err();
        assert!(err.contains("folder"), "{err}");
        let err = config_from_env(&env_of(&[
            ("ETHER_REFEREE", REFEREE),
            ("ETHER_NETWORK", "mesh"),
        ]))
        .unwrap_err();
        assert!(err.contains("ETHER_NETWORK"), "{err}");
        let err = config_from_env(&env_of(&[("ETHER_REFEREE", REFEREE), ("ETHER_SLOTS", "x")]))
            .unwrap_err();
        assert!(err.contains("ETHER_SLOTS"), "{err}");
    }

    #[test]
    fn a_bad_aca_image_or_node_address_is_refused() {
        for (var, value) in [
            ("ETHER_ACA_IMAGE", "ether-sandbox"),
            ("ETHER_ACA_IMAGE", "ghcr.io/o/ether-sandbox@sha256:12"),
            ("ETHER_ACA_NODE_URL", "ftp://10.0.0.9:4748"),
            ("ETHER_ACA_NODE_URL", "http://10.0.0.9"),
            ("ETHER_ACA_NODE_URL", "http://10.0.0.9:4748/runner"),
        ] {
            let err = config_from_env(&env_of(&[
                ("ETHER_REFEREE", REFEREE),
                ("ETHER_ACA_GROUP", GROUP),
                ("ETHER_ACA_REGION", "centralus"),
                (var, value),
            ]))
            .unwrap_err();
            assert!(err.starts_with(var), "{value}: {err}");
        }
        // Without a group, an image alone says the group is missing.
        let err = config_from_env(&env_of(&[
            ("ETHER_REFEREE", REFEREE),
            ("ETHER_ACA_IMAGE", "ghcr.io/o/i:1"),
        ]))
        .unwrap_err();
        assert!(err.contains("ETHER_ACA_GROUP"), "{err}");
    }

    #[test]
    fn the_egress_feeds_come_from_the_environment() {
        let with = |v: &str| {
            config_from_env(&env_of(&[
                ("ETHER_REFEREE", REFEREE),
                ("ETHER_EGRESS_FEEDS", v),
            ]))
        };
        // An image upgrade opens no host: with no setting there is no feed.
        let c = config_from_env(&env_of(&[("ETHER_REFEREE", REFEREE)])).unwrap();
        assert_eq!(c.egress, crate::config::EgressConfig::default());
        assert!(with("none").unwrap().egress.feeds.is_empty());

        let c = with("node, npm, packages.example.com").unwrap();
        let ruled = crate::egress_gw::ruled_hosts(&c.egress);
        for h in ["nodejs.org", "registry.npmjs.org", "packages.example.com"] {
            assert!(ruled.iter().any(|r| r == h), "{h}: {ruled:?}");
        }
        assert!(c.egress.intercept);
        // The written config.json carries them.
        let back: NodeConfig = serde_json::from_str(&serde_json::to_string(&c).unwrap()).unwrap();
        assert_eq!(back.egress, c.egress);

        let err = with("nmp").unwrap_err();
        assert!(
            err.starts_with("ETHER_EGRESS_FEEDS") && err.contains("npm"),
            "{err}"
        );
    }

    #[test]
    fn the_private_feeds_come_from_the_environment() {
        let with = |v: &str| {
            config_from_env(&env_of(&[
                ("ETHER_REFEREE", REFEREE),
                ("ETHER_EGRESS_ADO_FEEDS", v),
            ]))
        };
        assert!(with("none").unwrap().egress.ado_feeds.is_empty());
        let c = with("acme/web/packages, acme/shared").unwrap();
        assert_eq!(c.egress.ado_feeds.len(), 2);
        let back: NodeConfig = serde_json::from_str(&serde_json::to_string(&c).unwrap()).unwrap();
        assert_eq!(back.egress, c.egress);
        let err = with("https://pkgs.dev.azure.com/acme").unwrap_err();
        assert!(err.starts_with("ETHER_EGRESS_ADO_FEEDS"), "{err}");
    }

    #[test]
    fn public_github_comes_from_the_environment() {
        let ruled = |v: &[(&str, &str)]| {
            let mut e = vec![("ETHER_REFEREE", REFEREE)];
            e.extend_from_slice(v);
            let c = config_from_env(&env_of(&e))?;
            Ok::<_, String>((
                crate::egress_gw::ruled_hosts(&c.egress)
                    .iter()
                    .any(|h| h == crate::github_public::RAW),
                c.egress.github.to_string(),
            ))
        };
        assert_eq!(ruled(&[]), Ok((true, "on".into())));
        let with = |v| ruled(&[("ETHER_EGRESS_GITHUB", v)]);
        assert_eq!(with("off"), Ok((false, "off".into())));
        assert_eq!(with("Acme/app"), Ok((true, "acme/app".into())));
        let err = with("https://github.com/acme").unwrap_err();
        assert!(err.starts_with("ETHER_EGRESS_GITHUB"), "{err}");
    }

    #[test]
    fn key_vault_settings_come_from_the_environment() {
        assert_eq!(KeyVaultSettings::from_env(&env_of(&[])), Ok(None));
        let s = KeyVaultSettings::from_env(&env_of(&[(
            "ETHER_KEYVAULT_URL",
            "https://kv.vault.azure.net/",
        )]))
        .unwrap()
        .unwrap();
        assert_eq!(s.url, "https://kv.vault.azure.net");
        assert_eq!(s.node_key, DEFAULT_NODE_KEY_SECRET);
        assert_eq!(s.membership, DEFAULT_MEMBERSHIP_SECRET);
        assert!(
            KeyVaultSettings::from_env(&env_of(&[(
                "ETHER_KEYVAULT_URL",
                "http://kv.vault.azure.net"
            )]))
            .is_err()
        );
        let err = KeyVaultSettings::from_env(&env_of(&[
            ("ETHER_KEYVAULT_URL", "https://kv.vault.azure.net"),
            ("ETHER_KEYVAULT_NODE_KEY", "../x"),
        ]))
        .unwrap_err();
        assert!(err.contains("ETHER_KEYVAULT_NODE_KEY"), "{err}");
    }

    #[test]
    fn a_node_key_is_32_bytes_of_base64() {
        let k = [7u8; 32];
        let b64 = data_encoding::BASE64.encode(&k);
        assert_eq!(decode_key(&format!("{b64}\n")), Ok(k));
        assert!(decode_key("not base64!").unwrap_err().contains("base64"));
        let short = data_encoding::BASE64.encode(&[1u8; 16]);
        assert!(decode_key(&short).unwrap_err().contains("16 bytes"));
    }

    #[test]
    fn the_node_key_goes_into_the_data_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("data");
        assert_eq!(install_node_key(&dir, &[1; 32]).unwrap(), KeyWrite::New);
        assert_eq!(fs::read(dir.join("node.key")).unwrap(), [1; 32]);
        assert_eq!(install_node_key(&dir, &[1; 32]).unwrap(), KeyWrite::Same);
        assert_eq!(
            install_node_key(&dir, &[2; 32]).unwrap(),
            KeyWrite::Replaced
        );
        assert_eq!(fs::read(dir.join("node.key")).unwrap(), [2; 32]);
        assert!(!dir.join("node.key.new").exists());
        // Windows has no mode: `None`.
        let mode = ether_os::files::mode(&dir.join("node.key")).unwrap();
        assert_eq!(mode.unwrap_or(0o600), 0o600);
    }

    /// A store in memory.
    struct Fake(HashMap<String, String>);

    impl SecretStore for Fake {
        fn secret<'a>(&'a self, name: &'a str) -> BoxFut<'a, Result<Option<String>, String>> {
            Box::pin(async move { Ok(self.0.get(name).cloned()) })
        }
    }

    fn settings(url: &str) -> KeyVaultSettings {
        KeyVaultSettings {
            url: url.into(),
            node_key: DEFAULT_NODE_KEY_SECRET.into(),
            membership: DEFAULT_MEMBERSHIP_SECRET.into(),
            checkpoint_key: DEFAULT_CHECKPOINT_KEY_SECRET.into(),
        }
    }

    #[tokio::test]
    async fn the_node_secrets_come_from_the_store() {
        let key = data_encoding::BASE64.encode(&[9u8; 32]);
        let s = settings("https://kv.vault.azure.net");
        let store = Fake(HashMap::from([
            (DEFAULT_NODE_KEY_SECRET.to_string(), key.clone()),
            (
                DEFAULT_MEMBERSHIP_SECRET.to_string(),
                " ethermember1abc\n".to_string(),
            ),
        ]));
        let got = load_node_secrets(&store, &s).await.unwrap();
        assert_eq!(got.key, [9u8; 32]);
        assert_eq!(got.membership.as_deref(), Some("ethermember1abc"));
        // A vault from before the template made the key for secret files.
        assert_eq!(got.checkpoint_key, None);

        // The membership is optional; the key is not.
        let store = Fake(HashMap::from([(DEFAULT_NODE_KEY_SECRET.to_string(), key)]));
        assert_eq!(
            load_node_secrets(&store, &s).await.unwrap().membership,
            None
        );
        let err = load_node_secrets(&Fake(HashMap::new()), &s)
            .await
            .unwrap_err();
        assert!(err.contains(DEFAULT_NODE_KEY_SECRET), "{err}");
    }

    #[tokio::test]
    async fn the_key_for_secret_files_comes_from_the_store() {
        // The value as main.bicep makes it: 42 hex digits of two new GUIDs,
        // then `A=`. It is the base64 of 32 bytes.
        let hex = "6fa459eaee8a3ca4894edb77e160355e0f8fad5bd9cb469fa16570867728950e";
        let value = format!("{}A=", &hex[..42]);
        let of = |v: &str| {
            Fake(HashMap::from([
                (
                    DEFAULT_NODE_KEY_SECRET.to_string(),
                    data_encoding::BASE64.encode(&[9u8; 32]),
                ),
                (DEFAULT_CHECKPOINT_KEY_SECRET.to_string(), v.to_string()),
            ]))
        };
        let s = settings("https://kv.vault.azure.net");
        let got = load_node_secrets(&of(&value), &s).await.unwrap();
        assert_eq!(got.checkpoint_key.map(String::from), Some(value));
        // A damaged value stops the start, and the reason does not show it.
        let err = load_node_secrets(&of("oops"), &s).await.unwrap_err();
        assert!(err.contains(DEFAULT_CHECKPOINT_KEY_SECRET), "{err}");
        assert!(!err.contains("oops"), "{err}");

        // The key never gets into the config file, and a container makes
        // none of its own.
        let mut c = config_from_env(&env_of(&[("ETHER_REFEREE", REFEREE)])).unwrap();
        c.vault_checkpoint_key = got_key(&hex[..42]);
        let json = serde_json::to_string(&c).unwrap();
        assert!(!json.contains(&hex[..42]), "{json}");
        let back: NodeConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(back.vault_checkpoint_key, None);
        assert!(!back.make_checkpoint_key);
    }

    fn got_key(hex: &str) -> Option<CheckpointKey> {
        Some(CheckpointKey::try_from(format!("{hex}A=")).unwrap())
    }

    /// One request as a fake saw it.
    #[derive(Clone, Debug)]
    struct Seen {
        path: String,
        query: String,
        headers: axum::http::HeaderMap,
    }

    /// A fake identity endpoint (`/msi/token`) and a fake vault
    /// (`/secrets/{name}`) on loopback. Returns the base URL and the log.
    async fn fake_azure(secrets: HashMap<String, String>) -> (String, Arc<Mutex<Vec<Seen>>>) {
        use axum::extract::{Path as P, RawQuery, State};
        use axum::http::{HeaderMap, StatusCode};
        type St = (Arc<Mutex<Vec<Seen>>>, Arc<HashMap<String, String>>);
        let log = Arc::new(Mutex::new(Vec::new()));
        let state: St = (log.clone(), Arc::new(secrets));
        async fn token(
            State((log, _)): State<St>,
            RawQuery(q): RawQuery,
            headers: HeaderMap,
        ) -> String {
            log.lock().unwrap().push(Seen {
                path: "/msi/token".into(),
                query: q.unwrap_or_default(),
                headers,
            });
            r#"{"access_token":"vault-token","expires_on":"4000000000"}"#.into()
        }
        async fn secret(
            State((log, secrets)): State<St>,
            P(name): P<String>,
            RawQuery(q): RawQuery,
            headers: HeaderMap,
        ) -> (StatusCode, String) {
            let ok = headers.get("authorization").and_then(|v| v.to_str().ok())
                == Some("Bearer vault-token");
            log.lock().unwrap().push(Seen {
                path: format!("/secrets/{name}"),
                query: q.unwrap_or_default(),
                headers,
            });
            if !ok {
                return (
                    StatusCode::UNAUTHORIZED,
                    r#"{"error":{"code":"Unauthorized","message":"no"}}"#.into(),
                );
            }
            if name == "forbidden" {
                return (
                    StatusCode::FORBIDDEN,
                    r#"{"error":{"code":"Forbidden","message":"secret text must not show"}}"#
                        .into(),
                );
            }
            match secrets.get(&name) {
                Some(v) => (
                    StatusCode::OK,
                    serde_json::json!({"value": v, "id": "x"}).to_string(),
                ),
                None => (
                    StatusCode::NOT_FOUND,
                    r#"{"error":{"code":"SecretNotFound","message":"x"}}"#.into(),
                ),
            }
        }
        let app = axum::Router::new()
            .route("/msi/token", axum::routing::get(token))
            .route("/secrets/{name}", axum::routing::get(secret))
            .with_state(state);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        (base, log)
    }

    #[tokio::test]
    async fn key_vault_is_read_with_the_managed_identity() {
        let key = data_encoding::BASE64.encode(&[5u8; 32]);
        let (base, log) = fake_azure(HashMap::from([
            (DEFAULT_NODE_KEY_SECRET.to_string(), key),
            (
                DEFAULT_MEMBERSHIP_SECRET.to_string(),
                "ethermember1x".into(),
            ),
        ]))
        .await;
        let ep = format!("{base}/msi/token");
        let env = env_of(&[
            ("IDENTITY_ENDPOINT", ep.as_str()),
            ("IDENTITY_HEADER", "local-header"),
            ("ETHER_AZURE_CLIENT_ID", "client-1"),
        ]);
        let vault = KeyVault::managed(&base, &env);
        let got = load_node_secrets(&vault, &settings(&base)).await.unwrap();
        assert_eq!(got.key, [5u8; 32]);
        assert_eq!(got.membership.as_deref(), Some("ethermember1x"));
        assert_eq!(vault.secret("missing").await, Ok(None));

        let seen = log.lock().unwrap().clone();
        // One token for all four reads: it is fresh.
        let tokens: Vec<&Seen> = seen.iter().filter(|s| s.path == "/msi/token").collect();
        assert_eq!(tokens.len(), 1);
        let t = tokens[0];
        assert_eq!(t.headers.get("x-identity-header").unwrap(), "local-header");
        assert!(t.query.contains("api-version=2019-08-01"), "{}", t.query);
        assert!(
            t.query.contains("resource=https%3A%2F%2Fvault.azure.net"),
            "{}",
            t.query
        );
        assert!(t.query.contains("client_id=client-1"), "{}", t.query);
        let reads: Vec<&Seen> = seen.iter().filter(|s| s.path != "/msi/token").collect();
        assert_eq!(reads.len(), 4);
        for r in reads {
            assert_eq!(r.query, format!("api-version={KEY_VAULT_API}"));
            assert_eq!(
                r.headers.get("authorization").unwrap(),
                "Bearer vault-token"
            );
        }
    }

    #[tokio::test]
    async fn a_refused_read_names_the_role_and_not_the_body() {
        let (base, _) = fake_azure(HashMap::new()).await;
        let ep = format!("{base}/msi/token");
        let env = env_of(&[("IDENTITY_ENDPOINT", ep.as_str()), ("IDENTITY_HEADER", "h")]);
        let vault = KeyVault::managed(&base, &env);
        let err = vault.secret("forbidden").await.unwrap_err();
        assert!(err.contains("Key Vault Secrets User"), "{err}");
        assert!(err.contains("Forbidden"), "{err}");
        assert!(!err.contains("must not show"), "{err}");
        // A name that is not a secret name never reaches the vault.
        assert!(vault.secret("a/b").await.is_err());
    }
}
