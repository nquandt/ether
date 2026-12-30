//! The other nodes of a deployment: a fake of them, and what the fake and the
//! real way to them must both do.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use axum::http::{HeaderMap, Method, header};
use ether_core::Core;
use ether_core::people::SESSION_COOKIE;
use ether_data::model::DEPLOYMENT;
use ether_data::types::{Person, Session};
use ether_http::{NodeRequest, Nodes};
use futures_util::future::BoxFuture;

use crate::Someone;

/// A fake of the other nodes. A test puts each one there with
/// [`FakeNodes::put`], and says what it answers.
pub struct FakeNodes {
    core: Arc<Core>,
    nodes: Mutex<BTreeMap<String, Fake>>,
}

#[derive(Clone)]
struct Fake {
    caps: Vec<String>,
    answer: Arc<Answer>,
}

type Answer = dyn Fn(Person, NodeRequest) -> BoxFuture<'static, Option<Vec<u8>>> + Send + Sync;

impl FakeNodes {
    /// No other node is there. The people are those of `core`.
    pub fn new(core: Arc<Core>) -> FakeNodes {
        FakeNodes {
            core,
            nodes: Mutex::default(),
        }
    }

    /// Puts a node there that says `caps`. `answer` gets each request of a
    /// person who is signed in. It gives the body of a 200, or `None` for each
    /// other status.
    pub fn put<F>(
        &self,
        node: &str,
        caps: &[&str],
        answer: impl Fn(Person, NodeRequest) -> F + Send + Sync + 'static,
    ) where
        F: Future<Output = Option<Vec<u8>>> + Send + 'static,
    {
        let fake = Fake {
            caps: caps.iter().map(|c| c.to_string()).collect(),
            answer: Arc::new(move |who, req| Box::pin(answer(who, req))),
        };
        self.nodes.lock().unwrap().insert(node.into(), fake);
    }

    /// The node does not answer any more.
    pub fn remove(&self, node: &str) {
        self.nodes.lock().unwrap().remove(node);
    }

    fn find(&self, node: &str) -> Option<Fake> {
        self.nodes.lock().unwrap().get(node).cloned()
    }

    async fn run(&self, fake: Fake, req: NodeRequest) -> Option<Vec<u8>> {
        let spaces = &self.core.spaces;
        let id = req.session_id();
        let session = spaces.get::<Session>(DEPLOYMENT, &id).await.unwrap()?;
        let person = spaces
            .get::<Person>(DEPLOYMENT, &session.person)
            .await
            .unwrap()?;
        (fake.answer)(person, req).await
    }
}

impl Nodes for FakeNodes {
    fn can<'a>(&'a self, node: &'a str, cap: &'a str) -> BoxFuture<'a, bool> {
        let can = self.find(node).is_some_and(|n| n.says(cap));
        Box::pin(async move { can })
    }

    fn ask<'a>(
        &'a self,
        node: &'a str,
        cap: &'a str,
        req: NodeRequest,
    ) -> BoxFuture<'a, Option<Vec<u8>>> {
        let fake = self.find(node).filter(|n| n.says(cap));
        Box::pin(async move { self.run(fake?, req).await })
    }

    fn tell<'a>(&'a self, node: &'a str, req: NodeRequest) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if let Some(fake) = self.find(node) {
                self.run(fake, req).await;
            }
        })
    }
}

impl Fake {
    fn says(&self, cap: &str) -> bool {
        self.caps.iter().any(|c| c == cap)
    }
}

/// The deployment that [`nodes_contract`] needs, and requests that it can send.
pub struct NodesWorld<'a> {
    /// A node that says `cap`.
    pub able: &'a str,
    pub cap: &'a str,
    /// A node that answers, and does not say it.
    pub unable: &'a str,
    /// The ID of a node that is not there.
    pub gone: &'a str,
    pub owner: &'a Someone,
    pub member: &'a Someone,
    /// The path of a GET that works on `able` for each of them.
    pub read: &'a str,
    /// The path and the body of a PUT that works there for the owner only.
    pub write: (&'a str, Vec<u8>),
}

/// The headers of a request with this cookie ([`Someone::cookie`]), for
/// [`NodeRequest::new`].
fn headers(cookie: &str) -> HeaderMap {
    let cookie = cookie.parse().expect("a cookie in text");
    HeaderMap::from_iter([(header::COOKIE, cookie)])
}

/// Checks the promises of [`Nodes`] that a caller can see. It fails at the first
/// one that `nodes` does not keep.
/// That `tell` arrives is not seen here: with real nodes, a test of the hint of
/// `/typing` shows it (`waiting.rs` of `ether-e2e`).
pub async fn nodes_contract(nodes: &dyn Nodes, w: &NodesWorld<'_>) {
    let (owner, member) = (&*w.owner.cookie, &*w.member.cookie);
    let read = |cookie: &str| NodeRequest::new(&headers(cookie), Method::GET, w.read, vec![]);
    let (path, body) = &w.write;
    let write = |cookie: &str| NodeRequest::new(&headers(cookie), Method::PUT, path, body.clone());

    assert!(nodes.can(w.able, w.cap).await, "the node says {}", w.cap);
    for (node, cap, why) in [
        (w.able, "none/1", "it does not say none/1"),
        (w.unable, w.cap, "it does not say it"),
        (w.gone, w.cap, "it is not there"),
        ("no-node", w.cap, "it is no ID"),
    ] {
        assert!(!nodes.can(node, cap).await, "can: {why}");
        let answer = nodes.ask(node, cap, read(owner)).await;
        assert!(answer.is_none(), "ask: {why}");
    }
    // It ends, and that is all.
    for node in [w.unable, w.gone, "no-node"] {
        nodes.tell(node, read(owner)).await;
    }

    // The node checks who asks, and what this person may do.
    for cookie in [owner, member] {
        let answer = nodes.ask(w.able, w.cap, read(cookie)).await;
        assert!(answer.is_some(), "a person reads");
    }
    for cookie in ["", &format!("{SESSION_COOKIE}=no-session")] {
        let answer = nodes.ask(w.able, w.cap, read(cookie)).await;
        assert!(answer.is_none(), "nobody is signed in");
    }
    let answer = nodes.ask(w.able, w.cap, write(member)).await;
    assert!(answer.is_none(), "a member may not write");
    let answer = nodes.ask(w.able, w.cap, write(owner)).await;
    assert!(answer.is_some(), "the owner writes");
}
