//! The PTY-like shape shared by every non-local session (SSH, serial,
//! telnet), so the terminal view can attach to any of them the same way it
//! attaches to a portable-pty: a blocking reader, a writer, and a control
//! handle.
//!
//! Also provides the building blocks the session crates use: a channel-fed
//! [`ChunkReader`] and a [`SessionState`] with exit status and close
//! notification.

use std::io;
use std::sync::mpsc;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

/// Control half of a session.
pub trait SessionControl: Send + Sync {
    /// Terminal size changed (no-op for transports without a notion of size).
    fn resize(&self, cols: u16, rows: u16);
    /// Closes the transport; the reader reaches EOF shortly after.
    fn close(&self);
    fn is_closed(&self) -> bool;
    /// Blocks until closed or `timeout`; returns whether it is closed.
    fn wait_closed(&self, timeout: Duration) -> bool;
    /// Remote exit status where the protocol has one (SSH).
    fn exit_status(&self) -> Option<u32> {
        None
    }
    /// Maximum encoded input packet size for a transport that queues writes.
    ///
    /// With a limit, the session writer's `write` admits a whole packet or
    /// refuses it. A successful write does not confirm delivery. The UI must
    /// not call `flush` on this path; it may wait for device I/O to finish.
    fn input_limit(&self) -> Option<usize> {
        None
    }
    /// The queued input pump failed while sending. Some bytes may have
    /// reached the device; callers must not replay the failed input.
    fn input_failed(&self) -> bool {
        false
    }

    /// Submit a terminal-generated reply through a transport whose user
    /// input is edited locally. None keeps the ordinary writer path. Some
    /// reports the result of the reply itself; callers must not retry it as
    /// user input after an error.
    fn write_protocol_reply(&self, _bytes: &[u8]) -> Option<io::Result<()>> {
        None
    }

    /// Give a local line editor the original clipboard text before terminal
    /// paste encoding. None keeps the ordinary paste path. A handled paste
    /// edits the draft or rejects it without impersonating a physical Enter.
    fn write_readline_paste(&self, _text: &str) -> Option<io::Result<()>> {
        None
    }

    /// Opt into presenting an editable draft outside the terminal byte stream.
    /// Called before the app publishes the connected transport. The callback
    /// carries no text and must not block; it tells the pane to re-read state.
    fn use_readline_draft_view(&self, _notify: Arc<dyn Fn() + Send + Sync>) {}

    /// Present only the visible portion of the current draft. Never return
    /// text entered while local echo was off or after this connection closed.
    fn readline_draft(&self) -> Option<String> {
        None
    }

    /// One atomic snapshot: visible text and UTF-8 byte offset of the caret
    /// within that text only. Older end-of-line editors need no changes.
    fn readline_draft_with_cursor(&self) -> Option<(String, usize)> {
        self.readline_draft().map(|text| { let end = text.len(); (text, end) })
    }
}

/// What a connected session hands to the terminal view.
pub struct SessionParts {
    pub reader: Box<dyn io::Read + Send>,
    pub writer: Box<dyn io::Write + Send>,
    pub control: Arc<dyn SessionControl>,
}

/// Blocking reader over a channel of byte chunks; EOF when all senders drop.
pub struct ChunkReader {
    rx: mpsc::Receiver<Vec<u8>>,
    buf: Vec<u8>,
    pos: usize,
}

impl ChunkReader {
    pub fn new() -> (mpsc::Sender<Vec<u8>>, Self) {
        let (tx, rx) = mpsc::channel();
        (
            tx,
            Self {
                rx,
                buf: Vec::new(),
                pos: 0,
            },
        )
    }

    /// Non-blocking: the next pending chunk, if any.
    pub fn try_recv(&mut self) -> Option<Vec<u8>> {
        if self.pos < self.buf.len() {
            let v = self.buf[self.pos..].to_vec();
            self.pos = self.buf.len();
            return Some(v);
        }
        self.rx.try_recv().ok()
    }

    /// Blocking with a timeout; `None` on timeout or EOF.
    pub fn recv_timeout(&mut self, t: Duration) -> Option<Vec<u8>> {
        if let Some(v) = self.try_recv() {
            return Some(v);
        }
        self.rx.recv_timeout(t).ok()
    }
}

impl io::Read for ChunkReader {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        while self.pos >= self.buf.len() {
            match self.rx.recv() {
                Ok(chunk) => {
                    self.buf = chunk;
                    self.pos = 0;
                }
                Err(_) => return Ok(0),
            }
        }
        let n = out.len().min(self.buf.len() - self.pos);
        out[..n].copy_from_slice(&self.buf[self.pos..self.pos + n]);
        self.pos += n;
        Ok(n)
    }
}

#[derive(Default)]
struct StateInner {
    closed: bool,
    exit_status: Option<u32>,
    exit_signal: Option<String>,
    error: Option<String>,
}

/// Shared closed/exit state with a condition variable.
#[derive(Default, Clone)]
pub struct SessionState(Arc<(Mutex<StateInner>, Condvar)>);

impl SessionState {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn mark_closed(&self) {
        self.0 .0.lock().unwrap().closed = true;
        self.0 .1.notify_all();
    }
    pub fn set_exit_status(&self, s: u32) {
        self.0 .0.lock().unwrap().exit_status = Some(s);
    }
    pub fn set_exit_signal(&self, s: String) {
        self.0 .0.lock().unwrap().exit_signal = Some(s);
    }
    /// Records why the session ended (I/O error etc.).
    pub fn set_error(&self, e: String) {
        self.0 .0.lock().unwrap().error = Some(e);
    }
    pub fn is_closed(&self) -> bool {
        self.0 .0.lock().unwrap().closed
    }
    pub fn exit_status(&self) -> Option<u32> {
        self.0 .0.lock().unwrap().exit_status
    }
    pub fn exit_signal(&self) -> Option<String> {
        self.0 .0.lock().unwrap().exit_signal.clone()
    }
    pub fn error(&self) -> Option<String> {
        self.0 .0.lock().unwrap().error.clone()
    }
    pub fn wait_closed(&self, timeout: Duration) -> bool {
        let g = self.0 .0.lock().unwrap();
        let (g, _) = self
            .0
             .1
            .wait_timeout_while(g, timeout, |s| !s.closed)
            .unwrap();
        g.closed
    }
}

/// Newline translation used by serial and telnet profiles (Tabby's
/// `inputNewlines` / `outputNewlines`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum NewlineMode {
    #[default]
    Keep,
    Cr,
    Lf,
    CrLf,
    /// Drop every CR and LF.
    Strip,
    /// Prefix each LF with CR, even if preceded by a CR.
    ImplicitCr,
    /// Suffix each CR with LF, even if followed by an LF.
    ImplicitLf,
}

/// CR/LF/CRLF targets normalize an existing CRLF as a single newline,
/// even across chunks. Tabby's implicit modes instead expand one literal
/// byte; they do not normalize or coalesce its neighbors.
#[derive(Default)]
pub struct NewlineTranslator {
    mode: NewlineMode,
    last_cr: bool,
}

impl NewlineTranslator {
    pub fn new(mode: NewlineMode) -> Self {
        Self {
            mode,
            last_cr: false,
        }
    }
    pub fn translate(&mut self, data: &[u8]) -> Vec<u8> {
        let target: &[u8] = match self.mode {
            NewlineMode::Keep => return data.to_vec(),
            NewlineMode::Cr => b"\r",
            NewlineMode::Lf => b"\n",
            NewlineMode::CrLf => b"\r\n",
            NewlineMode::Strip => {
                return data.iter().copied().filter(|b| !matches!(b, b'\r' | b'\n')).collect();
            }
            NewlineMode::ImplicitCr | NewlineMode::ImplicitLf => {
                let trigger = if self.mode == NewlineMode::ImplicitCr { b'\n' } else { b'\r' };
                let mut expanded = Vec::with_capacity(data.len());
                for &byte in data {
                    if byte == trigger {
                        expanded.extend_from_slice(b"\r\n");
                    } else {
                        expanded.push(byte);
                    }
                }
                return expanded;
            }
        };
        let mut out = Vec::with_capacity(data.len() + 8);
        for &b in data {
            match b {
                b'\r' => {
                    out.extend_from_slice(target);
                    self.last_cr = true;
                    continue;
                }
                b'\n' if self.last_cr => {}
                b'\n' => out.extend_from_slice(target),
                _ => out.push(b),
            }
            self.last_cr = false;
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    #[test]
    fn chunk_reader_reads_across_chunks_then_eof() {
        let (tx, mut r) = ChunkReader::new();
        tx.send(b"hel".to_vec()).unwrap();
        tx.send(b"lo".to_vec()).unwrap();
        drop(tx);
        let mut s = String::new();
        r.read_to_string(&mut s).unwrap();
        assert_eq!(s, "hello");
    }

    #[test]
    fn state_wait() {
        let s = SessionState::new();
        assert!(!s.wait_closed(Duration::from_millis(10)));
        let s2 = s.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(20));
            s2.set_exit_status(3);
            s2.mark_closed();
        });
        assert!(s.wait_closed(Duration::from_secs(5)));
        assert_eq!(s.exit_status(), Some(3));
    }

    #[test]
    fn newline_translation() {
        let mut t = NewlineTranslator::new(NewlineMode::CrLf);
        assert_eq!(t.translate(b"a\rb\nc\r"), b"a\r\nb\r\nc\r\n");
        assert_eq!(t.translate(b"\nd"), b"d", "CRLF split across writes");
        let mut t = NewlineTranslator::new(NewlineMode::Lf);
        assert_eq!(t.translate(b"x\r\ny\r"), b"x\ny\n");
        let mut t = NewlineTranslator::new(NewlineMode::Keep);
        assert_eq!(t.translate(b"\r\n"), b"\r\n");
    }

    #[test]
    fn literal_implicit_and_strip_rules_do_not_coalesce_or_drop_other_bytes() {
        let data = b"\x00\rA\nB\r\n\r\n\xff";
        for (mode, expected) in [
            (NewlineMode::Strip, b"\x00AB\xff".as_slice()),
            (NewlineMode::ImplicitCr, b"\x00\rA\r\nB\r\r\n\r\r\n\xff"),
            (NewlineMode::ImplicitLf, b"\x00\r\nA\nB\r\n\n\r\n\n\xff"),
        ] {
            for first in 0..=data.len() {
                for second in first..=data.len() {
                    let mut t = NewlineTranslator::new(mode);
                    let out = [&data[..first], &data[first..second], &data[second..]]
                        .into_iter().flat_map(|chunk| t.translate(chunk)).collect::<Vec<_>>();
                    assert_eq!(out, expected, "{mode:?} {first} {second}");
                }
            }
        }
    }
}
