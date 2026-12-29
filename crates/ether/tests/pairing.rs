//! Sign-in on a new device, and the devices of a person, on a running node
//! with a test clock:
//!
//! - device pairing: the happy path, deny, expiry, reuse, a wrong code, an
//!   approver signs the device in as themselves only, the requester binding
//!   (a third browser cannot pick up the session or cancel the request),
//!   the limit of waiting requests, and a wait that ends at the approval;
//! - sessions renew on use (one write a day at most) and expire after 30
//!   idle days; a session from before renewal joins the device list;
//! - the device list is the person's own (an owner too sees and ends only
//!   their own devices); sign out one device, and all others.
//!
//! No test waits on time: the clock moves by hand.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use ether::Node;
use ether_config::config::{NetworkKind, NodeConfig};
use ether_data::model::{Cmd, DEPLOYMENT};
use ether_mesh::node_id;
use ether_trust::{CertBody, ManualWall, Membership, OwnerKey, Spaces, TrustRoot};
use reqwest::StatusCode;
use serde_json::{Value, json};
use tempfile::TempDir;

const T0: u64 = 1_800_000_000;
const MIN: u64 = 60 * 1000;
const DAY: u64 = 24 * 60 * MIN;

const IPHONE: &str = "Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.0 Mobile/15E148 Safari/604.1";
const WINDOWS: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.0.0 Safari/537.36";

/// A browser: its own cookies (all of them, by name) and user agent.
#[derive(Clone)]
struct Browser {
    http: reqwest::Client,
    base: String,
    ua: &'static str,
    cookies: BTreeMap<String, String>,
}

impl Browser {
    fn new(base: &str, ua: &'static str) -> Self {
        Browser {
            http: reqwest::Client::new(),
            base: base.into(),
            ua,
            cookies: BTreeMap::new(),
        }
    }

    async fn send(&mut self, method: &str, path: &str, body: Option<Value>) -> (StatusCode, Value) {
        let url = format!("{}/api/v1{path}", self.base);
        let mut req = self
            .http
            .request(method.parse().unwrap(), url)
            .header("user-agent", self.ua);
        if !self.cookies.is_empty() {
            let c: Vec<String> = self
                .cookies
                .iter()
                .map(|(k, v)| format!("{k}={v}"))
                .collect();
            req = req.header("cookie", c.join("; "));
        }
        if let Some(b) = body {
            req = req.json(&b);
        }
        let resp = req.send().await.unwrap();
        for h in resp.headers().get_all("set-cookie") {
            let h = h.to_str().unwrap();
            let (pair, attrs) = h.split_once(';').unwrap_or((h, ""));
            let (k, v) = pair.split_once('=').unwrap();
            if v.is_empty() || attrs.contains("Max-Age=0") {
                self.cookies.remove(k);
            } else {
                self.cookies.insert(k.into(), v.into());
            }
        }
        let status = resp.status();
        let text = resp.text().await.unwrap();
        (status, serde_json::from_str(&text).unwrap_or(Value::Null))
    }

    async fn ok(&mut self, method: &str, path: &str, body: Option<Value>) -> Value {
        let (s, v) = self.send(method, path, body).await;
        assert!(s.is_success(), "{method} {path}: {s} {v}");
        v
    }

    async fn status(&mut self) -> Value {
        self.ok("POST", "/pair/status?wait=0", None).await
    }

    async fn me(&mut self) -> StatusCode {
        self.send("GET", "/me", None).await.0
    }
}

struct World {
    _tmp: TempDir,
    node: Node,
    clock: Arc<AtomicU64>,
    base: String,
}

impl World {
    fn at(&self, ms: u64) {
        self.clock.store(ms, Ordering::SeqCst);
    }

    fn advance(&self, ms: u64) {
        self.clock.fetch_add(ms, Ordering::SeqCst);
    }

    fn browser(&self, ua: &'static str) -> Browser {
        Browser::new(&self.base, ua)
    }
}

async fn start() -> World {
    let tmp = TempDir::new().unwrap();
    let owner = OwnerKey::generate();
    let trust = TrustRoot {
        deployment: "dep-1".into(),
        owners: vec![owner.id()],
    };
    let dir = tmp.path().join("node-1");
    let id = node_id(&dir).unwrap().to_string();
    let body = CertBody::new("dep-1", &id, "node-1", Spaces::All, T0);
    let member = Membership {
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
    let node = Node::start(&dir, &cfg, Some(member), ManualWall::new(T0))
        .await
        .expect("node starts");
    let clock = Arc::new(AtomicU64::new(T0 * 1000));
    let c = clock.clone();
    node.app().set_clock(move || c.load(Ordering::SeqCst));
    let base = format!("http://{}", node.http());
    World {
        _tmp: tmp,
        node,
        clock,
        base,
    }
}

/// Ana claims the deployment (owner) on Windows; Ben joins with an invite.
async fn ana_and_ben(w: &World) -> (Browser, Browser) {
    let mut ana = w.browser(WINDOWS);
    // "Claim" is only for the first setup: after it, the link of an owner
    // code or an invite opens the sign-in page.
    let (code, link) = w.node.app().new_claim(true).await.unwrap();
    assert!(link.contains("/claim?code="), "{link}");
    ana.ok("POST", "/claim", Some(json!({"code": code, "name": "Ana"})))
        .await;
    let (_, link) = w.node.app().new_claim(true).await.unwrap();
    assert!(link.contains("/sign-in?code="), "{link}");
    let inv = ana.ok("POST", "/invites", None).await;
    assert!(inv["link"].as_str().unwrap().contains("/sign-in?code="));
    let mut ben = w.browser(WINDOWS);
    ben.ok(
        "POST",
        "/claim",
        Some(json!({"code": inv["code"], "name": "Ben"})),
    )
    .await;
    (ana, ben)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_signed_in_device_signs_a_new_one_in() {
    let w = start().await;
    let (mut ana, _ben) = ana_and_ben(&w).await;
    let mut phone = w.browser(IPHONE);
    assert_eq!(phone.me().await, StatusCode::UNAUTHORIZED);

    let req = phone.ok("POST", "/pair", None).await;
    let id = req["id"].as_str().unwrap().to_string();
    let code = req["code"].as_str().unwrap().to_string();
    assert_eq!(code.len(), 7, "{code}");
    assert_eq!(req["label"], "Safari on iPhone");
    assert!(phone.cookies.contains_key("ether_pair"));
    assert_eq!(phone.status().await["outcome"], "pending");

    // Ana's devices see the request, with its code and label and no secret.
    let list = ana.ok("GET", "/pairings", None).await;
    assert_eq!(list.as_array().unwrap().len(), 1);
    assert_eq!(list[0]["id"], id.as_str());
    assert_eq!(list[0]["code"], code.as_str());
    assert_eq!(list[0]["label"], "Safari on iPhone");
    assert!(list[0].get("secret_hash").is_none());
    let one = ana.ok("GET", &format!("/pairings/{id}"), None).await;
    assert_eq!(one["state"], "pending");

    let done = ana
        .ok(
            "POST",
            &format!("/pairings/{id}"),
            Some(json!({"approve": true, "code": code.to_lowercase()})),
        )
        .await;
    assert_eq!(done["state"], "approved");
    assert_eq!(done["approved_by_you"], true);
    assert!(
        ana.ok("GET", "/pairings", None)
            .await
            .as_array()
            .unwrap()
            .is_empty()
    );

    let st = phone.status().await;
    assert_eq!(st["outcome"], "signed_in");
    assert_eq!(st["person"]["name"], "Ana");
    assert!(
        !phone.cookies.contains_key("ether_pair"),
        "the request cookie goes"
    );
    let me = phone.ok("GET", "/me", None).await;
    assert_eq!(me["person"]["name"], "Ana");

    // Single use: the request is used, and asking again gives nothing.
    let mut replay = phone.clone();
    replay.cookies.remove("ether_session");
    replay
        .cookies
        .insert("ether_pair".into(), format!("{id}.{}", "0".repeat(64)));
    assert_eq!(replay.status().await["outcome"], "expired");
    assert_eq!(replay.me().await, StatusCode::UNAUTHORIZED);
    // A second answer to the used request is refused.
    let (s, _) = ana
        .send(
            "POST",
            &format!("/pairings/{id}"),
            Some(json!({"approve": true, "code": code})),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);

    // Ana's devices: this one first, then the phone, with labels.
    let devs = ana.ok("GET", "/me/devices", None).await;
    let devs = devs.as_array().unwrap();
    assert_eq!(devs.len(), 2);
    assert_eq!(devs[0]["this_device"], true);
    assert_eq!(devs[0]["label"], "Chrome on Windows");
    assert_eq!(devs[1]["this_device"], false);
    assert_eq!(devs[1]["label"], "Safari on iPhone");
}

#[tokio::test(flavor = "multi_thread")]
async fn deny_expiry_and_a_wrong_code() {
    let w = start().await;
    let (mut ana, mut ben) = ana_and_ben(&w).await;

    // Deny.
    let mut phone = w.browser(IPHONE);
    let req = phone.ok("POST", "/pair", None).await;
    let id = req["id"].as_str().unwrap();
    let code = req["code"].as_str().unwrap();
    // A wrong code is refused and changes nothing.
    let (s, v) = ben
        .send(
            "POST",
            &format!("/pairings/{id}"),
            Some(json!({"approve": true, "code": "AAA-AAA"})),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    assert_eq!(phone.status().await["outcome"], "pending");
    let d = ben
        .ok(
            "POST",
            &format!("/pairings/{id}"),
            Some(json!({"approve": false, "code": code})),
        )
        .await;
    assert_eq!(d["state"], "denied");
    // After a deny, nobody can approve it.
    let (s, _) = ana
        .send(
            "POST",
            &format!("/pairings/{id}"),
            Some(json!({"approve": true, "code": code})),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert_eq!(phone.status().await["outcome"], "denied");
    assert_eq!(phone.me().await, StatusCode::UNAUTHORIZED);

    // Expiry: 10 minutes after the request, approval is refused, the
    // request is not listed, and the device gets nothing.
    let req = phone.ok("POST", "/pair", None).await;
    let id = req["id"].as_str().unwrap();
    let code = req["code"].as_str().unwrap();
    w.advance(9 * MIN);
    assert_eq!(phone.status().await["outcome"], "pending");
    w.advance(MIN);
    assert!(
        ana.ok("GET", "/pairings", None)
            .await
            .as_array()
            .unwrap()
            .is_empty()
    );
    let (s, v) = ana
        .send(
            "POST",
            &format!("/pairings/{id}"),
            Some(json!({"approve": true, "code": code})),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert!(v["message"].as_str().unwrap().contains("expired"), "{v}");
    assert_eq!(phone.status().await["outcome"], "expired");
    assert_eq!(phone.me().await, StatusCode::UNAUTHORIZED);
}

#[tokio::test(flavor = "multi_thread")]
async fn approval_signs_the_device_in_as_the_approver_only() {
    let w = start().await;
    let (mut ana, mut ben) = ana_and_ben(&w).await;
    let mut phone = w.browser(IPHONE);
    let req = phone.ok("POST", "/pair", None).await;
    let id = req["id"].as_str().unwrap();
    let code = req["code"].as_str().unwrap();
    let ana_id = ana.ok("GET", "/me", None).await["person"]["id"].clone();

    // Nobody signed out can answer.
    let mut stranger = w.browser(WINDOWS);
    let (s, _) = stranger
        .send(
            "POST",
            &format!("/pairings/{id}"),
            Some(json!({"approve": true, "code": code})),
        )
        .await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let (s, _) = stranger.send("GET", "/pairings", None).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);

    // Ben approves and names Ana: the body names no person, so the device
    // is Ben's.
    ben.ok(
        "POST",
        &format!("/pairings/{id}"),
        Some(json!({"approve": true, "code": code, "person": ana_id})),
    )
    .await;
    // Ana cannot take the approval over.
    let (s, _) = ana
        .send(
            "POST",
            &format!("/pairings/{id}"),
            Some(json!({"approve": true, "code": code})),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let one = ana.ok("GET", &format!("/pairings/{id}"), None).await;
    assert_eq!(one["approved_by_you"], false);
    let st = phone.status().await;
    assert_eq!(st["person"]["name"], "Ben");
    assert_eq!(phone.ok("GET", "/me", None).await["person"]["name"], "Ben");
    assert_eq!(
        ben.ok("GET", "/me/devices", None)
            .await
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        ana.ok("GET", "/me/devices", None)
            .await
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn only_the_requesting_browser_gets_the_session() {
    let w = start().await;
    let (mut ana, _ben) = ana_and_ben(&w).await;
    let mut phone = w.browser(IPHONE);
    let req = phone.ok("POST", "/pair", None).await;
    let id = req["id"].as_str().unwrap().to_string();
    let code = req["code"].as_str().unwrap().to_string();

    // A third browser knows the public ID (it is in the QR link), not the
    // secret.
    let mut third = w.browser(WINDOWS);
    third
        .cookies
        .insert("ether_pair".into(), format!("{id}.{}", "ab".repeat(32)));
    // It cannot cancel or replace the request.
    third.ok("DELETE", "/pair", None).await;
    third
        .cookies
        .insert("ether_pair".into(), format!("{id}.{}", "ab".repeat(32)));
    third.ok("POST", "/pair", None).await;
    assert_eq!(phone.status().await["outcome"], "pending");

    ana.ok(
        "POST",
        &format!("/pairings/{id}"),
        Some(json!({"approve": true, "code": code})),
    )
    .await;
    // It cannot pick up the approved session, with a wrong secret or none.
    let mut forged = w.browser(WINDOWS);
    forged
        .cookies
        .insert("ether_pair".into(), format!("{id}.{}", "cd".repeat(32)));
    assert_eq!(forged.status().await["outcome"], "expired");
    assert_eq!(forged.me().await, StatusCode::UNAUTHORIZED);
    let mut bare = w.browser(WINDOWS);
    assert_eq!(bare.status().await["outcome"], "expired");
    assert_eq!(bare.me().await, StatusCode::UNAUTHORIZED);

    // The requester still gets it.
    assert_eq!(phone.status().await["outcome"], "signed_in");
    assert_eq!(phone.me().await, StatusCode::OK);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_wait_ends_at_the_approval_and_requests_are_limited() {
    let w = start().await;
    let (mut ana, _ben) = ana_and_ben(&w).await;
    let mut phone = w.browser(IPHONE);
    let req = phone.ok("POST", "/pair", None).await;
    let id = req["id"].as_str().unwrap().to_string();
    let code = req["code"].as_str().unwrap().to_string();

    // A long wait answers when the request changes, not after 25 s.
    let mut waiting = phone.clone();
    let wait = tokio::spawn(async move {
        let v = waiting.ok("POST", "/pair/status?wait=25", None).await;
        (v, waiting)
    });
    ana.ok(
        "POST",
        &format!("/pairings/{id}"),
        Some(json!({"approve": true, "code": code})),
    )
    .await;
    let (v, mut phone) = wait.await.unwrap();
    assert_eq!(v["outcome"], "signed_in");
    assert_eq!(phone.me().await, StatusCode::OK);

    // A new request from the same browser replaces its old one.
    let mut b = w.browser(IPHONE);
    b.ok("POST", "/pair", None).await;
    b.ok("POST", "/pair", None).await;
    assert_eq!(
        ana.ok("GET", "/pairings", None)
            .await
            .as_array()
            .unwrap()
            .len(),
        1
    );
    b.ok("DELETE", "/pair", None).await;
    assert!(
        ana.ok("GET", "/pairings", None)
            .await
            .as_array()
            .unwrap()
            .is_empty()
    );

    // At most 20 requests wait at one time.
    let mut many = Vec::new();
    for _ in 0..20 {
        let mut x = w.browser(IPHONE);
        x.ok("POST", "/pair", None).await;
        many.push(x);
    }
    let mut one_more = w.browser(IPHONE);
    let (s, v) = one_more.send("POST", "/pair", None).await;
    assert_eq!(s, StatusCode::TOO_MANY_REQUESTS, "{v}");
    assert_eq!(v["code"], "too_many");
    // When they expire, there is room again.
    w.advance(10 * MIN);
    one_more.ok("POST", "/pair", None).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn sessions_renew_on_use_and_expire_when_idle() {
    let w = start().await;
    let t = T0 * 1000;
    let (mut ana, _ben) = ana_and_ben(&w).await;
    let first = ana.ok("GET", "/me/devices", None).await;
    assert_eq!(first[0]["last_used"], t);
    assert_eq!(first[0]["expires"], t + 30 * DAY);

    // Within a day, use writes nothing.
    w.at(t + 23 * 60 * MIN);
    let d = ana.ok("GET", "/me/devices", None).await;
    assert_eq!(d[0]["last_used"], t);
    // After a day, the session renews: 30 days from now.
    w.at(t + 20 * DAY);
    let d = ana.ok("GET", "/me/devices", None).await;
    assert_eq!(d[0]["last_used"], t + 20 * DAY);
    assert_eq!(d[0]["expires"], t + 50 * DAY);
    // Used now and then, it lives past its first 30 days.
    w.at(t + 49 * DAY);
    assert_eq!(ana.me().await, StatusCode::OK);
    // Idle for 30 days: it expired.
    w.at(t + 79 * DAY);
    assert_eq!(ana.me().await, StatusCode::UNAUTHORIZED);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_session_from_before_renewal_joins_the_device_list() {
    let w = start().await;
    let t = T0 * 1000;
    let (mut ana, _ben) = ana_and_ben(&w).await;
    let ana_id = ana.ok("GET", "/me", None).await["person"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    // An old session: no parent, no label, no last use.
    let token = "0f".repeat(32);
    let id = ether_data::util::sha256_hex(&token);
    w.node
        .app()
        .spaces
        .write(
            DEPLOYMENT,
            Cmd::Put {
                kind: "session".into(),
                id: id.clone(),
                parent: None,
                sort: t as i64,
                data: json!({"id": id, "person": ana_id, "created": t, "expires": t + 30 * DAY}),
            },
        )
        .await
        .unwrap();
    assert_eq!(
        ana.ok("GET", "/me/devices", None)
            .await
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let mut old = w.browser(WINDOWS);
    old.cookies.insert("ether_session".into(), token);
    assert_eq!(old.me().await, StatusCode::OK);
    let d = ana.ok("GET", "/me/devices", None).await;
    assert_eq!(d.as_array().unwrap().len(), 2);
    assert_eq!(d[1]["label"], "A browser");
}

#[tokio::test(flavor = "multi_thread")]
async fn devices_are_their_persons_only_and_sign_out_works() {
    let w = start().await;
    let (mut ana, mut ben) = ana_and_ben(&w).await;
    // Ana signs in on two more browsers with owner sign-in codes.
    let mut a2 = w.browser(IPHONE);
    let mut a3 = w.browser(WINDOWS);
    for b in [&mut a2, &mut a3] {
        let (code, _) = w.node.app().new_claim(true).await.unwrap();
        b.ok("POST", "/claim", Some(json!({"code": code}))).await;
        assert_eq!(b.ok("GET", "/me", None).await["person"]["name"], "Ana");
    }
    let mine = ana.ok("GET", "/me/devices", None).await;
    assert_eq!(mine.as_array().unwrap().len(), 3);
    let bens = ben.ok("GET", "/me/devices", None).await;
    assert_eq!(bens.as_array().unwrap().len(), 1);
    let ben_dev = bens[0]["id"].as_str().unwrap().to_string();

    // The owner cannot see, name or end Ben's device.
    assert!(
        mine.as_array()
            .unwrap()
            .iter()
            .all(|d| d["id"] != ben_dev.as_str())
    );
    let (s, _) = ana
        .send("DELETE", &format!("/me/devices/{ben_dev}"), None)
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (s, _) = ana
        .send(
            "PATCH",
            &format!("/me/devices/{ben_dev}"),
            Some(json!({"name": "mine now"})),
        )
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    assert_eq!(ben.me().await, StatusCode::OK);

    // Name a device.
    let phone_dev = a2.ok("GET", "/me/devices", None).await[0]["id"]
        .as_str()
        .unwrap()
        .to_string();
    ana.ok(
        "PATCH",
        &format!("/me/devices/{phone_dev}"),
        Some(json!({"name": "  Ana's phone "})),
    )
    .await;
    let named = a2.ok("GET", "/me/devices", None).await;
    assert_eq!(named[0]["name"], "Ana's phone");
    assert_eq!(named[0]["label"], "Safari on iPhone");

    // Sign out one device.
    ana.ok("DELETE", &format!("/me/devices/{phone_dev}"), None)
        .await;
    assert_eq!(a2.me().await, StatusCode::UNAUTHORIZED);
    assert_eq!(
        ana.ok("GET", "/me/devices", None)
            .await
            .as_array()
            .unwrap()
            .len(),
        2
    );

    // Sign out all others: a3 goes, this one stays, Ben is not touched.
    let r = ana.ok("POST", "/me/devices/sign-out-others", None).await;
    assert_eq!(r["count"], 1);
    assert_eq!(a3.me().await, StatusCode::UNAUTHORIZED);
    assert_eq!(ana.me().await, StatusCode::OK);
    assert_eq!(ben.me().await, StatusCode::OK);

    // Sign out this device from the list: the cookie goes too.
    let this = ana.ok("GET", "/me/devices", None).await[0]["id"]
        .as_str()
        .unwrap()
        .to_string();
    ana.ok("DELETE", &format!("/me/devices/{this}"), None).await;
    assert!(!ana.cookies.contains_key("ether_session"));
    assert_eq!(ana.me().await, StatusCode::UNAUTHORIZED);
}
