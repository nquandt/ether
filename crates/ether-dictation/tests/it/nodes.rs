//! What goes to the other nodes, with a fake of them.

use std::sync::{Arc, Mutex};

use axum::http::{Method, StatusCode};
use ether_core::Core;
use ether_dictation::testing::{World, nodes_contract};
use ether_dictation::{FORWARD, Nodes, SpeechInfo, SpeechPlace, SpeechState};
use ether_http::{Runs, rule};
use ether_testkit::{Someone, core, person};
use futures_util::future::BoxFuture;
use serde_json::json;

use crate::dictation::{Node, turn_on};

/// The node with an engine, when it is there.
const ABLE: &str = "node-able";
const UNABLE: &str = "node-unable";

/// The other nodes of a deployment. They read the setting where this node
/// does, and know the people that [`FakeNodes::know`] got.
pub struct FakeNodes {
    core: Arc<Core>,
    there: Mutex<bool>,
    /// The proof of each person, and whether it is an owner.
    people: Mutex<Vec<(String, bool)>>,
    /// The setting that each write asked for.
    told: Mutex<Vec<Option<String>>>,
}

impl FakeNodes {
    /// Nobody is there yet.
    pub fn new(core: Arc<Core>) -> FakeNodes {
        FakeNodes {
            core,
            there: Mutex::new(false),
            people: Mutex::default(),
            told: Mutex::default(),
        }
    }

    fn there(&self, there: bool) {
        *self.there.lock().unwrap() = there;
    }

    fn know(&self, who: &Someone) {
        let mut people = self.people.lock().unwrap();
        people.push((proof(who), who.owner));
    }

    fn told(&self) -> Vec<Option<String>> {
        std::mem::take(&mut self.told.lock().unwrap())
    }

    fn has(&self, node: &str) -> bool {
        *self.there.lock().unwrap() && node == ABLE
    }
}

fn proof(who: &Someone) -> String {
    who.cookie.split_once('=').unwrap().1.into()
}

impl Nodes for FakeNodes {
    fn can<'a>(&'a self, node: &'a str) -> BoxFuture<'a, bool> {
        Box::pin(async move { self.has(node) })
    }

    fn ask<'a>(
        &'a self,
        node: &'a str,
        method: Method,
        path: &'a str,
        body: Vec<u8>,
        proof: String,
    ) -> BoxFuture<'a, Option<Vec<u8>>> {
        Box::pin(async move {
            assert_eq!(path, "/speech");
            if !self.has(node) {
                return None;
            }
            let who = self.people.lock().unwrap().clone();
            let (_, owner) = who.into_iter().find(|(p, _)| *p == proof)?;
            let on = if method == Method::GET {
                self.core.deployment().await.unwrap()?.speech_node
            } else {
                let place: SpeechPlace = serde_json::from_slice(&body).unwrap();
                if !owner {
                    return None;
                }
                self.told.lock().unwrap().push(place.node.clone());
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
        })
    }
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
    let owner = person(&core, "Ana", true).await;
    let member = person(&core, "Ben", false).await;
    fake.there(true);
    fake.know(&owner);
    fake.know(&member);
    let world = World {
        able: ABLE.into(),
        unable: UNABLE.into(),
        gone: "node-gone".into(),
        owner: proof(&owner),
        member: proof(&member),
    };
    nodes_contract(&fake, &world).await;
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
    fake.know(&who);
    let mut ana = node.client(&who);
    let dictation = "/speech/dictations/dc_1/end";

    // A node that is not there, or that cannot, does not get it.
    let to = |n: &str| Some(json!({ "node": n }));
    assert_eq!(
        ana.send("PUT", "/speech", to(ABLE)).await.0,
        StatusCode::BAD_REQUEST
    );
    fake.there(true);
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
    assert_eq!(fake.told(), [Some(ABLE.into())]);
    assert_eq!(ana.ok("GET", "/speech", None).await["state"], "ready");
    // Every dictation goes there. The setting does not: each node answers it.
    assert_eq!(
        elsewhere(&node.core, dictation).await.as_deref(),
        Some(ABLE)
    );
    assert_eq!(elsewhere(&node.core, "/speech").await, None);
    let (st, _) = ana.send("POST", "/speech/dictations", None).await;
    assert_eq!(st, StatusCode::SERVICE_UNAVAILABLE);

    // It does not answer now.
    fake.there(false);
    let v = ana.ok("GET", "/speech", None).await;
    assert_eq!((&v["state"], &v["node"]), (&json!("away"), &json!(ABLE)));
    fake.there(true);

    // Back to this node: the other one turns its engine off.
    let v = turn_on(&mut ana, &here).await;
    assert_eq!((&v["state"], &v["node"]), (&json!("ready"), &json!(here)));
    assert_eq!(fake.told(), [Some(here)]);
    assert_eq!(elsewhere(&node.core, dictation).await, None);
}
