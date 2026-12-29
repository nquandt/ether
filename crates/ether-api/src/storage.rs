//! Where the data of a deployment lives: a location to test or to move to with
//! its credential, and the view of the store.

use std::collections::BTreeMap;
use std::{fmt, io};

use ether_bucket::{Bucket, Location, OpenCtx};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// The secret part of a cloud location.
#[derive(Clone, Serialize, Deserialize, ToSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Credential {
    /// An Azure SAS for the container: the query of a SAS URL (`sv=…&sig=…`).
    /// It needs read, add, create, write and list (`racwl`); delete (`d`)
    /// lets the test clean up after itself.
    AzureSas { sas: String },
    /// An Azure storage account key.
    AzureKey { account_key: String },
    /// An S3 or R2 access key.
    S3 {
        access_key_id: String,
        secret_access_key: String,
    },
    /// Microsoft Entra, with no secret: a managed identity of the Azure
    /// resource that the node runs on, or workload identity federation with
    /// the deployment's own issuer. The IDs are not secret; they go into the
    /// location URL (`?auth=…&tenant=…&client=…`).
    Entra {
        mode: AzureAuthMode,
        /// The directory (tenant) ID. Needed for `federated`.
        #[serde(default)]
        tenant_id: Option<String>,
        /// The application (client) ID of the app registration
        /// (`federated`), or of a user-assigned managed identity.
        #[serde(default)]
        client_id: Option<String>,
    },
}

/// How a node signs in to Azure with Entra.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum AzureAuthMode {
    Managed,
    Federated,
}

impl AzureAuthMode {
    fn as_str(&self) -> &'static str {
        match self {
            AzureAuthMode::Managed => "managed",
            AzureAuthMode::Federated => "federated",
        }
    }
}

impl fmt::Debug for Credential {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let kind = match self {
            Credential::AzureSas { .. } => "azure_sas",
            Credential::AzureKey { .. } => "azure_key",
            Credential::S3 { .. } => "s3",
            Credential::Entra { .. } => "entra",
        };
        write!(f, "Credential({kind}, <redacted>)")
    }
}

impl Credential {
    fn env(&self) -> BTreeMap<String, String> {
        let pairs: Vec<(&str, &str)> = match self {
            Credential::AzureSas { sas } => vec![("ETHER_AZURE_SAS", sas.trim_start_matches('?'))],
            Credential::AzureKey { account_key } => {
                vec![("ETHER_AZURE_ACCOUNT_KEY", account_key.as_str())]
            }
            Credential::S3 {
                access_key_id,
                secret_access_key,
            } => vec![
                ("ETHER_S3_ACCESS_KEY_ID", access_key_id.as_str()),
                ("ETHER_S3_SECRET_ACCESS_KEY", secret_access_key.as_str()),
            ],
            // No secret: the settings go into the location URL.
            Credential::Entra { .. } => vec![],
        };
        pairs
            .into_iter()
            .map(|(k, v)| (k.to_string(), v.trim().to_string()))
            .collect()
    }

    fn fits(&self, loc: &Location) -> bool {
        matches!(
            (self, loc),
            (
                Credential::AzureSas { .. }
                    | Credential::AzureKey { .. }
                    | Credential::Entra { .. },
                Location::Azure(_)
            ) | (Credential::S3 { .. }, Location::S3(_))
        )
    }
}

/// A location to test or move to, with its credential.
#[derive(Clone, Serialize, Deserialize, ToSchema)]
pub struct Candidate {
    /// A folder (a full path), `azure+https://<account>.blob.core.windows.net/<container>[/<prefix>]`
    /// or `s3+https://<endpoint>/<bucket>[/<prefix>][?region=<region>]`.
    pub location: String,
    #[serde(default)]
    pub credential: Option<Credential>,
}

impl fmt::Debug for Candidate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let loc = self
            .location
            .parse::<Location>()
            .map(|l| l.public())
            .unwrap_or_else(|_| "<bad location>".into());
        f.debug_struct("Candidate")
            .field("location", &loc)
            .field("credential", &self.credential)
            .finish()
    }
}

impl Candidate {
    /// The location without a secret, and the keys to open it. A SAS in an
    /// Azure URL moves to the keys.
    pub fn resolve(&self) -> Result<(Location, Keys), String> {
        let text = self.location.trim();
        if text.is_empty() {
            return Err("enter a location".into());
        }
        let loc: Location = text.parse().map_err(|e| format!("bad location: {e}"))?;
        if let Location::Folder(p) = &loc
            && !p.is_absolute()
        {
            return Err("a folder needs its full path".into());
        }
        let (mut bare, sas) = loc.split_secret();
        let mut env = BTreeMap::new();
        if let Some(s) = sas {
            env.insert("ETHER_AZURE_SAS".to_string(), s);
        }
        if let (
            Some(Credential::Entra {
                mode,
                tenant_id,
                client_id,
            }),
            Location::Azure(u),
        ) = (&self.credential, &bare)
        {
            if !env.is_empty() {
                return Err("give a SAS or Entra, not both".into());
            }
            let id = |v: &Option<String>| {
                v.as_deref()
                    .map(str::trim)
                    .filter(|v| !v.is_empty())
                    .map(String::from)
            };
            let (tenant, client) = (id(tenant_id), id(client_id));
            let plain = |v: &Option<String>| {
                v.as_deref().is_none_or(|v| {
                    v.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"-._".contains(&b))
                })
            };
            if !plain(&tenant) || !plain(&client) {
                return Err(
                    "a tenant or client ID has only letters, digits, '-', '.' and '_'".into(),
                );
            }
            if *mode == AzureAuthMode::Federated && (tenant.is_none() || client.is_none()) {
                return Err("federated sign-in needs the tenant ID and the client ID".into());
            }
            bare = Location::Azure(with_entra(u, *mode, tenant.as_deref(), client.as_deref()));
        }
        if let Some(c) = &self.credential {
            if !c.fits(&bare) {
                return Err(format!(
                    "this credential is not for a {} location",
                    bare.kind()
                ));
            }
            env.extend(c.env());
        }
        if env.values().any(|v| v.is_empty()) {
            return Err("fill in every part of the credential".into());
        }
        if !bare.is_folder() && env.is_empty() && bare.azure_entra().is_none() {
            return Err(match bare {
                Location::Azure(_) => "Azure Blob needs Entra, a SAS or an account key".into(),
                _ => "S3 needs an access key ID and a secret".into(),
            });
        }
        let keys = Keys {
            location: bare.to_string(),
            env,
        };
        Ok((bare, keys))
    }
}

/// The Azure URL `u` with these Entra settings in place of any it had.
fn with_entra(u: &str, mode: AzureAuthMode, tenant: Option<&str>, client: Option<&str>) -> String {
    let (base, q) = u.split_once('?').unwrap_or((u, ""));
    let mut pairs: Vec<String> = q
        .split('&')
        .filter(|p| {
            let k = p.split('=').next().unwrap_or_default();
            !p.is_empty() && !["auth", "tenant", "client"].contains(&k)
        })
        .map(String::from)
        .collect();
    let mut head = vec![format!("auth={}", mode.as_str())];
    if let Some(t) = tenant {
        head.push(format!("tenant={t}"));
    }
    if let Some(c) = client {
        head.push(format!("client={c}"));
    }
    head.append(&mut pairs);
    format!("{base}?{}", head.join("&"))
}

/// The settings that a node takes from its own environment even when the
/// credential comes from `storage.key`: none is a secret (the App Service
/// identity header is local to the machine, like IMDS).
const NODE_ENV: &[&str] = &[
    "IDENTITY_ENDPOINT",
    "IDENTITY_HEADER",
    "ETHER_AZURE_AUTHORITY",
    "ETHER_AZURE_IMDS",
];

/// The stored credential of the store's location (`storage.key`).
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Keys {
    /// The location that the credential is for, without a secret.
    pub location: String,
    /// The credential, by the names of [`Location::open`]
    /// (`ETHER_AZURE_SAS`, `ETHER_AZURE_ACCOUNT_KEY`, `ETHER_S3_ACCESS_KEY_ID`,
    /// `ETHER_S3_SECRET_ACCESS_KEY`).
    pub env: BTreeMap<String, String>,
}

impl fmt::Debug for Keys {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Keys")
            .field("location", &self.location)
            .field("env", &self.env.keys().collect::<Vec<_>>())
            .finish_non_exhaustive()
    }
}

impl Keys {
    /// Opens `loc` with these keys only (and the node's own non-secret
    /// settings, [`NODE_ENV`]).
    pub fn open(&self, loc: &Location, ctx: &OpenCtx) -> io::Result<Bucket> {
        loc.open_ctx(
            |k| {
                self.env.get(k).cloned().or_else(|| {
                    NODE_ENV
                        .contains(&k)
                        .then(|| std::env::var(k).ok().filter(|v| !v.is_empty()))
                        .flatten()
                })
            },
            ctx,
        )
    }

    /// The keys of `loc` from environment variables, for `ether setup`.
    pub fn from_env(loc: &Location) -> Keys {
        let (bare, sas) = loc.split_secret();
        let names: &[&str] = match bare {
            Location::Folder(_) => &[],
            Location::Azure(_) => &["ETHER_AZURE_SAS", "ETHER_AZURE_ACCOUNT_KEY"],
            Location::S3(_) => &["ETHER_S3_ACCESS_KEY_ID", "ETHER_S3_SECRET_ACCESS_KEY"],
        };
        let mut env: BTreeMap<String, String> = names
            .iter()
            .filter_map(|k| {
                std::env::var(k)
                    .ok()
                    .filter(|v| !v.is_empty())
                    .map(|v| (k.to_string(), v))
            })
            .collect();
        if let Some(s) = sas {
            env.insert("ETHER_AZURE_SAS".into(), s);
        }
        Keys {
            location: bare.to_string(),
            env,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct CheckReport {
    pub ok: bool,
    /// The location as tested, without a secret.
    pub location: String,
    /// `folder`, `azure` or `s3`.
    pub kind: String,
    /// What failed, in words.
    pub error: Option<String>,
    /// What passed, in order.
    pub passed: Vec<String>,
    /// Things to know that do not stop a move.
    pub notes: Vec<String>,
}

/// The state of a move of the store, for polling.
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct MoveState {
    /// `idle`, `running`, `done` or `failed`.
    pub state: String,
    /// What it does now, or did last.
    pub step: String,
    /// The new location, without a secret.
    pub to: Option<String>,
    /// Objects copied so far, of `total`.
    pub copied: u64,
    pub total: u64,
    /// Why it failed. The old store is still in use then.
    pub error: Option<String>,
    /// Things that went wrong after the switch, which did not undo it.
    pub warnings: Vec<String>,
    /// In ms.
    pub started: Option<u64>,
    pub finished: Option<u64>,
}

impl Default for MoveState {
    fn default() -> Self {
        MoveState {
            state: "idle".into(),
            step: String::new(),
            to: None,
            copied: 0,
            total: 0,
            error: None,
            warnings: Vec::new(),
            started: None,
            finished: None,
        }
    }
}

/// Where the data of the deployment lives. Never with a secret.
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct StorageInfo {
    /// `folder`, `azure` or `s3`: the bucket of the space stores.
    pub kind: String,
    /// How the node signs in to the bucket: `entra`, `sas`, `account_key`,
    /// `access_key`, `environment` (a credential from the node's
    /// environment), or none for a folder.
    pub credential: Option<String>,
    /// The Entra settings, when the credential is `entra`. No secret.
    pub entra: Option<EntraView>,
    /// The bucket, without a secret.
    pub location: String,
    pub referee_kind: String,
    /// The referee of the leases, without a secret.
    pub referee: String,
    /// The data is only on this computer: the bucket is a folder.
    pub only_here: bool,
    /// The nodes in the mesh, this one too.
    pub nodes: usize,
    /// When this node last shipped its spaces to the bucket with no error,
    /// in ms.
    pub last_ship: Option<u64>,
    /// The last ship error, if the last ship failed.
    pub ship_error: Option<String>,
    /// Every write of the spaces that this node leads is in the bucket.
    pub in_sync: bool,
    /// The move in progress, or the last one.
    #[serde(rename = "move")]
    pub moving: MoveState,
}

/// The Entra sign-in of the store, for the view.
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct EntraView {
    /// `managed` or `federated`.
    pub mode: String,
    pub tenant_id: Option<String>,
    pub client_id: Option<String>,
    /// For `federated`: the issuer, subject and audience that the federated
    /// credential in Entra must name.
    pub issuer: Option<String>,
    pub subject: Option<String>,
    pub audience: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_never_shows_a_secret() {
        let c = Candidate {
            location: "azure+https://acct.blob.core.windows.net/c?sv=1&sig=topsecret".into(),
            credential: Some(Credential::AzureKey {
                account_key: "alsosecret".into(),
            }),
        };
        let text = format!("{c:?}");
        assert!(
            !text.contains("topsecret") && !text.contains("alsosecret"),
            "{text}"
        );
        let (loc, keys) = c.resolve().unwrap();
        assert_eq!(
            loc.to_string(),
            "azure+https://acct.blob.core.windows.net/c"
        );
        let text = format!("{keys:?}");
        assert!(
            !text.contains("topsecret") && !text.contains("alsosecret"),
            "{text}"
        );
        assert_eq!(keys.env.len(), 2);
    }

    #[test]
    fn a_candidate_needs_a_fitting_credential() {
        let s3 = |cred| Candidate {
            location: "s3+https://x.r2.cloudflarestorage.com/b?region=auto".into(),
            credential: cred,
        };
        assert!(s3(None).resolve().unwrap_err().contains("access key"));
        let az = Credential::AzureKey {
            account_key: "k".into(),
        };
        assert!(s3(Some(az)).resolve().unwrap_err().contains("not for"));
        let ok = Credential::S3 {
            access_key_id: "id".into(),
            secret_access_key: "secret".into(),
        };
        assert!(s3(Some(ok)).resolve().is_ok());
        let rel = Candidate {
            location: "data/here".into(),
            credential: None,
        };
        assert!(rel.resolve().unwrap_err().contains("full path"));
    }

    #[test]
    fn an_entra_credential_goes_into_the_location() {
        let c = |mode, tenant: Option<&str>, client: Option<&str>| Candidate {
            location: "azure+https://acct.blob.core.windows.net/c/p".into(),
            credential: Some(Credential::Entra {
                mode,
                tenant_id: tenant.map(String::from),
                client_id: client.map(String::from),
            }),
        };
        let (loc, keys) = c(AzureAuthMode::Federated, Some("t-1"), Some("c-1"))
            .resolve()
            .unwrap();
        assert_eq!(
            loc.to_string(),
            "azure+https://acct.blob.core.windows.net/c/p?auth=federated&tenant=t-1&client=c-1"
        );
        assert!(keys.env.is_empty(), "no secret to keep");
        assert_eq!(keys.location, loc.to_string());
        let e = c(AzureAuthMode::Federated, Some("t-1"), None)
            .resolve()
            .unwrap_err();
        assert!(e.contains("client ID"), "{e}");
        let (m, _) = c(AzureAuthMode::Managed, None, None).resolve().unwrap();
        assert_eq!(
            m.to_string(),
            "azure+https://acct.blob.core.windows.net/c/p?auth=managed"
        );
        // The URL alone is enough.
        let url = Candidate {
            location: "azure+https://acct.blob.core.windows.net/c?auth=managed".into(),
            credential: None,
        };
        assert!(url.resolve().is_ok());
        let s3 = Candidate {
            location: "s3+https://x.r2.cloudflarestorage.com/b".into(),
            credential: c(AzureAuthMode::Managed, None, None).credential,
        };
        assert!(s3.resolve().unwrap_err().contains("not for"));
    }
}
