//! The fake of [`RunTools`], and the check of what each implementation of it
//! promises. For tests, also those of `ether`.

use std::sync::Mutex;

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use futures_util::future::BoxFuture;
use serde_json::Value;

use crate::RunTools;

/// One call as the fake got it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Heard {
    /// The space and the ID.
    pub run: (String, String),
    pub tool: String,
    pub input: String,
}

/// Two tools that do nothing: [`OPEN`] for each run, and [`CLOSED`] for the
/// run `may` alone.
pub struct FakeTools {
    may: String,
    heard: Mutex<Vec<Heard>>,
}

pub const OPEN: &str = "fake_open";
pub const CLOSED: &str = "fake_closed";

impl FakeTools {
    pub fn new(may: &str) -> FakeTools {
        FakeTools {
            may: may.into(),
            heard: Default::default(),
        }
    }

    /// The calls that worked.
    pub fn heard(&self) -> Vec<Heard> {
        self.heard.lock().expect("lock").clone()
    }
}

impl RunTools for FakeTools {
    fn serve<'a>(
        &'a self,
        run: Option<&'a (String, String)>,
        name: &'a str,
        input: &'a [u8],
    ) -> BoxFuture<'a, Response> {
        Box::pin(async move {
            let known = run.filter(|r| name == OPEN || (name == CLOSED && r.1 == self.may));
            let Some(run) = known else {
                return (StatusCode::NOT_FOUND, "no such tool").into_response();
            };
            if !input.is_empty() && serde_json::from_slice::<Value>(input).is_err() {
                return (StatusCode::BAD_REQUEST, "the input is not JSON").into_response();
            }
            self.heard.lock().expect("lock").push(Heard {
                run: run.clone(),
                tool: name.into(),
                input: String::from_utf8_lossy(input).into(),
            });
            (StatusCode::OK, "done").into_response()
        })
    }
}

/// Checks the promises of [`RunTools`]. Both of `runs` may use the tool
/// `open`, and only the second one the tool `closed`; both work with the input
/// `{}`. `done` tells how many calls of a run worked.
pub async fn run_tools_contract(
    tools: &dyn RunTools,
    runs: &[(String, String); 2],
    open: &str,
    closed: &str,
    done: impl AsyncFn(&(String, String)) -> usize,
) {
    let [one, two] = runs;
    let call = async |run: Option<&(String, String)>, name: &str, input: &str| {
        let r = tools.serve(run, name, input.as_bytes()).await;
        let status = r.status();
        let body = axum::body::to_bytes(r.into_body(), 1 << 20).await;
        let body = String::from_utf8(body.expect("a body").to_vec()).expect("text");
        (status, body)
    };
    let counts = async || (done(one).await, done(two).await);
    assert_eq!(counts().await, (0, 0));

    let (s, unknown) = call(Some(one), "no_such_tool", "{}").await;
    assert_eq!(s, StatusCode::NOT_FOUND, "{unknown}");
    let refused = (StatusCode::NOT_FOUND, unknown);
    assert_eq!(
        call(Some(one), closed, "{}").await,
        refused,
        "a tool that the run may not use is as one that is not there"
    );
    assert_eq!(call(None, open, "{}").await, refused, "no run");
    let (s, text) = call(Some(one), open, "{not json").await;
    assert!(s.is_client_error(), "{s} {text}");
    assert_eq!(counts().await, (0, 0), "a refused call does nothing");

    // The input names the other run: it is only text.
    let input = serde_json::json!({"run": two.1}).to_string();
    let (s, text) = call(Some(one), open, &input).await;
    assert_eq!(s, StatusCode::OK, "{text}");
    assert_eq!(counts().await, (1, 0), "it acts for its own run");

    let (s, text) = call(Some(two), open, "").await;
    assert_eq!(s, StatusCode::OK, "an empty input: {text}");
    let (s, text) = call(Some(two), closed, "{}").await;
    assert_eq!(s, StatusCode::OK, "{text}");
    assert_eq!(counts().await, (1, 2));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn the_fake_tools_keep_their_promises() {
        let runs = ["run-fake-one", "run-fake-two"].map(|r| ("sp-fake".into(), r.into()));
        let fake = FakeTools::new("run-fake-two");
        let done = async |run: &(String, String)| {
            let heard = fake.heard();
            heard.iter().filter(|h| h.run == *run).count()
        };
        run_tools_contract(&fake, &runs, OPEN, CLOSED, done).await;
    }
}
