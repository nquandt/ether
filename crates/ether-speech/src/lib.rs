//! Speech to text, in a process of its own.
//!
//! The node starts this as a child (`ether speech-engine`) and speaks to it
//! over its standard input and output (`wire`). The child holds the model.
//! It finds the pauses in each dictation and turns the audio between them
//! into text (`segment`). A crash in the speech library ends the child, not
//! the node. Audio and text are in memory only, and the child writes nothing
//! to a file or a log.

#[cfg(feature = "fake")]
pub mod fake;
pub mod segment;
pub mod serve;
pub mod sherpa;
pub mod wire;

/// Samples per second. The audio is mono, 16-bit, little endian.
pub const RATE: usize = 16_000;

/// One word and the samples of the audio where it is.
#[derive(Clone, Debug, PartialEq)]
pub struct Word {
    pub text: String,
    pub from: usize,
    pub to: usize,
}

/// A speech engine: a model that turns audio into words, and one that hears
/// whether somebody speaks.
pub trait Engine {
    fn listener(&self) -> Result<Box<dyn Listener>, String>;
    fn words(&self, audio: &[i16]) -> Vec<Word>;
}

/// Hears whether somebody speaks, one window of audio after the other.
pub trait Listener {
    /// Whether there is speech after this window of `segment::WINDOW`
    /// samples. It goes on after a word for `segment::PAUSE` samples.
    fn hears(&mut self, window: &[i16]) -> bool;
    /// Forgets the audio of a speech that goes on, to keep the memory small.
    fn forget(&mut self);
}

/// The words as text.
pub fn text(words: &[Word]) -> String {
    let words: Vec<&str> = words.iter().map(|w| w.text.as_str()).collect();
    words.join(" ")
}
