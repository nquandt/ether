//! Notifications ([`ether::push`]), against a fake push service that reads
//! each message as the browser does: an Inbox item goes one time to each
//! device of the people whose Inbox shows it, and to no other.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use aws_lc_rs::aead::{AES_128_GCM, Aad, LessSafeKey, Nonce, UnboundKey};
use aws_lc_rs::agreement::{self, ECDH_P256, PrivateKey};
use aws_lc_rs::hkdf::{HKDF_SHA256, KeyType, Salt};
use aws_lc_rs::signature::{self, ECDSA_P256_SHA256_FIXED};
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::post;
use axum::{Router, serve};
use data_encoding::BASE64URL_NOPAD as B64;
use ether::push::{DELAY_MS, LATE_MS, tick};
use ether::tools::types::{CardState, ToolCard};
use ether::types::{InboxItem, InboxKind};
use ether::{NetworkKind, Node, NodeConfig};
use ether_mesh::node_id;
use ether_trust::{CertBody, ManualWall, Membership, OwnerKey, Spaces, TrustRoot};
use serde_json::{Value, json};
use tempfile::TempDir;

const T0: u64 = 1_800_000_000;

struct Len(usize);

impl KeyType for Len {
    fn len(&self) -> usize {
        self.0
    }
}

fn derive(salt: &[u8], secret: &[u8], info: &[u8], len: usize) -> Vec<u8> {
    let mut out = vec![0; len];
    let prk = Salt::new(HKDF_SHA256, salt).extract(secret);
    prk.expand(&[info], Len(len))
        .unwrap()
        .fill(&mut out)
        .unwrap();
    out
}

/// A browser: its keys, and what its push service got for it.
struct Phone {
    key: PrivateKey,
    auth: [u8; 16],
    got: Vec<Value>,
    /// What the push service answers.
    answer: u16,
}

impl Phone {
    fn public(&self) -> Vec<u8> {
        self.key.compute_public_key().unwrap().as_ref().to_vec()
    }

    fn read(&self, body: &[u8]) -> Value {
        let (salt, rest) = body.split_at(16);
        assert_eq!(rest[..4], 4096u32.to_be_bytes());
        assert_eq!(rest[4], 65);
        let (theirs, sealed) = rest[5..].split_at(65);
        let info = [b"WebPush: info\0", self.public().as_slice(), theirs].concat();
        let peer = agreement::UnparsedPublicKey::new(&ECDH_P256, theirs);
        let ikm = agreement::agree(&self.key, peer, (), |s| {
            Ok(derive(&self.auth, s, &info, 32))
        })
        .unwrap();
        let key = derive(salt, &ikm, b"Content-Encoding: aes128gcm\0", 16);
        let nonce = derive(salt, &ikm, b"Content-Encoding: nonce\0", 12);
        let key = LessSafeKey::new(UnboundKey::new(&AES_128_GCM, &key).unwrap());
        let nonce = Nonce::try_assume_unique_for_key(&nonce).unwrap();
        let mut text = sealed.to_vec();
        let text = key.open_in_place(nonce, Aad::empty(), &mut text).unwrap();
        let (end, text) = text.split_last().unwrap();
        assert_eq!(*end, 2);
        serde_json::from_slice(text).unwrap()
    }
}

type Phones = Arc<Mutex<HashMap<String, Phone>>>;

async fn receive(
    State((phones, origin)): State<(Phones, String)>,
    Path(name): Path<String>,
    h: HeaderMap,
    body: Bytes,
) -> StatusCode {
    let head = |n: &str| h[n].to_str().unwrap().to_string();
    assert_eq!(head("content-encoding"), "aes128gcm");
    assert_eq!(head("ttl"), "86400");
    assert!(head("topic").len() <= 32);
    let auth = head("authorization");
    let (token, key) = auth
        .strip_prefix("vapid t=")
        .and_then(|a| a.split_once(", k="))
        .unwrap();
    let (text, sign) = token.rsplit_once('.').unwrap();
    let key = B64.decode(key.as_bytes()).unwrap();
    signature::UnparsedPublicKey::new(&ECDSA_P256_SHA256_FIXED, key)
        .verify(text.as_bytes(), &B64.decode(sign.as_bytes()).unwrap())
        .unwrap();
    let claims = text.split_once('.').unwrap().1;
    let claims: Value = serde_json::from_slice(&B64.decode(claims.as_bytes()).unwrap()).unwrap();
    assert_eq!(claims["aud"], origin);
    let mut phones = phones.lock().unwrap();
    let phone = phones.get_mut(&name).unwrap();
    if phone.answer == 201 {
        let got = phone.read(&body);
        phone.got.push(got["notification"].clone());
    }
    StatusCode::from_u16(phone.answer).unwrap()
}

struct Client {
    http: reqwest::Client,
    base: String,
    cookie: Option<String>,
}

impl Client {
    async fn send(&mut self, method: &str, path: &str, body: Value) -> (StatusCode, Value) {
        let url = format!("{}/api/v1{path}", self.base);
        let mut req = self.http.request(method.parse().unwrap(), url);
        if let Some(c) = &self.cookie {
            req = req.header("cookie", c);
        }
        if !body.is_null() {
            req = req.json(&body);
        }
        let resp = req.send().await.unwrap();
        if let Some(c) = resp.headers().get("set-cookie") {
            self.cookie = Some(c.to_str().unwrap().split(';').next().unwrap().into());
        }
        let status = resp.status();
        let text = resp.text().await.unwrap();
        (status, serde_json::from_str(&text).unwrap_or(Value::Null))
    }

    async fn ok(&mut self, method: &str, path: &str, body: Value) -> Value {
        let (s, v) = self.send(method, path, body).await;
        assert!(s.is_success(), "{method} {path}: {s} {v}");
        v
    }
}

struct World {
    _tmp: TempDir,
    node: Node,
    phones: Phones,
    service: String,
    ana: Client,
    ben: Client,
    ana_id: String,
    team: String,
    now: u64,
}

impl World {
    async fn new() -> World {
        let phones = Phones::default();
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let service = format!("http://{}", l.local_addr().unwrap());
        let router = Router::new()
            .route("/{name}", post(receive))
            .with_state((phones.clone(), service.clone()));
        tokio::spawn(async move { serve(l, router).await.unwrap() });

        let tmp = TempDir::new().unwrap();
        let owner = OwnerKey::generate();
        let trust = TrustRoot {
            deployment: "dep-1".into(),
            owners: vec![owner.id()],
        };
        let dir = tmp.path().join("node");
        let id = node_id(&dir).unwrap().to_string();
        let body = CertBody::new("dep-1", &id, "node", Spaces::All, T0);
        let m = Membership {
            trust,
            cert: owner.certify(&body),
        };
        let mut cfg = NodeConfig::new(
            tmp.path().join("referee"),
            vec!["default".into()],
            NetworkKind::Direct,
        );
        cfg.http = "127.0.0.1:0".into();
        cfg.slots = 0;
        // The test sends when it wants.
        cfg.scheduler = false;
        let node = Node::start(&dir, &cfg, Some(m), ManualWall::new(T0))
            .await
            .expect("node starts");
        let now = T0 * 1000;
        node.app().set_clock(move || now);
        let client = || Client {
            http: reqwest::Client::new(),
            base: format!("http://{}", node.http()),
            cookie: None,
        };
        let (mut ana, mut ben) = (client(), client());
        let (code, _) = node.app().new_claim(true).await.unwrap();
        let claim = json!({"code": code, "name": "Ana"});
        ana.ok("POST", "/claim", claim).await;
        let inv = ana.ok("POST", "/invites", Value::Null).await;
        let claim = json!({"code": inv["code"], "name": "Ben"});
        ben.ok("POST", "/claim", claim).await;
        let me = ana.ok("GET", "/me", Value::Null).await;
        let team = node.app().deployment().await.unwrap().unwrap().team_space;
        World {
            ana_id: me["person"]["id"].as_str().unwrap().into(),
            _tmp: tmp,
            node,
            phones,
            service,
            ana,
            ben,
            team,
            now,
        }
    }

    /// A new browser with an address at the fake push service.
    fn phone(&self, name: &str) -> Value {
        let mut auth = [0; 16];
        getrandom::fill(&mut auth).unwrap();
        let p = Phone {
            key: PrivateKey::generate(&ECDH_P256).unwrap(),
            auth,
            got: vec![],
            answer: 201,
        };
        let on = json!({
            "endpoint": format!("{}/{name}", self.service),
            "p256dh": B64.encode(&p.public()),
            "auth": B64.encode(&auth),
            "origin": "https://ether.example/",
        });
        self.phones.lock().unwrap().insert(name.into(), p);
        on
    }

    /// Both people turn the notifications on.
    async fn on(&mut self) {
        self.node.app().push.allow_any_service();
        let (a, b) = (self.phone("ana"), self.phone("ben"));
        self.ana.ok("PUT", "/me/push", a).await;
        self.ben.ok("PUT", "/me/push", b).await;
    }

    async fn item(&self, id: &str, person: Option<&str>, created: u64) {
        let i = InboxItem {
            id: id.into(),
            space: self.team.clone(),
            kind: InboxKind::Question,
            project: None,
            thread: Some("t1".into()),
            run: None,
            agent: None,
            person: person.map(String::from),
            title: format!("Question {id}"),
            body: String::new(),
            options: vec![],
            answer: None,
            resolved: None,
            snoozed_until: None,
            created,
            effect: None,
            about: None,
            asker: None,
            pushed: None,
        };
        self.node.app().inbox(i).await.unwrap();
    }

    async fn patch(&self, id: &str, patch: Value) {
        let sp = &self.node.app().spaces;
        sp.patch::<InboxItem>(&self.team, id, patch).await.unwrap();
    }

    /// The leader looks `ms` after the start.
    async fn tick(&self, ms: u64) {
        tick(self.node.app(), self.now + ms).await.unwrap();
    }

    fn got(&self, name: &str) -> Vec<String> {
        let phones = self.phones.lock().unwrap();
        let got = phones[name].got.iter();
        got.map(|n| n["tag"].as_str().unwrap().into()).collect()
    }

    fn answers(&self, name: &str, status: u16) {
        self.phones.lock().unwrap().get_mut(name).unwrap().answer = status;
    }

    async fn is_on(c: &mut Client) -> bool {
        !c.ok("GET", "/me/push", Value::Null).await["endpoint"].is_null()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_item_goes_once_to_the_people_who_see_it() {
    let mut w = World::new().await;
    w.on().await;
    w.item("mine", Some(&w.ana_id), w.now).await;
    w.item("all", None, w.now).await;
    w.item("old", None, w.now - 1).await;
    w.item("quick", None, w.now).await;

    // It waits a moment: an item that closes at once disturbs nobody.
    w.tick(DELAY_MS - 1).await;
    assert!(w.got("ana").is_empty());
    w.patch("quick", json!({"resolved": w.now + 5})).await;
    w.tick(DELAY_MS).await;
    let mut ana = w.got("ana");
    ana.sort();
    assert_eq!(ana, ["all", "mine"]);
    assert_eq!(w.got("ben"), ["all"]);
    w.tick(DELAY_MS + 1).await;
    w.tick(DELAY_MS * 2).await;
    assert_eq!((w.got("ana").len(), w.got("ben").len()), (2, 1));

    let n = w.phones.lock().unwrap()["ben"].got[0].clone();
    assert_eq!(n["title"], "An agent asks");
    assert_eq!(n["body"], "Question all");
    let page = format!("https://ether.example/threads/{}/t1", w.team);
    assert_eq!(n["navigate"], page);
    // "all" and "old" are open for Ben.
    assert_eq!(n["app_badge"], "2");
    w.node.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_snoozed_item_goes_again_and_a_late_one_never() {
    let mut w = World::new().await;
    w.on().await;
    w.item("a", None, w.now).await;
    w.tick(DELAY_MS).await;
    assert_eq!(w.got("ben"), ["a"]);
    let back = 5 * DELAY_MS;
    w.patch("a", json!({"snoozed_until": w.now + back})).await;
    w.tick(back).await;
    assert_eq!(w.got("ben"), ["a"]);
    w.tick(back + DELAY_MS).await;
    assert_eq!(w.got("ben"), ["a", "a"]);

    w.item("late", None, w.now + 1).await;
    w.tick(LATE_MS + 1).await;
    assert_eq!(w.got("ben"), ["a", "a"]);
    w.node.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_service_that_fails_gets_it_again_and_a_dead_address_goes() {
    let mut w = World::new().await;
    w.on().await;
    w.answers("ana", 503);
    w.answers("ben", 410);
    w.item("a", None, w.now).await;
    w.tick(DELAY_MS).await;
    assert!(!World::is_on(&mut w.ben).await);
    assert!(World::is_on(&mut w.ana).await);

    // Ben turns it on again: he does not get what came before.
    let b = w.phone("ben2");
    w.node.app().set_clock({
        let at = w.now + DELAY_MS;
        move || at
    });
    w.ben.ok("PUT", "/me/push", b).await;
    w.answers("ana", 201);
    w.tick(DELAY_MS + 1000).await;
    assert!(w.got("ana").is_empty(), "too early");
    w.tick(DELAY_MS + 60_000).await;
    assert_eq!(w.got("ana"), ["a"]);
    w.tick(DELAY_MS + 200_000).await;
    assert_eq!(w.got("ana"), ["a"]);
    assert!(w.got("ben2").is_empty());
    w.node.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_device_turns_it_on_tests_it_and_ends_it() {
    let mut w = World::new().await;
    // Only the known push services.
    let a = w.phone("ana");
    let (s, v) = w.ana.send("PUT", "/me/push", a.clone()).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    w.node.app().push.allow_any_service();
    let mut wrong = a.clone();
    wrong["p256dh"] = "AAAA".into();
    let (s, _) = w.ana.send("PUT", "/me/push", wrong).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);

    let (s, _) = w.ana.send("POST", "/me/push/test", Value::Null).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    w.ana.ok("PUT", "/me/push", a.clone()).await;
    w.ana.ok("POST", "/me/push/test", Value::Null).await;
    assert_eq!(w.got("ana"), ["test"]);
    let devices = w.ana.ok("GET", "/me/devices", Value::Null).await;
    assert_eq!(devices[0]["notifications"], true);
    w.answers("ana", 403);
    let (_, v) = w.ana.send("POST", "/me/push/test", Value::Null).await;
    assert!(v.to_string().contains("403"), "{v}");
    w.answers("ana", 201);

    // The browser is Ben's now: Ana's session gets nothing on it.
    w.ben.ok("PUT", "/me/push", a.clone()).await;
    assert!(!World::is_on(&mut w.ana).await);
    w.ben.ok("DELETE", "/me/push", Value::Null).await;
    assert!(!World::is_on(&mut w.ben).await);

    // A sign-out ends it.
    w.ben.ok("PUT", "/me/push", a).await;
    w.ben.ok("POST", "/sign-out", Value::Null).await;
    w.item("a", None, w.now).await;
    w.tick(DELAY_MS).await;
    assert_eq!(w.got("ana"), ["test"]);
    w.node.stop().await;
}

/// An agent asks to do a step: its person gets it. A card that the person
/// made is no news for them.
#[tokio::test(flavor = "multi_thread")]
async fn a_card_that_waits_goes_to_its_person() {
    let mut w = World::new().await;
    w.on().await;
    let me = w.ana.ok("GET", "/me", Value::Null).await;
    let space = me["person"]["space"].as_str().unwrap().to_string();
    let card = |id: &str, run: Option<&str>| ToolCard {
        id: id.into(),
        space: space.clone(),
        thread: "t9".into(),
        run: run.map(String::from),
        person: w.ana_id.clone(),
        tool: "make_thread".into(),
        tool_version: 1,
        label: None,
        title: "Make a thread in App".into(),
        lines: vec![],
        action: Value::Null,
        state: CardState::Waiting,
        result: None,
        link: None,
        created: w.now,
        decided: None,
        version: 0,
        pushed: None,
    };
    let (asks, own) = (card("asks", Some("r1")), card("own", None));
    let sp = &w.node.app().spaces;
    // The node opens the personal space again if it just let it go.
    for c in [&own, &asks] {
        while sp.put(&space, c).await.is_err() {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    }
    while w.got("ana").is_empty() {
        let _ = sp.get::<ToolCard>(&space, "asks").await;
        w.tick(DELAY_MS).await;
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    w.tick(DELAY_MS * 2).await;
    assert_eq!(w.got("ana"), ["asks"]);
    assert!(w.got("ben").is_empty());
    let n = w.phones.lock().unwrap()["ana"].got[0].clone();
    assert_eq!(n["title"], "Needs your approval");
    assert_eq!(
        n["navigate"],
        format!("https://ether.example/threads/{space}/t9")
    );
    w.node.stop().await;
}
