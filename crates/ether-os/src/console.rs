//! The terminal of this process as another program needs it that shows a
//! screen in it: every key as it comes, and each byte of output as it is.

use std::fs::File;
use std::io::{self, Read};

/// The terminal gives keys and takes output unchanged, until this is dropped.
pub struct Raw {
    #[cfg(unix)]
    before: rustix::termios::Termios,
    #[cfg(windows)]
    before: (u32, u32, (u32, u32)),
}

#[cfg(unix)]
impl Raw {
    pub fn on() -> io::Result<Raw> {
        use rustix::termios::{OptionalActions, tcgetattr, tcsetattr};
        let before = tcgetattr(io::stdin())?;
        let mut raw = before.clone();
        raw.make_raw();
        tcsetattr(io::stdin(), OptionalActions::Now, &raw)?;
        Ok(Raw { before })
    }
}

#[cfg(unix)]
impl Drop for Raw {
    fn drop(&mut self) {
        use rustix::termios::{OptionalActions, tcsetattr};
        let _ = tcsetattr(io::stdin(), OptionalActions::Now, &self.before);
    }
}

#[cfg(windows)]
impl Raw {
    pub fn on() -> io::Result<Raw> {
        use crate::sys::windows as w;
        use std::os::windows::io::AsHandle;
        use windows_sys::Win32::System::Console as c;
        const UTF_8: u32 = 65001;
        let (input, output) = (io::stdin(), io::stdout());
        let (input, output) = (input.as_handle(), output.as_handle());
        let raw = Raw {
            before: (w::mode(input)?, w::mode(output)?, w::code_pages()),
        };
        // The mode that Node gives Pi in a terminal: keys as sequences, no
        // line editing, Ctrl+C is a key.
        w::set_mode(
            input,
            c::ENABLE_WINDOW_INPUT | c::ENABLE_VIRTUAL_TERMINAL_INPUT,
        )?;
        w::set_mode(
            output,
            c::ENABLE_PROCESSED_OUTPUT
                | c::ENABLE_WRAP_AT_EOL_OUTPUT
                | c::ENABLE_VIRTUAL_TERMINAL_PROCESSING
                | c::DISABLE_NEWLINE_AUTO_RETURN,
        )?;
        w::set_code_pages((UTF_8, UTF_8));
        Ok(raw)
    }
}

#[cfg(windows)]
impl Drop for Raw {
    fn drop(&mut self) {
        use crate::sys::windows as w;
        use std::os::windows::io::AsHandle;
        let _ = w::set_mode(io::stdin().as_handle(), self.before.0);
        let _ = w::set_mode(io::stdout().as_handle(), self.before.1);
        w::set_code_pages(self.before.2);
    }
}

/// The columns and rows of the terminal. None: standard output is none.
pub fn size() -> Option<(u16, u16)> {
    #[cfg(unix)]
    {
        let s = rustix::termios::tcgetwinsize(io::stdout()).ok()?;
        Some((s.ws_col, s.ws_row))
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsHandle;
        crate::sys::windows::size(io::stdout().as_handle()).ok()
    }
}

/// Tells when the size of the terminal changes.
pub struct Sizes {
    last: Option<(u16, u16)>,
    #[cfg(unix)]
    signal: tokio::signal::unix::Signal,
}

impl Sizes {
    pub fn new(now: Option<(u16, u16)>) -> io::Result<Sizes> {
        Ok(Sizes {
            last: now,
            #[cfg(unix)]
            signal: tokio::signal::unix::signal(tokio::signal::unix::SignalKind::window_change())?,
        })
    }

    /// The next size. A call may be dropped before it answers.
    pub async fn next(&mut self) -> (u16, u16) {
        loop {
            if let Some(s) = size().filter(|s| Some(*s) != self.last) {
                self.last = Some(s);
                return s;
            }
            #[cfg(unix)]
            self.signal.recv().await;
            // Windows tells only the reader of the raw console events, and
            // that one gives keys as sequences here. So look.
            #[cfg(windows)]
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
    }
}

/// What the person types, in UTF-8. A read waits for the next key.
pub fn input() -> io::Result<impl Read + Send> {
    #[cfg(unix)]
    {
        use std::os::fd::AsFd;
        Ok(File::from(io::stdin().as_fd().try_clone_to_owned()?))
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsHandle;
        Ok(Keys {
            console: io::stdin().as_handle().try_clone_to_owned()?,
            text: Utf8::default(),
        })
    }
}

/// The terminal, with no change of what is written.
pub fn output() -> io::Result<File> {
    #[cfg(unix)]
    {
        use std::os::fd::AsFd;
        Ok(File::from(io::stdout().as_fd().try_clone_to_owned()?))
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsHandle;
        Ok(File::from(io::stdout().as_handle().try_clone_to_owned()?))
    }
}

/// Reads the console in UTF-16: its bytes in UTF-8 are not right on every
/// version of Windows.
#[cfg(windows)]
struct Keys {
    console: std::os::windows::io::OwnedHandle,
    text: Utf8,
}

#[cfg(windows)]
impl Read for Keys {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        use std::os::windows::io::AsHandle;
        while self.text.out.is_empty() {
            let mut units = [0; 4096];
            let n = crate::sys::windows::read(self.console.as_handle(), &mut units)?;
            self.text.push(&units[..n]);
        }
        let n = buf.len().min(self.text.out.len());
        for (to, from) in buf.iter_mut().zip(self.text.out.drain(..n)) {
            *to = from;
        }
        Ok(n)
    }
}

/// UTF-16 in pieces to UTF-8: a piece can end in the middle of a character.
#[cfg(any(windows, test))]
#[derive(Default)]
struct Utf8 {
    half: Option<u16>,
    out: std::collections::VecDeque<u8>,
}

#[cfg(any(windows, test))]
impl Utf8 {
    fn push(&mut self, units: &[u16]) {
        let mut all: Vec<u16> = self.half.take().into_iter().collect();
        all.extend_from_slice(units);
        self.half = all.pop_if(|u| (0xd800..0xdc00).contains(u));
        self.out.extend(String::from_utf16_lossy(&all).bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_character_in_two_pieces_is_one() {
        let units: Vec<u16> = "a\u{1f600}é".encode_utf16().collect();
        let mut t = Utf8::default();
        t.push(&units[..2]);
        assert_eq!(t.out, b"a");
        t.push(&units[2..]);
        assert_eq!(Vec::from(t.out), "a\u{1f600}é".as_bytes());
    }
}
