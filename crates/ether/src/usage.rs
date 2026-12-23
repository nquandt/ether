//! What model calls use: tokens and cost, from the provider's own answer.
//!
//! The gateway reads the usage in each answer that it passes on (Anthropic
//! messages, OpenAI chat completions, OpenAI responses; streamed or whole)
//! and counts it for the run ([`Meter`]) and in the call's record. This
//! count is what budgets use. The sandbox reports usage too, but it runs the
//! agent's code: its report counts only for a call whose answer had none.
//!
//! The count of a run is a total, and the run keeps how much of it is in its
//! books ([`Counted`]). Only the difference is booked, so a call counts once
//! over retries, a resume and a change of node.

use std::collections::BTreeMap;
use std::pin::Pin;
use std::sync::{Arc, Mutex, OnceLock};
use std::task::{Context, Poll};

use axum::body::{Body, Bytes};
use axum::response::Response;
use futures_util::Stream;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::{mpsc, watch};

use crate::gateway::Record;
use crate::types::{Backend, BackendKind, GatewayCall};

/// The tokens of one call. No token is in two of the first four counts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Usage {
    /// New input: not from the provider's cache, not written to it.
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    /// The part of `cache_write` that stays for one hour (its price is
    /// higher).
    pub cache_write_1h: u64,
}

impl Usage {
    pub fn total(&self) -> u64 {
        self.input
            .saturating_add(self.output)
            .saturating_add(self.cache_read)
            .saturating_add(self.cache_write)
    }

    /// The cost in millionths of a dollar, with prices in dollars per
    /// million tokens (Pi's `cost` of a model): so tokens times price.
    pub fn micros(&self, cost: &Value) -> u64 {
        let input = self
            .input
            .saturating_add(self.cache_read)
            .saturating_add(self.cache_write);
        // A long request has other prices from some size on.
        let price = cost["tiers"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|t| t["inputTokensAbove"].as_u64().is_some_and(|n| input > n))
            .max_by_key(|t| t["inputTokensAbove"].as_u64())
            .unwrap_or(cost);
        let of = |k: &str, n: u64| price[k].as_f64().unwrap_or(0.0).max(0.0) * n as f64;
        let hour = self.cache_write_1h.min(self.cache_write);
        let sum = of("input", self.input)
            + of("output", self.output)
            + of("cacheRead", self.cache_read)
            + of("cacheWrite", self.cache_write - hour)
            // Anthropic: twice the input price.
            + of("input", hour) * 2.0;
        // The small part that a sum of fractions adds is not a cost.
        (sum - 1e-6).ceil().max(0.0) as u64
    }

    /// Takes the usage of `v` into this one: an event of a stream, or a
    /// whole answer. A later value replaces an earlier one, since each API
    /// counts up. True if there was one.
    fn take(&mut self, v: &Value) -> bool {
        // Anthropic's `message_start` and an OpenAI `response.*` event have
        // the answer inside; some services put it in the choice.
        let u = [
            &v["usage"],
            &v["message"]["usage"],
            &v["response"]["usage"],
            &v["choices"][0]["usage"],
        ]
        .into_iter()
        .find(|u| u.is_object());
        let Some(u) = u else { return false };
        let n = |x: &Value| x.as_u64();
        if u["prompt_tokens"].is_number() || u["completion_tokens"].is_number() {
            let d = &u["prompt_tokens_details"];
            let cached = n(&d["cached_tokens"]).or(n(&u["prompt_cache_hit_tokens"]));
            let ends = (n(&u["prompt_tokens"]), n(&u["completion_tokens"]));
            self.openai(ends, cached, n(&d["cache_write_tokens"]));
        } else if u["input_tokens_details"].is_object() || v["object"] == "response" {
            let d = &u["input_tokens_details"];
            let ends = (n(&u["input_tokens"]), n(&u["output_tokens"]));
            self.openai(ends, n(&d["cached_tokens"]), n(&d["cache_write_tokens"]));
        } else {
            let hour = &u["cache_creation"]["ephemeral_1h_input_tokens"];
            for (to, x) in [
                (&mut self.input, &u["input_tokens"]),
                (&mut self.output, &u["output_tokens"]),
                (&mut self.cache_read, &u["cache_read_input_tokens"]),
                (&mut self.cache_write, &u["cache_creation_input_tokens"]),
                (&mut self.cache_write_1h, hour),
            ] {
                if let Some(x) = n(x) {
                    *to = x;
                }
            }
        }
        self.total() > 0
    }

    /// OpenAI counts the cached tokens in the input.
    fn openai(&mut self, ends: (Option<u64>, Option<u64>), read: Option<u64>, write: Option<u64>) {
        let (read, write) = (read.unwrap_or(0), write.unwrap_or(0));
        *self = Usage {
            input: ends
                .0
                .unwrap_or(0)
                .saturating_sub(read.saturating_add(write)),
            output: ends.1.unwrap_or(0),
            cache_read: read,
            cache_write: write,
            cache_write_1h: 0,
        };
    }
}

/// How much of the gateway's count is in a run's books.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Counted {
    pub tokens: u64,
    pub micros: u64,
    /// The run's `tokens` after the last booking. Another value then: a node
    /// of a version before this count booked the calls since.
    pub run_tokens: u64,
}

/// What a booking adds to a run.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Booking {
    pub tokens: u64,
    pub cents: i64,
    pub counted: Counted,
}

/// The prices of the models that the run's service has.
#[derive(Clone, Debug)]
pub struct Prices {
    kind: BackendKind,
    provider: Option<String>,
    catalog: BTreeMap<String, String>,
}

impl Prices {
    pub fn of(b: &Backend) -> Prices {
        Prices {
            kind: b.kind,
            provider: b.provider.clone(),
            catalog: b.catalog.clone(),
        }
    }

    fn cost(&self, model: &str) -> Value {
        let name = self.catalog.get(model).map_or(model, String::as_str);
        let provider = self.provider.as_deref();
        crate::pi_models::entry(self.kind, provider, "", model, name)["cost"].take()
    }
}

/// The count of one run on this node, over all its calls.
#[derive(Debug, Default)]
pub struct Meter {
    sum: Mutex<Sum>,
    prices: OnceLock<Prices>,
}

#[derive(Debug, Default)]
struct Sum {
    tokens: u64,
    micros: u64,
    /// The last successful call told no usage: the runner's report of it
    /// counts.
    blind: bool,
}

impl Meter {
    /// Starts from the records of the run's earlier calls (in order), and
    /// what the run has in its books.
    pub fn start(&self, prices: Prices, was: Counted, calls: &[GatewayCall]) {
        let _ = self.prices.set(prices);
        let sum = |f: fn(&GatewayCall) -> u64| calls.iter().map(f).fold(0, u64::saturating_add);
        let mut s = self.sum.lock().expect("lock");
        // A record can be lost with its node after its call was booked.
        s.tokens = sum(GatewayCall::tokens).max(was.tokens);
        s.micros = sum(|c| c.cost_micros.unwrap_or(0)).max(was.micros);
        s.blind = calls
            .iter()
            .rfind(|c| c.status < 300 && !c.path.starts_with("ether/"))
            .is_some_and(|c| c.input_tokens.is_none());
    }

    /// What is not in the run's books yet: the run has `have` tokens, and
    /// `was` of the count. `report` is what the runner says of the message
    /// that ended now (tokens, dollars).
    pub fn book(&self, have: u64, was: Counted, report: Option<(u64, f64)>) -> Booking {
        let mut s = self.sum.lock().expect("lock");
        // An older version booked the calls since from the runner's reports.
        let (tokens, micros) = match was.run_tokens == have {
            true => (was.tokens, was.micros),
            false => (s.tokens, s.micros),
        };
        let mut b = Booking {
            tokens: s.tokens.saturating_sub(tokens),
            // Each started cent once: the calls of one cent add up.
            cents: s
                .micros
                .div_ceil(10_000)
                .saturating_sub(micros.div_ceil(10_000)) as i64,
            counted: Counted {
                tokens: s.tokens,
                micros: s.micros,
                run_tokens: 0,
            },
        };
        if s.blind
            && let Some((tokens, usd)) = report
        {
            s.blind = false;
            b.tokens = b.tokens.saturating_add(tokens);
            // From the sandbox: never less than nothing.
            b.cents += (usd * 100.0).ceil().clamp(0.0, 1e9) as i64;
        }
        b.counted.run_tokens = have.saturating_add(b.tokens);
        b
    }
}

/// The model that a request asks for.
pub fn model_of(body: &[u8]) -> String {
    #[derive(Deserialize)]
    struct Asks {
        model: Option<String>,
    }
    let asks = serde_json::from_slice::<Asks>(body).ok();
    let m = asks.and_then(|a| a.model).unwrap_or_default();
    m.chars().take(200).collect()
}

/// A streamed chat completion tells its usage only when asked. The services
/// that know the setting are asked for it, whatever the sandbox sent.
pub fn asked(kind: BackendKind, path: &str, body: Bytes) -> Bytes {
    if !path.ends_with("chat/completions")
        || !matches!(kind, BackendKind::Openai | BackendKind::GithubCopilot)
    {
        return body;
    }
    let Ok(mut v) = serde_json::from_slice::<Value>(&body) else {
        return body;
    };
    if v["stream"] != true || v["stream_options"]["include_usage"] == true {
        return body;
    }
    match &mut v["stream_options"] {
        Value::Object(o) => {
            o.insert("include_usage".into(), json!(true));
        }
        o => *o = json!({"include_usage": true}),
    }
    v.to_string().into()
}

/// The most that Ether holds of one event or of a whole answer to read its
/// usage. The answer itself goes on in any case.
const HOLD: usize = 32 << 20;

/// Finds the usage in the bytes of an answer.
#[derive(Default)]
struct Reader {
    stream: bool,
    held: Vec<u8>,
    /// The event is over [`HOLD`]: skip it to its end.
    skip: bool,
    usage: Usage,
    found: bool,
}

impl Reader {
    fn new(stream: bool) -> Reader {
        Reader {
            stream,
            ..Reader::default()
        }
    }

    fn event(&mut self, text: &[u8]) {
        // Most events have none: do not parse them.
        const KEY: &[u8] = b"\"usage\"";
        if text.windows(KEY.len()).any(|w| w == KEY)
            && let Ok(v) = serde_json::from_slice::<Value>(text)
        {
            self.found |= self.usage.take(&v);
        }
    }

    /// The end of `held` is the end of a line.
    fn line(&mut self) {
        let line = std::mem::take(&mut self.held);
        if !std::mem::take(&mut self.skip)
            && let Some(d) = line.strip_prefix(b"data:")
        {
            self.event(d);
        }
    }

    fn hold(&mut self, b: &[u8]) {
        if self.skip || self.held.len() + b.len() > HOLD {
            self.skip = true;
            self.held = Vec::new();
        } else {
            self.held.extend_from_slice(b);
        }
    }

    fn push(&mut self, mut b: &[u8]) {
        while self.stream
            && let Some(n) = b.iter().position(|c| *c == b'\n')
        {
            self.hold(&b[..n]);
            self.line();
            b = &b[n + 1..];
        }
        self.hold(b);
    }

    fn end(&mut self) {
        if self.stream {
            return self.line();
        }
        let held = std::mem::take(&mut self.held);
        self.event(&held);
    }
}

/// One successful call: its answer goes on unchanged, and its usage counts
/// as soon as it is there.
struct Counting {
    inner: axum::body::BodyDataStream,
    reader: Reader,
    meter: Arc<Meter>,
    cost: Value,
    /// What the meter has of this call (tokens, millionths of a dollar).
    in_meter: (u64, u64),
    /// Ends the answer with the run: nobody waits for it then.
    over: Pin<Box<dyn Future<Output = ()> + Send>>,
    record: Option<(mpsc::WeakUnboundedSender<Record>, GatewayCall)>,
    done: bool,
}

impl Counting {
    fn count(&mut self) {
        if !self.reader.found {
            return;
        }
        let u = self.reader.usage;
        let was = self.in_meter;
        let now = (u.total().max(was.0), u.micros(&self.cost).max(was.1));
        let mut s = self.meter.sum.lock().expect("lock");
        s.blind = false;
        s.tokens = s.tokens.saturating_add(now.0 - was.0);
        s.micros = s.micros.saturating_add(now.1 - was.1);
        self.in_meter = now;
    }

    fn end(&mut self) {
        if std::mem::replace(&mut self.done, true) {
            return;
        }
        self.reader.end();
        self.count();
        let Some((tx, mut rec)) = self.record.take() else {
            return;
        };
        if !self.reader.found {
            return;
        }
        let u = self.reader.usage;
        rec.input_tokens = Some(u.input);
        rec.output_tokens = Some(u.output);
        rec.cache_read_tokens = Some(u.cache_read);
        rec.cache_write_tokens = Some(u.cache_write);
        rec.cost_micros = Some(self.in_meter.1);
        // The same record again, now with its usage.
        if let Some(tx) = tx.upgrade() {
            let _ = tx.send(Record::Gw(rec));
        }
    }
}

impl Drop for Counting {
    fn drop(&mut self) {
        self.end();
    }
}

impl Stream for Counting {
    type Item = Result<Bytes, axum::Error>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let me = &mut *self;
        if me.done {
            return Poll::Ready(None);
        }
        if me.over.as_mut().poll(cx).is_ready() {
            me.end();
            return Poll::Ready(None);
        }
        let next = std::task::ready!(Pin::new(&mut me.inner).poll_next(cx));
        match &next {
            Some(Ok(b)) => {
                me.reader.push(b);
                // Before the runner has it: its report of the message comes
                // after.
                me.count();
            }
            _ => me.end(),
        }
        Poll::Ready(next)
    }
}

/// The answer of a successful call, with its usage counted in `meter` and
/// then in `record`.
pub(crate) fn counted(
    resp: Response,
    model: &str,
    meter: &Arc<Meter>,
    mut live: watch::Receiver<()>,
    record: Option<(mpsc::WeakUnboundedSender<Record>, GatewayCall)>,
) -> Response {
    let (head, body) = resp.into_parts();
    let stream = head
        .headers
        .get("content-type")
        .is_some_and(|v| v.as_bytes().starts_with(b"text/event-stream"));
    // Until its usage comes.
    meter.sum.lock().expect("lock").blind = true;
    let c = Counting {
        inner: body.into_data_stream(),
        reader: Reader::new(stream),
        meter: meter.clone(),
        cost: meter
            .prices
            .get()
            .map(|p| p.cost(model))
            .unwrap_or_default(),
        in_meter: (0, 0),
        over: Box::pin(async move {
            // An error is the end too: the sender went with its token.
            let _ = live.changed().await;
        }),
        record,
        done: false,
    };
    Response::from_parts(head, Body::from_stream(c))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(stream: bool, text: &str, cut: usize) -> Option<Usage> {
        let mut r = Reader::new(stream);
        for c in text.as_bytes().chunks(cut) {
            r.push(c);
        }
        r.end();
        r.found.then_some(r.usage)
    }

    fn sse(events: &[Value]) -> String {
        events
            .iter()
            .map(|e| format!("event: x\r\ndata: {e}\r\n\r\n"))
            .collect()
    }

    const ANTHROPIC: Usage = Usage {
        input: 10,
        output: 40,
        cache_read: 1000,
        cache_write: 200,
        cache_write_1h: 50,
    };
    const OPENAI: Usage = Usage {
        input: 20,
        output: 7,
        cache_read: 80,
        cache_write: 0,
        cache_write_1h: 0,
    };

    #[test]
    fn each_api_tells_its_usage_streamed_and_whole() {
        let start = json!({"input_tokens": 10, "output_tokens": 1,
            "cache_read_input_tokens": 1000, "cache_creation_input_tokens": 200,
            "cache_creation": {"ephemeral_1h_input_tokens": 50}});
        let mut whole = start.clone();
        whole["output_tokens"] = json!(40);
        let chat = json!({"prompt_tokens": 100, "completion_tokens": 7,
            "prompt_tokens_details": {"cached_tokens": 80}});
        let responses = json!({"input_tokens": 100, "output_tokens": 7,
            "input_tokens_details": {"cached_tokens": 80}});
        let cases = [
            (
                sse(&[
                    json!({"type": "message_start", "message": {"usage": start}}),
                    json!({"type": "content_block_delta", "delta": {"text": "a \"usage\" b"}}),
                    json!({"type": "message_delta", "usage": {"output_tokens": 12}}),
                    json!({"type": "message_delta", "usage": {"output_tokens": 40}}),
                    json!({"type": "message_stop"}),
                ]),
                json!({"type": "message", "usage": whole}),
                ANTHROPIC,
            ),
            (
                sse(&[
                    json!({"choices": [{"delta": {"content": "Hi"}}], "usage": null}),
                    json!({"choices": [], "usage": chat}),
                ]) + "data: [DONE]\n\n",
                json!({"object": "chat.completion", "usage": chat}),
                OPENAI,
            ),
            (
                sse(&[
                    json!({"type": "response.created", "response": {"usage": null}}),
                    json!({"type": "response.completed",
                        "response": {"object": "response", "usage": responses}}),
                ]),
                json!({"object": "response", "usage": responses}),
                OPENAI,
            ),
        ];
        for (stream, whole, want) in cases {
            for cut in [1, 7, 100_000] {
                assert_eq!(read(true, &stream, cut), Some(want), "{stream}");
                assert_eq!(read(false, &whole.to_string(), cut), Some(want));
            }
            // No line end after the last event.
            assert_eq!(read(true, stream.trim_end(), 5), Some(want));
        }
        assert_eq!(read(true, "data: {\"usage\": null}\n\n", 9), None);
        assert_eq!(read(false, "not json, \"usage\"", 9), None);
    }

    #[test]
    fn a_cost_has_the_cache_prices_and_the_prices_of_a_long_request() {
        let cost = json!({"input": 3.0, "output": 15.0, "cacheRead": 0.3, "cacheWrite": 3.75,
            "tiers": [{"inputTokensAbove": 2000, "input": 6.0, "output": 30.0,
                "cacheRead": 0.6, "cacheWrite": 7.5}]});
        // 10*3 + 40*15 + 1000*0.3 + 150*3.75 + 50*6
        assert_eq!(ANTHROPIC.micros(&cost), 1793);
        let long = Usage {
            input: 3000,
            ..Usage::default()
        };
        assert_eq!(long.micros(&cost), 18_000);
        assert_eq!(long.micros(&Value::Null), 0);
    }

    #[test]
    fn a_streamed_chat_asks_for_its_usage() {
        let ask = |kind, body: &Value| -> Value {
            let b = asked(kind, "chat/completions", body.to_string().into());
            serde_json::from_slice(&b).unwrap()
        };
        let s = json!({"stream": true, "stream_options": {"include_usage": false, "x": 1}});
        let got = ask(BackendKind::Openai, &s);
        assert_eq!(
            got["stream_options"],
            json!({"include_usage": true, "x": 1})
        );
        let got = ask(BackendKind::GithubCopilot, &json!({"stream": true}));
        assert_eq!(got["stream_options"]["include_usage"], true);
        // A service that Ether does not know can refuse the setting.
        assert_eq!(ask(BackendKind::OpenaiCompatible, &s), s);
        let whole = json!({"model": "m"});
        assert_eq!(ask(BackendKind::Openai, &whole), whole);
    }

    fn call(seq: u64, usage: Option<(u64, u64)>) -> GatewayCall {
        serde_json::from_value(json!({
            "id": format!("r-gw-{seq}"), "run": "r", "seq": seq, "kind": "openai",
            "path": "chat/completions", "request_bytes": 1, "status": 200, "ms": 1, "created": 1,
            "input_tokens": usage.map(|u| u.0), "cost_micros": usage.map(|u| u.1),
        }))
        .unwrap()
    }

    fn meter(was: Counted, calls: &[GatewayCall]) -> Meter {
        let m = Meter::default();
        let prices = Prices {
            kind: BackendKind::Openai,
            provider: None,
            catalog: Default::default(),
        };
        m.start(prices, was, calls);
        m
    }

    #[test]
    fn a_call_is_booked_once_over_a_resume_and_a_change_of_version() {
        let none = Counted::default();
        let m = meter(none, &[]);
        *m.sum.lock().unwrap() = Sum {
            tokens: 100,
            micros: 12_000,
            blind: false,
        };
        // The runner reports more than the provider: it does not count.
        let b = m.book(0, none, Some((9999, 99.0)));
        assert_eq!((b.tokens, b.cents), (100, 2));
        let again = m.book(100, b.counted, Some((9999, 99.0)));
        assert_eq!((again.tokens, again.cents), (0, 0));

        // Another node goes on: the call after the last booking counts, and
        // a report of it that comes again does not.
        let records = [call(1, Some((100, 12_000))), call(2, Some((50, 7_000)))];
        let m = meter(b.counted, &records);
        let c = m.book(100, b.counted, Some((50, 1.0)));
        // 19,000 millionths are 2 cents, and both are booked.
        assert_eq!((c.tokens, c.cents), (50, 0));

        // The records are gone (Ether keeps them for a time): nothing counts
        // again.
        let m = meter(c.counted, &[]);
        let d = m.book(150, c.counted, None);
        assert_eq!((d.tokens, d.cents), (0, 0));

        // An older version booked call 3 from the runner's report. Its record
        // has no usage, and call 2 is not booked again either.
        let records = [&records[..], &[call(3, None)]].concat();
        let m = meter(b.counted, &records);
        let e = m.book(180, b.counted, None);
        assert_eq!((e.tokens, e.cents), (0, 0));
        assert_eq!(e.counted.run_tokens, 180);
    }

    #[test]
    fn the_runners_report_counts_for_an_answer_without_usage() {
        let none = Counted::default();
        let m = meter(none, &[call(1, None)]);
        let b = m.book(0, none, Some((70, 0.031)));
        assert_eq!((b.tokens, b.cents), (70, 4));
        // Once.
        let b = m.book(70, b.counted, Some((70, 0.031)));
        assert_eq!((b.tokens, b.cents), (0, 0));
    }
}
