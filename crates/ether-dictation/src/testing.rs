//! For tests only (the feature `testing`): the fake engine, and what each
//! implementation of [`Nodes`] must do. The tests of `ether-e2e` use both with
//! real nodes, so they are here and not in `tests/`.

use std::ffi::OsString;

use axum::http::Method;
use ether_speech::{fake::Fake, serve};

use crate::{Nodes, SPEECH, SpeechInfo, SpeechPlace, SpeechState};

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

/// The deployment that [`nodes_contract`] needs. Voice to text is off in it.
pub struct World {
    /// A node that can run the engine.
    pub able: String,
    /// A node that answers, and cannot run it.
    pub unable: String,
    /// The ID of a node that is not there.
    pub gone: String,
    /// The session credentials of an owner and of a member.
    pub owner: String,
    pub member: String,
}

/// Checks each promise of [`Nodes`]. It fails at the first one that `nodes`
/// does not keep.
pub async fn nodes_contract(nodes: &dyn Nodes, w: &World) {
    let ask = async |node: &str, how: Method, body: Vec<u8>, proof: &str| {
        let answer = nodes.ask(node, how, SPEECH, body, proof.into()).await?;
        Some(serde_json::from_slice::<SpeechInfo>(&answer).expect("the body of the answer"))
    };
    let state = async |node: &str, proof: &str| ask(node, Method::GET, vec![], proof).await;
    let place = async |node: Option<&String>, proof: &str| {
        let body = SpeechPlace {
            node: node.cloned(),
        };
        let body = serde_json::to_vec(&body).unwrap();
        ask(&w.able, Method::PUT, body, proof).await
    };

    assert!(nodes.can(&w.able).await, "the node can run the engine");
    for (node, why) in [
        (w.unable.as_str(), "it has no engine"),
        (&w.gone, "it is not there"),
        ("no-node", "it is no ID"),
    ] {
        assert!(!nodes.can(node).await, "can: {why}");
        assert!(state(node, &w.owner).await.is_none(), "ask: {why}");
    }

    // The node checks who asks, and what this person may do.
    for proof in [&w.owner, &w.member] {
        assert_eq!(state(&w.able, proof).await.unwrap().state, SpeechState::Off);
    }
    for proof in ["", "no-session"] {
        assert!(state(&w.able, proof).await.is_none(), "nobody is signed in");
    }
    assert!(place(Some(&w.able), &w.member).await.is_none(), "no owner");

    // The write ran on that node, which did not save the setting itself.
    let on = place(Some(&w.able), &w.owner).await.unwrap();
    assert_eq!(on.node.as_ref(), Some(&w.able));
    assert_ne!(on.state, SpeechState::Off);
    assert_eq!(
        state(&w.able, &w.owner).await.unwrap().state,
        SpeechState::Off
    );
    let off = place(None, &w.owner).await.unwrap();
    assert_eq!((off.state, off.node), (SpeechState::Off, None));
}
