//! The engine process: reads frames, turns audio into text, writes events.
//!
//! The model works on one phrase at a time. Phrases that ended go before
//! guesses, and the dictations take turns. A guess waits longer when the
//! model is slow, so guesses do not fill a slow computer.

use std::io::{Read, Write};
use std::sync::mpsc;
use std::time::Instant;

use crate::Engine;
use crate::segment::{Dictation, Need};
use crate::wire::{self, Event, Frame, Kind};

/// Guesses take at most one part in this many of the time.
const GUESS_SHARE: u32 = 4;

/// Serves until the node closes the pipe or `output` breaks.
pub fn serve(
    engine: &dyn Engine,
    mut input: impl Read + Send + 'static,
    mut output: impl Write,
) -> Result<(), String> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        while let Ok(Some(f)) = wire::read(&mut input) {
            if tx.send(f).is_err() {
                break;
            }
        }
    });
    let gone = |e: std::io::Error| e.to_string();
    wire::write(&mut output, &Event::Ready).map_err(gone)?;
    let mut all: Vec<Dictation> = vec![];
    let mut out = vec![];
    let mut next_guess = Instant::now();
    loop {
        let need = next(&all);
        let first = match need {
            Some((Need::Final, _)) => None,
            // A guess that must wait: more audio may come first.
            Some((Need::Guess, _)) => {
                match rx.recv_timeout(next_guess.saturating_duration_since(Instant::now())) {
                    Ok(f) => Some(f),
                    Err(mpsc::RecvTimeoutError::Timeout) => None,
                    Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(()),
                }
            }
            None => match rx.recv() {
                Ok(f) => Some(f),
                Err(_) => return Ok(()),
            },
        };
        let news = first.is_some();
        if let Some(f) = first {
            take(engine, &mut all, f)?;
        }
        loop {
            match rx.try_recv() {
                Ok(f) => take(engine, &mut all, f)?,
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => return Ok(()),
            }
        }
        for d in &mut all {
            d.listen(&mut out);
        }
        if let Some((need, i)) = next(&all)
            && (need == Need::Final || !news || Instant::now() >= next_guess)
        {
            let t = Instant::now();
            let mut d = all.remove(i);
            d.work(engine, &mut out);
            // To the back: the next one is another dictation.
            all.push(d);
            if need == Need::Guess {
                next_guess = Instant::now() + t.elapsed() * (GUESS_SHARE - 1);
            }
        }
        all.retain(|d| {
            if d.done() {
                out.push(Event::Ended { dictation: d.id() });
            }
            !d.done()
        });
        for e in out.drain(..) {
            wire::write(&mut output, &e).map_err(gone)?;
        }
    }
}

/// The dictation that is next, and what it needs.
fn next(all: &[Dictation]) -> Option<(Need, usize)> {
    all.iter()
        .enumerate()
        .filter_map(|(i, d)| d.need().map(|n| (n, i)))
        .min()
}

fn take(engine: &dyn Engine, all: &mut Vec<Dictation>, f: Frame) -> Result<(), String> {
    let known = all.iter_mut().find(|d| d.id() == f.dictation);
    match (f.kind, known) {
        (Kind::Open, None) => all.push(Dictation::new(f.dictation, engine.listener()?)),
        (Kind::Audio, Some(d)) => d.push(&wire::samples(&f.audio)),
        (Kind::End, Some(d)) => d.finish(),
        (Kind::Drop, _) => all.retain(|d| d.id() != f.dictation),
        // A dictation that ended or was dropped.
        _ => {}
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::{Fake, silence, speech};

    fn bytes(a: &[i16]) -> Vec<u8> {
        a.iter().flat_map(|s| s.to_le_bytes()).collect()
    }

    /// Gives what it has, then waits until `closed`: a pipe that stays open.
    struct Pipe(std::io::Cursor<Vec<u8>>, mpsc::Receiver<()>);

    impl Read for Pipe {
        fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
            match self.0.read(b)? {
                0 => {
                    let _ = self.1.recv();
                    Ok(0)
                }
                n => Ok(n),
            }
        }
    }

    /// Collects the events and closes the pipe when `left` dictations ended.
    struct Sink {
        events: Vec<Event>,
        left: usize,
        close: Option<mpsc::Sender<()>>,
    }

    impl Write for Sink {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            let e = wire::event(std::str::from_utf8(b).unwrap()).unwrap();
            if matches!(e, Event::Ended { .. }) {
                self.left -= 1;
            }
            self.events.push(e);
            if self.left == 0 {
                self.close = None;
            }
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn two_dictations_at_once_each_get_their_own_text() {
        let one = [silence(4000), speech(1..80)].concat();
        let two = [speech(100..140), silence(16_000), speech(140..160)].concat();
        let mut input = wire::encode(Kind::Open, 1, &[]);
        input.extend(wire::encode(Kind::Open, 2, &[]));
        input.extend(wire::encode(Kind::Open, 3, &[]));
        input.extend(wire::encode(Kind::Drop, 3, &[]));
        for i in 0..one.len().max(two.len()).div_ceil(8000) {
            for (n, a) in [(1, &one), (2, &two), (3, &two)] {
                let c = a.chunks(8000).nth(i).unwrap_or_default();
                input.extend(wire::encode(Kind::Audio, n, &bytes(c)));
            }
        }
        input.extend(wire::encode(Kind::End, 1, &[]));
        input.extend(wire::encode(Kind::End, 2, &[]));
        let (tx, rx) = mpsc::channel();
        let mut sink = Sink {
            events: vec![],
            left: 2,
            close: Some(tx),
        };
        serve(&Fake, Pipe(std::io::Cursor::new(input), rx), &mut sink).unwrap();
        let text = |n: u32| {
            let all: Vec<_> = sink
                .events
                .iter()
                .filter_map(|e| match e {
                    Event::Final {
                        dictation, text, ..
                    } if *dictation == n && !text.is_empty() => Some(text.as_str()),
                    _ => None,
                })
                .collect();
            all.join(" ")
        };
        let want =
            |r: std::ops::Range<i16>| r.map(|n| format!("w{n}")).collect::<Vec<_>>().join(" ");
        assert_eq!(sink.events[0], Event::Ready);
        assert_eq!(text(1), want(1..80));
        assert_eq!(text(2), want(100..160));
        assert_eq!(text(3), "");
    }
}
