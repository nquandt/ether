//! For tests only (the feature `testing`): the fake engine, and what the node
//! with the engine answers another one. The tests of `ether-e2e` use both with
//! real nodes, so they are here and not in `tests/`.

use std::ffi::OsString;

use axum::http::{HeaderMap, Method, header};
use ether_http::{NodeRequest, Nodes};
use ether_speech::{fake::Fake, serve};

use crate::{CAP_SPEECH, SPEECH, SpeechInfo, SpeechPlace, SpeechState};

/// The engine process of a test program. A program that uses
/// [`engine_command`] calls this in a test of its own, which does nothing in a
/// normal run.
pub fn engine() {
    let args: Vec<String> = std::env::args().collect();
    let Some(how) = args.iter().find_map(|a| a.strip_prefix(HOW)) else {
        return;
    };
    // The test harness has a line of its own open.
    println!();
    match how {
        "works" => serve::serve(&Fake, std::io::stdin(), std::io::stdout()).unwrap(),
        "broken" => {}
        // It takes the audio and never answers.
        "quiet" => {
            std::io::copy(&mut std::io::stdin(), &mut std::io::sink()).unwrap();
        }
        _ => unreachable!("{how}"),
    }
}

/// The argument that says how the engine behaves. No test run has it, and the
/// test harness takes it.
const HOW: &str = "--skip=engine-";

/// Starts this test program again as the engine, for
/// [`Dictations::set_command`](crate::Dictations::set_command). `test` is the
/// whole name of the test that calls [`engine`]. `how` is `works`, `broken`
/// (it ends at once) or `quiet` (it never answers).
pub fn engine_command(test: &str, how: &str) -> Vec<OsString> {
    let program = std::env::current_exe().unwrap().into_os_string();
    let args = ["--exact", test, "--nocapture"].map(OsString::from);
    let how = OsString::from(format!("{HOW}{how}"));
    [program].into_iter().chain(args).chain([how]).collect()
}

/// Checks how the node `able` answers another one about voice to text, which is
/// off. The tests with a fake of the other nodes count on it.
/// `owner`: the cookie of an owner.
pub async fn answers_contract(nodes: &dyn Nodes, able: &str, owner: &str) {
    let headers = HeaderMap::from_iter([(header::COOKIE, owner.parse().unwrap())]);
    let ask = async |method: Method, body: Vec<u8>| {
        let req = NodeRequest::new(&headers, method, SPEECH, body);
        let answer = nodes.ask(able, CAP_SPEECH, req).await.expect("an answer");
        serde_json::from_slice::<SpeechInfo>(&answer).expect("the body of the answer")
    };
    let place = async |node: Option<&str>| {
        let node = node.map(String::from);
        ask(
            Method::PUT,
            serde_json::to_vec(&SpeechPlace { node }).unwrap(),
        )
        .await
    };
    assert_eq!(ask(Method::GET, vec![]).await.state, SpeechState::Off);
    // The write ran on that node, which did not save the setting itself.
    let on = place(Some(able)).await;
    assert_eq!(on.node.as_deref(), Some(able));
    assert_ne!(on.state, SpeechState::Off);
    assert_eq!(ask(Method::GET, vec![]).await.state, SpeechState::Off);
    let off = place(None).await;
    assert_eq!((off.state, off.node), (SpeechState::Off, None));
}
