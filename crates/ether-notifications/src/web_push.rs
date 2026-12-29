//! One message to the push service of a browser: encrypted for the browser (RFC
//! 8291), and signed with the key of this deployment (RFC 8292).

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use aws_lc_rs::aead::{AES_128_GCM, Aad, LessSafeKey, Nonce, UnboundKey};
use aws_lc_rs::agreement::{ECDH_P256, PrivateKey, UnparsedPublicKey, agree};
use aws_lc_rs::hkdf::{HKDF_SHA256, KeyType, Salt};
use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair};
use data_encoding::BASE64URL_NOPAD as B64;
use ether_core::Core;
use ether_core::spaces::{Res, SpaceError};
use ether_data::model::DEPLOYMENT;
use ether_data::types::{PushTo, Secret};
use ether_data::util::clip;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

/// The push service keeps a message this long for a device that is off.
const TTL_S: u64 = 24 * 60 * 60;

/// The secret with the key that signs the messages of this deployment.
const KEY: &str = "push-key";

/// Who a push service can ask about the messages. It must be a web address
/// or a mail address; the address of this deployment is private.
const CONTACT: &str = "https://github.com/nquandt/ether";

/// The push services that the node may call, and the client that calls them.
pub(crate) struct Services {
    http: reqwest::Client,
    /// Tests send to a push service on this computer.
    any: AtomicBool,
}

impl Default for Services {
    fn default() -> Services {
        Services {
            http: reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(Duration::from_secs(15))
                .build()
                .expect("the HTTP client starts"),
            any: AtomicBool::new(false),
        }
    }
}

impl Services {
    pub(crate) fn allow_any(&self) {
        self.any.store(true, Ordering::SeqCst);
    }

    pub(crate) fn may_call(&self, endpoint: &str) -> bool {
        known(endpoint) || self.any.load(Ordering::SeqCst)
    }

    /// Sends `note` to the device `to`. `id` names it for the push service.
    pub(crate) async fn send(
        &self,
        key: &EcdsaKeyPair,
        to: &PushTo,
        id: &str,
        note: &Value,
    ) -> Sent {
        let message = || -> Result<(reqwest::Url, Vec<u8>, String), String> {
            if !self.may_call(&to.endpoint) {
                return Err("this is not an address of a known push service".into());
            }
            let url = reqwest::Url::parse(&to.endpoint).map_err(|e| e.to_string())?;
            let (p256dh, auth) = keys_of(&to.p256dh, &to.auth)?;
            let ours = PrivateKey::generate(&ECDH_P256).map_err(|e| e.to_string())?;
            let mut salt = [0; 16];
            getrandom::fill(&mut salt).map_err(|e| e.to_string())?;
            let body = encrypt(note.to_string().as_bytes(), &p256dh, &auth, &ours, &salt)?;
            // The time of the push service counts, so this is the wall clock.
            let proof = proof(key, &url, ether_data::util::now_ms())?;
            Ok((url, body, proof))
        };
        let (url, body, proof) = match message() {
            Ok(m) => m,
            Err(e) => return Sent::Refused(e),
        };
        let host = url.host_str().unwrap_or_default().to_string();
        let answer = self
            .http
            .post(url)
            .header("ttl", TTL_S)
            .header("urgency", "high")
            .header("topic", topic(id))
            .header("content-encoding", "aes128gcm")
            .header("content-type", "application/octet-stream")
            .header("authorization", proof)
            .body(body)
            .send()
            .await;
        match answer {
            // Not the address of the device: it is a secret.
            Err(e) => Sent::Later(format!("{host} did not answer: {}", e.without_url())),
            Ok(r) => match r.status().as_u16() {
                200..=299 => Sent::Yes,
                404 | 410 => Sent::Gone,
                s @ (408 | 429 | 500..=599) => Sent::Later(format!("{host} answered {s}")),
                s => {
                    let why = r.text().await.unwrap_or_default();
                    Sent::Refused(format!("{host} answered {s} {}", clip(why.trim(), 200)))
                }
            },
        }
    }
}

/// Whether `endpoint` is an address of a known push service.
fn known(endpoint: &str) -> bool {
    let Ok(u) = reqwest::Url::parse(endpoint) else {
        return false;
    };
    let host = u.host_str().unwrap_or_default();
    u.scheme() == "https"
        && u.port().is_none()
        && u.username().is_empty()
        && u.password().is_none()
        && (host == "fcm.googleapis.com"
            || host.ends_with(".push.apple.com")
            || host.ends_with(".push.services.mozilla.com")
            || host.ends_with(".notify.windows.com"))
}

struct Len(usize);

impl KeyType for Len {
    fn len(&self) -> usize {
        self.0
    }
}

fn hkdf(salt: &[u8], secret: &[u8], info: &[&[u8]], len: usize) -> Result<Vec<u8>, String> {
    let mut out = vec![0; len];
    Salt::new(HKDF_SHA256, salt)
        .extract(secret)
        .expand(info, Len(len))
        .and_then(|k| k.fill(&mut out))
        .map_err(|_| "the key of the message cannot be made".to_string())?;
    Ok(out)
}

/// The size of the one record of a message, and so its limit.
const RECORD: usize = 4096;

/// `text` encrypted for the browser with the keys `p256dh` and `auth` (RFC
/// 8291: aes128gcm, one record). `ours` and `salt` are new for each message.
fn encrypt(
    text: &[u8],
    p256dh: &[u8],
    auth: &[u8],
    ours: &PrivateKey,
    salt: &[u8; 16],
) -> Result<Vec<u8>, String> {
    let wrong = |_| "the browser gave a key that is not right".to_string();
    let public = ours.compute_public_key().map_err(wrong)?;
    let public = public.as_ref();
    let info = [b"WebPush: info\0".as_slice(), p256dh, public];
    let theirs = UnparsedPublicKey::new(&ECDH_P256, p256dh);
    let ikm = agree(
        ours,
        theirs,
        "the browser gave a key that is not right".to_string(),
        |shared| hkdf(auth, shared, &info, 32),
    )?;
    let key = hkdf(salt, &ikm, &[b"Content-Encoding: aes128gcm\0"], 16)?;
    let nonce = hkdf(salt, &ikm, &[b"Content-Encoding: nonce\0"], 12)?;
    // The byte 2 ends the last record.
    let mut body = [text, &[2]].concat();
    let sealer = LessSafeKey::new(UnboundKey::new(&AES_128_GCM, &key).map_err(wrong)?);
    let nonce = Nonce::try_assume_unique_for_key(&nonce).map_err(wrong)?;
    sealer
        .seal_in_place_append_tag(nonce, Aad::empty(), &mut body)
        .map_err(wrong)?;
    if body.len() > RECORD {
        return Err("the message is too long".into());
    }
    let mut out = salt.to_vec();
    out.extend((RECORD as u32).to_be_bytes());
    out.push(public.len() as u8);
    out.extend(public);
    out.extend(body);
    Ok(out)
}

/// The key pair that signs the messages of this deployment. The browser ties
/// an address to its public key, so it never changes.
pub(crate) async fn signer(app: &Core) -> Res<EcdsaKeyPair> {
    let broken = |_| SpaceError::Refused("the key for notifications is damaged".into());
    let saved = match app.spaces.get::<Secret>(DEPLOYMENT, KEY).await? {
        Some(s) => s,
        None => {
            let new = EcdsaKeyPair::generate_pkcs8(
                &ECDSA_P256_SHA256_FIXED_SIGNING,
                &SystemRandom::new(),
            )
            .map_err(broken)?;
            let new = Secret {
                id: KEY.into(),
                value: B64.encode(new.as_ref()),
                created: app.now(),
            };
            match app.spaces.insert(DEPLOYMENT, &new).await {
                Ok(()) => new,
                // Another node made one at the same time.
                Err(SpaceError::Refused(why)) => app
                    .spaces
                    .get::<Secret>(DEPLOYMENT, KEY)
                    .await?
                    .ok_or(SpaceError::Refused(why))?,
                Err(e) => return Err(e),
            }
        }
    };
    let der = B64
        .decode(saved.value.as_bytes())
        .map_err(|_| SpaceError::Refused("the key for notifications is damaged".into()))?;
    EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &der)
        .map_err(|_| SpaceError::Refused("the key for notifications is damaged".into()))
}

pub(crate) fn public_key(k: &EcdsaKeyPair) -> String {
    B64.encode(k.public_key().as_ref())
}

/// The proof that a message is from this deployment (RFC 8292).
fn proof(k: &EcdsaKeyPair, endpoint: &reqwest::Url, now: u64) -> Result<String, String> {
    let claims = json!({
        "aud": endpoint.origin().ascii_serialization(),
        "exp": now / 1000 + 12 * 60 * 60,
        "sub": CONTACT,
    });
    let head = B64.encode(br#"{"typ":"JWT","alg":"ES256"}"#);
    let text = format!("{head}.{}", B64.encode(claims.to_string().as_bytes()));
    let sign = k
        .sign(&SystemRandom::new(), text.as_bytes())
        .map_err(|_| "the message cannot be signed".to_string())?;
    let sign = B64.encode(sign.as_ref());
    Ok(format!("vapid t={text}.{sign}, k={}", public_key(k)))
}

/// What a push service said to a message.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Sent {
    Yes,
    /// The browser has this address no more.
    Gone,
    /// This message goes out never.
    Refused(String),
    /// Try again.
    Later(String),
}

/// The name of an item for the push service: a later message with the same
/// name replaces one that still waits. At most 32 characters.
fn topic(id: &str) -> String {
    B64.encode(&Sha256::digest(id.as_bytes())[..18])
}

pub(crate) fn keys_of(p256dh: &str, auth: &str) -> Result<(Vec<u8>, Vec<u8>), String> {
    let part = |v: &str, len: usize| {
        B64.decode(v.trim_end_matches('=').as_bytes())
            .ok()
            .filter(|b| b.len() == len)
            .ok_or_else(|| "the browser gave a key that is not right".to_string())
    };
    Ok((part(p256dh, 65)?, part(auth, 16)?))
}

/// The message in the form of a declarative push (Safari shows it with no
/// script); the service worker (web/sw.js) reads the same fields.
pub(crate) fn note(
    origin: &str,
    title: &str,
    body: &str,
    path: &str,
    tag: &str,
    open: Option<usize>,
) -> Value {
    let mut n = json!({
        "title": clip(title, 100),
        "body": clip(body, 240),
        "navigate": format!("{}{path}", origin.trim_end_matches('/')),
        "tag": tag,
    });
    if let Some(open) = open {
        n["app_badge"] = open.to_string().into();
    }
    json!({"web_push": 8030, "notification": n})
}

#[cfg(test)]
mod tests {
    use super::*;

    fn b(v: &str) -> Vec<u8> {
        B64.decode(v.as_bytes()).unwrap()
    }

    /// The example of RFC 8291, section 5 and appendix A.
    #[test]
    fn a_message_is_encrypted_as_in_the_rfc() {
        let ours = PrivateKey::from_private_key(
            &ECDH_P256,
            &b("yfWPiYE-n46HLnH0KqZOF1fJJU3MYrct3AELtAQ-oRw"),
        )
        .unwrap();
        let salt: [u8; 16] = b("DGv6ra1nlYgDCS1FRnbzlw").try_into().unwrap();
        let out = encrypt(
            b"When I grow up, I want to be a watermelon",
            &b("BCVxsr7N_eNgVRqvHtD0zTZsEc6-VV-JvLexhqUzORcxaOzi6-AYWXvTBHm4bjyPjs7Vd8pZGH6SRpkNtoIAiw4"),
            &b("BTBZMqHH6r4Tts7J_aSIgg"),
            &ours,
            &salt,
        )
        .unwrap();
        assert_eq!(
            B64.encode(&out),
            "DGv6ra1nlYgDCS1FRnbzlwAAEABBBP4z9KsN6nGRTbVYI_c7VJSPQTBtkgcy27mlmlMoZIIgDll6e3vCYLocInmYWAmS6TlzAC8wEqKK6PBru3jl7A_yl95bQpu6cVPTpK4Mqgkf1CXztLVBSt2Ks3oZwbuwXPXLWyouBWLVWGNWQexSgSxsj_Qulcy4a-fN"
        );
    }

    #[test]
    fn only_the_known_push_services_are_called() {
        for ok in [
            "https://fcm.googleapis.com/fcm/send/x",
            "https://web.push.apple.com/x",
            "https://updates.push.services.mozilla.com/wpush/v2/x",
            "https://wns2-by3p.notify.windows.com/w/?token=x",
        ] {
            assert!(known(ok), "{ok}");
        }
        for no in [
            "http://fcm.googleapis.com/x",
            "https://fcm.googleapis.com.example.com/x",
            "https://example.com/fcm.googleapis.com",
            "https://evilpush.apple.com/x",
            "https://fcm.googleapis.com:8443/x",
            "https://a@fcm.googleapis.com/x",
            "https://127.0.0.1/x",
            "fcm.googleapis.com",
        ] {
            assert!(!known(no), "{no}");
        }
    }

    #[test]
    fn a_long_text_fits_and_the_topic_is_short() {
        let n = note(
            "https://ether.example",
            &"ä".repeat(500),
            &"\"".repeat(5000),
            "/inbox",
            "i1",
            Some(3),
        );
        assert!(n.to_string().len() < 1500);
        assert_eq!(n["notification"]["navigate"], "https://ether.example/inbox");
        assert_eq!(n["notification"]["app_badge"], "3");
        assert!(topic("in_123").len() <= 32);
    }
}
