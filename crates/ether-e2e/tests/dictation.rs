//! Voice to text on another node: the way from the node that a person uses to
//! the one with the engine. What one node does is in the tests of
//! `ether-dictation`, which gives the fake engine too.

use ether::Node;
use ether_dictation::{CAP_SPEECH, MAX_PART, testing};
use ether_http::MeshNodes;
use ether_mesh::{Mesh, MeshConfig, Network, node_id};
use ether_speech::RATE;
use ether_speech::fake::{silence, speech};
use ether_testkit::{Client, NodesWorld, Someone, membership, nodes_contract, person};
use ether_trust::{ManualWall, OwnerKey};
use reqwest::StatusCode;
use serde_json::{Value, json};
use tempfile::TempDir;

use crate::test_node;

const T0: u64 = 1_800_000_000;
const DEPLOYMENT: &str = "dep-dictation";

/// The engine process of these tests.
#[test]
fn engine() {
    testing::engine();
}

fn fake(node: &Node) {
    let command = testing::engine_command("dictation::engine", "works");
    node.app().dictations.set_command(command);
}

async fn start(tmp: &TempDir, name: &str, owner: &OwnerKey) -> Node {
    let dir = tmp.path().join(name);
    let member = membership(owner, &dir, DEPLOYMENT, name);
    let mut cfg = test_node::config(tmp.path().join("referee"), vec!["default".into()]);
    cfg.slots = 0;
    Node::start(&dir, &cfg, Some(member), ManualWall::new(T0))
        .await
        .expect("node starts")
}

fn client(node: &Node, who: &Someone) -> Client {
    nobody(node).signed_in(who)
}

fn nobody(node: &Node) -> Client {
    Client::new(&format!("http://{}/api/v1", node.http()))
}

async fn turn_on(ana: &mut Client, node: &Node) -> Value {
    let node = json!({"node": node.app().node_id});
    ana.ok("PUT", "/speech", Some(node)).await
}

/// Adds the new pieces of the answer `v` to `text`.
fn add(text: &mut Vec<String>, v: &Value) {
    for p in v["pieces"].as_array().unwrap() {
        assert_eq!(p["n"], text.len() + 1);
        text.push(p["text"].as_str().unwrap().into());
    }
}

/// Dictates `audio` as the browser does. Gives the ID and the text.
async fn dictate(c: &mut Client, audio: &[i16]) -> (String, String) {
    let id = c.ok("POST", "/speech/dictations", None).await["id"]
        .as_str()
        .unwrap()
        .to_string();
    let mut text = Vec::new();
    for (seq, part) in audio.chunks(MAX_PART / 2).enumerate() {
        let part: Vec<u8> = part.iter().flat_map(|s| s.to_le_bytes()).collect();
        let have = text.len();
        let path = format!("/speech/dictations/{id}/audio?seq={seq}&have={have}");
        let (st, v) = c.bytes("POST", &path, part).await;
        assert_eq!((st, &v["next"]), (StatusCode::OK, &json!(seq + 1)), "{v}");
        add(&mut text, &v);
    }
    loop {
        let path = format!("/speech/dictations/{id}/end?have={}", text.len());
        let v = c.ok("POST", &path, None).await;
        add(&mut text, &v);
        if v["ended"] == true {
            assert_eq!(v["partial"], "");
            return (id, text.join(" "));
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn another_node_passes_the_dictation_to_the_engine() {
    let tmp = TempDir::new().unwrap();
    let owner = OwnerKey::generate();
    let a = start(&tmp, "dictation-a", &owner).await;
    let ana = person(&a.app().core, "Ana", true).await;
    let ben = person(&a.app().core, "Ben", false).await;
    let (mut ana, mut ben) = (client(&a, &ana), client(&a, &ben));
    // B does not lead the deployment space. It has the engine.
    let b = start(&tmp, "dictation-b", &owner).await;
    assert!(!b.app().spaces.leads("deployment"));
    fake(&b);
    let v = turn_on(&mut ana, &b).await;
    assert_eq!(
        (&v["state"], &v["node_name"]),
        (&json!("ready"), &json!("dictation-b"))
    );

    // Ben speaks to A.
    assert_eq!(ben.ok("GET", "/speech", None).await["state"], "ready");
    let audio = [speech(1..60), silence(RATE), speech(60..70)].concat();
    let (id, text) = dictate(&mut ben, &audio).await;
    let words: Vec<_> = (1..70).map(|n| format!("w{n}")).collect();
    assert_eq!(text, words.join(" "));
    assert!(b.app().dictations.loaded() && !a.app().dictations.loaded());
    // B knows who asks: Ana has no such dictation.
    let end = format!("/speech/dictations/{id}/end");
    assert_eq!(ana.send("POST", &end, None).await.0, StatusCode::NOT_FOUND);
    assert_eq!(
        nobody(&a).send("POST", &end, None).await.0,
        StatusCode::UNAUTHORIZED
    );

    // Back to A: B stops its engine.
    fake(&a);
    assert_eq!(turn_on(&mut ana, &a).await["node_name"], "dictation-a");
    assert!(!b.app().dictations.loaded());

    // The node with the engine is gone: no microphone, and no error page.
    turn_on(&mut ana, &b).await;
    b.stop().await;
    // Each of the two waits for B as long as a node does, so they go at once.
    let (v, (st, _)) = tokio::join!(
        ben.ok("GET", "/speech", None),
        ana.send("POST", "/speech/dictations", None),
    );
    assert_eq!(v["state"], "away");
    assert_eq!(st, StatusCode::SERVICE_UNAVAILABLE);
    a.stop().await;
}

/// The way to real nodes does what each feature counts on, with the requests of
/// voice to text as the example. The fake of `ether-testkit` passes the same
/// checks in the tests of `ether-dictation`.
#[tokio::test(flavor = "multi_thread")]
async fn the_way_to_real_nodes_keeps_the_contract() {
    let tmp = TempDir::new().unwrap();
    let key = OwnerKey::generate();
    let a = start(&tmp, "dictation-way-a", &key).await;
    let owner = person(&a.app().core, "Ana", true).await;
    let member = person(&a.app().core, "Ben", false).await;
    let b = start(&tmp, "dictation-way-b", &key).await;
    fake(&b);
    // A member of the deployment that answers, and has nothing of a node.
    let dir = tmp.path().join("dictation-way-c");
    let cert = membership(&key, &dir, DEPLOYMENT, "dictation-way-c");
    let cfg = MeshConfig {
        data_dir: dir,
        network: Network::Direct,
    };
    let c = Mesh::start(cfg, Some(cert), ManualWall::new(T0))
        .await
        .unwrap();
    c.join(&a.mesh().ticket()).await.unwrap();

    let nodes = MeshNodes(a.app().core.clone());
    let able = b.app().node_id.as_str();
    let on = serde_json::to_vec(&json!({"node": able})).unwrap();
    let world = NodesWorld {
        able,
        cap: CAP_SPEECH,
        unable: &c.id().to_string(),
        gone: &node_id(&tmp.path().join("gone")).unwrap().to_string(),
        owner: &owner,
        member: &member,
        read: "/speech",
        write: ("/speech", on),
    };
    nodes_contract(&nodes, &world).await;
    // It ran with the mark of a forwarded request: B did not save the setting.
    let set = a.app().deployment().await.unwrap().unwrap();
    assert_eq!(set.speech_node, None);
    testing::answers_contract(&nodes, able, owner.token()).await;
    c.shutdown().await;
    b.stop().await;
    a.stop().await;
}
