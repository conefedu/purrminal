//! Telnet client sessions (RFC 854) for purrminal.
//!
//! Negotiation: we offer/accept NAWS (window size, RFC 1073) and
//! TERMINAL-TYPE (RFC 1091), accept the server's ECHO and SUPPRESS-GO-AHEAD,
//! and refuse everything else. `IAC` bytes in data are escaped/unescaped.
//! Input mode `local-echo` echoes typed bytes locally until the server says
//! `WILL ECHO` (as Tabby does). Output newline translation follows the
//! profile's `output_newlines`.

mod protocol;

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
            output_newlines: NewlineMode::CrLf,
            connect_timeout: Duration::from_secs(15),
        }
    }

    pub fn from_profile(o: &purrminal_config::TelnetOptions) -> Self {
        use purrminal_config::{Newlines, TelnetInputMode};
        let mut c = Self::new(o.host.clone(), o.port);
        c.local_echo = o.input_mode != TelnetInputMode::Normal;
        c.output_newlines = match o.output_newlines {
            Newlines::Cr => NewlineMode::Cr,
            Newlines::Lf => NewlineMode::Lf,
            Newlines::Crlf => NewlineMode::CrLf,
            Newlines::Keep | Newlines::Implicit => NewlineMode::Keep,
        };
        c
    }
}

struct Shared {
    sock: Mutex<TcpStream>,
    size: Mutex<(u16, u16)>,
    naws_on: AtomicBool,
    remote_echo: AtomicBool,
    /// Sender used for local echo; dropped when the connection ends so the
    /// reader reaches EOF even while writers are still alive.
    echo: Mutex<Option<mpsc::Sender<Vec<u8>>>>,
    state: SessionState,
}

impl Shared {
    fn send_raw(&self, bytes: &[u8]) -> io::Result<()> {
        self.sock.lock().unwrap().write_all(bytes)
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
            echo: Mutex::new(None),
            state: SessionState::new(),
        });
        let (tx, reader) = ChunkReader::new();
        *shared.echo.lock().unwrap() = Some(tx.clone());
        let t_shared = shared.clone();
        let term = cfg.term.clone();
        std::thread::Builder::new()
            .name("telnet-read".into())
            .spawn(move || read_loop(read_sock, t_shared, tx, term))?;
        Ok(Self {
            reader: Some(reader),
            writer: TelnetWriter {
                shared: shared.clone(),
                nl: Arc::new(Mutex::new(NewlineTranslator::new(cfg.output_newlines))),
                local_echo: cfg.local_echo,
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

fn read_loop(mut sock: TcpStream, shared: Arc<Shared>, tx: mpsc::Sender<Vec<u8>>, term: String) {
    let mut parser = Parser::default();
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
                    let _ = tx.send(d);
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
}

/// Sends keyboard input (IAC-escaped, newline-translated).
#[derive(Clone)]
pub struct TelnetWriter {
    shared: Arc<Shared>,
    nl: Arc<Mutex<NewlineTranslator>>,
    local_echo: bool,
}

impl Write for TelnetWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.shared.state.is_closed() {
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "telnet connection closed",
            ));
        }
        let data = self.nl.lock().unwrap().translate(buf);
        if self.local_echo && !self.shared.remote_echo.load(Ordering::SeqCst) {
            if let Some(tx) = self.shared.echo.lock().unwrap().as_ref() {
                let _ = tx.send(data.clone());
            }
        }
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
    fn resize(&self, cols: u16, rows: u16) {
        *self.shared.size.lock().unwrap() = (cols, rows);
        if self.shared.naws_on.load(Ordering::SeqCst) {
            let _ = self.shared.send_naws();
        }
    }
    fn close(&self) {
        let _ = self.shared.sock.lock().unwrap().shutdown(Shutdown::Both);
    }
    fn is_closed(&self) -> bool {
        self.shared.state.is_closed()
    }
    fn wait_closed(&self, timeout: Duration) -> bool {
        self.shared.state.wait_closed(timeout)
    }
}
