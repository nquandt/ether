//! Waiting for a model service that limits its calls.
//!
//! A service that is over its rate limit answers 429 (503 or 529 when it is
//! overloaded), or it answers 200 and says so in the first events of the
//! stream. The gateway then waits and sends the call again: a run becomes
//! slower, it does not fail. This holds for every backend kind.
//!
//! All runs of one backend and model share one quota, so they share one
//! [`Gate`]: after a refusal nobody calls until the pause is over, then one
//! call goes, and each answer lets one more call at a time through. The gate
//! goes away when the service keeps up again. The state is in memory, per
//! node: two nodes find the limit each for itself.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Bytes;
use serde_json::Value;
use tokio::sync::Notify;
use tokio::time::Instant;

/// The first wait when the service does not say how long; it doubles up to
/// [`LONGEST_BACKOFF`].
const FIRST_BACKOFF: Duration = Duration::from_secs(2);
const LONGEST_BACKOFF: Duration = Duration::from_secs(60);
/// The longest pause that one answer gives the other runs. After it they ask
/// again: the owner may have raised the quota.
const LONGEST_PAUSE: Duration = Duration::from_secs(300);
/// An overloaded service (not a rate limit) is waited for no longer: it may
/// be down.
pub const LONGEST_BUSY: Duration = Duration::from_secs(600);
/// Calls that start at one time before the gate goes away.
const OPEN: u32 = 16;
/// The most bytes of a stream held to find its first real event. The first
/// event of the Responses API repeats the whole instructions and tools.
const MAX_HELD: usize = 4 * 1024 * 1024;

/// Why the service takes no call now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Why {
    /// Over the rate limit of the model.
    Rate,
    /// The service has no capacity.
    Busy,
}

/// A refusal that passes with time.
#[derive(Clone, Debug, PartialEq)]
pub struct Limited {
    pub why: Why,
    /// How long the service says to wait.
    pub after: Option<Duration>,
    /// The service's own words, for the error when the wait is too long.
    pub says: String,
}

#[derive(Default)]
pub struct Throttle {
    gates: Mutex<HashMap<String, Arc<Gate>>>,
}

struct Gate {
    state: Mutex<GateState>,
    /// The next in line; the others wait for the lock, first come first served.
    turn: tokio::sync::Mutex<()>,
    changed: Notify,
}

struct GateState {
    /// Nobody calls before this.
    until: Instant,
    /// Calls that may start at one time.
    room: u32,
    /// Calls that started and have no answer yet.
    out: u32,
    /// Refusals one after the other, each after its pause.
    refusals: u32,
    /// Why the last call was refused.
    why: Why,
}

/// The right to make one call. Without a word on the answer (an error, or
/// the run ended) it only gives its place back.
pub struct Pass<'a> {
    throttle: &'a Throttle,
    key: &'a str,
    gate: Option<Arc<Gate>>,
}

impl Throttle {
    /// Waits until a call for `key` may start.
    pub async fn enter<'a>(&'a self, key: &'a str) -> Pass<'a> {
        let gate = self.gates.lock().expect("lock").get(key).cloned();
        if let Some(g) = &gate {
            let _turn = g.turn.lock().await;
            loop {
                let changed = g.changed.notified();
                tokio::pin!(changed);
                changed.as_mut().enable();
                let until = {
                    let mut s = g.state.lock().expect("lock");
                    let now = Instant::now();
                    if s.until <= now && s.out < s.room {
                        s.out += 1;
                        break;
                    }
                    (s.until > now).then_some(s.until)
                };
                match until {
                    // The pause can become longer meanwhile: look again.
                    Some(t) => tokio::time::sleep_until(t).await,
                    None => changed.await,
                }
            }
        }
        Pass {
            throttle: self,
            key,
            gate,
        }
    }

    /// The right to make one call at once, for a node that does not wait.
    pub fn free<'a>(&'a self, key: &'a str) -> Pass<'a> {
        Pass {
            throttle: self,
            key,
            gate: None,
        }
    }

    /// Why a call for `key` would wait now; none if it may start.
    pub fn waits(&self, key: &str) -> Option<Why> {
        let gate = self.gates.lock().expect("lock").get(key).cloned()?;
        let s = gate.state.lock().expect("lock");
        (s.until > Instant::now() || s.out >= s.room).then_some(s.why)
    }
}

impl Pass<'_> {
    /// The service took the call.
    pub fn taken(self) {
        let Some(g) = &self.gate else { return };
        let open = {
            let mut s = g.state.lock().expect("lock");
            s.refusals = 0;
            s.room += 1;
            s.room >= OPEN && s.until <= Instant::now()
        };
        if open {
            let mut gates = self.throttle.gates.lock().expect("lock");
            if gates.get(self.key).is_some_and(|now| Arc::ptr_eq(now, g)) {
                gates.remove(self.key);
            }
        }
        // Those that still wait at this gate go on through it.
    }

    /// The service refused the call: a pause for everyone. Returns the pause.
    pub fn refused(self, why: Why, after: Option<Duration>) -> Duration {
        let g = self
            .throttle
            .gates
            .lock()
            .expect("lock")
            .entry(self.key.to_string())
            .or_insert_with(|| {
                Arc::new(Gate {
                    state: Mutex::new(GateState {
                        until: Instant::now(),
                        room: 1,
                        out: 0,
                        refusals: 0,
                        why,
                    }),
                    turn: Default::default(),
                    changed: Notify::new(),
                })
            })
            .clone();
        let mut s = g.state.lock().expect("lock");
        let now = Instant::now();
        // Calls that were out together are refused together: that is one
        // refusal, not many.
        if s.until <= now {
            s.refusals += 1;
        }
        s.room = 1;
        s.why = why;
        let pause = pause(s.refusals, after, jitter());
        s.until = s.until.max(now + pause);
        s.until - now
    }
}

impl Drop for Pass<'_> {
    fn drop(&mut self) {
        if let Some(g) = &self.gate {
            g.state.lock().expect("lock").out -= 1;
            g.changed.notify_waiters();
        }
    }
}

/// The pause after refusal number `n` (from 1). `jitter` is 0 to 1: nodes
/// that share a quota must not come back at the same moment.
fn pause(n: u32, after: Option<Duration>, jitter: f64) -> Duration {
    let backoff = |n: u32| {
        FIRST_BACKOFF
            .saturating_mul(1 << n.saturating_sub(1).min(16))
            .min(LONGEST_BACKOFF)
    };
    let wait = match after {
        // The service knows best, unless its time was too short many times.
        Some(d) if n <= 3 => d,
        Some(d) => d.max(backoff(n - 3)),
        None => backoff(n),
    };
    wait.min(LONGEST_PAUSE).mul_f64(1.0 + 0.2 * jitter)
}

fn jitter() -> f64 {
    let mut b = [0u8; 1];
    getrandom::fill(&mut b).expect("the OS random source works");
    f64::from(b[0]) / 255.0
}

/// The codes of a limit that time does not lift soon: a used-up plan, or
/// billing. The call fails with the service's own words.
const USED_UP: &[&str] = &[
    "insufficient_quota",
    "quota_exceeded",
    "billing_not_active",
    "billing_hard_limit_reached",
    "usage_limit_reached",
    "usage_not_included",
];

/// Reads an answer that is not a success. None if waiting does not help.
pub fn limited(
    status: u16,
    header: impl Fn(&str) -> Option<String>,
    body: &[u8],
) -> Option<Limited> {
    let why = match status {
        429 => Why::Rate,
        503 | 529 => Why::Busy,
        _ => return None,
    };
    if header("x-should-retry").is_some_and(|v| v.eq_ignore_ascii_case("false")) {
        return None;
    }
    let v: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
    let e = error_of(&v);
    if codes(e).any(|c| USED_UP.contains(&c.as_str())) {
        return None;
    }
    let says = match e["message"].as_str() {
        Some(m) => m.to_string(),
        None => String::from_utf8_lossy(body).into_owned(),
    };
    let after = header("retry-after-ms")
        .and_then(|v| duration(v.trim().parse::<f64>().ok()? / 1000.0))
        .or_else(|| retry_after(&header("retry-after")?))
        .or_else(|| in_words(&says));
    Some(Limited {
        why,
        after,
        says: cut(&says),
    })
}

/// `Retry-After`: seconds, or a date.
fn retry_after(v: &str) -> Option<Duration> {
    let v = v.trim();
    if let Ok(s) = v.parse::<f64>() {
        return duration(s);
    }
    let at = httpdate::parse_http_date(v).ok()?;
    let left = at.duration_since(std::time::SystemTime::now());
    left.ok().filter(|d| !d.is_zero())
}

/// Zero tells nothing: the call was refused a moment ago.
fn duration(secs: f64) -> Option<Duration> {
    Duration::try_from_secs_f64(secs)
        .ok()
        .filter(|d| !d.is_zero())
}

/// The time in "Please retry after 27 seconds" or "try again in 1.2s".
fn in_words(text: &str) -> Option<Duration> {
    let text = text.to_ascii_lowercase();
    let rest = ["retry after ", "try again in ", "retry in "]
        .iter()
        .find_map(|w| text.split_once(w))?
        .1;
    let end = rest
        .find(|c: char| !c.is_ascii_digit() && c != '.')
        .unwrap_or(rest.len());
    let n: f64 = rest[..end].parse().ok()?;
    let unit = rest[end..].trim_start();
    duration(if unit.starts_with("ms") || unit.starts_with("milli") {
        n / 1000.0
    } else if unit.starts_with('m') {
        n * 60.0
    } else if unit.starts_with('h') {
        n * 3600.0
    } else if unit.starts_with('s') {
        n
    } else {
        return None;
    })
}

/// The error object of an answer or of a stream event.
fn error_of(v: &Value) -> &Value {
    [&v["error"], &v["response"]["error"]]
        .into_iter()
        .find(|e| e.is_object())
        .unwrap_or(v)
}

fn codes(e: &Value) -> impl Iterator<Item = String> + '_ {
    ["code", "type"].into_iter().filter_map(|k| match &e[k] {
        Value::String(s) => Some(s.to_ascii_lowercase()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    })
}

fn cut(s: &str) -> String {
    s.trim().chars().take(500).collect()
}

/// What the start of a stream says.
#[derive(Debug, PartialEq)]
enum Start {
    /// Only events that come before any work.
    Nothing,
    /// The answer goes on: a real event.
    Goes,
    Limited(Limited),
}

/// One event of a stream, without its end.
fn event(text: &str) -> Start {
    let data: Vec<&str> = text
        .lines()
        .filter_map(|l| l.strip_prefix("data:"))
        .map(|d| d.strip_prefix(' ').unwrap_or(d))
        .collect();
    if data.is_empty() {
        // A comment that keeps the connection open.
        return Start::Nothing;
    }
    let Ok(v) = serde_json::from_str::<Value>(&data.join("\n")) else {
        return Start::Goes;
    };
    match v["type"].as_str() {
        Some(
            "response.created"
            | "response.queued"
            | "response.in_progress"
            | "message_start"
            | "ping"
            | "keepalive",
        ) => return Start::Nothing,
        Some("error" | "response.failed") => {}
        // Chat completions have no type; an error is an object of its own.
        None if v["error"].is_object() => {}
        _ => return Start::Goes,
    }
    let e = error_of(&v);
    let why = codes(e).find_map(|c| match c.as_str() {
        "rate_limit_exceeded"
        | "rate_limit_error"
        | "ratelimitreached"
        | "too_many_requests"
        | "429" => Some(Why::Rate),
        "overloaded_error" | "server_is_overloaded" | "slow_down" | "503" | "529" => {
            Some(Why::Busy)
        }
        _ => None,
    });
    let Some(why) = why else { return Start::Goes };
    let says = e["message"].as_str().unwrap_or_default();
    Start::Limited(Limited {
        why,
        after: in_words(says),
        says: cut(says),
    })
}

/// Reads the start of an event stream: up to its first real event, so that
/// a refusal in the first events is still a refusal. Returns the bytes read.
pub async fn start_of(resp: &mut reqwest::Response) -> Result<Vec<Bytes>, Refusal> {
    let (mut held, mut size, mut line) = (Vec::new(), 0, Vec::new());
    loop {
        let chunk = match resp.chunk().await {
            Ok(Some(c)) => c,
            Ok(None) => return Ok(held),
            Err(e) => return Err(Refusal::Broken(e.to_string())),
        };
        size += chunk.len();
        line.extend_from_slice(&chunk);
        held.push(chunk);
        while let Some((at, len)) = event_end(&line) {
            let text = String::from_utf8_lossy(&line[..at]).into_owned();
            line.drain(..at + len);
            match event(&text) {
                Start::Nothing => {}
                Start::Goes => return Ok(held),
                Start::Limited(l) => return Err(Refusal::Limited(l)),
            }
        }
        if size > MAX_HELD {
            return Ok(held);
        }
    }
}

pub enum Refusal {
    Limited(Limited),
    /// The stream broke before its first real event.
    Broken(String),
}

/// Where the first event ends, and how long its end is.
fn event_end(b: &[u8]) -> Option<(usize, usize)> {
    let find = |w: &[u8]| {
        b.windows(w.len())
            .position(|x| x == w)
            .map(|i| (i, w.len()))
    };
    [find(b"\n\n"), find(b"\r\n\r\n")]
        .into_iter()
        .flatten()
        .min()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const S: Duration = Duration::from_secs(1);

    #[tokio::test(start_paused = true)]
    async fn after_a_refusal_the_runs_come_back_one_by_one() {
        let t = Arc::new(Throttle::default());
        // Three calls at the same time, all refused: one pause.
        let (a, b, c) = (t.enter("m").await, t.enter("m").await, t.enter("m").await);
        let start = Instant::now();
        for p in [a, b, c] {
            let pause = p.refused(Why::Rate, Some(10 * S));
            assert!(pause >= 10 * S && pause <= 12 * S, "{pause:?}");
        }
        assert_eq!(t.waits("m"), Some(Why::Rate));
        // Another model is not concerned.
        assert_eq!(t.waits("other"), None);
        t.enter("other").await.taken();
        assert_eq!(start.elapsed(), Duration::ZERO);

        // The first is alone; the second starts only after its answer.
        let first = t.enter("m").await;
        assert!(start.elapsed() >= 10 * S, "{:?}", start.elapsed());
        let at = Instant::now();
        let answer = async {
            tokio::time::sleep(5 * S).await;
            first.taken();
        };
        let second = async {
            let p = t.enter("m").await;
            (p, at.elapsed())
        };
        let ((), (second, waited)) = tokio::join!(answer, second);
        assert_eq!(waited, 5 * S);
        // Two may go now.
        let third = t.enter("m").await;
        assert_eq!(at.elapsed(), 5 * S);
        second.taken();
        third.taken();
        // A service that keeps up has no gate any more.
        for _ in 0..OPEN {
            t.enter("m").await.taken();
        }
        assert!(t.gates.lock().unwrap().is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn a_call_that_ends_gives_its_place_back() {
        let t = Throttle::default();
        t.enter("m").await.refused(Why::Busy, None);
        let p = t.enter("m").await;
        drop(p); // the run ended
        t.enter("m").await.taken();
    }

    #[test]
    fn the_pause_grows_when_the_service_does_not_say() {
        let secs: Vec<u64> = (1..8).map(|n| pause(n, None, 0.0).as_secs()).collect();
        assert_eq!(secs, [2, 4, 8, 16, 32, 60, 60]);
        // Its own time counts, until it was wrong three times.
        assert_eq!(pause(3, Some(S), 0.0), S);
        assert_eq!(pause(6, Some(S), 0.0), 8 * S);
        assert_eq!(pause(1, Some(S), 1.0), S.mul_f64(1.2));
        assert_eq!(pause(1, Some(9999 * S), 0.0), LONGEST_PAUSE);
    }

    fn none(_: &str) -> Option<String> {
        None
    }

    #[test]
    fn a_refusal_is_read_from_the_answer() {
        let body = json!({"error": {"code": "RateLimitReached",
            "message": "Your requests have exceeded the token rate limit. Please retry after 27 seconds."}});
        let body = body.to_string();
        let l = limited(429, none, body.as_bytes()).unwrap();
        assert_eq!((l.why, l.after), (Why::Rate, Some(27 * S)));
        assert!(l.says.starts_with("Your requests"), "{}", l.says);
        // The headers come first.
        let h = |k: &str| match k {
            "retry-after-ms" => Some("1500".to_string()),
            "retry-after" => Some("2".to_string()),
            _ => None,
        };
        let l = limited(429, h, body.as_bytes()).unwrap();
        assert_eq!(l.after, Some(Duration::from_millis(1500)));
        let h = |k: &str| (k == "retry-after").then(|| "0".to_string());
        assert_eq!(limited(529, h, b"busy").unwrap().after, None);
        assert_eq!(limited(503, none, b"busy").unwrap().why, Why::Busy);

        // Waiting does not help here.
        for code in ["insufficient_quota", "usage_limit_reached"] {
            let b = json!({"error": {"type": code, "message": "no"}}).to_string();
            assert_eq!(limited(429, none, b.as_bytes()), None);
        }
        let h = |k: &str| (k == "x-should-retry").then(|| "false".to_string());
        assert_eq!(limited(429, h, b""), None);
        for s in [400, 401, 403, 500, 502] {
            assert_eq!(limited(s, none, body.as_bytes()), None);
        }
    }

    #[test]
    fn a_time_is_read_from_a_date_and_from_words() {
        let at = std::time::SystemTime::now() + 3600 * S;
        let d = retry_after(&httpdate::fmt_http_date(at)).unwrap();
        assert!(d > 3500 * S && d <= 3600 * S, "{d:?}");
        assert_eq!(retry_after("Wed, 21 Oct 2015 07:28:00 GMT"), None);
        for (text, ms) in [
            ("Please try again in 1.2s. Visit", Some(1200)),
            ("try again in 250ms", Some(250)),
            ("Try again in 2 minutes", Some(120_000)),
            ("retry after 1 hour", Some(3_600_000)),
            ("retry after some time", None),
            ("too many requests", None),
        ] {
            assert_eq!(in_words(text), ms.map(Duration::from_millis), "{text}");
        }
    }

    #[test]
    fn the_first_events_of_a_stream_tell_a_refusal() {
        let e = |v: Value| event(&format!("event: x\ndata: {v}"));
        assert_eq!(event(": keep-alive"), Start::Nothing);
        assert_eq!(e(json!({"type": "response.created"})), Start::Nothing);
        assert_eq!(event("data: [DONE]"), Start::Goes);
        assert_eq!(e(json!({"choices": []})), Start::Goes);
        let item = json!({"type": "response.output_item.added"});
        assert_eq!(e(item), Start::Goes);
        for v in [
            json!({"type": "response.failed", "response": {"error":
                {"code": "rate_limit_exceeded", "message": "try again in 3s"}}}),
            json!({"type": "error", "code": "too_many_requests", "message": "try again in 3s"}),
            json!({"type": "error", "error": {"type": "rate_limit_error", "message": "try again in 3s"}}),
            json!({"error": {"code": 429, "message": "try again in 3s"}}),
        ] {
            let Start::Limited(l) = e(v.clone()) else {
                panic!("{v}")
            };
            assert_eq!((l.why, l.after), (Why::Rate, Some(3 * S)));
        }
        let other = json!({"type": "error", "error": {"type": "invalid_request_error"}});
        assert_eq!(e(other), Start::Goes);
        assert_eq!(event_end(b"a\r\n\r\nb\n\n"), Some((1, 4)));
    }
}
