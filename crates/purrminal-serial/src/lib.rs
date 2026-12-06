//! Serial port sessions for purrminal, in the shared
//! reader/writer/control shape of `purrminal-session`.
//!
//! Maps Tabby's serial profile options: baud rate, data/stop bits, parity,
//! RTS/CTS or XON/XOFF flow control, input/output newline translation and
//! "slow send" (one byte at a time, for devices without flow control).

use serialport::{DataBits, FlowControl, SerialPort, StopBits};
use std::io::{self, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;
use purrminal_config::stop_bits::StopBits as CfgStopBits;
use purrminal_config::{Newlines, Parity as CfgParity, SerialOptions};
use purrminal_session::{
    ChunkReader, NewlineMode, NewlineTranslator, SessionControl, SessionParts, SessionState,
};

#[derive(Debug, thiserror::Error)]
pub enum SerialError {
    #[error("no serial port configured")]
    NoPort,
    #[error("unsupported setting: {0}")]
    Unsupported(String),
    #[error("serial port error: {0}")]
    Port(#[from] serialport::Error),
    #[error(transparent)]
    Io(#[from] io::Error),
}

#[derive(Clone, Debug)]
pub struct SerialConfig {
    pub port: String,
    pub baud_rate: u32,
    pub data_bits: DataBits,
    pub stop_bits: StopBits,
    pub parity: serialport::Parity,
    pub flow_control: FlowControl,
    pub input_newlines: NewlineMode,
    pub output_newlines: NewlineMode,
    pub slow_send: bool,
    /// Delay between bytes when `slow_send` is on.
    pub slow_send_delay: Duration,
}

impl SerialConfig {
    pub fn new(port: impl Into<String>, baud_rate: u32) -> Self {
        Self {
            port: port.into(),
            baud_rate,
            data_bits: DataBits::Eight,
            stop_bits: StopBits::One,
            parity: serialport::Parity::None,
            flow_control: FlowControl::None,
            input_newlines: NewlineMode::Keep,
            output_newlines: NewlineMode::Keep,
            slow_send: false,
            slow_send_delay: Duration::from_millis(2),
        }
    }

    pub fn from_profile(o: &SerialOptions) -> Result<Self, SerialError> {
        if o.port.is_empty() {
            return Err(SerialError::NoPort);
        }
        let mut c = Self::new(o.port.clone(), o.baudrate);
        c.data_bits = match o.databits {
            5 => DataBits::Five,
            6 => DataBits::Six,
            7 => DataBits::Seven,
            8 => DataBits::Eight,
            n => return Err(SerialError::Unsupported(format!("{n} data bits"))),
        };
        c.stop_bits = match o.stopbits {
            CfgStopBits::One => StopBits::One,
            CfgStopBits::Two => StopBits::Two,
            CfgStopBits::OnePointFive => {
                return Err(SerialError::Unsupported("1.5 stop bits".into()))
            }
        };
        c.parity = match o.parity {
            CfgParity::None => serialport::Parity::None,
            CfgParity::Even => serialport::Parity::Even,
            CfgParity::Odd => serialport::Parity::Odd,
            p => return Err(SerialError::Unsupported(format!("{p:?} parity"))),
        };
        c.flow_control = if o.rtscts {
            FlowControl::Hardware
        } else if o.xon || o.xoff {
            FlowControl::Software
        } else {
            FlowControl::None
        };
        c.input_newlines = newline_mode(o.input_newlines);
        c.output_newlines = newline_mode(o.output_newlines);
        c.slow_send = o.slow_send;
        Ok(c)
    }
}

fn newline_mode(n: Newlines) -> NewlineMode {
    match n {
        Newlines::Cr => NewlineMode::Cr,
        Newlines::Lf => NewlineMode::Lf,
        Newlines::Crlf => NewlineMode::CrLf,
        Newlines::Keep | Newlines::Implicit => NewlineMode::Keep,
    }
}

/// Serial device paths found on this machine.
pub fn available_ports() -> Vec<String> {
    serialport::available_ports()
        .map(|v| v.into_iter().map(|p| p.port_name).collect())
        .unwrap_or_default()
}

struct Shared {
    port: Mutex<Box<dyn SerialPort>>,
    closing: AtomicBool,
    state: SessionState,
}

pub struct SerialSession {
    reader: Option<ChunkReader>,
    writer: SerialWriter,
    control: SerialControl,
}

impl SerialSession {
    pub fn open(cfg: SerialConfig) -> Result<Self, SerialError> {
        let port = serialport::new(&cfg.port, cfg.baud_rate)
            .data_bits(cfg.data_bits)
            .stop_bits(cfg.stop_bits)
            .parity(cfg.parity)
            .flow_control(cfg.flow_control)
            .timeout(Duration::from_millis(100))
            .open()?;
        let read_port = port.try_clone()?;
        let shared = Arc::new(Shared {
            port: Mutex::new(port),
            closing: AtomicBool::new(false),
            state: SessionState::new(),
        });
        let (tx, reader) = ChunkReader::new();
        let s2 = shared.clone();
        let input_nl = NewlineTranslator::new(cfg.input_newlines);
        std::thread::Builder::new()
            .name("serial-read".into())
            .spawn(move || read_loop(read_port, s2, tx, input_nl))?;
        Ok(Self {
            reader: Some(reader),
            writer: SerialWriter {
                shared: shared.clone(),
                nl: Arc::new(Mutex::new(NewlineTranslator::new(cfg.output_newlines))),
                slow: cfg.slow_send.then_some(cfg.slow_send_delay),
            },
            control: SerialControl { shared },
        })
    }

    pub fn take_reader(&mut self) -> Option<ChunkReader> {
        self.reader.take()
    }
    pub fn writer(&self) -> SerialWriter {
        self.writer.clone()
    }
    pub fn control(&self) -> SerialControl {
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
    mut port: Box<dyn SerialPort>,
    shared: Arc<Shared>,
    tx: mpsc::Sender<Vec<u8>>,
    mut nl: NewlineTranslator,
) {
    let mut buf = [0u8; 4096];
    while !shared.closing.load(Ordering::SeqCst) {
        match port.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                if tx.send(nl.translate(&buf[..n])).is_err() {
                    break;
                }
            }
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::TimedOut
                        | io::ErrorKind::Interrupted
                        | io::ErrorKind::WouldBlock
                ) => {}
            Err(e) => {
                // e.g. EIO when the device (or the other pty end) goes away.
                shared.state.set_error(e.to_string());
                break;
            }
        }
    }
    shared.state.mark_closed();
}

#[derive(Clone)]
pub struct SerialWriter {
    shared: Arc<Shared>,
    nl: Arc<Mutex<NewlineTranslator>>,
    slow: Option<Duration>,
}

impl Write for SerialWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.shared.state.is_closed() {
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "serial port closed",
            ));
        }
        let data = self.nl.lock().unwrap().translate(buf);
        let mut port = self.shared.port.lock().unwrap();
        match self.slow {
            None => port.write_all(&data)?,
            Some(d) => {
                for b in data {
                    port.write_all(&[b])?;
                    port.flush()?;
                    std::thread::sleep(d);
                }
            }
        }
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        self.shared.port.lock().unwrap().flush()
    }
}

#[derive(Clone)]
pub struct SerialControl {
    shared: Arc<Shared>,
}

impl SerialControl {
    /// Sends a break condition for `dur` (common "send break" menu item).
    pub fn send_break(&self, dur: Duration) -> Result<(), SerialError> {
        let p = self.shared.port.lock().unwrap();
        p.set_break()?;
        std::thread::sleep(dur);
        p.clear_break()?;
        Ok(())
    }
    pub fn error(&self) -> Option<String> {
        self.shared.state.error()
    }
}

impl SessionControl for SerialControl {
    fn resize(&self, _cols: u16, _rows: u16) {}
    fn close(&self) {
        // The reader polls with a 100 ms timeout, so this ends it promptly.
        self.shared.closing.store(true, Ordering::SeqCst);
    }
    fn is_closed(&self) -> bool {
        self.shared.state.is_closed()
    }
    fn wait_closed(&self, timeout: Duration) -> bool {
        self.shared.state.wait_closed(timeout)
    }
}
