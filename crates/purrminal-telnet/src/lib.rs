//! Telnet client sessions (RFC 854) for purrminal.
//!
//! Negotiation: we offer/accept NAWS (window size, RFC 1073) and
//! TERMINAL-TYPE (RFC 1091), accept the server's ECHO and SUPPRESS-GO-AHEAD,
//! and refuse everything else. `IAC` bytes in data are escaped/unescaped.
//! Input mode `local-echo` echoes typed bytes locally until the server says
//! `WILL ECHO` (as Tabby does). Incoming application data and keyboard
//! input have independent newline modes; negotiation bytes use neither.

mod protocol;
mod readline;

pub use protocol::{Event, Parser};

use protocol::*;
use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;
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
    pub input_newlines: NewlineMode,
    pub output_newlines: NewlineMode,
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
            input_newlines: NewlineMode::Keep,
            output_newlines: NewlineMode::CrLf,
            connect_timeout: Duration::from_secs(15),
        }
    }

    pub fn from_profile(o: &purrminal_config::TelnetOptions) -> Self {
        use purrminal_config::{Newlines, TelnetInputMode};
        let mut c = Self::new(o.host.clone(), o.port);
        c.local_echo = o.input_mode != TelnetInputMode::Normal;
        c.readline = o.input_mode == TelnetInputMode::Readline;
        let newline_mode = |rule| match rule {
            Newlines::Cr => NewlineMode::Cr,
            Newlines::Lf => NewlineMode::Lf,
            Newlines::Crlf => NewlineMode::CrLf,
            Newlines::Keep | Newlines::Implicit => NewlineMode::Keep,
        };
        c.input_newlines = newline_mode(o.input_newlines);
        c.output_newlines = newline_mode(o.output_newlines);
        c
    }
}

struct Shared {
    sock: Mutex<TcpStream>,
    size: Mutex<(u16, u16)>,
    naws_on: AtomicBool,
    remote_echo: AtomicBool,
    local_echo: bool,
    /// None for normal/local-echo. Inner None means the editor has closed.
    readline: Option<Mutex<Option<readline::Readline>>>,
    /// Sender used for local echo; dropped when the connection ends so the
    /// reader reaches EOF even while writers are still alive.
    echo: Mutex<Option<mpsc::Sender<Vec<u8>>>>,
    state: SessionState,
}

impl Shared {
    fn send_raw(&self, bytes: &[u8]) -> io::Result<()> {
        self.sock.lock().unwrap().write_all(bytes)
    }
    fn checked_open(&self) -> io::Result<()> {
        if self.state.is_closed() {
            Err(io::Error::new(io::ErrorKind::BrokenPipe, "telnet connection closed"))
        } else { Ok(()) }
    }
    fn echo_on(&self) -> bool {
        self.local_echo && !self.remote_echo.load(Ordering::SeqCst)
    }
    fn display(&self, bytes: &[u8]) {
        if let Some(tx) = self.echo.lock().unwrap().as_ref() {
            let _ = tx.send(bytes.to_vec());
        }
    }
    fn discard_readline(&self) {
        if let Some(editor) = &self.readline {
            editor.lock().unwrap().take();
        }
    }
    fn with_editor<T>(
        &self, f: impl FnOnce(&mut readline::Readline) -> io::Result<T>,
    ) -> Option<io::Result<T>> {
        let mut editor = self.readline.as_ref()?.lock().unwrap();
        Some(self.checked_open().and_then(|()| match editor.as_mut() {
            Some(editor) => f(editor),
            None => Err(io::Error::new(io::ErrorKind::BrokenPipe, "telnet connection closed")),
        }))
    }
    fn send_naws(&self) -> io::Result<()> {
        let (c, r) = *self.size.lock().unwrap();
        self.send_raw(&naws_bytes(c, r))
    }
}

pub struct TelnetSession {
    reader: Option<ChunkReader>,
    writer: TelnetWriter,
    control: TelnetControl,
}

impl TelnetSession {
    pub fn connect(cfg: TelnetConfig) -> io::Result<Self> {
        let addr = (cfg.host.as_str(), cfg.port)
            .to_socket_addrs()?
            .next()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no address"))?;
        let sock = TcpStream::connect_timeout(&addr, cfg.connect_timeout)?;
        let _ = sock.set_nodelay(true);
        let read_sock = sock.try_clone()?;
        let shared = Arc::new(Shared {
            sock: Mutex::new(sock),
            size: Mutex::new((cfg.cols, cfg.rows)),
            naws_on: AtomicBool::new(false),
            remote_echo: AtomicBool::new(false),
            local_echo: cfg.local_echo,
            readline: cfg.readline.then(|| Mutex::new(Some(readline::Readline::default()))),
            echo: Mutex::new(None),
            state: SessionState::new(),
        });
        let (tx, reader) = ChunkReader::new();
        *shared.echo.lock().unwrap() = Some(tx.clone());
        let t_shared = shared.clone();
        let term = cfg.term.clone();
        std::thread::Builder::new()
            .name("telnet-read".into())
            .spawn(move || read_loop(read_sock, t_shared, tx, term, cfg.input_newlines))?;
        Ok(Self {
            reader: Some(reader),
            writer: TelnetWriter {
                shared: shared.clone(),
                nl: Arc::new(Mutex::new(NewlineTranslator::new(cfg.output_newlines))),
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

fn read_loop(
    mut sock: TcpStream,
    shared: Arc<Shared>,
    tx: mpsc::Sender<Vec<u8>>,
    term: String,
    input_newlines: NewlineMode,
) {
    let mut parser = Parser::default();
    // One translator per application stream, not per socket read or IAC event.
    // With Keep, hand the parser's existing buffer directly to the reader.
    let mut newlines = (input_newlines != NewlineMode::Keep)
        .then(|| NewlineTranslator::new(input_newlines));
    let mut buf = [0u8; 8192];
    loop {
        let n = match sock.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => {
                shared.state.set_error(e.to_string());
                break;
            }
        };
        for ev in parser.feed(&buf[..n]) {
            let reply: Option<Vec<u8>> = match ev {
                Event::Data(d) => {
                    let d = match &mut newlines {
                        Some(t) => t.translate(&d),
                        None => d,
                    };
                    if !d.is_empty() {
                        let _ = tx.send(d);
                    }
                    None
                }
                Event::Do(opt) => Some(match opt {
                    NAWS => {
                        // Agree, then report the size right away.
                        let mut v = cmd(WILL, NAWS).to_vec();
                        shared.naws_on.store(true, Ordering::SeqCst);
                        let (c, r) = *shared.size.lock().unwrap();
                        v.extend(naws_bytes(c, r));
                        v
                    }
                    TTYPE => cmd(WILL, TTYPE).to_vec(),
                    _ => cmd(WONT, opt).to_vec(),
                }),
                Event::Dont(opt) => {
                    if opt == NAWS {
                        shared.naws_on.store(false, Ordering::SeqCst);
                    }
                    Some(cmd(WONT, opt).to_vec())
                }
                Event::Will(opt) => Some(match opt {
                    ECHO => {
                        shared.remote_echo.store(true, Ordering::SeqCst);
                        cmd(DO, ECHO).to_vec()
                    }
                    SGA => cmd(DO, SGA).to_vec(),
                    _ => cmd(DONT, opt).to_vec(),
                }),
                Event::Wont(opt) => {
                    if opt == ECHO {
                        shared.remote_echo.store(false, Ordering::SeqCst);
                    }
                    Some(cmd(DONT, opt).to_vec())
                }
                Event::Subnegotiation(opt, data)
                    if opt == TTYPE && data.first() == Some(&TTYPE_SEND) =>
                {
                    let mut v = vec![IAC, SB, TTYPE, TTYPE_IS];
                    v.extend_from_slice(term.as_bytes());
                    v.extend_from_slice(&[IAC, SE]);
                    Some(v)
                }
                Event::Subnegotiation(..) | Event::Command(_) => None,
            };
            if let Some(r) = reply {
                if shared.send_raw(&r).is_err() {
                    break;
                }
            }
        }
    }
    shared.echo.lock().unwrap().take();
    shared.state.mark_closed();
    shared.discard_readline();
}

/// Sends keyboard input (IAC-escaped, newline-translated).
#[derive(Clone)]
pub struct TelnetWriter {
    shared: Arc<Shared>,
    nl: Arc<Mutex<NewlineTranslator>>,
}

impl Write for TelnetWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if let Some(result) = self.shared.with_editor(|edit| {
            edit.input(buf, self.shared.echo_on(), |out| match out {
                readline::Output::Local(bytes) => { self.shared.display(bytes); Ok(()) }
                readline::Output::Peer(line) => {
                    let data = self.nl.lock().unwrap().translate(line);
                    self.shared.send_raw(&escape_iac(&data))
                }
            })
        }) {
            return result.map(|()| buf.len());
        }
        self.shared.checked_open()?;
        let data = self.nl.lock().unwrap().translate(buf);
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
    shared: Arc<Shared>,
}

impl TelnetControl {
    /// Whether the server currently echoes (WILL ECHO).
    pub fn remote_echo(&self) -> bool {
        self.shared.remote_echo.load(Ordering::SeqCst)
    }
}

impl SessionControl for TelnetControl {
    fn write_protocol_reply(&self, bytes: &[u8]) -> Option<io::Result<()>> {
        // The emulator, not a keypress: bypass editing, local echo and both
        // newline translations. Still escape literal Telnet IAC exactly once.
        self.shared.readline.as_ref()?;
        Some(self.shared.checked_open().and_then(|()| self.shared.send_raw(&escape_iac(bytes))))
    }

    fn write_readline_paste(&self, text: &str) -> Option<io::Result<()>> {
        self.shared.with_editor(|edit| {
            if edit.paste(text, self.shared.echo_on())? { self.shared.display(text.as_bytes()); }
            Ok(())
        })
    }


    fn resize(&self, cols: u16, rows: u16) {
        *self.shared.size.lock().unwrap() = (cols, rows);
        if self.shared.naws_on.load(Ordering::SeqCst) {
            let _ = self.shared.send_naws();
        }
    }
    fn close(&self) {
        let _ = self.shared.sock.lock().unwrap().shutdown(Shutdown::Both);
        self.shared.discard_readline();
    }
    fn is_closed(&self) -> bool {
        self.shared.state.is_closed()
    }
    fn wait_closed(&self, timeout: Duration) -> bool {
        self.shared.state.wait_closed(timeout)
    }
}
