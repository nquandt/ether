//! The calls of a session's model, and of its tools.
//!
//! - A model call goes to the [`Gateway`](crate::Gateway) on the leader of the
//!   space, with a token that never leaves this process.
//! - A call of a subagent tool is answered here. A subagent is its own run in a
//!   sandbox, with nothing of the computer. It works until it is done or the
//!   person closes the session.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::body::{Body, Bytes};
use axum::extract::{Path, Request, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::Response;
use futures_util::StreamExt;
use serde_json::{Value, json};
use tokio::sync::mpsc;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use ether_api::local::{BACKEND, CALL, CallHead, MODEL};
use ether_data::model::DEPLOYMENT;
use ether_data::types::{Backend, GatewayCall, LocalSession, Person, Run, Thread};
use ether_data::util::{now_ms, random_hex};
use ether_http::{Fail, Me, bad, not_found};

use crate::sessions::{actor, is_team, mine};
use crate::{BEAT, Calls, LocalSessions, MAX_BODY, S, label, stream};

/// How long a wait for subagents stays open, before the agent hears that they
/// still work.
const WAIT: Duration = Duration::from_secs(120);
/// A model token that nobody used for this long goes: its terminal stopped
/// without a word.
pub const IDLE: Duration = Duration::from_secs(3600);

pub fn routes() -> OpenApiRouter<Arc<LocalSessions>> {
    OpenApiRouter::new().routes(routes!(call))
}

fn line(head: &CallHead) -> Bytes {
    let mut line = serde_json::to_vec(head).expect("a head is JSON");
    line.push(b'\n');
    line.into()
}

// ---- Model calls ----

pub struct Token {
    token: String,
    used: Instant,
}

/// The gateway token of each session that calls models on this node.
pub type Tokens = Mutex<HashMap<String, Token>>;

/// The backend and the model that a call names.
fn named_model(headers: &HeaderMap) -> Option<(String, String)> {
    let one = |h: &str| {
        let v = headers.get(h)?.to_str().ok()?;
        let v = percent_encoding::percent_decode_str(v).decode_utf8().ok()?;
        Some(v.into_owned())
    };
    one(BACKEND).zip(one(MODEL))
}

impl LocalSessions {
    /// Puts the model calls since the last time in the books of the run.
    pub async fn book(&self, space: &str, thread: &str, run: &str) -> Result<(), Fail> {
        let token = self
            .tokens
            .lock()
            .expect("lock")
            .get(thread)
            .map(|t| t.token.clone());
        let Some(token) = token else { return Ok(()) };
        let Some(r) = self.core.spaces.get::<Run>(space, run).await? else {
            return Ok(());
        };
        let b = self.gateway.used(&token, &r);
        if b.counted == r.counted {
            return Ok(());
        }
        let patch = json!({
            "tokens": r.tokens.saturating_add(b.tokens),
            "spent_cents": r.spent_cents.saturating_add(b.cents),
            "counted": b.counted,
            "updated": now_ms(),
        });
        self.core.spaces.patch::<Run>(space, run, patch).await?;
        Ok(())
    }

    pub async fn close_token(&self, thread: &str) {
        let gone = self.tokens.lock().expect("lock").remove(thread);
        if let Some(t) = gone {
            self.gateway.close(&t.token).await;
        }
    }

    async fn run_of(&self, space: &str, thread: &Thread) -> Result<Run, Fail> {
        let run = match &thread.run {
            Some(r) => self.core.spaces.get::<Run>(space, r).await?,
            None => None,
        };
        run.ok_or_else(|| not_found("run"))
    }

    /// The run gets the model that the person changed to, and the next token its
    /// route.
    async fn change_model(
        &self,
        p: &Person,
        space: &str,
        thread: &Thread,
        backend: String,
        model: String,
    ) -> Result<(), Fail> {
        let _one = self.one.of(&thread.id).lock().await;
        let run = self.run_of(space, thread).await?;
        if run.backend == backend && run.model == model {
            return Ok(());
        }
        let (_, be, model) = actor(&self.core, p, Some(backend), Some(model)).await?;
        // The calls until now, with the prices of their own model.
        self.book(space, &thread.id, &run.id).await?;
        let patch = json!({"backend": be.id, "model": model, "updated": now_ms()});
        self.core.spaces.patch::<Run>(space, &run.id, patch).await?;
        self.close_token(&thread.id).await;
        Ok(())
    }

    /// The gateway token of the session, a new one at its first call here.
    async fn token_of(&self, p: &Person, space: &str, thread: &Thread) -> Result<String, Fail> {
        let old: Vec<String> = {
            let t = self.tokens.lock().expect("lock");
            t.iter()
                .filter(|(id, t)| **id != thread.id && t.used.elapsed() > IDLE)
                .map(|(id, _)| id.clone())
                .collect()
        };
        for id in old {
            self.close_token(&id).await;
        }
        let run = self.run_of(space, thread).await?;
        // Again at each call: the person can lose the model at any time.
        let spaces = &self.core.spaces;
        let be = spaces.get::<Backend>(DEPLOYMENT, &run.backend).await?;
        let is_team = is_team(&self.core).await?;
        let Some(be) = be.filter(|b| b.serves_person(&p.id, is_team)) else {
            self.close_token(&thread.id).await;
            return Err(Fail::new(
                StatusCode::CONFLICT,
                "refused",
                "the model of this session is gone: start `ether chat` again",
            ));
        };
        if let Some(t) = self.tokens.lock().expect("lock").get_mut(&thread.id) {
            t.used = Instant::now();
            return Ok(t.token.clone());
        }
        let secret = self.core.secret(&be.id).await?;
        // A model that this run cannot use is the answer, also when the read
        // below fails: with that one, the terminal would only try again.
        self.gateway
            .model(&be, &run.acts_as, &run.model)
            .map_err(bad)?;
        let earlier = spaces.every::<GatewayCall>(space, Some(&run.id)).await?;
        let calls = earlier.last().map_or(0, |c| c.seq);
        let token = random_hex(24);
        // Two first calls at the same time get one token.
        let mut tokens = self.tokens.lock().expect("lock");
        if let Some(t) = tokens.get(&thread.id) {
            return Ok(t.token.clone());
        }
        let open = Calls {
            token: &token,
            person: &p.id,
            run: &run,
            backend: &be,
            secret,
            earlier: &earlier,
            most: self.limits.calls.saturating_add(calls),
        };
        self.gateway.open(open).map_err(bad)?;
        let kept = Token {
            token: token.clone(),
            used: Instant::now(),
        };
        tokens.insert(thread.id.clone(), kept);
        Ok(token)
    }
}

/// One call of the session's model, or of an Ether tool (`ether/<tool>`),
/// with the path that the gateway takes. The answer starts at once: empty
/// lines while the call waits, then a [`CallHead`] as one line, then the
/// body as it comes.
#[utoipa::path(post, path = "/s/{space}/local/{id}/call/{conn}/{*rest}", tag = "threads",
    params(("space" = String, Path), ("id" = String, Path), ("conn" = u64, Path), ("rest" = String, Path)),
    responses((status = 200, description = "The answer, after a line with its status")))]
async fn call(
    State(app): S,
    p: Me,
    Path((space, id, conn, rest)): Path<(String, String, u64, String)>,
    req: Request,
) -> Result<Response, Fail> {
    let (thread, local) = mine(&app.core, &p, &space, &id, conn).await?;
    if let Some(name) = rest.strip_prefix("ether/")
        && ether_api::helpers::is_tool(name)
    {
        return helper_call(app, thread, local, name.to_string(), req).await;
    }
    if let Some((backend, model)) = named_model(req.headers()) {
        app.change_model(&p, &space, &thread, backend, model)
            .await?;
    }
    let token = app.token_of(&p, &space, &thread).await?;
    // The path as it came: the gateway refuses an encoded one.
    let full = req.uri().path_and_query().map(|p| p.as_str().to_string());
    let rest = full
        .as_deref()
        .and_then(|u| u.split_once(&format!("/local/{id}/call/{conn}/")))
        .map(|(_, r)| r.to_string())
        .ok_or_else(|| not_found("path"))?;
    let (mut parts, body) = req.into_parts();
    let max = app.limits.request_bytes as usize;
    let body = axum::body::to_bytes(body, max)
        .await
        .map_err(|e| Fail::new(StatusCode::PAYLOAD_TOO_LARGE, "too_large", e.to_string()))?;
    parts.uri = format!("/{rest}")
        .parse()
        .map_err(|_| bad("not a path of the gateway"))?;
    parts.headers.remove(header::COOKIE);
    parts.headers.remove(BACKEND);
    parts.headers.remove(MODEL);
    let inner = Request::from_parts(parts, Body::from(body));
    let (tx, rx) = mpsc::channel::<Result<Bytes, std::io::Error>>(16);
    tokio::spawn(async move {
        let serve = app.gateway.call(&token, inner, Box::pin(tx.closed()));
        let answer = with_beat(serve, &tx).await;
        let (parts, body) = answer.into_parts();
        let h = |k: header::HeaderName| Some(parts.headers.get(k)?.to_str().ok()?.to_string());
        let head = CallHead {
            status: parts.status.as_u16(),
            content_type: h(header::CONTENT_TYPE),
            retry_after: h(header::RETRY_AFTER),
        };
        if tx.send(Ok(line(&head))).await.is_err() {
            return;
        }
        let mut body = body.into_data_stream();
        loop {
            let next = tokio::select! {
                n = body.next() => n,
                // The person stopped the agent: the model call ends too.
                _ = tx.closed() => return,
            };
            let Some(chunk) = next else { return };
            if tx.send(chunk.map_err(std::io::Error::other)).await.is_err() {
                return;
            }
        }
    });
    stream(rx)
}

/// One call of a subagent tool, answered as each other call. It changes nothing
/// on the computer: a take gives a [`ether_api::helpers::LocalTake`].
async fn helper_call(
    app: Arc<LocalSessions>,
    thread: Thread,
    local: LocalSession,
    name: String,
    req: Request,
) -> Result<Response, Fail> {
    let name = ether_api::helpers::canonical(&name)
        .expect("helper_call only receives a recognized subagent tool");
    let id = req.headers().get(CALL).and_then(|v| v.to_str().ok());
    let call = label(id.ok_or_else(|| bad("a call of a subagent tool has an ID"))?);
    let run = app.run_of(&thread.space, &thread).await?;
    // A late call must not start work for a session that ended.
    if !local.open
        && matches!(
            name,
            ether_api::helpers::START | ether_api::helpers::MESSAGE
        )
    {
        return Err(bad("this session is closed"));
    }
    let body = axum::body::to_bytes(req.into_body(), MAX_BODY)
        .await
        .map_err(|e| Fail::new(StatusCode::PAYLOAD_TOO_LARGE, "too_large", e.to_string()))?;
    let args: Value = serde_json::from_slice(&body).map_err(|e| bad(e.to_string()))?;
    let (tx, rx) = mpsc::channel::<Result<Bytes, std::io::Error>>(16);
    tokio::spawn(async move {
        let work = async {
            if name != ether_api::helpers::WAIT {
                return Some(app.helpers.call(&run, &call, name, &args).await);
            }
            let mut stopped = app.core.stopped.clone();
            tokio::select! {
                r = app.helpers.wait(&run, &call, &args, WAIT) => Some(r),
                // The person stopped the agent, or the terminal is away.
                _ = tx.closed() => None,
                // The terminal calls again, on the next leader.
                _ = stopped.wait_for(|s| *s) => None,
            }
        };
        let Some(answer) = with_beat(work, &tx).await else {
            return;
        };
        let (status, text) = match answer {
            Ok(text) => (StatusCode::OK, text),
            Err(e) => e.parts(),
        };
        let head = CallHead {
            status: status.as_u16(),
            content_type: None,
            retry_after: None,
        };
        for part in [line(&head), text.into()] {
            if tx.send(Ok(part)).await.is_err() {
                return;
            }
        }
    });
    stream(rx)
}

/// Waits for `f`, and sends an empty line at once and then every [`BEAT`].
async fn with_beat<T>(
    f: impl Future<Output = T>,
    tx: &mpsc::Sender<Result<Bytes, std::io::Error>>,
) -> T {
    tokio::pin!(f);
    let mut tick = tokio::time::interval(BEAT);
    loop {
        tokio::select! {
            r = &mut f => return r,
            _ = tick.tick() => {
                let _ = tx.try_send(Ok(Bytes::from_static(b"\n")));
            }
        }
    }
}
