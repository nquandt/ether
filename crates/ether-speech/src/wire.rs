//! What the node and the engine process say to each other.
//!
//! The node writes frames: one byte for the kind, the number of the
//! dictation (u32, little endian), the length (u32, little endian) and the
//! audio. The engine answers with one JSON object per line. The node ignores
//! a line that is not one, because a library may print to the same output.

use std::io::{self, Read, Write};

use serde::{Deserialize, Serialize};

/// The longest frame, in bytes.
pub const MAX_FRAME: usize = 1 << 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// A new dictation.
    Open = 1,
    /// More audio of a dictation.
    Audio = 2,
    /// No more audio comes: finish the text.
    End = 3,
    /// Nobody wants the text any more.
    Drop = 4,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Frame {
    pub kind: Kind,
    pub dictation: u32,
    pub audio: Vec<u8>,
}

pub fn encode(kind: Kind, dictation: u32, audio: &[u8]) -> Vec<u8> {
    let mut b = Vec::with_capacity(9 + audio.len());
    b.push(kind as u8);
    b.extend(dictation.to_le_bytes());
    b.extend((audio.len() as u32).to_le_bytes());
    b.extend(audio);
    b
}

/// The next frame; `None` when the node closed the pipe.
pub fn read(from: &mut impl Read) -> io::Result<Option<Frame>> {
    let mut head = [0u8; 9];
    if from.read(&mut head[..1])? == 0 {
        return Ok(None);
    }
    from.read_exact(&mut head[1..])?;
    let bad = |m: &str| io::Error::new(io::ErrorKind::InvalidData, m.to_string());
    let kind = match head[0] {
        1 => Kind::Open,
        2 => Kind::Audio,
        3 => Kind::End,
        4 => Kind::Drop,
        _ => return Err(bad("unknown frame")),
    };
    let num = |b: &[u8]| u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
    let len = num(&head[5..]) as usize;
    if len > MAX_FRAME || !len.is_multiple_of(2) {
        return Err(bad("wrong frame length"));
    }
    let mut audio = vec![0; len];
    from.read_exact(&mut audio)?;
    Ok(Some(Frame {
        kind,
        dictation: num(&head[1..]),
        audio,
    }))
}

pub fn samples(audio: &[u8]) -> Vec<i16> {
    audio
        .as_chunks()
        .0
        .iter()
        .map(|b| i16::from_le_bytes(*b))
        .collect()
}

/// What the engine tells the node.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "is", rename_all = "snake_case")]
pub enum Event {
    /// The model is loaded.
    Ready,
    /// The engine cannot run.
    Failed { why: String },
    /// Text that does not change any more. It covers the audio up to sample
    /// `settled`. The text can be empty (a pause, or a noise).
    Final {
        dictation: u32,
        settled: u64,
        text: String,
    },
    /// The text of the phrase that goes on now. It replaces the last one.
    Partial { dictation: u32, text: String },
    /// All audio of a dictation that ended is text now.
    Ended { dictation: u32 },
}

pub fn write(to: &mut impl Write, event: &Event) -> io::Result<()> {
    let mut line = serde_json::to_vec(event).map_err(io::Error::other)?;
    line.push(b'\n');
    to.write_all(&line)?;
    to.flush()
}

/// The event in a line, if it is one.
pub fn event(line: &str) -> Option<Event> {
    serde_json::from_str(line.trim()).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_frame_comes_back_as_it_was() {
        let mut b = encode(Kind::Open, 7, &[]);
        b.extend(encode(Kind::Audio, 7, &[1, 0, 255, 255]));
        let mut r = b.as_slice();
        assert_eq!(read(&mut r).unwrap().unwrap().kind, Kind::Open);
        let f = read(&mut r).unwrap().unwrap();
        assert_eq!((f.kind, f.dictation), (Kind::Audio, 7));
        assert_eq!(samples(&f.audio), [1, -1]);
        assert_eq!(read(&mut r).unwrap(), None);
    }

    #[test]
    fn a_wrong_frame_is_an_error() {
        assert!(read(&mut [9u8; 9].as_slice()).is_err());
        let odd = encode(Kind::Audio, 1, &[1]);
        assert!(read(&mut odd.as_slice()).is_err());
        let mut long = encode(Kind::Audio, 1, &[]);
        long[5..9].copy_from_slice(&(MAX_FRAME as u32 + 2).to_le_bytes());
        assert!(read(&mut long.as_slice()).is_err());
        assert!(read(&mut [2u8, 0].as_slice()).is_err());
    }

    #[test]
    fn a_line_of_a_library_is_not_an_event() {
        let mut b = vec![];
        write(&mut b, &Event::Ready).unwrap();
        assert_eq!(event(std::str::from_utf8(&b).unwrap()), Some(Event::Ready));
        assert_eq!(event("loading {model}"), None);
        assert_eq!(event(""), None);
    }
}
