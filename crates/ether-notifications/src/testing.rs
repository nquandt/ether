//! For tests only (the feature `testing`): a fake push service with the
//! browsers behind it, a fake of [`Inbox`], and what each `Inbox` must do. The
//! tests of `ether` and `ether-e2e` use them with a real node, so they are here
//! and not in `tests/`.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use aws_lc_rs::aead::{AES_128_GCM, Aad, LessSafeKey, Nonce, UnboundKey};
use aws_lc_rs::agreement::{self, ECDH_P256, PrivateKey};
use aws_lc_rs::hkdf::{HKDF_SHA256, KeyType, Salt};
use aws_lc_rs::signature::{self, ECDSA_P256_SHA256_FIXED};
use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::post;
use data_encoding::BASE64URL_NOPAD as B64;
use ether_core::spaces::Res;
use ether_data::types::{InboxItem, InboxKind, Person, Project};
use futures_util::future::BoxFuture;
use serde_json::{Value, json};

use crate::Inbox;

// ---- The push service ----

/// A push service on this computer. It reads each message as the browser does,
/// and checks who signed it. The node calls it only after
/// [`Notifications::allow_any_service`](crate::Notifications::allow_any_service).
pub struct FakeService {
    phones: Phones,
    address: String,
}

type Phones = Arc<Mutex<HashMap<String, Phone>>>;

/// A browser: its keys, and what its push service got for it.
struct Phone {
    key: PrivateKey,
    auth: [u8; 16],
    got: Vec<Value>,
    /// What the push service answers.
    answer: u16,
}

impl FakeService {
    /// Starts it. It ends with the test.
    pub async fn start() -> FakeService {
        let phones = Phones::default();
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}", l.local_addr().unwrap());
        let router = Router::new()
            .route("/{name}", post(receive))
            .with_state((phones.clone(), address.clone()));
        tokio::spawn(async move { axum::serve(l, router).await.unwrap() });
        FakeService { phones, address }
    }

    /// A new browser `name` with an address here: the body of `PUT /me/push`.
    pub fn phone(&self, name: &str) -> Value {
        let mut auth = [0; 16];
        getrandom::fill(&mut auth).unwrap();
        let p = Phone {
            key: PrivateKey::generate(&ECDH_P256).unwrap(),
            auth,
            got: vec![],
            answer: 201,
        };
        let on = json!({
            "endpoint": format!("{}/{name}", self.address),
            "p256dh": B64.encode(&p.public()),
            "auth": B64.encode(&auth),
            "origin": "https://ether.example/",
        });
        self.phones.lock().unwrap().insert(name.into(), p);
        on
    }

    /// The notifications that the browser `name` got, oldest first.
    pub fn got(&self, name: &str) -> Vec<Value> {
        self.phones.lock().unwrap()[name].got.clone()
    }

    /// The tags of [`FakeService::got`]: the ID of what each one is about.
    pub fn tags(&self, name: &str) -> Vec<String> {
        let got = self.got(name).into_iter();
        got.map(|n| n["tag"].as_str().unwrap().into()).collect()
    }

    /// From now on the service answers `status` for the browser `name`. It
    /// brings a message only with 201.
    pub fn answers(&self, name: &str, status: u16) {
        self.phones.lock().unwrap().get_mut(name).unwrap().answer = status;
    }
}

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

// ---- The Inbox ----

/// An open question for `person`, or for everybody who sees `space`.
pub fn item(space: &str, id: &str, person: Option<&str>, created: u64) -> InboxItem {
    InboxItem {
        id: id.into(),
        space: space.into(),
        kind: InboxKind::Question,
        project: None,
        thread: None,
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
    }
}

/// A fake of [`Inbox`]. A test says for which runs a PR comes.
#[derive(Default)]
pub struct FakeInbox {
    /// The space, the run and the person of each PR that did not open yet.
    prs: Mutex<HashSet<(String, String, Option<String>)>>,
}

impl FakeInbox {
    /// Ether opens a PR for `run` later. Its item is for `person`, or for
    /// everybody.
    pub fn ask_pr(&self, space: &str, run: &str, person: Option<&str>) {
        let pr = (space.into(), run.into(), person.map(String::from));
        self.prs.lock().unwrap().insert(pr);
    }

    /// The PR of `run` is open. The item is the work of the test.
    pub fn open_pr(&self, space: &str, run: &str) {
        let mut prs = self.prs.lock().unwrap();
        prs.retain(|(s, r, _)| (s.as_str(), r.as_str()) != (space, run));
    }
}

impl Inbox for FakeInbox {
    fn shows(&self, i: &InboxItem, p: &Person, projects: &[Project]) -> bool {
        let reads = |id| {
            let project = projects.iter().find(|x| x.id == id);
            project.is_some_and(|x| x.readable_by(p))
        };
        let for_them = i.person.as_deref().unwrap_or(&p.id) == p.id;
        for_them && i.asker.as_deref() != Some(&p.id) && i.project.as_deref().is_none_or(reads)
    }

    fn pr_comes<'a>(
        &'a self,
        space: &'a str,
        run: &'a str,
        person: &'a str,
    ) -> BoxFuture<'a, Res<bool>> {
        let comes =
            self.prs.lock().unwrap().iter().any(|(s, r, p)| {
                s == space && r == run && p.as_deref().unwrap_or(person) == person
            });
        Box::pin(async move { Ok(comes) })
    }
}

/// What [`inbox_contract`] needs of the deployment.
pub struct InboxWorld<'a> {
    /// A space with no PR to open.
    pub space: &'a str,
    /// A person who owns the deployment, and one who does not.
    pub owner: &'a Person,
    pub member: &'a Person,
    /// Asks for a PR of a run in `space`, as the end of the run does. The item
    /// of the PR is for this person, or for everybody.
    pub ask_pr: &'a (dyn Fn(&'a str, Option<&'a str>) -> BoxFuture<'a, ()> + Sync),
    /// The PR of this run is open now.
    pub open_pr: &'a (dyn Fn(&'a str) -> BoxFuture<'a, ()> + Sync),
}

/// Checks the promises of [`Inbox`]. It fails at the first one that `inbox`
/// does not keep.
pub async fn inbox_contract(inbox: &dyn Inbox, w: InboxWorld<'_>) {
    let (owner, member) = (w.owner, w.member);
    let project = |id: &str, members: &[&Person]| -> Project {
        let members: Vec<_> = members.iter().map(|p| &p.id).collect();
        serde_json::from_value(json!({
            "id": id, "space": w.space, "name": id, "key": "NOT", "repos": [],
            "acts_as": {"kind": "owner", "person": owner.id},
            "members": members, "next_item": 1, "created": 1,
        }))
        .unwrap()
    };
    let projects = [project("mine", &[member]), project("theirs", &[owner])];
    let sees = |i: &InboxItem| [owner, member].map(|p| inbox.shows(i, p, &projects));

    let all = item(w.space, "all", None, 1);
    assert_eq!(sees(&all), [true, true], "an item for everybody");
    let one = item(w.space, "one", Some(&member.id), 1);
    assert_eq!(sees(&one), [false, true], "for one person, not the owner");
    let of = |project: &str, person: Option<&str>| InboxItem {
        project: Some(project.into()),
        ..item(w.space, "of-project", person, 1)
    };
    assert_eq!(sees(&of("mine", None)), [true, true], "a member reads it");
    assert_eq!(sees(&of("theirs", None)), [true, false], "not a member");
    let left = of("theirs", Some(&member.id));
    assert_eq!(sees(&left), [false, false], "they left the project");
    assert_eq!(sees(&of("gone", None)), [false, false], "no such project");
    let join = InboxItem {
        asker: Some(member.id.clone()),
        ..of("mine", None)
    };
    assert_eq!(sees(&join), [true, false], "their own request to join");

    let comes = async |run: &str, p: &Person| inbox.pr_comes(w.space, run, &p.id).await.unwrap();
    assert!(!comes("run-a", member).await, "nobody asked for a PR");
    (w.ask_pr)("run-a", Some(&member.id)).await;
    (w.ask_pr)("run-b", None).await;
    assert!(comes("run-a", member).await, "the PR of this person");
    assert!(!comes("run-a", owner).await, "it is for a different person");
    assert!(comes("run-b", owner).await && comes("run-b", member).await);
    assert!(!comes("run-c", member).await, "a different run");
    (w.open_pr)("run-a").await;
    assert!(!comes("run-a", member).await, "the PR is open");
    assert!(comes("run-b", member).await, "the other one is not");
}
