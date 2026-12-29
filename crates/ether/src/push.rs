//! Push notifications for the installed web app (Web Push, RFC 8030, 8291
//! and 8292): an Inbox item that needs a person shows on their phone or
//! computer, also when Ether is not open.
//!
//! **A device turns it on for itself.** The browser gives an address at its
//! maker's push service (Apple, Google, Mozilla, Microsoft) and two keys.
//! They are on the [`Session`] of the device, so a sign-out, the end of a
//! session and the removal of a person stop the notifications too.
//!
//! **What goes out.** The text is encrypted for the browser; the push service
//! sees only that something came, and when. The node sends only to the known
//! push services (`service`): a person gives the address, and the node must
//! not call other addresses for them.
//!
//! **When.** The leader of a space looks at its open Inbox items ([`tick`]).
//! An item goes to each person whose Inbox shows it, [`DELAY_MS`] after it
//! came, so one that closes at once disturbs nobody. A card of an agent that
//! waits for approval goes to its person in the same way. A snoozed item goes out
//! when it comes back. [`InboxItem::pushed`] keeps that it went out. A device
//! gets nothing from before it turned the notifications on, and nothing that
//! is older than [`LATE_MS`].
//!
//! **Without an Inbox item.** The end of a turn, a question in a local
//! session, and a command with no output, are a [`Notice`]. The end of a turn goes only to a device that
//! wants it ([`PushTo::finished`]).

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use aws_lc_rs::aead::{AES_128_GCM, Aad, LessSafeKey, Nonce, UnboundKey};
use aws_lc_rs::agreement::{ECDH_P256, PrivateKey, UnparsedPublicKey, agree};
use aws_lc_rs::hkdf::{HKDF_SHA256, KeyType, Salt};
use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair};
use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use axum_extra::extract::cookie::CookieJar;
use data_encoding::BASE64URL_NOPAD as B64;
use futures_util::future::join_all;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::sync::Mutex;
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use crate::api::{S, shows};
use crate::app::App;
use crate::notice::{About, Fate, Notice, look};
use ether_api::setup::ApiError;
use ether_core::facts::Core;
use ether_core::spaces::{Res, SpaceError};
use ether_data::model::{Cmd, DEPLOYMENT, Obj, Query};
use ether_data::tool_types::{CardState, ToolCard};
use ether_data::types::{Agent, InboxItem, InboxKind, Person, Project, PushTo, Secret, Session};
use ether_git::events::clip;
use ether_http::{Fail, R, bad, me_and_session};

/// An item waits this long: one that closes at once disturbs nobody.
pub const DELAY_MS: u64 = 10_000;

use ether_api::local::LATE_MS;

/// The time between two tries of an item that did not go out.
const AGAIN_MS: u64 = 60_000;

/// The push service keeps a message this long for a device that is off.
const TTL_S: u64 = 24 * 60 * 60;

/// The secret with the key that signs the messages of this deployment.
const KEY: &str = "push-key";

/// Who a push service can ask about the messages. It must be a web address
/// or a mail address; the address of this deployment is private.
const CONTACT: &str = "https://github.com/nquandt/ether";

/// What the state of the sender is for: no space is read again when nothing
/// changed in it.
#[derive(Default)]
struct Seen {
    /// The number of the last write that was looked at, for each space where
    /// nothing waits.
    quiet: HashMap<String, u64>,
    /// The next try of an item that did not go out everywhere.
    again: HashMap<String, u64>,
    /// The items, with their time, that a device has.
    done: HashSet<(String, u64, String)>,
}

pub struct Push {
    http: reqwest::Client,
    /// Tests send to a push service on this computer.
    any_service: AtomicBool,
    seen: Mutex<Seen>,
}

impl Default for Push {
    fn default() -> Push {
        Push {
            http: reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(Duration::from_secs(15))
                .build()
                .expect("the HTTP client starts"),
            any_service: AtomicBool::new(false),
            seen: Mutex::default(),
        }
    }
}

impl Push {
    /// Lets devices have an address outside the known push services. For
    /// tests.
    pub fn allow_any_service(&self) {
        self.any_service.store(true, Ordering::SeqCst);
    }

    fn may_call(&self, endpoint: &str) -> bool {
        service(endpoint) || self.any_service.load(Ordering::SeqCst)
    }
}

/// Whether `endpoint` is an address of a known push service.
fn service(endpoint: &str) -> bool {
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

// ---- The message ----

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
async fn signer(app: &Core) -> Res<EcdsaKeyPair> {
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

fn public_key(k: &EcdsaKeyPair) -> String {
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
enum Sent {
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

async fn send(app: &App, key: &EcdsaKeyPair, to: &PushTo, id: &str, note: &Value) -> Sent {
    let message = || -> Result<(reqwest::Url, Vec<u8>, String), String> {
        if !app.push.may_call(&to.endpoint) {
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
    let answer = app
        .push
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

fn keys_of(p256dh: &str, auth: &str) -> Result<(Vec<u8>, Vec<u8>), String> {
    let part = |v: &str, len: usize| {
        B64.decode(v.trim_end_matches('=').as_bytes())
            .ok()
            .filter(|b| b.len() == len)
            .ok_or_else(|| "the browser gave a key that is not right".to_string())
    };
    Ok((part(p256dh, 65)?, part(auth, 16)?))
}

// ---- What a notification says ----

/// The first line: what it is, and where.
fn heading(i: &InboxItem, agent: Option<&str>, project: Option<&str>) -> String {
    let who = agent.unwrap_or("An agent");
    let what = match i.kind {
        InboxKind::Question => format!("{who} asks"),
        InboxKind::Review => "Ready for review".into(),
        InboxKind::Failed => "A run failed".into(),
        InboxKind::Budget => "Budget".into(),
        InboxKind::Paused => "Ether was paused".into(),
        InboxKind::Certificate => "Certificate".into(),
        InboxKind::Problem => "Problem".into(),
        InboxKind::Join => "Request to join".into(),
    };
    match project {
        Some(p) => format!("{what} · {p}"),
        None => what,
    }
}

/// The message in the form of a declarative push (Safari shows it with no
/// script); the service worker (web/sw.js) reads the same fields.
fn note(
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

/// What goes out: an item of the Inbox, a card that waits for approval, or a
/// notice with its text.
enum What {
    Item(InboxItem),
    Card(ToolCard),
    Notice {
        n: Notice,
        space: String,
        title: String,
        body: String,
    },
}

impl What {
    fn id(&self) -> &str {
        match self {
            What::Item(i) => &i.id,
            What::Card(c) => &c.id,
            What::Notice { n, .. } => &n.id,
        }
    }

    /// The time from which it needs the person, if it does.
    fn due(&self) -> Option<u64> {
        match self {
            What::Item(i) => {
                let at = i.snoozed_until.unwrap_or(i.created);
                (i.resolved.is_none() && i.pushed.is_none_or(|p| p < at)).then_some(at)
            }
            // A card without a run is one that the person just made.
            What::Card(c) => {
                (c.state == CardState::Waiting && c.run.is_some() && c.pushed.is_none())
                    .then_some(c.created)
            }
            What::Notice { n, .. } => Some(n.at),
        }
    }

    fn is_for(&self, p: &Person, projects: &[Project]) -> bool {
        match self {
            What::Item(i) => shows(i, p, projects),
            What::Card(c) => c.person == p.id,
            What::Notice { n, .. } => n.person == p.id,
        }
    }

    /// Whether a device of such a person wants it.
    fn is_wanted(&self, to: &PushTo) -> bool {
        match self {
            What::Notice { n, .. } => match n.about {
                About::Finished { .. } => to.finished,
                About::Asks { .. } | About::Quiet { .. } => true,
            },
            _ => true,
        }
    }

    fn heading(&self, agents: &[Agent], projects: &[Project]) -> String {
        let i = match self {
            What::Item(i) => i,
            What::Card(_) => return "Needs your approval".into(),
            What::Notice { title, .. } => return title.clone(),
        };
        let agent = agents.iter().find(|a| Some(&a.id) == i.agent.as_ref());
        let project = projects.iter().find(|p| Some(&p.id) == i.project.as_ref());
        heading(
            i,
            agent.map(|a| a.name.as_str()),
            project.map(|p| p.name.as_str()),
        )
    }

    fn title(&self) -> &str {
        match self {
            What::Item(i) => &i.title,
            What::Card(c) => &c.title,
            What::Notice { body, .. } => body,
        }
    }

    /// The page where the person can act on it.
    fn page(&self) -> String {
        match self {
            What::Item(InboxItem {
                space,
                thread: Some(t),
                ..
            })
            | What::Card(ToolCard {
                space, thread: t, ..
            }) => format!("/threads/{space}/{t}"),
            What::Item(_) => "/inbox".into(),
            What::Notice { n, space, .. } => format!("/threads/{space}/{}", n.thread),
        }
    }

    async fn mark(&self, app: &Core, space: &str, now: u64) -> Res<()> {
        let kind = match self {
            What::Item(_) => InboxItem::KIND,
            What::Card(_) => ToolCard::KIND,
            What::Notice { n, .. } => return app.spaces.delete::<Notice>(space, &n.id).await,
        };
        patch(app, space, kind, self.id(), json!({ "pushed": now })).await
    }
}

// ---- The sender ----

struct Reader {
    person: Person,
    devices: Vec<(String, PushTo)>,
}

/// The people with a device that takes notifications.
async fn readers(app: &Core, now: u64) -> Res<Vec<Reader>> {
    let mut by: HashMap<String, Vec<(String, PushTo)>> = HashMap::new();
    for s in app.spaces.every::<Session>(DEPLOYMENT, None).await? {
        if let Some(to) = s.push
            && s.expires > now
        {
            by.entry(s.person).or_default().push((s.id, to));
        }
    }
    let mut out = Vec::new();
    for (id, devices) in by {
        if let Some(person) = app.spaces.get::<Person>(DEPLOYMENT, &id).await?
            && !person.removed
            && !person.inactive
        {
            out.push(Reader { person, devices });
        }
    }
    Ok(out)
}

/// How many open items the Inbox of the person shows. Like the Inbox, it
/// leaves out a personal space that no node holds now.
async fn open_items(app: &Core, p: &Person, projects: &[Project], now: u64) -> Option<usize> {
    let mut n = 0;
    for space in app.spaces_of(p).await.ok()? {
        let list = match newest(app, &space).await {
            Err(SpaceError::Unavailable(_)) if space == p.space => continue,
            list => list.ok()?,
        };
        n += list
            .iter()
            .filter(|i| i.resolved.is_none() && i.snoozed_until.is_none_or(|t| t <= now))
            .filter(|i| shows(i, p, projects))
            .count();
    }
    if let Ok(cards) = app.spaces.list::<ToolCard>(&p.space, None).await {
        n += cards
            .iter()
            .filter(|c| c.person == p.id)
            .filter(|c| matches!(c.state, CardState::Waiting | CardState::Failed))
            .count();
    }
    Some(n)
}

/// The items that the Inbox shows of a space.
pub(crate) async fn newest(app: &Core, space: &str) -> Res<Vec<InboxItem>> {
    let q = Query::List {
        kind: "inbox".into(),
        parent: None,
        after: None,
        limit: Some(200),
        desc: true,
    };
    app.spaces.list_q::<InboxItem>(space, q).await
}

/// Changes an object, if it is still there.
async fn patch(app: &Core, space: &str, kind: &str, id: &str, patch: Value) -> Res<()> {
    let cmd = Cmd::Patch {
        kind: kind.into(),
        id: id.into(),
        patch,
    };
    match app.spaces.write(space, cmd).await {
        Ok(_) | Err(SpaceError::Refused(_)) => Ok(()),
        Err(e) => Err(e),
    }
}

/// The device takes no notifications any more.
async fn forget(app: &Core, session: &str) -> Res<()> {
    let off = json!({ "push": null });
    patch(app, DEPLOYMENT, Session::KIND, session, off).await
}

/// Sends what is due in the spaces that this node leads. A space that this
/// node just lost does not stop the others.
pub async fn tick(app: &Arc<App>, now: u64) -> Res<()> {
    let mut seen = app.push.seen.lock().await;
    let spaces = app.spaces.leading();
    seen.quiet.retain(|s, _| spaces.contains(s));
    seen.again.retain(|_, at| now < *at + LATE_MS);
    seen.done.retain(|(_, at, _)| now < *at + LATE_MS);
    let mut result = Ok(());
    for space in spaces.iter().filter(|s| *s != DEPLOYMENT) {
        match tick_space(app, space, &mut seen, now).await {
            Ok(()) | Err(SpaceError::Unavailable(_)) => {}
            Err(e) => result = Err(e),
        }
    }
    result
}

async fn tick_space(app: &Arc<App>, space: &str, seen: &mut Seen, now: u64) -> Res<()> {
    let seq = app.spaces.seq(space).await?;
    if seen.quiet.get(space) == Some(&seq) {
        return Ok(());
    }
    let mut waits = false;
    let mut out = Vec::new();
    let items = newest(app, space).await?.into_iter().map(What::Item);
    let cards = app.spaces.list::<ToolCard>(space, None).await?;
    for w in items.chain(cards.into_iter().map(What::Card)) {
        // The items of the demo are no work of a person.
        if crate::seed::is_seed(w.id()) {
            continue;
        }
        let Some(at) = w.due().filter(|at| now < at + LATE_MS) else {
            continue;
        };
        let from = seen.again.get(w.id()).copied().unwrap_or(0);
        if now < (at + DELAY_MS).max(from) {
            waits = true;
        } else {
            out.push((at, w));
        }
    }
    let mut notices = Vec::new();
    for n in app.spaces.list::<Notice>(space, None).await? {
        let from = seen.again.get(&n.id).copied().unwrap_or(0);
        if n.at + LATE_MS <= now {
            app.spaces.delete::<Notice>(space, &n.id).await?;
        } else if now < (n.at + DELAY_MS).max(from) {
            waits = true;
        } else {
            notices.push(n);
        }
    }
    if !notices.is_empty() {
        out.extend(news(app, space, notices, now).await?);
    }
    if !out.is_empty() {
        waits |= send_all(app, space, out, seen, now).await?;
    }
    if waits {
        seen.quiet.remove(space);
    } else {
        // A write after this read has a higher number.
        seen.quiet.insert(space.into(), seq);
    }
    Ok(())
}

/// The notices that are still news, with their text. The others go, unless
/// their time comes later.
async fn news(app: &Core, space: &str, notices: Vec<Notice>, now: u64) -> Res<Vec<(u64, What)>> {
    let readers = readers(app, now).await?;
    let Some(team) = app.deployment().await?.map(|d| d.team_space) else {
        return Ok(Vec::new());
    };
    let projects = app.spaces.every::<Project>(&team, None).await?;
    let mut out = Vec::new();
    for n in notices {
        let at = n.at;
        let mut w = What::Notice {
            n: n.clone(),
            space: space.into(),
            title: String::new(),
            body: String::new(),
        };
        // Most people have no such device: then nothing more is read.
        let reader = readers.iter().find(|r| {
            r.person.id == n.person
                && app.can_see(&r.person, space, &team)
                && r.devices.iter().any(|(_, to)| w.is_wanted(to))
        });
        let fate = match reader {
            Some(r) => look(app, space, &n, &r.person, &projects, now).await?,
            None => Fate::Drop,
        };
        match fate {
            Fate::Hold => {}
            Fate::Drop => w.mark(app, space, now).await?,
            Fate::Send { title: t, body: b } => {
                if let What::Notice { title, body, .. } = &mut w {
                    (*title, *body) = (t, b);
                }
                out.push((at, w));
            }
        }
    }
    Ok(out)
}

/// Sends `items` of `space` to each device that must have them. True when
/// one must go again.
async fn send_all(
    app: &Arc<App>,
    space: &str,
    items: Vec<(u64, What)>,
    seen: &mut Seen,
    now: u64,
) -> Res<bool> {
    let readers = readers(app, now).await?;
    if readers.is_empty() {
        return Ok(false);
    }
    let Some(team) = app.deployment().await?.map(|d| d.team_space) else {
        return Ok(false);
    };
    let projects = app.spaces.every::<Project>(&team, None).await?;
    let agents = app.spaces.every::<Agent>(&team, None).await?;
    let key = signer(app).await?;
    let mut waits = false;
    for (at, w) in items {
        let title = w.heading(&agents, &projects);
        let id = w.id();
        let mut calls = Vec::new();
        for r in &readers {
            if !app.can_see(&r.person, space, &team) || !w.is_for(&r.person, &projects) {
                continue;
            }
            let mine: Vec<_> = r
                .devices
                .iter()
                .filter(|(s, to)| {
                    to.since <= at
                        && w.is_wanted(to)
                        && !seen.done.contains(&(id.into(), at, s.clone()))
                })
                .collect();
            if mine.is_empty() {
                continue;
            }
            // A notice is not in the Inbox: the number stays.
            let open = match &w {
                What::Notice { .. } => None,
                _ => open_items(app, &r.person, &projects, now).await,
            };
            for (session, to) in mine {
                let n = note(&to.origin, &title, w.title(), &w.page(), id, open);
                let key = &key;
                calls.push(async move { (session, send(app, key, to, id, &n).await) });
            }
        }
        if calls.is_empty() {
            // For nobody with a device: no write. When each device has it, the
            // mark was not written yet.
            let has = seen.done.iter().any(|(i, t, _)| i == id && *t == at);
            if !has && !matches!(w, What::Notice { .. }) {
                continue;
            }
        }
        let mut again = false;
        for (session, sent) in join_all(calls).await {
            match sent {
                Sent::Yes => {}
                Sent::Gone => forget(app, session).await?,
                Sent::Refused(why) => eprintln!("a notification was refused: {why}"),
                Sent::Later(why) => {
                    eprintln!("a notification waits: {why}");
                    again = true;
                    continue;
                }
            }
            seen.done.insert((id.into(), at, session.clone()));
        }
        if again {
            seen.again.insert(id.into(), now + AGAIN_MS);
            waits = true;
        } else {
            w.mark(app, space, now).await?;
        }
    }
    Ok(waits)
}

// ---- The routes ----

/// The notifications of the device of this request.
#[derive(Serialize, ToSchema)]
pub struct PushView {
    /// The key that the browser ties the address to.
    pub key: String,
    /// The address of this device; none when the notifications are off.
    pub endpoint: Option<String>,
    /// The device also gets a notification when an agent finishes.
    pub finished: bool,
}

/// What this device gets a notification for, besides what needs the person.
#[derive(Deserialize, ToSchema)]
pub struct PushChange {
    /// The end of a turn that the person started.
    pub finished: bool,
}

/// What the browser gives for this device.
#[derive(Deserialize, ToSchema)]
pub struct PushOn {
    pub endpoint: String,
    pub p256dh: String,
    pub auth: String,
    /// The address of the web app on this device, for the link of a
    /// notification.
    pub origin: String,
}

/// Whether this device takes notifications, and the key to turn them on.
#[utoipa::path(get, path = "/me/push", tag = "setup",
    responses((status = 200, body = PushView), (status = 401, body = ApiError)))]
async fn my_push(State(app): S, jar: CookieJar) -> R<PushView> {
    let (s, _) = me_and_session(&app.gate, &jar).await?;
    Ok(Json(PushView {
        key: public_key(&signer(&app).await?),
        finished: s.push.as_ref().is_some_and(|p| p.finished),
        endpoint: s.push.map(|p| p.endpoint),
    }))
}

/// Turns the notifications on for this device.
#[utoipa::path(put, path = "/me/push", tag = "setup", request_body = PushOn,
    responses((status = 204), (status = 400, body = ApiError), (status = 401, body = ApiError)))]
async fn turn_push_on(
    State(app): S,
    jar: CookieJar,
    Json(b): Json<PushOn>,
) -> Result<StatusCode, Fail> {
    let (s, _) = me_and_session(&app.gate, &jar).await?;
    if b.endpoint.len() > 2000 || !app.push.may_call(&b.endpoint) {
        return Err(bad(
            "Ether does not know the push service of this browser. It knows those of Apple, Google, Mozilla and Microsoft",
        ));
    }
    keys_of(&b.p256dh, &b.auth).map_err(bad)?;
    let origin = reqwest::Url::parse(&b.origin)
        .ok()
        .filter(|u| matches!(u.scheme(), "http" | "https"))
        .ok_or_else(|| bad("the address of the web app is not right"))?
        .origin()
        .ascii_serialization();
    // One browser has one address: a session that ended here without a
    // sign-out, also of another person, must not get notifications on it.
    for other in app.spaces.every::<Session>(DEPLOYMENT, None).await? {
        if other.id != s.id && other.push.is_some_and(|p| p.endpoint == b.endpoint) {
            forget(&app, &other.id).await?;
        }
    }
    // A new address of a device that had one: it misses nothing.
    let (since, finished) = s
        .push
        .map_or_else(|| (app.now(), false), |p| (p.since, p.finished));
    let to = PushTo {
        endpoint: b.endpoint,
        p256dh: b.p256dh,
        auth: b.auth,
        origin,
        since,
        finished,
    };
    app.spaces
        .patch::<Session>(DEPLOYMENT, &s.id, json!({ "push": to }))
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Changes what this device gets a notification for.
#[utoipa::path(patch, path = "/me/push", tag = "setup", request_body = PushChange,
    responses((status = 204), (status = 400, body = ApiError), (status = 401, body = ApiError)))]
async fn change_push(
    State(app): S,
    jar: CookieJar,
    Json(b): Json<PushChange>,
) -> Result<StatusCode, Fail> {
    let (s, _) = me_and_session(&app.gate, &jar).await?;
    let Some(to) = s.push else {
        return Err(bad("the notifications are off on this device"));
    };
    let to = PushTo {
        finished: b.finished,
        ..to
    };
    app.spaces
        .patch::<Session>(DEPLOYMENT, &s.id, json!({ "push": to }))
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Turns the notifications off for this device.
#[utoipa::path(delete, path = "/me/push", tag = "setup",
    responses((status = 204), (status = 401, body = ApiError)))]
async fn turn_push_off(State(app): S, jar: CookieJar) -> Result<StatusCode, Fail> {
    let (s, _) = me_and_session(&app.gate, &jar).await?;
    forget(&app, &s.id).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Sends a notification to this device now, so the person sees that it
/// works, or why not.
#[utoipa::path(post, path = "/me/push/test", tag = "setup",
    responses((status = 204), (status = 400, body = ApiError), (status = 401, body = ApiError)))]
async fn test_push(State(app): S, jar: CookieJar) -> Result<StatusCode, Fail> {
    let (s, _) = me_and_session(&app.gate, &jar).await?;
    let to = s
        .push
        .ok_or_else(|| bad("the notifications are off on this device"))?;
    let key = signer(&app).await?;
    let n = note(
        &to.origin,
        "Ether",
        "Notifications work on this device.",
        "/settings/my-devices",
        "test",
        None,
    );
    match send(&app, &key, &to, &format!("test-{}", s.id), &n).await {
        Sent::Yes => Ok(StatusCode::NO_CONTENT),
        Sent::Gone => {
            forget(&app, &s.id).await?;
            Err(bad(
                "This browser takes the notifications no more. Turn them on again",
            ))
        }
        Sent::Refused(why) | Sent::Later(why) => {
            Err(bad(format!("The notification did not go out: {why}")))
        }
    }
}

pub fn routes() -> OpenApiRouter<Arc<App>> {
    OpenApiRouter::new()
        .routes(routes!(my_push, turn_push_on, change_push, turn_push_off))
        .routes(routes!(test_push))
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
            assert!(service(ok), "{ok}");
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
            assert!(!service(no), "{no}");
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
