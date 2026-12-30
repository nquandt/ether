//! What goes to the other nodes, with a fake of them.

use std::sync::{Arc, Mutex};

use axum::http::{Method, StatusCode};
use ether_core::Core;
use ether_dictation::testing::answers_contract;
use ether_dictation::{CAP_SPEECH, FORWARD, SpeechInfo, SpeechPlace, SpeechState};
use ether_http::{Runs, rule};
use ether_testkit::{Client, FakeNodes, NodesWorld, Someone, core, forwarded};
use ether_testkit::{nodes_contract, person};
use serde_json::{Value, json};

use crate::dictation::{Node, turn_on};

/// The node with an engine, when it is there.
const ABLE: &str = "node-able";
const UNABLE: &str = "node-unable";

/// The setting that each write asked [`ABLE`] for.
#[derive(Clone, Default)]
struct Told(Arc<Mutex<Vec<Option<String>>>>);

impl Told {
    fn take(&self) -> Vec<Option<String>> {
        std::mem::take(&mut self.0.lock().unwrap())
    }
}

/// Puts [`ABLE`] there, which reads the setting where this node does, and
/// [`UNABLE`], which gets no request.
fn put_nodes(fake: &FakeNodes, core: &Arc<Core>, told: &Told) {
    let (core, told) = (core.clone(), told.clone());
    fake.put(ABLE, &[CAP_SPEECH], move |who, req| {
        let (core, told) = (core.clone(), told.clone());
        async move {
            assert_eq!(req.path, "/speech");
            let on = if req.method == Method::GET {
                core.deployment().await.unwrap()?.speech_node
            } else {
                let place: SpeechPlace = serde_json::from_slice(&req.body).unwrap();
                if !who.owner {
                    return None;
                }
                told.0.lock().unwrap().push(place.node.clone());
                place.node
            };
            let on = on.filter(|n| n == ABLE);
            let info = SpeechInfo {
                state: match on {
                    Some(_) => SpeechState::Ready,
                    None => SpeechState::Off,
                },
                node_name: on.is_some().then(|| "Able".into()),
                node: on,
                size: 0,
                done: 0,
                problem: None,
            };
            Some(serde_json::to_vec(&info).unwrap())
        }
    });
    fake.put(UNABLE, &[], |_, _| async { None });
}

/// The other node that gets the request, if the rules send it to one.
async fn elsewhere(core: &Core, path: &str) -> Option<String> {
    match rule(FORWARD, &Method::POST, path)?.runs {
        Runs::Chosen(chosen) => chosen.other(core).await,
        _ => None,
    }
}

/// The fake is as good as the real one: `ether-e2e` runs the same checks with
/// real nodes.
#[tokio::test(flavor = "multi_thread")]
async fn the_fake_keeps_the_contract() {
    let core = core("dictation-contract").await;
    let fake = FakeNodes::new(core.clone());
    put_nodes(&fake, &core, &Told::default());
    let owner = person(&core, "Ana", true).await;
    let member = person(&core, "Ben", false).await;
    let world = NodesWorld {
        able: ABLE,
        cap: CAP_SPEECH,
        unable: UNABLE,
        gone: "node-gone",
        owner: &owner,
        member: &member,
        read: "/speech",
        write: ("/speech", br#"{"node":null}"#.to_vec()),
    };
    nodes_contract(&fake, &world).await;
    answers_contract(&fake, ABLE, &owner.cookie).await;
}

/// The setting is saved here. The node that had the engine and the node that
/// gets it both hear of it.
#[tokio::test(flavor = "multi_thread")]
async fn the_engine_moves_between_the_nodes() {
    let core = core("dictation-moves").await;
    let here = core.node_id.clone();
    let fake = Arc::new(FakeNodes::new(core.clone()));
    let node = Node::new(core, fake.clone());
    node.engine("works");
    let who = person(&node.core, "Ana", true).await;
    let mut ana = node.client(&who);
    let dictation = "/speech/dictations/dc_1/end";

    // A node that is not there, or that cannot, does not get it.
    let to = |n: &str| Some(json!({ "node": n }));
    assert_eq!(
        ana.send("PUT", "/speech", to(ABLE)).await.0,
        StatusCode::BAD_REQUEST
    );
    let told = Told::default();
    put_nodes(&fake, &node.core, &told);
    assert_eq!(
        ana.send("PUT", "/speech", to(UNABLE)).await.0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(ana.ok("GET", "/speech", None).await["state"], "off");
    assert_eq!(elsewhere(&node.core, dictation).await, None);

    let v = turn_on(&mut ana, ABLE).await;
    assert_eq!(
        (&v["state"], &v["node_name"]),
        (&json!("ready"), &json!("Able"))
    );
    assert_eq!(told.take(), [Some(ABLE.into())]);
    assert_eq!(ana.ok("GET", "/speech", None).await["state"], "ready");
    // Every dictation goes there. The setting does not: each node answers it,
    // also when another one asks.
    let setting = rule(FORWARD, &Method::GET, "/speech").map(|r| r.runs);
    assert!(matches!(setting, Some(Runs::Asked)));
    assert_eq!(
        elsewhere(&node.core, dictation).await.as_deref(),
        Some(ABLE)
    );
    assert_eq!(elsewhere(&node.core, "/speech").await, None);
    let (st, _) = ana.send("POST", "/speech/dictations", None).await;
    assert_eq!(st, StatusCode::SERVICE_UNAVAILABLE);

    // It does not answer now.
    fake.remove(ABLE);
    let v = ana.ok("GET", "/speech", None).await;
    assert_eq!((&v["state"], &v["node"]), (&json!("away"), &json!(ABLE)));
    put_nodes(&fake, &node.core, &told);

    // Back to this node: the other one turns its engine off.
    let v = turn_on(&mut ana, &here).await;
    assert_eq!((&v["state"], &v["node"]), (&json!("ready"), &json!(here)));
    assert_eq!(told.take(), [Some(here)]);
    assert_eq!(elsewhere(&node.core, dictation).await, None);
}

/// Another node saved the setting, and tells this one. This node takes over the
/// engine or stops it, as the person of the proof. It saves nothing and asks no
/// other node, or two nodes would ask each other for ever.
#[tokio::test(flavor = "multi_thread")]
async fn a_forwarded_request_changes_only_the_engine_of_this_node() {
    let core = core("dictation-forwarded").await;
    let here = core.node_id.clone();
    let fake = Arc::new(FakeNodes::new(core.clone()));
    let node = Node::new(core, fake.clone());
    node.engine("works");
    let owner = person(&node.core, "Ana", true).await;
    let member = person(&node.core, "Ben", false).await;
    let asked = Told::default();
    put_nodes(&fake, &node.core, &asked);
    let mut ana = node.client(&owner);
    let told = async |who: &Someone, method: &str, body: Option<Value>| {
        let router = forwarded(node.router.clone(), who.token());
        // With the cookie, the other node would answer a request by mistake.
        let mut c = Client::direct(router).signed_in(who);
        let (st, v) = c.send(method, "/speech", body).await;
        (st, v["state"].clone(), v["node"].clone())
    };
    let to = |node: &str| Some(json!({ "node": node }));
    let saved = async || node.core.deployment().await.unwrap().unwrap().speech_node;
    let ok = |state: &str, node: Value| (StatusCode::OK, json!(state), node);

    let (st, ..) = told(&member, "PUT", to(&here)).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    // This node gets the engine.
    let got = told(&owner, "PUT", to(&here)).await;
    assert_eq!(got, ok("ready", json!(here)));
    assert_eq!(saved().await, None);

    // The other node has the engine from now on: this one stops its own.
    turn_on(&mut ana, &here).await;
    let got = told(&owner, "PUT", to(ABLE)).await;
    assert_eq!(got, ok("off", Value::Null));
    assert_eq!(saved().await, Some(here));
    assert_eq!(asked.take(), []);

    // The setting names the other node. A person of this node gets its answer.
    // A node that asks this one does not.
    turn_on(&mut ana, ABLE).await;
    assert_eq!(ana.ok("GET", "/speech", None).await["state"], "ready");
    let got = told(&owner, "GET", None).await;
    assert_eq!(got, ok("away", json!(ABLE)));
}
