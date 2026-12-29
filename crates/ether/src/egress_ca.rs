//! The deployment's egress CA (local sandbox groups). The node's egress
//! proxy terminates TLS for a ruled host (GitHub, Azure DevOps, a configured
//! feed) with a short-lived leaf certificate for that host, signed by this
//! CA, and hands the decrypted request to the egress gateway
//! ([`crate::egress_gw`]). Every other host passes through undecrypted.
//!
//! - **One per deployment.** ECDSA P-256 (rustls and every common client take
//!   it; Ed25519 server certificates are still refused by some clients). Made
//!   once, at the first run that needs it, and kept as a deployment secret
//!   (`egress-ca`, the same store and protection as the other deployment
//!   secrets: the deployment space, never returned by the API). A node on
//!   Azure that runs a local group reads it from Key Vault first
//!   (`ether-egress-ca`, the node's [`ether_sign_in::key_vault::SecretStore`]); the
//!   ACA group needs no Ether CA (the platform's egress proxy terminates TLS
//!   with its own CA).
//! - **Only the public certificate goes into a sandbox** ([`DeploymentCa::cert_pem`]).
//!   The key stays in the node's memory and the deployment secret.
//! - **Leaf certificates** are made per host, valid for [`LEAF_HOURS`] hours
//!   (from an hour back, for clock skew), and kept in memory until an hour
//!   before they run out.

use ether_core::facts::Core;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use rcgen::{
    BasicConstraints, CertificateParams, DistinguishedName, DnType, ExtendedKeyUsagePurpose, IsCa,
    Issuer, KeyPair, KeyUsagePurpose, PKCS_ECDSA_P256_SHA256,
};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use rustls::sign::CertifiedKey;
use serde::{Deserialize, Serialize};
use time::{Duration, OffsetDateTime};

/// The deployment secret that holds the CA.
pub const SECRET_ID: &str = "egress-ca";
/// The Key Vault secret that holds the CA on Azure.
pub const KEY_VAULT_SECRET: &str = "ether-egress-ca";
/// How long a leaf certificate is valid.
pub const LEAF_HOURS: i64 = 24;
/// How long the CA is valid.
const CA_YEARS: i64 = 10;

/// The CA as stored: the certificate and the key, in PEM.
#[derive(Clone, Serialize, Deserialize)]
pub struct StoredCa {
    pub cert: String,
    pub key: String,
}

impl std::fmt::Debug for StoredCa {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("StoredCa { key: *** }")
    }
}

/// The parameters of the CA. The issuer of a leaf is rebuilt from these and
/// the stored key, so the CA certificate need not be parsed.
fn ca_params(deployment: &str) -> CertificateParams {
    let mut p = CertificateParams::default();
    let mut dn = DistinguishedName::new();
    dn.push(DnType::OrganizationName, "Ether");
    dn.push(
        DnType::CommonName,
        format!("Ether egress CA {}", short(deployment)),
    );
    p.distinguished_name = dn;
    p.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
    p.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
    p
}

fn short(s: &str) -> String {
    s.chars().take(32).collect()
}

/// Makes a new CA for `deployment`.
pub fn generate(deployment: &str, now: OffsetDateTime) -> Result<StoredCa, String> {
    let key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256).map_err(|e| e.to_string())?;
    let mut p = ca_params(deployment);
    p.not_before = now - Duration::hours(1);
    p.not_after = now + Duration::days(365 * CA_YEARS);
    let cert = p.self_signed(&key).map_err(|e| e.to_string())?;
    Ok(StoredCa {
        cert: cert.pem(),
        key: key.serialize_pem(),
    })
}

/// The CA of a deployment, ready to sign leaf certificates.
pub struct DeploymentCa {
    cert_pem: String,
    cert_der: CertificateDer<'static>,
    issuer: Issuer<'static, KeyPair>,
    leaves: Mutex<HashMap<String, (OffsetDateTime, Arc<CertifiedKey>)>>,
    /// Leaf certificates made so far (tests).
    made: std::sync::atomic::AtomicU64,
}

impl std::fmt::Debug for DeploymentCa {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("DeploymentCa")
    }
}

impl DeploymentCa {
    pub fn from_stored(deployment: &str, s: &StoredCa) -> Result<DeploymentCa, String> {
        let key = KeyPair::from_pem(&s.key).map_err(|e| format!("the egress CA key: {e}"))?;
        let der = pem_der(&s.cert).ok_or("the egress CA certificate is not PEM")?;
        Ok(DeploymentCa {
            cert_pem: s.cert.clone(),
            cert_der: CertificateDer::from(der),
            issuer: Issuer::new(ca_params(deployment), key),
            leaves: Mutex::new(HashMap::new()),
            made: Default::default(),
        })
    }

    /// The CA certificate (public), for the sandboxes' trust stores.
    pub fn cert_pem(&self) -> &str {
        &self.cert_pem
    }

    /// How many leaf certificates this CA made (tests).
    pub fn leaves_made(&self) -> u64 {
        self.made.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// A leaf certificate for `host` (with the CA in its chain), from the
    /// cache while it has an hour left.
    pub fn leaf(&self, host: &str, now: OffsetDateTime) -> Result<Arc<CertifiedKey>, String> {
        let host = host.to_ascii_lowercase();
        if let Some((until, k)) = self.leaves.lock().expect("lock").get(&host)
            && *until - Duration::hours(1) > now
        {
            return Ok(k.clone());
        }
        let key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256).map_err(|e| e.to_string())?;
        let mut p =
            CertificateParams::new(vec![host.clone()]).map_err(|e| format!("{host}: {e}"))?;
        let mut dn = DistinguishedName::new();
        dn.push(DnType::CommonName, host.clone());
        p.distinguished_name = dn;
        p.is_ca = IsCa::ExplicitNoCa;
        p.key_usages = vec![KeyUsagePurpose::DigitalSignature];
        p.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
        p.use_authority_key_identifier_extension = true;
        p.not_before = now - Duration::hours(1);
        let until = now + Duration::hours(LEAF_HOURS);
        p.not_after = until;
        let cert = p
            .signed_by(&key, &self.issuer)
            .map_err(|e| format!("{host}: {e}"))?;
        let provider = rustls::crypto::aws_lc_rs::default_provider();
        let signing = provider
            .key_provider
            .load_private_key(PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(
                key.serialize_der(),
            )))
            .map_err(|e| format!("{host}: {e}"))?;
        let ck = Arc::new(CertifiedKey::new(
            vec![cert.der().clone(), self.cert_der.clone()],
            signing,
        ));
        self.made.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.leaves
            .lock()
            .expect("lock")
            .insert(host, (until, ck.clone()));
        Ok(ck)
    }

    /// A TLS server configuration that serves the leaf of `host` (HTTP/1.1
    /// only: the gateway speaks HTTP/1).
    pub fn server_config(
        &self,
        host: &str,
        now: OffsetDateTime,
    ) -> Result<Arc<rustls::ServerConfig>, String> {
        let ck = self.leaf(host, now)?;
        let mut cfg = rustls::ServerConfig::builder_with_provider(Arc::new(
            rustls::crypto::aws_lc_rs::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .map_err(|e| e.to_string())?
        .with_no_client_auth()
        .with_cert_resolver(Arc::new(Fixed(ck)));
        cfg.alpn_protocols = vec![b"http/1.1".to_vec()];
        Ok(Arc::new(cfg))
    }
}

#[derive(Debug)]
struct Fixed(Arc<CertifiedKey>);

impl rustls::server::ResolvesServerCert for Fixed {
    fn resolve(&self, _: rustls::server::ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        Some(self.0.clone())
    }
}

/// The DER of the first PEM block.
fn pem_der(pem: &str) -> Option<Vec<u8>> {
    let b64: String = pem
        .lines()
        .skip_while(|l| !l.starts_with("-----BEGIN"))
        .skip(1)
        .take_while(|l| !l.starts_with("-----END"))
        .collect();
    data_encoding::BASE64.decode(b64.trim().as_bytes()).ok()
}

/// The deployment's CA: from Key Vault if the node has one and the secret is
/// there, else the deployment secret, made once at the first call.
pub async fn load(
    app: &Core,
    deployment: &str,
    vault: Option<&dyn ether_sign_in::key_vault::SecretStore>,
) -> Result<DeploymentCa, String> {
    if let Some(v) = vault
        && let Some(text) = v.secret(KEY_VAULT_SECRET).await?
    {
        let s: StoredCa =
            serde_json::from_str(&text).map_err(|e| format!("{KEY_VAULT_SECRET}: {e}"))?;
        return DeploymentCa::from_stored(deployment, &s);
    }
    if let Some(text) = app.secret(SECRET_ID).await.map_err(|e| e.to_string())? {
        let s: StoredCa = serde_json::from_str(&text).map_err(|e| format!("{SECRET_ID}: {e}"))?;
        return DeploymentCa::from_stored(deployment, &s);
    }
    let s = generate(deployment, OffsetDateTime::now_utc())?;
    app.set_secret(
        SECRET_ID,
        &serde_json::to_string(&s).map_err(|e| e.to_string())?,
    )
    .await
    .map_err(|e| e.to_string())?;
    // Two nodes that made one at once: the stored one wins, so read it back.
    let text = app
        .secret(SECRET_ID)
        .await
        .map_err(|e| e.to_string())?
        .ok_or("the egress CA was not stored")?;
    let s: StoredCa = serde_json::from_str(&text).map_err(|e| format!("{SECRET_ID}: {e}"))?;
    ether_data::log::log_line("egress: made the deployment's egress CA");
    DeploymentCa::from_stored(deployment, &s)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn now() -> OffsetDateTime {
        OffsetDateTime::from_unix_timestamp(1_800_000_000).unwrap()
    }

    #[test]
    fn a_ca_comes_back_from_its_stored_form_and_signs_leaves() {
        let s = generate("dep-1", now()).unwrap();
        assert!(s.cert.starts_with("-----BEGIN CERTIFICATE-----"));
        assert!(!format!("{s:?}").contains("PRIVATE"));
        let ca = DeploymentCa::from_stored("dep-1", &s).unwrap();
        assert_eq!(ca.cert_pem(), s.cert);
        assert!(!ca.cert_pem().contains("PRIVATE KEY"));
        let a = ca.leaf("GitHub.com", now()).unwrap();
        // The chain: the leaf, then the CA.
        assert_eq!(a.cert.len(), 2);
        assert_eq!(a.cert[1].as_ref(), pem_der(&s.cert).unwrap().as_slice());
        // Cached per host, case ignored; a new one for another host.
        let b = ca.leaf("github.com", now()).unwrap();
        assert!(Arc::ptr_eq(&a, &b));
        assert_eq!(ca.leaves_made(), 1);
        ca.leaf("dev.azure.com", now()).unwrap();
        assert_eq!(ca.leaves_made(), 2);
        // An hour before it runs out, a new one.
        let later = now() + Duration::hours(LEAF_HOURS - 1) + Duration::seconds(1);
        let c = ca.leaf("github.com", later).unwrap();
        assert!(!Arc::ptr_eq(&a, &c));
        assert_eq!(ca.leaves_made(), 3);
    }

    #[test]
    fn a_leaf_verifies_against_the_ca_only() {
        let s = generate("dep-1", OffsetDateTime::now_utc()).unwrap();
        let ca = DeploymentCa::from_stored("dep-1", &s).unwrap();
        let leaf = ca.leaf("github.com", OffsetDateTime::now_utc()).unwrap();
        let mut roots = rustls::RootCertStore::empty();
        roots
            .add(CertificateDer::from(pem_der(&s.cert).unwrap()))
            .unwrap();
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let v = rustls::client::WebPkiServerVerifier::builder_with_provider(
            Arc::new(roots),
            provider.clone(),
        )
        .build()
        .unwrap();
        use rustls::client::danger::ServerCertVerifier;
        let name = rustls::pki_types::ServerName::try_from("github.com").unwrap();
        let now = rustls::pki_types::UnixTime::now();
        v.verify_server_cert(&leaf.cert[0], &leaf.cert[1..], &name, &[], now)
            .expect("the leaf verifies with the CA");
        let other = rustls::pki_types::ServerName::try_from("example.com").unwrap();
        assert!(
            v.verify_server_cert(&leaf.cert[0], &leaf.cert[1..], &other, &[], now)
                .is_err()
        );
        // Another deployment's CA does not verify it.
        let s2 = generate("dep-2", OffsetDateTime::now_utc()).unwrap();
        let mut roots2 = rustls::RootCertStore::empty();
        roots2
            .add(CertificateDer::from(pem_der(&s2.cert).unwrap()))
            .unwrap();
        let v2 =
            rustls::client::WebPkiServerVerifier::builder_with_provider(Arc::new(roots2), provider)
                .build()
                .unwrap();
        assert!(
            v2.verify_server_cert(&leaf.cert[0], &leaf.cert[1..], &name, &[], now)
                .is_err()
        );
    }
}
