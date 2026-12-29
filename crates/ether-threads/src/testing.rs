//! For tests only (the feature `testing`): a fake of [`Terminals`], and what
//! each implementation must do. The tests of `ether` run the same check with
//! the real one, so it is here and not in `tests/`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use axum::http::StatusCode;
use ether_api::local::Order;
use ether_data::types::LocalSession;
use ether_http::Fail;
use futures_util::future::BoxFuture;
use serde_json::json;

use crate::{Terminal, Terminals};

/// A session with an open terminal on the connection `conn`, which takes orders
/// from the web app.
pub fn session(conn: u64) -> LocalSession {
    serde_json::from_value(json!({"computer": "studio", "folder": "/work/shop",
        "conn": conn, "seen": 1, "open": true, "control": true}))
    .expect("a session")
}

type Hook = Box<dyn Fn() + Send + Sync>;

/// A fake of [`Terminals`]: it keeps the orders in memory.
#[derive(Default)]
pub struct FakeTerminals {
    /// By the thread: the connection that listens, and its orders.
    heard: Mutex<HashMap<String, (u64, Vec<Order>)>>,
    found: Mutex<Option<Hook>>,
}

impl FakeTerminals {
    /// A terminal of `thread` listens on the connection `conn` from now on.
    pub fn listens(&self, thread: &str, conn: u64) {
        let mut heard = self.heard.lock().unwrap();
        heard.insert(thread.into(), (conn, Vec::new()));
    }

    /// What the terminal of `thread` got since it listens.
    pub fn orders(&self, thread: &str) -> Vec<Order> {
        let heard = self.heard.lock().unwrap();
        heard.get(thread).map(|h| h.1.clone()).unwrap_or_default()
    }

    /// Runs `f` each time that a terminal is found, before anything goes to it.
    pub fn when_found(&self, f: impl Fn() + Send + Sync + 'static) {
        *self.found.lock().unwrap() = Some(Box::new(f));
    }
}

struct Found<'a>(&'a FakeTerminals, String, u64);

impl Terminal for Found<'_> {
    fn send(&self, order: Order) {
        let mut heard = self.0.heard.lock().unwrap();
        if let Some(h) = heard.get_mut(&self.1).filter(|h| h.0 == self.2) {
            h.1.push(order);
        }
    }
}

impl Terminals for FakeTerminals {
    fn terminal<'a>(
        &'a self,
        thread: &str,
        l: &LocalSession,
    ) -> Result<Box<dyn Terminal + 'a>, Fail> {
        let listens = self.heard.lock().unwrap().get(thread).map(|h| h.0);
        let why = match (l.open, l.control, listens) {
            (false, ..) => "write in the terminal: it is closed here",
            (_, false, _) => "this session takes nothing from the web app",
            (_, _, Some(conn)) if conn == l.conn => {
                if let Some(f) = &*self.found.lock().unwrap() {
                    f();
                }
                return Ok(Box::new(Found(self, thread.into(), l.conn)));
            }
            _ => "the terminal is not connected now",
        };
        Err(Fail::new(StatusCode::CONFLICT, "refused", why))
    }
}

/// What [`terminals_contract`] needs of the terminals.
pub trait TerminalsWorld: Sync {
    fn terminals(&self) -> Arc<dyn Terminals>;

    /// The thread of a local session. Nothing listens yet.
    fn thread(&self) -> &str;

    /// A new terminal of the thread listens now, on this connection. Each one
    /// has a higher number than the one before.
    fn listens(&self, conn: u64) -> BoxFuture<'_, ()>;

    /// All that the newest terminal got, when it has `n` orders.
    fn got(&self, n: usize) -> BoxFuture<'_, Vec<Order>>;
}

/// Checks the promises of [`Terminals`] and of [`Terminal`].
pub async fn terminals_contract(w: &dyn TerminalsWorld) {
    let terminals = w.terminals();
    let say = |text: &str| Order::Say { text: text.into() };
    let refused = |thread: &str, l: &LocalSession, what: &str| {
        let Err(no) = terminals.terminal(thread, l) else {
            panic!("{what}: it takes orders");
        };
        let (status, why) = no.parts();
        assert_eq!(status, StatusCode::CONFLICT, "{what}");
        assert!(!why.is_empty(), "{what}: it says why");
    };
    let send = |l: &LocalSession, order: Order| {
        let t = terminals.terminal(w.thread(), l);
        t.map_err(|no| no.parts()).expect("it listens").send(order);
    };
    let first = session(1);
    refused(w.thread(), &first, "nothing listens");
    w.listens(1).await;
    let closed = LocalSession {
        open: false,
        ..first.clone()
    };
    refused(w.thread(), &closed, "a closed session");
    let alone = LocalSession {
        control: false,
        ..first.clone()
    };
    refused(w.thread(), &alone, "no control from the web app");
    refused("th-another", &first, "another thread");
    send(&first, say("one"));
    send(&first, say("two"));
    send(&first, Order::Stop);
    assert_eq!(w.got(3).await, [say("one"), say("two"), Order::Stop]);

    let second = session(2);
    refused(w.thread(), &second, "the new terminal does not listen yet");
    w.listens(2).await;
    refused(w.thread(), &first, "the terminal before");
    send(&second, say("three"));
    let all = w.got(1).await;
    assert_eq!(all, [say("three")], "nothing of the terminal before");
}
