//! The deployment as an OpenID Connect issuer, for a store with no secret
//! (workload identity federation; see "Storage identity" in
//! `docs/decisions.md`).
//!
//! - Each node makes its own RSA key (`issuer.key` in the data folder,
//!   only the node's user can read it). It never leaves the node.
//! - A node signs short client assertions with it: `iss` is the base URL,
//!   `sub` is `ether:<deployment ID>:storage`.
//! - The deployment publishes `/.well-known/openid-configuration` and
//!   `/.well-known/jwks.json` with the public key of each member node. A key
//!   is published only with a signature by the node key of its node (the key
//!   that the owner certified), and only while the owner has not removed
//!   that node. Every node serves the same list: the keys in the deployment
//!   space, its own, and the last list it saw (`issuer-keys.json`).

use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aws_lc_rs::encoding::AsDer;
use aws_lc_rs::rsa::{KeyPair, KeySize, PublicKeyComponents};
use aws_lc_rs::signature::{
    ED25519, Ed25519KeyPair, KeyPair as _, RSA_PKCS1_SHA256, UnparsedPublicKey,
};
use data_encoding::{BASE32_NOPAD, BASE64URL_NOPAD};
use ether_bucket::AssertionSigner;
use ether_core::spaces::{Ask, Spaces};
use ether_mesh::{EndpointId, Mesh};
use ether_trust::{Membership, Removals};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::sync::watch;
use utoipa::ToSchema;

use ether_data::model::{DEPLOYMENT, Obj};

/// The issuer key of the node, in the data folder.
pub const KEY_FILE: &str = "issuer.key";
/// The last list of published keys that this node saw.
pub const KNOWN_FILE: &str = "issuer-keys.json";
pub const DISCOVERY_PATH: &str = "/.well-known/openid-configuration";
pub const JWKS_PATH: &str = "/.well-known/jwks.json";
/// How long a proxy or Entra may keep the issuer documents, in seconds.
/// Short, so a new node's key spreads soon.
pub const CACHE_SECONDS: u32 = 300;

const BIND_DOMAIN: &[u8] = b"ether/issuer-key/1\n";
const TEXT_PREFIX: &str = "etherissuerkey1";

/// A public RSA signing key (RFC 7517), as the JWKS lists it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct Jwk {
    pub kty: String,
    #[serde(rename = "use")]
    pub use_: String,
    pub alg: String,
    /// The RFC 7638 thumbprint of the key.
    pub kid: String,
    /// The modulus, base64url.
    pub n: String,
    /// The exponent, base64url.
    pub e: String,
}

impl Jwk {
    fn rsa(n: &[u8], e: &[u8]) -> Jwk {
        let (n, e) = (BASE64URL_NOPAD.encode(n), BASE64URL_NOPAD.encode(e));
        Jwk {
            kty: "RSA".into(),
            use_: "sig".into(),
            alg: "RS256".into(),
            kid: thumbprint(&n, &e),
            n,
            e,
        }
    }

    /// An RS256 key whose key ID is its thumbprint.
    fn well_formed(&self) -> bool {
        self.kty == "RSA"
            && self.use_ == "sig"
            && self.alg == "RS256"
            && self.kid == thumbprint(&self.n, &self.e)
    }
}

/// The RFC 7638 thumbprint of an RSA key, base64url.
fn thumbprint(n: &str, e: &str) -> String {
    let canon = format!(r#"{{"e":"{e}","kty":"RSA","n":"{n}"}}"#);
    BASE64URL_NOPAD.encode(&Sha256::digest(canon.as_bytes()))
}

/// The published key of one node: its JWK, signed by its node key.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct NodeKey {
    /// The node ID (its node key).
    pub node: String,
    pub jwk: Jwk,
    /// The node key's Ed25519 signature over the key, base64url.
    pub sig: String,
}

impl Obj for NodeKey {
    const KIND: &'static str = "issuer_key";
    fn id(&self) -> &str {
        &self.node
    }
    fn sort(&self) -> i64 {
        0
    }
}

fn binding(node: &str, jwk: &Jwk) -> Vec<u8> {
    [
        BIND_DOMAIN,
        format!("{node}\n{}\n{}\n{}", jwk.kid, jwk.n, jwk.e).as_bytes(),
    ]
    .concat()
}

impl NodeKey {
    /// Binds `jwk` to the node whose node key has this 32-byte seed.
    fn bind(seed: &[u8], node: &str, jwk: &Jwk) -> io::Result<NodeKey> {
        let pair = Ed25519KeyPair::from_seed_unchecked(seed)
            .map_err(|_| io::Error::other("bad node key"))?;
        let sig = pair.sign(&binding(node, jwk));
        Ok(NodeKey {
            node: node.to_string(),
            jwk: jwk.clone(),
            sig: BASE64URL_NOPAD.encode(sig.as_ref()),
        })
    }

    /// The JWK is well formed and the node key of `node` signed it.
    pub fn verify(&self) -> bool {
        let Ok(id) = self.node.parse::<EndpointId>() else {
            return false;
        };
        let Ok(sig) = BASE64URL_NOPAD.decode(self.sig.as_bytes()) else {
            return false;
        };
        self.jwk.well_formed()
            && UnparsedPublicKey::new(&ED25519, id.as_bytes())
                .verify(&binding(&self.node, &self.jwk), &sig)
                .is_ok()
    }
}

/// What a new node gives the owner when it cannot publish its key itself:
/// its membership (which holds no secret) and its signed key.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct KeyOffer {
    pub membership: Membership,
    pub key: NodeKey,
}

impl fmt::Display for KeyOffer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let raw = serde_json::to_vec(self).map_err(|_| fmt::Error)?;
        write!(
            f,
            "{TEXT_PREFIX}{}",
            BASE32_NOPAD.encode(&raw).to_lowercase()
        )
    }
}

impl FromStr for KeyOffer {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, String> {
        let body = s
            .trim()
            .strip_prefix(TEXT_PREFIX)
            .ok_or("not an Ether issuer key (it starts with etherissuerkey1)")?;
        let raw = BASE32_NOPAD
            .decode(body.to_uppercase().as_bytes())
            .map_err(|_| "the issuer key text is damaged".to_string())?;
        serde_json::from_slice(&raw).map_err(|e| format!("bad issuer key: {e}"))
    }
}

impl KeyOffer {
    /// Checks the offer against this deployment's membership `ours` at
    /// `now`: the certificate is signed by an owner of this deployment, for
    /// the node that signed the key, not expired and not removed.
    pub fn check(
        &self,
        ours: &Membership,
        now: u64,
        removals: &Removals,
    ) -> Result<NodeKey, String> {
        self.membership
            .cert
            .check(&ours.trust, &self.key.node, now, removals)
            .map_err(|e| format!("the membership of the key: {e}"))?;
        if !self.key.verify() {
            return Err("the key is not signed by its node".into());
        }
        Ok(self.key.clone())
    }
}

/// The node's issuer: its key and the list of published keys.
pub struct Issuer {
    url: String,
    deployment: String,
    pair: KeyPair,
    own: NodeKey,
    dir: PathBuf,
    known: Mutex<Vec<NodeKey>>,
}

impl fmt::Debug for Issuer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Issuer")
            .field("url", &self.url)
            .field("kid", &self.own.jwk.kid)
            .finish_non_exhaustive()
    }
}

impl Issuer {
    /// The issuer of the node in `dir`, at `url` (the base URL). Makes the
    /// key if there is none. `node_seed` is the node key (`node.key`).
    pub fn load(dir: &Path, url: &str, deployment: &str, node: &str) -> io::Result<Issuer> {
        let seed = fs::read(dir.join("node.key"))?;
        let pair = load_or_create(&dir.join(KEY_FILE))?;
        let pk = PublicKeyComponents::<Vec<u8>>::from(pair.public_key());
        let jwk = Jwk::rsa(&pk.n, &pk.e);
        let own = NodeKey::bind(&seed, node, &jwk)?;
        let known: Vec<NodeKey> = fs::read(dir.join(KNOWN_FILE))
            .ok()
            .and_then(|raw| serde_json::from_slice(&raw).ok())
            .unwrap_or_default();
        Ok(Issuer {
            url: url.trim_end_matches('/').to_string(),
            deployment: deployment.to_string(),
            pair,
            own,
            dir: dir.to_path_buf(),
            known: Mutex::new(known.into_iter().filter(NodeKey::verify).collect()),
        })
    }

    /// The issuer URL.
    pub fn url(&self) -> &str {
        &self.url
    }

    /// This node's published key.
    pub fn own(&self) -> &NodeKey {
        &self.own
    }

    /// Whether the last list of published keys has this node's key.
    pub fn own_is_known(&self) -> bool {
        self.known.lock().expect("lock").contains(&self.own)
    }

    /// Takes the keys of the deployment space as the list of published keys.
    /// Keys that are not signed by their node are left out. Kept on disk.
    pub fn set_known(&self, keys: Vec<NodeKey>) {
        let mut keys: Vec<NodeKey> = keys.into_iter().filter(NodeKey::verify).collect();
        keys.sort_by(|a, b| a.node.cmp(&b.node));
        let mut known = self.known.lock().expect("lock");
        if *known != keys {
            if let Ok(raw) = serde_json::to_vec(&keys) {
                let _ = fs::write(self.dir.join(KNOWN_FILE), raw);
            }
            *known = keys;
        }
    }

    /// Adds one key to the list (after the owner trusted it).
    pub fn add_known(&self, key: NodeKey) {
        let mut keys = self.known.lock().expect("lock").clone();
        keys.retain(|k| k.node != key.node);
        keys.push(key);
        self.set_known(keys);
    }

    /// `/.well-known/openid-configuration`.
    pub fn discovery(&self) -> Value {
        json!({
            "issuer": self.url,
            "jwks_uri": format!("{}{JWKS_PATH}", self.url),
            "response_types_supported": ["id_token"],
            "subject_types_supported": ["public"],
            "id_token_signing_alg_values_supported": ["RS256"],
            "claims_supported": ["sub", "aud", "exp", "iat", "iss", "jti", "nbf"],
        })
    }

    /// `/.well-known/jwks.json`: this node's key and the published keys of
    /// the nodes that the owner has not removed.
    pub fn jwks(&self, removals: &Removals) -> Value {
        let known = self.known.lock().expect("lock").clone();
        let mut keys = vec![self.own.jwk.clone()];
        for k in known {
            if k.node != self.own.node
                && !removals.contains(&k.node)
                && !keys.iter().any(|j| j.kid == k.jwk.kid)
            {
                keys.push(k.jwk);
            }
        }
        json!({ "keys": keys })
    }

    fn sign_jwt(&self, claims: &Value) -> Result<String, String> {
        let header = json!({"alg": "RS256", "typ": "JWT", "kid": self.own.jwk.kid});
        let b64 = |v: &Value| BASE64URL_NOPAD.encode(v.to_string().as_bytes());
        let input = format!("{}.{}", b64(&header), b64(claims));
        let mut sig = vec![0u8; self.pair.public_modulus_len()];
        self.pair
            .sign(
                &RSA_PKCS1_SHA256,
                &aws_lc_rs::rand::SystemRandom::new(),
                input.as_bytes(),
                &mut sig,
            )
            .map_err(|_| "RSA signing failed".to_string())?;
        Ok(format!("{input}.{}", BASE64URL_NOPAD.encode(&sig)))
    }
}

impl AssertionSigner for Issuer {
    fn issuer(&self) -> String {
        self.url.clone()
    }

    fn subject(&self) -> String {
        format!("ether:{}:storage", self.deployment)
    }

    fn sign(&self, sub: &str, aud: &str, now: u64, life: u64) -> Result<String, String> {
        self.sign_jwt(&json!({
            "iss": self.url,
            "sub": sub,
            "aud": aud,
            "iat": now,
            "nbf": now,
            "exp": now + life,
            "jti": ether_data::util::random_hex(16),
        }))
    }
}

fn load_or_create(path: &Path) -> io::Result<KeyPair> {
    match fs::read(path) {
        Ok(raw) => KeyPair::from_pkcs8(&raw).map_err(|_| {
            io::Error::new(io::ErrorKind::InvalidData, "issuer.key is not an RSA key")
        }),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            let pair = KeyPair::generate(KeySize::Rsa2048)
                .map_err(|_| io::Error::other("RSA key generation failed"))?;
            let der = pair
                .as_der()
                .map_err(|_| io::Error::other("RSA key encoding failed"))?;
            ether_os::files::write_private(path, der.as_ref())?;
            Ok(pair)
        }
        Err(e) => Err(e),
    }
}

/// Reads the published issuer keys into the issuer, and publishes this
/// node's key when it is missing or changed.
pub async fn sync(spaces: &Spaces, issuer: &Issuer) {
    let Ok(keys) = spaces.every::<NodeKey>(DEPLOYMENT, None).await else {
        return;
    };
    let own = issuer.own().clone();
    let published = keys.contains(&own);
    issuer.set_known(keys);
    if !published {
        match spaces.put(DEPLOYMENT, &own).await {
            Ok(()) => issuer.add_known(own),
            Err(e) => spaces.log_failed("issuer: could not publish this node's key", &e),
        }
    }
}

/// How often a node checks that its issuer key is published, and reads the
/// list of published keys.
const SYNC_EVERY: Duration = Duration::from_secs(60);

/// The turns of [`sync`] on a node, until `stopped`.
pub async fn run(spaces: Arc<Spaces>, issuer: Arc<Issuer>, mut stopped: watch::Receiver<bool>) {
    let mut timer = tokio::time::interval(SYNC_EVERY);
    loop {
        tokio::select! {
            _ = timer.tick() => sync(&spaces, &issuer).await,
            _ = stopped.changed() => return,
        }
    }
}

/// Sends this node's issuer key to the leader of the deployment space
/// through each known peer (only the leader applies it), until one takes it.
pub async fn publish_through_peers(mesh: &Mesh, issuer: &Issuer) {
    let own = issuer.own().clone();
    let ask = Ask::Write(ether_data::model::put_cmd(&own));
    let body = serde_json::to_vec(&ask).expect("asks serialize");
    for p in mesh.peers() {
        let call = mesh.app_call(p.id, DEPLOYMENT, body.clone());
        let Ok(Ok(raw)) = tokio::time::timeout(Duration::from_secs(5), call).await else {
            continue;
        };
        let answer: serde_json::Value = serde_json::from_slice(&raw).unwrap_or_default();
        if answer.get("Ok").is_some() {
            eprintln!(
                "issuer: published this node's key through {}; Entra may take some minutes to see it",
                p.name
            );
            issuer.add_known(own);
            return;
        }
    }
    eprintln!(
        "issuer: this node's key is not published yet; no peer took it. If the store cannot be reached, run `ether issuer-key` here and `ether storage trust-key <key>` as the owner"
    );
}

/// Publishes the key of a node that could not publish it itself (the owner
/// ran `ether storage trust-key`): checks its membership against this
/// deployment, puts it in the deployment space and in this node's list.
pub async fn trust(app: &crate::Operations, text: &str) -> Result<NodeKey, String> {
    let offer: KeyOffer = text.parse()?;
    let raw = fs::read(app.data_dir.join("member.json"))
        .map_err(|e| format!("this node has no membership: {e}"))?;
    let ours: Membership = serde_json::from_slice(&raw).map_err(|e| e.to_string())?;
    let mesh = app.spaces.mesh();
    let now = app.storage.wall();
    let key = offer.check(&ours, now, &mesh.removals())?;
    app.spaces
        .put(DEPLOYMENT, &key)
        .await
        .map_err(|e| e.to_string())?;
    if let Some(i) = app.storage.issuer() {
        i.add_known(key.clone());
    }
    Ok(key)
}

/// The issuer key offer of the node in `dir`, for `ether issuer-key`.
/// Needs no running node.
pub fn offer(dir: &Path) -> io::Result<KeyOffer> {
    let raw = fs::read(dir.join("member.json")).map_err(|e| {
        io::Error::new(
            e.kind(),
            "no membership in the data folder: start the node with --member first",
        )
    })?;
    let membership: Membership = serde_json::from_slice(&raw).map_err(io::Error::other)?;
    let node = ether_mesh::node_id(dir)
        .map_err(|e| io::Error::other(e.to_string()))?
        .to_string();
    let seed = fs::read(dir.join("node.key"))?;
    let pair = load_or_create(&dir.join(KEY_FILE))?;
    let pk = PublicKeyComponents::<Vec<u8>>::from(pair.public_key());
    let key = NodeKey::bind(&seed, &node, &Jwk::rsa(&pk.n, &pk.e))?;
    Ok(KeyOffer { membership, key })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(dir: &Path) -> String {
        ether_mesh::node_id(dir).unwrap().to_string()
    }

    #[test]
    fn the_key_is_kept_and_bound_to_its_node() {
        let tmp = tempfile::tempdir().unwrap();
        let id = node(tmp.path());
        let a = Issuer::load(tmp.path(), "https://ether.example.com/", "dep", &id).unwrap();
        assert_eq!(a.url(), "https://ether.example.com");
        assert!(a.own().verify());
        let b = Issuer::load(tmp.path(), "https://ether.example.com", "dep", &id).unwrap();
        assert_eq!(a.own(), b.own(), "the key is made once");
        // Another node cannot claim this key, and the key cannot change.
        let other = tempfile::tempdir().unwrap();
        let mut forged = a.own().clone();
        forged.node = node(other.path());
        assert!(!forged.verify());
        let mut changed = a.own().clone();
        changed.jwk.e = "AQAA".into();
        assert!(!changed.verify());
        assert_eq!(a.subject(), "ether:dep:storage");
    }

    #[test]
    fn the_jwks_has_published_keys_of_members_only() {
        let (t1, t2) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let a = Issuer::load(t1.path(), "https://e.example", "dep", &node(t1.path())).unwrap();
        let b = Issuer::load(t2.path(), "https://e.example", "dep", &node(t2.path())).unwrap();
        let mut forged = b.own().clone();
        forged.node = node(t1.path());
        a.set_known(vec![b.own().clone(), forged, a.own().clone()]);
        let kids: Vec<String> = a.jwks(&Removals::default())["keys"]
            .as_array()
            .unwrap()
            .iter()
            .map(|k| k["kid"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(kids, vec![a.own().jwk.kid.clone(), b.own().jwk.kid.clone()]);
        // The list is kept for the next start.
        let again = Issuer::load(t1.path(), "https://e.example", "dep", &node(t1.path())).unwrap();
        assert!(again.own_is_known());
        assert_eq!(
            again.jwks(&Removals::default())["keys"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
        let d = a.discovery();
        assert_eq!(d["issuer"], "https://e.example");
        assert_eq!(d["jwks_uri"], "https://e.example/.well-known/jwks.json");
        assert_eq!(d["id_token_signing_alg_values_supported"], json!(["RS256"]));
    }
}
