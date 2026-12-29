//! Notifications ([`ether::push`]), against a fake push service that reads
//! each message as the browser does: an Inbox item goes one time to each
//! device of the people whose Inbox shows it, and to no other. The end of a
//! turn and a question of a local session go out without an item
//! ([`ether::notice`]).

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
use ether::Node;
use ether::notice::Notice;
use ether::push::{DELAY_MS, tick};
use ether::runner::start_run_once;
use ether_api::local::LATE_MS;
use ether_config::config::{NetworkKind, NodeConfig};
use ether_data::model::{Cmd, NewEffect, Obj};
use ether_data::tool_types::{CardState, ToolCard};
use ether_data::types::{
    ActsAs, AuthorKind, InboxItem, InboxKind, Message, Person, QuietCommand, Run, RunState,
    Session, Thread, ThreadState,
};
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

// ---- The end of a turn ----

/// The end of a turn in the team space, as the runner leaves it. A test
/// changes a part of it.
struct Turn {
    thread: Thread,
    run: Run,
    said: Vec<Message>,
}

fn message(thread: &str, author: AuthorKind, who: &str, body: &str, created: u64) -> Message {
    Message {
        id: format!("m-{created}"),
        thread: thread.into(),
        author,
        author_id: who.into(),
        author_name: who.into(),
        body: body.into(),
        from: None,
        client_id: None,
        created,
        tools: vec![],
    }
}

impl World {
    fn turn(&self, name: &str) -> Turn {
        let id = format!("th-{name}");
        let thread = Thread {
            id: id.clone(),
            space: self.team.clone(),
            project: None,
            repos: vec![],
            title: format!("Work {name}"),
            created_by: self.ana_id.clone(),
            worker: "Assistant".into(),
            state: ThreadState::Done,
            run: Some(format!("run-{name}")),
            work_item: None,
            prs: vec![],
            created: self.now - 9000,
            updated: self.now,
            source: None,
            quick: false,
            expires: None,
            context: None,
            agent: None,
            imported: None,
            local: None,
            helper: None,
        };
        let acts_as = ActsAs::Owner {
            person: self.ana_id.clone(),
        };
        let run = Run {
            state: RunState::Done,
            starter: Some(self.ana_id.clone()),
            ..Run::queued(
                format!("run-{name}"),
                &thread,
                acts_as,
                "Assistant".into(),
                "be".into(),
                "m".into(),
                self.now - 9000,
            )
        };
        let said = vec![
            message(
                &id,
                AuthorKind::Person,
                &self.ana_id,
                "Fix it",
                self.now - 9000,
            ),
            message(
                &id,
                AuthorKind::Agent,
                "a",
                "I look at it.",
                self.now - 5000,
            ),
            message(
                &id,
                AuthorKind::Agent,
                "a",
                "\n## The **fix** is in `app.rs`\n\nMore words.",
                self.now - 10,
            ),
        ];
        Turn { thread, run, said }
    }

    /// Writes the turn and its notice. Returns the tag of the notification.
    async fn ends(&self, t: &Turn) -> String {
        let sp = &self.node.app().spaces;
        sp.put(&self.team, &t.thread).await.unwrap();
        sp.put(&self.team, &t.run).await.unwrap();
        for m in &t.said {
            sp.put(&self.team, m).await.unwrap();
        }
        let n = Notice::of_run(&t.run, self.now).unwrap();
        sp.put(&self.team, &n).await.unwrap();
        n.id
    }

    async fn put<T: Obj>(&self, o: &T) {
        self.node.app().spaces.put(&self.team, o).await.unwrap();
    }

    /// The notices that wait in a space.
    async fn waiting(&self, space: &str) -> Vec<Notice> {
        self.node.app().spaces.list(space, None).await.unwrap()
    }

    /// Ana's and Ben's device tell them when an agent finishes.
    async fn on_with_ends(&mut self) {
        self.on().await;
        let yes = json!({"finished": true});
        self.ana.ok("PATCH", "/me/push", yes.clone()).await;
        self.ben.ok("PATCH", "/me/push", yes).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_device_says_whether_it_wants_the_end_of_a_turn() {
    let mut w = World::new().await;
    let yes = json!({"finished": true});
    let (s, _) = w.ana.send("PATCH", "/me/push", yes.clone()).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "the notifications are off");
    w.on().await;
    // Off by default, also for a device from before the switch.
    let me = w.ana.ok("GET", "/me/push", Value::Null).await;
    assert_eq!(me["finished"], false);
    let sp = &w.node.app().spaces;
    let mut old = sp.every::<Session>("deployment", None).await.unwrap();
    let old = old.pop().unwrap().push.unwrap();
    let mut old = serde_json::to_value(old).unwrap();
    old.as_object_mut().unwrap().remove("finished");
    let old: ether_data::types::PushTo = serde_json::from_value(old).unwrap();
    assert!(!old.finished);
    w.ends(&w.turn("a")).await;
    w.tick(DELAY_MS).await;
    assert!(w.got("ana").is_empty());
    assert_eq!(w.waiting(&w.team).await, [], "nothing stays behind");

    // It needs no new address, and a new address keeps it.
    w.ana.ok("PATCH", "/me/push", yes).await;
    let new = w.phone("ana2");
    w.ana.ok("PUT", "/me/push", new).await;
    let me = w.ana.ok("GET", "/me/push", Value::Null).await;
    assert_eq!(me["finished"], true);
    let tag = w.ends(&w.turn("b")).await;
    w.tick(DELAY_MS).await;
    assert_eq!(w.got("ana2"), [tag]);

    w.ana
        .ok("PATCH", "/me/push", json!({"finished": false}))
        .await;
    w.ends(&w.turn("c")).await;
    w.tick(DELAY_MS).await;
    assert_eq!(w.got("ana2").len(), 1);
    // The things that need the person still come.
    w.item("i", Some(&w.ana_id), w.now).await;
    w.tick(DELAY_MS).await;
    assert_eq!(w.got("ana2").len(), 2);
    w.node.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_end_of_a_turn_goes_once_to_the_person_who_started_it() {
    let mut w = World::new().await;
    w.on_with_ends().await;
    let tag = w.ends(&w.turn("a")).await;
    w.tick(DELAY_MS - 1).await;
    assert!(w.got("ana").is_empty());
    w.answers("ana", 503);
    w.tick(DELAY_MS).await;
    w.answers("ana", 201);
    w.tick(DELAY_MS + 60_000).await;
    w.tick(DELAY_MS + 120_000).await;
    assert_eq!(w.got("ana"), [tag]);
    assert!(w.got("ben").is_empty());
    // The mark is in the space: a new leader finds nothing to send.
    assert_eq!(w.waiting(&w.team).await, []);

    let n = w.phones.lock().unwrap()["ana"].got[0].clone();
    assert_eq!(n["title"], "Work a");
    assert_eq!(n["body"], "The fix is in app.rs");
    let page = format!("https://ether.example/threads/{}/th-a", w.team);
    assert_eq!(n["navigate"], page);
    assert_eq!(n.get("app_badge"), None);
    let inbox = w.ana.ok("GET", "/inbox", Value::Null).await;
    assert_eq!(inbox, json!([]));

    // Ben wrote in Ana's thread: this turn is his.
    let me = w.ben.ok("GET", "/me", Value::Null).await;
    let mut t = w.turn("b");
    t.run.starter = Some(me["person"]["id"].as_str().unwrap().into());
    let tag = w.ends(&t).await;
    // One that is too old never goes.
    let mut late = w.turn("late");
    late.thread.updated -= 1;
    w.ends(&late).await;
    let sp = &w.node.app().spaces;
    let mut n = Notice::of_run(&late.run, w.now - LATE_MS).unwrap();
    n.at = w.now - LATE_MS;
    sp.put(&w.team, &n).await.unwrap();
    w.tick(DELAY_MS).await;
    assert_eq!(w.got("ben"), [tag]);
    assert_eq!(w.got("ana").len(), 1);
    assert_eq!(w.waiting(&w.team).await, []);
    w.node.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_end_that_is_no_news_goes_to_nobody() {
    let mut w = World::new().await;
    w.on_with_ends().await;
    let (now, ana) = (w.now, w.ana_id.clone());

    let mut t = w.turn("answered");
    t.said.push(message(
        "th-answered",
        AuthorKind::Person,
        &ana,
        "Thanks",
        now + 1,
    ));
    w.ends(&t).await;
    let mut t = w.turn("new-run");
    t.thread.run = Some("run-2".into());
    w.ends(&t).await;
    for (name, state) in [
        ("stopped", RunState::Stopped),
        ("failed", RunState::Failed),
        ("again", RunState::Queued),
    ] {
        let mut t = w.turn(name);
        t.run.state = state;
        w.ends(&t).await;
    }
    let mut t = w.turn("stop-asked");
    t.run.stop_requested = true;
    w.ends(&t).await;
    // A project that is gone, or that the person left.
    let mut t = w.turn("no-project");
    t.thread.project = Some("p-gone".into());
    w.ends(&t).await;
    w.ends(&w.turn("deleted")).await;
    let sp = &w.node.app().spaces;
    sp.delete::<Thread>(&w.team, "th-deleted").await.unwrap();

    w.tick(DELAY_MS).await;
    assert_eq!(w.got("ana"), [""; 0]);
    assert_eq!(w.waiting(&w.team).await, []);
    w.node.stop().await;
}

fn card(space: &str, thread: &str, run: &str, person: &str, created: u64) -> ToolCard {
    ToolCard {
        id: "card".into(),
        space: space.into(),
        thread: thread.into(),
        run: Some(run.into()),
        person: person.into(),
        tool: "make_thread".into(),
        tool_version: 1,
        label: None,
        title: "Make a thread".into(),
        lines: vec![],
        action: Value::Null,
        state: CardState::Waiting,
        result: None,
        link: None,
        created,
        decided: None,
        version: 0,
        pushed: None,
    }
}

/// Something that already tells the person: one notification, not two.
#[tokio::test(flavor = "multi_thread")]
async fn an_end_with_another_notification_is_not_told_twice() {
    let mut w = World::new().await;
    w.on_with_ends().await;
    let (now, ana, team) = (w.now, w.ana_id.clone(), w.team.clone());
    let item = |id: &str, kind, run: &str, resolved| InboxItem {
        id: id.into(),
        space: team.clone(),
        kind,
        project: None,
        thread: None,
        run: Some(run.into()),
        agent: None,
        person: Some(ana.clone()),
        title: id.into(),
        body: String::new(),
        options: vec![],
        answer: None,
        resolved,
        snoozed_until: None,
        created: now,
        effect: None,
        about: None,
        asker: None,
        pushed: None,
    };
    w.ends(&w.turn("review")).await;
    w.put(&item("review", InboxKind::Review, "run-review", None))
        .await;
    w.ends(&w.turn("asks")).await;
    w.put(&item("asks", InboxKind::Question, "run-asks", None))
        .await;
    w.ends(&w.turn("problem")).await;
    w.put(&item("problem", InboxKind::Problem, "run-problem", None))
        .await;
    w.ends(&w.turn("card")).await;
    w.put(&card(&team, "th-card", "run-card", &ana, now)).await;
    // A question that was answered in the turn holds nothing back, and so
    // does the warning of a budget.
    let one = w.ends(&w.turn("answered")).await;
    w.put(&item(
        "answered",
        InboxKind::Question,
        "run-answered",
        Some(now - 50),
    ))
    .await;
    w.put(&item("budget", InboxKind::Budget, "run-answered", None))
        .await;
    // The PR opens later: the end waits for its item.
    w.ends(&w.turn("ships")).await;
    let ships = NewEffect {
        key: "fx".into(),
        kind: "open_pr".into(),
        target: "pr".into(),
        payload: json!({"run": "run-ships", "person": ana}),
        now,
    };
    let sp = &w.node.app().spaces;
    let effects = vec![ships];
    let cmds = vec![];
    sp.write(&team, Cmd::Batch { cmds, effects }).await.unwrap();

    w.tick(DELAY_MS).await;
    let mut got = w.got("ana");
    got.sort();
    let mut want = vec!["asks", "budget", "card", "problem", "review", one.as_str()];
    want.sort();
    assert_eq!(got, want);
    let left = w.waiting(&team).await;
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].thread, "th-ships");
    let done = Cmd::OutboxDone {
        key: "fx".into(),
        result: Value::Null,
        now,
    };
    sp.write(&team, done).await.unwrap();
    w.put(&item("pr", InboxKind::Review, "run-ships", None))
        .await;
    w.tick(DELAY_MS + 1).await;
    assert_eq!(w.got("ana").len(), 7);
    assert_eq!(w.got("ana")[6], "pr");
    assert_eq!(w.waiting(&team).await, []);
    w.node.stop().await;
}

/// A command with no output, also for a device that does not want the end of
/// a turn.
#[tokio::test(flavor = "multi_thread")]
async fn a_command_with_no_output_goes_out_while_it_still_runs() {
    let mut w = World::new().await;
    w.on().await;
    for (id, news) in [("a", true), ("ended", false), ("stopped", false)] {
        let mut t = w.turn(id);
        t.run.state = RunState::Running;
        t.run.quiet = Some(QuietCommand {
            call: "c1".into(),
            command: "npm run dev".into(),
            since: w.now - 600_000,
        });
        w.put(&Notice::of_quiet(&t.run, w.ana_id.clone(), "c1", w.now))
            .await;
        match id {
            "ended" => t.run.quiet = None,
            "stopped" => t.run.stop_requested = true,
            _ => {}
        }
        w.put(&t.thread).await;
        w.put(&t.run).await;
        w.tick(DELAY_MS).await;
        assert_eq!(w.got("ana").len(), usize::from(news), "{id}");
        assert_eq!(w.waiting(&w.team).await, []);
        w.phones
            .lock()
            .unwrap()
            .get_mut("ana")
            .unwrap()
            .got
            .retain(|n| {
                assert_eq!(n["title"], "Still runs · Work a");
                assert_eq!(n["body"], "No output for 10 minutes: npm run dev");
                false
            });
    }
    w.node.stop().await;
}

/// Only a message of a person starts a turn that has a notice.
#[tokio::test(flavor = "multi_thread")]
async fn a_schedule_a_trigger_and_a_helper_tell_nobody() {
    let mut w = World::new().await;
    let be = json!({"name": "Echo", "kind": "echo", "models": ["echo"], "default_model": "echo"});
    let be = w.ana.ok("POST", "/backends", be).await;
    let new = json!({"text": "Hello", "backend": be["id"]});
    let v = w.ana.ok("POST", "/threads", new).await;
    let (space, id) = (
        v["thread"]["space"].as_str().unwrap().to_string(),
        v["thread"]["id"].as_str().unwrap().to_string(),
    );
    let app = w.node.app();
    let sp = &app.spaces;
    let first = v["run"]["id"].as_str().map(String::from);
    let first = match first {
        Some(r) => r,
        None => {
            let t = sp.get::<Thread>(&space, &id).await.unwrap().unwrap();
            t.run.unwrap()
        }
    };
    let mut run = sp.get::<Run>(&space, &first).await.unwrap().unwrap();
    assert_eq!(run.starter.as_ref(), Some(&w.ana_id));
    assert!(Notice::of_run(&run, 1).is_some());
    run.helper = Some("th-parent".into());
    assert_eq!(Notice::of_run(&run, 1), None);

    // As a schedule and a trigger start it.
    let ana = sp.get::<Person>("deployment", &w.ana_id).await.unwrap();
    let key = "run-fired".to_string();
    let run = start_run_once(app, ana.as_ref(), &space, &id, key)
        .await
        .unwrap();
    assert_eq!(run.starter, None);
    assert_eq!(Notice::of_run(&run, 1), None);
    w.node.stop().await;
}

// ---- A local session (`ether chat`) ----

/// The terminal of Ana's local session.
struct Terminal {
    space: String,
    thread: String,
    conn: u64,
}

impl World {
    /// Real time: the API writes the time of what the terminal tells.
    async fn live(&mut self) -> String {
        self.node.app().set_clock(ether_data::util::now_ms);
        self.on_with_ends().await;
        let be =
            json!({"name": "Echo", "kind": "echo", "models": ["echo"], "default_model": "echo"});
        self.ana.ok("POST", "/backends", be).await;
        // The node holds the space all the time.
        let here = self.node.app().node_id.clone();
        let path = format!("/me/space-nodes/{here}");
        self.ana.ok("PUT", &path, Value::Null).await;
        self.node.sync_people().await.unwrap();
        let me = self.ana.ok("GET", "/me", Value::Null).await;
        me["person"]["space"].as_str().unwrap().into()
    }

    async fn terminal(&mut self, key: &str, control: bool) -> Terminal {
        let me = self.ana.ok("GET", "/me", Value::Null).await;
        let space = me["person"]["space"].as_str().unwrap().to_string();
        let b = json!({"key": key, "text": "Look at the printer", "computer": "box",
            "folder": "/w", "control": control});
        let v = self.ana.ok("POST", &format!("/s/{space}/local"), b).await;
        Terminal {
            space,
            thread: v["thread"].as_str().unwrap().into(),
            conn: v["conn"].as_u64().unwrap(),
        }
    }

    async fn tells(&mut self, t: &Terminal, mut b: Value) {
        b["conn"] = t.conn.into();
        let path = format!("/s/{}/local/{}/events", t.space, t.thread);
        self.ana.ok("POST", &path, b).await;
    }

    /// The leader looks when the newest notice of the space is due. Returns
    /// what Ana's phone got since `had`.
    async fn due(&self, space: &str, had: usize) -> Vec<Value> {
        let at = self.waiting(space).await.iter().map(|n| n.at).max();
        let at = at.expect("a notice waits");
        tick(self.node.app(), at + DELAY_MS - 1).await.unwrap();
        assert_eq!(self.got("ana").len(), had, "it waits a moment");
        tick(self.node.app(), at + DELAY_MS).await.unwrap();
        self.phones.lock().unwrap()["ana"].got[had..].to_vec()
    }
}

fn question(id: &str) -> Value {
    json!({"working": true, "question": {"id": id,
        "text": "The agent wants to run a command:\nmake", "options": ["Yes", "No"]}})
}

#[tokio::test(flavor = "multi_thread")]
async fn a_question_in_a_terminal_goes_out_once() {
    let mut w = World::new().await;
    let space = w.live().await;
    // Without the switch: the agent waits for the person.
    w.ana
        .ok("PATCH", "/me/push", json!({"finished": false}))
        .await;
    let t = w.terminal("s-1", true).await;
    w.tells(&t, question("q-1")).await;
    let got = w.due(&space, 0).await;
    assert_eq!(got.len(), 1);
    assert_eq!(got[0]["title"], "Asks you · Look at the printer");
    assert_eq!(got[0]["body"], "The agent wants to run a command:\nmake");
    let page = format!("https://ether.example/threads/{space}/{}", t.thread);
    assert_eq!(got[0]["navigate"], page);
    assert_eq!(got[0].get("app_badge"), None);
    assert!(w.got("ben").is_empty());

    // The same request again, and the same question after a reconnect.
    w.tells(&t, question("q-1")).await;
    assert_eq!(w.waiting(&space).await, []);
    let t = w.terminal("s-1", true).await;
    w.tells(&t, question("q-1")).await;
    assert_eq!(w.waiting(&space).await, []);

    // Answered in time.
    w.tells(&t, question("q-2")).await;
    w.tells(&t, json!({"working": true, "question": null}))
        .await;
    assert_eq!(w.due(&space, 1).await, [Value::Null; 0]);
    assert_eq!(w.waiting(&space).await, []);

    // The terminal ended the session.
    w.tells(&t, question("q-3")).await;
    w.tells(&t, json!({"closed": true})).await;
    assert_eq!(w.due(&space, 1).await, [Value::Null; 0]);
    assert_eq!(w.waiting(&space).await, []);

    // A session that takes nothing from the web app: its agent waits too.
    let t = w.terminal("s-2", false).await;
    w.tells(&t, question("q-4")).await;
    assert_eq!(w.due(&space, 1).await.len(), 1);
    w.node.stop().await;
}

/// A terminal that is lost cannot take the answer: its question waits until
/// it is back.
#[tokio::test(flavor = "multi_thread")]
async fn a_question_of_a_lost_terminal_waits() {
    let mut w = World::new().await;
    let space = w.live().await;
    let t = w.terminal("s-1", true).await;
    w.tells(&t, question("q-1")).await;
    let at = w.waiting(&space).await[0].at;
    let lost = at + 10 * 60_000;
    tick(w.node.app(), lost).await.unwrap();
    assert!(w.got("ana").is_empty());
    assert_eq!(w.waiting(&space).await.len(), 1);
    // The terminal tells the same again.
    w.tells(&t, question("q-1")).await;
    let seen = w.waiting(&space).await;
    assert_eq!(seen.len(), 1, "no second one");
    tick(w.node.app(), at + DELAY_MS).await.unwrap();
    assert_eq!(w.got("ana"), [seen[0].id.clone()]);
    w.node.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_turn_in_a_terminal_ends_with_one_notification() {
    let mut w = World::new().await;
    let space = w.live().await;
    let t = w.terminal("s-1", true).await;
    let says = |id: &str, role: &str, text: &str| json!({"id": id, "role": role, "text": text});
    let end = |turn: &str, messages: Value| json!({"messages": messages, "ended": turn});
    let turn = json!([
        says("1", "person", "Look at the printer"),
        says("2", "agent", "- The **driver** is wrong")
    ]);
    w.tells(&t, json!({"working": true})).await;
    w.tells(&t, end("e-1", turn)).await;
    let got = w.due(&space, 0).await;
    assert_eq!(got.len(), 1);
    assert_eq!(got[0]["title"], "Look at the printer");
    assert_eq!(got[0]["body"], "The driver is wrong");
    // The sign of life says the same end again.
    w.tells(&t, end("e-1", json!([]))).await;
    assert_eq!(w.waiting(&space).await, []);
    // The person stopped it: the terminal tells no new end.
    w.tells(&t, json!({"working": true, "ended": "e-1"})).await;
    w.tells(&t, json!({"working": false, "ended": "e-1"})).await;
    assert_eq!(w.waiting(&space).await, []);

    // What came in the 10 seconds after the end.
    for (turn, after) in [
        ("e-2", json!({"working": true})),
        ("e-3", question("q-1")),
        ("e-4", json!({"messages": [says("9", "person", "Thanks")]})),
        ("e-5", json!({"closed": true})),
    ] {
        w.tells(&t, end(turn, json!([]))).await;
        w.tells(&t, after).await;
        let had = w.got("ana").len();
        let got = w.due(&space, had).await;
        // The question itself goes out.
        assert_eq!(got.len(), usize::from(turn == "e-3"), "{turn}: {got:?}");
        assert_eq!(w.waiting(&space).await, [], "{turn}");
    }

    // A card of this turn that waits: only that goes out. In a later turn it
    // holds nothing back.
    let t = w.terminal("s-1", true).await;
    let said = json!([says("20", "person", "Add a project")]);
    w.tells(&t, json!({"working": true, "messages": said}))
        .await;
    let sp = &w.node.app().spaces;
    let thread = sp.get::<Thread>(&space, &t.thread).await.unwrap().unwrap();
    let now = ether_data::util::now_ms();
    let c = card(&space, &t.thread, &thread.run.unwrap(), &w.ana_id, now);
    sp.put(&space, &c).await.unwrap();
    w.tells(&t, end("e-6", json!([]))).await;
    let had = w.got("ana").len();
    let at = w.waiting(&space).await[0].at;
    tick(w.node.app(), at + DELAY_MS).await.unwrap();
    assert_eq!(w.got("ana")[had..], ["card"]);
    assert_eq!(w.waiting(&space).await, []);
    let said = json!([says("21", "person", "Hello"), says("22", "agent", "Hi")]);
    w.tells(&t, end("e-7", said)).await;
    assert_eq!(w.due(&space, had + 1).await[0]["body"], "Hi");

    // The switch is off.
    w.ana
        .ok("PATCH", "/me/push", json!({"finished": false}))
        .await;
    w.tells(&t, end("e-8", json!([]))).await;
    let had = w.got("ana").len();
    assert_eq!(w.due(&space, had).await, [Value::Null; 0]);
    w.node.stop().await;
}
