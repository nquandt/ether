//! The inference gateway. A sandbox calls the node at
//! `/gw/<run token>/...` with the front shape of its backend (Anthropic
//! messages or OpenAI chat). The node adds the real credential and forwards
//! the call, so no credential is in the sandbox.
//!
//! It has no listener: `ether` gives it the calls of the sandbox listener
//! (`ether::gateway`), of a runner connection and of a session on a person's
//! computer.
//!
//! What a run token may do (see "Gateway limits" in `docs/decisions.md`):
//!
//! - Only the model endpoints that Pi calls for the run's backend kind
//!   (`allowed_paths`); any other path, an encoded or a dot path, or a
//!   query that is not Pi's own is refused with 403 and never sent upstream.
//! - At most `max_calls` calls per run (429 after it) and requests of at most
//!   `max_request_bytes` (413), of [`ether_data::parts::GatewayLimits`].
//! - A run with a runner in its sandbox: only over that runner's connection
//!   ([`ether_run_tokens::bind_conn`], `/runner` in `ether-runner-link`); a plain `/gw`
//!   call with the token is refused.
//! - Each call of a run leaves an audit record ([`GatewayCall`]): the path,
//!   the request size, the status and the time, never a header or a body.

mod echo;
#[cfg(any(test, feature = "testing"))]
pub mod testing;
mod throttle;

use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use axum::body::{Body, Bytes};
use axum::extract::Request;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use futures_util::future::BoxFuture;
use serde_json::Value;

use crate::throttle::{Limited, Refusal, Throttle};
use ether_core::facts::Core;
use ether_data::types::{ActsAs, Backend, BackendKind, GatewayCall};
use ether_model_hosts::ModelHosts;
use ether_run_tokens::{Admitted, Caller, Record, Route, Waiting, Why, admit};

/// The Ether tools of a run (`ether/<tool>`), which another part of the node
/// has.
///
/// An implementation promises:
/// - The call acts for `run` alone, its space and its ID, whatever the input
///   says. The gateway takes it from the run token. With no run: 404.
/// - A tool that is not there and a tool that the run may not use get the
///   same answer, 404.
/// - An input that is not JSON is refused with a 4xx, and nothing is done.
///   An empty one is `{}`.
/// - 200 and the text of the tool, or its refusal as text.
///
/// `testing::run_tools_contract` checks the promises.
pub trait RunTools: Send + Sync {
    /// One call of the tool `name`.
    fn serve<'a>(
        &'a self,
        run: Option<&'a (String, String)>,
        name: &'a str,
        input: &'a [u8],
    ) -> BoxFuture<'a, Response>;
}

/// The model gateway of a node.
pub struct ModelGateway {
    core: Arc<Core>,
    hosts: Arc<ModelHosts>,
    /// The model services that limit their calls now.
    throttle: Throttle,
    tools: Arc<dyn RunTools>,
}

impl ModelGateway {
    pub fn new(
        core: Arc<Core>,
        hosts: Arc<ModelHosts>,
        tools: Arc<dyn RunTools>,
    ) -> Arc<ModelGateway> {
        Arc::new(ModelGateway {
            core,
            hosts,
            throttle: Default::default(),
            tools,
        })
    }

    /// One gateway call, from the listener or from a runner connection: `req`
    /// is a POST to `/gw/<run token>/<rest>`. The token check, the path
    /// allowlist, the limits and the audit are the same for both. `gone` ends
    /// when nobody waits for the answer any more: a call that waits for a rate
    /// limit must not go out then, since the runner sends it again.
    pub async fn serve(
        &self,
        caller: Caller,
        req: Request,
        gone: impl Future<Output = ()>,
    ) -> Response {
        let started = Instant::now();
        // The raw path, not decoded: an encoded path is refused, never decoded
        // into another endpoint.
        let raw = req.uri().path().to_string();
        let query = req.uri().query().map(String::from);
        let Some((token, rest)) = raw.strip_prefix("/gw/").and_then(|r| r.split_once('/')) else {
            return StatusCode::NOT_FOUND.into_response();
        };
        let a = match admit(token, caller) {
            Ok(a) => a,
            Err(r) => return r,
        };
        let mut request_bytes = 0u64;
        let mut waited = Duration::ZERO;
        let mut asked = None;
        let resp = call(
            self,
            &a,
            rest,
            query.as_deref(),
            req,
            &mut request_bytes,
            &mut waited,
            &mut asked,
            gone,
        )
        .await;
        let record = a.audit.as_ref().map(|(tx, run)| {
            let now = ether_data::util::now_ms();
            let rec = GatewayCall {
                id: format!("{run}-gw-{:06}", a.seq),
                run: run.clone(),
                seq: a.seq,
                kind: a.route.kind,
                path: rest.chars().take(200).collect(),
                request_bytes,
                status: resp.status().as_u16(),
                ms: started.elapsed().as_millis() as u64,
                waited_ms: waited.as_millis() as u64,
                model: asked.clone().filter(|m| !m.is_empty()),
                input_tokens: None,
                output_tokens: None,
                cache_read_tokens: None,
                cache_write_tokens: None,
                cost_micros: None,
                created: now,
            };
            let _ = tx.send(Record::Gw(rec.clone()));
            let tx = tx.downgrade();
            // The same record again, now with its usage.
            let keep: ether_usage::Keep = Box::new(move |rec| {
                if let Some(tx) = tx.upgrade() {
                    let _ = tx.send(Record::Gw(rec));
                }
            });
            (rec, keep)
        });
        match asked {
            Some(model) if resp.status().is_success() => {
                ether_usage::counted(resp, &model, &a.meter, a.live.clone(), record)
            }
            _ => resp,
        }
    }
}

/// Adds the time until its drop, also when the caller goes away.
struct Timed<'a>(tokio::time::Instant, &'a mut Duration);

impl<'a> Timed<'a> {
    fn new(total: &'a mut Duration) -> Self {
        Timed(tokio::time::Instant::now(), total)
    }
}

impl Drop for Timed<'_> {
    fn drop(&mut self) {
        *self.1 += self.0.elapsed();
    }
}

/// How long a model service may send nothing, before its answer or in it.
/// Pi's own limit for this is off, since the gateway holds calls longer.
pub const SILENCE: Duration = Duration::from_secs(300);

/// The prices of the models of `b`, for the count of a run.
pub fn prices(b: &Backend) -> ether_usage::Prices {
    let (kind, provider, catalog) = (b.kind, b.provider.clone(), b.catalog.clone());
    Box::new(move |model| {
        let name = catalog.get(model).map_or(model, String::as_str);
        let provider = provider.as_deref();
        ether_model_hosts::pi_models::entry(kind, provider, "", model, name)["cost"].take()
    })
}

/// The model endpoints, after the run token, that Pi calls for a backend:
/// the `api` values that [`shape`] and [`ether_model_hosts::copilot::api_of`] give.
/// `anthropic-messages` is `v1/messages` (with the query `beta=true`),
/// `openai-completions` is `chat/completions`, `openai-responses` is
/// `responses`. Pi counts tokens itself and reads no model list.
fn allowed_paths(kind: BackendKind, provider: Option<&str>) -> &'static [&'static str] {
    const MESSAGES: &[&str] = &["v1/messages"];
    const CHAT: &[&str] = &["chat/completions"];
    const RESPONSES: &[&str] = &[ether_model_hosts::azure::RESPONSES];
    const COPILOT: &[&str] = &["chat/completions", "responses", "v1/messages"];
    match kind {
        BackendKind::Anthropic => MESSAGES,
        BackendKind::Openai | BackendKind::OpenaiCompatible | BackendKind::Echo => CHAT,
        BackendKind::AzureOpenai => RESPONSES,
        BackendKind::GithubCopilot => COPILOT,
        BackendKind::PiLogin => match provider.unwrap_or_default() {
            "anthropic" => MESSAGES,
            _ => CHAT,
        },
    }
}

/// What a path after the run token is.
#[derive(Debug, PartialEq, Eq)]
enum Target<'a> {
    /// A model endpoint, from [`allowed_paths`].
    Model(&'static str),
    /// An Ether tool (`ether/<op>`).
    Tool(&'a str),
}

/// Checks the raw path after the run token (as sent, not decoded) and its
/// query. Refused: any percent encoding, a backslash, an empty, `.` or `..`
/// segment (`//`, a leading or trailing `/`), a path that is not an allowed
/// endpoint of the backend, and any query but `beta=true` on `v1/messages`
/// (the Anthropic SDK's beta messages). The query is not sent upstream.
fn check_path<'a>(
    kind: BackendKind,
    provider: Option<&str>,
    rest: &'a str,
    query: Option<&str>,
) -> Result<Target<'a>, String> {
    let shown: String = rest.chars().take(80).collect();
    if rest.contains('%') || rest.contains('\\') || rest.chars().any(|c| c.is_control()) {
        return Err(format!(
            "the model gateway does not take encoded paths ({shown})"
        ));
    }
    if rest
        .split('/')
        .any(|s| s.is_empty() || s == "." || s == "..")
    {
        return Err(format!(
            "the model gateway does not take this path ({shown}): empty, `.` or `..` parts"
        ));
    }
    if let Some(op) = rest.strip_prefix("ether/") {
        if query.is_some_and(|q| !q.is_empty()) {
            return Err("the Ether tools take no query".into());
        }
        return Ok(Target::Tool(op));
    }
    let allowed = allowed_paths(kind, provider);
    let Some(path) = allowed.iter().find(|p| **p == rest) else {
        return Err(format!(
            "the model gateway does not forward {shown}: a run may call only {}",
            allowed.join(", ")
        ));
    };
    match query.filter(|q| !q.is_empty()) {
        None => {}
        Some("beta=true") if *path == "v1/messages" => {}
        Some(_) => {
            return Err(format!(
                "the model gateway does not forward this query on {path}"
            ));
        }
    }
    Ok(Target::Model(path))
}

/// The Pi `api` value and the upstream base of a backend.
fn shape(
    kind: BackendKind,
    base_url: Option<&str>,
    provider: Option<&str>,
) -> (&'static str, String) {
    match kind {
        BackendKind::Anthropic => ("anthropic-messages", "https://api.anthropic.com".into()),
        BackendKind::Openai => ("openai-completions", "https://api.openai.com/v1".into()),
        BackendKind::OpenaiCompatible => (
            "openai-completions",
            base_url.unwrap_or_default().trim_end_matches('/').into(),
        ),
        BackendKind::AzureOpenai => ("openai-responses", base_url.unwrap_or_default().into()),
        BackendKind::Echo => ("openai-completions", String::new()),
        // The API base comes from the Copilot token at each call.
        BackendKind::GithubCopilot => ("openai-completions", String::new()),
        BackendKind::PiLogin => match provider.unwrap_or_default() {
            "anthropic" => ("anthropic-messages", "https://api.anthropic.com".into()),
            "github-copilot" => (
                "openai-completions",
                "https://api.individual.githubcopilot.com".into(),
            ),
            _ => ("openai-completions", base_url.unwrap_or_default().into()),
        },
    }
}

/// The Pi `api` value and the route of a run's backend. A personal login
/// serves only runs that act as its own person.
pub fn route_for(
    backend: &Backend,
    acts_as: &ActsAs,
    model: &str,
    secret: Option<String>,
) -> Result<(&'static str, Route), String> {
    if backend.is_personal() {
        let own = matches!(acts_as, ActsAs::Owner { person } if backend.person.as_deref() == Some(person.as_str()));
        if !own {
            return Err(format!(
                "{} is a personal model: it serves only its own person's runs",
                backend.name
            ));
        }
    }
    let (mut api, upstream) = shape(
        backend.kind,
        backend.base_url.as_deref(),
        backend.provider.as_deref(),
    );
    if backend.kind == BackendKind::AzureOpenai {
        let mode = backend
            .azure
            .ok_or_else(|| format!("{} does not say how it connects to Azure", backend.name))?;
        ether_model_hosts::azure::endpoint(mode, &upstream)?;
    }
    let mut secret = secret;
    if backend.kind == BackendKind::GithubCopilot {
        api = ether_model_hosts::copilot::api_of(model);
        secret = None;
    }
    Ok((
        api,
        Route {
            kind: backend.kind,
            upstream,
            secret,
            provider: backend.provider.clone(),
            backend: backend.id.clone(),
            person: backend.person.clone(),
            azure: backend.azure.map(|m| (m, backend.models.clone())),
            recall: None,
        },
    ))
}

/// `user` when the last message is the person's, else `agent` (a follow-up
/// after tool results). Copilot counts premium requests by it.
fn initiator(body: &Value) -> &'static str {
    let items = body["messages"].as_array().or(body["input"].as_array());
    let Some(last) = items.and_then(|a| a.last()) else {
        return "user";
    };
    let tool_part = last["content"].as_array().is_some_and(|parts| {
        parts
            .iter()
            .any(|p| p["type"] == "tool_result" || p["type"] == "function_call_output")
    });
    if last["role"] == "user" && !tool_part {
        "user"
    } else {
        "agent"
    }
}

/// Takes thinking blocks out of a Messages request: the ones in `refused`,
/// and with `all` every one, which then go into `refused`. None if the
/// request has none of them.
///
/// Newer Claude models bind a thinking block to all that came before it:
/// the system prompt, the tools and the messages. A thread that goes on
/// after an update of Ether, or after a change of its agent, can have other
/// tools or instructions than its earlier turns, and the service refuses the
/// whole request. Without the blocks the conversation goes on; the text and
/// the tool calls stay. The run leaves out the same blocks in each later
/// request, so that the blocks which came after them stay valid and the
/// prompt cache keeps working.
fn old_thinking(body: &[u8], refused: &mut HashSet<u64>, all: bool) -> Option<Vec<u8>> {
    use std::hash::{DefaultHasher, Hash, Hasher};
    if !all && refused.is_empty() {
        return None;
    }
    let mut v: Value = serde_json::from_slice(body).ok()?;
    let mut found = false;
    let messages = v["messages"].as_array_mut()?;
    messages.retain_mut(|m| {
        let Some(parts) = m["content"].as_array_mut() else {
            return true;
        };
        let before = parts.len();
        parts.retain(|p| {
            let mark = match p["type"].as_str() {
                Some("thinking") => &p["signature"],
                Some("redacted_thinking") => &p["data"],
                _ => return true,
            };
            let mut h = DefaultHasher::new();
            mark.as_str().unwrap_or_default().hash(&mut h);
            let h = h.finish();
            if all {
                refused.insert(h);
            }
            !refused.contains(&h)
        });
        found |= parts.len() < before;
        // A turn of only thinking: the service takes no empty turn.
        parts.len() == before || !parts.is_empty()
    });
    found.then(|| v.to_string().into_bytes())
}

/// The service's answer for a thinking block of another conversation.
fn refuses_thinking(answer: &[u8]) -> bool {
    let t = String::from_utf8_lossy(answer);
    t.contains("Invalid `signature` in `thinking` block")
        || t.contains("Invalid `data` in `redacted_thinking` block")
}

/// Whether a request has an image, for the Copilot vision header.
fn has_image(body: &Value) -> bool {
    let items = body["messages"].as_array().or(body["input"].as_array());
    items.into_iter().flatten().any(|m| {
        m["content"].as_array().is_some_and(|parts| {
            parts.iter().any(|p| {
                matches!(
                    p["type"].as_str(),
                    Some("image" | "image_url" | "input_image")
                )
            })
        })
    })
}

#[allow(clippy::too_many_arguments)]
async fn call(
    gw: &ModelGateway,
    a: &Admitted,
    rest: &str,
    query: Option<&str>,
    req: Request,
    request_bytes: &mut u64,
    waited: &mut Duration,
    asked: &mut Option<String>,
    gone: impl Future<Output = ()>,
) -> Response {
    let route = &a.route;
    let target = match check_path(route.kind, route.provider.as_deref(), rest, query) {
        Ok(t) => t,
        Err(e) => return (StatusCode::FORBIDDEN, e).into_response(),
    };
    let max = a.limits.max_request_bytes;
    let too_big = || {
        (
            StatusCode::PAYLOAD_TOO_LARGE,
            format!(
                "the request is larger than the Ether gateway takes ({max} bytes, `gateway_limits.max_request_bytes` in Ether's config)"
            ),
        )
            .into_response()
    };
    let declared = req
        .headers()
        .get("content-length")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok());
    if let Some(n) = declared {
        *request_bytes = n;
        if n > max {
            return too_big();
        }
    }
    let headers = req.headers().clone();
    let body = match axum::body::to_bytes(req.into_body(), max as usize).await {
        Ok(b) => b,
        Err(_) => return too_big(),
    };
    *request_bytes = body.len() as u64;
    let rest = match target {
        Target::Tool(op @ ("recall" | "thread")) => {
            return ether_tool(&gw.core, route, op, &body).await;
        }
        Target::Tool(name) => return gw.tools.serve(a.run.as_ref(), name, &body).await,
        Target::Model(p) => p,
    };
    let name = asked.insert(ether_usage::model_of(&body)).clone();
    let body = ether_usage::asked(route.kind, rest, body);
    // Nobody waits for the answer once the run is over. The end of the run
    // waits for this call (its audit record), so the call must not wait for
    // the model.
    let mut live = a.live.clone();
    tokio::select! {
        r = model(gw, a, rest, &name, headers, body, waited) => r,
        _ = gone => (StatusCode::SERVICE_UNAVAILABLE, "the runner is gone").into_response(),
        _ = live.changed() => (StatusCode::SERVICE_UNAVAILABLE, "the run ended").into_response(),
    }
}

/// One call of a model endpoint: the service's answer, as it comes. While
/// the service is over its limit, the call waits and goes again (see
/// [`crate::throttle`]); `waited` counts that time.
async fn model(
    gw: &ModelGateway,
    a: &Admitted,
    rest: &str,
    name: &str,
    headers: HeaderMap,
    body: Bytes,
    waited: &mut Duration,
) -> Response {
    if a.route.kind == BackendKind::Echo {
        return echo::echo(&body);
    }
    let key = format!("{} {name}", a.route.backend);
    let most = Duration::from_secs(a.limits.max_wait_secs);
    let mut last: Option<Limited> = None;
    loop {
        let pass = if most.is_zero() {
            gw.throttle.free(&key)
        } else {
            let why = gw.throttle.waits(&key);
            let _shows = why.map(|w| Waiting::new(&a.wait, w));
            let left = most.saturating_sub(*waited);
            let _time = Timed::new(waited);
            match tokio::time::timeout(left, gw.throttle.enter(&key)).await {
                Ok(pass) => pass,
                Err(_) => {
                    drop(_time);
                    let why = last.as_ref().map(|l| l.why).or(why);
                    return give_up(a, name, *waited, why.unwrap_or(Why::Rate), last);
                }
            }
        };
        let ear = ether_core::refusals::Ear::new(&gw.core.refusals, &a.route.backend);
        let mut resp = match ask(gw, a, rest, &headers, body.clone()).await {
            Ok(r) => r,
            Err(r) => {
                // The gateway's own 401: GitHub takes the Copilot login no
                // more. (A Pi login that is missing is about this node.)
                if a.route.kind == BackendKind::GithubCopilot {
                    ear.status(r.status().as_u16());
                }
                return r;
            }
        };
        ear.status(resp.status().as_u16());
        let h = answer_headers(&resp);
        let status = resp.status();
        let streams = h
            .get("content-type")
            .is_some_and(|v| v.as_bytes().starts_with(b"text/event-stream"));
        let limited = if status.is_success() && streams {
            match throttle::start_of(&mut resp).await {
                Ok(held) => {
                    pass.taken();
                    a.wait.gave_up.store(false, Ordering::Relaxed);
                    return passed_on(held, resp);
                }
                Err(Refusal::Limited(l)) => l,
                Err(Refusal::Broken(e)) => return (StatusCode::BAD_GATEWAY, e).into_response(),
            }
        } else if matches!(status.as_u16(), 429 | 503 | 529) {
            let headers = resp.headers().clone();
            let answer = match resp.bytes().await {
                Ok(b) => b,
                Err(e) => return (StatusCode::BAD_GATEWAY, e.to_string()).into_response(),
            };
            let header = |k: &str| Some(headers.get(k)?.to_str().ok()?.to_string());
            match throttle::limited(status.as_u16(), header, &answer) {
                Some(l) => l,
                None => return (status, h, answer).into_response(),
            }
        } else {
            if status.is_success() {
                pass.taken();
                a.wait.gave_up.store(false, Ordering::Relaxed);
            }
            return passed_on(Vec::new(), resp);
        };
        if most.is_zero() {
            return give_up(a, name, *waited, limited.why, Some(limited));
        }
        let pause = pass.refused(limited.why, limited.after);
        let most = match limited.why {
            Why::Rate => most,
            Why::Busy => most.min(throttle::LONGEST_BUSY),
        };
        if *waited + limited.after.unwrap_or(pause) > most {
            return give_up(a, name, *waited, limited.why, Some(limited));
        }
        eprintln!(
            "gateway: the service of the model {name} takes no calls now ({:?}); the next one goes in {:.1} s",
            limited.why,
            pause.as_secs_f64()
        );
        last = Some(limited);
    }
}

/// The error of a call that may wait no longer.
fn give_up(
    a: &Admitted,
    name: &str,
    waited: Duration,
    why: Why,
    last: Option<Limited>,
) -> Response {
    a.wait.gave_up.store(true, Ordering::Relaxed);
    let (status, what) = match why {
        Why::Busy => (StatusCode::SERVICE_UNAVAILABLE, "has no capacity"),
        Why::Rate => (StatusCode::TOO_MANY_REQUESTS, "is over its rate limit"),
    };
    let mut e = format!("The model {name} {what}.");
    if waited >= Duration::from_secs(1) {
        e += &format!(" Ether waited {}.", span(waited));
    }
    if let Some(d) = last.as_ref().and_then(|l| l.after) {
        e += &format!(" The service says to wait {} more.", span(d));
    }
    e += " Retry later, or give the model more quota.";
    if let Some(l) = last.filter(|l| !l.says.is_empty()) {
        e += &format!(" The service said: {}", l.says);
    }
    eprintln!("gateway: {e}");
    (status, e).into_response()
}

/// A time in words, rounded up.
fn span(d: Duration) -> String {
    let n = d.as_secs_f64().ceil() as u64;
    let (n, unit) = match n {
        0..120 => (n, "second"),
        120..7200 => (n.div_ceil(60), "minute"),
        _ => (n.div_ceil(3600), "hour"),
    };
    format!("{n} {unit}{}", if n == 1 { "" } else { "s" })
}

/// Sends one call to the model's service. An error is the gateway's own
/// answer.
async fn ask(
    gw: &ModelGateway,
    a: &Admitted,
    rest: &str,
    headers: &HeaderMap,
    body: Bytes,
) -> Result<reqwest::Response, Response> {
    let route = &a.route;
    if route.kind == BackendKind::AzureOpenai {
        let Some((mode, models)) = &route.azure else {
            return Err((StatusCode::BAD_GATEWAY, "no Azure connection").into_response());
        };
        if let Err(e) = ether_model_hosts::azure::allowed(models, &body) {
            return Err((StatusCode::FORBIDDEN, e).into_response());
        }
        // None of the sandbox's headers: the node sets all of them.
        let sent = gw.hosts.azure.send(*mode, &route.upstream, body).await;
        return sent.map_err(|e| {
            eprintln!("gateway: {e}");
            (StatusCode::BAD_GATEWAY, e).into_response()
        });
    }
    let mut upstream = route.upstream.clone();
    let mut copilot = None;
    if route.kind == BackendKind::GithubCopilot {
        let person = route.person.clone().unwrap_or_default();
        let github_token = match gw.core.secret(&route.backend).await {
            Ok(Some(t)) => t,
            Ok(None) => {
                return Err((
                    StatusCode::UNAUTHORIZED,
                    "the GitHub Copilot login is gone: sign in again in Settings, My models",
                )
                    .into_response());
            }
            Err(e) => {
                return Err((StatusCode::SERVICE_UNAVAILABLE, e.to_string()).into_response());
            }
        };
        match gw.hosts.copilot.token(&person, &github_token).await {
            Ok(t) => {
                upstream = t.api.clone();
                copilot = Some(t.token);
            }
            Err(e) => return Err((StatusCode::UNAUTHORIZED, e).into_response()),
        }
    }
    let url = format!("{upstream}/{rest}");
    let client = reqwest::Client::builder()
        .read_timeout(SILENCE)
        .build()
        .expect("the HTTP client builds");
    let messages = rest == "v1/messages";
    let body = messages
        .then(|| old_thinking(&body, &mut a.refused.lock().expect("lock"), false))
        .flatten()
        .map(Bytes::from)
        .unwrap_or(body);
    let mut out = client.post(&url).body(body.clone());
    for (k, v) in headers.iter() {
        let name = k.as_str();
        if matches!(
            name,
            "content-type" | "accept" | "anthropic-version" | "anthropic-beta"
        ) || name.starts_with("openai-")
        {
            out = out.header(k, v);
        }
    }
    out = match (route.kind, route.secret.as_deref()) {
        (BackendKind::Anthropic, Some(k)) => out.header("x-api-key", k),
        (BackendKind::Openai | BackendKind::OpenaiCompatible, Some(k)) => out.bearer_auth(k),
        (BackendKind::GithubCopilot, _) => {
            let v: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
            let mut o = ether_model_hosts::copilot::with_copilot_headers(out)
                .bearer_auth(copilot.unwrap_or_default())
                .header("Openai-Intent", "conversation-edits")
                .header("X-Initiator", initiator(&v));
            if has_image(&v) {
                o = o.header("Copilot-Vision-Request", "true");
            }
            o
        }
        (BackendKind::PiLogin, _) => {
            let provider = route.provider.clone().unwrap_or_default();
            match ether_sandbox::harness::pi_token(&provider).await {
                Some(t) => {
                    let mut o = out.bearer_auth(t);
                    if provider == "anthropic" {
                        o = o.header("anthropic-beta", "oauth-2025-04-20");
                    }
                    if provider == "github-copilot" {
                        o = o
                            .header("copilot-integration-id", "vscode-chat")
                            .header("editor-version", "vscode/1.99.0");
                    }
                    o
                }
                None => {
                    return Err((
                        StatusCode::UNAUTHORIZED,
                        format!("the Pi login for {provider} is not ready: run `pi auth login {provider}` on this node"),
                    )
                        .into_response());
                }
            }
        }
        _ => out,
    };
    let again = if messages { out.try_clone() } else { None };
    let failed = |e: reqwest::Error| (StatusCode::BAD_GATEWAY, e.to_string()).into_response();
    let resp = out.send().await.map_err(failed)?;
    if resp.status() == StatusCode::BAD_REQUEST
        && let Some(again) = again
    {
        let h = answer_headers(&resp);
        let answer = resp.bytes().await.map_err(failed)?;
        let without = refuses_thinking(&answer)
            .then(|| old_thinking(&body, &mut a.refused.lock().expect("lock"), true))
            .flatten();
        let Some(without) = without else {
            return Err((StatusCode::BAD_REQUEST, h, answer).into_response());
        };
        eprintln!(
            "gateway: the conversation's tools or instructions changed; the run goes on without its earlier thinking"
        );
        return again.body(without).send().await.map_err(failed);
    }
    Ok(resp)
}

fn answer_headers(resp: &reqwest::Response) -> HeaderMap {
    let mut h = HeaderMap::new();
    if let Some(ct) = resp.headers().get("content-type") {
        h.insert("content-type", ct.clone());
    }
    h
}

/// The service's answer, as it comes; `held` is what was read of it.
fn passed_on(held: Vec<Bytes>, resp: reqwest::Response) -> Response {
    let status = StatusCode::from_u16(resp.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
    let h = answer_headers(&resp);
    let held = futures_util::stream::iter(held.into_iter().map(Ok));
    let all = futures_util::StreamExt::chain(held, resp.bytes_stream());
    (status, h, Body::from_stream(all)).into_response()
}

/// The Assistant's recall tools of the stdio path (`sandbox/recall.ts`), and
/// of a runner that started before the tool registry: a search of the
/// person's history, and the text of one thread. They answer only for the
/// person of the run, and only for what that person can read now.
async fn ether_tool(app: &Core, route: &Route, op: &str, body: &[u8]) -> Response {
    let Some(person) = &route.recall else {
        return (
            StatusCode::FORBIDDEN,
            "recall is only for the Assistant, in the person's own space",
        )
            .into_response();
    };
    let person = match app
        .spaces
        .get::<ether_data::types::Person>(ether_data::model::DEPLOYMENT, person)
        .await
    {
        Ok(Some(p)) => p,
        Ok(None) => return (StatusCode::FORBIDDEN, "the person is gone").into_response(),
        Err(e) => return (StatusCode::SERVICE_UNAVAILABLE, e.to_string()).into_response(),
    };
    let args: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
    let text = |k: &str| {
        args[k]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from)
    };
    let out = match op {
        "recall" => {
            let filter = (|| -> Result<ether_recall::Filter, String> {
                Ok(ether_recall::Filter {
                    q: text("q"),
                    tags: args["tag"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect(),
                    from: text("from")
                        .map(|v| ether_recall::parse_time(&v, false))
                        .transpose()?,
                    to: text("to")
                        .map(|v| ether_recall::parse_time(&v, true))
                        .transpose()?,
                    // The tool's parameter is `project` on the runner path
                    // (the stdio path's recall.ts sends it as `space`).
                    space: text("space").or_else(|| text("project")),
                    kinds: ether_recall::parse_kinds(&text("kind").unwrap_or_default())?,
                    limit: args["limit"].as_u64().map(|n| n as usize),
                })
            })();
            match filter {
                Ok(f) => ether_recall::search(app, &person, &f)
                    .await
                    .map(|r| ether_recall::as_text(&r))
                    .map_err(|e| e.to_string()),
                Err(e) => Err(e),
            }
        }
        "thread" => {
            ether_recall::read_thread(
                app,
                &person,
                &text("space").unwrap_or_default(),
                &text("thread").unwrap_or_default(),
            )
            .await
        }
        _ => return (StatusCode::NOT_FOUND, "no such tool").into_response(),
    };
    match out {
        Ok(t) => (StatusCode::OK, t).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, e).into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_backend_kind_may_call_only_its_model_endpoints() {
        use BackendKind::*;
        fn ok<'a>(
            k: BackendKind,
            p: Option<&str>,
            path: &'a str,
            q: Option<&str>,
        ) -> Result<Target<'a>, String> {
            check_path(k, p, path, q)
        }
        assert_eq!(
            ok(Anthropic, None, "v1/messages", Some("beta=true")),
            Ok(Target::Model("v1/messages"))
        );
        assert_eq!(
            ok(Anthropic, None, "v1/messages", None),
            Ok(Target::Model("v1/messages"))
        );
        for k in [Openai, OpenaiCompatible, Echo] {
            assert_eq!(
                ok(k, None, "chat/completions", None),
                Ok(Target::Model("chat/completions"))
            );
            assert!(ok(k, None, "v1/messages", None).is_err());
            assert!(ok(k, None, "responses", None).is_err());
        }
        for p in ["chat/completions", "responses", "v1/messages"] {
            assert_eq!(ok(GithubCopilot, None, p, None), Ok(Target::Model(p)));
        }
        assert!(ok(PiLogin, Some("anthropic"), "v1/messages", None).is_ok());
        assert!(ok(PiLogin, Some("anthropic"), "chat/completions", None).is_err());
        assert!(ok(PiLogin, Some("github-copilot"), "chat/completions", None).is_ok());
        assert!(ok(PiLogin, Some("github-copilot"), "v1/messages", None).is_err());

        // The provider's other endpoints: files, batches, fine-tunes, keys.
        for (k, p) in [
            (Openai, "files"),
            (Openai, "batches"),
            (Openai, "fine_tuning/jobs"),
            (Openai, "uploads"),
            (Openai, "models"),
            (Anthropic, "v1/messages/batches"),
            (Anthropic, "v1/messages/count_tokens"),
            (Anthropic, "v1/files"),
            (GithubCopilot, "models"),
            (Anthropic, "V1/messages"),
        ] {
            let e = ok(k, None, p, None).expect_err(p);
            assert!(e.contains("does not forward"), "{p}: {e}");
        }
        // Azure: only the Responses API.
        assert_eq!(
            ok(AzureOpenai, None, "responses", None),
            Ok(Target::Model("responses"))
        );
        for path in ["chat/completions", "responses/x", "openai/v1/responses"] {
            assert!(ok(AzureOpenai, None, path, None).is_err(), "{path}");
        }
        assert!(ok(AzureOpenai, None, "responses", Some("api-version=x")).is_err());
        // The Ether tools keep their own handling.
        assert_eq!(
            ok(Anthropic, None, "ether/recall", None),
            Ok(Target::Tool("recall"))
        );
        assert!(ok(Anthropic, None, "ether/recall", Some("x=1")).is_err());
    }

    #[test]
    fn encoded_dot_and_empty_paths_are_refused() {
        use BackendKind::*;
        for p in [
            "v1/../v1/messages",
            "v1/./messages",
            "../files",
            "v1//messages",
            "/v1/messages",
            "chat/completions/",
            "chat%2fcompletions",
            "chat%2Fcompletions",
            "%2e%2e/files",
            "v1/%6dessages",
            "chat\\completions",
            "ether/../files",
            "ether/%2e%2e/files",
            "",
        ] {
            for k in [Anthropic, Openai, GithubCopilot] {
                assert!(check_path(k, None, p, None).is_err(), "{p}");
            }
        }
        // A query that would change the endpoint.
        for q in ["beta=false", "api-version=1", "beta=true&x=1", "path=files"] {
            assert!(
                check_path(Anthropic, None, "v1/messages", Some(q)).is_err(),
                "{q}"
            );
        }
        assert!(check_path(Openai, None, "chat/completions", Some("beta=true")).is_err());
        assert!(check_path(Openai, None, "chat/completions", Some("")).is_ok());
    }
}
