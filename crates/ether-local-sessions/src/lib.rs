//! Local sessions: an agent in a terminal on a person's own computer
//! (`ether chat`), without a sandbox. This is the node's side; the computer's
//! side is `ether-client`. See `docs/design/local-sessions.md`.
//!
//! - The thread of a session in the person's own space, its messages and the
//!   agent's own session: `sessions.rs`.
//! - What the person does in the web app, for the terminal: `orders.rs`.
//! - The calls of the session's model and of its tools: `calls.rs`.
//! - The computers where a session can start from the web app: `computers.rs`.
//!
//! Each request is one of the signed-in person, for their own space, and serves
//! only a session that this person started. The leader of the space runs it. What
//! waits for a terminal or a computer is in its memory only.
//!
//! The session has one run, for its model calls and their count. The code of the
//! runs is not here: [`Gateway`] and [`Helpers`] are what a session asks of it.
//!
//! `ether` makes one [`LocalSessions`] and gives it to the router of [`routes`].

mod calls;
mod computers;
mod orders;
mod sessions;
#[cfg(feature = "testing")]
pub mod testing;

pub use orders::Terminal;

use std::sync::Arc;
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::extract::{DefaultBodyLimit, Request, State};
use axum::http::header;
use axum::response::Response;
use ether_api::local::{LocalModel, MAX_LABEL};
use ether_api::tools::Tool;
use ether_core::Core;
use ether_core::spaces::Res;
use ether_data::parts::Counted;
use ether_data::types::{ActsAs, Backend, GatewayCall, Person, Run};
use ether_data::util::key_id;
use ether_http::{Fail, Gate, HasGate, Rule, Runs, bad, forbidden};
use futures_util::future::BoxFuture;
use serde_json::Value;
use tokio::sync::mpsc;
use utoipa_axum::router::OpenApiRouter;

/// The capability of a node that serves local sessions. A leader of an
/// earlier version does not get these requests.
pub const CAP_LOCAL: &str = "local/1";

/// The capability of a node with the routes of the computers.
pub const CAP_COMPUTERS: &str = "computers/1";

/// Where the requests run.
pub const FORWARD: &[Rule] = &[
    Rule {
        paths: &["/s/*/local/**"],
        runs: Runs::Leader {
            cap: Some(CAP_LOCAL),
        },
    },
    Rule {
        paths: &["/s/*/computers/**"],
        runs: Runs::Leader {
            cap: Some(CAP_COMPUTERS),
        },
    },
];

/// The longest text of one message. A longer one is cut.
pub const MAX_TEXT: usize = 200_000;
/// The largest request with messages.
const MAX_BODY: usize = 8 << 20;
/// How often an answer that waits for the model sends something. The
/// request can pass a node that waits [`ether_core::spaces::FORWARD_LIMIT`] for
/// its start.
const BEAT: Duration = Duration::from_secs(4);
/// A terminal that took nothing for this long is not connected.
const AWAY: Duration = Duration::from_secs(15);

/// The state of the routes.
pub struct LocalSessions {
    core: Arc<Core>,
    gate: Arc<Gate>,
    gateway: Arc<dyn Gateway>,
    helpers: Arc<dyn Helpers>,
    tools: Tools,
    limits: Limits,
    one: sessions::OneAtATime,
    boxes: orders::Boxes,
    tokens: calls::Tokens,
    computers: computers::Computers,
}

type S = State<Arc<LocalSessions>>;

/// The Ether tools of each session.
pub struct Tools {
    pub list: Vec<Tool>,
    /// What the instructions of the agent say about them.
    pub rules: String,
}

impl Tools {
    /// The subagent tools for a terminal from before they were named so. It
    /// sends a call of a name that it does not know without the ID that the
    /// call needs.
    fn with_old_names(mut self) -> Tools {
        let old = |s: &str| s.replace("ether_subagent_", "ether_helper_");
        for t in &mut self.list {
            t.name = old(&t.name);
            t.description = old(&t.description);
        }
        self.rules = old(&self.rules);
        self
    }
}

/// The limits of the calls of a session.
#[derive(Clone, Copy)]
pub struct Limits {
    /// The most calls on one connection of a terminal: a session can go on for
    /// weeks.
    pub calls: u64,
    /// The largest request, in bytes.
    pub request_bytes: u64,
}

impl LocalSessions {
    /// `gate` is the one of the node.
    pub fn new(
        core: Arc<Core>,
        gate: Arc<Gate>,
        gateway: Arc<dyn Gateway>,
        helpers: Arc<dyn Helpers>,
        tools: Tools,
        limits: Limits,
    ) -> Arc<LocalSessions> {
        Arc::new(LocalSessions {
            core,
            gate,
            gateway,
            helpers,
            tools,
            limits,
            one: Default::default(),
            boxes: Default::default(),
            tokens: Default::default(),
            computers: Default::default(),
        })
    }
}

impl HasGate for LocalSessions {
    fn gate(&self) -> &Gate {
        &self.gate
    }
}

/// The routes, with their part of the API document.
pub fn routes() -> OpenApiRouter<Arc<LocalSessions>> {
    let calls = sessions::routes()
        .merge(orders::routes())
        .merge(calls::routes())
        .layer(DefaultBodyLimit::max(MAX_BODY));
    calls.merge(computers::routes())
}

/// The model gateway of the runs. A session calls its model with a token of its
/// own, which never leaves this process.
///
/// Each implementation keeps these promises. `testing::gateway_contract` checks
/// them, for the fake and for the one of `ether`.
pub trait Gateway: Send + Sync {
    /// How an agent that acts as `acts_as` calls `model` of `backend`, or why it
    /// cannot. A personal model serves only its own person.
    fn model(&self, backend: &Backend, acts_as: &ActsAs, model: &str)
    -> Result<LocalModel, String>;

    /// Opens a token for calls. It does not wait. The error is for the person.
    fn open(&self, calls: Calls<'_>) -> Result<(), String>;

    /// Makes one call. The path of `req` is the one of the model or the tool, as
    /// the agent gave it. A token that is not open gets 401, and one over its
    /// limit 429. The calls have numbers that go on from `Calls::earlier`, and
    /// each one is a [`GatewayCall`] in the space of the run. When `gone` ends,
    /// nobody waits for the answer any more: a call that waits for the model
    /// ends too.
    fn call<'a>(
        &'a self,
        token: &'a str,
        req: Request,
        gone: BoxFuture<'a, ()>,
    ) -> BoxFuture<'a, Response>;

    /// What the calls of a token used that `run` does not have in its books yet.
    /// `counted` is the one of `run` when there is nothing new.
    fn used(&self, token: &str, run: &Run) -> Used;

    /// Closes a token: its calls end at once. Waits until the record of each
    /// call is saved. A token that is not open is no error.
    fn close<'a>(&'a self, token: &'a str) -> BoxFuture<'a, ()>;
}

/// What the calls of a token are for.
pub struct Calls<'a> {
    pub token: &'a str,
    /// Whose history the tools may search.
    pub person: &'a str,
    pub run: &'a Run,
    pub backend: &'a Backend,
    /// The key of the backend, if it has one.
    pub secret: Option<String>,
    /// The calls that the run made before, in their order.
    pub earlier: &'a [GatewayCall],
    /// The number of the last call that is permitted.
    pub most: u64,
}

/// What model calls used.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Used {
    pub tokens: u64,
    pub cents: i64,
    /// For the books of the run.
    pub counted: Counted,
}

/// The helpers of a session: agents in a sandbox, which are runs of their own.
///
/// Each implementation keeps these promises. `testing::helpers_contract` checks
/// them, for the fake and for the one of `ether`.
pub trait Helpers: Send + Sync {
    /// The subagent tools for a session that acts as `acts_as`. None: its person
    /// has subagents off, or the deployment permits none.
    fn offer<'a>(&'a self, acts_as: &'a ActsAs) -> BoxFuture<'a, Res<Option<Tools>>>;

    /// Waits until a subagent of `run` finished or asks. After `most` it says that
    /// they still work. `call` is the ID of the call, so that it can come again.
    fn wait<'a>(
        &'a self,
        run: &'a Run,
        call: &'a str,
        args: &'a Value,
        most: Duration,
    ) -> BoxFuture<'a, Result<String, Fail>>;

    /// Each other subagent tool. The same `call` again does nothing twice. A take
    /// gives an [`ether_api::helpers::LocalTake`] as JSON.
    fn call<'a>(
        &'a self,
        run: &'a Run,
        call: &'a str,
        tool: &'a str,
        args: &'a Value,
    ) -> BoxFuture<'a, Result<String, Fail>>;

    /// The person closed the session of `run`: its subagents that still work stop.
    /// A second time changes nothing.
    fn ended<'a>(&'a self, run: &'a Run) -> BoxFuture<'a, Res<()>>;
}

// ---- What the modules share ----

fn own_space(p: &Person, space: &str) -> Result<(), Fail> {
    match p.space == space {
        true => Ok(()),
        false => Err(forbidden("a local session is in the person's own space")),
    }
}

/// The ID of the thread of the session `key` of the person `p`.
fn thread_of(p: &str, key: &str) -> String {
    key_id("th", &["local", p, key])
}

fn label(s: &str) -> String {
    s.trim().chars().take(MAX_LABEL).collect()
}

/// An answer that comes in parts. A proxy in front of Ether sends the parts
/// of an event stream at once, and keeps those of another type back.
fn stream(rx: mpsc::Receiver<Result<Bytes, std::io::Error>>) -> Result<Response, Fail> {
    Response::builder()
        .header(header::CONTENT_TYPE, "text/event-stream")
        .header(header::CACHE_CONTROL, "no-store")
        .body(Body::from_stream(
            tokio_stream::wrappers::ReceiverStream::new(rx),
        ))
        .map_err(|e| bad(e.to_string()))
}
