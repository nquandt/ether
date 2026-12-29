//! Voice to text: a person speaks into the message box, and the text comes
//! from a model that runs on a node of the deployment.
//!
//! - It is off until an owner turns it on for one node
//!   ([`Deployment::speech_node`]). That node then downloads the engine and
//!   the model (`files.rs`). The settings file of a node has nothing for it.
//! - The engine is a process of its own (`engine.rs`, and the crate
//!   `ether-speech`). It starts with the first dictation, which loads the
//!   model, and stops after [`IDLE_MS`] with no dictation.
//! - The browser sends the audio in small numbered parts. Each answer has the
//!   text that came since the last one. There is no limit on the length of a
//!   dictation: only on the audio that is not text yet ([`AHEAD`]), on the
//!   size of a part, and on the dictations at once.
//! - The audio and the text are in memory only. They are in no log, no audit
//!   record and no store. The text becomes a message only when the person
//!   sends it.
//! - Another node passes these requests to the node with the engine
//!   ([`elsewhere`], [`forwards`]), and this crate asks that node ([`Nodes`]).
//!
//! `ether` makes one [`Dictations`] and gives it to the router of [`routes`].
//!
//! A pass that corrects the text (with a model, before the message goes)
//! would belong in the web app, on the text of a whole dictation: here the
//! text is raw. There is none.
//!
//! [`Deployment::speech_node`]: ether_data::types::Deployment::speech_node

mod api;
mod engine;
mod files;
mod nodes;
mod speech;
#[cfg(feature = "testing")]
pub mod testing;

pub use api::{
    Dictated, Have, NewDictation, Part, Piece, SpeechInfo, SpeechNode, SpeechPlace, SpeechState,
    routes,
};
pub use nodes::Nodes;

use std::ffi::OsString;
use std::path::Path;
use std::sync::Arc;

use ether_core::Core;
use ether_http::{Fail, Gate, HasGate};
use ether_speech::wire::{Event, MAX_FRAME};
use ether_speech::{RATE, sherpa};

use speech::Speech;

/// A node that can run the speech engine, and takes these requests.
pub const CAP_SPEECH: &str = "speech/1";

/// The largest part of audio in one request: 2 seconds.
pub const MAX_PART: usize = 2 * 2 * RATE;
/// The most audio, in samples, that a dictation may be ahead of its text.
/// The node takes no more until the engine has caught up.
pub const AHEAD: u64 = 120 * RATE as u64;
/// A dictation with no request for this long goes.
pub const SILENT_MS: u64 = 2 * 60 * 1000;
/// The engine stops this long after the last dictation.
pub const IDLE_MS: u64 = 5 * 60 * 1000;

const _: () = assert!(MAX_PART <= MAX_FRAME);

/// The state of the routes: the engine of this node with its dictations, and
/// what they need of the node.
pub struct Dictations {
    core: Arc<Core>,
    gate: Arc<Gate>,
    nodes: Arc<dyn Nodes>,
    speech: Arc<Speech>,
}

impl Dictations {
    /// `gate` is the one of the node. `container` as in [`supported`].
    pub fn new(
        core: Arc<Core>,
        gate: Arc<Gate>,
        nodes: Arc<dyn Nodes>,
        container: bool,
    ) -> Arc<Dictations> {
        let speech = Arc::new(Speech::new(core.data_dir.clone(), container));
        Arc::new(Dictations {
            core,
            gate,
            nodes,
            speech,
        })
    }

    /// Runs `command` in place of the engine, and downloads nothing. For
    /// tests.
    pub fn set_command(&self, command: Vec<OsString>) {
        self.speech.set_command(command);
    }

    /// Whether an engine process runs now, and has its model.
    pub fn loaded(&self) -> bool {
        self.speech.loaded()
    }

    /// Ends the dictations that nobody uses, and the engine after the last.
    /// It runs by itself while an engine runs; a test that moves the clock
    /// calls it.
    pub fn sweep(&self) {
        self.speech.sweep(self.core.now());
    }
}

impl HasGate for Dictations {
    fn gate(&self) -> &Gate {
        &self.gate
    }
}

/// Whether this computer can run the engine. `container`: the node runs in a
/// container, where its disk and its memory are small and do not stay. It
/// offers no engine there.
pub fn supported(container: bool) -> bool {
    files::here(container).is_some()
}

// ---- Where the engine is ----

/// The path of the setting.
const SPEECH: &str = "/speech";
/// The paths of the dictations.
const DICTATIONS: &str = "/speech/dictations";

/// The node of the engine, from the settings.
async fn chosen(core: &Core) -> Result<Option<String>, Fail> {
    Ok(core.deployment().await?.and_then(|d| d.speech_node))
}

/// The other node that serves the request at `path` (under `/api/v1`): the
/// one with the engine takes every dictation.
pub async fn elsewhere(core: &Core, path: &str) -> Option<String> {
    if !path.starts_with(DICTATIONS) {
        return None;
    }
    let node = chosen(core).await.ok().flatten()?;
    (node != core.node_id).then_some(node)
}

/// Whether a request for this node may come from another one, whoever leads
/// the deployment space.
pub fn forwards(uri: &str) -> bool {
    uri == SPEECH || uri.starts_with(DICTATIONS)
}

/// `ether speech-engine`: the engine process. It ends when the node closes
/// its input.
pub fn run_engine(dir: &Path, threads: usize) -> Result<(), String> {
    let mut out = std::io::stdout();
    match sherpa::Sherpa::load(dir, threads) {
        Ok(e) => ether_speech::serve::serve(&e, std::io::stdin(), out),
        Err(why) => {
            let failed = Event::Failed { why: why.clone() };
            let _ = ether_speech::wire::write(&mut out, &failed);
            Err(why)
        }
    }
}
