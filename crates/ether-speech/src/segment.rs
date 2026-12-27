//! One dictation: its audio, the pauses in it, and what is next to turn into
//! text.
//!
//! A phrase ends at a pause and becomes text as a whole. While it goes on,
//! its text so far is a guess that the next one replaces. A phrase with no
//! pause is cut after `LONGEST`, between two words that the model found. The
//! words before the cut are final. The model reads the audio around the cut
//! again, because it needs the words before to hear the ones after; of that
//! reading, only the words after the cut count. So no word is lost and none
//! comes twice.

use std::collections::VecDeque;

use crate::wire::Event;
use crate::{Engine, Listener, RATE, Word, text};

/// The samples that the listener hears at once.
pub const WINDOW: usize = 512;
/// So much silence ends a phrase.
pub const PAUSE: usize = RATE * 6 / 10;
/// Speech this long, and not less, starts a phrase.
pub const SHORTEST: usize = RATE / 4;
/// Audio before and after a phrase that goes to the model with it.
const EDGE: usize = RATE / 5;
/// The speech began this long before the listener was sure of it.
const BEFORE: usize = 2 * WINDOW + SHORTEST + EDGE;
/// The most audio that goes to the model at once.
pub const LONGEST: usize = RATE * 16;
/// The audio before a cut that the model hears again.
const AGAIN: usize = RATE * 2;
/// Where [`hear`] begins, in samples.
const LATER: [usize; 3] = [0, RATE / 4, RATE / 2];
/// New audio that a guess waits for, at least.
const GUESS: usize = RATE;

/// Audio between two pauses, in samples from the start of the dictation.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Phrase {
    from: u64,
    /// The words before this are text already.
    new: u64,
    /// `None`: the person still speaks.
    to: Option<u64>,
}

pub struct Dictation {
    id: u32,
    listener: Box<dyn Listener>,
    /// The audio from `base` on; the audio before it is text already.
    audio: Vec<i16>,
    base: u64,
    /// The listener heard the audio up to here.
    heard: u64,
    /// No phrase begins before this: the end of the last one.
    floor: u64,
    phrases: VecDeque<Phrase>,
    settled: u64,
    ending: bool,
    /// The end of the audio of the last guess, and the guess.
    guessed: u64,
    guess: String,
}

/// What a dictation needs from the model.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Need {
    /// A phrase ended, or is too long.
    Final,
    /// A phrase goes on.
    Guess,
}

impl Dictation {
    pub fn new(id: u32, listener: Box<dyn Listener>) -> Dictation {
        Dictation {
            id,
            listener,
            audio: vec![],
            base: 0,
            heard: 0,
            floor: 0,
            phrases: VecDeque::new(),
            settled: 0,
            ending: false,
            guessed: 0,
            guess: String::new(),
        }
    }

    pub fn id(&self) -> u32 {
        self.id
    }

    fn end(&self) -> u64 {
        self.base + self.audio.len() as u64
    }

    fn part(&self, from: u64, to: u64) -> &[i16] {
        &self.audio[(from - self.base) as usize..(to - self.base) as usize]
    }

    /// More audio.
    pub fn push(&mut self, samples: &[i16]) {
        if !self.ending {
            self.audio.extend(samples);
        }
    }

    /// No more audio comes.
    pub fn finish(&mut self) {
        self.ending = true;
    }

    /// Hears the new audio and finds the phrases in it. Says how much audio
    /// needs no text.
    pub fn listen(&mut self, out: &mut Vec<Event>) {
        while self.heard + WINDOW as u64 <= self.end() {
            let to = self.heard + WINDOW as u64;
            let window = &self.audio[(self.heard - self.base) as usize..(to - self.base) as usize];
            let speech = self.listener.hears(window);
            self.heard = to;
            let open = self.phrases.back().is_some_and(|p| p.to.is_none());
            if speech && !open {
                let from = to.saturating_sub(BEFORE as u64).max(self.floor);
                self.phrases.push_back(Phrase {
                    from,
                    new: from,
                    to: None,
                });
                self.guessed = from;
            } else if !speech && open {
                self.close(to - (PAUSE - EDGE) as u64);
            }
        }
        if self.ending && self.phrases.back().is_some_and(|p| p.to.is_none()) {
            self.close(self.end());
        }
        if self.phrases.is_empty() {
            let to = if self.ending {
                self.end()
            } else {
                self.heard.saturating_sub(BEFORE as u64)
            };
            if to >= self.settled + RATE as u64 / 2 {
                self.settle(to, to, String::new(), out);
            }
        }
    }

    fn close(&mut self, to: u64) {
        if let Some(p) = self.phrases.back_mut() {
            let to = to.max(p.from);
            p.to = Some(to);
            self.floor = to;
        }
    }

    pub fn need(&self) -> Option<Need> {
        let p = self.phrases.front()?;
        if p.to.is_some() || self.heard - p.from >= LONGEST as u64 {
            Some(Need::Final)
        } else if self.heard >= self.guessed + GUESS as u64 {
            Some(Need::Guess)
        } else {
            None
        }
    }

    /// Turns the next audio into text.
    pub fn work(&mut self, engine: &dyn Engine, out: &mut Vec<Event>) {
        let (Some(need), Some(&p)) = (self.need(), self.phrases.front()) else {
            return;
        };
        let to = p.to.unwrap_or(self.heard);
        if need == Need::Guess {
            let words = self.words(engine, p, to);
            self.guessed = to;
            self.say(text(&words), out);
            return;
        }
        if to - p.from <= LONGEST as u64 && p.to.is_some() {
            let words = self.words(engine, p, to);
            self.phrases.pop_front();
            self.settle(to, to, text(&words), out);
            return;
        }
        let end = p.from + LONGEST as u64;
        let words = self.words(engine, p, end);
        let (n, at) = cut(&words, LONGEST);
        let new = p.from + at as u64;
        // From the start of a word.
        let from = words[..n]
            .iter()
            .map(|w| p.from + w.from as u64)
            .find(|&w| w + AGAIN as u64 >= new)
            .unwrap_or(new);
        self.phrases[0].from = from;
        self.phrases[0].new = new;
        self.guessed = end;
        if self.phrases.len() == 1 && p.to.is_none() {
            self.floor = new;
            self.listener.forget();
        }
        self.settle(new, from, text(&words[..n]), out);
        self.say(text(&words[n..]), out);
    }

    /// The words of `p` up to `to` that are not text yet.
    fn words(&self, engine: &dyn Engine, p: Phrase, to: u64) -> Vec<Word> {
        let mut words = hear(engine, self.part(p.from, to));
        words.retain(|w| p.from + w.from as u64 >= p.new);
        words
    }

    fn say(&mut self, guess: String, out: &mut Vec<Event>) {
        if self.guess != guess {
            self.guess = guess.clone();
            out.push(Event::Partial {
                dictation: self.id,
                text: guess,
            });
        }
    }

    /// The audio up to `to` is text. The audio from `keep` on stays.
    fn settle(&mut self, to: u64, keep: u64, text: String, out: &mut Vec<Event>) {
        if !text.is_empty() {
            self.guess.clear();
        } else {
            self.say(String::new(), out);
        }
        self.settled = to;
        out.push(Event::Final {
            dictation: self.id,
            settled: to,
            text,
        });
        self.audio.drain(..(keep - self.base) as usize);
        self.base = keep;
    }

    /// All audio is text and no more comes.
    pub fn done(&self) -> bool {
        self.ending && self.phrases.is_empty()
    }
}

/// What the model hears in `part`. Now and then it hears nothing at all in
/// clear speech that begins in a sentence; a moment later in, it does.
pub fn hear(engine: &dyn Engine, part: &[i16]) -> Vec<Word> {
    for skip in LATER {
        if part.len() < skip + RATE {
            break;
        }
        let mut words = engine.words(&part[skip..]);
        if !words.is_empty() {
            for w in &mut words {
                w.from += skip;
                w.to += skip;
            }
            return words;
        }
    }
    vec![]
}

/// Where to cut audio of `n` samples that has no pause: how many words come
/// before the cut, and its sample. Of the words in the later part, it takes
/// the one that begins the longest after the word before it: a next reading
/// may put a word a little earlier or later.
pub fn cut(words: &[Word], n: usize) -> (usize, usize) {
    let best = |from: usize, to: usize| {
        (1..words.len())
            .filter(|&i| words[i].from >= from && words[i].from <= to)
            .max_by_key(|&i| words[i].from - words[i - 1].from)
            .map(|i| (i, words[i - 1].from.midpoint(words[i].from)))
    };
    best(n / 2, n * 9 / 10)
        .or_else(|| best(1, n))
        // One word or none, for a long time: this is not speech.
        .unwrap_or((words.len(), n))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::{Fake, silence, speech};

    /// Runs `parts` through a dictation, as fast as they come, and gives the
    /// final texts and all events.
    fn dictate(parts: &[Vec<i16>], chunk: usize) -> (Vec<String>, Vec<Event>) {
        let mut d = Dictation::new(1, Fake.listener().unwrap());
        let mut out = vec![];
        for c in parts.concat().chunks(chunk) {
            d.push(c);
            d.listen(&mut out);
            while d.need().is_some() {
                d.work(&Fake, &mut out);
            }
        }
        d.finish();
        d.listen(&mut out);
        while d.need().is_some() {
            d.work(&Fake, &mut out);
        }
        assert!(d.done());
        let finals = out
            .iter()
            .filter_map(|e| match e {
                Event::Final { text, .. } if !text.is_empty() => Some(text.clone()),
                _ => None,
            })
            .collect();
        (finals, out)
    }

    fn numbers(r: std::ops::Range<i16>) -> String {
        r.map(|n| format!("w{n}")).collect::<Vec<_>>().join(" ")
    }

    #[test]
    fn a_pause_ends_a_phrase() {
        let parts = [
            silence(RATE),
            speech(1..5),
            silence(RATE),
            speech(5..9),
            silence(RATE / 5),
            speech(9..11),
        ];
        let (finals, _) = dictate(&parts, 8000);
        assert_eq!(finals, [numbers(1..5), numbers(5..11)]);
    }

    #[test]
    fn a_phrase_with_no_pause_is_cut_between_two_words() {
        for chunk in [1600, 8000, 32_000, RATE * 60] {
            let (finals, _) = dictate(&[speech(1..200)], chunk);
            assert!(finals.len() > 3, "{}", finals.len());
            assert_eq!(finals.join(" "), numbers(1..200));
        }
    }

    #[test]
    fn the_text_so_far_comes_while_the_person_speaks() {
        let (_, events) = dictate(&[speech(1..20)], 8000);
        let guesses: Vec<_> = events
            .iter()
            .filter_map(|e| match e {
                Event::Partial { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert!(guesses.len() > 2);
        assert!(guesses[0].starts_with("w1"));
        assert!(guesses[1].starts_with(guesses[0]));
    }

    #[test]
    fn the_settled_audio_covers_all_of_it_and_only_grows() {
        let parts = [silence(RATE * 3), speech(1..60), silence(RATE * 2)];
        let all = parts.concat().len() as u64;
        let (_, events) = dictate(&parts, 4000);
        let settled: Vec<u64> = events
            .iter()
            .filter_map(|e| match e {
                Event::Final { settled, .. } => Some(*settled),
                _ => None,
            })
            .collect();
        assert!(settled.windows(2).all(|w| w[0] <= w[1]));
        assert!(all - settled.last().unwrap() < RATE as u64 / 2 + 1);
    }

    #[test]
    fn a_dictation_keeps_only_the_audio_that_is_not_text() {
        let mut d = Dictation::new(1, Fake.listener().unwrap());
        let mut out = vec![];
        let long = speech(1..4000);
        for c in long.chunks(8000) {
            d.push(c);
            d.listen(&mut out);
            while d.need().is_some() {
                d.work(&Fake, &mut out);
            }
            assert!(d.audio.len() <= LONGEST + 8000 + WINDOW);
        }
    }

    /// Hears nothing in audio that begins in a word.
    struct Deaf;
    impl Engine for Deaf {
        fn listener(&self) -> Result<Box<dyn Listener>, String> {
            Fake.listener()
        }
        fn words(&self, audio: &[i16]) -> Vec<Word> {
            if audio[0] > 1 {
                return vec![];
            }
            Fake.words(audio)
        }
    }

    #[test]
    fn audio_that_the_model_does_not_hear_is_read_from_a_little_later() {
        let audio = [vec![5; RATE / 8], silence(RATE), speech(1..4)].concat();
        assert!(Deaf.words(&audio).is_empty());
        let words = hear(&Deaf, &audio);
        assert_eq!(text(&words), numbers(1..4));
        assert_eq!(words, Fake.words(&audio));
        // Noise stays without a word.
        assert!(hear(&Deaf, &vec![5; RATE * 3]).is_empty());
    }

    #[test]
    fn a_long_noise_with_no_word_does_not_stay() {
        assert_eq!(cut(&[], LONGEST), (0, LONGEST));
        let one = Word {
            text: "hm".into(),
            from: 0,
            to: 100,
        };
        assert_eq!(cut(&[one], LONGEST), (1, LONGEST));
    }
}
