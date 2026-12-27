//! Voice to text on running nodes, with a fake engine: the real engine
//! process with a model that reads words from the audio. It is this test
//! program itself, started again (see [`engine`]).

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering::SeqCst};

use ether::Node;
use ether::speech::{AHEAD, IDLE_MS, MAX_PART, SILENT_MS};
use ether_speech::fake::{Fake, silence, speech};
use ether_speech::{RATE, serve};
use reqwest::StatusCode;
use serde_json::{Value, json};
use tempfile::TempDir;

use crate::tools::{Client, s, start};

/// How the fake engine behaves; without it, the test below does nothing.
const HOW: &str = "--exact speech::engine --nocapture";

/// The engine process. The node starts it with an argument that no test run
/// has.
#[test]
fn engine() {
    let args: Vec<String> = std::env::args().collect();
    let Some(how) = args.iter().find_map(|a| a.strip_prefix("--skip=engine-")) else {
        return;
    };
    // The test harness has a line of its own open.
    println!();
    match how {
        "works" => serve::serve(&Fake, std::io::stdin(), std::io::stdout()).unwrap(),
        "broken" => {}
        // It takes the audio and never answers.
        "quiet" => {
            std::io::copy(&mut std::io::stdin(), &mut std::io::sink()).unwrap();
        }
        _ => unreachable!("{how}"),
    }
}

fn fake(node: &Node, how: &str) {
    let mut c = vec![std::env::current_exe().unwrap().into_os_string()];
    c.extend(HOW.split(' ').map(Into::into));
    c.push(format!("--skip=engine-{how}").into());
    node.app().speech.set_command(c);
}

fn bytes(a: &[i16]) -> Vec<u8> {
    a.iter().flat_map(|s| s.to_le_bytes()).collect()
}

fn words(r: std::ops::Range<i16>) -> String {
    r.map(|n| format!("w{n}")).collect::<Vec<_>>().join(" ")
}

async fn raw(c: &Client, path: &str, body: Vec<u8>) -> (StatusCode, Value) {
    let mut r = c.http.post(format!("{}/api/v1{path}", c.base)).body(body);
    if let Some(k) = &c.cookie {
        r = r.header("cookie", k);
    }
    let r = r.send().await.unwrap();
    let st = r.status();
    (
        st,
        serde_json::from_str(&r.text().await.unwrap()).unwrap_or(Value::Null),
    )
}

/// The browser's part: numbers the audio, keeps the text.
#[derive(Default)]
struct Dictation {
    id: String,
    seq: u32,
    text: Vec<String>,
    settled: u64,
}

impl Dictation {
    async fn open(c: &mut Client) -> Dictation {
        let id = s(&c.ok("POST", "/speech/dictations", None).await["id"]);
        Dictation {
            id,
            ..Dictation::default()
        }
    }

    fn take(&mut self, v: &Value) {
        for p in v["pieces"].as_array().unwrap() {
            assert_eq!(p["n"], self.text.len() + 1);
            self.text.push(s(&p["text"]));
        }
        self.seq = v["next"].as_u64().unwrap() as u32;
        self.settled = v["settled"].as_u64().unwrap();
    }

    async fn part(&mut self, c: &Client, seq: u32, audio: &[i16]) -> (StatusCode, Value) {
        let have = self.text.len();
        let path = format!("/speech/dictations/{}/audio?seq={seq}&have={have}", self.id);
        let (st, v) = raw(c, &path, bytes(audio)).await;
        if st.is_success() {
            self.take(&v);
        }
        (st, v)
    }

    /// Sends all of `audio`; a part that the node did not take goes again.
    async fn say(&mut self, c: &Client, audio: &[i16]) {
        for part in audio.chunks(MAX_PART / 2) {
            let seq = self.seq;
            while self.seq == seq {
                let (st, v) = self.part(c, seq, part).await;
                assert!(st.is_success(), "{st} {v}");
            }
        }
    }

    async fn end(&mut self, c: &Client) -> String {
        loop {
            let path = format!(
                "/speech/dictations/{}/end?have={}",
                self.id,
                self.text.len()
            );
            let (st, v) = raw(c, &path, vec![]).await;
            assert!(st.is_success(), "{st} {v}");
            self.take(&v);
            if v["ended"] == true {
                assert_eq!(v["partial"], "");
                return self.text.join(" ");
            }
        }
    }
}

/// A node where Ana is the owner and Ben is a member.
async fn people(node: &Node) -> (Client, Client) {
    let base = format!("http://{}", node.http());
    let (mut ana, mut ben) = (Client::new(&base), Client::new(&base));
    let (code, _) = node.app().new_claim(true).await.unwrap();
    ana.ok("POST", "/claim", Some(json!({"code": code, "name": "Ana"})))
        .await;
    let inv = ana.ok("POST", "/invites", None).await;
    let claim = json!({"code": inv["code"], "name": "Ben"});
    ben.ok("POST", "/claim", Some(claim)).await;
    (ana, ben)
}

async fn turn_on(ana: &mut Client, node: &Node) -> Value {
    let node = json!({"node": node.app().node_id});
    ana.ok("PUT", "/speech", Some(node)).await
}

/// A node with the engine turned on.
async fn world(tmp: &TempDir, how: &str) -> (Node, Client, Client) {
    let node = start(tmp, "node-a", &ether_trust::OwnerKey::generate(), None).await;
    let (mut ana, ben) = people(&node).await;
    fake(&node, how);
    assert_eq!(turn_on(&mut ana, &node).await["state"], "ready");
    (node, ana, ben)
}

#[tokio::test(flavor = "multi_thread")]
async fn it_is_off_until_an_owner_turns_it_on() {
    let tmp = TempDir::new().unwrap();
    let node = start(&tmp, "node-a", &ether_trust::OwnerKey::generate(), None).await;
    let (mut ana, mut ben) = people(&node).await;
    fake(&node, "works");
    let state = async |c: &mut Client| s(&c.ok("GET", "/speech", None).await["state"]);
    assert_eq!(state(&mut ben).await, "off");
    let (st, _) = ben.send("POST", "/speech/dictations", None).await;
    assert_eq!(st, StatusCode::SERVICE_UNAVAILABLE);

    let here = json!({"node": node.app().node_id});
    for (method, path, body) in [
        ("PUT", "/speech", Some(here.clone())),
        ("GET", "/speech/nodes", None),
    ] {
        let (st, _) = ben.send(method, path, body).await;
        assert_eq!(st, StatusCode::FORBIDDEN);
    }
    let mut nobody = Client::new(&ana.base);
    for (method, path) in [
        ("GET", "/speech"),
        ("POST", "/speech/dictations"),
        ("POST", "/speech/dictations/x/end"),
        ("DELETE", "/speech/dictations/x"),
    ] {
        let (st, _) = nobody.send(method, path, None).await;
        assert_eq!(st, StatusCode::UNAUTHORIZED, "{method} {path}");
    }
    let nodes = ana.ok("GET", "/speech/nodes", None).await;
    assert_eq!(
        (&nodes[0]["name"], &nodes[0]["can"]),
        (&json!("node-a"), &json!(true))
    );

    ana.ok("PUT", "/speech", Some(here)).await;
    assert_eq!(state(&mut ben).await, "ready");
    assert!(
        !node.app().speech.loaded(),
        "it loads with the first dictation"
    );
    let open = Dictation::open(&mut ben).await;
    ana.ok("PUT", "/speech", Some(json!({"node": null}))).await;
    assert_eq!(state(&mut ben).await, "off");
    assert!(!node.app().speech.loaded());
    let (st, _) = raw(&ben, &format!("/speech/dictations/{}/end", open.id), vec![]).await;
    assert_eq!(st, StatusCode::SERVICE_UNAVAILABLE);
    // A node that is not there.
    let (st, _) = ana.send("PUT", "/speech", Some(json!({"node": "x"}))).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    node.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_dictation_of_13_minutes_has_every_word_once() {
    let tmp = TempDir::new().unwrap();
    let (node, _, mut ben) = world(&tmp, "works").await;
    let mut d = Dictation::open(&mut ben).await;
    // Phrases with a pause, and one of 5 minutes with none.
    let audio = [
        silence(RATE),
        speech(1..800),
        silence(RATE),
        speech(800..1800),
        silence(2 * RATE),
        speech(1800..2600),
    ]
    .concat();
    assert!(audio.len() > 13 * 60 * RATE);
    d.say(&ben, &audio).await;
    let text = d.end(&ben).await;
    assert_eq!(text, words(1..2600));
    // The end again changes nothing: the pieces are not kept.
    assert_eq!(d.end(&ben).await, text);
    node.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_part_that_comes_again_counts_once() {
    let tmp = TempDir::new().unwrap();
    let (node, mut ana, mut ben) = world(&tmp, "works").await;
    let mut d = Dictation::open(&mut ben).await;
    let audio = speech(1..11);
    let (one, two) = audio.split_at(audio.len() / 2);
    let (one_a, one_b) = one.split_at(one.len() / 2);
    for (seq, part) in [(0, one_a), (0, one_a), (1, one_b), (0, one_a), (1, one_b)] {
        let (st, v) = d.part(&ben, seq, part).await;
        assert_eq!(st, StatusCode::OK, "{v}");
    }
    // A part is missing before this one.
    let (st, v) = d.part(&ben, 3, two).await;
    assert_eq!((st, &v["code"]), (StatusCode::CONFLICT, &json!("gap")));
    d.say(&ben, two).await;
    assert_eq!(d.end(&ben).await, words(1..11));

    // Another person does not see it, also not an owner.
    let path = format!("/speech/dictations/{}", d.id);
    let (st, _) = raw(&ana, &format!("{path}/end"), vec![]).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    ana.send("DELETE", &path, None).await;
    assert_eq!(d.end(&ben).await, words(1..11));
    ben.send("DELETE", &path, None).await;
    let (st, _) = raw(&ben, &format!("{path}/end"), vec![]).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    node.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_limits() {
    let tmp = TempDir::new().unwrap();
    let (node, mut ana, mut ben) = world(&tmp, "works").await;
    let now = Arc::new(AtomicU64::new(node.app().now()));
    let clock = now.clone();
    node.app().set_clock(move || clock.load(SeqCst));
    let pass = |ms: u64| now.fetch_add(ms, SeqCst);

    let mut d = Dictation::open(&mut ben).await;
    // One part is at most two seconds, and has whole samples.
    let (st, _) = d.part(&ben, 0, &silence(MAX_PART / 2 + 1)).await;
    assert_eq!(st, StatusCode::PAYLOAD_TOO_LARGE);
    for wrong in [vec![], vec![1]] {
        let path = format!("/speech/dictations/{}/audio?seq=0", d.id);
        assert_eq!(raw(&ben, &path, wrong).await.0, StatusCode::BAD_REQUEST);
    }

    // Two at once for a person; another person has their own.
    let _second = Dictation::open(&mut ben).await;
    let (st, v) = ben.send("POST", "/speech/dictations", None).await;
    assert_eq!(
        (st, &v["code"]),
        (StatusCode::TOO_MANY_REQUESTS, &json!("too_many"))
    );
    Dictation::open(&mut ana).await;
    // The first one is quiet, as after a reload: a new one takes its place.
    pass(11_000);
    let third = Dictation::open(&mut ben).await;
    let (st, _) = d.part(&ben, 0, &silence(10)).await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // With no request it goes, and the engine later.
    pass(SILENT_MS);
    node.app().speech.sweep(node.app().now());
    let (st, _) = raw(
        &ben,
        &format!("/speech/dictations/{}/end", third.id),
        vec![],
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let mut last = Dictation::open(&mut ben).await;
    last.say(&ben, &speech(1..4)).await;
    last.end(&ben).await;
    assert!(node.app().speech.loaded());
    pass(SILENT_MS);
    node.app().speech.sweep(node.app().now());
    assert!(node.app().speech.loaded());
    pass(IDLE_MS);
    node.app().speech.sweep(node.app().now());
    assert!(!node.app().speech.loaded());
    node.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_engine_that_crashes_does_not_stop_the_node() {
    let tmp = TempDir::new().unwrap();
    let (node, mut ana, mut ben) = world(&tmp, "broken").await;
    // It ends at once each time, before it is ready. After three times the
    // node does not start it again.
    let mut left = 0;
    loop {
        let (st, v) = ben.send("POST", "/speech/dictations", None).await;
        if st != StatusCode::OK {
            assert_eq!(
                (st, &v["code"]),
                (StatusCode::SERVICE_UNAVAILABLE, &json!("speech"))
            );
            break;
        }
        // The dictation goes with it.
        let end = format!("/speech/dictations/{}/end", s(&v["id"]));
        while raw(&ben, &end, vec![]).await.0 == StatusCode::OK {}
        left += 1;
    }
    assert_eq!(left, 3);
    let v = ben.ok("GET", "/speech", None).await;
    assert_eq!(v["state"], "failed");
    assert!(s(&v["problem"]).contains("before it is ready"));

    // The owner tries again, and it works.
    fake(&node, "works");
    assert_eq!(turn_on(&mut ana, &node).await["state"], "ready");
    let mut d = Dictation::open(&mut ben).await;
    d.say(&ben, &speech(1..9)).await;
    assert_eq!(d.end(&ben).await, words(1..9));
    node.stop().await;
}

/// The part that the node did not take: `next` stays. The browser holds it.
#[tokio::test(flavor = "multi_thread")]
async fn audio_far_ahead_of_the_text_waits() {
    let tmp = TempDir::new().unwrap();
    let (node, _, mut ben) = world(&tmp, "quiet").await;
    let mut d = Dictation::open(&mut ben).await;
    let part = speech(1..7);
    let most = AHEAD as usize / part.len() + 1;
    for n in 0..most as u32 {
        let (st, v) = d.part(&ben, n, &part).await;
        assert_eq!((st, d.seq), (StatusCode::OK, n + 1), "{v}");
    }
    let (st, v) = d.part(&ben, most as u32, &part).await;
    assert_eq!((st, &v["next"]), (StatusCode::OK, &json!(most)));
    assert_eq!(v["loading"], true);
    node.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn another_node_passes_the_dictation_to_the_engine() {
    let tmp = TempDir::new().unwrap();
    let owner = ether_trust::OwnerKey::generate();
    let a = start(&tmp, "node-a", &owner, None).await;
    let (mut ana, ben) = people(&a).await;
    // B does not lead the deployment space. It has the engine.
    let b = start(&tmp, "node-b", &owner, None).await;
    assert!(!b.app().spaces.leads("deployment"));
    fake(&b, "works");
    let v = turn_on(&mut ana, &b).await;
    assert_eq!(
        (&v["state"], &v["node_name"]),
        (&json!("ready"), &json!("node-b"))
    );

    // Ben speaks to A.
    let mut ben = ben;
    assert_eq!(ben.ok("GET", "/speech", None).await["state"], "ready");
    let mut d = Dictation::open(&mut ben).await;
    d.say(
        &ben,
        &[speech(1..60), silence(RATE), speech(60..70)].concat(),
    )
    .await;
    assert_eq!(d.end(&ben).await, words(1..70));
    assert!(b.app().speech.loaded() && !a.app().speech.loaded());
    // B knows who asks: Ana has no such dictation.
    let end = format!("/speech/dictations/{}/end", d.id);
    assert_eq!(raw(&ana, &end, vec![]).await.0, StatusCode::NOT_FOUND);
    assert_eq!(
        raw(&Client::new(&ana.base), &end, vec![]).await.0,
        StatusCode::UNAUTHORIZED
    );

    // Back to A: B stops its engine.
    fake(&a, "works");
    assert_eq!(turn_on(&mut ana, &a).await["node_name"], "node-a");
    assert!(!b.app().speech.loaded());

    // The node with the engine is gone: no microphone, and no error page.
    turn_on(&mut ana, &b).await;
    b.stop().await;
    assert_eq!(ben.ok("GET", "/speech", None).await["state"], "away");
    let (st, _) = ben.send("POST", "/speech/dictations", None).await;
    assert_eq!(st, StatusCode::SERVICE_UNAVAILABLE);
    a.stop().await;
}
