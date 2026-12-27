//! An engine with no model, for tests. The audio says its own words: the
//! samples of word 7 have the value 10007, and silence is 0.

use crate::segment::{PAUSE, SHORTEST};
use crate::{Engine, Listener, RATE, Word};

pub struct Fake;

/// The samples of one word; a short dip in the volume follows each one.
const WORD: usize = RATE * 3 / 10;
const DIP: usize = RATE / 50;

pub fn silence(n: usize) -> Vec<i16> {
    vec![0; n]
}

/// Words with no pause between them.
pub fn speech(words: std::ops::Range<i16>) -> Vec<i16> {
    words
        .flat_map(|n| (0..WORD).map(move |i| if i < WORD - DIP { 10_000 + n } else { 1 }))
        .collect()
}

struct Ears {
    loud: usize,
    quiet: usize,
    on: bool,
}

impl Listener for Ears {
    fn hears(&mut self, window: &[i16]) -> bool {
        if window.iter().any(|s| *s != 0) {
            self.loud += window.len();
            self.quiet = 0;
            self.on |= self.loud >= SHORTEST;
        } else {
            self.quiet += window.len();
            if self.quiet >= PAUSE || !self.on {
                self.loud = 0;
                self.on = false;
            }
        }
        self.on
    }

    fn forget(&mut self) {}
}

impl Engine for Fake {
    fn listener(&self) -> Result<Box<dyn Listener>, String> {
        Ok(Box::new(Ears {
            loud: 0,
            quiet: 0,
            on: false,
        }))
    }

    /// A word that is cut in two comes back twice, as with a real model.
    fn words(&self, audio: &[i16]) -> Vec<Word> {
        let mut words: Vec<Word> = vec![];
        let mut last = 0;
        for (i, &s) in audio.iter().enumerate() {
            let word = if s > 10_000 { s - 10_000 } else { 0 };
            if word != 0 && word != last {
                words.push(Word {
                    text: format!("w{word}"),
                    from: i,
                    to: i,
                });
            }
            if word != 0
                && let Some(w) = words.last_mut()
            {
                w.to = i;
            }
            last = word;
        }
        words
    }
}
