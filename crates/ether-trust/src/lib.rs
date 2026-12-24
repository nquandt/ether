//! Node trust. iroh proves which node key is on the other end of a
//! connection. This crate decides whether that key is a member of the
//! deployment, and what it may do.
//!
//! - The owner key signs node certificates on the owner's device. No node
//!   holds a signing key.
//! - A node shows its certificate on each connection. The other node checks
//!   it against the trust root without a network call.
//! - A removal entry, also signed by the owner key, stops a node before its
//!   certificate expires. An entry is kept only until the last certificate
//!   that the node can have expires, plus one day.
//!
//! Owner keys are P-256 (ES256), so a passkey or Azure Key Vault can hold
//! them. A signature covers a domain prefix plus the exact body bytes, and a
//! checker never signs or reads a body that it serialized itself.

use std::fmt;
use std::str::FromStr;

use data_encoding::BASE32_NOPAD;
use p256::ecdsa::signature::{Signer, Verifier};
use p256::ecdsa::{Signature, SigningKey, VerifyingKey};
use serde::{Deserialize, Serialize};

pub mod wall;
pub use wall::{ManualWall, SystemWall, Wall};

/// The longest life of a node certificate.
pub const MAX_CERT_LIFE: u64 = 365 * DAY;
/// The default life of a node certificate.
pub const CERT_LIFE: u64 = MAX_CERT_LIFE;
/// The margin for clock errors between nodes.
pub const CLOCK_MARGIN: u64 = DAY;
/// A certificate that ends within this time ends soon: Ether warns, and the
/// owner renews it.
pub const RENEW_WITHIN: u64 = 30 * DAY;
pub const DAY: u64 = 24 * 60 * 60;

const CERT_DOMAIN: &[u8] = b"ether/cert/1\n";
const REMOVAL_DOMAIN: &[u8] = b"ether/removal/1\n";

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TrustError {
    #[error("the signature is not valid")]
    BadSignature,
    #[error("the signer is not an owner key of this deployment")]
    UnknownSigner,
    #[error("the certificate is for deployment {0}, not this one")]
    OtherDeployment(String),
    #[error("the certificate is for another node key")]
    OtherNode,
    #[error("the certificate expired")]
    Expired,
    #[error("the certificate is not valid yet")]
    NotYetValid,
    #[error("the certificate lives longer than one year")]
    TooLong,
    #[error("the owner removed this node")]
    Removed,
    #[error("bad data: {0}")]
    Bad(String),
}

fn bad(e: impl fmt::Display) -> TrustError {
    TrustError::Bad(e.to_string())
}

/// A new random deployment ID (16 bytes in hex).
pub fn new_deployment_id() -> String {
    let mut b = [0u8; 16];
    getrandom::fill(&mut b).expect("the OS random source works");
    data_encoding::HEXLOWER.encode(&b)
}

/// A public owner key, as SEC1 compressed bytes in hex.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct OwnerId(VerifyingKey);

impl OwnerId {
    pub fn to_hex(&self) -> String {
        data_encoding::HEXLOWER.encode(&self.0.to_sec1_bytes())
    }
}

impl fmt::Debug for OwnerId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "OwnerId({})", &self.to_hex()[..12])
    }
}

impl From<OwnerId> for String {
    fn from(o: OwnerId) -> String {
        o.to_hex()
    }
}

impl TryFrom<String> for OwnerId {
    type Error = TrustError;
    fn try_from(s: String) -> Result<Self, TrustError> {
        let raw = data_encoding::HEXLOWER.decode(s.as_bytes()).map_err(bad)?;
        VerifyingKey::from_sec1_bytes(&raw)
            .map(OwnerId)
            .map_err(bad)
    }
}

/// An owner signing key. It lives on the owner's device, never on a node.
pub struct OwnerKey(SigningKey);

impl OwnerKey {
    pub fn generate() -> Self {
        loop {
            let mut b = [0u8; 32];
            getrandom::fill(&mut b).expect("the OS random source works");
            if let Ok(k) = SigningKey::from_slice(&b) {
                return OwnerKey(k);
            }
        }
    }

    pub fn from_bytes(raw: &[u8]) -> Result<Self, TrustError> {
        SigningKey::from_slice(raw).map(OwnerKey).map_err(bad)
    }

    pub fn to_bytes(&self) -> [u8; 32] {
        self.0.to_bytes().into()
    }

    pub fn id(&self) -> OwnerId {
        OwnerId(*self.0.verifying_key())
    }

    fn sign(&self, domain: &[u8], body: &[u8]) -> Sig {
        let sig: Signature = self.0.sign(&[domain, body].concat());
        Sig::P256 {
            by: self.id(),
            sig: data_encoding::HEXLOWER.encode(&sig.to_bytes()),
        }
    }

    /// Signs a certificate for one node.
    pub fn certify(&self, body: &CertBody) -> Cert {
        let raw = serde_json::to_vec(body).expect("a cert body serializes");
        let sig = self.sign(CERT_DOMAIN, &raw);
        Cert {
            body: String::from_utf8(raw).expect("json is utf-8"),
            sig,
        }
    }

    /// Signs `old` again with a full life from `now`: the same node, name and
    /// spaces. Only a certificate that an owner of `trust` signed before, so
    /// a renewal never adds a node.
    pub fn renew(&self, trust: &TrustRoot, old: &Cert, now: u64) -> Result<Cert, TrustError> {
        let b = old.signed(trust)?;
        Ok(self.certify(&CertBody::new(
            &b.deployment,
            &b.node,
            &b.name,
            b.spaces,
            now,
        )))
    }

    /// Signs a removal entry for one node. It lasts as long as any
    /// certificate of that node can last, plus the clock margin.
    pub fn remove(&self, deployment: &str, node: &str, now: u64) -> Removal {
        let body = RemovalBody {
            deployment: deployment.to_string(),
            node: node.to_string(),
            issued: now,
            until: now + MAX_CERT_LIFE + CLOCK_MARGIN,
        };
        let raw = serde_json::to_vec(&body).expect("a removal body serializes");
        let sig = self.sign(REMOVAL_DOMAIN, &raw);
        Removal {
            body: String::from_utf8(raw).expect("json is utf-8"),
            sig,
        }
    }
}

/// A signature over a domain prefix and the exact body bytes.
///
/// A passkey signs `authenticatorData || sha256(clientDataJSON)`, with the
/// challenge set to the hash of the prefixed body. That form is a second
/// variant here when the web client comes (build step 8).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Sig {
    P256 { by: OwnerId, sig: String },
}

impl Sig {
    fn check(&self, trust: &TrustRoot, domain: &[u8], body: &str) -> Result<(), TrustError> {
        match self {
            Sig::P256 { by, sig } => {
                if !trust.owners.contains(by) {
                    return Err(TrustError::UnknownSigner);
                }
                let raw = data_encoding::HEXLOWER
                    .decode(sig.as_bytes())
                    .map_err(bad)?;
                let sig = Signature::from_slice(&raw).map_err(|_| TrustError::BadSignature)?;
                by.0.verify(&[domain, body.as_bytes()].concat(), &sig)
                    .map_err(|_| TrustError::BadSignature)
            }
        }
    }
}

/// The owner keys that a deployment trusts. A node gets it from the owner,
/// together with its first certificate.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrustRoot {
    pub deployment: String,
    pub owners: Vec<OwnerId>,
}

/// Which spaces a node may serve or lead.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Spaces {
    All,
    Only(Vec<String>),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CertBody {
    pub deployment: String,
    /// The node key (iroh endpoint ID) in hex.
    pub node: String,
    pub name: String,
    pub spaces: Spaces,
    /// Unix seconds.
    pub issued: u64,
    /// Unix seconds.
    pub expires: u64,
}

impl CertBody {
    /// A body for a new certificate with the default life.
    pub fn new(deployment: &str, node: &str, name: &str, spaces: Spaces, now: u64) -> Self {
        CertBody {
            deployment: deployment.to_string(),
            node: node.to_string(),
            name: name.to_string(),
            spaces,
            issued: now,
            expires: now + CERT_LIFE,
        }
    }

    /// Every member serves the deployment space (people, sessions and
    /// connections), so `deployment` is always allowed.
    pub fn allows(&self, space: &str) -> bool {
        if space == DEPLOYMENT_SPACE {
            return true;
        }
        match &self.spaces {
            Spaces::All => true,
            Spaces::Only(list) => list.iter().any(|s| s == space),
        }
    }
}

/// The space of the deployment's own data.
pub const DEPLOYMENT_SPACE: &str = "deployment";

/// A node certificate: the body as signed, and the owner's signature.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cert {
    body: String,
    sig: Sig,
}

impl Cert {
    /// Checks the certificate of `node` at wall time `now`.
    pub fn check(
        &self,
        trust: &TrustRoot,
        node: &str,
        now: u64,
        removals: &Removals,
    ) -> Result<CertBody, TrustError> {
        let body = self.signed(trust)?;
        if body.node != node {
            return Err(TrustError::OtherNode);
        }
        if body.expires.saturating_sub(body.issued) > MAX_CERT_LIFE {
            return Err(TrustError::TooLong);
        }
        if body.issued > now + CLOCK_MARGIN {
            return Err(TrustError::NotYetValid);
        }
        if now >= body.expires {
            return Err(TrustError::Expired);
        }
        if removals.contains(node) {
            return Err(TrustError::Removed);
        }
        Ok(body)
    }

    /// The body, if an owner of this deployment signed it. It says nothing
    /// about the time: the certificate can be expired.
    pub fn signed(&self, trust: &TrustRoot) -> Result<CertBody, TrustError> {
        self.sig.check(trust, CERT_DOMAIN, &self.body)?;
        let body: CertBody = serde_json::from_str(&self.body).map_err(bad)?;
        if body.deployment != trust.deployment {
            return Err(TrustError::OtherDeployment(body.deployment));
        }
        Ok(body)
    }

    /// The body, without a check. Use only for a node's own certificate.
    pub fn body_unchecked(&self) -> Result<CertBody, TrustError> {
        serde_json::from_str(&self.body).map_err(bad)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemovalBody {
    pub deployment: String,
    pub node: String,
    pub issued: u64,
    pub until: u64,
}

/// A signed removal entry.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Removal {
    body: String,
    sig: Sig,
}

impl Removal {
    pub fn check(&self, trust: &TrustRoot) -> Result<RemovalBody, TrustError> {
        self.sig.check(trust, REMOVAL_DOMAIN, &self.body)?;
        let body: RemovalBody = serde_json::from_str(&self.body).map_err(bad)?;
        if body.deployment != trust.deployment {
            return Err(TrustError::OtherDeployment(body.deployment));
        }
        if body.until.saturating_sub(body.issued) > MAX_CERT_LIFE + CLOCK_MARGIN {
            return Err(TrustError::TooLong);
        }
        Ok(body)
    }
}

/// The removal entries that a node knows. Only checked entries go in.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Removals(Vec<(RemovalBody, Removal)>);

impl Removals {
    /// Adds the valid entries that are new. Returns how many it added.
    pub fn merge(&mut self, trust: &TrustRoot, entries: &[Removal], now: u64) -> usize {
        let mut added = 0;
        for e in entries {
            let Ok(body) = e.check(trust) else { continue };
            if body.until <= now || self.0.iter().any(|(b, _)| b.node == body.node) {
                continue;
            }
            self.0.push((body, e.clone()));
            added += 1;
        }
        added
    }

    /// Drops the entries whose time has passed.
    pub fn prune(&mut self, now: u64) {
        self.0.retain(|(b, _)| b.until > now);
    }

    pub fn contains(&self, node: &str) -> bool {
        self.0.iter().any(|(b, _)| b.node == node)
    }

    pub fn entries(&self) -> Vec<Removal> {
        self.0.iter().map(|(_, e)| e.clone()).collect()
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// What the owner gives to a new node: the trust root and its certificate.
/// It holds no secret, so it is safe to paste.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Membership {
    pub trust: TrustRoot,
    pub cert: Cert,
}

/// A text form for data that people copy: a prefix and lowercase base32 of
/// the JSON.
macro_rules! text_form {
    ($ty:ty, $prefix:literal, $what:literal) => {
        impl fmt::Display for $ty {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                let raw = serde_json::to_vec(self).map_err(|_| fmt::Error)?;
                write!(f, "{}{}", $prefix, BASE32_NOPAD.encode(&raw).to_lowercase())
            }
        }

        impl FromStr for $ty {
            type Err = TrustError;
            fn from_str(s: &str) -> Result<Self, TrustError> {
                let body = s
                    .trim()
                    .strip_prefix($prefix)
                    .ok_or_else(|| bad(concat!("not ", $what)))?;
                let raw = BASE32_NOPAD
                    .decode(body.to_uppercase().as_bytes())
                    .map_err(bad)?;
                serde_json::from_slice(&raw).map_err(bad)
            }
        }
    };
}

text_form!(Membership, "ethermember1", "an ether membership");
text_form!(Removal, "etherremoval1", "an ether removal entry");
text_form!(Recovery, "etherrecovery1", "an ether recovery key");

/// The recovery key, shown one time at setup. It is a second owner key, and
/// it carries the trust root, so a new device can take over from it alone.
#[derive(Clone, Serialize, Deserialize)]
pub struct Recovery {
    pub trust: TrustRoot,
    key: String,
}

impl Recovery {
    pub fn new(trust: TrustRoot, key: &OwnerKey) -> Self {
        Recovery {
            trust,
            key: data_encoding::HEXLOWER.encode(&key.to_bytes()),
        }
    }

    pub fn key(&self) -> Result<OwnerKey, TrustError> {
        let raw = data_encoding::HEXLOWER
            .decode(self.key.as_bytes())
            .map_err(bad)?;
        OwnerKey::from_bytes(&raw)
    }
}
