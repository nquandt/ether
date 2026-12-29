//! What the background process of a local session and its windows say to
//! each other, and the records of the sessions that run on this computer.
//! See [`crate::chat_holder`] and [`crate::chat_window`].
//!
//! They talk on a local socket that only this user can open, in frames: a
//! kind (1 byte), a length (4 bytes, big end first) and that many bytes.
//! A connection starts with one [`Ask`]. The two ends can be of different
//! versions of Ether, because a session runs on while `ether` is updated:
//!
//! - the frame, [`Ask`], [`Status`] and [`End`] only get new fields, never
//!   other ones, so a list and a kill always work;
//! - an unknown kind of frame is skipped;
//! - a change that breaks a window makes [`VERSION`] higher. The background
//!   process then refuses the window with a line that says what to do.

use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

/// The version of what a window and its background process say.
pub const VERSION: u32 = 1;
/// The longest frame.
const MOST: usize = 1 << 20;
/// How long a background process has to say what it does.
const ANSWER: Duration = Duration::from_secs(5);

/// The first frame: what the other end wants.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ask {
    pub version: u32,
    #[serde(rename = "do")]
    pub what: What,
    /// The size of the window, for `attach`.
    #[serde(default)]
    pub cols: u16,
    #[serde(default)]
    pub rows: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum What {
    /// Be the window of the session.
    Attach,
    /// One [`Status`].
    Status,
    /// End the session; the [`End`] comes when that is done.
    Kill,
    /// Of a newer version.
    #[serde(other)]
    Unknown,
}

/// A session that runs, as its background process tells it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Status {
    pub id: String,
    /// The first message of the person.
    #[serde(default)]
    pub title: Option<String>,
    pub folder: String,
    #[serde(default)]
    pub working: bool,
    /// It has an open question.
    #[serde(default)]
    pub asks: bool,
    #[serde(default)]
    pub window: bool,
    /// When it started, in milliseconds.
    pub since: u64,
    #[serde(default)]
    pub thread: Option<String>,
    /// The version of Ether that it runs with.
    #[serde(default)]
    pub ether: String,
}

/// The last frame to a window: why there is no more.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct End {
    pub why: Why,
    /// Lines for the person.
    #[serde(default)]
    pub text: Vec<String>,
    /// The session ended with an error.
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Why {
    /// The session ended.
    Ended,
    /// It goes on without a window.
    Detached,
    /// Another window has it now.
    Taken,
    /// The background process does not do what was asked.
    Refused,
    #[serde(other)]
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Frame {
    Ask(Ask),
    /// What the person types.
    Input(Vec<u8>),
    Size {
        cols: u16,
        rows: u16,
    },
    /// The person closes the window.
    Detach,
    Output(Vec<u8>),
    Status(Status),
    End(End),
}

fn json(v: &impl Serialize) -> Vec<u8> {
    serde_json::to_vec(v).expect("plain values")
}

impl Frame {
    fn parts(self) -> (u8, Vec<u8>) {
        match self {
            Frame::Ask(a) => (1, json(&a)),
            Frame::Input(b) => (2, b),
            Frame::Size { cols, rows } => (3, [cols.to_be_bytes(), rows.to_be_bytes()].concat()),
            Frame::Detach => (4, Vec::new()),
            Frame::Output(b) => (5, b),
            Frame::Status(s) => (6, json(&s)),
            Frame::End(e) => (7, json(&e)),
        }
    }

    /// None: a kind that this version does not know.
    fn of(kind: u8, b: Vec<u8>) -> io::Result<Option<Frame>> {
        let bad = |e: serde_json::Error| io::Error::new(io::ErrorKind::InvalidData, e);
        Ok(Some(match kind {
            1 => Frame::Ask(serde_json::from_slice(&b).map_err(bad)?),
            2 => Frame::Input(b),
            3 => match b[..] {
                [a, b, c, d, ..] => Frame::Size {
                    cols: u16::from_be_bytes([a, b]),
                    rows: u16::from_be_bytes([c, d]),
                },
                _ => return Err(io::ErrorKind::InvalidData.into()),
            },
            4 => Frame::Detach,
            5 => Frame::Output(b),
            6 => Frame::Status(serde_json::from_slice(&b).map_err(bad)?),
            7 => Frame::End(serde_json::from_slice(&b).map_err(bad)?),
            _ => return Ok(None),
        }))
    }
}

pub async fn write(to: &mut (impl AsyncWrite + Unpin), f: Frame) -> io::Result<()> {
    let (kind, body) = f.parts();
    // Bytes of a terminal can be cut anywhere, and the rest is short.
    let mut pieces = body.chunks(MOST);
    let mut next = Some(pieces.next().unwrap_or_default());
    while let Some(p) = next {
        let mut out = Vec::with_capacity(5 + p.len());
        out.push(kind);
        out.extend_from_slice(&(p.len() as u32).to_be_bytes());
        out.extend_from_slice(p);
        to.write_all(&out).await?;
        next = pieces.next();
    }
    to.flush().await
}

/// The next frame. None: the other end is gone.
pub async fn read(from: &mut (impl AsyncRead + Unpin)) -> io::Result<Option<Frame>> {
    loop {
        let mut head = [0; 5];
        match from.read_exact(&mut head).await {
            Ok(_) => {}
            // A pipe whose other end is gone says "broken".
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::UnexpectedEof
                        | io::ErrorKind::BrokenPipe
                        | io::ErrorKind::ConnectionReset
                ) =>
            {
                return Ok(None);
            }
            Err(e) => return Err(e),
        }
        let len = u32::from_be_bytes([head[1], head[2], head[3], head[4]]) as usize;
        if len > MOST {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "a frame is too long",
            ));
        }
        let mut body = vec![0; len];
        from.read_exact(&mut body).await?;
        if let Some(f) = Frame::of(head[0], body)? {
            return Ok(Some(f));
        }
    }
}

// ---- Records ----

/// A session that runs on this computer: a private file in [`folder`]. It
/// only says where the background process listens. Whether that is there, and
/// what it does, comes from the process itself.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Record {
    pub id: String,
    /// The local socket.
    pub address: String,
    /// The process, for a person who looks at the file.
    pub pid: u32,
}

/// The folder of the records, made if it is not there.
pub fn folder() -> Result<PathBuf, String> {
    let dir = crate::chat::folder()
        .ok_or("this user has no data folder")?
        .join("running");
    ether_os::files::make_private_dir(&dir).map_err(|e| e.to_string())?;
    Ok(dir)
}

/// A new address for a local socket in `dir`.
pub fn new_address(dir: &Path) -> io::Result<String> {
    let file = format!("{}.sock", ether_data::util::random_hex(4));
    let pipe = format!("ether-chat-{}", ether_data::util::random_hex(16));
    ether_os::socket::new_address(dir, &file, &pipe)
}

impl Record {
    /// The process of the session `id` in `dir`.
    pub fn new(dir: &Path, id: String) -> io::Result<Record> {
        Ok(Record {
            address: new_address(dir)?,
            pid: std::process::id(),
            id,
        })
    }

    fn file(&self, dir: &Path) -> PathBuf {
        dir.join(format!("{}.json", self.id))
    }

    pub fn write(&self, dir: &Path) -> io::Result<()> {
        ether_os::files::replace_private(&self.file(dir), &serde_json::to_vec(self)?)
    }

    pub fn remove(&self, dir: &Path) {
        // After a restart the same session has a new process, and a new file.
        let file = self.file(dir);
        let now = std::fs::read(&file).ok();
        if now.and_then(|b| serde_json::from_slice(&b).ok()).as_ref() == Some(self) {
            let _ = std::fs::remove_file(file);
        }
        ether_os::socket::remove(&self.address);
    }
}

/// The records of `dir`, whether their processes are there or not.
pub fn records(dir: &Path) -> Vec<Record> {
    let files = std::fs::read_dir(dir).into_iter().flatten().flatten();
    files
        .filter(|f| f.path().extension().is_some_and(|e| e == "json"))
        .filter_map(|f| serde_json::from_slice(&std::fs::read(f.path()).ok()?).ok())
        .collect()
}

/// Asks the background process of `r` for something. The connection is there
/// for its answer.
pub async fn ask(
    r: &Record,
    what: What,
    (cols, rows): (u16, u16),
) -> io::Result<impl AsyncRead + AsyncWrite + Send + Unpin + use<>> {
    let mut c = ether_os::socket::connect_private(&r.address).await?;
    let ask = Ask {
        version: VERSION,
        what,
        cols,
        rows,
    };
    write(&mut c, Frame::Ask(ask)).await?;
    Ok(c)
}

/// The sessions that run now, the newest first. A record of a process that is
/// gone is removed. One that does not answer has no [`Status`].
pub async fn running(dir: &Path) -> Vec<(Record, Option<Status>)> {
    let all = records(dir).into_iter().map(|r| async move {
        let answer = tokio::time::timeout(ANSWER, async {
            let mut c = ask(&r, What::Status, (0, 0)).await?;
            read(&mut c).await
        });
        match answer.await {
            Ok(Ok(Some(Frame::Status(s)))) => Some((r, Some(s))),
            // Nobody listens, or it ends just now.
            Ok(Err(e)) if gone(&e) => {
                r.remove(dir);
                None
            }
            Ok(Ok(None)) => None,
            _ => Some((r, None)),
        }
    });
    let mut out: Vec<_> = futures_util::future::join_all(all)
        .await
        .into_iter()
        .flatten()
        .collect();
    out.sort_by_key(|(_, s)| std::cmp::Reverse(s.as_ref().map(|s| s.since)));
    out
}

fn gone(e: &io::Error) -> bool {
    matches!(
        e.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_frame_comes_out_as_it_went_in() {
        let (mut a, mut b) = tokio::io::duplex(64);
        let status = Status {
            id: "ab12cd34".into(),
            title: Some("Fix it".into()),
            asks: true,
            since: 5,
            ..Status::default()
        };
        let frames = [
            Frame::Ask(Ask {
                version: VERSION,
                what: What::Attach,
                cols: 120,
                rows: 40,
            }),
            Frame::Input(b"\x1b[A\xff".to_vec()),
            Frame::Size { cols: 300, rows: 1 },
            Frame::Detach,
            Frame::Output(vec![7; 1000]),
            Frame::Status(status),
            Frame::End(End {
                why: Why::Ended,
                text: vec!["Bye".into()],
                error: None,
            }),
        ];
        let all = frames.clone();
        let sent = tokio::spawn(async move {
            for f in all {
                write(&mut a, f).await.unwrap();
            }
        });
        for f in frames {
            assert_eq!(read(&mut b).await.unwrap(), Some(f));
        }
        sent.await.unwrap();
        // The other end is gone.
        assert_eq!(read(&mut b).await.unwrap(), None);
    }

    #[tokio::test]
    async fn long_output_goes_in_pieces() {
        let (mut a, mut b) = tokio::io::duplex(1 << 16);
        let long = vec![b'x'; MOST + 3];
        let out = long.clone();
        let sent = tokio::spawn(async move { write(&mut a, Frame::Output(out)).await });
        let mut got = Vec::new();
        while let Some(Frame::Output(b)) = read(&mut b).await.unwrap() {
            got.extend(b);
        }
        assert_eq!(got.len(), long.len());
        sent.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn a_newer_version_is_no_error() {
        let (mut a, mut b) = tokio::io::duplex(1 << 10);
        // A kind of frame that is not known, and new words and fields.
        a.write_all(b"\x63\0\0\0\x02hi").await.unwrap();
        let ask = br#"{"version":9,"do":"dance","shoes":2}"#;
        a.write_all(&[1, 0, 0, 0, ask.len() as u8]).await.unwrap();
        a.write_all(ask).await.unwrap();
        let Some(Frame::Ask(got)) = read(&mut b).await.unwrap() else {
            panic!("no ask");
        };
        assert_eq!((got.version, got.what), (9, What::Unknown));
        // A frame that is too long is an error, not an allocation.
        a.write_all(&[5, 255, 255, 255, 255]).await.unwrap();
        assert!(read(&mut b).await.is_err());
    }

    #[tokio::test]
    async fn a_record_goes_when_its_process_is_gone() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let [live, dead] = ["aa", "bb"].map(|id| Record::new(dir, id.into()).unwrap());
        live.write(dir).unwrap();
        dead.write(dir).unwrap();
        // No record: nobody could read it.
        std::fs::write(dir.join("half.json"), "{").unwrap();
        let mut l = ether_os::socket::Listener::bind_private(&live.address).unwrap();
        let id = live.id.clone();
        let answers = tokio::spawn(async move {
            let mut c = l.accept().await.unwrap().unwrap();
            assert!(matches!(
                read(&mut c).await.unwrap(),
                Some(Frame::Ask(Ask {
                    what: What::Status,
                    ..
                }))
            ));
            let s = Status {
                id,
                ..Status::default()
            };
            write(&mut c, Frame::Status(s)).await.unwrap();
            // The pipe stays until the other end has the answer.
            assert_eq!(read(&mut c).await.unwrap(), None);
        });
        let got = running(dir).await;
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].1.as_ref().unwrap().id, live.id);
        answers.await.unwrap();
        assert_eq!(records(dir), [live]);
    }
}
