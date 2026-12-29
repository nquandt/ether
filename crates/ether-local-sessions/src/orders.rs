//! From the web app to the terminal.
//!
//! What the person writes, answers or stops in the web app goes to the terminal
//! as an [`Order`], on a request that the terminal keeps open. The leader of the
//! space keeps the orders in memory only.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::{Extension, Json};
use axum_extra::extract::CookieJar;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::{Notify, mpsc};
use utoipa::{IntoParams, ToSchema};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use ether_api::local::{Numbered, Order, VOID};
use ether_data::types::LocalSession;
use ether_data::util::now_ms;
use ether_http::{Fail, ForwardedFor, Me, R, bad, session_id, session_over};

use crate::calls::IDLE;
use crate::sessions::{mine, session};
use crate::{AWAY, BEAT, LocalSessions, S, stream};

/// Why nobody writes in such a thread from the web app now.
pub const IN_THE_TERMINAL: &str =
    "this session runs in a terminal: write there, or resume it with `ether chat --resume`";

/// The same for a session that starts with the order: the start takes time.
const VOID_ASLEEP: Duration = Duration::from_secs(15 * 60);

pub fn routes() -> OpenApiRouter<Arc<LocalSessions>> {
    OpenApiRouter::new()
        .routes(routes!(orders))
        .routes(routes!(answer))
}

#[derive(Deserialize, ToSchema)]
pub struct LocalAnswer {
    pub question: String,
    /// One of the options.
    pub answer: String,
}

/// What a terminal that listens did not take yet.
pub struct Waiting {
    conn: u64,
    /// Each until the terminal names its number, or until it is void.
    orders: Vec<(Numbered, Instant)>,
    last: u64,
    /// When the terminal last took something, also an empty line.
    seen: Instant,
    news: Arc<Notify>,
}

/// By the thread.
pub type Boxes = Mutex<HashMap<String, Waiting>>;

/// A terminal that takes orders now.
pub struct Terminal<'a> {
    boxes: &'a Boxes,
    thread: String,
    conn: u64,
    void: Duration,
}

impl LocalSessions {
    /// The terminal of a thread, or why it takes nothing from the web app.
    pub fn terminal(&self, thread: &str, l: &LocalSession) -> Result<Terminal<'_>, Fail> {
        let no = |why: &str| Err(Fail::new(StatusCode::CONFLICT, "refused", why));
        if !l.open {
            return no(IN_THE_TERMINAL);
        }
        if !l.control {
            return no("this session takes nothing from the web app: write in the terminal");
        }
        let boxes = self.boxes.lock().expect("lock");
        match boxes.get(thread) {
            Some(b) if b.conn == l.conn && b.seen.elapsed() < AWAY => Ok(Terminal {
                boxes: &self.boxes,
                thread: thread.into(),
                conn: l.conn,
                void: if l.asleep { VOID_ASLEEP } else { VOID },
            }),
            _ => no("the terminal is not connected now: try again when it is, or write there"),
        }
    }
}

impl Terminal<'_> {
    pub fn send(&self, order: Order) {
        let mut boxes = self.boxes.lock().expect("lock");
        if let Some(b) = boxes.get_mut(&self.thread).filter(|b| b.conn == self.conn) {
            // The time, so that a new leader goes on above the old numbers.
            b.last = now_ms().max(b.last + 1);
            let n = b.last;
            b.orders
                .push((Numbered { n, order }, Instant::now() + self.void));
            b.news.notify_waiters();
        }
    }
}

#[derive(Deserialize, IntoParams)]
pub struct After {
    /// The number of the last order that the terminal has.
    #[serde(default)]
    pub after: u64,
}

/// What the person does in the web app, for the terminal: a line for each
/// order, and empty lines while there is none. It stays open.
#[utoipa::path(get, path = "/s/{space}/local/{id}/orders/{conn}", tag = "threads",
    params(("space" = String, Path), ("id" = String, Path), ("conn" = u64, Path), After),
    responses((status = 200, description = "One JSON object in a line for each order")))]
async fn orders(
    State(app): S,
    p: Me,
    jar: CookieJar,
    forwarded: Option<Extension<ForwardedFor>>,
    Path((space, id, conn)): Path<(String, String, u64)>,
    Query(q): Query<After>,
) -> Result<Response, Fail> {
    mine(&app.core, &p, &space, &id, conn).await?;
    let news = {
        let mut boxes = app.boxes.lock().expect("lock");
        boxes.retain(|t, b| *t == id || b.seen.elapsed() < IDLE);
        let b = boxes
            .entry(id.clone())
            .and_modify(|b| {
                if b.conn < conn {
                    b.conn = conn;
                    b.orders.clear();
                    b.news.notify_waiters();
                }
                b.seen = Instant::now();
            })
            .or_insert_with(|| Waiting {
                conn,
                orders: Vec::new(),
                last: 0,
                seen: Instant::now(),
                news: Arc::default(),
            });
        b.news.clone()
    };
    let asks = session_id(&jar, forwarded.as_deref());
    let (tx, rx) = mpsc::channel::<Result<Bytes, std::io::Error>>(1);
    tokio::spawn(async move {
        let over = session_over(&app.core, &asks, &p.id);
        tokio::pin!(over);
        let mut after = q.after;
        loop {
            let told = news.notified();
            tokio::pin!(told);
            // From here on no order is missed.
            told.as_mut().enable();
            let mut out = Vec::new();
            {
                let mut boxes = app.boxes.lock().expect("lock");
                let Some(b) = boxes.get_mut(&id).filter(|b| b.conn == conn) else {
                    return;
                };
                // An order that went out can be lost on its way: it stays
                // until a later request says that the terminal has it.
                b.orders
                    .retain(|(o, until)| o.n > q.after && Instant::now() < *until);
                let had = after;
                for (o, _) in b.orders.iter().filter(|(o, _)| o.n > had) {
                    after = o.n;
                    out.extend(serde_json::to_vec(o).expect("an order is JSON"));
                    out.push(b'\n');
                }
            }
            if out.is_empty() {
                out.push(b'\n');
            }
            if tx.send(Ok(out.into())).await.is_err() {
                return;
            }
            if let Some(b) = app.boxes.lock().expect("lock").get_mut(&id) {
                b.seen = Instant::now();
            }
            tokio::select! {
                _ = told => {}
                _ = tokio::time::sleep(BEAT) => {}
                _ = tx.closed() => return,
                // Signed out, or removed.
                _ = &mut over => return,
            }
        }
    });
    stream(rx)
}

/// Answers the question that the agent asks now. The first answer counts,
/// here or in the terminal.
#[utoipa::path(post, path = "/s/{space}/local/{id}/answer", tag = "threads",
    params(("space" = String, Path), ("id" = String, Path)), request_body = LocalAnswer,
    responses((status = 200, body = Value)))]
async fn answer(
    State(app): S,
    p: Me,
    Path((space, id)): Path<(String, String)>,
    Json(b): Json<LocalAnswer>,
) -> R<Value> {
    let (_, local) = session(&app.core, &p, &space, &id).await?;
    let asked = local.question.as_ref().filter(|q| q.id == b.question);
    let Some(q) = asked else {
        return Err(Fail::new(
            StatusCode::CONFLICT,
            "refused",
            "this question is closed",
        ));
    };
    if !q.options.contains(&b.answer) {
        return Err(bad("choose one of the options"));
    }
    app.terminal(&id, &local)?.send(Order::Answer {
        question: b.question,
        answer: b.answer,
    });
    Ok(Json(json!({})))
}
