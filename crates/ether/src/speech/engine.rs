//! The engine process: `ether speech-engine`, a child of the node. The node
//! speaks to it over its pipes only. It ends with the node, and the node goes
//! on when it crashes.

use std::ffi::OsString;
use std::process::Stdio;
use std::sync::Arc;

use ether_speech::wire::{self, Event, Kind};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::{Notify, mpsc};

/// A running engine.
pub struct Engine {
    input: mpsc::UnboundedSender<Vec<u8>>,
    stop: Arc<Notify>,
}

/// The variables that a program needs on Windows; the engine gets no others.
const KEEP: &[&str] = &["SystemRoot", "SystemDrive", "TEMP", "TMP", "TMPDIR", "LANG"];

impl Engine {
    /// Starts `command` (a program and its arguments). `heard` gets each
    /// event, and `None` once at the end.
    pub fn start(
        command: &[OsString],
        heard: impl Fn(Option<Event>) + Send + Sync + 'static,
    ) -> std::io::Result<Engine> {
        let (program, args) = command
            .split_first()
            .ok_or_else(|| std::io::Error::other("no command"))?;
        let mut c = std::process::Command::new(program);
        c.args(args)
            .env_clear()
            .envs(KEEP.iter().filter_map(|k| Some((k, std::env::var_os(k)?))))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        ether_os::process::no_window(&mut c);
        let mut child = Command::from(c).kill_on_drop(true).spawn()?;
        let (mut to, from) = match (child.stdin.take(), child.stdout.take()) {
            (Some(i), Some(o)) => (i, o),
            _ => return Err(std::io::Error::other("no pipes")),
        };
        // Its size has a limit: see `super::AHEAD`.
        let (input, mut frames) = mpsc::unbounded_channel::<Vec<u8>>();
        let stop = Arc::new(Notify::new());
        let stopped = stop.clone();
        tokio::spawn(async move {
            while let Some(f) = frames.recv().await {
                if to.write_all(&f).await.is_err() {
                    break;
                }
            }
        });
        tokio::spawn(async move {
            let mut lines = BufReader::new(from).lines();
            loop {
                tokio::select! {
                    line = lines.next_line() => match line {
                        Ok(Some(l)) => {
                            if let Some(e) = wire::event(&l) {
                                heard(Some(e));
                            }
                        }
                        _ => break,
                    },
                    _ = stopped.notified() => break,
                }
            }
            let _ = child.kill().await;
            heard(None);
        });
        Ok(Engine { input, stop })
    }

    pub fn send(&self, kind: Kind, dictation: u32, audio: &[u8]) {
        // An engine that ended says so with its last event.
        let _ = self.input.send(wire::encode(kind, dictation, audio));
    }

    pub fn stop(&self) {
        self.stop.notify_one();
    }
}
