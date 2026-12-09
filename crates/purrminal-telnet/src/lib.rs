//! Telnet client sessions (RFC 854) for purrminal.
//!
//! Negotiation: we accept requests for NAWS (window size, RFC 1073) and
//! TERMINAL-TYPE (RFC 1091), accept the server's ECHO and SUPPRESS-GO-AHEAD,
//! and refuse everything else. `IAC` bytes in data are escaped/unescaped.
//! Input mode `local-echo` echoes typed bytes locally until the server says
//! `WILL ECHO` (as Tabby does). Incoming application data and keyboard
//! input have independent newline modes; negotiation bytes use neither.

mod protocol;
mod readline;
mod receive_hex;
mod wire;

pub use protocol::{Event, Parser};

use protocol::*;
use std::io::{self, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use purrminal_session::{
    ChunkReader, NewlineMode, NewlineTranslator, SessionControl, SessionParts, SessionState,
};

#[derive(Clone, Debug)]
pub struct TelnetConfig {
    pub host: String,
    pub port: u16,
    pub term: String,
    pub cols: u16,
    pub rows: u16,
    pub local_echo: bool,
    /// Hold bounded UTF-8 text locally and submit only on Enter.
    pub readline: bool,
    /// Select line-buffered hex input (even when `readline` is false).
    pub readline_hex: bool,
    /// Display mode for decoded and newline-translated peer data only.
    pub output_mode: purrminal_config::TelnetOutputMode,
    pub input_newlines: NewlineMode,
    pub output_newlines: NewlineMode,
    /// Total time budget for TCP connection attempts after hostname resolution.
    pub connect_timeout: Duration,
}

impl TelnetConfig {
    pub fn new(host: impl Into<String>, port: u16) -> Self {
        Self {
            host: host.into(),
            port,
            term: "xterm-256color".into(),
            cols: 80,
            rows: 24,
            local_echo: true,
            readline: false,
            readline_hex: false,
            output_mode: purrminal_config::TelnetOutputMode::Normal,
            input_newlines: NewlineMode::Keep,
            output_newlines: NewlineMode::CrLf,
            connect_timeout: Duration::from_secs(15),
        }
    }

    pub fn from_profile(o: &purrminal_config::TelnetOptions) -> Self {
        use purrminal_config::{Newlines, TelnetInputMode};
        let mut c = Self::new(o.host.clone(), o.port);
        c.local_echo = o.input_mode != TelnetInputMode::Normal;
        c.readline = o.input_mode.is_line_buffered();
        c.readline_hex = o.input_mode == TelnetInputMode::ReadlineHex;
        c.output_mode = o.output_mode;
        let newline_mode = |rule| match rule {
            Newlines::Cr => NewlineMode::Cr,
            Newlines::Lf => NewlineMode::Lf,
            Newlines::Crlf => NewlineMode::CrLf,
            Newlines::Strip => NewlineMode::Strip,
            Newlines::ImplicitCr => NewlineMode::ImplicitCr,
            Newlines::ImplicitLf => NewlineMode::ImplicitLf,
            Newlines::Keep | Newlines::Implicit => NewlineMode::Keep,
        };
        c.input_newlines = newline_mode(o.input_newlines);
        c.output_newlines = newline_mode(o.output_newlines);
        c
    }
}

struct Shared {
    sock: wire::Wire,
    // Serialize whole application and negotiation frames, not shutdown.
    wire_writer: Mutex<()>,
    // Negotiation and size updates share one ordering: no size frame may
    // precede WILL, follow WONT, or overtake a later resize.
    window: Mutex<WindowSize>,
    // Single writer (the negotiation reader). Odd revisions mean WILL ECHO.
    echo_revision: AtomicU64,
    local_echo: bool,
    /// None for normal/local-echo. Inner None means the editor has closed.
    readline: Option<Mutex<Option<readline::Readline>>>,
    /// Wake the app's draft view without inserting data into either stream.
    draft_notify: OnceLock<Arc<dyn Fn() + Send + Sync>>,
    /// Sender used for local echo; dropped when the connection ends so the
    /// reader reaches EOF even while writers are still alive.
    echo: Mutex<Option<mpsc::Sender<Vec<u8>>>>,
    state: SessionState,
}

struct WindowSize {
    size: (u16, u16),
    enabled: bool,
}

impl Shared {
    fn send_raw(&self, bytes: &[u8]) -> io::Result<()> {
        let _writer = self.wire_writer.lock().unwrap();
        self.sock.write_all(bytes)
    }
    fn request_close(&self) {
        self.sock.close(); // independent of sender/editor locks and peer I/O
    }
    fn checked_open(&self) -> io::Result<()> {
        if self.sock.is_closing() || self.state.is_closed() {
            Err(io::Error::new(io::ErrorKind::BrokenPipe, "telnet connection closed"))
        } else { Ok(()) }
    }
    fn echo_on_at(&self, revision: u64) -> bool {
        self.local_echo && revision & 1 == 0
    }
    fn echo_on(&self) -> bool {
        self.echo_on_at(self.echo_revision.load(Ordering::SeqCst))
    }
    fn display(&self, bytes: &[u8]) {
        if bytes.is_empty() { return; }
        if let Some(tx) = self.echo.lock().unwrap().as_ref() {
            let _ = tx.send(bytes.to_vec());
        }
    }
    fn notify_draft(&self) {
        if let Some(notify) = self.draft_notify.get() { notify(); }
    }
    fn set_remote_echo(&self, on: bool) -> bool {
        let previous = self.echo_revision.load(Ordering::SeqCst);
        if (previous & 1 != 0) != on {
            // Do not wait for an editor that may be in a blocking socket write.
            // Its next snapshot/edit will consume this revision even if the
            // server completes a WILL/WONT pair with no intervening input.
            self.echo_revision.store(previous.wrapping_add(1), Ordering::SeqCst);
            self.notify_draft();
            return true;
        }
        false
    }
    fn discard_readline(&self) {
        if let Some(editor) = &self.readline {
            let dropped = editor.lock().unwrap().take().is_some();
            if dropped { self.notify_draft(); }
        }
    }
    fn with_editor<T>(
        &self, f: impl FnOnce(&mut readline::Readline, u64) -> io::Result<T>,
    ) -> Option<io::Result<T>> {
        let mut editor = self.readline.as_ref()?.lock().unwrap();
        Some(self.checked_open().and_then(|()| match editor.as_mut() {
            Some(editor) => {
                let rev = self.echo_revision.load(Ordering::SeqCst);
                editor.sync_echo(rev);
                f(editor, rev)
            }
            None => Err(io::Error::new(io::ErrorKind::BrokenPipe, "telnet connection closed")),
        }))
    }
    fn set_naws(&self, on: bool) -> io::Result<()> {
        let mut window = self.window.lock().unwrap();
        if window.enabled == on {
            return Ok(());
        }
        if on {
            let (cols, rows) = window.size;
            let mut reply = cmd(WILL, NAWS).to_vec();
            reply.extend(naws_bytes(cols, rows));
            self.send_raw(&reply)?;
        } else {
            self.send_raw(&cmd(WONT, NAWS))?;
        }
        window.enabled = on;
        Ok(())
    }
    fn resize(&self, cols: u16, rows: u16) -> io::Result<()> {
        let mut window = self.window.lock().unwrap();
        if window.size != (cols, rows) {
            window.size = (cols, rows);
            if window.enabled {
                self.send_raw(&naws_bytes(cols, rows))?;
            }
        }
        Ok(())
    }
}

// Only the public writer and control (and their clones) own this guard. The
// read worker keeps Shared alive, but must not keep an abandoned socket open.
struct ClientHandles(Arc<Shared>);

impl std::ops::Deref for ClientHandles {
    type Target = Shared;
    fn deref(&self) -> &Shared { &self.0 }
}

impl Drop for ClientHandles {
    fn drop(&mut self) { self.request_close(); }
}

pub struct TelnetSession {
    reader: Option<ChunkReader>,
    writer: TelnetWriter,
    control: TelnetControl,
}

fn connect_resolved(
    mut addresses: impl ExactSizeIterator<Item = SocketAddr>,
    timeout: Duration,
    mut dial: impl FnMut(&SocketAddr, Duration) -> io::Result<TcpStream>,
) -> io::Result<TcpStream> {
    if timeout.is_zero() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "zero connect timeout"));
    }
    let started = Instant::now();
    let mut last_error = None;
    while let Some(address) = addresses.next() {
        let remaining = timeout.saturating_sub(started.elapsed());
        if remaining.is_zero() {
            return Err(io::ErrorKind::TimedOut.into());
        }
        // Keep resolver order but leave time for the remaining addresses. A
        // refused first address costs almost nothing; its budget is reusable.
        let count = u32::try_from(addresses.len().saturating_add(1)).unwrap_or(u32::MAX);
        let share = (remaining / count).max(Duration::from_nanos(1));
        match dial(&address, share) {
            Ok(socket) => return Ok(socket),
            Err(error) => last_error = Some(error),
        }
    }
    Err(last_error.unwrap_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no address")))
}

impl TelnetSession {
    pub fn connect(cfg: TelnetConfig) -> io::Result<Self> {
        let addresses = (cfg.host.as_str(), cfg.port).to_socket_addrs()?;
        let sock = connect_resolved(addresses, cfg.connect_timeout, TcpStream::connect_timeout)?;
        let _ = sock.set_nodelay(true);
        let buffered = cfg.readline || cfg.readline_hex;
        let shared = Arc::new(Shared {
            sock: wire::Wire::new(sock)?,
            wire_writer: Mutex::new(()),
            window: Mutex::new(WindowSize { size: (cfg.cols, cfg.rows), enabled: false }),
            echo_revision: AtomicU64::new(0),
            local_echo: cfg.local_echo,
            readline: buffered.then(|| Mutex::new(Some(readline::Readline::new(cfg.readline_hex)))),
            draft_notify: OnceLock::new(),
            echo: Mutex::new(None),
            state: SessionState::new(),
        });
        let (tx, reader) = ChunkReader::new();
        *shared.echo.lock().unwrap() = Some(tx.clone());
        let t_shared = shared.clone();
        let term = cfg.term.clone();
        std::thread::Builder::new()
            .name("telnet-read".into())
            .spawn(move || read_loop(t_shared, tx, term, cfg.input_newlines, cfg.output_mode))?;
        let shared = Arc::new(ClientHandles(shared));
        Ok(Self {
            reader: Some(reader),
            writer: TelnetWriter {
                shared: shared.clone(),
                nl: if buffered {
                    OutboundNewlines::Line(cfg.output_newlines)
                } else {
                    OutboundNewlines::Stream(Arc::new(Mutex::new(NewlineTranslator::new(cfg.output_newlines))))
                },
            },
            control: TelnetControl { shared },
        })
    }

    pub fn take_reader(&mut self) -> Option<ChunkReader> {
        self.reader.take()
    }
    pub fn writer(&self) -> TelnetWriter {
        self.writer.clone()
    }
    pub fn control(&self) -> TelnetControl {
        self.control.clone()
    }
    pub fn into_parts(mut self) -> SessionParts {
        SessionParts {
            reader: Box::new(self.reader.take().expect("reader taken")),
            writer: Box::new(self.writer),
            control: Arc::new(self.control),
        }
    }
}

#[cfg(test)]
mod connect_tests {
    use super::*;

    #[test]
    fn ordered_attempts_share_a_deadline_and_keep_the_last_error() {
        let addresses = [SocketAddr::from(([127, 0, 0, 1], 1)), SocketAddr::from(([127, 0, 0, 1], 2))];
        let total = Duration::from_secs(60);
        let mut attempts = Vec::new();
        let error = connect_resolved(addresses.into_iter(), total, |address, share| {
            attempts.push((*address, share));
            Err(if attempts.len() == 1 { io::ErrorKind::TimedOut } else { io::ErrorKind::ConnectionRefused }.into())
        }).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::ConnectionRefused);
        assert_eq!(attempts.iter().map(|(addr, _)| *addr).collect::<Vec<_>>(), addresses);
        assert!(attempts[0].1 > Duration::ZERO && attempts[0].1 <= total / 2);
        assert!(attempts[1].1 > total / 2 && attempts[1].1 <= total);

        let no_dial = |_: &SocketAddr, _: Duration| -> io::Result<TcpStream> { panic!("unexpected dial") };
        assert_eq!(connect_resolved([].into_iter(), total, no_dial).unwrap_err().kind(), io::ErrorKind::NotFound);
        assert_eq!(connect_resolved(addresses.into_iter(), Duration::ZERO, no_dial).unwrap_err().kind(), io::ErrorKind::InvalidInput);
    }
}

// This client only responds to peer requests; there are no pending
// client-initiated negotiations. RFC 854 requires a reply to a requested
// change, not another acknowledgement of a state already reached.
#[derive(Default)]
struct Options {
    terminal_type: bool, // client option
    suppress_go_ahead: bool, // server option
}

impl Options {
    fn local(&mut self, shared: &Shared, opt: u8, enable: bool) -> io::Result<()> {
        let changed = match opt {
            NAWS => return shared.set_naws(enable),
            TTYPE => std::mem::replace(&mut self.terminal_type, enable) != enable,
            _ if enable => return shared.send_raw(&cmd(WONT, opt)),
            _ => false,
        };
        if changed {
            shared.send_raw(&cmd(if enable { WILL } else { WONT }, opt))?;
        }
        Ok(())
    }

    fn remote(&mut self, shared: &Shared, opt: u8, enable: bool) -> io::Result<()> {
        let changed = match opt {
            ECHO => shared.set_remote_echo(enable),
            SGA => std::mem::replace(&mut self.suppress_go_ahead, enable) != enable,
            _ if enable => return shared.send_raw(&cmd(DONT, opt)),
            _ => false,
        };
        if changed {
            shared.send_raw(&cmd(if enable { DO } else { DONT }, opt))?;
        }
        Ok(())
    }
}

fn read_loop(
    shared: Arc<Shared>,
    tx: mpsc::Sender<Vec<u8>>,
    term: String,
    input_newlines: NewlineMode,
    output_mode: purrminal_config::TelnetOutputMode,
) {
    let mut parser = Parser::default();
    let mut options = Options::default();
    // One translator per application stream, not per socket read or IAC event.
    // With Keep, hand the parser's existing buffer directly to the reader.
    let mut newlines = (input_newlines != NewlineMode::Keep)
        .then(|| NewlineTranslator::new(input_newlines));
    let mut buf = [0u8; 8192];
    'receive: loop {
        let n = match shared.sock.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => {
                if !shared.sock.is_closing() {
                    shared.state.set_error(e.to_string());
                }
                break;
            }
        };
        for ev in parser.feed(&buf[..n]) {
            let result = match ev {
                Event::Data(d) => {
                    let d = match &mut newlines {
                        Some(t) => t.translate(&d),
                        None => d,
                    };
                    if !d.is_empty() {
                        let display = match output_mode {
                            purrminal_config::TelnetOutputMode::Normal => d,
                            purrminal_config::TelnetOutputMode::Hex => receive_hex::render(&d),
                        };
                        let _ = tx.send(display);
                    }
                    Ok(())
                }
                Event::Do(opt) => options.local(&shared, opt, true),
                Event::Dont(opt) => options.local(&shared, opt, false),
                Event::Will(opt) => options.remote(&shared, opt, true),
                Event::Wont(opt) => options.remote(&shared, opt, false),
                Event::Subnegotiation(TTYPE, data)
                    if options.terminal_type && data == [TTYPE_SEND] =>
                {
                    let mut v = vec![IAC, SB, TTYPE, TTYPE_IS];
                    v.extend_from_slice(term.as_bytes());
                    v.extend_from_slice(&[IAC, SE]);
                    shared.send_raw(&v)
                }
                Event::Subnegotiation(..) | Event::Command(_) => Ok(()),
            };
            if let Err(error) = result {
                if !shared.sock.is_closing() {
                    shared.state.set_error(error.to_string());
                }
                break 'receive;
            }
        }
    }
    // A peer disconnect also ends the session. Wake any backpressured writer
    // and drop both output senders before trying to clean up the draft editor.
    shared.sock.close();
    shared.echo.lock().unwrap().take();
    drop(tx);
    shared.state.mark_closed();
    shared.discard_readline();
}

// Tabby translates each submitted line independently. In hex mode the last
// byte of one line could be CR and the first byte of the next could be LF:
// they are two intentional sends, not a CRLF split by the caller's writes.
#[derive(Clone)]
enum OutboundNewlines {
    Line(NewlineMode),
    Stream(Arc<Mutex<NewlineTranslator>>),
}
impl OutboundNewlines {
    fn translate(&self, bytes: &[u8]) -> Vec<u8> {
        match self {
            Self::Line(mode) => NewlineTranslator::new(*mode).translate(bytes),
            Self::Stream(state) => state.lock().unwrap().translate(bytes),
        }
    }
}

/// Sends keyboard input (IAC-escaped, newline-translated).
#[derive(Clone)]
pub struct TelnetWriter {
    shared: Arc<ClientHandles>,
    nl: OutboundNewlines,
}

impl Write for TelnetWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if let Some(result) = self.shared.with_editor(|edit, rev| {
            let current = || self.shared.echo_revision.load(Ordering::SeqCst) == rev;
            edit.input_guarded(buf, self.shared.echo_on_at(rev), current, |out| match out {
                readline::Output::Local(bytes) | readline::Output::Committed(bytes) => {
                    // A write may span an ECHO transition. Do not display an
                    // old negotiation window's edits, recall or committed text.
                    if current() {
                        self.shared.display(bytes);
                    }
                    Ok(())
                }
                readline::Output::Peer(line) => {
                    let data = self.nl.translate(line);
                    self.shared.send_raw(&escape_iac(&data))
                }
            })
        }) {
            return result.map(|()| buf.len());
        }
        self.shared.checked_open()?;
        let data = self.nl.translate(buf);
        if self.shared.echo_on() { self.shared.display(&data); }
        self.shared.send_raw(&escape_iac(&data))?;
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[derive(Clone)]
pub struct TelnetControl {
    shared: Arc<ClientHandles>,
}

impl TelnetControl {
    /// Whether the server currently echoes (WILL ECHO).
    pub fn remote_echo(&self) -> bool {
        self.shared.echo_revision.load(Ordering::SeqCst) & 1 != 0
    }
}

impl SessionControl for TelnetControl {
    fn use_readline_draft_view(&self, notify: Arc<dyn Fn() + Send + Sync>) {
        if let Some(editor) = &self.shared.readline {
            let mut editor = editor.lock().unwrap();
            if let Some(editor) = editor.as_mut() {
                if self.shared.draft_notify.set(notify).is_ok() { editor.own_view(); }
            }
        }
    }

    fn readline_draft(&self) -> Option<String> {
        self.readline_draft_with_cursor().map(|(text, _)| text)
    }

    fn readline_draft_with_cursor(&self) -> Option<(String, usize)> {
        self.shared.draft_notify.get()?;
        // A negotiated hide must not wait behind an in-flight socket write.
        if !self.shared.echo_on() || self.shared.sock.is_closing() { return None; }
        self.shared.with_editor(|edit, rev| {
            if !self.shared.echo_on_at(rev) { return Ok(None); }
            let visible = edit.visible_draft().map(|text| (text.to_owned(), edit.visible_cursor()));
            // A peer can negotiate without the editor lock. Do not publish a
            // snapshot if its ECHO generation changed while we cloned it.
            Ok(if self.shared.echo_revision.load(Ordering::SeqCst) == rev { visible } else { None })
        })?.ok().flatten()
    }

    fn write_protocol_reply(&self, bytes: &[u8]) -> Option<io::Result<()>> {
        // The emulator, not a keypress: bypass editing, local echo and both
        // newline translations. Still escape literal Telnet IAC exactly once.
        self.shared.readline.as_ref()?;
        Some(self.shared.checked_open().and_then(|()| self.shared.send_raw(&escape_iac(bytes))))
    }

    fn write_readline_paste(&self, text: &str) -> Option<io::Result<()>> {
        self.shared.with_editor(|edit, rev| {
            let local = edit.paste(text, self.shared.echo_on_at(rev))?;
            if !local.is_empty() && self.shared.echo_revision.load(Ordering::SeqCst) == rev {
                self.shared.display(&local);
            }
            Ok(())
        })
    }


    fn resize(&self, cols: u16, rows: u16) {
        let _ = self.shared.resize(cols, rows);
    }
    fn close(&self) {
        self.shared.request_close();
    }
    fn is_closed(&self) -> bool {
        self.shared.state.is_closed()
    }
    fn wait_closed(&self, timeout: Duration) -> bool {
        self.shared.state.wait_closed(timeout)
    }
}

#[cfg(test)]
mod draft_concurrency_tests {
    use super::*;
    use std::io::Read;
    use std::net::TcpListener;
    use std::sync::TryLockError;
    use std::time::Instant;

    #[test]
    fn close_does_not_wait_for_the_wire_writer_or_readline_editor() {
        let wait = Duration::from_secs(3);
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let mut cfg = TelnetConfig::new("127.0.0.1", listener.local_addr().unwrap().port());
        cfg.readline = true;
        let mut client = TelnetSession::connect(cfg).unwrap();
        let (mut peer, _) = listener.accept().unwrap();
        peer.set_read_timeout(Some(wait)).unwrap();
        let ctl = client.control();
        ctl.use_readline_draft_view(Arc::new(|| {}));
        client.writer().write_all(b"not submitted").unwrap();
        let mut terminal = client.take_reader().unwrap();
        let (eof_tx, eof_rx) = mpsc::channel();
        let reading = std::thread::spawn(move || {
            let _ = eof_tx.send(terminal.read(&mut [0; 1]));
        });

        // Model a sender that owns both locks while waiting on a full TCP
        // buffer. No sleeps, buffer-size assumptions, or flood of test data.
        let editor = ctl.shared.readline.as_ref().unwrap().lock().unwrap();
        let wire = ctl.shared.wire_writer.lock().unwrap();
        let closer = ctl.clone();
        let (done, result) = mpsc::channel();
        let worker = std::thread::spawn(move || { closer.close(); let _ = done.send(()); });
        let independent = result.recv_timeout(wait).is_ok();
        // A stalled draft editor may delay its own cleanup, not the terminal
        // reader's EOF or notification of the completed socket disconnect.
        let closed = ctl.wait_closed(wait);
        let eof = eof_rx.recv_timeout(wait);
        drop((wire, editor));
        worker.join().unwrap();
        assert!(independent, "close waited for a sender lock");
        assert_eq!(peer.read(&mut [0; 1]).unwrap(), 0, "pending draft was sent");
        assert!(closed, "connection closure waited for a sender lock");
        assert_eq!(eof.expect("reader EOF waited for a sender lock").unwrap(), 0);
        reading.join().unwrap();
        assert!(client.writer().write_all(b"late").is_err());
    }


    #[test]
    fn concurrent_peer_eof_and_local_close_release_the_reader() {
        use std::sync::Barrier;
        let wait = Duration::from_secs(3);
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let mut client = TelnetSession::connect(TelnetConfig::new(
            "127.0.0.1", listener.local_addr().unwrap().port(),
        )).unwrap();
        let (peer, _) = listener.accept().unwrap();
        let ctl = client.control();
        let mut reader = client.take_reader().unwrap();
        let (done, rx) = mpsc::channel();
        let reading = std::thread::spawn(move || { let _ = done.send(reader.read(&mut [0; 1])); });
        let start = Barrier::new(2);
        std::thread::scope(|scope| {
            let barrier = &start;
            scope.spawn(move || { barrier.wait(); drop(peer); });
            start.wait();
            ctl.close();
            ctl.close();
        });
        assert!(ctl.wait_closed(wait));
        assert_eq!(rx.recv_timeout(wait).unwrap().unwrap(), 0);
        reading.join().unwrap();
        assert!(client.writer().write_all(b"late").is_err());
    }

    #[test]
    fn peer_echo_can_revoke_commit_while_sender_waits_for_socket() {
        let wait = Duration::from_secs(4);
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let mut cfg = TelnetConfig::new("127.0.0.1", listener.local_addr().unwrap().port());
        cfg.readline = true;
        cfg.output_newlines = NewlineMode::Keep;
        let mut client = TelnetSession::connect(cfg).unwrap();
        let (mut peer, _) = listener.accept().unwrap();
        peer.set_read_timeout(Some(wait)).unwrap();
        let (mut reader, ctl, mut writer) = (client.take_reader().unwrap(), client.control(), client.writer());
        let (changed, wakes) = mpsc::channel();
        ctl.use_readline_draft_view(Arc::new(move || { let _ = changed.send(()); }));
        writer.write_all(b"draft").unwrap();
        assert_eq!(ctl.readline_draft().as_deref(), Some("draft"));
        wakes.try_iter().for_each(drop); // a local-change wake is optional

        // Force the exact interleaving without a flaky large-buffer timing
        // test. Enter holds the editor while waiting for this socket lock.
        let socket = ctl.shared.wire_writer.lock().unwrap();
        let entering = std::thread::spawn(move || writer.write_all(b"\r"));
        let until = Instant::now() + wait;
        loop {
            if let Err(TryLockError::WouldBlock) = ctl.shared.readline.as_ref().unwrap().try_lock() {
                break;
            }
            assert!(Instant::now() < until, "Enter did not reach the transport");
            std::thread::yield_now();
        }
        peer.write_all(&[IAC, WILL, ECHO]).unwrap();
        wakes.recv_timeout(wait).expect("ECHO hide must not wait for the socket write");
        let snapshot = ctl.clone();
        let (result, read) = mpsc::channel();
        std::thread::spawn(move || { let _ = result.send(snapshot.readline_draft()); });
        assert_eq!(read.recv_timeout(wait).expect("hidden snapshot must not block"), None);
        drop(socket);
        entering.join().unwrap().unwrap();

        let ack = [IAC, DO, ECHO];
        let mut wire = [0; 9];
        peer.read_exact(&mut wire).unwrap();
        assert!(wire.as_slice() == [&ack[..], b"draft\n"].concat()
            || wire.as_slice() == [b"draft\n".as_slice(), &ack].concat());
        peer.write_all(b"*").unwrap();
        assert_eq!(reader.recv_timeout(wait).unwrap(), b"*");
        ctl.close();
    }
}
